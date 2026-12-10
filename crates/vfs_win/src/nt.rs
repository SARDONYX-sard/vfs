//! NT native API declarations used by the hooks.
//!
//! We declare the function pointer types ourselves (the hooks call
//! trampolines, never the import thunks) and re-export the structures from
//! `windows-sys` so their layout is not duplicated.

use std::ffi::c_void;

pub use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
pub use windows_sys::Wdk::Storage::FileSystem::{
    FILE_BOTH_DIR_INFORMATION, FILE_DIRECTORY_INFORMATION, FILE_FULL_DIR_INFORMATION,
    FILE_ID_BOTH_DIR_INFORMATION, FILE_ID_EXTD_BOTH_DIR_INFORMATION, FILE_ID_EXTD_DIR_INFORMATION,
    FILE_ID_FULL_DIR_INFORMATION, FILE_NAMES_INFORMATION,
};
pub use windows_sys::Win32::Foundation::{HANDLE, NTSTATUS, UNICODE_STRING};
pub use windows_sys::Win32::System::IO::{IO_STATUS_BLOCK, PIO_APC_ROUTINE};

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

pub type NtCreateFileFn = unsafe extern "system" fn(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const OBJECT_ATTRIBUTES,
    io_status_block: *mut IO_STATUS_BLOCK,
    allocation_size: *const i64,
    file_attributes: u32,
    share_access: u32,
    create_disposition: u32,
    create_options: u32,
    ea_buffer: *const c_void,
    ea_length: u32,
) -> NTSTATUS;

pub type NtOpenFileFn = unsafe extern "system" fn(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const OBJECT_ATTRIBUTES,
    io_status_block: *mut IO_STATUS_BLOCK,
    share_access: u32,
    open_options: u32,
) -> NTSTATUS;

pub type NtQueryAttributesFileFn = unsafe extern "system" fn(
    object_attributes: *const OBJECT_ATTRIBUTES,
    file_information: *mut FILE_BASIC_INFORMATION,
) -> NTSTATUS;

pub type NtQueryFullAttributesFileFn = unsafe extern "system" fn(
    object_attributes: *const OBJECT_ATTRIBUTES,
    file_information: *mut FILE_NETWORK_OPEN_INFORMATION,
) -> NTSTATUS;

pub type NtQueryInformationByNameFn = unsafe extern "system" fn(
    object_attributes: *const OBJECT_ATTRIBUTES,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *mut c_void,
    length: u32,
    file_information_class: u32,
) -> NTSTATUS;

pub type NtQueryDirectoryFileFn = unsafe extern "system" fn(
    file_handle: HANDLE,
    event: HANDLE,
    apc_routine: PIO_APC_ROUTINE,
    apc_context: *mut c_void,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *mut c_void,
    length: u32,
    file_information_class: u32,
    return_single_entry: u8,
    file_name: *const UNICODE_STRING,
    restart_scan: u8,
) -> NTSTATUS;

pub type NtQueryDirectoryFileExFn = unsafe extern "system" fn(
    file_handle: HANDLE,
    event: HANDLE,
    apc_routine: PIO_APC_ROUTINE,
    apc_context: *mut c_void,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *mut c_void,
    length: u32,
    file_information_class: u32,
    query_flags: u32,
    file_name: *const UNICODE_STRING,
) -> NTSTATUS;

pub type NtCloseFn = unsafe extern "system" fn(handle: HANDLE) -> NTSTATUS;

pub type NtQueryInformationFileFn = unsafe extern "system" fn(
    file_handle: HANDLE,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *mut c_void,
    length: u32,
    file_information_class: u32,
) -> NTSTATUS;

pub type NtSetInformationFileFn = unsafe extern "system" fn(
    file_handle: HANDLE,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *const c_void,
    length: u32,
    file_information_class: u32,
) -> NTSTATUS;

pub type NtQueryObjectFn = unsafe extern "system" fn(
    handle: HANDLE,
    object_information_class: u32,
    object_information: *mut c_void,
    object_information_length: u32,
    return_length: *mut u32,
) -> NTSTATUS;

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

pub type NtDuplicateObjectFn = unsafe extern "system" fn(
    source_process: HANDLE,
    source_handle: HANDLE,
    target_process: HANDLE,
    target_handle: *mut HANDLE,
    desired_access: u32,
    handle_attributes: u32,
    options: u32,
) -> NTSTATUS;

