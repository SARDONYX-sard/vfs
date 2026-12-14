//! `apclist`: directory listing completed through an APC.

use std::fmt::Write as _;

/// Enumerate `dir` with `NtQueryDirectoryFile` passing an APC routine, then
/// run the queued APCs (alertable wait) and report whether they fired.
pub fn apc_list(dir: &str, out: &mut String) {
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Wdk::Storage::FileSystem::{FileNamesInformation, NtQueryDirectoryFile};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
    use windows_sys::Win32::System::Threading::SleepEx;

    static APCS: AtomicU32 = AtomicU32::new(0);
    unsafe extern "system" fn on_complete(
        _: *mut std::ffi::c_void,
        _: *mut IO_STATUS_BLOCK,
        _: u32,
    ) {
        APCS.fetch_add(1, Ordering::Relaxed);
    }

    let wide: Vec<u16> = std::ffi::OsStr::new(dir).encode_wide().chain([0]).collect();
    // SAFETY: NUL-terminated path.
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        writeln!(out, "apclist {dir} ! open").unwrap();
        return;
    }
    let mut names = Vec::new();
    let mut buf = vec![0u64; 512];
    let mut first = 1u8;
    loop {
        let mut iosb: IO_STATUS_BLOCK = Default::default();
        // SAFETY: valid handle, buffer and status block.
        let st = unsafe {
            NtQueryDirectoryFile(
                h,
                std::ptr::null_mut(),
                Some(on_complete),
                std::ptr::null(),
                &mut iosb,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                FileNamesInformation,
                0,
                std::ptr::null(),
                first,
            )
        };
        first = 0;
        if st < 0 {
            break;
        }
        let base = buf.as_ptr().cast::<u8>();
        let mut off = 0usize;
        loop {
            // SAFETY: FILE_NAMES_INFORMATION entries written by the call.
            let (next, len) = unsafe {
                (
                    std::ptr::read_unaligned(base.add(off) as *const u32) as usize,
                    std::ptr::read_unaligned(base.add(off + 8) as *const u32) as usize,
                )
            };
            // SAFETY: as above.
            let name =
                unsafe { std::slice::from_raw_parts(base.add(off + 12) as *const u16, len / 2) };
            let name = String::from_utf16_lossy(name);
            if name != "." && name != ".." {
                names.push(name);
            }
            if next == 0 {
                break;
            }
            off += next;
        }
    }
    // SAFETY: we own h; SleepEx(0, alertable) runs the queued APCs.
    unsafe {
        CloseHandle(h);
        SleepEx(0, 1);
    }
    names.sort_by_key(|n| n.to_lowercase());
    let fired = APCS.load(Ordering::Relaxed) > 0;
    writeln!(out, "apclist {dir} = {} (apc: {fired})", names.join(",")).unwrap();
}
