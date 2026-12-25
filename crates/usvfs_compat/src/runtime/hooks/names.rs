// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/ntdll.cpp

//! The name of an open handle: `NtQueryInformationFile(FileNameInformation...)`
//! and `NtQueryObject(ObjectNameInformation)`.
//!
//! A handle opened through a redirect physically names the mod's file
//! (`D:\Mods\X\a.esp`). Programs that ask for the name of their handle
//! (`GetFinalPathNameByHandleW`, `std::fs::canonicalize`, some engines when
//! logging) must see the virtual path (`C:\Game\Data\a.esp`) instead. We let
//! the original fill the answer, then overwrite the name part for tracked
//! handles.
//!
//! The two queries report the name differently:
//! * `FILE_NAME_INFORMATION { u32 FileNameLength; u16 FileName[] }`: the
//!   path *without* the drive (`\Game\Data\a.esp`), or `\server\share\...`.
//! * `OBJECT_NAME_INFORMATION { UNICODE_STRING Name }` followed by the text:
//!   the kernel name (`\Device\HarddiskVolume3\Game\Data\a.esp`).

use std::ffi::c_void;

use parking_lot::Mutex;
use vfs_path::SEP;
use vfs_win::nt::*;
use windows_sys::Win32::Storage::FileSystem::{GetLogicalDrives, QueryDosDeviceW};

use super::{originals, run};

pub(super) unsafe extern "system" fn nt_query_information_file(
    handle: HANDLE,
    iosb: *mut IO_STATUS_BLOCK,
    info: *mut c_void,
    length: u32,
    class: u32,
) -> NTSTATUS {
    let orig = originals().nt_query_information_file;
    // SAFETY: forwarding.
    let st = unsafe { orig(handle, iosb, info, length, class) };
    // Offset of the name text inside the answer; the u32 byte length
    // precedes it.
    let name_offset = match class {
        FILE_NAME_INFORMATION_CLASS | FILE_NORMALIZED_NAME_INFORMATION_CLASS => 4,
        FILE_ALL_INFORMATION_CLASS => FILE_ALL_INFORMATION_NAME_OFFSET + 4,
        _ => return st,
    };
    if !(st == STATUS_SUCCESS || st == STATUS_BUFFER_OVERFLOW) || info.is_null() {
        return st;
    }
    run(
        || st,
        |rt, _| {
            let t = rt.files.get(handle)?;
            let name = file_name_part(&t.virtual_path);
            // SAFETY: the caller's buffer of `length` bytes and status block.
            unsafe { write_file_name(info.cast(), length as usize, name_offset, name, iosb) }
        },
    )
}

/// Overwrite the name of a `FILE_NAME_INFORMATION` at `name_offset - 4` in
/// `info` with `name`, truncating it (`STATUS_BUFFER_OVERFLOW`) if it does
/// not fit, like the file system does.
///
/// # Safety
/// `info` must be writable for `length` bytes; `iosb` null or writable.
unsafe fn write_file_name(
    info: *mut u8,
    length: usize,
    name_offset: usize,
    name: &[u16],
    iosb: *mut IO_STATUS_BLOCK,
) -> Option<NTSTATUS> {
    if length < name_offset {
        return None;
    }
    let bytes = 2 * name.len();
    let fit = bytes.min((length - name_offset) & !1);
    // SAFETY: the length word sits at `name_offset - 4`, and `fit` bytes of
    // name fit behind it (caller contract for `length`).
    unsafe {
        std::ptr::write_unaligned(info.add(name_offset - 4).cast::<u32>(), bytes as u32);
        std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), info.add(name_offset), fit);
    }
    let (status, written) = if fit == bytes {
        (STATUS_SUCCESS, name_offset + bytes)
    } else {
        (STATUS_BUFFER_OVERFLOW, length)
    };
    if !iosb.is_null() {
        // SAFETY: caller contract.
        unsafe {
            (*iosb).Anonymous.Status = status;
            (*iosb).Information = written;
        }
    }
    Some(status)
}

/// The name a file system reports for `virtual_path` in
/// `FILE_NAME_INFORMATION`: the path without its drive (`\x\y`) or, for UNC,
/// `\server\share\x`.
fn file_name_part(virtual_path: &[u16]) -> &[u16] {
    if virtual_path.starts_with(&[SEP, SEP]) {
        &virtual_path[1..]
    } else if virtual_path.len() > 2 {
        &virtual_path[2..]
    } else {
        &[SEP]
    }
}

