// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfsparameters.h
// - include/usvfs/usvfsparametersprivate.h
// - src/usvfs_dll/usvfsparameters.cpp

//! `usvfsParameters` and its C accessor functions (`usvfsparameters.h`).

use std::ffi::{c_char, c_int};

/// `enum class LogLevel : uint8_t`
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Debug = 0,
    Info = 1,
    Warning = 2,
    Error = 3,
}

impl LogLevel {
    pub fn from_u8(v: u8) -> LogLevel {
        match v {
            0 => LogLevel::Debug,
            1 => LogLevel::Info,
            2 => LogLevel::Warning,
            _ => LogLevel::Error,
        }
    }

    pub fn name(self) -> &'static std::ffi::CStr {
        match self {
            LogLevel::Debug => c"debug",
            LogLevel::Info => c"info",
            LogLevel::Warning => c"warning",
            LogLevel::Error => c"error",
        }
    }
}

/// `enum class CrashDumpsType : uint8_t`
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashDumpsType {
    None = 0,
    Mini = 1,
    Data = 2,
    Full = 3,
}

impl CrashDumpsType {
    pub fn name(v: u8) -> &'static std::ffi::CStr {
        match v {
            0 => c"none",
            1 => c"mini",
            2 => c"data",
            3 => c"full",
            _ => c"unknown",
        }
    }
}

/// Layout-compatible with usvfs' `struct usvfsParameters`
/// (`usvfsparametersprivate.h`). Callers only see an opaque pointer, but the
/// struct is also copied verbatim into injected processes, so keep it POD.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UsvfsParameters {
    pub instance_name: [u8; 65],
    pub current_shm_name: [u8; 65],
    pub current_inverse_shm_name: [u8; 65],
    pub debug_mode: bool,
    /// `LogLevel` as u8 (kept raw so any byte value from C stays valid).
    pub log_level: u8,
    /// `CrashDumpsType` as u8.
    pub crash_dumps_type: u8,
    pub crash_dumps_path: [u8; 260],
    // Explicitly initialize the MSVC alignment gap for byte-wise IPC.
    pub(crate) reserved: [u8; 2],
    pub delay_process_ms: c_int,
}

/// Deprecated `struct USVFSParameters` (public header, by value).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LegacyUsvfsParameters {
    pub instance_name: [u8; 65],
    pub current_shm_name: [u8; 65],
    pub current_inverse_shm_name: [u8; 65],
    pub debug_mode: bool,
    pub log_level: u8,
    pub crash_dumps_type: u8,
    pub crash_dumps_path: [u8; 260],
}

impl Default for UsvfsParameters {
    fn default() -> Self {
        UsvfsParameters {
            instance_name: [0; 65],
            current_shm_name: [0; 65],
            current_inverse_shm_name: [0; 65],
            debug_mode: false,
            log_level: LogLevel::Debug as u8,
            crash_dumps_type: CrashDumpsType::None as u8,
            crash_dumps_path: [0; 260],
            reserved: [0; 2],
            delay_process_ms: 0,
        }
    }
}

pub(crate) fn copy_cstr(dst: &mut [u8], src: &[u8]) {
    let n = src.len().min(dst.len() - 1);
    dst[..n].copy_from_slice(&src[..n]);
    dst[n..].iter_mut().for_each(|b| *b = 0);
}

pub(crate) fn cstr_field(f: &[u8]) -> &str {
    let end = f.iter().position(|&b| b == 0).unwrap_or(f.len());
    std::str::from_utf8(&f[..end]).unwrap_or("")
}

impl UsvfsParameters {
    pub(crate) fn update_settings(&mut self, p: &Self) {
        self.debug_mode = p.debug_mode;
        self.log_level = p.log_level;
        self.crash_dumps_type = p.crash_dumps_type;
        self.crash_dumps_path = p.crash_dumps_path;
        self.delay_process_ms = p.delay_process_ms;
    }
    pub fn instance(&self) -> &str {
        cstr_field(&self.instance_name)
    }

    pub fn set_instance(&mut self, name: &str) {
        // Same derivation as usvfs' usvfsParameters::setInstanceName.
        copy_cstr(&mut self.instance_name, name.as_bytes());
        copy_cstr(&mut self.current_shm_name[..61], name.as_bytes());
        self.current_inverse_shm_name = [0; 65];
        let inv = format!("inv_{name}");
        copy_cstr(&mut self.current_inverse_shm_name[..61], inv.as_bytes());
    }

    /// Crash dump directory (UTF-8 in the struct).
    pub fn crash_dumps_dir(&self) -> &str {
        cstr_field(&self.crash_dumps_path)
    }

