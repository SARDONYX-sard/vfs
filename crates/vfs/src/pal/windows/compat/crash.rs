// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/usvfs.cpp

//! Crash dumps, compatible with usvfs.
//!
//! * `usvfsCreateMiniDump` writes a dump of the calling process (MO2 uses it
//!   for its own crashes).
//! * When the parameters ask for crash dumps, hooked processes install a
//!   vectored exception handler that writes a dump for exceptions raised
//!   inside this DLL, so a fault in a detour can be diagnosed.
//!
//! `dbghelp.dll` is loaded only when a dump is written, so it is never pulled
//! into every hooked process.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION,
    MiniDumpNormal, MiniDumpWithDataSegs, MiniDumpWithFullMemory, MiniDumpWithHandleData,
    MiniDumpWithProcessThreadData, MiniDumpWithUnloadedModules,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
};

use crate::pal::windows::compat::params::CrashDumpsType;

type MiniDumpWriteDumpFn = unsafe extern "system" fn(
    process: HANDLE,
    pid: u32,
    file: HANDLE,
    dump_type: i32,
    exception: *const MINIDUMP_EXCEPTION_INFORMATION,
    user_stream: *const c_void,
    callback: *const c_void,
) -> i32;

/// usvfs result codes of `usvfsCreateMiniDump`.
pub mod code {
    pub const OK: i32 = 0;
    pub const NO_DBGHELP: i32 = 1;
    pub const PANIC: i32 = 2;
    pub const NO_NAME: i32 = 4;
    pub const NO_FUNCTION: i32 = 5;
    pub const CANNOT_CREATE: i32 = 6;
    pub const WRITE_FAILED: i32 = 7;
}

fn dump_flags(t: u8) -> i32 {
    let mut f = MiniDumpNormal
        | MiniDumpWithHandleData
        | MiniDumpWithUnloadedModules
        | MiniDumpWithProcessThreadData;
    if t == CrashDumpsType::Data as u8 {
        f |= MiniDumpWithDataSegs;
    }
    if t == CrashDumpsType::Full as u8 {
        f |= MiniDumpWithFullMemory;
    }
    f
}

/// Create `<dir>\<exe>-<pid>.dmp` (or `..._NN.dmp` if taken) exclusively.
fn create_dump_file(dir: &[u16]) -> Option<HANDLE> {
    use std::os::windows::ffi::OsStringExt;
    let _ = std::fs::create_dir_all(std::ffi::OsString::from_wide(dir));
    let exe = crate::pal::windows::sys::process::module_path(None).ok()?;
    let name = exe.rsplit(|&u| u == crate::os::windows::path::SEP).next()?;
    // SAFETY: trivial FFI.
    let pid = unsafe { GetCurrentProcessId() };
    for n in 0..100 {
        let mut path = dir.to_vec();
        if path.last() != Some(&crate::os::windows::path::SEP) {
            path.push(crate::os::windows::path::SEP);
        }
        path.extend_from_slice(name);
        let suffix = if n == 0 {
            format!("-{pid}.dmp")
        } else {
            format!("-{pid}_{n:02}.dmp")
        };
        path.extend(suffix.encode_utf16());
        path.push(0);
        // SAFETY: NUL-terminated path; CREATE_NEW never truncates a file.
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE,
                0,
                std::ptr::null(),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if h != INVALID_HANDLE_VALUE {
            return Some(h);
        }
        // ERROR_FILE_EXISTS: try the next name; anything else is final.
        // SAFETY: trivial FFI.
        if unsafe { GetLastError() } != 80 {
            return None;
        }
    }
    None
}