pub(super) unsafe extern "system" fn nt_query_object(
    handle: HANDLE,
    class: u32,
    info: *mut c_void,
    length: u32,
    return_length: *mut u32,
) -> NTSTATUS {
    let orig = originals().nt_query_object;
    // SAFETY: forwarding.
    let st = unsafe { orig(handle, class, info, length, return_length) };
    // A too-small buffer is answered with the size needed; that size must be
    // the one of *our* name.
    let size_query = st == STATUS_INFO_LENGTH_MISMATCH && !return_length.is_null();
    if class != OBJECT_NAME_INFORMATION_CLASS
        || !(st == STATUS_SUCCESS || st == STATUS_BUFFER_OVERFLOW || size_query)
    {
        return st;
    }
    run(
        || st,
        |rt, s| {
            let t = rt.files.get(handle)?;
            // Kernel name: device of the drive (or the network redirector)
            // followed by the path without the drive.
            let v = &t.virtual_path;
            s.tmp.clear();
            if v.starts_with(&[SEP, SEP]) {
                s.tmp.extend_from_slice(&vfs_path::utf16(r"\Device\Mup"));
            } else {
                s.tmp.extend_from_slice(&drive_device(*v.first()?)?);
            }
            s.tmp.extend_from_slice(file_name_part(v));
            // SAFETY: the caller's buffer of `length` bytes and out pointer.
            Some(unsafe { write_object_name(info, length as usize, return_length, &s.tmp, st) })
        },
    )
}

/// Write `OBJECT_NAME_INFORMATION` for `name` into `info`: a
/// `UNICODE_STRING` header pointing at the NUL-terminated text right behind
/// it. `st` is the original's status, kept for size queries.
///
/// # Safety
/// `info` null or writable for `length` bytes; `return_length` null or
/// writable.
unsafe fn write_object_name(
    info: *mut c_void,
    length: usize,
    return_length: *mut u32,
    name: &[u16],
    st: NTSTATUS,
) -> NTSTATUS {
    let header = size_of::<UNICODE_STRING>();
    let need = header + 2 * name.len() + 2;
    if !return_length.is_null() {
        // SAFETY: caller contract.
        unsafe { *return_length = need as u32 };
    }
    if length < need || info.is_null() || need > u16::MAX as usize {
        return if st == STATUS_INFO_LENGTH_MISMATCH {
            st
        } else {
            STATUS_BUFFER_OVERFLOW
        };
    }
    // SAFETY: `info` holds `length >= need` bytes: the header, the text and
    // its NUL.
    unsafe {
        let text = info.cast::<u8>().add(header).cast::<u16>();
        std::ptr::copy_nonoverlapping(name.as_ptr(), text, name.len());
        *text.add(name.len()) = 0;
        let us = info.cast::<UNICODE_STRING>();
        (*us).Length = (2 * name.len()) as u16;
        (*us).MaximumLength = (2 * name.len() + 2) as u16;
        (*us).Buffer = text;
    }
    STATUS_SUCCESS
}

/// The DOS path of a name in the form that [`nt_query_object`] reports
/// (`\Device\HarddiskVolume3\x` -> `C:\x`), appended to `out`. Windows opens
/// such names to find the parent of a handle, for the permissions that a file
/// inherits (`ReplaceFileW`).
pub(super) fn device_to_dos(name: &[u16], out: &mut Vec<u16>) -> bool {
    let strip = |name: &'_ [u16], prefix: &str| {
        let prefix = vfs_path::utf16(prefix);
        name.get(..prefix.len())
            .is_some_and(|start| vfs_path::eq_ci(start, &prefix))
            .then_some(prefix.len())
    };
    let name = &name[strip(name, r"\??\GLOBALROOT").unwrap_or(0)..];
    if let Some(end) = strip(name, r"\Device\Mup\") {
        out.extend_from_slice(&[SEP, SEP]);
        out.extend_from_slice(&name[end..]);
        return true;
    }
    if strip(name, r"\Device\HarddiskVolume").is_none() {
        return false;
    }
    // SAFETY: trivial FFI.
    let drives = unsafe { GetLogicalDrives() };
    let letters = (0..26u16).filter(|bit| drives & (1 << bit) != 0);
    for letter in letters.map(|bit| u16::from(b'A') + bit) {
        let Some(device) = drive_device(letter) else {
            continue;
        };
        if name.get(device.len()) == Some(&SEP) && vfs_path::eq_ci(&name[..device.len()], &device) {
            out.extend_from_slice(&[letter, u16::from(b':')]);
            out.extend_from_slice(&name[device.len()..]);
            return true;
        }
    }
    false
}

/// NT device path of a drive (`C:` -> `\Device\HarddiskVolume3`), cached.
fn drive_device(letter: u16) -> Option<Vec<u16>> {
    static CACHE: Mutex<Vec<(u16, Vec<u16>)>> = Mutex::new(Vec::new());
    let letter = vfs_path::fold_unit(letter);
    if let Some((_, d)) = CACHE.lock().iter().find(|(l, _)| *l == letter) {
        return Some(d.clone());
    }
    let drive = [letter, b':' as u16, 0];
    let mut buf = vec![0u16; 1024];
    // SAFETY: NUL-terminated drive name, writable buffer of the given size.
    let n = unsafe { QueryDosDeviceW(drive.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 {
        return None;
    }
    let end = buf[..n].iter().position(|&u| u == 0).unwrap_or(n);
    buf.truncate(end);
    // A subst drive maps to another DOS path, not to a device.
    if !buf.starts_with(&vfs_path::utf16(r"\Device\")) {
        return None;
    }
    CACHE.lock().push((letter, buf.clone()));
    Some(buf)
}
