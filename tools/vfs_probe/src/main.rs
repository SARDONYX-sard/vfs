//! Workload executable launched *inside* the virtual file system.
//!
//! ```text
//! vfs_probe --out <file> <op>...
//!   read:<path>            print file content
//!   list:<dir>             print sorted entry names (dirs get a trailing '\')
//!   exists:<path>          print true/false
//!   size:<path>            print metadata length
//!   write:<path>=<text>    create/overwrite a file
//!   delete:<path>          delete a file
//!   rmdir:<path>           remove an empty directory
//!   rmtree:<path>          remove a directory recursively
//!   mkdir:<path>           create a directory
//!   rename:<from>=<to>     rename / move
//!   copy:<from>=<to>       copy a file
//!   final:<path>           canonical path (GetFinalPathNameByHandleW)
//!   cd:<dir>               set the current directory
//!   cwd                    print the current directory
//!   apclist:<dir>          list through NtQueryDirectoryFile with an APC
//!   dupdelete:<path>       delete through a DuplicateHandle copy, original closed first
//!   xdup:<path>            hand a handle to a child probe (`adopt`) that reports its
//!                          final path and deletes the file through it
//!   adopt                  read a handle value from stdin (see `xdup`)
//!   module                 print GetModuleFileNameW of the probe itself
//!   bench:<dir>:<iters>    micro benchmark (attributes / open+read / enumerate)
//! ```
//!
//! Results go to `--out` (a path outside the VFS) one line per op, so the
//! harness can compare them without console plumbing.

use std::fmt::Write as _;
use std::io::Read;
use std::time::Instant;

fn op(spec: &str, out: &mut String) {
    let (cmd, arg) = spec.split_once(':').unwrap_or((spec, ""));
    match cmd {
        "read" => match std::fs::read_to_string(arg) {
            Ok(s) => writeln!(out, "read {arg} = {}", s.trim_end()).unwrap(),
            Err(e) => writeln!(out, "read {arg} ! {}", e.kind()).unwrap(),
        },
        "list" => match std::fs::read_dir(arg) {
            Ok(rd) => {
                let mut names: Vec<String> = rd
                    .filter_map(Result::ok)
                    .map(|e| {
                        let mut n = e.file_name().to_string_lossy().into_owned();
                        if e.file_type().is_ok_and(|t| t.is_dir()) {
                            n.push('\\');
                        }
                        n
                    })
                    .collect();
                names.sort_by_key(|n| n.to_lowercase());
                writeln!(out, "list {arg} = {}", names.join(",")).unwrap();
            }
            Err(e) => writeln!(out, "list {arg} ! {}", e.kind()).unwrap(),
        },
        "exists" => writeln!(out, "exists {arg} = {}", std::path::Path::new(arg).exists()).unwrap(),
        "size" => match std::fs::metadata(arg) {
            Ok(m) => writeln!(out, "size {arg} = {}", m.len()).unwrap(),
            Err(e) => writeln!(out, "size {arg} ! {}", e.kind()).unwrap(),
        },
        "write" => {
            let (path, text) = arg.split_once('=').unwrap_or((arg, ""));
            match std::fs::write(path, text) {
                Ok(()) => writeln!(out, "write {path} = ok").unwrap(),
                Err(e) => writeln!(out, "write {path} ! {}", e.kind()).unwrap(),
            }
        }
        "delete" => report(out, "delete", arg, std::fs::remove_file(arg)),
        "rmdir" => report(out, "rmdir", arg, std::fs::remove_dir(arg)),
        "rmtree" => report(out, "rmtree", arg, std::fs::remove_dir_all(arg)),
        "mkdir" => report(out, "mkdir", arg, std::fs::create_dir(arg)),
        "rename" => {
            let (from, to) = arg.split_once('=').unwrap_or((arg, ""));
            report(out, "rename", from, std::fs::rename(from, to));
        }
        "copy" => {
            let (from, to) = arg.split_once('=').unwrap_or((arg, ""));
            report(out, "copy", from, std::fs::copy(from, to).map(|_| ()));
        }
        "final" => match std::fs::canonicalize(arg) {
            Ok(p) => writeln!(out, "final {arg} = {}", p.display()).unwrap(),
            Err(e) => writeln!(out, "final {arg} ! {}", e.kind()).unwrap(),
        },
        "cd" => report(out, "cd", arg, std::env::set_current_dir(arg)),
        "cwd" => match std::env::current_dir() {
            Ok(p) => writeln!(out, "cwd = {}", p.display()).unwrap(),
            Err(e) => writeln!(out, "cwd ! {}", e.kind()).unwrap(),
        },
        "apclist" => apc_list(arg, out),
        "dupdelete" => report(out, "dupdelete", arg, dup_delete(arg)),
        "xdup" => {
            let r = cross_dup(arg, out);
            report(out, "xdup", arg, r);
        }
        "adopt" => adopt(out),
        "module" => {
            let p = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            writeln!(out, "module = {p}").unwrap();
        }
        "bench" => {
            let (dir, iters) = arg.rsplit_once(':').unwrap_or((arg, "100"));
            bench(dir, iters.parse().unwrap_or(100), out);
        }
        _ => writeln!(out, "unknown op {spec}").unwrap(),
    }
}

