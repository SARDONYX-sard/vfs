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

#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::ExitCode;

use usvfs_x64::log::{error, info};
use usvfs_x64::shared::{Control, SharedConfig, snapshot_name};
use usvfs_x64::spawn::{DLL_NAME, INIT_FUNCTION};
use vfs_win::inject;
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
    let Ok(map) = vfs_win::shm::Mapping::open(&snapshot_name(instance, g), 0, false) else {
        return SharedConfig::default();
    };
    // SAFETY: published generations are immutable.
    match vfs_core::Snapshot::from_bytes(unsafe { map.bytes() }) {
        Ok(s) => SharedConfig::decode(s.extra()),
        Err(_) => SharedConfig::default(),
    }
}

fn dll_path() -> Vec<u16> {
    let exe = vfs_win::process::module_path(None).unwrap_or_default();
    let dir_end = exe.iter().rposition(|&u| u == vfs_path::SEP).unwrap_or(0);
    let mut p = exe[..dir_end].to_vec();
    p.push(vfs_path::SEP);
    p.extend(DLL_NAME.encode_utf16());
    p
}

fn owned(h: *mut std::ffi::c_void, what: &str) -> Result<OwnedHandle, String> {
    if h.is_null() {
        return Err(format!("{what}: {}", vfs_win::Win32Error::last()));
    }
    // SAFETY: freshly opened handle that nobody else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

fn run() -> Result<(), String> {
    let a = parse()?;
    let control = Control::open(&a.instance)
        .map_err(|e| format!("failed to connect to vfs {}: {e}", a.instance))?;
    let params = control.read_params();
    let config = config_of(&a.instance, &control);
    let dll = dll_path();
    info!(
        "proxy: instance {} exe {:?} pid {}",
        a.instance, a.executable, a.pid
    );

    if let Some(exe) = a.executable {
        let mut cmd = format!("\"{exe}\"");
        for r in &a.rest {
            cmd.push(' ');
            cmd.push_str(r);
        }
        let exe_w = vfs_win::wide(&exe);
        let mut cmd_w = vfs_win::wide(&cmd);
        let cwd = std::path::Path::new(&exe)
            .parent()
            .map(|p| vfs_win::wide(&p.to_string_lossy()));
        // SAFETY: valid NUL-terminated buffers and zeroed POD structs.
        let pi = unsafe {
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            if CreateProcessW(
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
            ) == 0
            {
                return Err(format!(
                    "failed to start {exe}: {}",
                    vfs_win::Win32Error::last()
                ));
            }
            pi
        };
        let process = owned(pi.hProcess, "process")?;
        let thread = owned(pi.hThread, "thread")?;
        if !config.is_blacklisted(&exe.encode_utf16().collect::<Vec<_>>(), &[]) {
            inject::inject_suspended(
                process.as_handle(),
                thread.as_handle(),
                &dll,
                INIT_FUNCTION,
                params.as_bytes(),
            )
            .map_err(|e| e.to_string())?;
        }
        // SAFETY: owned thread handle.
        unsafe { ResumeThread(pi.hThread) };
        return Ok(());
    }

    if a.pid == 0 {
        return Err("not all required settings set".into());
    }
    // SAFETY: plain FFI; results wrapped in OwnedHandle.
    let process = owned(
        unsafe { OpenProcess(PROCESS_ALL_ACCESS, 0, a.pid) },
        "OpenProcess",
    )?;
    let exe_path = {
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
    };
    if config.is_blacklisted(&exe_path, &[]) {
        info!(
            "not injecting {} as application is blacklisted",
            vfs_path::display(&exe_path)
        );
        return Ok(());
    }
    if a.tid != 0 {
        // SAFETY: plain FFI.
        let thread = owned(
            unsafe { OpenThread(THREAD_ALL_ACCESS, 0, a.tid) },
            "OpenThread",
        )?;
        inject::inject_suspended(
            process.as_handle(),
            thread.as_handle(),
            &dll,
            INIT_FUNCTION,
            params.as_bytes(),
        )
    } else {
        inject::inject_running(
            process.as_handle(),
            a.pid,
            &dll,
            INIT_FUNCTION,
            params.as_bytes(),
        )
    }
    .map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            error!("proxy: {e}");
            eprintln!("usvfs proxy: {e}");
            ExitCode::FAILURE
        }
    }
}
