//! `win32:<dir>`: many Win32 calls below one directory, one line each.
//!
//! The harness runs it hooked over a virtual directory and unhooked over a
//! real one with the same content: a program must not see a difference.
//! `<D>` stands for the directory in the output, so that the two compare.

use std::ffi::c_void;
use std::fmt::Write as _;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Environment::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::WindowsProgramming::*;

struct Report<'a> {
    dir: &'a str,
    out: &'a mut String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn ansi(s: &str) -> Vec<u8> {
    s.bytes().chain([0]).collect()
}

fn text(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn text_a(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&u| u == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Several strings, each with its NUL.
fn list(units: &[u16]) -> String {
    String::from_utf16_lossy(units).replace('\0', "|")
}

fn last_error() -> u32 {
    // SAFETY: trivial FFI.
    unsafe { GetLastError() }
}

impl Report<'_> {
    fn path(&self, name: &str) -> String {
        format!(r"{}\{name}", self.dir)
    }

    fn line(&mut self, label: &str, value: impl std::fmt::Display) {
        let value = value.to_string().replace(self.dir, "<D>");
        // Paths of handles and modules come without a prefix or the drive.
        let value = value.replace(self.dir.get(2..).unwrap_or_default(), "<D>");
        writeln!(self.out, "win32 {label} = {value}").unwrap();
    }

    /// `ok`, or the error code.
    fn ok(&mut self, label: &str, ok: bool) {
        let error = last_error();
        if ok {
            self.line(label, "ok");
        } else {
            self.line(label, format!("error {error}"));
        }
    }

    /// The content after a change.
    fn content(&mut self, name: &str) {
        let value = std::fs::read_to_string(self.path(name))
            .map(|s| s.replace("\r\n", "/"))
            .unwrap_or_else(|e| format!("{:?}", e.raw_os_error()));
        self.line(&format!("content {name}"), value);
    }

    fn listing(&mut self, label: &str, pattern: &str, op: FINDEX_SEARCH_OPS) {
        let pattern = wide(&self.path(pattern));
        let mut data = WIN32_FIND_DATAW::default();
        // SAFETY: valid buffers; the handle is closed once.
        let names = unsafe {
            let handle = FindFirstFileExW(
                pattern.as_ptr(),
                FindExInfoStandard,
                (&raw mut data).cast(),
                op,
                null(),
                0,
            );
            if handle == INVALID_HANDLE_VALUE {
                return self.ok(label, false);
            }
            let mut names = vec![];
            loop {
                names.push(format!(
                    "{}{}",
                    text(&data.cFileName),
                    if data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                        r"\"
                    } else {
                        ""
                    }
                ));
                if FindNextFileW(handle, &mut data) == 0 {
                    break;
                }
            }
            let end = last_error();
            FindClose(handle);
            names.sort_by_key(|n| n.to_lowercase());
            format!("{} end {end}", names.join(","))
        };
        self.line(label, names);
    }
}

pub fn run(dir: &str, out: &mut String) {
    let mut r = Report { dir, out };
    missing(&mut r);
    listings(&mut r);
    names(&mut r);
    modules(&mut r);
    ini(&mut r);
    copies(&mut r);
    moves(&mut r);
    directories(&mut r);
    current_directory(&mut r);
    merged_directory(&mut r);
    r.listing("list end", "*", FindExSearchNameMatch);
    r.listing("list only end", r"only\*", FindExSearchNameMatch);
    r.listing("list both end", r"both\*", FindExSearchNameMatch);
}

