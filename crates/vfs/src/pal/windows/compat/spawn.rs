// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_helper/inject.cpp
// - src/usvfs_dll/hooks/kernel32.cpp

//! Spawning / injecting hooked processes (controller and hooked side).

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};

use crate::os::windows::path::SEP;
use crate::pal::windows::sys::inject;
use crate::pal::windows::sys::process;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, GetProcessId, GetThreadId, PROCESS_INFORMATION, STARTUPINFOW,
    TerminateProcess, WaitForSingleObject,
};

use crate::pal::windows::compat::log::{error, info};
use crate::pal::windows::compat::params::UsvfsParameters;

/// Name of the init export called by the injection stub.
pub const INIT_FUNCTION: &str = "InitHooks";

use crate::os::windows::WindowsBinaries;
const BINARIES: WindowsBinaries =
    WindowsBinaries::for_cpu(crate::arch::Cpu::NATIVE).expect("unsupported Windows CPU");
const OTHER_PROXY: &str = BINARIES.other_proxy;
pub const DLL_NAME: &str = BINARIES.dll;

/// Full path of this DLL (the one to inject into same-bitness children).
pub fn own_module_path() -> Vec<u16> {
    let m = process::Module::containing(own_module_path as *const c_void);
    process::module_path(m).unwrap_or_default()
}

fn dir_of(path: &[u16]) -> &[u16] {
    match path.iter().rposition(|&u| u == SEP) {
        Some(i) => &path[..i],
        None => path,
    }
}

/// Inject into a freshly created, suspended process.
pub fn inject_child(
    process: BorrowedHandle<'_>,
    thread: BorrowedHandle<'_>,
    dll_path: &[u16],
    params: &UsvfsParameters,
) -> Result<(), String> {
    if process::same_bitness(process).map_err(|e| e.to_string())? {
        inject::inject_suspended(process, thread, dll_path, INIT_FUNCTION, params.as_bytes())
            .map_err(|e| e.to_string())
    } else {
        // Different bitness: delegate to the proxy of the other architecture.
        let mut exe = dir_of(dll_path).to_vec();
        exe.push(SEP);
        exe.extend(OTHER_PROXY.encode_utf16());
        // SAFETY: trivial FFI on valid handles.
        let (pid, tid) = unsafe {
            (
                GetProcessId(process.as_raw_handle()),
                GetThreadId(thread.as_raw_handle()),
            )
        };
        let cmd = format!(
            "\"{}\" --instance {} --pid {pid} --tid {tid}",
            crate::os::windows::path::display(&exe),
            params.instance()
        );
        run_and_wait(&exe, &cmd, 15_000)
    }
}

fn run_and_wait(exe: &[u16], cmd: &str, timeout_ms: u32) -> Result<(), String> {
    let exe_w = crate::pal::windows::sys::wide_units(exe);
    let mut cmd_w = crate::pal::windows::sys::wide(cmd);
    // SAFETY: zeroed POD structs, valid NUL-terminated buffers; handles closed.
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(
            exe_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        ) == 0
        {
            return Err(format!(
                "failed to start proxy {}: {}",
                crate::os::windows::path::display(exe),
                crate::pal::windows::sys::Win32Error::last()
            ));
        }
        let r = WaitForSingleObject(pi.hProcess, timeout_ms);
        if r != WAIT_OBJECT_0 {
            TerminateProcess(pi.hProcess, 1);
        }
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        if r == WAIT_OBJECT_0 {
            Ok(())
        } else {
            Err("proxy didn't complete in time".into())
        }
    }
}

/// Post-`CreateProcess` handling shared by `usvfsCreateProcessHooked` and the
/// `CreateProcessInternalW` hook: inject unless blacklisted, then resume
/// unless the caller asked for a suspended process.
///
/// Returns `false` if injection failed (the process was terminated).
pub fn after_create(
    pi: &PROCESS_INFORMATION,
    blacklisted: bool,
    caller_wants_suspended: bool,
    params: &UsvfsParameters,
) -> bool {
    if !blacklisted {
        let dll = own_module_path();
        // SAFETY: `pi` was just filled by a successful CreateProcess; its
        // handles stay open for this call (the caller owns and closes them).
        let (process, thread) = unsafe {
            (
                BorrowedHandle::borrow_raw(pi.hProcess),
                BorrowedHandle::borrow_raw(pi.hThread),
            )
        };
        if let Err(e) = inject_child(process, thread, &dll, params) {
            error!("failed to inject into process {}: {e}", pi.dwProcessId);
            // SAFETY: valid process handle.
            unsafe { TerminateProcess(pi.hProcess, 1) };
            return false;
        }
        info!("injected into process {}", pi.dwProcessId);
    } else {
        info!("not injecting blacklisted process {}", pi.dwProcessId);
    }
    if !caller_wants_suspended {
        // SAFETY: valid thread handle.
        unsafe { windows_sys::Win32::System::Threading::ResumeThread(pi.hThread) };
    }
    true
}
