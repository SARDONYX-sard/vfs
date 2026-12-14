// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - include/usvfs/usvfs.h

//! Windows usvfs ABI, snapshot controller and injected runtime.

pub use crate::abi as api;
pub mod controller;
pub mod crash;
pub mod delta;
mod diagnostics;
pub mod log;
mod processes;
pub use crate::abi::params;
pub mod runtime;
pub mod shared;
pub mod spawn;

pub(crate) fn set_last_error(code: u32) {
    // SAFETY: sets this thread's Win32 error.
    unsafe { windows_sys::Win32::Foundation::SetLastError(code) }
}

pub(crate) fn connect(p: &params::UsvfsParameters, reset: bool) -> Result<(), u32> {
    log::set_level(p.level());
    crash::install_handler(p.crash_dumps_type, p.crash_dumps_dir());
    controller::connect(p, reset)
}

pub(crate) fn update(p: &params::UsvfsParameters) {
    log::set_level(p.level());
    if let Some(c) = controller::current() {
        let mut cur = c.params.write();
        cur.update_settings(p);
        c.control.write_params(&cur);
    }
    log::info!("parameters updated (log level {:?})", p.level());
}

pub(crate) fn name() -> String {
    controller::current()
        .map(|c| params::cstr_field(&c.params.read().current_shm_name).to_owned())
        .unwrap_or_default()
}

pub(crate) fn live_processes() -> Vec<u32> {
    controller::current()
        .map(|c| c.control.processes())
        .unwrap_or_default()
        .into_iter()
        .filter(|&p| crate::pal::windows::sys::process::is_alive(p))
        .collect()
}
