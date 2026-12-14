//! Current-directory information from the PEB, used to resolve the handle
//! relative names that `RtlDosPathNameToRelativeNtPathName` produces.
//!
//! The PEB (process environment block) is a per-process structure that the
//! loader fills in; its `ProcessParameters` hold the current directory as a
//! DOS path plus an open handle to it. When a program opens a relative path
//! (`data\x.esp`), the Win32 layer may pass `NtCreateFile` the name `x.esp`
//! relative to that handle instead of a full path; to know which virtual
//! directory such a name lives in we compare the root handle with the one
//! stored here. The offsets are those of the documented-by-usage
//! `RTL_USER_PROCESS_PARAMETERS` layout.

use super::*;

use crate::pal::windows::arch::{CURDIR_DOSPATH, CURDIR_HANDLE, PROCESS_PARAMETERS, peb};

unsafe extern "system" {
    fn RtlAcquirePebLock();
    fn RtlReleasePebLock();
}

/// If `handle` is the process current-directory handle, copy the current
/// directory DOS path (with trailing `\`) into `out` and return true.
pub fn current_dir_if(handle: HANDLE, out: &mut Vec<u16>) -> bool {
    if handle.is_null() {
        return false;
    }
    // SAFETY: documented-stable offsets of PEB / RTL_USER_PROCESS_PARAMETERS
    // for this architecture; the PEB lock serialises with SetCurrentDirectory.
    unsafe {
        RtlAcquirePebLock();
        let params = *(peb().add(PROCESS_PARAMETERS) as *const *const u8);
        let cur_handle = *(params.add(CURDIR_HANDLE) as *const HANDLE);
        let ok = cur_handle == handle;
        if ok {
            let us = params.add(CURDIR_DOSPATH) as *const UNICODE_STRING;
            out.extend_from_slice(unicode_units(us));
        }
        RtlReleasePebLock();
        ok
    }
}
