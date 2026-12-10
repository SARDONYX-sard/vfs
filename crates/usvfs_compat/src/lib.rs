// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h

//! Drop-in replacement for `usvfs_x64.dll`.
//!
//! * [`api`] / [`params`]: the exported usvfs C ABI.
//! * [`controller`]: controller side (MO2): mutable overlay, snapshot publishing.
//! * [`runtime`]: hooked side: `InitHooks`, detours, directory merging.
//! * [`shared`]: cross-process memory layout.
//! * [`spawn`]: hooked process creation and injection.

#![cfg(windows)]

pub mod api;
pub mod controller;
pub mod crash;
pub mod delta;
pub mod log;
pub mod params;
pub mod runtime;
pub mod shared;
pub mod spawn;
