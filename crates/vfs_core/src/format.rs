//! On-disk / in-shared-memory snapshot layout.
//!
//! ```text
//! +-----------------+  offset 0, 8-byte aligned
//! | Header          |
//! +-----------------+  nodes_off
//! | RawNode[count]  |  BFS order; children of a node are contiguous and
//! |                 |  sorted by folded name. Node 0 is the virtual root.
//! +-----------------+  buckets_off
//! | u32[buckets]    |  open addressing (linear probe), value = node + 1
//! +-----------------+  inverse_off
//! | InvEntry[inv]   |  open addressing, source path -> node (exe/dll only)
//! +-----------------+  strings_off
//! | u16[strings]    |  interned names + explicit source paths (DOS form)
//! +-----------------+  extra_off
//! | u8[extra]       |  opaque payload for the embedding layer
//! +-----------------+
//! ```
//!
//! All integers are native-endian (the snapshot never leaves the machine).

use bytemuck::{Pod, Zeroable};

/// Magic bytes at the start of every snapshot.
pub const MAGIC: [u8; 8] = *b"VFSSNAP\x01";
/// Format version, bumped on any layout change.
pub const VERSION: u32 = 1;
/// Sentinel for "no node".
pub const NONE: u32 = u32::MAX;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct Header {
    pub magic: [u8; 8],
    pub version: u32,
    pub header_size: u32,
    pub generation: u64,
    pub total_len: u64,
    pub node_count: u32,
    pub bucket_count: u32,
    pub inverse_count: u32,
    pub strings_len: u32,
    pub nodes_off: u32,
    pub buckets_off: u32,
    pub inverse_off: u32,
    pub strings_off: u32,
    pub extra_off: u32,
    pub extra_len: u32,
}

/// Reference into the string pool (UTF-16 units).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct StrRef {
    pub off: u32,
    pub len: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct RawNode {
    /// `hash_folded` of the full folded virtual path.
    pub hash: u64,
    /// Original-case final component (`C:` for drive nodes).
    pub name: StrRef,
    /// Explicit source (DOS form), valid with `flags::SOURCE_EXPLICIT`.
    pub source: StrRef,
    pub parent: u32,
    pub first_child: u32,
    pub child_count: u32,
    /// [`NodeFlags`] bits.
    pub flags: u32,
    /// Nearest node (self or ancestor) carrying `flags::CREATE_TARGET`.
    pub create_target: u32,
    pub attributes: u32,
    pub size: u64,
    pub creation: u64,
    pub last_access: u64,
    pub last_write: u64,
    pub change: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct InvEntry {
    /// `hash_folded` of the folded DOS source path. `node == NONE` marks an
    /// empty slot.
    pub hash: u64,
    pub node: u32,
    pub _pad: u32,
}

bitflags::bitflags! {
    /// Per-node flags.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct NodeFlags: u32 {
        /// Node is a directory.
        const DIR = 1 << 0;
        /// New files created below this directory go to its source directory.
        const CREATE_TARGET = 1 << 1;
        /// `source` is stored explicitly in the string pool.
        const SOURCE_EXPLICIT = 1 << 2;
        /// `source` is `parent.source + '\\' + name`.
        const SOURCE_DERIVED = 1 << 3;
        /// Node is listed in the inverse (source -> virtual) table.
        const INVERSE = 1 << 4;
        /// With `CREATE_TARGET`: files of other sources below this directory are
        /// copied here before they are changed.
        const COPY_ON_WRITE = 1 << 5;
    }
}

impl NodeFlags {
    /// What a link says about its destination directory (the other flags
    /// describe the node itself).
    pub const TARGET: NodeFlags = NodeFlags::CREATE_TARGET.union(NodeFlags::COPY_ON_WRITE);
}

/// File metadata cached in the snapshot (FILETIME values as raw u64).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Metadata {
    pub attributes: u32,
    pub size: u64,
    pub creation: u64,
    pub last_access: u64,
    pub last_write: u64,
    pub change: u64,
}

/// `FILE_ATTRIBUTE_DIRECTORY`
pub const ATTR_DIRECTORY: u32 = 0x10;
/// `FILE_ATTRIBUTE_NORMAL`
pub const ATTR_NORMAL: u32 = 0x80;

const _: () = {
    assert!(size_of::<Header>() == 72);
    assert!(size_of::<RawNode>() == 88);
    assert!(size_of::<InvEntry>() == 16);
    assert!(align_of::<RawNode>() == 8);
};
