//! Process-scoped virtual filesystem controller.
//!
//! Linux creates a session with `Usvfs::new`. Windows loads a trusted
//! usvfs DLL with `Usvfs::load`. Once initialized, both use the same
//! mapping, diagnostics and process launch operations.

mod pal;
pub use vfs_api::*;

#[cfg(any(windows, target_os = "linux"))]
mod session;
#[cfg(any(windows, target_os = "linux"))]
pub use session::Usvfs;
