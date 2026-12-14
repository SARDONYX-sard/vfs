#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
pub use usvfs_x64::linux::*;
#[cfg(windows)]
pub use windows::*;