/// Enumerate `dir` with `NtQueryDirectoryFile` passing an APC routine, then
/// run the queued APCs (alertable wait) and report whether they fired.
fn apc_list(dir: &str, out: &mut String) {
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

/// Open with DELETE access, duplicate the handle, close the original and
/// delete through the duplicate.
fn dup_delete(path: &str) -> std::io::Result<()> {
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
fn cross_dup(path: &str, out: &mut String) -> std::io::Result<()> {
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
fn adopt(out: &mut String) {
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

fn report(out: &mut String, name: &str, arg: &str, r: std::io::Result<()>) {
    match r {
        Ok(()) => writeln!(out, "{name} {arg} = ok").unwrap(),
        Err(e) => writeln!(out, "{name} {arg} ! {}", e.kind()).unwrap(),
    }
}

fn bench(dir: &str, iters: u32, out: &mut String) {
    let files: Vec<std::path::PathBuf> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.path())
            .collect(),
        Err(e) => {
            writeln!(out, "bench {dir} ! {}", e.kind()).unwrap();
            return;
        }
    };
    let missing: Vec<std::path::PathBuf> = (0..files.len().max(1))
        .map(|i| std::path::Path::new(dir).join(format!("missing_{i}.none")))
        .collect();
    let mut buf = Vec::with_capacity(64 * 1024);

    let mut time = |name: &str, n: usize, f: &mut dyn FnMut()| {
        let t = Instant::now();
        for _ in 0..iters {
            f();
        }
        let ns = t.elapsed().as_nanos() as f64 / (iters as f64 * n.max(1) as f64);
        writeln!(out, "bench {name} = {ns:.0} ns/op").unwrap();
    };
    time("metadata", files.len(), &mut || {
        for f in &files {
            let _ = std::hint::black_box(std::fs::metadata(f));
        }
    });
    time("missing", missing.len(), &mut || {
        for f in &missing {
            let _ = std::hint::black_box(std::fs::metadata(f));
        }
    });
    time("open_read", files.len(), &mut || {
        for f in &files {
            if let Ok(mut h) = std::fs::File::open(f) {
                buf.clear();
                let _ = h.read_to_end(&mut buf);
            }
        }
    });
    time("enumerate", 1, &mut || {
        if let Ok(rd) = std::fs::read_dir(dir) {
            std::hint::black_box(rd.count());
        }
    });
    writeln!(out, "bench files = {}", files.len()).unwrap();
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut out_path = None;
    let mut ops = Vec::new();
    while let Some(a) = args.next() {
        if a == "--out" {
            out_path = args.next();
        } else {
            ops.push(a);
        }
    }
    let mut out = String::new();
    for o in &ops {
        op(o, &mut out);
    }
    match out_path {
        Some(p) => std::fs::write(p, out).expect("write --out"),
        None => print!("{out}"),
    }
}
