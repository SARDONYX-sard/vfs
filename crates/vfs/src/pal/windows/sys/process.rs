//! Process helpers.
//!
//! Kernel handles are taken as [`BorrowedHandle`] (I/O safety): a safe
//! function must not accept a raw `HANDLE` value, because a closed and reused
//! handle value would silently operate on an unrelated object. Converting a
//! raw handle is the caller's `unsafe` `BorrowedHandle::borrow_raw`.

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use std::ptr::NonNull;

use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, IsWow64Process, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::pal::windows::sys::Win32Error;

/// Whether `pid` is still running.
pub fn is_alive(pid: u32) -> bool {
    // SAFETY: the handle is opened and closed here; nothing else sees it.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(h);
        ok
    }
}

/// A module (HMODULE) that is known to have been loaded when obtained.
///
/// Holding it does not pin the module: after a `FreeLibrary` the loader
/// simply fails lookups for it, which is not memory unsafe for the queries
/// offered here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Module(NonNull<c_void>);

impl Module {
    /// The module containing `addr`, if any. `addr` is only used as a lookup
    /// key and never dereferenced.
    pub fn containing(addr: *const c_void) -> Option<Module> {
        let mut m: *mut c_void = std::ptr::null_mut();
        // SAFETY: with FROM_ADDRESS the "name" parameter is an address that the
        // loader compares against module ranges; `m` is a valid out pointer.
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                addr as *const u16,
                &mut m,
            )
        };
        if ok == 0 {
            None
        } else {
            NonNull::new(m).map(Module)
        }
    }

    pub fn as_raw(self) -> *mut c_void {
        self.0.as_ptr()
    }
}

/// Full path of `module`, or of the executable for `None`.
pub fn module_path(module: Option<Module>) -> Result<Vec<u16>, Win32Error> {
    let raw = module.map_or(std::ptr::null_mut(), Module::as_raw);
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: `buf` is writable for `buf.len()` units; an unloaded module
        // makes the call fail instead of touching memory.
        let n = unsafe { GetModuleFileNameW(raw, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 {
            return Err(Win32Error::last());
        }
        if n < buf.len() {
            buf.truncate(n);
            return Ok(buf);
        }
        if buf.len() >= 32 * 1024 {
            return Err(Win32Error(122)); // ERROR_INSUFFICIENT_BUFFER
        }
        buf.resize(buf.len() * 2, 0);
    }
}

/// Whether the process is a 32-bit process on 64-bit Windows.
pub fn is_wow64(process: BorrowedHandle<'_>) -> Result<bool, Win32Error> {
    let mut w = 0i32;
    // SAFETY: the borrowed handle is valid for the duration of the call.
    if unsafe { IsWow64Process(process.as_raw_handle(), &mut w) } == 0 {
        return Err(Win32Error::last());
    }
    Ok(w != 0)
}

/// Whether `process` has the same bitness as the current process.
pub fn same_bitness(process: BorrowedHandle<'_>) -> Result<bool, Win32Error> {
    // SAFETY: the current-process pseudo handle is always valid and never closed.
    let me = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) };
    Ok(is_wow64(process)? == is_wow64(me)?)
}
