// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h

//! Native Linux overlay launcher and Windows replacement for `usvfs_x64.dll`.
//!
//! Linux exposes the `linux` module. On Windows the `api` and `params` modules
//! export the C ABI, `controller` publishes snapshots, `runtime` handles hooks,
//! `shared` defines shared memory and `spawn` creates hooked processes.

#[cfg(windows)]
pub mod api;
#[cfg(windows)]
pub mod controller;
#[cfg(windows)]
pub mod crash;
#[cfg(windows)]
pub mod delta;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(windows)]
pub mod log;
#[cfg(windows)]
pub mod params;
#[cfg(windows)]
pub mod runtime;
#[cfg(windows)]
pub mod shared;
#[cfg(windows)]
pub mod spawn;
