#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
pub use linux::Usvfs;
pub use vfs_api::*;
#[cfg(windows)]
pub use windows::*;
