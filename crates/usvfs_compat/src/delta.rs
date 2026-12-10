//! Shared delta log: changes made by hooked processes at runtime.
//!
//! Snapshots are immutable and only the controller builds them. Files that a
//! hooked process creates, deletes or renames through the overlay are
//! recorded here instead, so every hooked process (including ones started
//! later) sees the same overlay:
//!
//! ```text
//! Local\vfs_<instance>_d<epoch>
//!   DeltaHeader (64 B)   magic, capacity, reserved (atomic append cursor)
//!   records...           [state u32][len u32][kind u16][flags u16][vlen u16][slen u16]
//!                        virtual path (vlen u16), source path (slen u16), padding to 8
//! ```
//!
//! Appending is lock free: a writer reserves space with one `fetch_add`,
//! writes the record and then publishes it by storing `READY` into its state
//! word. Readers replay records in order and stop at the first record that is
//! not published yet. The log of an epoch only grows; the controller starts a
//! new epoch (an empty log) on `usvfsClearVirtualMappings`, because MO2 then
//! relinks everything, including the files created during the last session.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use vfs_win::shm::Mapping;

const MAGIC: u64 = u64::from_le_bytes(*b"VFSDLT01");
const HEADER: usize = 64;
const RECORD_HEADER: usize = 16;
/// Size of one epoch's log.
pub const CAPACITY: usize = 4 << 20;

const STATE_READY: u32 = 1;

pub const KIND_ADD: u16 = 1;
pub const KIND_REMOVE: u16 = 2;
pub const KIND_HANDLE: u16 = 3;
pub const FLAG_DIR: u16 = 1;
/// `KIND_HANDLE`: the handle was opened through a redirect (it has a
/// physical path, see `runtime::handles::Tracked`).
pub const FLAG_REDIRECTED: u16 = 2;
/// `KIND_HANDLE`: opened with `DELETE` access or `FILE_DELETE_ON_CLOSE`.
pub const FLAG_DELETE_INTENT: u16 = 4;
/// `KIND_HANDLE`: a directory handle with a merged listing.
pub const FLAG_LISTING: u16 = 8;
/// `KIND_HANDLE`: the listed directory does not exist physically.
pub const FLAG_VIRTUAL_ONLY: u16 = 16;

/// A process, told apart from later ones that reuse its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessId {
    pub pid: u32,
    /// Creation time (FILETIME).
    pub created: u64,
}

/// The source field of a `KIND_HANDLE` record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandleGrant<'a> {
    pub process: ProcessId,
    /// Handle value in `process`.
    pub handle: u64,
    /// Physical DOS path (`FLAG_REDIRECTED` only).
    pub real_path: &'a [u16],
}

/// `pid` (2 units), `created` (4), `handle` (4).
const GRANT_PREFIX: usize = 10;

impl HandleGrant<'_> {
    pub fn encode(&self, out: &mut Vec<u16>) {
        out.clear();
        let mut put = |v: u64, units: usize| {
            out.extend((0..units).map(|i| (v >> (16 * i)) as u16));
        };
        put(self.process.pid.into(), 2);
        put(self.process.created, 4);
        put(self.handle, 4);
        out.extend_from_slice(self.real_path);
    }

    pub fn decode(source: &[u16]) -> Option<HandleGrant<'_>> {
        let (prefix, real_path) = source.split_at_checked(GRANT_PREFIX)?;
        let get = |r: std::ops::Range<usize>| {
            prefix[r.clone()]
                .iter()
                .enumerate()
                .fold(0u64, |v, (i, &u)| v | u64::from(u) << (16 * i))
        };
        Some(HandleGrant {
            process: ProcessId {
                pid: get(0..2) as u32,
                created: get(2..6),
            },
            handle: get(6..10),
            real_path,
        })
    }
}

#[repr(C)]
struct DeltaHeader {
    magic: AtomicU64,
    capacity: AtomicU32,
    reserved: AtomicU32,
}

pub fn delta_name(instance: &str, epoch: u64) -> String {
    format!("Local\\vfs_{instance}_d{epoch}")
}

