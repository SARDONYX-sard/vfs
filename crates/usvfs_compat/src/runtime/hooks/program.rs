// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/kernel32.cpp

//! The program file that a `CreateProcess*` call starts.
//!
//! The kernel opens the image of a new process itself (`NtCreateUserProcess`),
//! so no detour sees that open: a program that exists only virtually must be
//! named by its physical path.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, GetFileAttributesW, GetFullPathNameW, INVALID_FILE_ATTRIBUTES,
    SearchPathW,
};

const QUOTE: u16 = b'"' as u16;
const SPACE: u16 = b' ' as u16;
const TAB: u16 = b'\t' as u16;

/// The full, maybe virtual path of the program that these arguments name, as
/// `CreateProcessW` documents them. `None` if there is no such file.
///
/// Must run outside `super::run`: it looks files up through the detours.
///
/// # Safety
/// Both must be null or NUL-terminated.
pub(super) unsafe fn find(
    application_name: *const u16,
    command_line: *const u16,
) -> Option<Vec<u16>> {
    // SAFETY: caller contract.
    let (app, cmd) = unsafe { (vfs_win::wstr(application_name), vfs_win::wstr(command_line)) };
    if !application_name.is_null() {
        return full_path(app).filter(|p| is_file(p));
    }
    candidates(cmd).find_map(|name| search(name).filter(|p| is_file(p)))
}

/// What the command line may name: its quoted first argument, or without
/// quotes each part that ends at a white space, the shortest first.
fn candidates(cmd: &[u16]) -> impl Iterator<Item = &[u16]> {
    let is_blank = |u: &u16| *u == SPACE || *u == TAB;
    let start = cmd.iter().position(|u| !is_blank(u)).unwrap_or(cmd.len());
    let cmd = &cmd[start..];
    let quoted = cmd
        .strip_prefix(&[QUOTE])
        .map(|rest| rest.split(|&u| u == QUOTE).next().unwrap_or_default());
    let parts = (1..=cmd.len())
        .filter(move |&end| quoted.is_none() && (end == cmd.len() || is_blank(&cmd[end])))
        .map(move |end| &cmd[..end]);
    quoted.into_iter().chain(parts).filter(|c| !c.is_empty())
}

fn is_file(path: &[u16]) -> bool {
    let path = vfs_win::wide_units(path);
    // SAFETY: NUL-terminated.
    let attributes = unsafe { GetFileAttributesW(path.as_ptr()) };
    attributes != INVALID_FILE_ATTRIBUTES && attributes & FILE_ATTRIBUTE_DIRECTORY == 0
}

fn full_path(name: &[u16]) -> Option<Vec<u16>> {
    let name = vfs_win::wide_units(name);
    // SAFETY: NUL-terminated name; the buffer has `len` units.
    fill(|buf, len| unsafe { GetFullPathNameW(name.as_ptr(), len, buf, null_mut()) })
}

/// Search the application's directory, the current one, those of the system
/// and `PATH`. `.exe` is added to a name without an extension.
fn search(name: &[u16]) -> Option<Vec<u16>> {
    let name = vfs_win::wide_units(name);
    let extension = vfs_win::wide(".exe");
    // SAFETY: NUL-terminated names; the buffer has `len` units.
    fill(|buf, len| unsafe {
        SearchPathW(
            null(),
            name.as_ptr(),
            extension.as_ptr(),
            len,
            buf,
            null_mut(),
        )
    })
}

/// Call a function that returns the length it wrote, or the size it needs.
fn fill(f: impl Fn(*mut u16, u32) -> u32) -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 512];
    loop {
        let n = f(buf.as_mut_ptr(), buf.len() as u32) as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            buf.truncate(n);
            return Some(buf);
        }
        buf.resize(n + 1, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(cmd: &str) -> Vec<String> {
        let cmd = vfs_path::utf16(cmd);
        candidates(&cmd).map(vfs_path::display).collect()
    }

    #[test]
    fn names_in_a_command_line() {
        assert_eq!(names(r#""C:\a b\c.exe" --x "y""#), [r"C:\a b\c.exe"]);
        assert_eq!(names(r#" "C:\a b\c.exe"#), [r"C:\a b\c.exe"]);
        assert_eq!(
            names(r"C:\a b.exe x"),
            [r"C:\a", r"C:\a b.exe", r"C:\a b.exe x"]
        );
        assert!(names("").is_empty());
        assert!(names(r#""""#).is_empty());
    }
}
