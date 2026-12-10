//! Zero-copy, read-only view over a snapshot blob.
//!
//! The blob is fully validated once in [`Snapshot::from_bytes`]; afterwards
//! every access is plain indexing into already-checked slices, so lookups in
//! the hook hot path need no further validation.

use vfs_path::{PathHasher, SEP, fold_unit, hash_folded};

use crate::format::{Header, InvEntry, MAGIC, Metadata, NONE, NodeFlags, RawNode, StrRef, VERSION};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    #[error("snapshot is truncated or misaligned")]
    Truncated,
    #[error("bad magic or unsupported version")]
    BadMagic,
    #[error("section {0} out of bounds")]
    BadSection(&'static str),
    #[error("node {0} is corrupt")]
    BadNode(u32),
}

/// Read-only snapshot view.
#[derive(Clone, Copy)]
pub struct Snapshot<'a> {
    header: &'a Header,
    nodes: &'a [RawNode],
    buckets: &'a [u32],
    inverse: &'a [InvEntry],
    strings: &'a [u16],
    extra: &'a [u8],
}

impl std::fmt::Debug for Snapshot<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("generation", &self.header.generation)
            .field("nodes", &self.nodes.len())
            .finish()
    }
}

fn section<'a, T: bytemuck::Pod>(
    bytes: &'a [u8],
    off: u32,
    count: usize,
    name: &'static str,
) -> Result<&'a [T], FormatError> {
    let off = off as usize;
    let len = count
        .checked_mul(size_of::<T>())
        .ok_or(FormatError::BadSection(name))?;
    let end = off.checked_add(len).ok_or(FormatError::BadSection(name))?;
    let sub = bytes.get(off..end).ok_or(FormatError::BadSection(name))?;
    bytemuck::try_cast_slice(sub).map_err(|_| FormatError::BadSection(name))
}

impl<'a> Snapshot<'a> {
    /// Validate and wrap a blob. `bytes` must be 8-byte aligned.
    pub fn from_bytes(bytes: &'a [u8]) -> Result<Self, FormatError> {
        let hb = bytes
            .get(..size_of::<Header>())
            .ok_or(FormatError::Truncated)?;
        let header: &Header = bytemuck::try_from_bytes(hb).map_err(|_| FormatError::Truncated)?;
        if header.magic != MAGIC || header.version != VERSION {
            return Err(FormatError::BadMagic);
        }
        if header.total_len as usize > bytes.len() {
            return Err(FormatError::Truncated);
        }
        let bytes = &bytes[..header.total_len as usize];
        let nodes: &[RawNode] =
            section(bytes, header.nodes_off, header.node_count as usize, "nodes")?;
        let buckets: &[u32] = section(
            bytes,
            header.buckets_off,
            header.bucket_count as usize,
            "buckets",
        )?;
        let inverse: &[InvEntry] = section(
            bytes,
            header.inverse_off,
            header.inverse_count as usize,
            "inverse",
        )?;
        let strings: &[u16] = section(
            bytes,
            header.strings_off,
            header.strings_len as usize,
            "strings",
        )?;
        let extra: &[u8] = section(bytes, header.extra_off, header.extra_len as usize, "extra")?;

        if nodes.is_empty()
            || !buckets.len().is_power_of_two()
            || !inverse.len().is_power_of_two()
            || buckets.len() < nodes.len()
        {
            return Err(FormatError::BadSection("tables"));
        }
        let count = nodes.len() as u32;
        let str_ok = |r: StrRef| {
            (r.off as usize)
                .checked_add(r.len as usize)
                .is_some_and(|e| e <= strings.len())
        };
        for (i, n) in nodes.iter().enumerate() {
            let i = i as u32;
            let fl = NodeFlags::from_bits(n.flags).ok_or(FormatError::BadNode(i))?;
            let parent_ok = if i == 0 {
                n.parent == NONE
            } else {
                n.parent < i
            };
            let children_ok = n.child_count == 0
                || (n.first_child > i
                    && (n.first_child as u64 + n.child_count as u64) <= count as u64);
            let ct_ok = n.create_target == NONE || n.create_target <= i;
            let src_ok = !fl.contains(NodeFlags::SOURCE_EXPLICIT) || n.source.len > 0;
            let derived_ok = !fl.contains(NodeFlags::SOURCE_DERIVED) || i != 0;
            if !(parent_ok
                && children_ok
                && ct_ok
                && src_ok
                && derived_ok
                && str_ok(n.name)
                && str_ok(n.source))
            {
                return Err(FormatError::BadNode(i));
            }
        }
        if buckets.iter().any(|&b| b > count) {
            return Err(FormatError::BadSection("buckets"));
        }
        if inverse.iter().any(|e| e.node != NONE && e.node >= count) {
            return Err(FormatError::BadSection("inverse"));
        }
        Ok(Snapshot {
            header,
            nodes,
            buckets,
            inverse,
            strings,
            extra,
        })
    }

