//! Caller-owned process list buffers.
use super::{Bool, FALSE, TRUE, controller::err, guard, platform::live_processes, set_last_error};
use std::ffi::c_void;
/// # Safety
/// `count` valid; `ids` null or valid for `*count` entries.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsGetVFSProcessList(count: *mut usize, ids: *mut u32) -> Bool {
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
) -> Bool {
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
