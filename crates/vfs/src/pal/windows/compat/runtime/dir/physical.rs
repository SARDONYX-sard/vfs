//! Reading the physical entries of a directory with the original
//! `NtQueryDirectoryFile` (bypassing our own detour).

use crate::os::windows::path::fold;
use crate::pal::windows::sys::nt::*;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

use super::Entry;
use crate::pal::windows::compat::runtime::hooks::originals;

/// Read every physical entry of the directory.
///
/// Asks for `FileIdBothDirectoryInformation` (the richest class: short
/// names and file ids), falling back to `FileDirectoryInformation` on file
/// systems that do not support it.
///
/// # Safety
/// `handle` must be an open directory handle.
pub(super) unsafe fn read_physical(handle: HANDLE) -> Result<Vec<Entry>, NTSTATUS> {
    let orig = originals();
    let mut buf = vec![0u64; 64 * 1024 / 8];
    let mut out = Vec::new();
    let mut class = FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS;
    let mut restart = 1u8;
    loop {
        let mut iosb: IO_STATUS_BLOCK = Default::default();
        // SAFETY: valid handle (caller contract), our own buffer.
        let mut status = unsafe {
            (orig.nt_query_directory_file)(
                handle,
                std::ptr::null_mut(),
                None,
                std::ptr::null_mut(),
                &mut iosb,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                class,
                0,
                std::ptr::null(),
                restart,
            )
        };
        if status == STATUS_PENDING {
            // Asynchronous handle: the file object itself is signalled when
            // the request completes.
            // SAFETY: valid handle.
            unsafe { WaitForSingleObject(handle, u32::MAX) };
            // SAFETY: completed by the kernel.
            status = unsafe { iosb.Anonymous.Status };
        }
        if status == STATUS_INVALID_INFO_CLASS && class != FILE_DIRECTORY_INFORMATION_CLASS {
            class = FILE_DIRECTORY_INFORMATION_CLASS;
            continue;
        }
        if status == STATUS_NO_MORE_FILES || status == STATUS_NO_SUCH_FILE {
            return Ok(out);
        }
        if !nt_success(status) {
            return Err(status);
        }
        restart = 0;
        // SAFETY: the kernel wrote a chain of entries of `class` into `buf`.
        unsafe { parse_chain(class, as_bytes(&buf), &mut out) };
    }
}

fn as_bytes(v: &[u64]) -> &[u8] {
    // SAFETY: u64 -> u8 reinterpretation of an initialised buffer.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), v.len() * 8) }
}

/// Decode a `NextEntryOffset` chain of `class` entries.
///
/// # Safety
/// `bytes` must start with such a chain, as written by the kernel.
unsafe fn parse_chain(class: u32, bytes: &[u8], out: &mut Vec<Entry>) {
    let mut off = 0usize;
    loop {
        // SAFETY: caller contract; `off` follows the chain.
        let (e, next) = unsafe { parse_entry(class, bytes.as_ptr().add(off)) };
        out.push(e);
        if next == 0 {
            return;
        }
        off += next as usize;
        if off >= bytes.len() {
            return;
        }
    }
}

/// One entry at `p` and its `NextEntryOffset`.
///
/// # Safety
/// `p` must point to a complete entry of `class` (one of the two classes
/// [`read_physical`] asks for).
unsafe fn parse_entry(class: u32, p: *const u8) -> (Entry, u32) {
    use std::mem::offset_of;
    // SAFETY: caller contract; the name follows the header.
    unsafe {
        if class == FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS {
            let h = std::ptr::read_unaligned(p.cast::<FILE_ID_BOTH_DIR_INFORMATION>());
            let name_at = p.add(offset_of!(FILE_ID_BOTH_DIR_INFORMATION, FileName));
            let name = read_units(name_at, h.FileNameLength as usize / 2);
            let e = Entry {
                folded: fold(&name),
                name,
                attributes: h.FileAttributes,
                size: h.EndOfFile,
                alloc: h.AllocationSize,
                creation: h.CreationTime,
                access: h.LastAccessTime,
                write: h.LastWriteTime,
                change: h.ChangeTime,
                ea_size: h.EaSize,
                short_name: h.ShortName,
                short_len: (h.ShortNameLength as u8).min(24),
                file_id: h.FileId,
            };
            (e, h.NextEntryOffset)
        } else {
            let h = std::ptr::read_unaligned(p.cast::<FILE_DIRECTORY_INFORMATION>());
            let name_at = p.add(offset_of!(FILE_DIRECTORY_INFORMATION, FileName));
            let name = read_units(name_at, h.FileNameLength as usize / 2);
            let e = Entry {
                folded: fold(&name),
                name,
                attributes: h.FileAttributes,
                size: h.EndOfFile,
                alloc: h.AllocationSize,
                creation: h.CreationTime,
                access: h.LastAccessTime,
                write: h.LastWriteTime,
                change: h.ChangeTime,
                ea_size: 0,
                short_name: [0; 12],
                short_len: 0,
                file_id: 0,
            };
            (e, h.NextEntryOffset)
        }
    }
}

/// Copy `len` UTF-16 units that may be unaligned in the kernel buffer.
///
/// # Safety
/// `p` must be readable for `2 * len` bytes.
unsafe fn read_units(p: *const u8, len: usize) -> Vec<u16> {
    (0..len)
        // SAFETY: caller contract; read_unaligned tolerates any alignment.
        .map(|i| unsafe { std::ptr::read_unaligned(p.add(2 * i).cast::<u16>()) })
        .collect()
}