/// Error codes of names that do not exist.
fn missing(r: &mut Report<'_>) {
    for name in [
        "missing",
        r"missing\x",
        r"both\missing",
        r"only\missing",
        r"only\missing\x",
        r"only\in.txt\x",
        "mod.txt",
        "only",
        r"only\",
        r"only\in.txt",
        r"ONLY\IN.TXT",
        r"only\..\mod.txt",
        r"only\.\in.txt",
        r"only/in.txt",
        "mod.txt.",
        r"only\in.txt:stream",
    ] {
        let path = wide(&r.path(name));
        let path_a = ansi(&r.path(name));
        // SAFETY: NUL-terminated paths, valid buffers, handles closed once.
        unsafe {
            let attributes = GetFileAttributesW(path.as_ptr());
            r.ok(
                &format!("attributes {name}"),
                attributes != INVALID_FILE_ATTRIBUTES,
            );
            let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
            let ok = GetFileAttributesExA(
                path_a.as_ptr(),
                GetFileExInfoStandard,
                (&raw mut data).cast(),
            );
            r.ok(&format!("attributes ex a {name}"), ok != 0);
            let handle = CreateFileW(
                path.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            r.ok(&format!("open {name}"), handle != INVALID_HANDLE_VALUE);
            if handle != INVALID_HANDLE_VALUE {
                CloseHandle(handle);
            }
        }
    }
    for name in ["missing", r"only\missing", r"only\missing\x"] {
        let path = wide(&r.path(name));
        // SAFETY: NUL-terminated paths.
        unsafe {
            let ok = DeleteFileW(path.as_ptr());
            r.ok(&format!("delete {name}"), ok != 0);
            let ok = RemoveDirectoryW(path.as_ptr());
            r.ok(&format!("rmdir {name}"), ok != 0);
            let ok = SetFileAttributesW(path.as_ptr(), FILE_ATTRIBUTE_NORMAL);
            r.ok(&format!("set attributes {name}"), ok != 0);
        }
    }
}

fn listings(r: &mut Report<'_>) {
    for pattern in [
        "*",
        "*.*",
        "*.txt",
        "m?d.txt",
        "mod.txt",
        "only",
        "missing*",
        r"missing\*",
        r"only\*",
        r"only\in.txt",
        r"only\missing",
        r"only\*.zip",
        r"only\",
        r"both\*",
        r"mod.txt\*",
    ] {
        r.listing(&format!("list {pattern}"), pattern, FindExSearchNameMatch);
    }
    r.listing("list directories", "*", FindExSearchLimitToDirectories);
}

fn names(r: &mut Report<'_>) {
    let path = wide(&r.path(r"only\in.txt"));
    let name = wide("in.txt");
    let only = wide(&r.path("only"));
    let mut buf = [0u16; 1024];
    // SAFETY: NUL-terminated strings, buffers with their length.
    unsafe {
        let n = GetLongPathNameW(path.as_ptr(), buf.as_mut_ptr(), 1024);
        r.line("long name", text(&buf[..n as usize]));
        let n = SearchPathW(
            only.as_ptr(),
            name.as_ptr(),
            null(),
            1024,
            buf.as_mut_ptr(),
            null_mut(),
        );
        r.line("search path", text(&buf[..n as usize]));
        let handle = CreateFileW(
            path.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        let n = GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), 1024, 0);
        r.line(
            "final path",
            text(&buf[..n as usize]).trim_start_matches(r"\\?\"),
        );
        CloseHandle(handle);
        let n = GetTempFileNameW(only.as_ptr(), name.as_ptr(), 7, buf.as_mut_ptr());
        r.line("temp name", format!("{n} {}", text(&buf)));
    }
}

fn modules(r: &mut Report<'_>) {
    let path = wide(&r.path(r"only\lib.dll"));
    let path_a = ansi(&r.path(r"only\lib.dll"));
    let missing = wide(&r.path(r"only\missing.dll"));
    // SAFETY: NUL-terminated names, buffers with their length; the module is
    // freed as often as it was loaded.
    unsafe {
        r.ok(
            "library missing",
            !LoadLibraryExW(missing.as_ptr(), null_mut(), 0).is_null(),
        );
        let data = LoadLibraryExW(path.as_ptr(), null_mut(), LOAD_LIBRARY_AS_DATAFILE);
        r.ok("library as data", !data.is_null());
        FreeLibrary(data);
        let module = LoadLibraryExW(path.as_ptr(), null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
        r.ok("library", !module.is_null());
        r.line(
            "library a is the same",
            LoadLibraryA(path_a.as_ptr()) == module,
        );
        r.line(
            "module by name",
            GetModuleHandleW(wide("lib.dll").as_ptr()) == module,
        );
        r.line("module by path", GetModuleHandleW(path.as_ptr()) == module);
        let full = path.len() as u32 - 1;
        for size in [1024, full + 1, full, 10, 1, 0] {
            let mut buf = [0xFFFFu16; 1024];
            SetLastError(0);
            let n = GetModuleFileNameW(module, buf.as_mut_ptr(), size);
            let error = last_error();
            let label = format!("module name {}", i64::from(size) - i64::from(full));
            r.line(&label, format!("{n} {error} {}", list_until_filler(&buf)));
            let mut buf = [0xFFu8; 1024];
            SetLastError(0);
            let n = GetModuleFileNameA(module, buf.as_mut_ptr(), size);
            let error = last_error();
            let end = buf.iter().position(|&b| b == 0xFF).unwrap_or(1024);
            r.line(
                &format!("{label} a"),
                format!(
                    "{n} {error} {}",
                    String::from_utf8_lossy(&buf[..end]).replace('\0', "|")
                ),
            );
        }
    }
}

fn list_until_filler(buf: &[u16]) -> String {
    let end = buf.iter().position(|&u| u == 0xFFFF).unwrap_or(buf.len());
    list(&buf[..end])
}

fn ini(r: &mut Report<'_>) {
    let (section, key, other) = (wide("s"), wide("key"), wide("other"));
    for name in [r"only\set.ini", r"both\set.ini", r"only\new.ini"] {
        let path = wide(&r.path(name));
        let mut buf = [0u16; 256];
        // SAFETY: NUL-terminated strings, buffers with their length.
        unsafe {
            let get = |r: &mut Report<'_>, buf: &mut [u16; 256]| {
                let n = GetPrivateProfileStringW(
                    section.as_ptr(),
                    key.as_ptr(),
                    wide("none").as_ptr(),
                    buf.as_mut_ptr(),
                    256,
                    path.as_ptr(),
                );
                r.line(&format!("ini {name}"), text(&buf[..n as usize]));
            };
            get(r, &mut buf);
            let ok = WritePrivateProfileStringW(
                section.as_ptr(),
                other.as_ptr(),
                key.as_ptr(),
                path.as_ptr(),
            );
            r.ok(&format!("ini write {name}"), ok != 0);
            get(r, &mut buf);
            let n =
                GetPrivateProfileSectionW(section.as_ptr(), buf.as_mut_ptr(), 256, path.as_ptr());
            r.line(&format!("ini section {name}"), list(&buf[..n as usize]));
            let n = GetPrivateProfileSectionNamesW(buf.as_mut_ptr(), 256, path.as_ptr());
            r.line(&format!("ini sections {name}"), list(&buf[..n as usize]));
            let path_a = ansi(&r.path(name));
            let mut buf = [0u8; 256];
            GetPrivateProfileStringA(
                c"s".as_ptr().cast(),
                c"other".as_ptr().cast(),
                null(),
                buf.as_mut_ptr(),
                256,
                path_a.as_ptr(),
            );
            r.line(&format!("ini a {name}"), text_a(&buf));
        }
        r.content(name);
    }
}

fn copies(r: &mut Report<'_>) {
    for (from, to, fail) in [
        ("mod.txt", r"only\copy.txt", 1),
        ("mod.txt", r"only\copy.txt", 1),
        (r"only\in.txt", r"only\copy.txt", 0),
        ("base.txt", "mod.txt", 1),
        ("base.txt", "mod.txt", 0),
        ("mod.txt", r"both\copy.txt", 1),
        ("missing", r"both\copy2.txt", 0),
        (r"only\missing", r"both\copy2.txt", 0),
        ("only", "copy", 0),
    ] {
        let (a, b) = (wide(&r.path(from)), wide(&r.path(to)));
        // SAFETY: NUL-terminated paths.
        let ok = unsafe { CopyFileW(a.as_ptr(), b.as_ptr(), fail) };
        r.ok(&format!("copy {from} {to} {fail}"), ok != 0);
        r.content(to);
    }
    let (a, b) = (wide(&r.path("mod.txt")), wide(&r.path(r"only\copy2.txt")));
    // SAFETY: NUL-terminated paths.
    let result = unsafe { CopyFile2(a.as_ptr(), b.as_ptr(), null()) };
    r.line("copy2", format!("{result:x}"));
    r.content(r"only\copy2.txt");
}

fn moves(r: &mut Report<'_>) {
    for (from, to, flags) in [
        (r"only\copy.txt", r"only\moved.txt", 0),
        (r"only\moved.txt", r"both\copy.txt", 0),
        (
            r"only\moved.txt",
            r"both\copy.txt",
            MOVEFILE_REPLACE_EXISTING,
        ),
        (r"only\missing", "x", 0),
        (r"both\copy.txt", "mod.txt", MOVEFILE_REPLACE_EXISTING),
        ("only2", "only3", 0),
        ("both", "only3", 0),
        ("both", "both", 0),
    ] {
        let (a, b) = (wide(&r.path(from)), wide(&r.path(to)));
        // SAFETY: NUL-terminated paths.
        let ok = unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), flags) };
        r.ok(&format!("move {from} {to} {flags}"), ok != 0);
        // SAFETY: NUL-terminated paths.
        let left = unsafe { GetFileAttributesW(a.as_ptr()) } != INVALID_FILE_ATTRIBUTES;
        r.line(&format!("left {from}"), left);
    }
    r.content("mod.txt");
    r.content(r"only3\deep\x.txt");
    for name in [r"only\rep_a", r"only\rep_b"] {
        std::fs::write(r.path(name), name).unwrap();
    }
    let (a, b, c) = (
        wide(&r.path(r"only\in.txt")),
        wide(&r.path(r"only\rep_a")),
        wide(&r.path(r"only\backup")),
    );
    // SAFETY: NUL-terminated paths.
    unsafe {
        let ok = ReplaceFileW(a.as_ptr(), b.as_ptr(), c.as_ptr(), 0, null(), null());
        r.ok("replace", ok != 0);
        r.content(r"only\in.txt");
        r.content(r"only\backup");
        r.content(r"only\rep_a");
        let link = wide(&r.path(r"only\link"));
        let ok = CreateHardLinkW(link.as_ptr(), a.as_ptr(), null());
        r.ok("hard link", ok != 0);
        r.content(r"only\link");
        let ok = SetFileAttributesW(a.as_ptr(), FILE_ATTRIBUTE_READONLY);
        r.ok("set read only", ok != 0);
        r.line("read only", GetFileAttributesW(a.as_ptr()) & 1);
        let ok = DeleteFileW(a.as_ptr());
        r.ok("delete read only", ok != 0);
        SetFileAttributesW(a.as_ptr(), FILE_ATTRIBUTE_NORMAL);
        let ok = DeleteFileW(a.as_ptr());
        r.ok("delete", ok != 0);
        r.content(r"only\in.txt");
    }
}

