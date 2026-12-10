//! Directory handle tracking and merged enumeration.
//!
//! When a directory that exists in the snapshot is opened, its handle is
//! registered here. `NtQueryDirectoryFile(Ex)` on such a handle is answered
//! from a merged listing built once per handle:
//!
//! * snapshot children (pre-merged, pre-sorted, with cached metadata),
//! * runtime-created files (dynamic overlay),
//! * the physical directory's own entries (unless the directory is virtual
//!   only), read once in bulk through the original API.
//!
//! Virtual entries shadow physical ones with the same (folded) name.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::{Mutex, RwLock};
use vfs_path::wildcard::Pattern;
use vfs_path::{SEP, fold};
use vfs_win::nt::*;

use super::{Runtime, SnapView};

/// One merged directory entry.
#[derive(Clone)]
pub struct Entry {
    pub name: Vec<u16>,
    pub folded: Vec<u16>,
    pub attributes: u32,
    pub size: i64,
    pub alloc: i64,
    pub creation: i64,
    pub access: i64,
    pub write: i64,
    pub change: i64,
    pub ea_size: u32,
    pub short_name: [u16; 12],
    pub short_len: u8,
    pub file_id: i64,
}

impl Entry {
    fn virtual_(name: &[u16], m: vfs_core::Metadata) -> Entry {
        let alloc = (m.size + 4095) & !4095;
        Entry {
            name: name.to_vec(),
            folded: fold(name),
            attributes: m.attributes,
            size: m.size as i64,
            alloc: alloc as i64,
            creation: m.creation as i64,
            access: m.last_access as i64,
            write: m.last_write as i64,
            change: m.change as i64,
            ea_size: 0,
            short_name: [0; 12],
            short_len: 0,
            file_id: 0,
        }
    }

    fn dot(name: &[u16], m: vfs_core::Metadata) -> Entry {
        Entry::virtual_(name, m)
    }
}

struct Enumeration {
    entries: Vec<Entry>,
    pos: usize,
    pattern: Pattern,
    returned_any: bool,
}

pub struct DirState {
    /// Original-case virtual DOS path.
    pub virtual_path: Vec<u16>,
    folded: Vec<u16>,
    node: u32,
    view: Arc<SnapView>,
    /// Opened through a redirect: the physical directory does not exist.
    virtual_only: bool,
    enumeration: Mutex<Option<Enumeration>>,
}

impl DirState {
    /// Opened through a redirect: the physical directory does not exist.
    pub fn is_virtual_only(&self) -> bool {
        self.virtual_only
    }
}

#[derive(Default)]
pub struct DirTable {
    map: RwLock<HashMap<usize, Arc<DirState>>>,
    count: AtomicUsize,
}

