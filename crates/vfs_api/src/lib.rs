//! Mapping requests shared by native backends and the Windows ABI driver.
use std::path::PathBuf;

pub mod target;

pub const LINKFLAG_FAILIFEXISTS: u32 = 0x1;
pub const LINKFLAG_MONITORCHANGES: u32 = 0x2;
pub const LINKFLAG_CREATETARGET: u32 = 0x4;
pub const LINKFLAG_RECURSIVE: u32 = 0x8;
pub const LINKFLAG_FAILIFSKIPPED: u32 = 0x10;

/// A physical source and its destination in the process's virtual tree.
/// Backends validate flags before creating the mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Dir {
        source: PathBuf,
        destination: PathBuf,
        flags: u32,
    },
    File {
        source: PathBuf,
        destination: PathBuf,
        flags: u32,
    },
}
