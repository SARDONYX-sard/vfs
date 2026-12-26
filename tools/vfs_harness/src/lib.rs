// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h

//! Drive a usvfs-ABI DLL (the stock `usvfs_x64.dll` or ours) exactly like
//! MO2 does: create parameters, `usvfsCreateVFS`, link mappings,
//! `usvfsCreateProcessHooked`, wait.
//!
//! Because both DLLs are loaded through the same C ABI, the same scenario
//! can be measured against either implementation.

#![cfg(windows)]

use std::ffi::{CString, c_char, c_void};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use libloading::{Library, Symbol};
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, INFINITE, PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};

pub const LINKFLAG_FAILIFEXISTS: u32 = 0x1;
pub const LINKFLAG_CREATETARGET: u32 = 0x4;
/// Only in this DLL, not in usvfs.
pub const LINKFLAG_COPYONWRITE: u32 = 0x1000_0000;
pub const LINKFLAG_RECURSIVE: u32 = 0x8;

type Bool = i32;

/// One mapping as MO2 would issue it.
#[derive(Debug, Clone)]
pub enum Link {
    Dir {
        source: PathBuf,
        destination: PathBuf,
        flags: u32,
    },
    File {
        source: PathBuf,
        destination: PathBuf,
        flags: u32,
    },
}

/// A loaded usvfs-compatible DLL.
pub struct Usvfs {
    lib: Library,
    params: *mut c_void,
}

fn wide(p: &Path) -> Vec<u16> {
    vfs_win::wide(&p.to_string_lossy())
}

impl Usvfs {
    /// Load the DLL at `path` and create an instance called `instance`.
    ///
    /// # Safety
    /// `path` must be a DLL that implements the usvfs ABI.
    pub unsafe fn load(path: &Path, instance: &str, log_level: u8) -> Result<Usvfs, String> {
        // SAFETY: caller contract.
        let lib =
            unsafe { Library::new(path) }.map_err(|e| format!("{}: {e:?}", path.display()))?;
        let mut u = Usvfs {
            lib,
            params: std::ptr::null_mut(),
        };
        let name = CString::new(instance).map_err(|e| e.to_string())?;
        // SAFETY: usvfs ABI signatures.
        unsafe {
            let create: Symbol<unsafe extern "C" fn() -> *mut c_void> =
                u.sym(b"usvfsCreateParameters\0")?;
            u.params = create();
            let set_name: Symbol<unsafe extern "C" fn(*mut c_void, *const c_char)> =
                u.sym(b"usvfsSetInstanceName\0")?;
            set_name(u.params, name.as_ptr());
            let set_level: Symbol<unsafe extern "C" fn(*mut c_void, u8)> =
                u.sym(b"usvfsSetLogLevel\0")?;
            set_level(u.params, log_level);
            let init: Symbol<unsafe extern "system" fn(bool)> = u.sym(b"usvfsInitLogging\0")?;
            init(false);
            let create_vfs: Symbol<unsafe extern "system" fn(*const c_void) -> Bool> =
                u.sym(b"usvfsCreateVFS\0")?;
            if create_vfs(u.params) == 0 {
                return Err("usvfsCreateVFS failed".into());
            }
        }
        Ok(u)
    }

