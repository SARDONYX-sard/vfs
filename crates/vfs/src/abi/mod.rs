// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h
// - src/usvfs_dll/usvfs.cpp

//! Exported usvfs API (`usvfs.h`). Every export catches panics: unwinding
//! across the C ABI is undefined behaviour.
//!
//! The exports are `#[unsafe(no_mangle)] extern "system"` functions with the
//! names and signatures MO2 imports; where they live in this module tree does
//! not matter to the linker.
//!
//! * this file: helpers and the VFS lifetime (connect, create, disconnect,
//!   parameters);
//! * `mappings`: file and directory links;
//! * `config`: configuration lists;
//! * `processes`: process list. Creation and diagnostics live in the PAL.

mod config;
mod mappings;
pub mod params;
mod processes;

use crate::pal::compat as platform;
use params::{LegacyUsvfsParameters, UsvfsParameters, copy_cstr};
use platform::{controller, controller::err, set_last_error};
use std::ffi::c_char;
use std::panic::{AssertUnwindSafe, catch_unwind};

// "system" selects stdcall on 32-bit Windows and the native C ABI on Linux.
type Bool = i32;
pub(crate) const TRUE: Bool = 1;
pub(crate) const FALSE: Bool = 0;

pub(crate) fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

pub(crate) fn result_bool(r: Result<(), u32>) -> Bool {
    match r {
        Ok(()) => TRUE,
        Err(code) => {
            set_last_error(code);
            FALSE
        }
    }
}

fn with_controller(f: impl FnOnce(&controller::Controller) -> Result<(), u32>) -> Bool {
    match controller::current() {
        Some(c) => result_bool(f(&c)),
        None => {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

/// # Safety
/// `p` must be null or a NUL-terminated wide string.
pub(crate) unsafe fn ws<'a>(p: *const u16) -> &'a [u16] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    // SAFETY: the caller guarantees a terminated sequence.
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        std::slice::from_raw_parts(p, n)
    }
}

/// # Safety
/// The parameter pointer must be null or valid for a read.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsConnectVFS(p: *const UsvfsParameters) -> Bool {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let Some(p) = (unsafe { p.as_ref() }) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        result_bool(platform::connect(p, false))
    })
}

/// # Safety
/// The parameter pointer must be null or valid for a read.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsCreateVFS(p: *const UsvfsParameters) -> Bool {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let Some(p) = (unsafe { p.as_ref() }) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        result_bool(platform::connect(p, true))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsDisconnectVFS() {
    guard((), controller::disconnect)
}

/// # Safety
/// `buffer` must be valid for `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsGetCurrentVFSName(buffer: *mut c_char, size: usize) {
    guard((), || {
        if buffer.is_null() || size == 0 {
            return;
        }
        let name = platform::name();
        // SAFETY: caller contract.
        let dst = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), size) };
        copy_cstr(dst, name.as_bytes());
    })
}

/// # Safety
/// The parameter pointer must be null or valid for a read.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsUpdateParameters(p: *mut UsvfsParameters) {
    guard((), || {
        // SAFETY: caller contract.
        let Some(p) = (unsafe { p.as_ref() }) else {
            return;
        };
        platform::update(p);
    })
}

/// Convert the deprecated by-value parameter struct.
pub fn from_legacy(p: &LegacyUsvfsParameters) -> UsvfsParameters {
    UsvfsParameters {
        instance_name: p.instance_name,
        current_shm_name: p.current_shm_name,
        current_inverse_shm_name: p.current_inverse_shm_name,
        debug_mode: p.debug_mode,
        log_level: p.log_level,
        crash_dumps_type: p.crash_dumps_type,
        crash_dumps_path: p.crash_dumps_path,
        reserved: [0; 2],
        delay_process_ms: 0,
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsVersionString() -> *const c_char {
    c"0.5.7.2".as_ptr()
}