/// One decoded record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    pub kind: u16,
    pub flags: u16,
    /// Virtual DOS path (original case).
    pub virtual_path: &'a [u16],
    /// Physical DOS path (`KIND_ADD` only).
    pub source: &'a [u16],
}

/// A mapped delta log.
pub struct DeltaLog {
    map: Mapping,
    pub epoch: u64,
}

impl DeltaLog {
    /// Create (or open, if another process already created it) the log of
    /// `epoch`.
    pub fn create(instance: &str, epoch: u64) -> Result<DeltaLog, vfs_win::Win32Error> {
        let map = Mapping::create(&delta_name(instance, epoch), CAPACITY)?;
        let log = DeltaLog { map, epoch };
        let h = log.header();
        if h.magic
            .compare_exchange(0, MAGIC, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            h.capacity.store(CAPACITY as u32, Ordering::Release);
            h.reserved.store(HEADER as u32, Ordering::Release);
        }
        Ok(log)
    }

    /// Open the log of `epoch`; `None` if the controller has not created it.
    pub fn open(instance: &str, epoch: u64) -> Option<DeltaLog> {
        let map = Mapping::open(&delta_name(instance, epoch), CAPACITY, true).ok()?;
        let log = DeltaLog { map, epoch };
        (log.header().magic.load(Ordering::Acquire) == MAGIC).then_some(log)
    }

    fn header(&self) -> &DeltaHeader {
        // SAFETY: the mapping is CAPACITY bytes, page aligned; the header is
        // only accessed through atomics.
        unsafe { &*(self.map.as_ptr() as *const DeltaHeader) }
    }

    fn capacity(&self) -> usize {
        (self.header().capacity.load(Ordering::Acquire) as usize).min(self.map.len())
    }

    /// End of the reserved area (published or not). Cheap change check for
    /// readers.
    #[inline]
    pub fn reserved(&self) -> u32 {
        self.header().reserved.load(Ordering::Acquire)
    }

    /// The offset of the first record.
    pub const fn start() -> u32 {
        HEADER as u32
    }

    fn state(&self, off: usize) -> &AtomicU32 {
        // SAFETY: `off` is 8-aligned, inside the mapping, and the state word
        // of a record is only accessed atomically.
        unsafe { &*(self.map.as_ptr().add(off) as *const AtomicU32) }
    }

    /// Append a record. `false` when the log is full (the change then stays
    /// local to the writing process).
    pub fn append(&self, kind: u16, flags: u16, virtual_path: &[u16], source: &[u16]) -> bool {
        let (Ok(vlen), Ok(slen)) = (
            u16::try_from(virtual_path.len()),
            u16::try_from(source.len()),
        ) else {
            return false;
        };
        let body = RECORD_HEADER + 2 * (virtual_path.len() + source.len());
        let len = (body + 7) & !7;
        let off = self
            .header()
            .reserved
            .fetch_add(len as u32, Ordering::AcqRel) as usize;
        let cap = self.capacity();
        if off + len > cap {
            // The one writer whose reservation straddles the end publishes a
            // padding record up to the end so readers see a complete log.
            if off + RECORD_HEADER <= cap {
                // SAFETY: [off, cap) was reserved by this writer only.
                unsafe {
                    std::ptr::write_unaligned(
                        self.map.as_ptr().add(off + 4) as *mut u32,
                        (cap - off) as u32,
                    );
                    std::ptr::write_unaligned(self.map.as_ptr().add(off + 8) as *mut u64, 0);
                }
                self.state(off).store(STATE_READY, Ordering::Release);
            }
            return false;
        }
        let base = self.map.as_ptr();
        // SAFETY: [off, off + len) was reserved exclusively for this writer
        // and lies inside the mapping; readers do not look at it before the
        // state word is published below.
        unsafe {
            let p = base.add(off);
            std::ptr::write_unaligned(p.add(4) as *mut u32, len as u32);
            std::ptr::write_unaligned(p.add(8) as *mut u16, kind);
            std::ptr::write_unaligned(p.add(10) as *mut u16, flags);
            std::ptr::write_unaligned(p.add(12) as *mut u16, vlen);
            std::ptr::write_unaligned(p.add(14) as *mut u16, slen);
            let mut q = p.add(RECORD_HEADER) as *mut u16;
            for &u in virtual_path.iter().chain(source) {
                std::ptr::write_unaligned(q, u);
                q = q.add(1);
            }
        }
        self.state(off).store(STATE_READY, Ordering::Release);
        true
    }

