use crate::{Link, pal};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// A set of mappings used to launch processes on the current platform.
#[cfg_attr(target_os = "linux", derive(Default))]
pub struct Usvfs(pub(crate) pal::Backend);

impl Usvfs {
    /// Add a file or directory mapping before launching the child.
    pub fn link(&mut self, link: &Link) -> io::Result<()> {
        self.0.link(link)
    }

    /// Return a platform-specific diagnostic description of the mappings.
    pub fn dump(&self) -> String {
        self.0.dump()
    }

    /// Launch the executable with the session's mappings and wait for it.
    /// Returns the exit code and elapsed wall time.
    pub fn run_hooked(
        &self,
        exe: &Path,
        args: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> io::Result<(u32, Duration)> {
        let start = Instant::now();
        let code = self.0.run_hooked(exe, args, cwd, timeout)?;
        Ok((code, start.elapsed()))
    }
}
