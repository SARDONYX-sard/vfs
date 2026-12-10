// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/shared/ntdll_declarations.h

//! Function pointer types of the hooked / called exports, and export lookup.

use std::ffi::c_void;

use super::*;

pub type NtCreateFileFn = unsafe extern "system" fn(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const OBJECT_ATTRIBUTES,
    io_status_block: *mut IO_STATUS_BLOCK,
    allocation_size: *const i64,
    file_attributes: u32,
    share_access: u32,
    create_disposition: u32,
    create_options: u32,
    ea_buffer: *const c_void,
    ea_length: u32,
) -> NTSTATUS;

pub type NtOpenFileFn = unsafe extern "system" fn(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const OBJECT_ATTRIBUTES,
    io_status_block: *mut IO_STATUS_BLOCK,
    share_access: u32,
    open_options: u32,
) -> NTSTATUS;

pub type NtQueryAttributesFileFn = unsafe extern "system" fn(
    object_attributes: *const OBJECT_ATTRIBUTES,
    file_information: *mut FILE_BASIC_INFORMATION,
) -> NTSTATUS;

pub type NtQueryFullAttributesFileFn = unsafe extern "system" fn(
    object_attributes: *const OBJECT_ATTRIBUTES,
    file_information: *mut FILE_NETWORK_OPEN_INFORMATION,
) -> NTSTATUS;

pub type NtQueryInformationByNameFn = unsafe extern "system" fn(
    object_attributes: *const OBJECT_ATTRIBUTES,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *mut c_void,
    length: u32,
    file_information_class: u32,
) -> NTSTATUS;

pub type NtQueryDirectoryFileFn = unsafe extern "system" fn(
    file_handle: HANDLE,
    event: HANDLE,
    apc_routine: PIO_APC_ROUTINE,
    apc_context: *mut c_void,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *mut c_void,
    length: u32,
    file_information_class: u32,
    return_single_entry: u8,
    file_name: *const UNICODE_STRING,
    restart_scan: u8,
) -> NTSTATUS;

pub type NtQueryDirectoryFileExFn = unsafe extern "system" fn(
    file_handle: HANDLE,
    event: HANDLE,
    apc_routine: PIO_APC_ROUTINE,
    apc_context: *mut c_void,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *mut c_void,
    length: u32,
    file_information_class: u32,
    query_flags: u32,
    file_name: *const UNICODE_STRING,
) -> NTSTATUS;

pub type NtCloseFn = unsafe extern "system" fn(handle: HANDLE) -> NTSTATUS;

pub type NtQueryInformationFileFn = unsafe extern "system" fn(
    file_handle: HANDLE,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *mut c_void,
    length: u32,
    file_information_class: u32,
) -> NTSTATUS;

pub type NtSetInformationFileFn = unsafe extern "system" fn(
    file_handle: HANDLE,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *const c_void,
    length: u32,
    file_information_class: u32,
) -> NTSTATUS;

pub type NtQueryObjectFn = unsafe extern "system" fn(
    handle: HANDLE,
    object_information_class: u32,
    object_information: *mut c_void,
    object_information_length: u32,
    return_length: *mut u32,
) -> NTSTATUS;

pub type NtDuplicateObjectFn = unsafe extern "system" fn(
    source_process: HANDLE,
    source_handle: HANDLE,
    target_process: HANDLE,
    target_handle: *mut HANDLE,
    desired_access: u32,
    handle_attributes: u32,
    options: u32,
) -> NTSTATUS;

/// `NtQueueApcThread`: queue `routine(arg1, arg2, arg3)` as a user-mode APC
/// on `thread`.
pub type NtQueueApcThreadFn = unsafe extern "system" fn(
    thread: HANDLE,
    routine: unsafe extern "system" fn(*mut c_void, *mut IO_STATUS_BLOCK, u32),
    arg1: *mut c_void,
    arg2: *mut IO_STATUS_BLOCK,
    arg3: u32,
) -> NTSTATUS;

pub type NtWaitForSingleObjectFn =
    unsafe extern "system" fn(handle: HANDLE, alertable: u8, timeout: *const i64) -> NTSTATUS;

pub type CreateProcessInternalWFn = unsafe extern "system" fn(
    token: HANDLE,
    application_name: *const u16,
    command_line: *mut u16,
    process_attributes: *const c_void,
    thread_attributes: *const c_void,
    inherit_handles: i32,
    creation_flags: u32,
    environment: *const c_void,
    current_directory: *const u16,
    startup_info: *const c_void,
    process_information: *mut windows_sys::Win32::System::Threading::PROCESS_INFORMATION,
    new_token: *mut HANDLE,
) -> i32;

pub type GetModuleFileNameWFn =
    unsafe extern "system" fn(module: *mut c_void, filename: *mut u16, size: u32) -> u32;

/// Resolve an export.
pub fn proc_address(module: &str, name: &std::ffi::CStr) -> Option<*const c_void> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let m = crate::wide(module);
    // SAFETY: valid NUL-terminated strings.
    unsafe {
        let h = GetModuleHandleW(m.as_ptr());
        if h.is_null() {
            return None;
        }
        GetProcAddress(h, name.as_ptr().cast()).map(|f| f as *const c_void)
    }
}
