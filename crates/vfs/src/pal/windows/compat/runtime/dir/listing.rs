// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/ntdll.cpp

//! Building the merged listing of one directory.

use std::collections::HashMap;

use crate::os::windows::path::fold;
use crate::pal::windows::sys::nt::*;

use super::physical::read_physical;
use super::{DirState, Entry};
use crate::pal::windows::compat::runtime::Runtime;

/// Build the merged, sorted listing: physical entries (or `.` / `..` for a
/// virtual-only directory), overlaid by the snapshot's children, then by
/// the runtime changes.
///
/// # Safety
/// `handle` must be the open directory handle `dir` describes.
pub(super) unsafe fn build_entries(
    rt: &Runtime,
    dir: &DirState,
    handle: HANDLE,
) -> Result<Vec<Entry>, NTSTATUS> {
    let base = if dir.virtual_only {
        dot_entries()
    } else {
        // SAFETY: caller contract.
        unsafe { read_physical(handle)? }
    };
    let mut listing = Listing::new(base);
    if let Some(snap) = dir.view.snapshot() {
        for c in snap.node(dir.node).children() {
            listing.put(Entry::virtual_(c.name(), c.metadata()));
        }
    }
    for (name, src, _) in rt.changes.children_of(&dir.folded) {
        match src {
            Some(src) => {
                if let Some(m) = crate::pal::windows::sys::fs::metadata(&src) {
                    listing.put(Entry::virtual_(&name, m));
                }
            }
            None => listing.remove(&fold(&name)),
        }
    }
    Ok(listing.finish())
}

/// `.` and `..`, which the file system lists first in every directory but
/// the root.
fn dot_entries() -> Vec<Entry> {
    let m = crate::overlay::Metadata {
        attributes: crate::overlay::format::ATTR_DIRECTORY,
        ..Default::default()
    };
    let dot = b'.' as u16;
    vec![Entry::virtual_(&[dot], m), Entry::virtual_(&[dot, dot], m)]
}

/// A listing under construction.
struct Listing {
    entries: Vec<Entry>,
    /// folded name -> index in `entries`.
    by_name: HashMap<Vec<u16>, usize>,
    /// `entries[..physical_count]` came from the physical directory.
    physical_count: usize,
    /// Physical entries replaced by a virtual one, restored if that virtual
    /// mapping turns out to be removed at runtime (a deleted mod file uncovers
    /// the game's own file).
    shadowed: HashMap<Vec<u16>, Entry>,
    /// Virtual-only entries removed at runtime.
    removed: Vec<Vec<u16>>,
}

impl Listing {
    fn new(base: Vec<Entry>) -> Listing {
        let by_name = base
            .iter()
            .enumerate()
            .map(|(i, e)| (e.folded.clone(), i))
            .collect();
        Listing {
            physical_count: base.len(),
            entries: base,
            by_name,
            shadowed: HashMap::new(),
            removed: Vec::new(),
        }
    }

    /// Add a virtual entry, replacing an entry of the same name.
    fn put(&mut self, e: Entry) {
        match self.by_name.get(&e.folded) {
            Some(&i) => {
                let old = std::mem::replace(&mut self.entries[i], e);
                if i < self.physical_count {
                    self.shadowed.entry(old.folded.clone()).or_insert(old);
                }
            }
            None => {
                self.by_name.insert(e.folded.clone(), self.entries.len());
                self.entries.push(e);
            }
        }
    }

    /// A virtual mapping was removed at runtime: uncover the physical entry
    /// it shadowed, or drop it if it was virtual only.
    fn remove(&mut self, folded: &[u16]) {
        let Some(&i) = self.by_name.get(folded) else {
            return;
        };
        match self.shadowed.remove(folded) {
            Some(phys) => self.entries[i] = phys,
            None if i >= self.physical_count => self.removed.push(folded.to_vec()),
            None => {}
        }
    }

    /// The entries in NTFS-like order: `.` and `..` first, then by folded
    /// name.
    fn finish(mut self) -> Vec<Entry> {
        if !self.removed.is_empty() {
            self.entries.retain(|e| !self.removed.contains(&e.folded));
        }
        let rank = |e: &Entry| match &e.name[..] {
            [46] => 0,
            [46, 46] => 1,
            _ => 2,
        };
        self.entries
            .sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.folded.cmp(&b.folded)));
        self.entries
    }
}
