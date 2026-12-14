// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h
// - src/usvfs_dll/usvfs.cpp

//! Processes in the VFS: listing them and starting a hooked one.

use std::ffi::c_void;

use super::set_last_error;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::core::BOOL;

use crate::abi::{FALSE, TRUE, guard, ws};
use crate::pal::windows::compat::controller::{self, err};
use crate::pal::windows::compat::log::error;
use crate::pal::windows::compat::spawn;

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
