// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/usvfs.cpp
// - src/usvfs_dll/redirectiontree.cpp

//! Adding nodes: children, directories along a path, file and directory
//! links.

use vfs_path::{SEP, fold, normalize_dos};

use super::{BNode, LinkError, OverlayBuilder, ROOT};
use crate::format::{ATTR_DIRECTORY, Metadata, NodeFlags};

impl OverlayBuilder {
    /// Insert or update a child. Existing nodes keep their id and children.
    pub fn add_child(
        &mut self,
        parent: u32,
        name: &[u16],
        is_dir: bool,
        source: Option<&[u16]>,
        meta: Metadata,
        extra_flags: NodeFlags,
    ) -> u32 {
        let key = (parent, fold(name).into_boxed_slice());
        let kind = if is_dir {
            NodeFlags::DIR
        } else {
            NodeFlags::empty()
        };
        if let Some(&id) = self.index.get(&key) {
            let n = &mut self.nodes[id as usize];
            // A later link wins (higher priority).
            n.flags = (n.flags - NodeFlags::DIR) | kind | extra_flags;
            if source.is_some() {
                n.source = source.map(Into::into);
            }
            n.meta = meta;
            if !is_dir {
                n.children.clear();
            }
            return id;
        }
        let id = self.nodes.len() as u32;
        self.nodes.push(BNode {
            name: name.into(),
            parent,
            children: Vec::new(),
            flags: kind | extra_flags,
            source: source.map(Into::into),
            meta,
        });
        self.nodes[parent as usize].children.push(id);
        self.index.insert(key, id);
        self.live += 1;
        id
    }

    /// `assertPathExists` from usvfs: make sure every directory of `dir`
    /// exists virtually. Missing levels are cloned from the physical file
    /// system: if the nearest virtual ancestor has a source, the candidate is
    /// `ancestor.source\name`, otherwise the virtual path itself.
    ///
    /// `is_physical_dir` is asked for each candidate (cold path only).
    pub fn ensure_dir(
        &mut self,
        dir: &[u16],
        is_physical_dir: &mut dyn FnMut(&[u16]) -> Option<Metadata>,
    ) -> Result<u32, LinkError> {
        let dos = normalize_dos(dir).ok_or(LinkError::InvalidPath)?;
        let comps = Self::components(&dos);
        let mut cur = ROOT;
        let mut virt: Vec<u16> = Vec::with_capacity(dos.len());
        for (i, c) in comps.iter().enumerate() {
            if i > 0 {
                virt.push(SEP);
            }
            virt.extend_from_slice(c);
            if let Some(id) = self.child(cur, c) {
                if !self.is_dir(id) {
                    return Err(LinkError::NotADirectory);
                }
                cur = id;
                continue;
            }
            if cur == ROOT {
                // Drive / UNC roots are assumed to exist.
                cur = self.add_child(
                    ROOT,
                    c,
                    true,
                    None,
                    Metadata {
                        attributes: ATTR_DIRECTORY,
                        ..Default::default()
                    },
                    NodeFlags::empty(),
                );
                continue;
            }
            let (candidate, source) = match self.source(cur) {
                Some(src) => {
                    let mut p = src.to_vec();
                    p.push(SEP);
                    p.extend_from_slice(c);
                    (p.clone(), Some(p))
                }
                None => (virt.clone(), None),
            };
            let Some(meta) = is_physical_dir(&candidate) else {
                return Err(LinkError::PathNotFound);
            };
            cur = self.add_child(cur, c, true, source.as_deref(), meta, NodeFlags::empty());
        }
        Ok(cur)
    }

    /// `usvfsVirtualLinkFile`.
    pub fn link_file(
        &mut self,
        source: &[u16],
        destination: &[u16],
        meta: Metadata,
        fail_if_exists: bool,
        is_physical_dir: &mut dyn FnMut(&[u16]) -> Option<Metadata>,
    ) -> Result<u32, LinkError> {
        let src = normalize_dos(source).ok_or(LinkError::InvalidPath)?;
        let dst = normalize_dos(destination).ok_or(LinkError::InvalidPath)?;
        let comps = Self::components(&dst);
        let (name, parents) = comps.split_last().ok_or(LinkError::InvalidPath)?;
        if parents.is_empty() {
            return Err(LinkError::InvalidPath);
        }
        let parent_path = &dst[..dst.len() - name.len() - 1];
        let parent = self.ensure_dir(parent_path, is_physical_dir)?;
        if fail_if_exists && self.child(parent, name).is_some() {
            return Err(LinkError::AlreadyExists);
        }
        Ok(self.add_child(parent, name, false, Some(&src), meta, NodeFlags::empty()))
    }

    /// Non-recursive part of `usvfsVirtualLinkDirectoryStatic`. The caller
    /// enumerates the source and calls [`Self::add_child`] for the contents.
    /// `target`: [`NodeFlags::TARGET`] flags for the destination, or none.
    pub fn link_dir(
        &mut self,
        source: &[u16],
        destination: &[u16],
        meta: Metadata,
        target: NodeFlags,
        is_physical_dir: &mut dyn FnMut(&[u16]) -> Option<Metadata>,
    ) -> Result<u32, LinkError> {
        let src = normalize_dos(source).ok_or(LinkError::InvalidPath)?;
        let dst = normalize_dos(destination).ok_or(LinkError::InvalidPath)?;
        let comps = Self::components(&dst);
        let (name, parents) = comps.split_last().ok_or(LinkError::InvalidPath)?;
        if parents.is_empty() {
            // Linking onto a drive root.
            let id = self.add_child(ROOT, name, true, Some(&src), meta, NodeFlags::empty());
            self.set_target(id, target);
            return Ok(id);
        }
        let parent_path = &dst[..dst.len() - name.len() - 1];
        let parent = self.ensure_dir(parent_path, is_physical_dir)?;
        let id = self.add_child(parent, name, true, Some(&src), meta, NodeFlags::empty());
        self.set_target(id, target);
        Ok(id)
    }

    /// The last link of a create target decides whether it copies on write.
    fn set_target(&mut self, id: u32, target: NodeFlags) {
        if target.contains(NodeFlags::CREATE_TARGET) {
            let flags = &mut self.nodes[id as usize].flags;
            flags.remove(NodeFlags::TARGET);
            flags.insert(target & NodeFlags::TARGET);
        }
    }
}
