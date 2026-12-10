//! Named, page-file backed shared memory.

use std::ffi::c_void;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION,
    MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
    VirtualQuery,
};

use crate::Win32Error;

/// A mapped view of a named file mapping. Unmapped and closed on drop.
#[derive(Debug)]
pub struct Mapping {
    handle: HANDLE,
    view: *mut u8,
    len: usize,
    created: bool,
}

// SAFETY: the view is process-global memory; synchronisation of its
// contents is the user's responsibility (atomics / immutable data).
unsafe impl Send for Mapping {}
// SAFETY: as above.
unsafe impl Sync for Mapping {}

impl Mapping {
    /// Create (or open, if it already exists) a read-write mapping.
    pub fn create(name: &str, len: usize) -> Result<Mapping, Win32Error> {
        let wname = crate::wide(name);
        // SAFETY: FFI with valid arguments.
        unsafe {
            let h = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                (len as u64 >> 32) as u32,
                len as u32,
                wname.as_ptr(),
            );
            if h.is_null() {
                return Err(Win32Error::last());
            }
            let created = GetLastError() != ERROR_ALREADY_EXISTS;
            Self::map(h, len, FILE_MAP_READ | FILE_MAP_WRITE, created)
        }
    }

    /// Open an existing mapping. `len == 0` maps the whole section and
    /// reports its (page rounded) size.
    pub fn open(name: &str, len: usize, writable: bool) -> Result<Mapping, Win32Error> {
        let wname = crate::wide(name);
        let access = if writable {
            FILE_MAP_READ | FILE_MAP_WRITE
        } else {
            FILE_MAP_READ
        };
        // SAFETY: FFI with valid arguments.
        unsafe {
            let h = OpenFileMappingW(access, 0, wname.as_ptr());
            if h.is_null() {
                return Err(Win32Error::last());
            }
            Self::map(h, len, access, false)
        }
    }

    unsafe fn map(
        h: HANDLE,
        len: usize,
        access: u32,
        created: bool,
    ) -> Result<Mapping, Win32Error> {
        // SAFETY: h is a valid mapping handle owned by us.
        unsafe {
            let v = MapViewOfFile(h, access, 0, 0, len);
            if v.Value.is_null() {
                let e = Win32Error::last();
                CloseHandle(h);
                return Err(e);
            }
            let len = if len == 0 {
                let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                VirtualQuery(v.Value, &mut mbi, size_of::<MEMORY_BASIC_INFORMATION>());
                mbi.RegionSize
            } else {
                len
            };
            Ok(Mapping {
                handle: h,
                view: v.Value as *mut u8,
                len,
                created,
            })
        }
    }

    pub fn created(&self) -> bool {
        self.created
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.view
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The mapped bytes.
    ///
    /// # Safety
    /// No other party may be writing to the range while it is borrowed
    /// (used for immutable snapshot generations only).
    pub unsafe fn bytes(&self) -> &[u8] {
        // SAFETY: view is valid for len bytes while self lives.
        unsafe { std::slice::from_raw_parts(self.view, self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: we own the view and the handle.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view as *mut c_void,
            });
            CloseHandle(self.handle);
        }
    }
}
