// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h
// - src/usvfs_dll/usvfs.cpp

//! Processes in the VFS: listing them and starting a hooked one.

use std::ffi::c_void;

use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::core::BOOL;

use super::{FALSE, TRUE, guard, set_last_error, ws};
use crate::pal::windows::compat::controller::{self, err};
use crate::pal::windows::compat::log::error;
use crate::pal::windows::compat::spawn;

fn live_processes() -> Vec<u32> {
    controller::current()
        .map(|c| c.control.processes())
        .unwrap_or_default()
        .into_iter()
        .filter(|&p| crate::pal::windows::sys::process::is_alive(p))
        .collect()
}

/// # Safety
/// `count` valid; `ids` null or valid for `*count` entries.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsGetVFSProcessList(count: *mut usize, ids: *mut u32) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let Some(count) = (unsafe { count.as_mut() }) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let pids = live_processes();
        if !ids.is_null() {
            for (i, &p) in pids.iter().take(*count).enumerate() {
                // SAFETY: i < *count, caller contract.
                unsafe { *ids.add(i) = p };
            }
        }
        *count = pids.len();
        TRUE
    })
}

/// # Safety
/// Both pointers must be valid. The returned buffer is released by the
/// caller with `free()` (CRT heap), as with usvfs.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsGetVFSProcessList2(
    count: *mut usize,
    buffer: *mut *mut u32,
) -> BOOL {
    unsafe extern "C" {
        fn calloc(n: usize, size: usize) -> *mut c_void;
    }
    guard(FALSE, || {
        if count.is_null() || buffer.is_null() {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        // SAFETY: checked non-null; caller contract.
        unsafe {
            *count = 0;
            *buffer = std::ptr::null_mut();
            let pids = live_processes();
            if pids.is_empty() {
                return TRUE;
            }
            let mem = calloc(pids.len(), 4) as *mut u32;
            if mem.is_null() {
                set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
                return FALSE;
            }
            std::ptr::copy_nonoverlapping(pids.as_ptr(), mem, pids.len());
            *count = pids.len();
            *buffer = mem;
        }
        TRUE
    })
}

/// Same signature as `CreateProcessW`.
///
/// # Safety
/// Same contract as `CreateProcessW`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "system" fn usvfsCreateProcessHooked(
    application_name: *const u16,
    command_line: *mut u16,
    process_attributes: *const c_void,
    thread_attributes: *const c_void,
    inherit_handles: BOOL,
    creation_flags: u32,
    environment: *const c_void,
    current_directory: *const u16,
    startup_info: *const STARTUPINFOW,
    process_information: *mut PROCESS_INFORMATION,
) -> BOOL {
    guard(FALSE, || {
        let Some(ctrl) = controller::current() else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        // Children must see everything linked so far.
        ctrl.publish();
        let params = *ctrl.params.read();
        // SAFETY: caller contract.
        let (app, cmd) = unsafe { (ws(application_name), ws(command_line)) };
        let blacklisted = ctrl.config().is_blacklisted(app, cmd);
        // SAFETY: forwarded CreateProcessW contract.
        let ok = unsafe {
            CreateProcessW(
                application_name,
                command_line,
                process_attributes.cast(),
                thread_attributes.cast(),
                inherit_handles,
                creation_flags | CREATE_SUSPENDED,
                environment,
                current_directory,
                startup_info,
                process_information,
            )
        };
        if ok == 0 {
            error!("failed to spawn {}", crate::os::windows::path::display(cmd));
            return FALSE;
        }
        // SAFETY: CreateProcessW succeeded and filled it in.
        let pi = unsafe { &*process_information };
        if !spawn::after_create(
            pi,
            blacklisted,
            creation_flags & CREATE_SUSPENDED != 0,
            &params,
        ) {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        TRUE
    })
}
