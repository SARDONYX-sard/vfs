//! Mapping requests shared by native backends and the Windows ABI driver.
use std::io;
use std::path::{Path, PathBuf};

pub const LINKFLAG_FAILIFEXISTS: u32 = 0x1;
pub const LINKFLAG_MONITORCHANGES: u32 = 0x2;
pub const LINKFLAG_CREATETARGET: u32 = 0x4;
pub const LINKFLAG_RECURSIVE: u32 = 0x8;
pub const LINKFLAG_FAILIFSKIPPED: u32 = 0x10;

/// A physical source and its destination in the process's virtual tree.
/// Backends validate flags before creating the mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    all(target_os = "linux", feature = "linux-abi"),
    derive(serde::Serialize, serde::Deserialize)
)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    File,
    Directory,
}

/// Borrowed request after validation, ready for a platform backend.
#[derive(Debug)]
pub struct Mapping<'a> {
    pub kind: LinkKind,
    pub source: &'a Path,
    pub destination: &'a Path,
    pub flags: u32,
}

impl Link {
    pub fn kind(&self) -> LinkKind {
        match self {
            Self::Dir { .. } => LinkKind::Directory,
            Self::File { .. } => LinkKind::File,
        }
    }

    /// Validate before any platform call can interpret a truncated path.
    pub fn mapping(&self) -> io::Result<Mapping<'_>> {
        let (Self::Dir {
            source,
            destination,
            flags,
        }
        | Self::File {
            source,
            destination,
            flags,
        }) = self;
        for path in [source, destination] {
            if path.as_os_str().is_empty() || path.as_os_str().as_encoded_bytes().contains(&0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "empty path or embedded NUL",
                ));
            }
        }
        Ok(Mapping {
            kind: self.kind(),
            source,
            destination,
            flags: *flags,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_paths_are_rejected_before_dispatch() {
        for invalid in ["", "data\0ignored"] {
            let link = Link::File {
                source: "mod".into(),
                destination: invalid.into(),
                flags: 0,
            };
            assert_eq!(
                link.mapping().unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }
}
