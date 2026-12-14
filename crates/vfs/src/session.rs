use crate::{Link, pal};
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// A set of mappings used to launch processes on the current platform.
pub struct Usvfs(pub(crate) pal::Backend);

impl Usvfs {
    /// Add a file or directory mapping before launching the child.
    pub fn link(&mut self, link: &Link) -> io::Result<()> {
        self.0.link(link.mapping()?)
    }

    /// Apply links in order. Earlier mappings remain if a later one fails.
    pub fn link_all<'a>(&mut self, links: impl IntoIterator<Item = &'a Link>) -> io::Result<()> {
        for link in links {
            self.link(link)
                .map_err(|e| io::Error::new(e.kind(), format!("{link:?}: {e}")))?;
        }
        Ok(())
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
        let mut command = Command::new(exe);
        command.args(args);
        if let Some(dir) = cwd {
            command.current_dir(dir);
        }
        let start = Instant::now();
        let status = self.0.run(command, Some(timeout))?;
        let code = status.code().unwrap_or(1) as u32;
        Ok((code, start.elapsed()))
    }
}
