//! Windows FFI layer.
//!
//! All raw Windows calls used by the compatibility DLL outside of the hook
//! detours live here, each wrapped with its safety contract:
//!
//! * [`nt`]: NT native types, status codes and function signatures.
//! * [`shm`]: named file mappings (control block, snapshot generations).
//! * [`fs`]: cold-path file queries used while building the overlay.
//! * [`inject`]: DLL injection into suspended or running processes.
//! * [`process`]: small process helpers.

#![cfg(windows)]

pub mod fs;
pub mod inject;
pub mod nt;
pub mod process;
pub mod shm;

/// Win32 error code wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("win32 error {0}")]
pub struct Win32Error(pub u32);

impl Win32Error {
    pub fn last() -> Self {
        // SAFETY: trivial FFI call.
        Win32Error(unsafe { windows_sys::Win32::Foundation::GetLastError() })
    }
}

/// NUL-terminated UTF-16 copy of a `&str` (cold paths only).
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// NUL-terminated copy of UTF-16 units.
pub fn wide_units(s: &[u16]) -> Vec<u16> {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(s);
    v.push(0);
    v
}

/// Length of a NUL-terminated wide string.
///
/// # Safety
/// `p` must be null or point to a NUL-terminated UTF-16 string.
pub unsafe fn wcslen(p: *const u16) -> usize {
    if p.is_null() {
        return 0;
    }
    let mut n = 0;
    // SAFETY: caller guarantees NUL termination.
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
    }
    n
}

/// Borrow a NUL-terminated wide string as a slice (without the NUL).
///
/// # Safety
/// See [`wcslen`]; the memory must stay valid for `'a`.
pub unsafe fn wstr<'a>(p: *const u16) -> &'a [u16] {
    if p.is_null() {
        return &[];
    }
    // SAFETY: forwarded contract.
    unsafe { std::slice::from_raw_parts(p, wcslen(p)) }
}

/// Borrow a NUL-terminated narrow string as bytes (without the NUL).
///
/// # Safety
/// `p` must be null or a NUL-terminated C string valid for `'a`.
pub unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    // SAFETY: forwarded contract.
    unsafe { std::ffi::CStr::from_ptr(p.cast()).to_bytes() }
}
