// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/ntdll.cpp

//! Directory handle tracking and merged enumeration.
//!
//! When a directory that exists in the snapshot is opened, its handle is
//! registered here (`DirTable`). `NtQueryDirectoryFile(Ex)` on such a
//! handle (see `hooks::dir_query`) is answered from a merged listing built
//! once per handle (`listing`):
//!
//! * snapshot children (pre-merged, pre-sorted, with cached metadata),
//! * runtime-created files (dynamic overlay),
//! * the physical directory's own entries (unless the directory is virtual
//!   only), read once in bulk through the original API (`physical`).
//!
//! Virtual entries shadow physical ones with the same (folded) name.
//!
//! The caller then pages through the listing: every query copies as many
//! entries as fit into its buffer, in the layout of the requested
//! *information class* (`layout`), and remembers the position
//! (`query`).

mod layout;
mod listing;
mod physical;
mod query;

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::os::windows::path::wildcard::Pattern;
use crate::os::windows::path::{SEP, fold};
use crate::pal::windows::sys::nt::*;
use parking_lot::{Mutex, RwLock};

pub use self::layout::supported_class;
pub use self::query::query;
use super::SnapView;

/// One merged directory entry (the fields every information class needs).
#[derive(Clone)]
pub struct Entry {
    pub name: Vec<u16>,
    pub folded: Vec<u16>,
    pub attributes: u32,
    pub size: i64,
    /// Bytes allocated on disk.
    pub alloc: i64,
    /// Times are `FILETIME`s: 100 ns units since 1601-01-01 (UTC).
    pub creation: i64,
    pub access: i64,
    pub write: i64,
    pub change: i64,
    /// Size of the extended attributes.
    pub ea_size: u32,
    /// 8.3 short name (`PROGRA~1`), UTF-16; `short_len` is in bytes.
    pub short_name: [u16; 12],
    pub short_len: u8,
    pub file_id: i64,
}

impl Entry {
    /// An entry built from snapshot / runtime metadata.
    fn virtual_(name: &[u16], m: crate::overlay::Metadata) -> Entry {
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
}

/// Where a handle is in its listing.
struct Enumeration {
    entries: Vec<Entry>,
    /// Next entry to return.
    pos: usize,
    /// Filter given with the first query (`*.esp`); kept for the handle's
    /// lifetime, like the file system does.
    pattern: Pattern,
    returned_any: bool,
}

/// A tracked directory handle.
pub struct DirState {
    /// Original-case virtual DOS path.
    pub virtual_path: Vec<u16>,
    folded: Vec<u16>,
    /// Snapshot node of the directory.
    node: u32,
    /// The snapshot generation the handle was opened with.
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

/// Handle value -> tracked directory. `count` makes the common "no tracked
/// directory" case a single atomic load.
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
        self.insert_shared(handle, st);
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
    /// Signalled when the query completes (null: none).
    pub event: HANDLE,
    pub iosb: *mut IO_STATUS_BLOCK,
    pub buffer: *mut c_void,
    pub length: u32,
    /// Information class: which entry layout to write.
    pub class: u32,
    /// Return at most one entry.
    pub single: bool,
    /// Name filter (wildcards), only honoured on the first query.
    pub pattern: *const UNICODE_STRING,
    /// Start over from the first entry.
    pub restart: bool,
}

/// `base` + `\` + `name` (just `base` for an empty name), for relative opens.
pub fn join_virtual(base: &[u16], name: &[u16], out: &mut Vec<u16>) {
    out.extend_from_slice(base);
    if !name.is_empty() {
        if out.last() != Some(&SEP) {
            out.push(SEP);
        }
        out.extend_from_slice(name);
    }
}
