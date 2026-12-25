//! `spawn`, `spawnbare`, `spawnapp`: start a child from a path that may be virtual.

use std::ptr::null;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, INFINITE, PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};

/// `std::process::Command` always passes an application name, so not that.
pub fn spawn(exe: &str, file: &str, op: &str) -> std::io::Result<String> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let application = wide(exe);
    let quote = if op == "spawnbare" { "" } else { "\"" };
    let mut command_line = wide(&format!("{quote}{exe}{quote} --out \"{file}\" module"));
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: NUL-terminated strings, which outlive the call; the handles are
    // closed once.
    unsafe {
        let started = CreateProcessW(
            if op == "spawnapp" {
                application.as_ptr()
            } else {
                null()
            },
            command_line.as_mut_ptr(),
            null(),
            null(),
            0,
            0,
            null(),
            null(),
            &startup,
            &mut process,
        );
        if started == 0 {
            return Err(std::io::Error::last_os_error());
        }
        WaitForSingleObject(process.hProcess, INFINITE);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    std::fs::read_to_string(file)
}
