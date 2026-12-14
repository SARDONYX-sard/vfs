// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_proxy/main.cpp
// - src/usvfs_helper/inject.cpp

//! `usvfs_proxy_{x64,x86}.exe` replacement.
//!
//! Command line (same as usvfs):
//!
//! ```text
//! usvfs_proxy --instance <name> (--executable <path> [args...] | --pid <pid> [--tid <tid>])
//! ```
//!
//! Used when the hooked process and its child differ in bitness: the proxy of
//! the child's architecture performs the injection.

use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::ExitCode;

use super::compat::log::{error, info};
use super::compat::shared::{Control, SharedConfig, snapshot_name};
use super::compat::spawn::{DLL_NAME, INIT_FUNCTION};
use crate::pal::windows::sys::inject;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessW, OpenProcess, OpenThread, PROCESS_ALL_ACCESS,
    PROCESS_INFORMATION, ResumeThread, STARTUPINFOW, THREAD_ALL_ACCESS,
};

struct Args {
    instance: String,
    executable: Option<String>,
    pid: u32,
    tid: u32,
    rest: Vec<String>,
}

fn parse() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let mut a = Args {
        instance: String::new(),
        executable: None,
        pid: 0,
        tid: 0,
        rest: Vec::new(),
    };
    while let Some(k) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("argument missing {k}"));
        match k.as_str() {
            "--instance" => a.instance = val()?,
            "--executable" => a.executable = Some(val()?),
            "--pid" => a.pid = val()?.parse().map_err(|e| format!("--pid: {e}"))?,
            "--tid" => a.tid = val()?.parse().map_err(|e| format!("--tid: {e}"))?,
            _ => a.rest.push(k),
        }
    }
    if a.instance.is_empty() {
        return Err("argument missing instance".into());
    }
    Ok(a)
}

fn config_of(instance: &str, control: &Control) -> SharedConfig {
    let g = control.generation();
    if g == 0 {
        return SharedConfig::default();
    }
    let Ok(map) =
        crate::pal::windows::sys::shm::Mapping::open(&snapshot_name(instance, g), 0, false)
    else {
        return SharedConfig::default();
    };
    // SAFETY: published generations are immutable.
    match crate::overlay::Snapshot::from_bytes(unsafe { map.bytes() }) {
        Ok(s) => SharedConfig::decode(s.extra()),
        Err(_) => SharedConfig::default(),
    }
}

fn dll_path() -> Vec<u16> {
    let exe = crate::pal::windows::sys::process::module_path(None).unwrap_or_default();
    let dir_end = exe
        .iter()
        .rposition(|&u| u == crate::os::windows::path::SEP)
        .unwrap_or(0);
    let mut p = exe[..dir_end].to_vec();
    p.push(crate::os::windows::path::SEP);
    p.extend(DLL_NAME.encode_utf16());
    p
}

fn owned(h: *mut std::ffi::c_void, what: &str) -> Result<OwnedHandle, String> {
    if h.is_null() {
        return Err(format!(
            "{what}: {}",
            crate::pal::windows::sys::Win32Error::last()
        ));
    }
    // SAFETY: freshly opened handle that nobody else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

/// What every injection needs: our DLL next to the proxy and the
/// parameters the hooked process starts with.
struct Payload {
    dll: Vec<u16>,
    params: Vec<u8>,
}

impl Payload {
    /// Inject into `process` through `thread`, which must be suspended.
    fn inject_suspended(&self, process: &OwnedHandle, thread: &OwnedHandle) -> Result<(), String> {
        inject::inject_suspended(
            process.as_handle(),
            thread.as_handle(),
            &self.dll,
            INIT_FUNCTION,
            &self.params,
        )
        .map_err(|e| e.to_string())
    }
}

fn run() -> Result<(), String> {
    let a = parse()?;
    let control = Control::open(&a.instance)
        .map_err(|e| format!("failed to connect to vfs {}: {e}", a.instance))?;
    let payload = Payload {
        dll: dll_path(),
        params: control.read_params().as_bytes().to_vec(),
    };
    let config = config_of(&a.instance, &control);
    info!(
        "proxy: instance {} exe {:?} pid {}",
        a.instance, a.executable, a.pid
    );
    match &a.executable {
        Some(exe) => start_executable(exe, &a.rest, &config, &payload),
        None if a.pid != 0 => attach(a.pid, a.tid, &config, &payload),
        None => Err("not all required settings set".into()),
    }
}

/// `--executable`: start it suspended (no instruction of it has run yet),
/// inject, then let it run.
fn start_executable(
    exe: &str,
    rest: &[String],
    config: &SharedConfig,
    payload: &Payload,
) -> Result<(), String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(rest);
    let exe_w = super::command_line::wide(cmd.get_program());
    let mut cmd_w = super::command_line::command_line(&cmd).map_err(|e| e.to_string())?;
    let cwd = std::path::Path::new(exe)
        .parent()
        .map(|p| super::command_line::wide(p.as_os_str()));
    // SAFETY: zeroed POD structs.
    let (mut si, mut pi): (STARTUPINFOW, PROCESS_INFORMATION) =
        unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    si.cb = size_of::<STARTUPINFOW>() as u32;
    // SAFETY: valid NUL-terminated buffers and out-structs.
    let ok = unsafe {
        CreateProcessW(
            exe_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_SUSPENDED,
            std::ptr::null(),
            cwd.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(format!(
            "failed to start {exe}: {}",
            crate::pal::windows::sys::Win32Error::last()
        ));
    }
    let process = owned(pi.hProcess, "process")?;
    let thread = owned(pi.hThread, "thread")?;
    if !config.is_blacklisted(&exe.encode_utf16().collect::<Vec<_>>(), &[]) {
        payload.inject_suspended(&process, &thread)?;
    }
    // SAFETY: owned thread handle.
    unsafe { ResumeThread(thread.as_raw_handle()) };
    Ok(())
}

/// `--pid [--tid]`: inject into an existing process, through the given
/// (suspended) thread, or else by suspending all of its threads.
fn attach(pid: u32, tid: u32, config: &SharedConfig, payload: &Payload) -> Result<(), String> {
    // SAFETY: plain FFI; the result is owned right away.
    let process = owned(
        unsafe { OpenProcess(PROCESS_ALL_ACCESS, 0, pid) },
        "OpenProcess",
    )?;
    let exe_path = process_image(&process);
    if config.is_blacklisted(&exe_path, &[]) {
        info!(
            "not injecting {} as application is blacklisted",
            crate::os::windows::path::display(&exe_path)
        );
        return Ok(());
    }
    if tid != 0 {
        // SAFETY: plain FFI; the result is owned right away.
        let thread = owned(
            unsafe { OpenThread(THREAD_ALL_ACCESS, 0, tid) },
            "OpenThread",
        )?;
        return payload.inject_suspended(&process, &thread);
    }
    inject::inject_running(
        process.as_handle(),
        pid,
        &payload.dll,
        INIT_FUNCTION,
        &payload.params,
    )
    .map_err(|e| e.to_string())
}

/// The executable path of `process` (empty on failure).
fn process_image(process: &OwnedHandle) -> Vec<u16> {
    let mut buf = vec![0u16; 1024];
    // SAFETY: valid handle and buffer.
    let n = unsafe {
        windows_sys::Win32::System::ProcessStatus::GetModuleFileNameExW(
            process.as_raw_handle(),
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    };
    buf.truncate(n as usize);
    buf
}

pub fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            error!("proxy: {e}");
            eprintln!("usvfs proxy: {e}");
            ExitCode::FAILURE
        }
    }
}
