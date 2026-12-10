//! Handles opened through a redirect.
//!
//! Needed to report the virtual name of a redirected handle
//! (`NtQueryInformationFile`, `NtQueryObject`), to rename it, and to notice
//! that a virtual file was deleted when its handle is closed.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use vfs_win::nt::HANDLE;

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
