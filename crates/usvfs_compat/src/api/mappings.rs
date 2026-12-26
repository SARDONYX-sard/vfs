// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h
// - src/usvfs_dll/usvfs.cpp

//! Virtual mappings: linking files and directories, clearing, dumping.

use std::ffi::c_char;

use windows_sys::core::BOOL;

use super::{FALSE, TRUE, guard, set_last_error, with_controller, ws};
use crate::controller::{self, err};
use crate::params::copy_cstr;

#[unsafe(no_mangle)]
pub extern "system" fn usvfsClearVirtualMappings() {
    guard((), || {
        if let Some(c) = controller::current() {
            c.clear_mappings();
        }
    })
}

/// # Safety
/// Paths must be NUL-terminated wide strings.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsVirtualLinkFile(
    source: *const u16,
    destination: *const u16,
    flags: u32,
) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let (s, d) = unsafe { (ws(source), ws(destination)) };
        with_controller(|c| c.link_file(s, d, flags))
    })
}

/// # Safety
/// Paths must be NUL-terminated wide strings.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsVirtualLinkDirectoryStatic(
    source: *const u16,
    destination: *const u16,
    flags: u32,
) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let (s, d) = unsafe { (ws(source), ws(destination)) };
        with_controller(|c| c.link_directory(s, d, flags))
    })
}

/// Every `LINKFLAG_*` this DLL understands. Not in usvfs, which ignores flags
/// it does not know: a manager that relies on `LINKFLAG_COPYONWRITE` looks for
/// this export first.
#[unsafe(no_mangle)]
pub extern "system" fn vfsSupportedLinkFlags() -> u32 {
    controller::LINKFLAGS
}

/// # Safety
/// `size` must be valid; `buffer` null or valid for `*size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsCreateVFSDump(buffer: *mut c_char, size: *mut usize) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let Some(size) = (unsafe { size.as_mut() }) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let dump = controller::current().map(|c| c.dump()).unwrap_or_default();
        if !buffer.is_null() && *size > 0 {
            // SAFETY: caller contract.
            let dst = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), *size) };
            copy_cstr(dst, dump.as_bytes());
        }
        let ok = *size >= dump.len();
        *size = dump.len();
        if ok { TRUE } else { FALSE }
    })
}