    /// Replay published records from `cursor` (padding records are
    /// skipped). Returns the new cursor and whether everything reserved so
    /// far was replayed (false: a writer is still writing a record).
    pub fn read_from(&self, mut cursor: u32, mut f: impl FnMut(Record<'_>)) -> (u32, bool) {
        let end = (self.reserved() as usize).min(self.capacity());
        let base = self.map.as_ptr();
        while (cursor as usize) + RECORD_HEADER <= end {
            let off = cursor as usize;
            if self.state(off).load(Ordering::Acquire) != STATE_READY {
                return (cursor, false);
            }
            // SAFETY: the record at `off` is published (acquire above), so
            // its header and payload are fully written and immutable.
            let rec = unsafe {
                let p = base.add(off);
                let len = std::ptr::read_unaligned(p.add(4) as *const u32) as usize;
                let kind = std::ptr::read_unaligned(p.add(8) as *const u16);
                let flags = std::ptr::read_unaligned(p.add(10) as *const u16);
                let vlen = std::ptr::read_unaligned(p.add(12) as *const u16) as usize;
                let slen = std::ptr::read_unaligned(p.add(14) as *const u16) as usize;
                if len < RECORD_HEADER + 2 * (vlen + slen) || off + len > end {
                    return (cursor, false);
                }
                let v = p.add(RECORD_HEADER) as *const u16;
                (
                    len,
                    Record {
                        kind,
                        flags,
                        virtual_path: std::slice::from_raw_parts(v, vlen),
                        source: std::slice::from_raw_parts(v.add(vlen), slen),
                    },
                )
            };
            if rec.1.kind != 0 {
                f(rec.1);
            }
            cursor += rec.0 as u32;
        }
        (cursor, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vfs_path::utf16;

    #[test]
    fn append_and_replay() {
        let name = format!("delta_test_{}", std::process::id());
        let w = DeltaLog::create(&name, 1).unwrap();
        let r = DeltaLog::open(&name, 1).unwrap();
        assert!(w.append(KIND_ADD, 0, &utf16(r"C:\g\a.txt"), &utf16(r"D:\o\a.txt")));
        assert!(w.append(KIND_REMOVE, FLAG_DIR, &utf16(r"C:\g\d"), &[]));
        let mut got = Vec::new();
        let (c, complete) = r.read_from(DeltaLog::start(), |rec| {
            got.push((
                rec.kind,
                rec.flags,
                rec.virtual_path.to_vec(),
                rec.source.to_vec(),
            ))
        });
        assert!(complete);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].2, utf16(r"C:\g\a.txt"));
        assert_eq!(got[0].3, utf16(r"D:\o\a.txt"));
        assert_eq!(got[1], (KIND_REMOVE, FLAG_DIR, utf16(r"C:\g\d"), vec![]));
        // Nothing new.
        assert_eq!(r.read_from(c, |_| panic!()), (c, true));
    }

    #[test]
    fn handle_grant_roundtrip() {
        let real = utf16(r"D:\o\a.txt");
        let g = HandleGrant {
            process: ProcessId {
                pid: 0x1234_5678,
                created: 0x0123_4567_89ab_cdef,
            },
            handle: 0xfedc_ba98_7654_3210,
            real_path: &real,
        };
        let mut buf = Vec::new();
        g.encode(&mut buf);
        assert_eq!(HandleGrant::decode(&buf), Some(g));
        assert_eq!(HandleGrant::decode(&buf[..9]), None);
    }
}