    unsafe fn sym<T>(&self, name: &[u8]) -> Result<Symbol<'_, T>, String> {
        // SAFETY: caller supplies the right type for the symbol.
        unsafe { self.lib.get(name) }.map_err(|e| format!("{}: {e}", String::from_utf8_lossy(name)))
    }

    pub fn link(&self, l: &Link) -> Result<(), String> {
        let (f, s, d, flags) = match l {
            Link::Dir {
                source,
                destination,
                flags,
            } => (
                &b"usvfsVirtualLinkDirectoryStatic\0"[..],
                source,
                destination,
                *flags,
            ),
            Link::File {
                source,
                destination,
                flags,
            } => (&b"usvfsVirtualLinkFile\0"[..], source, destination, *flags),
        };
        let (sw, dw) = (wide(s), wide(d));
        // SAFETY: usvfs ABI signature, NUL-terminated strings.
        unsafe {
            let func: Symbol<unsafe extern "system" fn(*const u16, *const u16, u32) -> Bool> =
                self.sym(f)?;
            if func(sw.as_ptr(), dw.as_ptr(), flags) == 0 {
                return Err(format!(
                    "link {l:?} failed: {}",
                    vfs_win::Win32Error::last()
                ));
            }
        }
        Ok(())
    }

    pub fn dump(&self) -> String {
        // SAFETY: usvfs ABI signature.
        unsafe {
            let Ok(f) = self.sym::<unsafe extern "system" fn(*mut c_char, *mut usize) -> Bool>(
                b"usvfsCreateVFSDump\0",
            ) else {
                return String::new();
            };
            let mut size = 0usize;
            f(std::ptr::null_mut(), &mut size);
            let mut buf = vec![0u8; size + 1];
            let mut size2 = buf.len();
            f(buf.as_mut_ptr().cast(), &mut size2);
            String::from_utf8_lossy(&buf[..size.min(buf.len())])
                .trim_end_matches('\0')
                .to_owned()
        }
    }

    /// Drain pending log lines.
    pub fn logs(&self) -> Vec<String> {
        let mut out = Vec::new();
        // SAFETY: usvfs ABI signature.
        unsafe {
            let Ok(f) = self.sym::<unsafe extern "system" fn(*mut c_char, usize, bool) -> bool>(
                b"usvfsGetLogMessages\0",
            ) else {
                return out;
            };
            let mut buf = vec![0u8; 1024];
            while f(buf.as_mut_ptr().cast(), buf.len(), false) {
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                out.push(String::from_utf8_lossy(&buf[..end]).into_owned());
            }
        }
        out
    }

    /// `usvfsCreateProcessHooked` + wait. Returns (exit code, wall time).
    pub fn run_hooked(
        &self,
        exe: &Path,
        args: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> Result<(u32, Duration), String> {
        let mut cmd_w = vfs_win::wide(&command_line(exe, args));
        let exe_w = wide(exe);
        let cwd_w = cwd.map(wide);
        type CreateProcessHooked = unsafe extern "system" fn(
            *const u16,
            *mut u16,
            *const c_void,
            *const c_void,
            Bool,
            u32,
            *const c_void,
            *const u16,
            *const STARTUPINFOW,
            *mut PROCESS_INFORMATION,
        ) -> Bool;
        // SAFETY: the usvfs ABI signature of this export.
        let f: Symbol<CreateProcessHooked> = unsafe { self.sym(b"usvfsCreateProcessHooked\0")? };
        // SAFETY: zeroed POD structs.
        let (mut si, mut pi): (STARTUPINFOW, PROCESS_INFORMATION) =
            unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let start = Instant::now();
        // SAFETY: usvfs ABI signature; NUL-terminated buffers and out-structs.
        let ok = unsafe {
            f(
                exe_w.as_ptr(),
                cmd_w.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                std::ptr::null(),
                cwd_w.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                &si,
                &mut pi,
            )
        };
        if ok == 0 {
            return Err(format!(
                "usvfsCreateProcessHooked failed: {}",
                vfs_win::Win32Error::last()
            ));
        }
        // SAFETY: fresh handles from the call above, owned by nobody else.
        let (process, _thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(pi.hProcess),
                OwnedHandle::from_raw_handle(pi.hThread),
            )
        };
        let ms = timeout.as_millis().min(INFINITE as u128 - 1) as u32;
        // SAFETY: valid process handle (closed on drop).
        if unsafe { WaitForSingleObject(process.as_raw_handle(), ms) } != WAIT_OBJECT_0 {
            return Err("hooked process timed out".into());
        }
        let mut code = 0u32;
        // SAFETY: as above.
        unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) };
        Ok((code, start.elapsed()))
    }
}

/// `"exe" arg1 "arg with spaces" ...` as `CreateProcess` expects it.
fn command_line(exe: &Path, args: &[String]) -> String {
    let mut cmd = format!("\"{}\"", exe.display());
    for a in args {
        cmd.push(' ');
        if a.contains(' ') {
            cmd.push('"');
            cmd.push_str(a);
            cmd.push('"');
        } else {
            cmd.push_str(a);
        }
    }
    cmd
}

impl Drop for Usvfs {
    fn drop(&mut self) {
        // SAFETY: usvfs ABI signatures; params came from usvfsCreateParameters.
        unsafe {
            if let Ok(f) = self.sym::<unsafe extern "system" fn()>(b"usvfsDisconnectVFS\0") {
                f();
            }
            if let Ok(f) = self.sym::<unsafe extern "C" fn(*mut c_void)>(b"usvfsFreeParameters\0") {
                f(self.params);
            }
        }
    }
}
