// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h

//! Windows usvfs ABI, snapshot controller and injected runtime.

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
