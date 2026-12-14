//! Windows naming and extensions. UTF-16 path operations are portable.
mod binaries;
pub use crate::pal::windows::path;
pub use binaries::WindowsBinaries;

#[cfg(all(windows, feature = "windows-runtime"))]
#[doc(hidden)]
pub use crate::pal::windows::{compat, proxy_main};

#[cfg(windows)]
use std::{io, path::Path};

#[cfg(windows)]
/// Windows-specific operations on a [session](crate::Usvfs).
pub trait UsvfsExt: Sized {
    /// Load the DLL at `path` and create an instance called `instance`.
    ///
    /// # Safety
    /// `path` must be a DLL that implements the usvfs ABI.
    unsafe fn load(path: &Path, instance: &str, log_level: u8) -> io::Result<Self>;

    /// Drain pending Windows controller log lines.
    fn logs(&self) -> Vec<String>;
}

#[cfg(windows)]
impl UsvfsExt for crate::Usvfs {
    unsafe fn load(path: &Path, instance: &str, log_level: u8) -> io::Result<Self> {
        // SAFETY: caller contract.
        unsafe { crate::pal::Backend::load(path, instance, log_level) }
            .map(Self)
            .map_err(io::Error::other)
    }

    fn logs(&self) -> Vec<String> {
        self.0.logs()
    }
}
