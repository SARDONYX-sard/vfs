// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h
// - include/usvfs/usvfs_version.h
// - src/usvfs_dll/usvfs.cpp

//! Logging and diagnostics: the shared log ring, debug info, minidumps,
//! the version string.

use std::ffi::{c_char, c_int, c_void};

use super::guard;
use crate::pal::windows::compat::controller;
#[cfg(feature = "log")]
use crate::pal::windows::compat::log;
#[cfg(feature = "log")]
use crate::pal::windows::compat::params::copy_cstr;

#[unsafe(no_mangle)]
pub extern "system" fn usvfsInitLogging(_to_local: bool) {
    guard((), || {
        #[cfg(feature = "log")]
        {
            log::install();
            let _ = log::ring();
        }
    })
}

/// # Safety
/// `buffer` must be valid for `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsGetLogMessages(
    buffer: *mut c_char,
    size: usize,
    blocking: bool,
) -> bool {
    guard(false, || {
        if buffer.is_null() || size == 0 {
            return false;
        }
        // SAFETY: caller contract.
        let dst = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), size) };
        dst[0] = 0;
        #[cfg(feature = "log")]
        {
            let Some(ring) = log::ring() else {
                return false;
            };
            let mut msg = Vec::new();
            loop {
                if ring.pop(&mut msg) {
                    copy_cstr(dst, &msg);
                    return true;
                }
                if !blocking {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        #[cfg(not(feature = "log"))]
        {
            // No log is ever produced; keep a blocking caller from spinning.
            if blocking {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            false
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsPrintDebugInfo() {
    guard((), || {
        if let Some(c) = controller::current() {
            crate::pal::windows::compat::log::warning!("===== debug =====\n{}", c.dump());
        }
    })
}

/// Write a dump of the current process into `path` (a directory).
/// Returns 0 on success (or for `CrashDumpsType::None`), otherwise the
/// usvfs error code.
///
/// # Safety
/// `ptrs` must be null or valid exception pointers of the calling thread;
/// `path` must be null or a NUL-terminated UTF-16 string.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsCreateMiniDump(
    ptrs: *mut c_void,
    t: u8,
    path: *const u16,
) -> c_int {
    let r = std::panic::catch_unwind(|| {
        // SAFETY: caller contract.
        let dir = unsafe { crate::pal::windows::sys::wstr(path) };
        // SAFETY: caller contract.
        unsafe { crate::pal::windows::compat::crash::write_dump(ptrs.cast(), t, dir) }
    });
    r.unwrap_or(crate::pal::windows::compat::crash::code::PANIC)
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsVersionString() -> *const c_char {
    // Report the usvfs version we are ABI compatible with.
    c"0.5.7.2".as_ptr()
}
