//! Private Windows implementation. The DLL and proxy opt into the runtime.
pub mod path;

#[cfg(all(windows, feature = "windows-runtime"))]
mod arch;
#[cfg(windows)]
mod client;
#[cfg(windows)]
mod command_line;
#[cfg(windows)]
pub(crate) use client::Backend;

#[cfg(all(windows, feature = "windows-runtime"))]
pub mod compat;
#[cfg(all(windows, feature = "windows-runtime"))]
mod hook;
#[cfg(all(windows, feature = "windows-runtime"))]
mod proxy;
#[cfg(all(windows, feature = "windows-runtime"))]
mod sys;
#[cfg(all(windows, feature = "windows-runtime"))]
pub use proxy::main as proxy_main;
