//! Validation of a snapshot blob ([`super::Snapshot::from_bytes`]).
//!
//! A snapshot lives in shared memory that other processes could have written
//! to, so every index and string reference is checked once when the blob is
//! mapped; lookups afterwards index without checks.

use super::FormatError;
use crate::overlay::format::{InvEntry, NONE, NodeFlags, RawNode, StrRef};

/// The `count` items of type `T` at byte offset `off`, bounds and alignment
/// checked.
pub(super) fn section<'a, T: bytemuck::Pod>(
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

/// Structural checks of the tables: tree links point inside the node array
/// (parents before children, children contiguous), string references inside
/// the pool, hash buckets and inverse entries at existing nodes.
pub(super) fn tables(
    nodes: &[RawNode],
    buckets: &[u32],
    inverse: &[InvEntry],
    strings: &[u16],
) -> Result<(), FormatError> {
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
            || (n.first_child > i && (n.first_child as u64 + n.child_count as u64) <= count as u64);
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
    Ok(())
}