    /// Wrap a blob previously accepted by [`Self::from_bytes`] without
    /// re-validating every node (only the header and section bounds).
    ///
    /// # Safety
    /// `bytes` must be identical to a blob that passed [`Self::from_bytes`].
    pub unsafe fn from_validated(bytes: &'a [u8]) -> Self {
        let header: &Header = bytemuck::from_bytes(&bytes[..size_of::<Header>()]);
        let sec = |off: u32, len: usize| &bytes[off as usize..off as usize + len];
        Snapshot {
            header,
            nodes: bytemuck::cast_slice(sec(
                header.nodes_off,
                header.node_count as usize * size_of::<RawNode>(),
            )),
            buckets: bytemuck::cast_slice(sec(
                header.buckets_off,
                header.bucket_count as usize * 4,
            )),
            inverse: bytemuck::cast_slice(sec(
                header.inverse_off,
                header.inverse_count as usize * size_of::<InvEntry>(),
            )),
            strings: bytemuck::cast_slice(sec(header.strings_off, header.strings_len as usize * 2)),
            extra: sec(header.extra_off, header.extra_len as usize),
        }
    }

    pub fn generation(&self) -> u64 {
        self.header.generation
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn extra(&self) -> &'a [u8] {
        self.extra
    }

    pub fn root(&self) -> NodeRef<'a> {
        self.node(0)
    }

    pub fn node(&self, idx: u32) -> NodeRef<'a> {
        NodeRef {
            snap: *self,
            idx,
            raw: &self.nodes[idx as usize],
        }
    }

    fn str(&self, r: StrRef) -> &'a [u16] {
        &self.strings[r.off as usize..(r.off + r.len) as usize]
    }

    /// Look up a folded DOS key (`C:\GAME\DATA\X.DDS`).
    #[inline]
    pub fn lookup(&self, folded: &[u16]) -> Option<NodeRef<'a>> {
        self.lookup_hashed(folded, hash_folded(folded))
    }

    /// Look up with a precomputed hash (see [`PathHasher`]).
    pub fn lookup_hashed(&self, folded: &[u16], hash: u64) -> Option<NodeRef<'a>> {
        if folded.is_empty() {
            return None;
        }
        let mask = self.buckets.len() - 1;
        let mut b = (hash as usize) & mask;
        loop {
            let v = self.buckets[b];
            if v == 0 {
                return None;
            }
            let idx = v - 1;
            if self.nodes[idx as usize].hash == hash && self.verify(idx, folded) {
                return Some(self.node(idx));
            }
            b = (b + 1) & mask;
        }
    }

    /// Check that node `idx` spells exactly `folded` by walking to the root.
    fn verify(&self, mut idx: u32, folded: &[u16]) -> bool {
        let mut end = folded.len();
        loop {
            let n = &self.nodes[idx as usize];
            let name = self.str(n.name);
            if name.len() > end {
                return false;
            }
            let start = end - name.len();
            if !folded[start..end]
                .iter()
                .zip(name)
                .all(|(&q, &c)| q == fold_unit(c))
            {
                return false;
            }
            if n.parent == 0 {
                return start == 0;
            }
            if start == 0 || folded[start - 1] != SEP {
                return false;
            }
            end = start - 1;
            idx = n.parent;
        }
    }

    /// Find the deepest existing node along `folded` (the node itself, or its
    /// closest virtual ancestor) and the length of the prefix it matched.
    pub fn deepest(&self, folded: &[u16]) -> Option<(NodeRef<'a>, usize)> {
        // Hash every prefix that ends right before a separator in one pass.
        let mut h = PathHasher::new();
        let mut prefixes: smallvec_like::Prefixes = Default::default();
        for (i, &u) in folded.iter().enumerate() {
            if u == SEP {
                prefixes.push(i, h.finish());
            }
            h.push(u);
        }
        if let Some(n) = self.lookup_hashed(folded, h.finish()) {
            return Some((n, folded.len()));
        }
        for &(end, hash) in prefixes.iter().rev() {
            if let Some(n) = self.lookup_hashed(&folded[..end], hash) {
                return Some((n, end));
            }
        }
        None
    }

    /// Look a source path (folded DOS form) up in the inverse table.
    pub fn inverse_lookup(&self, folded_source: &[u16], buf: &mut Vec<u16>) -> Option<NodeRef<'a>> {
        let hash = hash_folded(folded_source);
        let mask = self.inverse.len() - 1;
        let mut b = (hash as usize) & mask;
        loop {
            let e = self.inverse[b];
            if e.node == NONE {
                return None;
            }
            if e.hash == hash {
                let n = self.node(e.node);
                buf.clear();
                if n.write_source_dos(buf)
                    && buf.len() == folded_source.len()
                    && buf
                        .iter()
                        .zip(folded_source)
                        .all(|(&a, &q)| fold_unit(a) == q)
                {
                    return Some(n);
                }
            }
            b = (b + 1) & mask;
        }
    }
}

