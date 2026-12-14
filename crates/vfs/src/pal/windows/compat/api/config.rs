// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h
// - src/usvfs_dll/usvfs.cpp
// - src/usvfs_dll/sharedparameters.cpp

//! Configuration lists stored in the snapshot: blacklisted executables,
//! skipped file suffixes and directories, force-loaded libraries.

use super::{guard, ws};
use crate::pal::windows::compat::controller::{self};

/// # Safety
/// `name` must be a NUL-terminated wide string.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsBlacklistExecutable(name: *const u16) {
    guard((), || {
        // SAFETY: caller contract.
        let n = unsafe { ws(name) }.to_vec();
        if let Some(c) = controller::current() {
            c.update_config(|cfg| cfg.blacklist.push(n));
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsClearExecutableBlacklist() {
    guard((), || {
        if let Some(c) = controller::current() {
            c.update_config(|cfg| cfg.blacklist.clear());
        }
    })
}

/// # Safety
/// `suffix` must be a NUL-terminated wide string.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsAddSkipFileSuffix(suffix: *const u16) {
    guard((), || {
        // SAFETY: caller contract.
        let s = unsafe { ws(suffix) };
        if let Some(c) = controller::current() {
            c.add_skip_suffix(s);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsClearSkipFileSuffixes() {
    guard((), || {
        if let Some(c) = controller::current() {
            c.clear_skip_suffixes();
        }
    })
}

/// # Safety
/// `dir` must be a NUL-terminated wide string.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsAddSkipDirectory(dir: *const u16) {
    guard((), || {
        // SAFETY: caller contract.
        let s = unsafe { ws(dir) };
        if let Some(c) = controller::current() {
            c.add_skip_directory(s);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsClearSkipDirectories() {
    guard((), || {
        if let Some(c) = controller::current() {
            c.clear_skip_directories();
        }
    })
}

/// # Safety
/// Both arguments must be NUL-terminated wide strings.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsForceLoadLibrary(process: *const u16, library: *const u16) {
    guard((), || {
        // SAFETY: caller contract.
        let (p, l) = unsafe { (ws(process).to_vec(), ws(library).to_vec()) };
        if let Some(c) = controller::current() {
            c.update_config(|cfg| cfg.forced_libraries.push((p, l)));
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsClearLibraryForceLoads() {
    guard((), || {
        if let Some(c) = controller::current() {
            c.update_config(|cfg| cfg.forced_libraries.clear());
        }
    })
}
