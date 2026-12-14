//! Native Linux overlays scoped to a command and its descendants.
mod mount;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};
use tempfile::TempDir;

pub const LINKFLAG_FAILIFEXISTS: u32 = 1;
pub const LINKFLAG_CREATETARGET: u32 = 4;
pub const LINKFLAG_RECURSIVE: u32 = 8;

#[derive(Debug, Clone)]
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

#[derive(Default, Debug)]
struct Layers {
    lower: Vec<PathBuf>,
    upper: Option<PathBuf>,
}

#[derive(Default)]
pub struct Usvfs {
    roots: RefCell<BTreeMap<PathBuf, Layers>>,
    staged: RefCell<Vec<TempDir>>,
}

struct WorkDir(TempDir);

impl Drop for WorkDir {
    fn drop(&mut self) {
        // OverlayFS can leave a spare whiteout in its mode-000 work
        // directory. Give TempDir access without following a replaced link.
        if let Ok(dir) = fs::File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(self.0.path().join("work"))
        {
            let _ = fs::set_permissions(
                format!("/proc/self/fd/{}", dir.as_raw_fd()),
                fs::Permissions::from_mode(0o700),
            );
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_owned())
}

fn path(p: &Path) -> io::Result<CString> {
    Ok(CString::new(p.as_os_str().as_bytes())?)
}

impl Usvfs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Recursive directory links are live. Individual files and shallow
    /// links are snapshotted into a private sparse layer at link time.
    pub fn link(&self, link: &Link) -> io::Result<()> {
        let (source, destination, flags, file) = match link {
            Link::Dir {
                source,
                destination,
                flags,
            } => (source, destination, *flags, false),
            Link::File {
                source,
                destination,
                flags,
            } => (source, destination, *flags, true),
        };
        if flags & !(LINKFLAG_FAILIFEXISTS | LINKFLAG_RECURSIVE | LINKFLAG_CREATETARGET) != 0
            || file && flags & (LINKFLAG_CREATETARGET | LINKFLAG_RECURSIVE) != 0
        {
            return Err(invalid("unsupported link flags"));
        }
        let source = source.canonicalize()?;
        let root = if file {
            std::path::absolute(destination)?
                .parent()
                .ok_or_else(|| invalid("missing parent"))?
                .canonicalize()?
        } else {
            destination.canonicalize()?
        };
        if !root.is_dir()
            || root.parent().is_none()
            || if file {
                !source.is_file()
            } else {
                !source.is_dir()
            }
        {
            return Err(invalid("invalid source or mount directory"));
        }
        let mut roots = self.roots.borrow_mut();
        let prev = roots.get(&root);
        if flags & LINKFLAG_FAILIFEXISTS != 0 {
            let exists = if file {
                let name = destination
                    .file_name()
                    .ok_or_else(|| invalid("missing file name"))?;
                root.join(name).try_exists()?
                    || prev.is_some_and(|l| {
                        l.upper
                            .iter()
                            .chain(&l.lower)
                            .any(|p| p.join(name).exists())
                    })
            } else {
                true
            };
            if exists {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
        }
        let target = flags & LINKFLAG_CREATETARGET != 0;
        if target && prev.is_some_and(|l| l.upper.is_some()) {
            return Err(invalid("only one create target per root"));
        }
        let overlaps = |a: &Path, b: &Path| a.starts_with(b) || b.starts_with(a);
        if overlaps(&root, &source)
            || roots.iter().any(|(dir, l)| {
                (dir != &root && overlaps(dir, &root))
                    || overlaps(dir, &source)
                    || l.lower.iter().chain(&l.upper).any(|p| overlaps(p, &root))
                    || l.upper.iter().any(|p| overlaps(p, &source))
                    || target && l.lower.iter().any(|p| overlaps(p, &source))
            })
        {
            return Err(invalid(
                "mount roots and writable layers must be disjoint from other trees",
            ));
        }
        let layer = if target || flags & LINKFLAG_RECURSIVE != 0 {
            source
        } else {
            let tmp = tempfile::tempdir()?;
            if file {
                fs::copy(
                    source,
                    tmp.path().join(
                        destination
                            .file_name()
                            .ok_or_else(|| invalid("missing file name"))?,
                    ),
                )?;
            } else {
                for e in fs::read_dir(source)? {
                    let e = e?;
                    if e.file_type()?.is_file() {
                        fs::copy(e.path(), tmp.path().join(e.file_name()))?;
                    }
                }
            }
            let p = tmp.path().to_owned();
            self.staged.borrow_mut().push(tmp);
            p
        };
        let layers = roots.entry(root).or_default();
        if target {
            layers.upper = Some(layer);
        } else {
            layers.lower.push(layer);
        }
        Ok(())
    }

    pub fn dump(&self) -> String {
        format!("{:#?}", self.roots.borrow())
    }

    /// Run a command in a private mount namespace. The timeout applies to
    /// the immediate process, matching Command::kill's scope.
    pub fn run(&self, mut cmd: Command, timeout: Option<Duration>) -> io::Result<ExitStatus> {
        let mut scratch = Vec::new();
        let mut work_dirs = Vec::new();
        let mut mounts = Vec::new();
        for (root, layers) in self.roots.borrow().iter() {
            let upper = match &layers.upper {
                Some(p) => p.clone(),
                None => {
                    let tmp = tempfile::tempdir()?;
                    let p = tmp.path().canonicalize()?;
                    scratch.push(tmp);
                    p
                }
            };
            let work = tempfile::Builder::new()
                .prefix(".usvfs-work-")
                .tempdir_in(upper.parent().ok_or_else(|| invalid("invalid upper"))?)?;
            mounts.push(mount::Mount {
                destination: path(root)?,
                lower: layers
                    .lower
                    .iter()
                    .rev()
                    .chain([root])
                    .map(|p| path(p))
                    .collect::<io::Result<_>>()?,
                upper: path(&upper)?,
                work: path(work.path())?,
            });
            work_dirs.push(WorkDir(work));
        }
        if !mounts.is_empty() {
            let cwd = match cmd.get_current_dir() {
                Some(p) => std::path::absolute(p)?,
                None => std::env::current_dir()?,
            };
            // Command applies current_dir before pre_exec. Defer the actual
            // chdir so a directory supplied only by a mod also works.
            cmd.current_dir("/");
            mount::configure(&mut cmd, mounts, path(&cwd)?);
        }
        let Some(limit) = timeout else {
            return cmd.status();
        };
        let mut child = cmd.spawn()?;
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if start.elapsed() >= limit {
                child.kill()?;
                child.wait()?;
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub fn run_hooked(
        &self,
        exe: &Path,
        args: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> Result<(u32, Duration), String> {
        let mut cmd = Command::new(exe);
        cmd.args(args);
        if let Some(p) = cwd {
            cmd.current_dir(p);
        }
        let start = Instant::now();
        let status = self.run(cmd, Some(timeout)).map_err(|e| e.to_string())?;
        Ok((status.code().unwrap_or(1) as u32, start.elapsed()))
    }
}
