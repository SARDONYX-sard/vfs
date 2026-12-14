// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/sharedparameters.h
// - src/usvfs_dll/sharedparameters.cpp

//! Cross-process shared state.
//!
//! * Control block `Local\vfs_<instance>`: generation counter of the current
//!   snapshot, shared parameters and the registered process list.
//! * Snapshot `Local\vfs_<instance>_g<generation>`: one immutable blob per
//!   generation (see `crate::overlay::format`). The controller keeps the latest
//!   one open; every hooked process keeps the one it mapped, so a generation
//!   lives exactly as long as somebody still uses it.
//! * Log ring `Local\vfs_log`: lock-free bounded MPMC queue (Vyukov) that
//!   carries log lines from every hooked process to `usvfsGetLogMessages`.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::pal::windows::sys::shm::Mapping;

use crate::pal::windows::compat::params::UsvfsParameters;

pub const CONTROL_MAGIC: u64 = u64::from_le_bytes(*b"VFSCTRL1");
pub const MAX_PROCESSES: usize = 4096;
pub const CONTROL_SIZE: usize = 64 * 1024;

#[repr(C)]
pub struct ControlBlock {
    pub magic: AtomicU64,
    pub generation: AtomicU64,
    pub snapshot_len: AtomicU64,
    /// Current delta log epoch (see `crate::pal::windows::compat::delta`); 0 = none yet.
    pub delta_epoch: AtomicU64,
    pub user_count: AtomicU32,
    /// Bumped whenever `params` changes (seqlock: odd = write in progress).
    pub params_seq: AtomicU32,
    /// Shared mutable memory: only accessed through the seqlock helpers.
    params: UnsafeCell<UsvfsParameters>,
    pub pids: [AtomicU32; MAX_PROCESSES],
}

const _: () = assert!(size_of::<ControlBlock>() <= CONTROL_SIZE);

pub fn control_name(instance: &str) -> String {
    format!("Local\\vfs_{instance}")
}

pub fn snapshot_name(instance: &str, generation: u64) -> String {
    format!("Local\\vfs_{instance}_g{generation}")
}

/// A mapped control block.
pub struct Control {
    map: Mapping,
}

impl Control {
    pub fn create(instance: &str) -> Result<Control, crate::pal::windows::sys::Win32Error> {
        let map = Mapping::create(&control_name(instance), CONTROL_SIZE)?;
        let c = Control { map };
        // Fresh mappings are zero-filled; claim them.
        let _ =
            c.block()
                .magic
                .compare_exchange(0, CONTROL_MAGIC, Ordering::AcqRel, Ordering::Acquire);
        Ok(c)
    }

    pub fn open(instance: &str) -> Result<Control, crate::pal::windows::sys::Win32Error> {
        let map = Mapping::open(&control_name(instance), CONTROL_SIZE, true)?;
        Ok(Control { map })
    }

    pub fn created(&self) -> bool {
        self.map.created()
    }

    pub fn block(&self) -> &ControlBlock {
        // SAFETY: the mapping is CONTROL_SIZE bytes, page aligned, and every
        // field is either atomic or written only under the params seqlock.
        unsafe { &*(self.map.as_ptr() as *const ControlBlock) }
    }

    pub fn generation(&self) -> u64 {
        self.block().generation.load(Ordering::Acquire)
    }

    pub fn delta_epoch(&self) -> u64 {
        self.block().delta_epoch.load(Ordering::Acquire)
    }

    pub fn read_params(&self) -> UsvfsParameters {
        let b = self.block();
        loop {
            let s1 = b.params_seq.load(Ordering::Acquire);
            if s1 & 1 == 1 {
                std::hint::spin_loop();
                continue;
            }
            // SAFETY: volatile copy of a POD struct through the UnsafeCell;
            // torn reads are detected by the seqlock and retried.
            let p = unsafe { std::ptr::read_volatile(b.params.get()) };
            std::sync::atomic::fence(Ordering::Acquire);
            if b.params_seq.load(Ordering::Relaxed) == s1 {
                return p;
            }
        }
    }