impl DirTable {
    pub fn insert(
        &self,
        handle: HANDLE,
        virtual_path: &[u16],
        folded: &[u16],
        node: u32,
        view: Arc<SnapView>,
        virtual_only: bool,
    ) {
        let st = Arc::new(DirState {
            virtual_path: virtual_path.to_vec(),
            folded: folded.to_vec(),
            node,
            view,
            virtual_only,
            enumeration: Mutex::new(None),
        });
        if self.map.write().insert(handle as usize, st).is_none() {
            self.count.fetch_add(1, Ordering::Release);
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.count.load(Ordering::Acquire) == 0
    }

    pub fn get(&self, handle: HANDLE) -> Option<Arc<DirState>> {
        if self.is_empty() {
            return None;
        }
        self.map.read().get(&(handle as usize)).cloned()
    }

    pub fn remove(&self, handle: HANDLE) {
        let _ = self.take(handle);
    }

    pub fn take(&self, handle: HANDLE) -> Option<Arc<DirState>> {
        if self.is_empty() {
            return None;
        }
        let d = self.map.write().remove(&(handle as usize));
        if d.is_some() {
            self.count.fetch_sub(1, Ordering::Release);
        }
        d
    }

    /// Register a duplicate of a tracked handle: both share the state, like
    /// both handles share one file object (and its enumeration position).
    pub fn insert_shared(&self, handle: HANDLE, state: Arc<DirState>) {
        if self.map.write().insert(handle as usize, state).is_none() {
            self.count.fetch_add(1, Ordering::Release);
        }
    }

    /// Append the virtual path of a tracked directory handle.
    pub fn virtual_path_of(&self, handle: HANDLE, out: &mut Vec<u16>) -> bool {
        match self.get(handle) {
            Some(d) => {
                out.extend_from_slice(&d.virtual_path);
                true
            }
            None => false,
        }
    }
}

/// Arguments of a directory query, normalised over the Ex / non-Ex APIs.
pub struct Query {
    pub handle: HANDLE,
    pub event: HANDLE,
    pub iosb: *mut IO_STATUS_BLOCK,
    pub buffer: *mut c_void,
    pub length: u32,
    pub class: u32,
    pub single: bool,
    pub pattern: *const UNICODE_STRING,
    pub restart: bool,
}

pub fn supported_class(class: u32) -> bool {
    matches!(
        class,
        FILE_DIRECTORY_INFORMATION_CLASS
            | FILE_FULL_DIRECTORY_INFORMATION_CLASS
            | FILE_BOTH_DIRECTORY_INFORMATION_CLASS
            | FILE_NAMES_INFORMATION_CLASS
            | FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS
            | FILE_ID_FULL_DIRECTORY_INFORMATION_CLASS
            | FILE_ID_EXTD_DIRECTORY_INFORMATION_CLASS
            | FILE_ID_EXTD_BOTH_DIRECTORY_INFORMATION_CLASS
    )
}

/// Answer a directory query on a tracked handle.
///
/// # Safety
/// The query pointers come straight from the hooked API and must satisfy its
/// contract (`iosb` and `buffer` writable, `pattern` null or valid).
pub unsafe fn query(rt: &Runtime, dir: &DirState, q: &Query) -> NTSTATUS {
    let mut guard = dir.enumeration.lock();
    let first = guard.is_none();
    // A restart rebuilds the listing: entries may have been created or
    // deleted since (`remove_dir_all` re-enumerates after deleting).
    let rebuild = first || q.restart;
    let old_pattern = if rebuild {
        guard.take().map(|e| e.pattern)
    } else {
        None
    };
    if rebuild {
        // SAFETY: `q.handle` is the tracked directory handle the caller is querying.
        let entries = match unsafe { build_entries(rt, dir, q.handle) } {
            Ok(e) => e,
            // SAFETY: `q`'s pointers satisfy the hooked API contract (forwarded from `query`'s caller).
            Err(status) => return unsafe { complete(q, status, 0) },
        };
        *guard = Some(Enumeration {
            entries,
            pos: 0,
            pattern: Pattern::new(&[]),
            returned_any: false,
        });
    }
    let en = guard.as_mut().expect("initialised above");
    // SAFETY: caller contract.
    let pat = unsafe { unicode_units(q.pattern) };
    if !pat.is_empty() || first {
        if first || q.restart {
            en.pattern = Pattern::new(&fold(pat));
        }
    } else if let Some(p) = old_pattern {
        // Restart without a pattern keeps the previous one.
        en.pattern = p;
    }
    if q.restart {
        en.pos = 0;
        en.returned_any = false;
    }

    let buf = q.buffer as *mut u8;
    let cap = q.length as usize;
    let mut used = 0usize;
    let mut prev: Option<usize> = None;
    while en.pos < en.entries.len() {
        let e = &en.entries[en.pos];
        if !en.pattern.matches(&e.folded) {
            en.pos += 1;
            continue;
        }
        let offset = (used + 7) & !7;
        let size = entry_size(q.class, e.name.len());
        if offset + size > cap {
            if prev.is_none() {
                // SAFETY: `q`'s pointers satisfy the hooked API contract (forwarded from `query`'s caller).
                return unsafe { complete(q, STATUS_BUFFER_OVERFLOW, 0) };
            }
            break;
        }
        // SAFETY: offset + size <= cap, the caller's buffer size.
        unsafe { write_entry(q.class, buf.add(offset), e) };
        if let Some(p) = prev {
            // SAFETY: p is the start of the previously written entry in the buffer.
            unsafe { std::ptr::write_unaligned(buf.add(p) as *mut u32, (offset - p) as u32) };
        }
        prev = Some(offset);
        used = offset + size;
        en.pos += 1;
        if q.single {
            break;
        }
    }
    if prev.is_none() {
        let status = if en.returned_any {
            STATUS_NO_MORE_FILES
        } else {
            STATUS_NO_SUCH_FILE
        };
        // SAFETY: `q`'s pointers satisfy the hooked API contract (forwarded from `query`'s caller).
        return unsafe { complete(q, status, 0) };
    }
    en.returned_any = true;
    // SAFETY: `q`'s pointers satisfy the hooked API contract (forwarded from `query`'s caller).
    unsafe { complete(q, STATUS_SUCCESS, used) }
}

unsafe fn complete(q: &Query, status: NTSTATUS, info: usize) -> NTSTATUS {
    // SAFETY: caller contract on the query pointers.
    unsafe {
        if !q.iosb.is_null() {
            (*q.iosb).Anonymous.Status = status;
            (*q.iosb).Information = info;
        }
        if !q.event.is_null() {
            windows_sys::Win32::System::Threading::SetEvent(q.event);
        }
    }
    status
}

/// Build the merged, sorted listing.
unsafe fn build_entries(
    rt: &Runtime,
    dir: &DirState,
    handle: HANDLE,
) -> Result<Vec<Entry>, NTSTATUS> {
    let mut by_name: HashMap<Vec<u16>, usize> = HashMap::new();
    let mut out: Vec<Entry> = Vec::new();

    if !dir.virtual_only {
        // SAFETY: `handle` is the caller's open directory handle.
        for e in unsafe { read_physical(handle)? } {
            by_name.insert(e.folded.clone(), out.len());
            out.push(e);
        }
    } else {
        let m = vfs_core::Metadata {
            attributes: vfs_core::format::ATTR_DIRECTORY,
            ..Default::default()
        };
        for dot in [&[b'.' as u16][..], &[b'.' as u16, b'.' as u16][..]] {
            let e = Entry::dot(dot, m);
            by_name.insert(e.folded.clone(), out.len());
            out.push(e);
        }
    }

    // Physical entries shadowed by virtual ones, restored when the virtual
    // mapping was removed at runtime.
    let physical_count = out.len();
    let mut shadowed: HashMap<Vec<u16>, Entry> = HashMap::new();
    let put = |e: Entry,
               out: &mut Vec<Entry>,
               by_name: &mut HashMap<Vec<u16>, usize>,
               shadowed: &mut HashMap<Vec<u16>, Entry>| {
        match by_name.get(&e.folded) {
            Some(&i) => {
                let old = std::mem::replace(&mut out[i], e);
                if i < physical_count {
                    shadowed.entry(old.folded.clone()).or_insert(old);
                }
            }
            None => {
                by_name.insert(e.folded.clone(), out.len());
                out.push(e);
            }
        }
    };

    if let Some(snap) = dir.view.snapshot() {
        let node = snap.node(dir.node);
        for c in node.children() {
            put(
                Entry::virtual_(c.name(), c.metadata()),
                &mut out,
                &mut by_name,
                &mut shadowed,
            );
        }
    }
    let mut removed: Vec<Vec<u16>> = Vec::new();
    for (name, src, _) in rt.changes.children_of(&dir.folded) {
        match src {
            Some(src) => {
                if let Some(m) = vfs_win::fs::metadata(&src) {
                    put(
                        Entry::virtual_(&name, m),
                        &mut out,
                        &mut by_name,
                        &mut shadowed,
                    );
                }
            }
            None => {
                let folded = fold(&name);
                if let Some(&i) = by_name.get(&folded) {
                    match shadowed.remove(&folded) {
                        Some(phys) => out[i] = phys,
                        None if i >= physical_count => removed.push(folded),
                        None => {}
                    }
                }
            }
        }
    }
    if !removed.is_empty() {
        out.retain(|e| !removed.contains(&e.folded));
    }

    // NTFS-like order: "." and ".." first, then by folded name.
    out.sort_by(|a, b| {
        let rank = |e: &Entry| match &e.name[..] {
            [46] => 0,
            [46, 46] => 1,
            _ => 2,
        };
        rank(a).cmp(&rank(b)).then_with(|| a.folded.cmp(&b.folded))
    });
    Ok(out)
}

/// Read every physical entry of the directory with the original API.
unsafe fn read_physical(handle: HANDLE) -> Result<Vec<Entry>, NTSTATUS> {
    let orig = super::hooks::originals();
    let mut buf = vec![0u64; 64 * 1024 / 8];
    let mut out = Vec::new();
    let mut class = FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS;
    let mut restart = 1u8;
    loop {
        // SAFETY: IO_STATUS_BLOCK is plain data; all-zero is a valid initial value.
        let mut iosb: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        // SAFETY: valid handle (just opened by the caller), our own buffer.
        let mut status = unsafe {
            (orig.nt_query_directory_file)(
                handle,
                std::ptr::null_mut(),
                None,
                std::ptr::null_mut(),
                &mut iosb,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                class,
                0,
                std::ptr::null(),
                restart,
            )
        };
        if status == STATUS_PENDING {
            // Asynchronous handle: wait for completion on the file object.
            // SAFETY: valid handle.
            unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(handle, u32::MAX) };
            // SAFETY: completed by the kernel.
            status = unsafe { iosb.Anonymous.Status };
        }
        if status == STATUS_INVALID_INFO_CLASS && class != FILE_DIRECTORY_INFORMATION_CLASS {
            class = FILE_DIRECTORY_INFORMATION_CLASS;
            continue;
        }
        if status == STATUS_NO_MORE_FILES || status == STATUS_NO_SUCH_FILE {
            return Ok(out);
        }
        if !nt_success(status) {
            return Err(status);
        }
        restart = 0;
        let bytes = bytemuck_bytes(&buf);
        let mut off = 0usize;
        loop {
            // SAFETY: the kernel wrote a chain of entries of `class` into buf.
            let (e, next) = unsafe { parse_entry(class, bytes.as_ptr().add(off)) };
            out.push(e);
            if next == 0 {
                break;
            }
            off += next as usize;
            if off >= bytes.len() {
                break;
            }
        }
    }
}

