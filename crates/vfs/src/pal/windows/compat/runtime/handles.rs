//! Handles opened through a redirect.
//!
//! Needed to report the virtual name of a redirected handle
//! (`NtQueryInformationFile`, `NtQueryObject`), to rename it, and to notice
//! that a virtual file was deleted when its handle is closed. A handle
//! duplicated into another hooked process is handed over through the delta
//! log (`crate::pal::windows::compat::delta::KIND_HANDLE`).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::pal::windows::sys::nt::HANDLE;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessId, GetProcessTimes};

use crate::pal::windows::compat::delta::ProcessId;

const SHARDS: usize = 16;

/// What we know about a redirected handle.
#[derive(Debug, Clone)]
pub struct Tracked {
    /// Original-case virtual DOS path.
    pub virtual_path: Vec<u16>,
    /// Physical DOS path the handle was opened on.
    pub real_path: Vec<u16>,
    pub is_dir: bool,
    /// Opened with `DELETE` access or `FILE_DELETE_ON_CLOSE`.
    pub delete_intent: bool,
}

/// Identify the process behind a process handle (`None` if the handle lacks
/// `PROCESS_QUERY_LIMITED_INFORMATION` or is not a process handle).
///
/// # Safety
/// `process` must be a handle owned by the caller for the duration of the
/// call (or a pseudo handle), so it cannot be closed and reused meanwhile.
pub unsafe fn process_id(process: HANDLE) -> Option<ProcessId> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: caller contract for `process`; both calls only fail for an
    // unsuitable handle; the out pointers are valid locals.
    let (pid, ok) = unsafe {
        (
            GetProcessId(process),
            GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user),
        )
    };
    (pid != 0 && ok != 0).then(|| ProcessId {
        pid,
        created: u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime),
    })
}

/// This process.
pub fn current_process_id() -> ProcessId {
    // SAFETY: the current-process pseudo handle is always valid.
    unsafe { process_id(GetCurrentProcess()) }.unwrap_or(ProcessId {
        pid: std::process::id(),
        created: 0,
    })
}

#[derive(Default)]
pub struct HandleTable {
    shards: [RwLock<FxHashMap<usize, Arc<Tracked>>>; SHARDS],
    count: AtomicUsize,
}

#[inline]
fn shard(h: HANDLE) -> usize {
    // Handles are multiples of 4.
    ((h as usize) >> 2) % SHARDS
}

impl HandleTable {
    pub fn insert(&self, h: HANDLE, t: Tracked) {
        let prev = self.shards[shard(h)]
            .write()
            .insert(h as usize, Arc::new(t));
        if prev.is_none() {
            self.count.fetch_add(1, Ordering::Release);
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.count.load(Ordering::Acquire) == 0
    }

    #[inline]
    pub fn get(&self, h: HANDLE) -> Option<Arc<Tracked>> {
        if self.is_empty() {
            return None;
        }
        self.shards[shard(h)].read().get(&(h as usize)).cloned()
    }

    /// Replace the information of a tracked handle (after a rename).
    pub fn update(&self, h: HANDLE, t: Tracked) {
        if let Some(slot) = self.shards[shard(h)].write().get_mut(&(h as usize)) {
            *slot = Arc::new(t);
        }
    }

    #[inline]
    pub fn take(&self, h: HANDLE) -> Option<Arc<Tracked>> {
        if self.is_empty() {
            return None;
        }
        let t = self.shards[shard(h)].write().remove(&(h as usize));
        if t.is_some() {
            self.count.fetch_sub(1, Ordering::Release);
        }
        t
    }
}