    pub fn write_params(&self, p: &UsvfsParameters) {
        let b = self.block();
        // Take the writer side: wait for an even sequence and make it odd.
        loop {
            let s = b.params_seq.load(Ordering::Relaxed);
            if s & 1 == 0
                && b.params_seq
                    .compare_exchange_weak(s, s + 1, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
            {
                break;
            }
            std::hint::spin_loop();
        }
        // SAFETY: exclusive writer section of the seqlock; writes go through
        // the UnsafeCell; readers retry on a sequence mismatch.
        unsafe { std::ptr::write_volatile(b.params.get(), *p) };
        b.params_seq.fetch_add(1, Ordering::Release);
    }

    pub fn register_process(&self, pid: u32) {
        let pids = &self.block().pids;
        if pids.iter().any(|p| p.load(Ordering::Relaxed) == pid) {
            return;
        }
        for slot in pids.iter() {
            let cur = slot.load(Ordering::Relaxed);
            if (cur == 0 || !crate::pal::windows::sys::process::is_alive(cur))
                && slot
                    .compare_exchange(cur, pid, Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
            {
                return;
            }
        }
    }

    pub fn unregister_process(&self, pid: u32) {
        for slot in self.block().pids.iter() {
            let _ = slot.compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Relaxed);
        }
    }

    pub fn processes(&self) -> Vec<u32> {
        self.block()
            .pids
            .iter()
            .map(|p| p.load(Ordering::Acquire))
            .filter(|&p| p != 0)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Shared configuration (stored in the snapshot's extra section)
// ---------------------------------------------------------------------------

/// Settings that hooked processes need. Serialised into every snapshot so a
/// generation is self-contained.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedConfig {
    /// Lower-cased executable names / paths that must not be hooked.
    pub blacklist: Vec<Vec<u16>>,
    /// (process name, library path) pairs force-loaded at injection time.
    pub forced_libraries: Vec<(Vec<u16>, Vec<u16>)>,
}

impl SharedConfig {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let put_str = |out: &mut Vec<u8>, s: &[u16]| {
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            for u in s {
                out.extend_from_slice(&u.to_le_bytes());
            }
        };
        out.extend_from_slice(&(self.blacklist.len() as u32).to_le_bytes());
        for b in &self.blacklist {
            put_str(&mut out, b);
        }
        out.extend_from_slice(&(self.forced_libraries.len() as u32).to_le_bytes());
        for (p, l) in &self.forced_libraries {
            put_str(&mut out, p);
            put_str(&mut out, l);
        }
        out
    }

    pub fn decode(mut b: &[u8]) -> SharedConfig {
        fn u32_(b: &mut &[u8]) -> Option<u32> {
            let (h, t) = b.split_first_chunk::<4>()?;
            *b = t;
            Some(u32::from_le_bytes(*h))
        }
        fn str_(b: &mut &[u8]) -> Option<Vec<u16>> {
            let n = u32_(b)? as usize;
            let bytes = b.get(..n.checked_mul(2)?)?;
            *b = &b[n * 2..];
            Some(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&c| u16::from_le_bytes(c))
                    .collect(),
            )
        }
        let mut c = SharedConfig::default();
        let parse = |b: &mut &[u8], c: &mut SharedConfig| -> Option<()> {
            for _ in 0..u32_(b)? {
                c.blacklist.push(str_(b)?);
            }
            for _ in 0..u32_(b)? {
                let p = str_(b)?;
                let l = str_(b)?;
                c.forced_libraries.push((p, l));
            }
            Some(())
        };
        let _ = parse(&mut b, &mut c);
        c
    }

    /// usvfs `executableBlacklisted`: match the application name or the
    /// command line against the blacklist, case-insensitively by suffix.
    pub fn is_blacklisted(&self, app: &[u16], cmd: &[u16]) -> bool {
        let fa = crate::os::windows::path::fold(app);
        let fc = crate::os::windows::path::fold(cmd);
        self.blacklist.iter().any(|b| {
            let fb = crate::os::windows::path::fold(b);
            !fb.is_empty() && (fa.ends_with(&fb) || contains(&fc, &fb))
        })
    }

    pub fn libraries_for(&self, exe_name: &[u16]) -> Vec<Vec<u16>> {
        self.forced_libraries
            .iter()
            .filter(|(p, _)| crate::os::windows::path::eq_ci(p, exe_name))
            .map(|(_, l)| l.clone())
            .collect()
    }
}

fn contains(hay: &[u16], needle: &[u16]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[cfg(feature = "log")]
#[path = "log_ring.rs"]
mod log_ring;
#[cfg(feature = "log")]
pub use log_ring::{LOG_NAME, LogRing};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os::windows::path::utf16;

    #[test]
    fn config_roundtrip() {
        let c = SharedConfig {
            blacklist: vec![utf16("bad.exe")],
            forced_libraries: vec![(utf16("game.exe"), utf16(r"C:\x\lib.dll"))],
        };
        let d = SharedConfig::decode(&c.encode());
        assert_eq!(c, d);
        assert!(d.is_blacklisted(&utf16(r"C:\Tools\BAD.EXE"), &[]));
        assert!(!d.is_blacklisted(&utf16(r"C:\Tools\good.exe"), &[]));
        assert_eq!(d.libraries_for(&utf16("GAME.exe")).len(), 1);
        assert_eq!(SharedConfig::decode(&[1, 2]), SharedConfig::default());
    }
}