fn bytemuck_bytes(v: &[u64]) -> &[u8] {
    // SAFETY: u64 -> u8 reinterpretation of an initialised buffer.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), v.len() * 8) }
}

unsafe fn parse_entry(class: u32, p: *const u8) -> (Entry, u32) {
    // SAFETY: caller guarantees `p` points to an entry of `class`.
    unsafe {
        if class == FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS {
            let h = std::ptr::read_unaligned(p as *const FILE_ID_BOTH_DIR_INFORMATION);
            let name_off = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFORMATION, FileName);
            let name = std::slice::from_raw_parts(
                p.add(name_off) as *const u16,
                h.FileNameLength as usize / 2,
            );
            let name = read_units(name);
            let mut e = Entry {
                folded: fold(&name),
                name,
                attributes: h.FileAttributes,
                size: h.EndOfFile,
                alloc: h.AllocationSize,
                creation: h.CreationTime,
                access: h.LastAccessTime,
                write: h.LastWriteTime,
                change: h.ChangeTime,
                ea_size: h.EaSize,
                short_name: h.ShortName,
                short_len: (h.ShortNameLength as u8).min(24),
                file_id: h.FileId,
            };
            e.short_len = e.short_len.min(24);
            (e, h.NextEntryOffset)
        } else {
            let h = std::ptr::read_unaligned(p as *const FILE_DIRECTORY_INFORMATION);
            let name_off = std::mem::offset_of!(FILE_DIRECTORY_INFORMATION, FileName);
            let name = std::slice::from_raw_parts(
                p.add(name_off) as *const u16,
                h.FileNameLength as usize / 2,
            );
            let name = read_units(name);
            (
                Entry {
                    folded: fold(&name),
                    name,
                    attributes: h.FileAttributes,
                    size: h.EndOfFile,
                    alloc: h.AllocationSize,
                    creation: h.CreationTime,
                    access: h.LastAccessTime,
                    write: h.LastWriteTime,
                    change: h.ChangeTime,
                    ea_size: 0,
                    short_name: [0; 12],
                    short_len: 0,
                    file_id: 0,
                },
                h.NextEntryOffset,
            )
        }
    }
}

