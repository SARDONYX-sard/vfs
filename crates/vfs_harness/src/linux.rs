//! Adapt the native launcher to the benchmark driver.
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Usvfs(vfs_linux::Usvfs);

impl Usvfs {
    pub fn link(&mut self, link: &vfs_api::Link) -> std::io::Result<()> {
        self.0.link(link)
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
        let status = self.0.run(cmd, Some(timeout)).map_err(|e| e.to_string())?;
        Ok((status.code().unwrap_or(1) as u32, start.elapsed()))
    }
}
