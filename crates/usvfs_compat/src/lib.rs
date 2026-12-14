//! DLL artifact. Its exported C ABI is implemented in the Windows PAL.
#![cfg(windows)]
pub use vfs::os::windows::compat::*;
