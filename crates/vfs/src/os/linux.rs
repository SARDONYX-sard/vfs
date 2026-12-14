//! Native Linux session construction and command extensions.
use std::io;
use std::process::{Command, ExitStatus};
use std::time::Duration;

impl Default for crate::Usvfs {
    fn default() -> Self {
        Self::new()
    }
}

/// Linux-specific operations on a [session](crate::Usvfs).
pub trait UsvfsExt: Sized {
    /// Create an empty Linux overlay.
    fn new() -> Self;

    /// Launch a native command, preserving OS strings and command settings.
    /// The timeout applies to the immediate child.
    fn run(&self, cmd: Command, timeout: Option<Duration>) -> io::Result<ExitStatus>;
}

impl UsvfsExt for crate::Usvfs {
    fn new() -> Self {
        Self(crate::pal::Backend::default())
    }

    fn run(&self, cmd: Command, timeout: Option<Duration>) -> io::Result<ExitStatus> {
        self.0.run(cmd, timeout)
    }
}

#[cfg(feature = "linux-abi")]
pub use crate::pal::compat::proxy_main;
