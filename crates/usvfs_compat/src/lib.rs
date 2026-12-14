//! Shared library entry point for the usvfs ABI.
#[cfg(target_os = "linux")]
pub use vfs::abi::*;
#[cfg(windows)]
pub use vfs::os::windows::compat::*;
