// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/usvfs.cpp
// - src/usvfs_dll/hookmanager.cpp

//! Process start-up: `InitHooks`, called by the injection stub right after
//! our DLL was loaded into a new process (see `crate::pal::windows::sys::inject`).
//!
//! It connects to the VFS instance (shared memory created by MO2's
//! controller), installs the hooks and force-loads the libraries configured
//! for this executable. The process's own code has not run yet at that point.

use super::{RUNTIME, Runtime, hooks};
use crate::pal::windows::compat::log::info;
use crate::pal::windows::compat::params::UsvfsParameters;

// ---------------------------------------------------------------------------
// Initialisation (InitHooks)
// ---------------------------------------------------------------------------

/// Called by the injection stub: `void __cdecl InitHooks(LPVOID, size_t)`.
///
/// # Safety
/// `user_data` must point to `user_data_size` readable bytes containing a
/// `usvfsParameters`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitHooks(user_data: *const std::ffi::c_void, user_data_size: usize) {
    let r = std::panic::catch_unwind(|| {
        if user_data.is_null() || user_data_size < size_of::<UsvfsParameters>() {
            return;
        }
        // SAFETY: caller contract; unaligned read of a POD struct.
        let params = unsafe { std::ptr::read_unaligned(user_data as *const UsvfsParameters) };
        init(params);
    });
    if r.is_err() {
        crate::pal::windows::compat::log::error!("panic during InitHooks");
    }
}

fn init(params: UsvfsParameters) {
    crate::pal::windows::compat::log::set_level(params.level());
    crate::pal::windows::compat::crash::install_handler(
        params.crash_dumps_type,
        params.crash_dumps_dir(),
    );
    if params.debug_mode {
        // SAFETY: trivial FFI.
        while unsafe { windows_sys::Win32::System::Diagnostics::Debug::IsDebuggerPresent() } == 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    if params.delay_process_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(
            params.delay_process_ms as u64,
        ));
    }
    if RUNTIME.get().is_some() {
        info!("InitHooks called twice; ignoring");
        return;
    }
    let rt = match Runtime::new(params) {
        Ok(rt) => rt,
        Err(e) => {
            crate::pal::windows::compat::log::error!("{e}");
            return;
        }
    };
    // SAFETY: trivial FFI.
    let pid = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessId() };
    rt.control.register_process(pid);
    let rt = RUNTIME.get_or_init(|| rt);

    if let Err(e) = hooks::install() {
        crate::pal::windows::compat::log::error!("failed to install hooks: {e}");
        return;
    }
    info!(
        "hooks installed in process {pid} (instance {})",
        rt.instance
    );

    // Force-load libraries configured for this executable.
    let exe = crate::pal::windows::sys::process::module_path(None).unwrap_or_default();
    let name = exe
        .rsplit(|&u| u == crate::os::windows::path::SEP)
        .next()
        .unwrap_or(&[]);
    for lib in rt.view().config.libraries_for(name) {
        let w = crate::pal::windows::sys::wide_units(&lib);
        // SAFETY: NUL-terminated path.
        let h = unsafe {
            windows_sys::Win32::System::LibraryLoader::LoadLibraryExW(
                w.as_ptr(),
                std::ptr::null_mut(),
                0,
            )
        };
        if h.is_null() {
            crate::pal::windows::compat::log::error!(
                "failed to force load {}",
                crate::os::windows::path::display(&lib)
            );
        } else {
            info!("force loaded {}", crate::os::windows::path::display(&lib));
        }
    }
}
