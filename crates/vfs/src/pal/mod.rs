//! Private platform implementations. Snapshot tools also use Windows path
//! semantics on other hosts, independently of the selected runtime.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(super) use linux::Backend;

pub(crate) mod windows;
#[cfg(windows)]
pub(super) use windows::Backend;

#[cfg(all(target_os = "linux", feature = "linux-abi"))]
pub(crate) use linux::compat;
#[cfg(all(windows, feature = "windows-runtime"))]
pub(crate) use windows::compat;
