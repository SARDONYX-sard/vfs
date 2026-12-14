//! Validate and stage links before creating a mount namespace.
use crate::invalid;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use vfs_api::{LINKFLAG_CREATETARGET, LINKFLAG_FAILIFEXISTS, LINKFLAG_RECURSIVE, Link};

#[derive(Default, Debug)]
pub(crate) struct Layers {
    pub lower: Vec<PathBuf>,
    pub upper: Option<PathBuf>,
}

#[derive(Default)]
pub struct Usvfs {
    pub(crate) roots: BTreeMap<PathBuf, Layers>,
    staged: Vec<TempDir>,
}

impl Usvfs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Recursive directory links are live. Individual files and shallow
    /// links are snapshotted into a private sparse layer at link time.
    pub fn link(&mut self, link: &Link) -> io::Result<()> {
        let (source, root, flags, name) = match link {
            Link::Dir {
                source,
                destination,
                flags,
            } => {
                if !source.is_dir() {
                    return Err(invalid("expected a directory source"));
                }
                if flags & !(LINKFLAG_RECURSIVE | LINKFLAG_CREATETARGET | LINKFLAG_FAILIFEXISTS)
                    != 0
                {
                    return Err(invalid("unsupported directory link flags"));
                }
                (source, destination.canonicalize()?, *flags, None)
            }
            Link::File {
                source,
                destination,
                flags,
            } => {
                if !source.is_file() {
                    return Err(invalid("expected a file source"));
                }
                if flags & !LINKFLAG_FAILIFEXISTS != 0 {
                    return Err(invalid("unsupported file link flags"));
                }
                let name = destination
                    .file_name()
                    .ok_or_else(|| invalid("missing file name"))?;
                let root = std::path::absolute(destination)?
                    .parent()
                    .ok_or_else(|| invalid("missing parent"))?
                    .canonicalize()?;
                (source, root, *flags, Some(name))
            }
        };

        let source = source.canonicalize()?;
        let writable = flags & LINKFLAG_CREATETARGET != 0;
        self.validate_paths(&source, &root, writable)?;
        if flags & LINKFLAG_FAILIFEXISTS != 0 {
            // The destination directory must already exist for the mount.
            let Some(name) = name else {
                return Err(io::ErrorKind::AlreadyExists.into());
            };
            self.check_available(&root, name)?;
        }

        let layer = if writable || flags & LINKFLAG_RECURSIVE != 0 {
            source
        } else {
            self.stage(&source, name)?
        };
        let layers = self.roots.entry(root).or_default();
        if writable {
            layers.upper = Some(layer);
        } else {
            layers.lower.push(layer);
        }
        Ok(())
    }

    fn validate_paths(&self, source: &Path, root: &Path, writable: bool) -> io::Result<()> {
        if !root.is_dir() || root.parent().is_none() {
            return Err(invalid("invalid mount directory"));
        }
        if writable && self.roots.get(root).is_some_and(|l| l.upper.is_some()) {
            return Err(invalid("only one create target per root"));
        }
        let overlaps = |a: &Path, b: &Path| a.starts_with(b) || b.starts_with(a);
        // Read-only sources can be shared across disjoint mounts.
        let conflict = self.roots.iter().any(|(dir, layers)| {
            (dir != root && overlaps(dir, root))
                || overlaps(dir, source)
                || layers
                    .lower
                    .iter()
                    .chain(&layers.upper)
                    .any(|p| overlaps(p, root))
                || layers.upper.iter().any(|p| overlaps(p, source))
                || writable && layers.lower.iter().any(|p| overlaps(p, source))
        });
        if overlaps(root, source) || conflict {
            return Err(invalid(
                "mount roots and writable layers must be disjoint from other trees",
            ));
        }
        Ok(())
    }

    fn check_available(&self, root: &Path, name: &std::ffi::OsStr) -> io::Result<()> {
        let layers = self
            .roots
            .get(root)
            .into_iter()
            .flat_map(|l| l.upper.iter().chain(&l.lower));
        for dir in std::iter::once(root).chain(layers.map(PathBuf::as_path)) {
            if dir.join(name).try_exists()? {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
        }
        Ok(())
    }

    fn stage(&mut self, source: &Path, name: Option<&std::ffi::OsStr>) -> io::Result<PathBuf> {
        let tmp = tempfile::tempdir()?;
        if let Some(name) = name {
            fs::copy(source, tmp.path().join(name))?;
        } else {
            for entry in fs::read_dir(source)? {
                let entry = entry?;
                if entry.file_type()?.is_file() {
                    fs::copy(entry.path(), tmp.path().join(entry.file_name()))?;
                }
            }
        }
        let path = tmp.path().canonicalize()?;
        self.staged.push(tmp);
        Ok(path)
    }

    pub fn dump(&self) -> String {
        format!("{:#?}", self.roots)
    }
}
