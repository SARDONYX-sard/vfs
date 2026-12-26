// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/shared/ntdll_declarations.h

//! Status codes, information classes and flag values.
//!
//! `NTSTATUS` codes: `0x0...` success, `0x4...` information, `0x8...`
//! warning (the request still completed, e.g. with partial data),
//! `0xC...` error.

use super::NTSTATUS;

pub const STATUS_SUCCESS: NTSTATUS = 0;
pub const STATUS_PENDING: NTSTATUS = 0x0000_0103;
pub const STATUS_BUFFER_OVERFLOW: NTSTATUS = 0x8000_0005u32 as i32;
pub const STATUS_NO_MORE_FILES: NTSTATUS = 0x8000_0006u32 as i32;
pub const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as i32;
pub const STATUS_NO_SUCH_FILE: NTSTATUS = 0xC000_000Fu32 as i32;
pub const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023u32 as i32;
pub const STATUS_OBJECT_NAME_NOT_FOUND: NTSTATUS = 0xC000_0034u32 as i32;
pub const STATUS_OBJECT_PATH_NOT_FOUND: NTSTATUS = 0xC000_003Au32 as i32;
pub const STATUS_INVALID_INFO_CLASS: NTSTATUS = 0xC000_0003u32 as i32;
pub const STATUS_NOT_A_DIRECTORY: NTSTATUS = 0xC000_0103u32 as i32;
pub const STATUS_INFO_LENGTH_MISMATCH: NTSTATUS = 0xC000_0004u32 as i32;

/// `NT_ERROR`: severity "error" (as opposed to success, information or
/// warning statuses, which still complete an I/O request).
pub fn nt_error(s: NTSTATUS) -> bool {
    (s as u32) >> 30 == 3
}

// FILE_INFORMATION_CLASS values used by NtQueryInformationFile /
// NtSetInformationFile.
pub const FILE_RENAME_INFORMATION_CLASS: u32 = 10;
pub const FILE_LINK_INFORMATION_CLASS: u32 = 11;
pub const FILE_MODE_INFORMATION_CLASS: u32 = 16;
pub const FILE_NAME_INFORMATION_CLASS: u32 = 9;
pub const FILE_ALL_INFORMATION_CLASS: u32 = 18;
pub const FILE_NORMALIZED_NAME_INFORMATION_CLASS: u32 = 48;
pub const FILE_RENAME_INFORMATION_EX_CLASS: u32 = 65;
pub const FILE_LINK_INFORMATION_EX_CLASS: u32 = 72;

/// Offset of `NameInformation` inside `FILE_ALL_INFORMATION` (same on x86
/// and x64).
pub const FILE_ALL_INFORMATION_NAME_OFFSET: usize = 96;

/// `OBJECT_INFORMATION_CLASS::ObjectNameInformation`.
pub const OBJECT_NAME_INFORMATION_CLASS: u32 = 1;

/// `DELETE` access right.
pub const DELETE: u32 = 0x0001_0000;

pub fn nt_success(s: NTSTATUS) -> bool {
    s >= 0
}

// FILE_INFORMATION_CLASS values used for directory queries.
pub const FILE_DIRECTORY_INFORMATION_CLASS: u32 = 1;
pub const FILE_FULL_DIRECTORY_INFORMATION_CLASS: u32 = 2;
pub const FILE_BOTH_DIRECTORY_INFORMATION_CLASS: u32 = 3;
pub const FILE_NAMES_INFORMATION_CLASS: u32 = 12;
pub const FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS: u32 = 37;
pub const FILE_ID_FULL_DIRECTORY_INFORMATION_CLASS: u32 = 38;
pub const FILE_ID_EXTD_DIRECTORY_INFORMATION_CLASS: u32 = 60;
pub const FILE_ID_EXTD_BOTH_DIRECTORY_INFORMATION_CLASS: u32 = 63;

// NtQueryDirectoryFileEx flags
pub const SL_RESTART_SCAN: u32 = 0x1;
pub const SL_RETURN_SINGLE_ENTRY: u32 = 0x2;
pub const SL_INDEX_SPECIFIED: u32 = 0x4;
pub const SL_RETURN_ON_DISK_ENTRIES_ONLY: u32 = 0x8;

// Access rights that let a program change a file
pub const FILE_WRITE_DATA: u32 = 0x0002;
pub const FILE_APPEND_DATA: u32 = 0x0004;
pub const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
pub const GENERIC_ALL: u32 = 0x1000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;

// Create dispositions
pub const FILE_SUPERSEDE: u32 = 0;
pub const FILE_OPEN: u32 = 1;
pub const FILE_CREATE: u32 = 2;
pub const FILE_OPEN_IF: u32 = 3;
pub const FILE_OVERWRITE: u32 = 4;
pub const FILE_OVERWRITE_IF: u32 = 5;

// Create options
pub const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
pub const FILE_NON_DIRECTORY_FILE: u32 = 0x0000_0040;
pub const FILE_SYNCHRONOUS_IO_ALERT: u32 = 0x0000_0010;
pub const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
pub const FILE_DELETE_ON_CLOSE: u32 = 0x0000_1000;
pub const FILE_OPEN_FOR_BACKUP_INTENT: u32 = 0x0000_4000;

pub const OBJ_CASE_INSENSITIVE: u32 = 0x40;

/// `FILE_BASIC_INFORMATION` (`NtQueryAttributesFile`).
pub use windows_sys::Wdk::Storage::FileSystem::FILE_BASIC_INFORMATION;
/// `FILE_NETWORK_OPEN_INFORMATION` (`NtQueryFullAttributesFile`).
pub use windows_sys::Wdk::Storage::FileSystem::FILE_NETWORK_OPEN_INFORMATION;

/// Layout of `FILE_RENAME_INFORMATION` / `FILE_LINK_INFORMATION` (and their
/// `Ex` variants): `{ flags: u32 (BOOLEAN ReplaceIfExists in the old form),
/// RootDirectory: HANDLE, FileNameLength: u32, FileName: [u16] }`.
pub mod rename_info {
    /// Offset of `RootDirectory`.
    pub const ROOT: usize = size_of::<usize>();
    /// Offset of `FileNameLength`.
    pub const NAME_LENGTH: usize = ROOT + size_of::<usize>();
    /// Offset of `FileName`.
    pub const NAME: usize = NAME_LENGTH + 4;
}

pub const DUPLICATE_CLOSE_SOURCE: u32 = 0x1;
pub const DUPLICATE_SAME_ACCESS: u32 = 0x2;
pub const STATUS_NOT_SAME_DEVICE: NTSTATUS = 0xC000_00D4u32 as i32;
pub const STATUS_OBJECT_NAME_COLLISION: NTSTATUS = 0xC000_0035u32 as i32;
pub const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022u32 as i32;
pub const STATUS_SHARING_VIOLATION: NTSTATUS = 0xC000_0043u32 as i32;
pub const STATUS_DISK_FULL: NTSTATUS = 0xC000_007Fu32 as i32;
pub const FILE_DISPOSITION_INFORMATION_CLASS: u32 = 13;
/// `FILE_RENAME_REPLACE_IF_EXISTS` (flags of the `Ex` rename classes).
pub const FILE_RENAME_REPLACE_IF_EXISTS: u32 = 0x1;
