//! Cold-path file system queries used while building the overlay.

use crate::overlay::Metadata;
use windows_sys::Win32::Foundation::{FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FIND_FIRST_EX_LARGE_FETCH, FindClose, FindExInfoBasic,
    FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetFileAttributesExW,
    GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA, WIN32_FIND_DATAW,
};

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// Prefix long paths with `\\?\` so the cold path is not limited to MAX_PATH.
pub fn long_path(dos: &[u16]) -> Vec<u16> {
    let mut v = Vec::with_capacity(dos.len() + 9);
    if dos.len() >= 240 && !dos.starts_with(&[92, 92, 63, 92]) {
        if dos.starts_with(&[92, 92]) {
            v.extend("\\\\?\\UNC\\".encode_utf16());
            v.extend_from_slice(&dos[2..]);
        } else {
            v.extend("\\\\?\\".encode_utf16());
            v.extend_from_slice(dos);
        }
    } else {
        v.extend_from_slice(dos);
    }
    v
}

/// `GetFileAttributesExW` as [`Metadata`].
pub fn metadata(dos: &[u16]) -> Option<Metadata> {
    let p = crate::pal::windows::sys::wide_units(&long_path(dos));
    // SAFETY: valid NUL-terminated path and out pointer.
    unsafe {
        let mut d: WIN32_FILE_ATTRIBUTE_DATA = std::mem::zeroed();
        if GetFileAttributesExW(
            p.as_ptr(),
            GetFileExInfoStandard,
            (&mut d as *mut WIN32_FILE_ATTRIBUTE_DATA).cast(),
        ) == 0
        {
            return None;
        }
        Some(Metadata {
            attributes: d.dwFileAttributes,
            size: ((d.nFileSizeHigh as u64) << 32) | d.nFileSizeLow as u64,
            creation: ft(d.ftCreationTime),
            last_access: ft(d.ftLastAccessTime),
            last_write: ft(d.ftLastWriteTime),
            change: ft(d.ftLastWriteTime),
        })
    }
}

/// Metadata if `dos` is an existing directory.
pub fn dir_metadata(dos: &[u16]) -> Option<Metadata> {
    metadata(dos).filter(|m| m.attributes & FILE_ATTRIBUTE_DIRECTORY != 0)
}

/// One directory entry.
#[derive(Debug, Clone)]
pub struct FindEntry {
    pub name: Vec<u16>,
    pub meta: Metadata,
}

impl FindEntry {
    pub fn is_dir(&self) -> bool {
        self.meta.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }
}

/// List a directory (excluding `.` and `..`).
pub fn read_dir(dos: &[u16]) -> Vec<FindEntry> {
    let mut pattern = long_path(dos);
    if pattern.last() != Some(&92) {
        pattern.push(92);
    }
    pattern.push(b'*' as u16);
    pattern.push(0);
    let mut out = Vec::new();
    // SAFETY: valid pattern and find data buffer; handle closed below.
    unsafe {
        let mut fd: WIN32_FIND_DATAW = std::mem::zeroed();
        let h = FindFirstFileExW(
            pattern.as_ptr(),
            FindExInfoBasic,
            (&mut fd as *mut WIN32_FIND_DATAW).cast(),
            FindExSearchNameMatch,
            std::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        );
        if h == INVALID_HANDLE_VALUE {
            return out;
        }
        loop {
            let len = fd
                .cFileName
                .iter()
                .position(|&u| u == 0)
                .unwrap_or(fd.cFileName.len());
            let name = &fd.cFileName[..len];
            if name != [46] && name != [46, 46] {
                out.push(FindEntry {
                    name: name.to_vec(),
                    meta: Metadata {
                        attributes: fd.dwFileAttributes,
                        size: ((fd.nFileSizeHigh as u64) << 32) | fd.nFileSizeLow as u64,
                        creation: ft(fd.ftCreationTime),
                        last_access: ft(fd.ftLastAccessTime),
                        last_write: ft(fd.ftLastWriteTime),
                        change: ft(fd.ftLastWriteTime),
                    },
                });
            }
            if FindNextFileW(h, &mut fd) == 0 {
                break;
            }
        }
        FindClose(h);
    }
    out
}
