//! Process-scoped virtual filesystem controller.
//!
//! Import `os::linux::UsvfsExt` for `Usvfs::new` or `os::windows::UsvfsExt`
//! for `Usvfs::load`. Once initialized, both use the same mapping,
//! diagnostics and process launch operations.

#[cfg(any(
    all(windows, feature = "windows-runtime"),
    all(target_os = "linux", feature = "linux-abi")
))]
pub mod abi;
pub mod arch;
mod link;
pub mod os;
pub mod overlay;
mod pal;
pub mod target;
pub use link::*;

#[cfg(any(windows, target_os = "linux"))]
mod session;
#[cfg(any(windows, target_os = "linux"))]
pub use session::Usvfs;
