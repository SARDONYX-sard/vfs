//! Platform abstraction layer. Only the selected implementation is compiled.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(super) use linux::Backend;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(super) use windows::Backend;
