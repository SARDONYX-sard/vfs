//! Handle operations: `dupdelete`, `xdup` and `adopt`.

use crate::report;
use std::fmt::Write as _;

/// Open with DELETE access, duplicate the handle, close the original and
/// delete through the duplicate.
pub fn dup_delete(path: &str) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, DELETE, FILE_DISPOSITION_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FileDispositionInfo, OPEN_EXISTING, SetFileInformationByHandle,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let wide: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain([0])
        .collect();
    // SAFETY: NUL-terminated path; handles are closed below.
    unsafe {
        let h = CreateFileW(
            wide.as_ptr(),
            DELETE,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut dup: HANDLE = std::ptr::null_mut();
        let ok = DuplicateHandle(
            GetCurrentProcess(),
            h,
            GetCurrentProcess(),
            &mut dup,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        );
        let err = std::io::Error::last_os_error();
        CloseHandle(h);
        if ok == 0 {
            return Err(err);
        }
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        let ok = SetFileInformationByHandle(
            dup,
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        );
        let err = std::io::Error::last_os_error();
        CloseHandle(dup);
        if ok == 0 { Err(err) } else { Ok(()) }
    }
}

/// Open `path` for delete, duplicate the handle into a child probe running
/// `adopt`, close ours and collect the child's output.
pub fn cross_dup(path: &str, out: &mut String) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, DELETE, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let wide: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain([0])
        .collect();
    // SAFETY: NUL-terminated path.
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            DELETE | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    let child = Command::new(std::env::current_exe()?)
        .arg("adopt")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn();
    let mut dup: HANDLE = std::ptr::null_mut();
    // SAFETY: `h` is ours and closed right after; the child's process handle
    // stays open while `child` lives.
    let ok = unsafe {
        let ok = match &child {
            Ok(c) => DuplicateHandle(
                GetCurrentProcess(),
                h,
                c.as_raw_handle(),
                &mut dup,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            ),
            Err(_) => 0,
        };
        CloseHandle(h);
        ok
    };
    let mut child = child?;
    if ok == 0 {
        let _ = child.kill();
        return Err(std::io::Error::last_os_error());
    }
    let mut stdin = child.stdin.take().expect("piped stdin");
    writeln!(stdin, "{}", dup as usize)?;
    drop(stdin);
    let o = child.wait_with_output()?;
    out.push_str(&String::from_utf8_lossy(&o.stdout));
    Ok(())
}

/// Child side of `xdup`.
pub fn adopt(out: &mut String) {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, GetFinalPathNameByHandleW,
        SetFileInformationByHandle,
    };

    let mut line = String::new();
    let Ok(v) = std::io::stdin()
        .read_line(&mut line)
        .map_err(|_| ())
        .and_then(|_| line.trim().parse::<usize>().map_err(|_| ()))
    else {
        writeln!(out, "adopt ! no handle").unwrap();
        return;
    };
    let h = v as HANDLE;
    let mut buf = [0u16; 1024];
    // SAFETY: `h` was duplicated into this process for us; the buffer length
    // is passed along.
    let n = unsafe { GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, 0) };
    let name = String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())]);
    writeln!(out, "adopt final = {name}").unwrap();
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: as above; `info` outlives the call.
    let r = unsafe {
        let ok = SetFileInformationByHandle(
            h,
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        );
        let err = std::io::Error::last_os_error();
        CloseHandle(h);
        if ok == 0 { Err(err) } else { Ok(()) }
    };
    report(out, "adopt", "delete", r);
}
