// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/kernel32.cpp

//! kernelbase detours: child processes and module names.
//!
//! * `CreateProcessInternalW`: the function behind every Win32
//!   `CreateProcess*` variant. A child of a hooked process must see the VFS
//!   too, so we start it suspended (its first instruction has not run yet),
//!   inject our DLL (`crate::spawn`) and only then let it run. A program that
//!   only a mod has is started by its physical path (`super::program`).
//! * `GetModuleFileNameW`: the path a loaded DLL / EXE was loaded from. A
//!   module loaded through a redirect physically lives in a mod; programs
//!   that locate their data relative to it must get the virtual path.

use std::ffi::c_void;

use vfs_path::fold_into;
use vfs_win::nt::*;
use windows_sys::Win32::System::Threading::{CREATE_SUSPENDED, PROCESS_INFORMATION};

use super::resolve::real_file;
use super::{originals, program, run};

#[allow(clippy::too_many_arguments)]
pub(super) unsafe extern "system" fn create_process_internal_w(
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
    process_information: *mut PROCESS_INFORMATION,
    new_token: *mut HANDLE,
) -> i32 {
    let orig = originals()
        .create_process_internal_w
        .expect("hooked only if present");
    let call = |application_name: *const u16, flags: u32| {
        // SAFETY: forwarding with possibly extra CREATE_SUSPENDED and the
        // physical path of the program.
        unsafe {
            orig(
                token,
                application_name,
                command_line,
                process_attributes,
                thread_attributes,
                inherit_handles,
                flags,
                environment,
                current_directory,
                startup_info,
                process_information,
                new_token,
            )
        }
    };
    // SAFETY: caller strings are NUL-terminated or null.
    let found = unsafe { program::find(application_name, command_line) };
    // `None`: not hooked, or a call of our own code.
    let Some(real) = run(
        || None,
        |rt, s| Some(Some(found.and_then(|path| real_file(rt, &path, s)))),
    ) else {
        return call(application_name, creation_flags);
    };
    let real = real.map(|path| vfs_win::wide_units(&path));
    // The command line stays as it is: the child sees the virtual path as its
    // first argument.
    let program = real.as_ref().map_or(application_name, |path| path.as_ptr());
    // Not inside `run`: the call looks up the current directory of the child,
    // which may be virtual too.
    let ok = call(program, creation_flags | CREATE_SUSPENDED);
    if ok == 0 || process_information.is_null() {
        return ok;
    }
    run(
        || (),
        |rt, _| {
            let view = rt.view();
            // SAFETY: caller strings are NUL-terminated or null.
            let (app, cmd) =
                unsafe { (vfs_win::wstr(application_name), vfs_win::wstr(command_line)) };
            let blacklisted = view.config.is_blacklisted(app, cmd);
            // SAFETY: filled by the successful call.
            let pi = unsafe { &*process_information };
            let params = rt.live_params();
            // Injects (unless blacklisted) and resumes the main thread unless
            // the caller itself asked for a suspended process.
            crate::spawn::after_create(
                pi,
                blacklisted,
                creation_flags & CREATE_SUSPENDED != 0,
                &params,
            );
            Some(())
        },
    );
    ok
}

/// Exported under the C++ name that it has in usvfs: programs that hook
/// `GetModuleFileNameW` themselves look it up as soon as a `usvfs_x64.dll` is
/// loaded, and hook this function, not that of kernelbase. Skyrim Together
/// ends with "Fatal Minhook error" if the name is missing. The name is that of
/// x64; on x86 the C++ name would differ, and nothing is known to look for it.
#[cfg_attr(
    target_arch = "x86_64",
    unsafe(export_name = "?hook_GetModuleFileNameW@usvfs@@YAKPEAUHINSTANCE__@@PEA_WK@Z")
)]
pub(super) unsafe extern "system" fn get_module_file_name_w(
    module: *mut c_void,
    filename: *mut u16,
    size: u32,
) -> u32 {
    let orig = originals()
        .get_module_file_name_w
        .expect("hooked only if present");
    // SAFETY: forwarding.
    let n = unsafe { orig(module, filename, size) };
    if n == 0 || n >= size || filename.is_null() {
        return n;
    }
    run(
        || n,
        |rt, s| {
            let view = rt.view();
            let snap = view.snapshot()?;
            // SAFETY: the original wrote n units.
            let got = unsafe { std::slice::from_raw_parts(filename, n as usize) };
            // Physical (mod) path -> the virtual path that maps to it.
            fold_into(got, &mut s.folded);
            let node = snap.inverse_lookup(&s.folded, &mut s.tmp)?;
            s.dos.clear();
            node.write_virtual_path(&mut s.dos);
            if s.dos.len() + 1 > size as usize {
                return None;
            }
            // SAFETY: size checked above.
            unsafe {
                std::ptr::copy_nonoverlapping(s.dos.as_ptr(), filename, s.dos.len());
                *filename.add(s.dos.len()) = 0;
            }
            Some(s.dos.len() as u32)
        },
    )
}