/// Write a dump of the current process into `dir`.
///
/// # Safety
/// `exception` must be null or valid exception pointers of the current
/// thread.
pub unsafe fn write_dump(exception: *const EXCEPTION_POINTERS, t: u8, dir: &[u16]) -> i32 {
    if t == CrashDumpsType::None as u8 {
        return code::OK;
    }
    let dll: Vec<u16> = "dbghelp.dll\0".encode_utf16().collect();
    // SAFETY: NUL-terminated name.
    let module = unsafe { LoadLibraryW(dll.as_ptr()) };
    if module.is_null() {
        return code::NO_DBGHELP;
    }
    let r = (|| {
        let Some(h) = create_dump_file(dir) else {
            return code::NO_NAME;
        };
        // SAFETY: valid module handle and NUL-terminated export name.
        let Some(f) = (unsafe { GetProcAddress(module, c"MiniDumpWriteDump".as_ptr().cast()) })
        else {
            // SAFETY: we own h.
            unsafe { CloseHandle(h) };
            return code::NO_FUNCTION;
        };
        // SAFETY: MiniDumpWriteDump has this signature.
        let f: MiniDumpWriteDumpFn = unsafe { std::mem::transmute(f) };
        let info = MINIDUMP_EXCEPTION_INFORMATION {
            // SAFETY: trivial FFI.
            ThreadId: unsafe { GetCurrentThreadId() },
            ExceptionPointers: exception as *mut EXCEPTION_POINTERS,
            ClientPointers: 0,
        };
        // SAFETY: valid process/file handles; `info` lives across the call.
        let ok = unsafe {
            f(
                GetCurrentProcess(),
                GetCurrentProcessId(),
                h,
                dump_flags(t),
                if exception.is_null() {
                    std::ptr::null()
                } else {
                    &info
                },
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        // SAFETY: we own h.
        unsafe { CloseHandle(h) };
        if ok != 0 {
            code::OK
        } else {
            code::WRITE_FAILED
        }
    })();
    // SAFETY: loaded above.
    unsafe { FreeLibrary(module) };
    r
}

struct HandlerConfig {
    dump_type: u8,
    dir: Vec<u16>,
    module: (usize, usize),
}

static HANDLER: OnceLock<HandlerConfig> = OnceLock::new();

/// Address range of this DLL's image.
fn own_image() -> Option<(usize, usize)> {
    let m = crate::pal::windows::sys::process::Module::containing(own_image as *const c_void)?;
    let base = m.as_raw() as *const u8;
    // SAFETY: `base` is the mapped image of this module: its DOS header
    // points at the NT headers, whose optional header holds SizeOfImage at
    // offset 0x50 for both PE32 and PE32+.
    let size = unsafe {
        let nt = base.add(std::ptr::read_unaligned(base.add(0x3c) as *const u32) as usize);
        std::ptr::read_unaligned(nt.add(0x50) as *const u32) as usize
    };
    Some((base as usize, base as usize + size))
}

unsafe extern "system" fn vectored_handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    const CONTINUE_SEARCH: i32 = 0;
    const CPP_EXCEPTION: u32 = 0xE06D_7363;
    let Some(cfg) = HANDLER.get() else {
        return CONTINUE_SEARCH;
    };
    // SAFETY: the system passes valid exception pointers.
    let (code, addr) = unsafe {
        let r = (*info).ExceptionRecord;
        ((*r).ExceptionCode as u32, (*r).ExceptionAddress as usize)
    };
    // Only real faults (not informational codes or C++/Rust unwinding) that
    // originate in this DLL: first-chance exceptions elsewhere are the host
    // program's business.
    if code < 0x8000_0000 || code == CPP_EXCEPTION {
        return CONTINUE_SEARCH;
    }
    if !(cfg.module.0 <= addr && addr < cfg.module.1) {
        return CONTINUE_SEARCH;
    }
    // Keep our own hooks out of the dump writer.
    let _guard = crate::pal::windows::compat::runtime::HookGuard::enter();
    // SAFETY: `info` is valid for this thread.
    unsafe { write_dump(info, cfg.dump_type, &cfg.dir) };
    CONTINUE_SEARCH
}

/// Install the vectored handler (once per process) if `dump_type` asks for
/// dumps.
pub fn install_handler(dump_type: u8, dir: &str) {
    if dump_type == CrashDumpsType::None as u8 || dir.is_empty() {
        return;
    }
    let Some(module) = own_image() else { return };
    let mut first = false;
    HANDLER.get_or_init(|| {
        first = true;
        HandlerConfig {
            dump_type,
            dir: dir.encode_utf16().collect(),
            module,
        }
    });
    if first {
        // SAFETY: the handler is a valid function for the process lifetime.
        unsafe { AddVectoredExceptionHandler(0, Some(vectored_handler)) };
    }
}
