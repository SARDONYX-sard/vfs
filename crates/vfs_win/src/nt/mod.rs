//! NT native API declarations used by the hooks.
//!
//! We declare the function pointer types ourselves (the hooks call
//! trampolines, never the import thunks) and re-export the structures from
//! `windows-sys` so their layout is not duplicated.

pub use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
pub use windows_sys::Wdk::Storage::FileSystem::{
    FILE_BOTH_DIR_INFORMATION, FILE_DIRECTORY_INFORMATION, FILE_FULL_DIR_INFORMATION,
    FILE_ID_BOTH_DIR_INFORMATION, FILE_ID_EXTD_BOTH_DIR_INFORMATION, FILE_ID_EXTD_DIR_INFORMATION,
    FILE_ID_FULL_DIR_INFORMATION, FILE_NAMES_INFORMATION,
};
pub use windows_sys::Win32::Foundation::{HANDLE, NTSTATUS, UNICODE_STRING};
pub use windows_sys::Win32::System::IO::{IO_STATUS_BLOCK, PIO_APC_ROUTINE};

mod consts;
mod functions;
pub mod peb;
mod strings;

pub use self::consts::*;
pub use self::functions::*;
pub use self::strings::*;
