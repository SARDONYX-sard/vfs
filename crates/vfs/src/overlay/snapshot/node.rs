//! [`NodeRef`]: one node of a snapshot (a file or directory of the virtual
//! tree) and its accessors.

use crate::os::windows::path::{SEP, fold_unit};

use super::Snapshot;
use crate::overlay::format::{Metadata, NONE, NodeFlags, RawNode};

/// A node inside a [`Snapshot`].
#[derive(Clone, Copy)]
pub struct NodeRef<'a> {
    pub(super) snap: Snapshot<'a>,
    pub(super) idx: u32,
    pub(super) raw: &'a RawNode,
}

impl std::fmt::Debug for NodeRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut p = Vec::new();
        self.write_virtual_path(&mut p);
        f.debug_struct("NodeRef")
            .field("idx", &self.idx)
            .field("path", &crate::os::windows::path::display(&p))
            .field("flags", &self.flags())
            .finish()
    }
}

impl<'a> NodeRef<'a> {
    pub fn index(&self) -> u32 {
        self.idx
    }

    pub fn flags(&self) -> NodeFlags {
        NodeFlags::from_bits_retain(self.raw.flags)
    }

    pub fn is_dir(&self) -> bool {
        self.flags().contains(NodeFlags::DIR)
    }

    /// Original-case final component.
    pub fn name(&self) -> &'a [u16] {
        self.snap.str(self.raw.name)
    }

    pub fn metadata(&self) -> Metadata {
        let r = self.raw;
        Metadata {
            attributes: r.attributes,
            size: r.size,
            creation: r.creation,
            last_access: r.last_access,
            last_write: r.last_write,
            change: r.change,
        }
    }

    pub fn parent(&self) -> Option<NodeRef<'a>> {
        (self.raw.parent != NONE).then(|| self.snap.node(self.raw.parent))
    }

    pub fn children(&self) -> impl ExactSizeIterator<Item = NodeRef<'a>> + 'a {
        let snap = self.snap;
        let first = self.raw.first_child;
        (0..self.raw.child_count).map(move |i| snap.node(first + i))
    }

    /// Child by folded name (binary search, children are sorted).
    pub fn child(&self, folded_name: &[u16]) -> Option<NodeRef<'a>> {
        let first = self.raw.first_child as usize;
        let kids = &self.snap.nodes[first..first + self.raw.child_count as usize];
        let snap = self.snap;
        kids.binary_search_by(|k| {
            let name = snap.str(k.name);
            name.iter()
                .map(|&u| fold_unit(u))
                .cmp(folded_name.iter().copied())
        })
        .ok()
        .map(|i| snap.node((first + i) as u32))
    }

    pub fn has_source(&self) -> bool {
        self.flags()
            .intersects(NodeFlags::SOURCE_EXPLICIT | NodeFlags::SOURCE_DERIVED)
    }

    /// Nearest node (self or ancestor) that is a create target.
    pub fn create_target(&self) -> Option<NodeRef<'a>> {
        (self.raw.create_target != NONE).then(|| self.snap.node(self.raw.create_target))
    }

    /// Append the physical source in DOS form (`D:\mods\a\x.dds`).
    /// Returns `false` (leaving `out` untouched) if the node has no source.
    pub fn write_source_dos(&self, out: &mut Vec<u16>) -> bool {
        let fl = self.flags();
        if fl.contains(NodeFlags::SOURCE_EXPLICIT) {
            out.extend_from_slice(self.snap.str(self.raw.source));
            true
        } else if fl.contains(NodeFlags::SOURCE_DERIVED) {
            let Some(parent) = self.parent() else {
                return false;
            };
            let mark = out.len();
            if !parent.write_source_dos(out) {
                out.truncate(mark);
                return false;
            }
            out.push(SEP);
            out.extend_from_slice(self.name());
            true
        } else {
            false
        }
    }

    /// Append the physical source in NT form (`\??\D:\mods\a\x.dds`).
    pub fn write_source_nt(&self, out: &mut Vec<u16>) -> bool {
        let mark = out.len();
        out.extend_from_slice(&[b'\\' as u16, b'?' as u16, b'?' as u16, b'\\' as u16]);
        let dos_start = out.len();
        if !self.write_source_dos(out) {
            out.truncate(mark);
            return false;
        }
        // UNC: `\??\` + `\\srv\x` -> `\??\UNC\srv\x`
        if out.len() >= dos_start + 2 && out[dos_start] == SEP && out[dos_start + 1] == SEP {
            out.splice(
                dos_start..dos_start + 2,
                [b'U' as u16, b'N' as u16, b'C' as u16, SEP],
            );
        }
        true
    }

    /// Append the original-case virtual DOS path.
    pub fn write_virtual_path(&self, out: &mut Vec<u16>) {
        if let Some(p) = self.parent() {
            if p.idx != 0 {
                p.write_virtual_path(out);
                out.push(SEP);
            }
            out.extend_from_slice(self.name());
        }
    }
}
