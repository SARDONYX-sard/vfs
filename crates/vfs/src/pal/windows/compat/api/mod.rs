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
//! * `processes`: process list and hooked process creation;
//! * `diagnostics`: logs, dumps, version.

mod config;
mod diagnostics;
mod mappings;
mod processes;

use std::ffi::c_char;
use std::panic::{AssertUnwindSafe, catch_unwind};

use windows_sys::Win32::Foundation::SetLastError;
use windows_sys::core::BOOL;

const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

use crate::pal::windows::compat::controller::{self, err};
use crate::pal::windows::compat::log;
use crate::pal::windows::compat::log::{error, info};
use crate::pal::windows::compat::params::{LegacyUsvfsParameters, UsvfsParameters, copy_cstr};

fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        error!("panic caught at the API boundary");
        fallback
    })
}

fn set_last_error(code: u32) {
    // SAFETY: trivial FFI.
    unsafe { SetLastError(code) };
}

fn result_bool(r: Result<(), u32>) -> BOOL {
    match r {
        Ok(()) => TRUE,
        Err(code) => {
            set_last_error(code);
            FALSE
        }
    }
}

fn with_controller(f: impl FnOnce(&controller::Controller) -> Result<(), u32>) -> BOOL {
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
unsafe fn ws<'a>(p: *const u16) -> &'a [u16] {
    // SAFETY: forwarded.
    unsafe { crate::pal::windows::sys::wstr(p) }
}

/// # Safety
/// `p` must point to a valid `usvfsParameters`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsConnectVFS(p: *const UsvfsParameters) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let Some(p) = (unsafe { p.as_ref() }) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        log::set_level(p.level());
        crate::pal::windows::compat::crash::install_handler(
            p.crash_dumps_type,
            p.crash_dumps_dir(),
        );
        result_bool(controller::connect(p, false))
    })
}

/// # Safety
/// `p` must point to a valid `usvfsParameters`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsCreateVFS(p: *const UsvfsParameters) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let Some(p) = (unsafe { p.as_ref() }) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        log::set_level(p.level());
        crate::pal::windows::compat::crash::install_handler(
            p.crash_dumps_type,
            p.crash_dumps_dir(),
        );
        result_bool(controller::connect(p, true))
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
        let name = controller::current()
            .map(|c| {
                crate::pal::windows::compat::params::cstr_field(&c.params.read().current_shm_name)
                    .to_owned()
            })
            .unwrap_or_default();
        // SAFETY: caller contract.
        let dst = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), size) };
        copy_cstr(dst, name.as_bytes());
    })
}

/// # Safety
/// `p` must point to a valid `usvfsParameters`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsUpdateParameters(p: *mut UsvfsParameters) {
    guard((), || {
        // SAFETY: caller contract.
        let Some(p) = (unsafe { p.as_ref() }) else {
            return;
        };
        log::set_level(p.level());
        if let Some(c) = controller::current() {
            // Instance and SHM names are not updated (usvfs semantics).
            let mut cur = c.params.write();
            cur.debug_mode = p.debug_mode;
            cur.log_level = p.log_level;
            cur.crash_dumps_type = p.crash_dumps_type;
            cur.crash_dumps_path = p.crash_dumps_path;
            cur.delay_process_ms = p.delay_process_ms;
            c.control.write_params(&cur);
        }
        info!("parameters updated (log level {:?})", p.level());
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
        delay_process_ms: 0,
    }
}