/// Copy units that may be unaligned in the kernel buffer.
fn read_units(s: &[u16]) -> Vec<u16> {
    let mut v = Vec::with_capacity(s.len());
    for i in 0..s.len() {
        // SAFETY: i < len; read_unaligned tolerates any alignment.
        v.push(unsafe { std::ptr::read_unaligned(s.as_ptr().add(i)) });
    }
    v
}

fn header_size(class: u32) -> usize {
    use std::mem::offset_of;
    match class {
        FILE_DIRECTORY_INFORMATION_CLASS => offset_of!(FILE_DIRECTORY_INFORMATION, FileName),
        FILE_FULL_DIRECTORY_INFORMATION_CLASS => offset_of!(FILE_FULL_DIR_INFORMATION, FileName),
        FILE_BOTH_DIRECTORY_INFORMATION_CLASS => offset_of!(FILE_BOTH_DIR_INFORMATION, FileName),
        FILE_NAMES_INFORMATION_CLASS => offset_of!(FILE_NAMES_INFORMATION, FileName),
        FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS => {
            offset_of!(FILE_ID_BOTH_DIR_INFORMATION, FileName)
        }
        FILE_ID_FULL_DIRECTORY_INFORMATION_CLASS => {
            offset_of!(FILE_ID_FULL_DIR_INFORMATION, FileName)
        }
        FILE_ID_EXTD_DIRECTORY_INFORMATION_CLASS => {
            offset_of!(FILE_ID_EXTD_DIR_INFORMATION, FileName)
        }
        FILE_ID_EXTD_BOTH_DIRECTORY_INFORMATION_CLASS => {
            offset_of!(FILE_ID_EXTD_BOTH_DIR_INFORMATION, FileName)
        }
        _ => unreachable!("unsupported class {class}"),
    }
}

