//! Linux OverlayFS launcher. Each run owns a private mount namespace.

#[cfg(feature = "linux-abi")]
pub(crate) mod compat;
mod layers;
mod mount;

pub use layers::Backend;

use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct WorkDir(TempDir);

impl Drop for WorkDir {
    fn drop(&mut self) {
        // OverlayFS can leave a spare whiteout in its mode-000 work
        // directory. Give TempDir access without following a replaced link.
        if let Ok(work) = path(&self.0.path().join("work")) {
            // SAFETY: work is NUL terminated and live throughout the call.
            // Use the kernel interface since libc fchmodat can reject NOFOLLOW.
            unsafe {
                libc::syscall(
                    linux_raw_sys::general::__NR_fchmodat2 as libc::c_long,
                    libc::AT_FDCWD,
                    work.as_ptr(),
                    0o700u32,
                    libc::AT_SYMLINK_NOFOLLOW,
                );
            }
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_owned())
}

fn path(p: &Path) -> io::Result<CString> {
    Ok(CString::new(p.as_os_str().as_bytes())?)
}

struct Running {
    child: std::process::Child,
    _work: Vec<WorkDir>,
    _scratch: Vec<TempDir>,
}

impl Backend {
    /// Run a command in a private mount namespace. The timeout applies to
    /// the immediate process, matching Command::kill's scope.
    pub(crate) fn run(&self, cmd: Command, timeout: Option<Duration>) -> io::Result<ExitStatus> {
        let mut running = self.spawn(cmd)?;
        let child = &mut running.child;
        let Some(limit) = timeout else {
            return child.wait();
        };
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

    fn spawn(&self, mut cmd: Command) -> io::Result<Running> {
        let mut scratch = Vec::new();
        let mut work_dirs = Vec::new();
        let mut mounts = Vec::new();
        for (root, layers) in &self.roots {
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

        Ok(Running {
            child: cmd.spawn()?,
            _work: work_dirs,
            _scratch: scratch,
        })
    }
}
