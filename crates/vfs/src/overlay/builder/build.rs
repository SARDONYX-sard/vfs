// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hookcontext.cpp

//! Freezing the builder into an immutable snapshot blob (layout in
//! `crate::overlay::format`).
//!
//! Steps:
//! 1. [`bfs_order`](OverlayBuilder::bfs_order): number the nodes breadth
//!    first with children sorted by folded name, so every directory's
//!    children are one contiguous, sorted run (listings need no sort, lookups
//!    of a child can binary search);
//! 2. [`freeze_nodes`](OverlayBuilder::freeze_nodes): one `RawNode` per node
//!    with its full-path hash, interned strings and inherited create target;
//! 3. hash tables for path -> node and source -> node;
//! 4. [`write_blob`]: lay the sections out and copy them in.

use std::collections::{HashMap, VecDeque};

use crate::os::windows::path::{PathHasher, SEP, fold, hash_folded};

use super::{BNode, OverlayBuilder, ROOT, SnapshotBlob};
use crate::overlay::format::{Header, InvEntry, MAGIC, NONE, NodeFlags, RawNode, StrRef, VERSION};

impl OverlayBuilder {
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
        let order = self.bfs_order();
        let mut strings = Strings::default();
        let (raw, inverse_list) = self.freeze_nodes(&order, &mut strings, inverse);
        let buckets = path_table(&raw);
        let inv = inverse_table(&inverse_list);
        write_blob(generation, &raw, &buckets, &inv, &strings.units, extra)
    }

    /// Breadth-first numbering of the live nodes.
    fn bfs_order(&self) -> Order {
        let n = self.nodes.len();
        let mut o = Order {
            old_ids: Vec::with_capacity(self.live),
            new_id: vec![NONE; n],
            first_child: vec![NONE; n],
        };
        let mut queue = VecDeque::from([ROOT]);
        o.old_ids.push(ROOT);
        o.new_id[ROOT as usize] = 0;
        while let Some(old) = queue.pop_front() {
            let mut kids = self.nodes[old as usize].children.clone();
            kids.sort_by_cached_key(|&k| fold(&self.nodes[k as usize].name));
            o.first_child[old as usize] = o.old_ids.len() as u32;
            for k in kids {
                o.new_id[k as usize] = o.old_ids.len() as u32;
                o.old_ids.push(k);
                queue.push_back(k);
            }
        }
        o
    }

    /// One `RawNode` per node, in BFS order, plus the `(source hash, node)`
    /// pairs of the inverse table.
    fn freeze_nodes(
        &self,
        o: &Order,
        strings: &mut Strings,
        inverse: &dyn Fn(&[u16]) -> bool,
    ) -> (Vec<RawNode>, Vec<(u64, u32)>) {
        let mut raw: Vec<RawNode> = Vec::with_capacity(o.old_ids.len());
        // Path hash state of every frozen node: a child's hash continues its
        // parent's (`parent` + `\` + folded name), so no full path is hashed.
        let mut hashers: Vec<PathHasher> = vec![PathHasher::new(); o.old_ids.len()];
        let mut inverse_list = Vec::new();
        let mut folded = Vec::new();
        for (new, &old) in o.old_ids.iter().enumerate() {
            let b = &self.nodes[old as usize];
            let parent_new = if old == ROOT {
                NONE
            } else {
                o.new_id[b.parent as usize]
            };
            let mut h = if parent_new == NONE || parent_new == 0 {
                PathHasher::new()
            } else {
                let mut h = hashers[parent_new as usize];
                h.push(SEP);
                h
            };
            crate::os::windows::path::fold_into(&b.name, &mut folded);
            h.update(&folded);
            hashers[new] = h;

            let (mut fl, source) = self.source_flags(old, b, strings);
            if let Some(src) = &b.source
                && !fl.contains(NodeFlags::DIR)
                && inverse(src)
            {
                fl |= NodeFlags::INVERSE;
                inverse_list.push((hash_folded(&fold(src)), new as u32));
            }
            // Nearest create target: this node or the parent's.
            let create_target = if fl.contains(NodeFlags::CREATE_TARGET) {
                new as u32
            } else if parent_new == NONE {
                NONE
            } else {
                raw[parent_new as usize].create_target
            };
            raw.push(RawNode {
                hash: if old == ROOT { 0 } else { h.finish() },
                name: strings.intern(&b.name),
                source,
                parent: parent_new,
                first_child: o.first_child[old as usize],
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
        (raw, inverse_list)
    }

    /// Flags of a node and its stored source. A source equal to the parent's
    /// source + `\` + name (the common case inside a linked directory) is
    /// not stored: `SOURCE_DERIVED` rebuilds it from the parent at lookup.
    fn source_flags(&self, old: u32, b: &BNode, strings: &mut Strings) -> (NodeFlags, StrRef) {
        let fl = b.flags & (NodeFlags::DIR | NodeFlags::CREATE_TARGET);
        let Some(src) = &b.source else {
            return (fl, StrRef::default());
        };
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
            (fl | NodeFlags::SOURCE_DERIVED, StrRef::default())
        } else {
            (fl | NodeFlags::SOURCE_EXPLICIT, strings.intern(src))
        }
    }
}

/// BFS numbering: `old_ids[new] = old`, `new_id[old] = new`, and the new id
/// of each old node's first child.
struct Order {
    old_ids: Vec<u32>,
    new_id: Vec<u32>,
    first_child: Vec<u32>,
}

/// The string pool: every distinct name / source stored once.
#[derive(Default)]
struct Strings {
    units: Vec<u16>,
    interned: HashMap<Vec<u16>, StrRef>,
}

impl Strings {
    fn intern(&mut self, s: &[u16]) -> StrRef {
        if s.is_empty() {
            return StrRef::default();
        }
        let units = &mut self.units;
        *self.interned.entry(s.to_vec()).or_insert_with(|| {
            let r = StrRef {
                off: units.len() as u32,
                len: s.len() as u32,
            };
            units.extend_from_slice(s);
            r
        })
    }
}

/// Open-addressing table (linear probing) of path hash -> node + 1; 0 marks
/// an empty bucket. The root is not in it. At most half full.
fn path_table(raw: &[RawNode]) -> Vec<u32> {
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
    buckets
}

/// Open-addressing table of folded source hash -> node.
fn inverse_table(list: &[(u64, u32)]) -> Vec<InvEntry> {
    let count = (list.len().max(1) * 2).next_power_of_two();
    let mask = count - 1;
    let empty = InvEntry {
        hash: 0,
        node: NONE,
        _pad: 0,
    };
    let mut inv = vec![empty; count];
    for &(hash, node) in list {
        let mut b = (hash as usize) & mask;
        while inv[b].node != NONE {
            b = (b + 1) & mask;
        }
        inv[b] = InvEntry {
            hash,
            node,
            _pad: 0,
        };
    }
    inv
}

/// Lay the sections out (each 8-byte aligned) and copy them into a blob.
fn write_blob(
    generation: u64,
    raw: &[RawNode],
    buckets: &[u32],
    inv: &[InvEntry],
    strings: &[u16],
    extra: &[u8],
) -> SnapshotBlob {
    let align8 = |x: usize| (x + 7) & !7;
    let header_size = size_of::<Header>();
    let nodes_off = align8(header_size);
    let buckets_off = align8(nodes_off + size_of_val(raw));
    let inverse_off = align8(buckets_off + buckets.len() * 4);
    let strings_off = align8(inverse_off + size_of_val(inv));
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
    blob.write(nodes_off, bytemuck::cast_slice(raw));
    blob.write(buckets_off, bytemuck::cast_slice(buckets));
    blob.write(inverse_off, bytemuck::cast_slice(inv));
    blob.write(strings_off, bytemuck::cast_slice(strings));
    blob.write(extra_off, extra);
    blob
}