fn directories(r: &mut Report<'_>) {
    for name in ["only", "both", r"only\new", r"only\new", "mod.txt"] {
        let path = wide(&r.path(name));
        // SAFETY: NUL-terminated path.
        let ok = unsafe { CreateDirectoryW(path.as_ptr(), null()) };
        r.ok(&format!("mkdir {name}"), ok != 0);
    }
    for name in ["only", "both", r"only\new", "mod.txt"] {
        let path = wide(&r.path(name));
        // SAFETY: NUL-terminated path.
        let ok = unsafe { RemoveDirectoryW(path.as_ptr()) };
        r.ok(&format!("rmdir {name}"), ok != 0);
    }
}

/// Delete a directory whose files are in several places.
fn merged_directory(r: &mut Report<'_>) {
    r.listing("list merged", r"merged\*", FindExSearchNameMatch);
    let removed = std::fs::remove_dir_all(r.path("merged"));
    r.line(
        "remove merged",
        format!("{:?}", removed.map_err(|e| e.raw_os_error())),
    );
    r.listing("list removed", "merged", FindExSearchNameMatch);
    // A handle that deletes its file at the end, in a directory of a mod.
    let path = wide(&r.path(r"only\temporary"));
    // SAFETY: NUL-terminated path; the handle is closed once.
    unsafe {
        let handle = CreateFileW(
            path.as_ptr(),
            GENERIC_WRITE | DELETE,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            null(),
            CREATE_NEW,
            FILE_FLAG_DELETE_ON_CLOSE,
            null_mut(),
        );
        r.ok("temporary", handle != INVALID_HANDLE_VALUE);
        r.listing("list temporary", r"only\t*", FindExSearchNameMatch);
        CloseHandle(handle);
        r.listing("list temporary closed", r"only\t*", FindExSearchNameMatch);
    }
}

