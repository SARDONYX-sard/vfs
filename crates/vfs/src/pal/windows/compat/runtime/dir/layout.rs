// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/file_information_utils.h

//! Entry layouts of the directory information classes.
//!
//! The caller of `NtQueryDirectoryFile` chooses an *information class*, the
//! struct each entry is written as. They share a common prefix
//! (`NextEntryOffset`, times, sizes, attributes, `FileNameLength`) and differ
//! in extras (EA size, 8.3 short name, file id); the name itself follows the
//! fixed part, so an entry is `offset_of!(T, FileName) + 2 * name units`
//! bytes long. `FindFirstFileW` uses `FileBothDirectoryInformation` or
//! `FileFullDirectoryInformation`; .NET and explorer use the `Id` variants.

use std::mem::offset_of;

use crate::pal::windows::sys::nt::*;

use super::Entry;

/// Classes we can produce; others go to the original function.
pub fn supported_class(class: u32) -> bool {
    matches!(
        class,
        FILE_DIRECTORY_INFORMATION_CLASS
            | FILE_FULL_DIRECTORY_INFORMATION_CLASS
            | FILE_BOTH_DIRECTORY_INFORMATION_CLASS
            | FILE_NAMES_INFORMATION_CLASS
            | FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS
            | FILE_ID_FULL_DIRECTORY_INFORMATION_CLASS
            | FILE_ID_EXTD_DIRECTORY_INFORMATION_CLASS
            | FILE_ID_EXTD_BOTH_DIRECTORY_INFORMATION_CLASS
    )
}

/// Size of the fixed part of an entry (where the name starts).
fn header_size(class: u32) -> usize {
    match class {
        FILE_DIRECTORY_INFORMATION_CLASS => offset_of!(FILE_DIRECTORY_INFORMATION, FileName),
        FILE_FULL_DIRECTORY_INFORMATION_CLASS => offset_of!(FILE_FULL_DIR_INFORMATION, FileName),
        FILE_BOTH_DIRECTORY_INFORMATION_CLASS => offset_of!(FILE_BOTH_DIR_INFORMATION, FileName),
        FILE_NAMES_INFORMATION_CLASS => offset_of!(FILE_NAMES_INFORMATION, FileName),
        FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS => {
            offset_of!(FILE_ID_BOTH_DIR_INFORMATION, FileName)
        }
        FILE_ID_FULL_DIRECTORY_INFORMATION_CLASS => {
            offset_of!(FILE_ID_FULL_DIR_INFORMATION, FileName)
        }
        FILE_ID_EXTD_DIRECTORY_INFORMATION_CLASS => {
            offset_of!(FILE_ID_EXTD_DIR_INFORMATION, FileName)
        }
        FILE_ID_EXTD_BOTH_DIRECTORY_INFORMATION_CLASS => {
            offset_of!(FILE_ID_EXTD_BOTH_DIR_INFORMATION, FileName)
        }
        _ => unreachable!("unsupported class {class}"),
    }
}

/// Bytes an entry of `class` with a name of `name_units` takes.
pub(super) fn entry_size(class: u32, name_units: usize) -> usize {
    header_size(class) + name_units * 2
}

/// Fill the fields every class but `FileNamesInformation` has.
macro_rules! common {
    ($h:ident, $e:ident) => {
        $h.CreationTime = $e.creation;
        $h.LastAccessTime = $e.access;
        $h.LastWriteTime = $e.write;
        $h.ChangeTime = $e.change;
        $h.EndOfFile = $e.size;
        $h.AllocationSize = $e.alloc;
        $h.FileAttributes = $e.attributes;
        $h.FileNameLength = ($e.name.len() * 2) as u32;
    };
}

/// Fill the 8.3 short name.
macro_rules! short_name {
    ($h:ident, $e:ident) => {
        $h.ShortNameLength = $e.short_len as i8;
        $h.ShortName = $e.short_name;
    };
}

/// Copy the fixed part `h` (the first `hs` bytes) to `p`.
///
/// # Safety
/// `p` writable for `hs` bytes; `hs <= size_of::<T>()`.
unsafe fn put_header<T>(h: &T, p: *mut u8, hs: usize) {
    // SAFETY: caller contract.
    unsafe { std::ptr::copy_nonoverlapping((h as *const T).cast::<u8>(), p, hs) };
}

/// Write one entry with `NextEntryOffset = 0` at `p` (the caller links
/// entries).
///
/// # Safety
/// `p` must be writable for `entry_size(class, e.name.len())` bytes and
/// `class` supported.
pub(super) unsafe fn write_entry(class: u32, p: *mut u8, e: &Entry) {
    let hs = header_size(class);
    // SAFETY: all-zero is a valid value of these plain C structs; the caller
    // guarantees room for the header and the name.
    unsafe {
        match class {
            FILE_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_DIRECTORY_INFORMATION = std::mem::zeroed();
                common!(h, e);
                put_header(&h, p, hs);
            }
            FILE_FULL_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_FULL_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                h.EaSize = e.ea_size;
                put_header(&h, p, hs);
            }
            FILE_BOTH_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_BOTH_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                short_name!(h, e);
                h.EaSize = e.ea_size;
                put_header(&h, p, hs);
            }
            FILE_NAMES_INFORMATION_CLASS => {
                let mut h: FILE_NAMES_INFORMATION = std::mem::zeroed();
                h.FileNameLength = (e.name.len() * 2) as u32;
                put_header(&h, p, hs);
            }
            FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_ID_BOTH_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                short_name!(h, e);
                h.EaSize = e.ea_size;
                h.FileId = e.file_id;
                put_header(&h, p, hs);
            }
            FILE_ID_FULL_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_ID_FULL_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                h.EaSize = e.ea_size;
                h.FileId = e.file_id;
                put_header(&h, p, hs);
            }
            FILE_ID_EXTD_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_ID_EXTD_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                h.EaSize = e.ea_size;
                // 128-bit id (ReFS); NTFS ids fit in the low 64 bits.
                h.FileId.Identifier[..8].copy_from_slice(&e.file_id.to_le_bytes());
                put_header(&h, p, hs);
            }
            FILE_ID_EXTD_BOTH_DIRECTORY_INFORMATION_CLASS => {
                let mut h: FILE_ID_EXTD_BOTH_DIR_INFORMATION = std::mem::zeroed();
                common!(h, e);
                short_name!(h, e);
                h.EaSize = e.ea_size;
                h.FileId.Identifier[..8].copy_from_slice(&e.file_id.to_le_bytes());
                put_header(&h, p, hs);
            }
            _ => unreachable!(),
        }
        std::ptr::copy_nonoverlapping(e.name.as_ptr().cast::<u8>(), p.add(hs), e.name.len() * 2);
    }
}