/// Tiny inline vector of `(prefix_end, hash)` used by [`Snapshot::deepest`].
mod smallvec_like {
    #[derive(Default)]
    pub struct Prefixes {
        inline: [(usize, u64); 32],
        len: usize,
        spill: Vec<(usize, u64)>,
    }

    impl Prefixes {
        pub fn push(&mut self, end: usize, hash: u64) {
            if self.len < self.inline.len() {
                self.inline[self.len] = (end, hash);
                self.len += 1;
            } else {
                if self.spill.is_empty() {
                    self.spill.extend_from_slice(&self.inline);
                }
                self.spill.push((end, hash));
            }
        }

        pub fn iter(&self) -> std::slice::Iter<'_, (usize, u64)> {
            if self.spill.is_empty() {
                self.inline[..self.len].iter()
            } else {
                self.spill.iter()
            }
        }
    }
}

/// A node inside a [`Snapshot`].
#[derive(Clone, Copy)]
pub struct NodeRef<'a> {
    snap: Snapshot<'a>,
    idx: u32,
    raw: &'a RawNode,
}

impl std::fmt::Debug for NodeRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut p = Vec::new();
        self.write_virtual_path(&mut p);
        f.debug_struct("NodeRef")
            .field("idx", &self.idx)
            .field("path", &vfs_path::display(&p))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OverlayBuilder;
    use crate::format::ATTR_DIRECTORY;
    use vfs_path::{display, fold, utf16};

    fn dir_meta() -> Metadata {
        Metadata {
            attributes: ATTR_DIRECTORY,
            ..Default::default()
        }
    }

    fn file_meta(size: u64) -> Metadata {
        Metadata {
            attributes: 0x20,
            size,
            ..Default::default()
        }
    }

    /// Pretend C:\Game and C:\Game\Data exist physically.
    fn physical(p: &[u16]) -> Option<Metadata> {
        let s = display(p).to_ascii_uppercase();
        matches!(s.as_str(), r"C:\GAME" | r"C:\GAME\DATA").then(dir_meta)
    }

    fn sample() -> OverlayBuilder {
        let mut b = OverlayBuilder::new();
        // mod A: Data\a.esp, Data\textures\x.dds
        let a = b
            .link_dir(
                &utf16(r"D:\mods\A"),
                &utf16(r"C:\Game\Data"),
                dir_meta(),
                false,
                &mut physical,
            )
            .unwrap();
        b.add_child(
            a,
            &utf16("a.esp"),
            false,
            Some(&utf16(r"D:\mods\A\a.esp")),
            file_meta(1),
            Default::default(),
        );
        let t = b.add_child(
            a,
            &utf16("textures"),
            true,
            Some(&utf16(r"D:\mods\A\textures")),
            dir_meta(),
            Default::default(),
        );
        b.add_child(
            t,
            &utf16("x.dds"),
            false,
            Some(&utf16(r"D:\mods\A\textures\x.dds")),
            file_meta(2),
            Default::default(),
        );
        // mod B overrides x.dds and adds b.dll; higher priority -> linked later
        let bdir = b
            .link_dir(
                &utf16(r"D:\mods\B"),
                &utf16(r"C:\Game\Data"),
                dir_meta(),
                false,
                &mut physical,
            )
            .unwrap();
        let t2 = b.add_child(
            bdir,
            &utf16("Textures"),
            true,
            Some(&utf16(r"D:\mods\B\Textures")),
            dir_meta(),
            Default::default(),
        );
        b.add_child(
            t2,
            &utf16("X.dds"),
            false,
            Some(&utf16(r"D:\mods\B\Textures\X.dds")),
            file_meta(3),
            Default::default(),
        );
        b.add_child(
            bdir,
            &utf16("b.dll"),
            false,
            Some(&utf16(r"D:\mods\B\b.dll")),
            file_meta(4),
            Default::default(),
        );
        // overwrite as create target
        b.link_dir(
            &utf16(r"D:\overwrite"),
            &utf16(r"C:\Game\Data"),
            dir_meta(),
            true,
            &mut physical,
        )
        .unwrap();
        b
    }

    fn src(n: NodeRef<'_>) -> String {
        let mut v = Vec::new();
        assert!(n.write_source_dos(&mut v));
        display(&v)
    }

    #[test]
    fn build_and_lookup() {
        let b = sample();
        let blob = b.build(7, b"extra", &|s| display(s).ends_with(".dll"));
        let s = Snapshot::from_bytes(blob.as_bytes()).unwrap();
        assert_eq!(s.generation(), 7);
        assert_eq!(s.extra(), b"extra");

        let n = s
            .lookup(&fold(&utf16(r"c:\game\data\TEXTURES\x.DDS")))
            .unwrap();
        assert!(!n.is_dir());
        assert_eq!(n.metadata().size, 3);
        assert_eq!(src(n), r"D:\mods\B\Textures\X.dds");

        let a = s.lookup(&fold(&utf16(r"C:\Game\Data\a.esp"))).unwrap();
        // a.esp's parent (Data) now has source = overwrite -> explicit source
        assert_eq!(src(a), r"D:\mods\A\a.esp");

        let mut nt = Vec::new();
        assert!(a.write_source_nt(&mut nt));
        assert_eq!(display(&nt), r"\??\D:\mods\A\a.esp");

        let data = s.lookup(&fold(&utf16(r"C:\GAME\DATA"))).unwrap();
        assert!(data.is_dir());
        let names: Vec<_> = data.children().map(|c| display(c.name())).collect();
        assert_eq!(names, ["a.esp", "b.dll", "textures"]); // first link keeps its casing
        assert!(data.child(&fold(&utf16("B.DLL"))).is_some());
        assert!(data.child(&fold(&utf16("c.dll"))).is_none());

        let game = s.lookup(&fold(&utf16(r"C:\Game"))).unwrap();
        assert!(!game.has_source());

        assert!(
            s.lookup(&fold(&utf16(r"C:\Game\Data\missing.esp")))
                .is_none()
        );
        assert!(s.lookup(&fold(&utf16(r"C:\Game\Dat"))).is_none());
        assert!(s.lookup(&fold(&utf16(r"Game\Data"))).is_none());

        let mut vp = Vec::new();
        n.write_virtual_path(&mut vp);
        assert_eq!(display(&vp), r"C:\Game\Data\textures\x.dds");
    }

    #[test]
    fn deepest_and_create_target() {
        let b = sample();
        let blob = b.build(1, &[], &|_| false);
        let s = Snapshot::from_bytes(blob.as_bytes()).unwrap();
        let q = fold(&utf16(r"C:\Game\Data\new\sub\file.txt"));
        let (n, end) = s.deepest(&q).unwrap();
        assert_eq!(end, r"C:\Game\Data".len());
        let ct = n.create_target().unwrap();
        assert_eq!(src(ct), r"D:\overwrite");
        let t = s.lookup(&fold(&utf16(r"C:\Game\Data\Textures"))).unwrap();
        assert_eq!(t.create_target().unwrap().index(), n.index());
        let game = s.lookup(&fold(&utf16(r"C:\Game"))).unwrap();
        assert!(game.create_target().is_none());
    }

    #[test]
    fn inverse() {
        let b = sample();
        let blob = b.build(1, &[], &|s| {
            display(s).to_ascii_lowercase().ends_with(".dll")
        });
        let s = Snapshot::from_bytes(blob.as_bytes()).unwrap();
        let mut buf = Vec::new();
        let n = s
            .inverse_lookup(&fold(&utf16(r"d:\MODS\b\B.DLL")), &mut buf)
            .unwrap();
        let mut vp = Vec::new();
        n.write_virtual_path(&mut vp);
        assert_eq!(display(&vp), r"C:\Game\Data\b.dll");
        assert!(
            s.inverse_lookup(&fold(&utf16(r"D:\mods\A\a.esp")), &mut buf)
                .is_none()
        );
    }

    #[test]
    fn missing_parent_is_rejected() {
        let mut b = OverlayBuilder::new();
        let r = b.link_file(
            &utf16(r"D:\x.txt"),
            &utf16(r"C:\Nowhere\x.txt"),
            file_meta(1),
            false,
            &mut physical,
        );
        assert_eq!(r, Err(crate::LinkError::PathNotFound));
        let r = b.link_file(
            &utf16(r"D:\x.txt"),
            &utf16(r"C:\Game\x.txt"),
            file_meta(1),
            true,
            &mut physical,
        );
        assert!(r.is_ok());
        let r = b.link_file(
            &utf16(r"D:\y.txt"),
            &utf16(r"C:\Game\X.TXT"),
            file_meta(1),
            true,
            &mut physical,
        );
        assert_eq!(r, Err(crate::LinkError::AlreadyExists));
    }

    #[test]
    fn corrupt_blobs_are_rejected() {
        let b = sample();
        let blob = b.build(1, &[], &|_| false);
        let mut bytes = blob.as_bytes().to_vec();
        // keep alignment: copy into u64 storage
        let mut words = vec![0u64; bytes.len().div_ceil(8)];
        bytemuck::cast_slice_mut::<u64, u8>(&mut words)[..bytes.len()].copy_from_slice(&bytes);
        let view = &bytemuck::cast_slice::<u64, u8>(&words)[..bytes.len()];
        assert!(Snapshot::from_bytes(view).is_ok());
        assert!(Snapshot::from_bytes(&view[..view.len() / 2]).is_err());
        bytes[0] = b'X';
        bytemuck::cast_slice_mut::<u64, u8>(&mut words)[..bytes.len()].copy_from_slice(&bytes);
        let view = &bytemuck::cast_slice::<u64, u8>(&words)[..bytes.len()];
        assert_eq!(
            Snapshot::from_bytes(view).unwrap_err(),
            FormatError::BadMagic
        );
    }

    #[test]
    fn many_nodes_lookup() {
        let mut b = OverlayBuilder::new();
        let d = b
            .link_dir(
                &utf16(r"D:\m"),
                &utf16(r"C:\Game\Data"),
                dir_meta(),
                false,
                &mut physical,
            )
            .unwrap();
        for i in 0..5000 {
            let name = utf16(&format!("file{i}.dds"));
            let src = utf16(&format!(r"D:\m\file{i}.dds"));
            b.add_child(
                d,
                &name,
                false,
                Some(&src),
                file_meta(i),
                Default::default(),
            );
        }
        let blob = b.build(1, &[], &|_| false);
        let s = Snapshot::from_bytes(blob.as_bytes()).unwrap();
        for i in (0..5000).step_by(97) {
            let n = s
                .lookup(&fold(&utf16(&format!(r"C:\GAME\DATA\FILE{i}.DDS"))))
                .unwrap();
            assert_eq!(n.metadata().size, i);
            // derived source (parent has the same source dir)
            assert!(n.flags().contains(NodeFlags::SOURCE_DERIVED));
            assert_eq!(src(n), format!(r"D:\m\file{i}.dds"));
        }
    }
}

#[cfg(test)]
mod roundtrip {
    use super::*;
    use crate::OverlayBuilder;
    use vfs_path::{fold, utf16};

    #[test]
    fn builder_from_snapshot_roundtrip() {
        let mut b = OverlayBuilder::new();
        let mut phys = |_: &[u16]| {
            Some(Metadata {
                attributes: 0x10,
                ..Default::default()
            })
        };
        let d = b
            .link_dir(
                &utf16(r"D:\m"),
                &utf16(r"C:\G\Data"),
                Metadata::default(),
                true,
                &mut phys,
            )
            .unwrap();
        b.add_child(
            d,
            &utf16("x.esp"),
            false,
            Some(&utf16(r"D:\other\x.esp")),
            Metadata::default(),
            Default::default(),
        );
        let blob = b.build(3, &[], &|_| false);
        let s = Snapshot::from_bytes(blob.as_bytes()).unwrap();
        let b2 = OverlayBuilder::from_snapshot(&s);
        assert_eq!(b.dump(), b2.dump());
        // SAFETY: same blob as validated above.
        let t = unsafe { Snapshot::from_validated(blob.as_bytes()) };
        assert!(t.lookup(&fold(&utf16(r"C:\G\DATA\X.ESP"))).is_some());
    }
}