/// A directory that maybe only a mod has as the current one: relative names,
/// and the current directory of a child.
fn current_directory(r: &mut Report<'_>) {
    let old = std::env::current_dir().unwrap();
    for name in ["mod.txt", "missing", r"only\missing"] {
        let path = wide(&r.path(name));
        // SAFETY: NUL-terminated path.
        let ok = unsafe { SetCurrentDirectoryW(path.as_ptr()) };
        r.ok(&format!("cd {name}"), ok != 0);
    }
    for name in ["only", "both"] {
        let path = wide(&r.path(name));
        child(r, &format!("child in {name}"), path.as_ptr());
        // SAFETY: NUL-terminated paths, buffers with their length.
        unsafe {
            let ok = SetCurrentDirectoryW(path.as_ptr());
            r.ok(&format!("cd {name}"), ok != 0);
            let mut buf = [0u16; 1024];
            let n = GetCurrentDirectoryW(1024, buf.as_mut_ptr());
            r.line("cwd", text(&buf[..n as usize]));
            let n = GetFullPathNameW(wide(r"..\x").as_ptr(), 1024, buf.as_mut_ptr(), null_mut());
            r.line("full path", text(&buf[..n as usize]));
            let module = LoadLibraryExW(wide("lib.dll").as_ptr(), null_mut(), 0);
            r.ok("library in cwd", !module.is_null());
        }
        for relative in ["set.ini", "missing", r"..\mod.txt", "."] {
            let found = std::fs::metadata(relative).map(|m| m.is_dir());
            r.line(
                &format!("relative {relative}"),
                format!("{:?}", found.map_err(|e| e.raw_os_error())),
            );
        }
        let written = std::fs::write("relative.txt", name);
        r.line("relative write", written.is_ok());
        r.content(&format!(r"{name}\relative.txt"));
        child(r, &format!("child from {name}"), null());
    }
    std::env::set_current_dir(old).unwrap();
}

/// Run a program of Windows that prints its current directory and a file
/// there.
fn child(r: &mut Report<'_>, label: &str, directory: *const u16) {
    let result = std::env::temp_dir().join(format!("vfs_probe_{}.txt", std::process::id()));
    let mut command_line = wide(&format!(
        r#"cmd.exe /d /c "(cd & type set.ini) > "{}" 2>&1""#,
        result.display()
    ));
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: NUL-terminated strings; the handles are closed once.
    unsafe {
        let ok = CreateProcessW(
            null(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW,
            null::<c_void>(),
            directory,
            &startup,
            &mut process,
        );
        r.ok(label, ok != 0);
        if ok == 0 {
            return;
        }
        WaitForSingleObject(process.hProcess, INFINITE);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    let text = std::fs::read(&result).unwrap_or_default();
    let _ = std::fs::remove_file(&result);
    r.line(label, String::from_utf8_lossy(&text).replace("\r\n", "/"));
}
