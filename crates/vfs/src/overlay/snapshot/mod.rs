//! Zero-copy, read-only view over a snapshot blob.
//!
//! The blob is fully validated once in [`Snapshot::from_bytes`]; afterwards
//! every access is plain indexing into already-checked slices, so lookups in
//! the hook hot path need no further validation.

mod node;
mod prefixes;
mod validate;

pub use self::node::NodeRef;

use crate::os::windows::path::{PathHasher, SEP, fold_unit, hash_folded};

use self::validate::section;
use crate::overlay::format::{Header, InvEntry, MAGIC, NONE, RawNode, StrRef, VERSION};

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

        validate::tables(nodes, buckets, inverse, strings)?;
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
        let mut prefixes: prefixes::Prefixes = Default::default();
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

#[cfg(test)]
mod roundtrip;
#[cfg(test)]
mod tests;
