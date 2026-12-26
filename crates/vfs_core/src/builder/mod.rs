// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/usvfs.cpp

//! Mutable controller-side overlay tree and snapshot serialisation.
//!
//! * this file: the tree ([`OverlayBuilder`]) and its queries;
//! * `link`: adding files, directories and links;
//! * `build`: freezing the tree into a [`SnapshotBlob`].

mod blob;
mod build;
mod link;

pub use self::blob::SnapshotBlob;

use std::collections::HashMap;
use std::fmt::Write as _;

use vfs_path::{SEP, display, fold, normalize_dos};

use crate::format::{ATTR_DIRECTORY, Metadata, NONE, NodeFlags};

/// Errors reported by link operations. They map onto Win32 error codes in the
/// ABI layer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("path is not an absolute DOS path")]
    InvalidPath,
    #[error("a parent directory exists neither virtually nor physically")]
    PathNotFound,
    #[error("destination already exists")]
    AlreadyExists,
    #[error("a file is in the way of a directory")]
    NotADirectory,
}

#[derive(Debug, Clone)]
struct BNode {
    /// Original-case final component.
    name: Box<[u16]>,
    parent: u32,
    children: Vec<u32>,
    flags: NodeFlags,
    /// Normalised DOS source path; `None` = backed by the physical path at
    /// the virtual location (dummy directory).
    source: Option<Box<[u16]>>,
    meta: Metadata,
}

/// The controller-side overlay tree.
///
/// Node 0 is the virtual root above all drives. Lookups go through a single
/// `(parent, folded name)` index, so linking a recursive directory never
/// re-hashes full paths.
#[derive(Debug, Clone)]
pub struct OverlayBuilder {
    nodes: Vec<BNode>,
    index: HashMap<(u32, Box<[u16]>), u32>,
    /// Number of live nodes (nodes are never physically removed, only on clear).
    live: usize,
}

impl Default for OverlayBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Root node id.
pub const ROOT: u32 = 0;

impl OverlayBuilder {
    pub fn new() -> Self {
        let mut b = OverlayBuilder {
            nodes: Vec::new(),
            index: HashMap::new(),
            live: 0,
        };
        b.clear();
        b
    }

    /// Remove every mapping (`usvfsClearVirtualMappings`).
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.index.clear();
        self.nodes.push(BNode {
            name: Box::new([]),
            parent: NONE,
            children: Vec::new(),
            flags: NodeFlags::DIR,
            source: None,
            meta: Metadata {
                attributes: ATTR_DIRECTORY,
                ..Default::default()
            },
        });
        self.live = 1;
    }

    /// Rebuild a mutable tree from a published snapshot (used when a second
    /// controller connects to an existing VFS instance).
    pub fn from_snapshot(snap: &crate::Snapshot<'_>) -> Self {
        let mut b = OverlayBuilder::new();
        let mut stack = vec![(snap.root(), ROOT)];
        let mut src = Vec::new();
        while let Some((node, id)) = stack.pop() {
            for c in node.children() {
                src.clear();
                let has = c.write_source_dos(&mut src);
                let fl = c.flags() & NodeFlags::TARGET;
                let nid = b.add_child(
                    id,
                    c.name(),
                    c.is_dir(),
                    has.then_some(&src[..]),
                    c.metadata(),
                    fl,
                );
                if c.is_dir() {
                    stack.push((c, nid));
                }
            }
        }
        b
    }

    /// Number of nodes including the root.
    pub fn len(&self) -> usize {
        self.live
    }

    pub fn is_empty(&self) -> bool {
        self.live <= 1
    }

    pub fn is_dir(&self, id: u32) -> bool {
        self.nodes[id as usize].flags.contains(NodeFlags::DIR)
    }

    pub fn source(&self, id: u32) -> Option<&[u16]> {
        self.nodes[id as usize].source.as_deref()
    }

    pub fn child(&self, parent: u32, name: &[u16]) -> Option<u32> {
        self.index
            .get(&(parent, fold(name).into_boxed_slice()))
            .copied()
    }

    /// Split a normalised DOS path into components; a UNC root becomes a
    /// single `\\server` component.
    fn components(dos: &[u16]) -> Vec<&[u16]> {
        let mut out = Vec::new();
        let mut rest = dos;
        if rest.len() >= 2 && rest[0] == SEP && rest[1] == SEP {
            let end = rest[2..]
                .iter()
                .position(|&u| u == SEP)
                .map_or(rest.len(), |p| p + 2);
            out.push(&rest[..end]);
            rest = if end < rest.len() {
                &rest[end + 1..]
            } else {
                &[]
            };
        }
        out.extend(rest.split(|&u| u == SEP).filter(|c| !c.is_empty()));
        out
    }

    /// Look up a DOS path (any form accepted by [`normalize_dos`]).
    pub fn lookup(&self, path: &[u16]) -> Option<u32> {
        let dos = normalize_dos(path)?;
        let mut cur = ROOT;
        for c in Self::components(&dos) {
            cur = self.child(cur, c)?;
        }
        Some(cur)
    }

    /// Full original-case virtual DOS path of a node.
    pub fn virtual_path(&self, id: u32) -> Vec<u16> {
        let mut chain = Vec::new();
        let mut cur = id;
        while cur != ROOT && cur != NONE {
            chain.push(cur);
            cur = self.nodes[cur as usize].parent;
        }
        let mut out = Vec::new();
        for (i, &n) in chain.iter().rev().enumerate() {
            if i > 0 {
                out.push(SEP);
            }
            out.extend_from_slice(&self.nodes[n as usize].name);
        }
        out
    }

    /// Human readable tree (`usvfsCreateVFSDump`).
    pub fn dump(&self) -> String {
        let mut out = String::new();
        self.dump_rec(ROOT, 0, &mut out);
        out
    }

    fn dump_rec(&self, id: u32, depth: usize, out: &mut String) {
        let n = &self.nodes[id as usize];
        if id != ROOT {
            let _ = write!(
                out,
                "{:indent$}{}",
                "",
                display(&n.name),
                indent = depth * 2
            );
            if n.flags.contains(NodeFlags::DIR) {
                out.push('\\');
            }
            if let Some(src) = &n.source {
                let _ = write!(out, " -> {}", display(src));
            }
            if n.flags.contains(NodeFlags::CREATE_TARGET) {
                out.push_str(" [create target]");
            }
            if n.flags.contains(NodeFlags::COPY_ON_WRITE) {
                out.push_str(" [copy on write]");
            }
            out.push('\n');
        }
        let mut kids = n.children.clone();
        kids.sort_by_cached_key(|&k| fold(&self.nodes[k as usize].name));
        for k in kids {
            self.dump_rec(k, depth + usize::from(id != ROOT), out);
        }
    }
}