pub const DUPLICATE_CLOSE_SOURCE: u32 = 0x1;
pub const DUPLICATE_SAME_ACCESS: u32 = 0x2;
pub const STATUS_NOT_SAME_DEVICE: NTSTATUS = 0xC000_00D4u32 as i32;
pub const STATUS_OBJECT_NAME_COLLISION: NTSTATUS = 0xC000_0035u32 as i32;
pub const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022u32 as i32;
pub const FILE_DISPOSITION_INFORMATION_CLASS: u32 = 13;
/// `FILE_RENAME_REPLACE_IF_EXISTS` (flags of the `Ex` rename classes).
pub const FILE_RENAME_REPLACE_IF_EXISTS: u32 = 0x1;

/// `NtQueueApcThread`: queue `routine(arg1, arg2, arg3)` as a user-mode APC
/// on `thread`.
pub type NtQueueApcThreadFn = unsafe extern "system" fn(
    thread: HANDLE,
    routine: unsafe extern "system" fn(*mut c_void, *mut IO_STATUS_BLOCK, u32),
    arg1: *mut c_void,
    arg2: *mut IO_STATUS_BLOCK,
    arg3: u32,
) -> NTSTATUS;

pub type NtWaitForSingleObjectFn =
    unsafe extern "system" fn(handle: HANDLE, alertable: u8, timeout: *const i64) -> NTSTATUS;

pub type CreateProcessInternalWFn = unsafe extern "system" fn(
    token: HANDLE,
    application_name: *const u16,
    command_line: *mut u16,
    process_attributes: *const c_void,
    thread_attributes: *const c_void,
    inherit_handles: i32,
    creation_flags: u32,
    environment: *const c_void,
    current_directory: *const u16,
    startup_info: *const c_void,
    process_information: *mut windows_sys::Win32::System::Threading::PROCESS_INFORMATION,
    new_token: *mut HANDLE,
) -> i32;

pub type GetModuleFileNameWFn =
    unsafe extern "system" fn(module: *mut c_void, filename: *mut u16, size: u32) -> u32;

/// Borrow the units of a `UNICODE_STRING`.
///
/// # Safety
/// `s` must be null or a valid `UNICODE_STRING` whose buffer outlives `'a`.
pub unsafe fn unicode_units<'a>(s: *const UNICODE_STRING) -> &'a [u16] {
    // SAFETY: forwarded contract.
    unsafe {
        if s.is_null() || (*s).Buffer.is_null() || (*s).Length == 0 {
            return &[];
        }
        std::slice::from_raw_parts((*s).Buffer, (*s).Length as usize / 2)
    }
}

/// A `UNICODE_STRING` that borrows its buffer.
///
/// The raw `UNICODE_STRING` is never handed out by value: it only escapes as
/// a pointer tied to `&self`, and `self` is tied to the borrowed units, so a
/// dangling buffer cannot be produced from safe code.
#[repr(transparent)]
pub struct UnicodeStr<'a> {
    raw: UNICODE_STRING,
    _units: std::marker::PhantomData<&'a [u16]>,
}

impl<'a> UnicodeStr<'a> {
    /// Maximum length of a `UNICODE_STRING` in UTF-16 units.
    pub const MAX_UNITS: usize = (u16::MAX as usize) / 2;

    /// `None` if `units` does not fit (a silently truncated path would make
    /// the NT call open a different object).
    pub fn new(units: &'a [u16]) -> Option<Self> {
        if units.len() > Self::MAX_UNITS {
            return None;
        }
        let bytes = (units.len() * 2) as u16;
        Some(UnicodeStr {
            raw: UNICODE_STRING {
                Length: bytes,
                MaximumLength: bytes,
                // The NT APIs we pass this to take the name as input only.
                Buffer: units.as_ptr() as *mut u16,
            },
            _units: std::marker::PhantomData,
        })
    }

    pub fn as_ptr(&self) -> *const UNICODE_STRING {
        &self.raw
    }
}

/// `OBJECT_ATTRIBUTES` that borrows its name. Copies everything but the name
/// and root from an existing (caller supplied) `OBJECT_ATTRIBUTES`.
pub struct ObjectAttributes<'a> {
    raw: OBJECT_ATTRIBUTES,
    _name: std::marker::PhantomData<&'a UnicodeStr<'a>>,
}

impl<'a> ObjectAttributes<'a> {
    /// Same attributes / security as `template`, absolute `name`, no root.
    ///
    /// # Safety
    /// `template` must point to a valid `OBJECT_ATTRIBUTES`. Its
    /// `SecurityDescriptor` / `SecurityQualityOfService` pointers are copied
    /// as-is, so the result must not outlive the call that supplied it.
    pub unsafe fn redirect(template: *const OBJECT_ATTRIBUTES, name: &'a UnicodeStr<'a>) -> Self {
        // SAFETY: caller contract.
        let mut raw = unsafe { *template };
        raw.Length = size_of::<OBJECT_ATTRIBUTES>() as u32;
        raw.RootDirectory = std::ptr::null_mut();
        raw.ObjectName = name.as_ptr();
        ObjectAttributes {
            raw,
            _name: std::marker::PhantomData,
        }
    }