fn entry_size(class: u32, name_units: usize) -> usize {
    header_size(class) + name_units * 2
}

macro_rules! common {
    ($h:ident, $e:ident) => {
        $h.CreationTime = $e.creation;
        $h.LastAccessTime = $e.access;
        $h.LastWriteTime = $e.write;
        $h.ChangeTime = $e.change;
        $h.EndOfFile = $e.size;
        $h.AllocationSize = $e.alloc;
        $h.FileAttributes = $e.attributes;
        $h.FileNameLength = ($e.name.len() * 2) as u32;
    };
}

/// Write one entry (NextEntryOffset = 0) at `p`.
unsafe fn write_entry(class: u32, p: *mut u8, e: &Entry) {
    // SAFETY: zeroed POD headers; caller guarantees entry_size bytes at p.
    unsafe {
        let hs = header_size(class);
        match class {
            FILE_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_DIRECTORY_INFORMATION = std::mem::zeroed();
                common!(h, e);
                std::ptr::copy_nonoverlapping(
                    (&h as *const FILE_DIRECTORY_INFORMATION).cast::<u8>(),
                    p,
                    hs,
                );
            }
            FILE_FULL_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_FULL_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                h.EaSize = e.ea_size;
                std::ptr::copy_nonoverlapping(
                    (&h as *const FILE_FULL_DIR_INFORMATION).cast::<u8>(),
                    p,
                    hs,
                );
            }
            FILE_BOTH_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_BOTH_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                h.EaSize = e.ea_size;
                h.ShortNameLength = e.short_len as i8;
                h.ShortName = e.short_name;
                std::ptr::copy_nonoverlapping(
                    (&h as *const FILE_BOTH_DIR_INFORMATION).cast::<u8>(),
                    p,
                    hs,
                );
            }
            FILE_NAMES_INFORMATION_CLASS => {
                let mut h: FILE_NAMES_INFORMATION = std::mem::zeroed();
                h.FileNameLength = (e.name.len() * 2) as u32;
                std::ptr::copy_nonoverlapping(
                    (&h as *const FILE_NAMES_INFORMATION).cast::<u8>(),
                    p,
                    hs,
                );
            }
            FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_ID_BOTH_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                h.EaSize = e.ea_size;
                h.ShortNameLength = e.short_len as i8;
                h.ShortName = e.short_name;
                h.FileId = e.file_id;
                std::ptr::copy_nonoverlapping(
                    (&h as *const FILE_ID_BOTH_DIR_INFORMATION).cast::<u8>(),
                    p,
                    hs,
                );
            }
            FILE_ID_FULL_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_ID_FULL_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                h.EaSize = e.ea_size;
                h.FileId = e.file_id;
                std::ptr::copy_nonoverlapping(
                    (&h as *const FILE_ID_FULL_DIR_INFORMATION).cast::<u8>(),
                    p,
                    hs,
                );
            }
            FILE_ID_EXTD_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_ID_EXTD_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                h.EaSize = e.ea_size;
                h.FileId.Identifier[..8].copy_from_slice(&e.file_id.to_le_bytes());
                std::ptr::copy_nonoverlapping(
                    (&h as *const FILE_ID_EXTD_DIR_INFORMATION).cast::<u8>(),
                    p,
                    hs,
                );
            }
            FILE_ID_EXTD_BOTH_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_ID_EXTD_BOTH_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                h.EaSize = e.ea_size;
                h.ShortNameLength = e.short_len as i8;
                h.ShortName = e.short_name;
                h.FileId.Identifier[..8].copy_from_slice(&e.file_id.to_le_bytes());
                std::ptr::copy_nonoverlapping(
                    (&h as *const FILE_ID_EXTD_BOTH_DIR_INFORMATION).cast::<u8>(),
                    p,
                    hs,
                );
            }
            _ => unreachable!(),
        }
        std::ptr::copy_nonoverlapping(e.name.as_ptr().cast::<u8>(), p.add(hs), e.name.len() * 2);
    }
}

/// Folded virtual path of `dir` + `\` + `name`, for relative opens.
pub fn join_virtual(base: &[u16], name: &[u16], out: &mut Vec<u16>) {
    out.extend_from_slice(base);
    if !name.is_empty() {
        if out.last() != Some(&SEP) {
            out.push(SEP);
        }
        out.extend_from_slice(name);
    }
}
