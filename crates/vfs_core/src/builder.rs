//! Mutable controller-side overlay tree and snapshot serialisation.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;

use vfs_path::{PathHasher, SEP, display, fold, hash_folded, normalize_dos};

use crate::format::{
    ATTR_DIRECTORY, Header, InvEntry, MAGIC, Metadata, NONE, NodeFlags, RawNode, StrRef, VERSION,
};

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
                let fl = c.flags() & NodeFlags::CREATE_TARGET;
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
    pub fn link_dir(
        &mut self,
        source: &[u16],
        destination: &[u16],
        meta: Metadata,
        create_target: bool,
        is_physical_dir: &mut dyn FnMut(&[u16]) -> Option<Metadata>,
    ) -> Result<u32, LinkError> {
        let src = normalize_dos(source).ok_or(LinkError::InvalidPath)?;
        let dst = normalize_dos(destination).ok_or(LinkError::InvalidPath)?;
        let comps = Self::components(&dst);
        let (name, parents) = comps.split_last().ok_or(LinkError::InvalidPath)?;
        if parents.is_empty() {
            // Linking onto a drive root.
            let id = self.add_child(ROOT, name, true, Some(&src), meta, NodeFlags::empty());
            self.set_create_target(id, create_target);
            return Ok(id);
        }
        let parent_path = &dst[..dst.len() - name.len() - 1];
        let parent = self.ensure_dir(parent_path, is_physical_dir)?;
        let id = self.add_child(parent, name, true, Some(&src), meta, NodeFlags::empty());
        self.set_create_target(id, create_target);
        Ok(id)
    }

    fn set_create_target(&mut self, id: u32, on: bool) {
        if on {
            self.nodes[id as usize].flags |= NodeFlags::CREATE_TARGET;
        }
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
            out.push('\n');
        }
        let mut kids = n.children.clone();
        kids.sort_by_cached_key(|&k| fold(&self.nodes[k as usize].name));
        for k in kids {
            self.dump_rec(k, depth + usize::from(id != ROOT), out);
        }
    }

    /// Freeze into an immutable snapshot blob.
    ///
    /// `inverse` decides which file nodes get a source -> virtual entry
    /// (usvfs keeps those for `.exe` / `.dll` so `GetModuleFileName` reports
    /// the virtual location).
    pub fn build(
        &self,
        generation: u64,
        extra: &[u8],
        inverse: &dyn Fn(&[u16]) -> bool,
    ) -> SnapshotBlob {
        // ---- BFS ordering, children sorted by folded name ----------------
        let n = self.nodes.len();
        let mut order: Vec<u32> = Vec::with_capacity(self.live);
        let mut new_id = vec![NONE; n];
        let mut first_child = vec![NONE; n];
        let mut queue = VecDeque::new();
        order.push(ROOT);
        new_id[ROOT as usize] = 0;
        queue.push_back(ROOT);
        while let Some(old) = queue.pop_front() {
            let mut kids = self.nodes[old as usize].children.clone();
            kids.sort_by_cached_key(|&k| fold(&self.nodes[k as usize].name));
            first_child[old as usize] = order.len() as u32;
            for k in kids {
                new_id[k as usize] = order.len() as u32;
                order.push(k);
                queue.push_back(k);
            }
        }

        // ---- strings ------------------------------------------------------
        let mut strings: Vec<u16> = Vec::new();
        let mut interned: HashMap<Vec<u16>, StrRef> = HashMap::new();
        let mut intern = |s: &[u16], strings: &mut Vec<u16>| -> StrRef {
            if s.is_empty() {
                return StrRef::default();
            }
            *interned.entry(s.to_vec()).or_insert_with(|| {
                let r = StrRef {
                    off: strings.len() as u32,
                    len: s.len() as u32,
                };
                strings.extend_from_slice(s);
                r
            })
        };

        // ---- nodes --------------------------------------------------------
        let mut raw: Vec<RawNode> = Vec::with_capacity(order.len());
        let mut hashers: Vec<PathHasher> = vec![PathHasher::new(); order.len()];
        let mut inverse_list: Vec<(u64, u32)> = Vec::new();
        let mut folded = Vec::new();
        for (new, &old) in order.iter().enumerate() {
            let b = &self.nodes[old as usize];
            let parent_new = if old == ROOT {
                NONE
            } else {
                new_id[b.parent as usize]
            };
            // incremental hash: parent state + '\' + folded name
            let mut h = if parent_new == NONE || parent_new == 0 {
                PathHasher::new()
            } else {
                let mut h = hashers[parent_new as usize];
                h.push(SEP);
                h
            };
            vfs_path::fold_into(&b.name, &mut folded);
            h.update(&folded);
            hashers[new] = h;

            let mut fl = b.flags & (NodeFlags::DIR | NodeFlags::CREATE_TARGET);
            let mut source_ref = StrRef::default();
            if let Some(src) = &b.source {
                let parent_src = if old == ROOT {
                    None
                } else {
                    self.nodes[b.parent as usize].source.as_deref()
                };
                let derived = parent_src.is_some_and(|ps| {
                    src.len() == ps.len() + 1 + b.name.len()
                        && src[..ps.len()] == *ps
                        && src[ps.len()] == SEP
                        && src[ps.len() + 1..] == *b.name
                });
                if derived {
                    fl |= NodeFlags::SOURCE_DERIVED;
                } else {
                    fl |= NodeFlags::SOURCE_EXPLICIT;
                    source_ref = intern(src, &mut strings);
                }
                if !fl.contains(NodeFlags::DIR) && inverse(src) {
                    fl |= NodeFlags::INVERSE;
                    inverse_list.push((hash_folded(&fold(src)), new as u32));
                }
            }
            let create_target = if fl.contains(NodeFlags::CREATE_TARGET) {
                new as u32
            } else if parent_new == NONE {
                NONE
            } else {
                raw[parent_new as usize].create_target
            };
            raw.push(RawNode {
                hash: if old == ROOT { 0 } else { h.finish() },
                name: intern(&b.name, &mut strings),
                source: source_ref,
                parent: parent_new,
                first_child: first_child[old as usize],
                child_count: b.children.len() as u32,
                flags: fl.bits(),
                create_target,
                attributes: b.meta.attributes,
                size: b.meta.size,
                creation: b.meta.creation,
                last_access: b.meta.last_access,
                last_write: b.meta.last_write,
                change: b.meta.change,
            });
        }

        // ---- hash table (skip the root) ----------------------------------
        let bucket_count = (raw.len().max(2) * 2).next_power_of_two();
        let mask = bucket_count - 1;
        let mut buckets = vec![0u32; bucket_count];
        for (i, r) in raw.iter().enumerate().skip(1) {
            let mut b = (r.hash as usize) & mask;
            while buckets[b] != 0 {
                b = (b + 1) & mask;
            }
            buckets[b] = i as u32 + 1;
        }

        let inverse_count = (inverse_list.len().max(1) * 2).next_power_of_two();
        let imask = inverse_count - 1;
        let mut inv = vec![
            InvEntry {
                hash: 0,
                node: NONE,
                _pad: 0
            };
            inverse_count
        ];
        for (h, node) in inverse_list {
            let mut b = (h as usize) & imask;
            while inv[b].node != NONE {
                b = (b + 1) & imask;
            }
            inv[b] = InvEntry {
                hash: h,
                node,
                _pad: 0,
            };
        }

        // ---- layout -------------------------------------------------------
        let align8 = |x: usize| (x + 7) & !7;
        let header_size = size_of::<Header>();
        let nodes_off = align8(header_size);
        let buckets_off = align8(nodes_off + raw.len() * size_of::<RawNode>());
        let inverse_off = align8(buckets_off + buckets.len() * 4);
        let strings_off = align8(inverse_off + inv.len() * size_of::<InvEntry>());
        let extra_off = align8(strings_off + strings.len() * 2);
        let total = align8(extra_off + extra.len());
        assert!(total <= u32::MAX as usize, "snapshot exceeds 4 GiB");

        let header = Header {
            magic: MAGIC,
            version: VERSION,
            header_size: header_size as u32,
            generation,
            total_len: total as u64,
            node_count: raw.len() as u32,
            bucket_count: buckets.len() as u32,
            inverse_count: inv.len() as u32,
            strings_len: strings.len() as u32,
            nodes_off: nodes_off as u32,
            buckets_off: buckets_off as u32,
            inverse_off: inverse_off as u32,
            strings_off: strings_off as u32,
            extra_off: extra_off as u32,
            extra_len: extra.len() as u32,
        };

        let mut blob = SnapshotBlob::zeroed(total);
        blob.write(0, bytemuck::bytes_of(&header));
        blob.write(nodes_off, bytemuck::cast_slice(&raw));
        blob.write(buckets_off, bytemuck::cast_slice(&buckets));
        blob.write(inverse_off, bytemuck::cast_slice(&inv));
        blob.write(strings_off, bytemuck::cast_slice(&strings));
        blob.write(extra_off, extra);
        blob
    }
}

/// An 8-byte aligned, owned snapshot.
#[derive(Clone)]
pub struct SnapshotBlob {
    words: Vec<u64>,
    len: usize,
}

impl std::fmt::Debug for SnapshotBlob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnapshotBlob")
            .field("len", &self.len)
            .finish()
    }
}

impl SnapshotBlob {
    fn zeroed(len: usize) -> Self {
        SnapshotBlob {
            words: vec![0u64; len.div_ceil(8)],
            len,
        }
    }

    fn write(&mut self, off: usize, bytes: &[u8]) {
        self.bytes_mut()[off..off + bytes.len()].copy_from_slice(bytes);
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        &mut bytemuck::cast_slice_mut::<u64, u8>(&mut self.words)[..self.len]
    }

    pub fn as_bytes(&self) -> &[u8] {
        &bytemuck::cast_slice::<u64, u8>(&self.words)[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}