    /// Plain attributes for an absolute NT name (case-insensitive).
    pub fn new(name: &'a UnicodeStr<'a>) -> Self {
        ObjectAttributes {
            raw: OBJECT_ATTRIBUTES {
                Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
                RootDirectory: std::ptr::null_mut(),
                ObjectName: name.as_ptr(),
                Attributes: OBJ_CASE_INSENSITIVE,
                SecurityDescriptor: std::ptr::null(),
                SecurityQualityOfService: std::ptr::null(),
            },
            _name: std::marker::PhantomData,
        }
    }

    pub fn as_ptr(&self) -> *const OBJECT_ATTRIBUTES {
        &self.raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_str_rejects_overlong() {
        let ok = vec![b'a' as u16; UnicodeStr::MAX_UNITS];
        let s = UnicodeStr::new(&ok).unwrap();
        // SAFETY: s borrows `ok`, alive here.
        let units = unsafe { unicode_units(s.as_ptr()) };
        assert_eq!(units.len(), UnicodeStr::MAX_UNITS);
        let too_long = vec![b'a' as u16; UnicodeStr::MAX_UNITS + 1];
        assert!(UnicodeStr::new(&too_long).is_none());
    }
}

/// Resolve an export.
pub fn proc_address(module: &str, name: &std::ffi::CStr) -> Option<*const c_void> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let m = crate::wide(module);
    // SAFETY: valid NUL-terminated strings.
    unsafe {
        let h = GetModuleHandleW(m.as_ptr());
        if h.is_null() {
            return None;
        }
        GetProcAddress(h, name.as_ptr().cast()).map(|f| f as *const c_void)
    }
}

/// Current-directory information from the PEB, used to resolve the handle
/// relative names that `RtlDosPathNameToRelativeNtPathName` produces.
pub mod peb {
    use super::*;

    #[cfg(target_arch = "x86_64")]
    const PROCESS_PARAMETERS: usize = 0x20;
    #[cfg(target_arch = "x86_64")]
    const CURDIR_DOSPATH: usize = 0x38;
    #[cfg(target_arch = "x86_64")]
    const CURDIR_HANDLE: usize = 0x48;

    #[cfg(target_arch = "x86")]
    const PROCESS_PARAMETERS: usize = 0x10;
    #[cfg(target_arch = "x86")]
    const CURDIR_DOSPATH: usize = 0x24;
    #[cfg(target_arch = "x86")]
    const CURDIR_HANDLE: usize = 0x2C;

    unsafe extern "system" {
        fn RtlAcquirePebLock();
        fn RtlReleasePebLock();
    }

    #[cfg(target_arch = "x86_64")]
    fn peb() -> *const u8 {
        let p: *const u8;
        // SAFETY: gs:[0x60] is the PEB pointer on x64 Windows.
        unsafe {
            std::arch::asm!("mov {}, gs:[0x60]", out(reg) p, options(nostack, readonly, preserves_flags))
        };
        p
    }

    #[cfg(target_arch = "x86")]
    fn peb() -> *const u8 {
        let p: *const u8;
        // SAFETY: fs:[0x30] is the PEB pointer on x86 Windows.
        unsafe {
            std::arch::asm!("mov {}, fs:[0x30]", out(reg) p, options(nostack, readonly, preserves_flags))
        };
        p
    }

    /// If `handle` is the process current-directory handle, copy the current
    /// directory DOS path (with trailing `\`) into `out` and return true.
    pub fn current_dir_if(handle: HANDLE, out: &mut Vec<u16>) -> bool {
        if handle.is_null() {
            return false;
        }
        // SAFETY: documented-stable offsets of PEB / RTL_USER_PROCESS_PARAMETERS
        // for this architecture; the PEB lock serialises with SetCurrentDirectory.
        unsafe {
            RtlAcquirePebLock();
            let params = *(peb().add(PROCESS_PARAMETERS) as *const *const u8);
            let cur_handle = *(params.add(CURDIR_HANDLE) as *const HANDLE);
            let ok = cur_handle == handle;
            if ok {
                let us = params.add(CURDIR_DOSPATH) as *const UNICODE_STRING;
                out.extend_from_slice(unicode_units(us));
            }
            RtlReleasePebLock();
            ok
        }
    }
}