    pub fn level(&self) -> LogLevel {
        LogLevel::from_u8(self.log_level)
    }

    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: repr(C) with every byte covered by initialized fields.
        unsafe { std::slice::from_raw_parts((self as *const Self).cast::<u8>(), size_of::<Self>()) }
    }
}

// ---------------------------------------------------------------------------
// Exports
// ---------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn usvfsCreateParameters() -> *mut UsvfsParameters {
    Box::into_raw(Box::default())
}

/// # Safety
/// `p` must be null or come from `usvfsCreateParameters`/`usvfsDupeParameters`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsDupeParameters(p: *mut UsvfsParameters) -> *mut UsvfsParameters {
    if p.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: caller contract.
    Box::into_raw(Box::new(unsafe { *p }))
}

/// # Safety
/// Both pointers must reference valid parameter objects.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsCopyParameters(
    source: *const UsvfsParameters,
    dest: *mut UsvfsParameters,
) {
    if !source.is_null() && !dest.is_null() {
        // SAFETY: caller contract.
        unsafe { *dest = *source };
    }
}

/// # Safety
/// `p` must be null or come from `usvfsCreateParameters`/`usvfsDupeParameters`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsFreeParameters(p: *mut UsvfsParameters) {
    if !p.is_null() {
        // SAFETY: caller contract.
        drop(unsafe { Box::from_raw(p) });
    }
}

/// # Safety
/// `p` valid, `name` null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsSetInstanceName(p: *mut UsvfsParameters, name: *const c_char) {
    // SAFETY: caller contract.
    unsafe {
        if let Some(p) = p.as_mut() {
            let s = cstr(name.cast());
            p.set_instance(&String::from_utf8_lossy(s));
        }
    }
}

/// # Safety
/// `p` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsSetDebugMode(p: *mut UsvfsParameters, debug_mode: i32) {
    // SAFETY: caller contract.
    if let Some(p) = unsafe { p.as_mut() } {
        p.debug_mode = debug_mode != 0;
    }
}

/// # Safety
/// `p` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsSetLogLevel(p: *mut UsvfsParameters, level: u8) {
    // SAFETY: caller contract.
    if let Some(p) = unsafe { p.as_mut() } {
        p.log_level = level;
    }
}

/// # Safety
/// `p` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsSetCrashDumpType(p: *mut UsvfsParameters, t: u8) {
    // SAFETY: caller contract.
    if let Some(p) = unsafe { p.as_mut() } {
        p.crash_dumps_type = t;
    }
}

/// # Safety
/// `p` valid, `path` null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsSetCrashDumpPath(p: *mut UsvfsParameters, path: *const c_char) {
    // SAFETY: caller contract.
    unsafe {
        if let Some(p) = p.as_mut() {
            let s = cstr(path.cast());
            if !s.is_empty() && s.len() < p.crash_dumps_path.len() {
                copy_cstr(&mut p.crash_dumps_path, s);
            } else {
                // usvfs disables crash dumps on an invalid / overlong path.
                p.crash_dumps_path = [0; 260];
                p.crash_dumps_type = CrashDumpsType::None as u8;
            }
        }
    }
}

/// # Safety
/// `p` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsSetProcessDelay(p: *mut UsvfsParameters, ms: c_int) {
    // SAFETY: caller contract.
    if let Some(p) = unsafe { p.as_mut() } {
        p.delay_process_ms = ms;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn usvfsLogLevelToString(lv: u8) -> *const c_char {
    LogLevel::from_u8(lv).name().as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn usvfsCrashDumpTypeToString(t: u8) -> *const c_char {
    CrashDumpsType::name(t).as_ptr()
}

/// Borrow a NUL-terminated narrow string as bytes (without the NUL).
///
/// # Safety
/// `p` must be null or a NUL-terminated C string valid for `'a`.
unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    // SAFETY: forwarded contract.
    unsafe { std::ffi::CStr::from_ptr(p.cast()).to_bytes() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_msvc() {
        // MSVC layout of usvfsParameters: 3*65 chars + bool + 2 enums(u8) + 260 chars,
        // then int aligned to 4.
        assert_eq!(std::mem::offset_of!(UsvfsParameters, debug_mode), 195);
        assert_eq!(std::mem::offset_of!(UsvfsParameters, crash_dumps_path), 198);
        assert_eq!(std::mem::offset_of!(UsvfsParameters, delay_process_ms), 460);
        assert_eq!(size_of::<UsvfsParameters>(), 464);
        assert_eq!(size_of::<LegacyUsvfsParameters>(), 458);
    }
}
