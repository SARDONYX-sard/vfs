//! Native ELF entry points for the usvfs controller ABI.
pub(crate) mod controller;
mod process;
use super::{Backend, Running};
use crate::abi::{
    guard,
    params::{UsvfsParameters, copy_cstr},
};
pub use process::proxy_main;
use std::collections::VecDeque;
use std::ffi::{c_char, c_void};
use std::sync::{Condvar, Mutex};

pub(crate) fn set_last_error(code: u32) {
    // SAFETY: errno is a writable thread-local int.
    unsafe {
        *libc::__errno_location() = code as i32;
    }
}
pub(crate) fn connect(p: &UsvfsParameters, reset: bool) -> Result<(), u32> {
    controller::open(p, reset).map_err(controller::code)?;
    log(format!("connected to {}", p.instance()));
    Ok(())
}
pub(crate) fn update(p: &UsvfsParameters) {
    if let Some(c) = controller::current() {
        c.params.lock().unwrap().update_settings(p);
    }
}
pub(crate) fn name() -> String {
    controller::current()
        .map(|c| c.params.lock().unwrap().instance().to_owned())
        .unwrap_or_default()
}
pub(crate) fn live_processes() -> Vec<u32> {
    controller::current()
        .map(|c| c.processes())
        .unwrap_or_default()
}

/// # Safety
/// The payload must contain a valid usvfs parameter block.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitHooks(data: *const c_void, size: usize) {
    guard((), || {
        if data.is_null() || size < size_of::<UsvfsParameters>() {
            set_last_error(libc::EINVAL as u32);
            return;
        }
        // SAFETY: caller supplies the parameter block, possibly unaligned.
        let params = unsafe { data.cast::<UsvfsParameters>().read_unaligned() };
        if let Err(e) = connect(&params, false) {
            set_last_error(e);
        }
    })
}

static LOG: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static READY: Condvar = Condvar::new();
fn log(message: String) {
    let mut q = LOG.lock().unwrap();
    if q.len() >= 256 {
        q.pop_front();
    }
    q.push_back(message);
    READY.notify_one();
}
#[unsafe(no_mangle)]
pub extern "C" fn usvfsInitLogging(_local: bool) {
    guard((), || LOG.lock().unwrap().clear())
}
#[unsafe(no_mangle)]
pub extern "C" fn usvfsPrintDebugInfo() {
    guard((), || {
        if let Some(c) = controller::current() {
            log(c.dump())
        }
    })
}
/// # Safety
/// The buffer must be writable for size bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsGetLogMessages(
    buffer: *mut c_char,
    size: usize,
    blocking: bool,
) -> bool {
    guard(false, || {
        if buffer.is_null() || size == 0 {
            return false;
        }
        let mut q = LOG.lock().unwrap();
        if blocking {
            q = READY.wait_while(q, |q| q.is_empty()).unwrap();
        }
        let message = q.pop_front();
        // SAFETY: pointer and size checked above, allocation per caller contract.
        let dst = unsafe { std::slice::from_raw_parts_mut(buffer.cast(), size) };
        copy_cstr(dst, message.as_deref().unwrap_or("").as_bytes());
        message.is_some()
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn usvfsCreateMiniDump(_ptrs: *mut c_void, t: u8, _path: *const u16) -> i32 {
    if t == 0 {
        0
    } else {
        set_last_error(libc::ENOTSUP as u32);
        libc::ENOTSUP
    }
}
