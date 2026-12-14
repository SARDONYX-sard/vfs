// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/kernel32.cpp

//! Renames whose physical source and destination are on different volumes.
//!
//! The kernel can only rename within one volume and fails otherwise with
//! `STATUS_NOT_SAME_DEVICE`; `MoveFileExW` then falls back to copy + delete
//! only if the caller passed `MOVEFILE_COPY_ALLOWED`. With the overlay, a
//! rename that is local *virtually* (`C:\Game\Data\a` -> `C:\Game\Data\b`)
//! can be cross-volume *physically* (the mod lives on `D:`, the overwrite
//! folder on `C:`), and the caller has no reason to expect a failure. So we
//! move by copying and then delete the source through the caller's own
//! handle, like usvfs does with `SHFileOperation`.

use std::path::{Path, PathBuf};

use crate::os::windows::path::SEP;
use crate::pal::windows::sys::nt::*;
use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;

use super::originals;
use crate::pal::windows::compat::log::debug;
use crate::pal::windows::compat::runtime::handles::Tracked;

/// Emulate the move of the file / directory behind `handle` to the physical
/// DOS path `real_dest`. `None` when the virtual source and destination are
/// not on the same drive either (a genuine cross-volume rename: the caller
/// gets `STATUS_NOT_SAME_DEVICE` like without the overlay).
pub(super) fn move_across_volumes(
    handle: HANDLE,
    src: Option<&Tracked>,
    dest_virtual: &[u16],
    real_dest: &[u16],
    replace: bool,
) -> Option<NTSTATUS> {
    let (src_virtual, src_real) = match src {
        Some(t) => (t.virtual_path.clone(), t.real_path.clone()),
        None => {
            let real = handle_dos_path(handle)?;
            (real.clone(), real)
        }
    };
    if !same_drive(&src_virtual, dest_virtual) {
        return None;
    }
    let is_dir = match src {
        Some(t) => t.is_dir,
        None => crate::pal::windows::sys::fs::dir_metadata(&src_real).is_some(),
    };
    Some(emulate_move(handle, &src_real, real_dest, replace, is_dir))
}

/// Do two DOS paths name the same drive letter?
fn same_drive(a: &[u16], b: &[u16]) -> bool {
    let colon = b':' as u16;
    a.len() >= 2
        && b.len() >= 2
        && a[1] == colon
        && b[1] == colon
        && crate::os::windows::path::fold_unit(a[0]) == crate::os::windows::path::fold_unit(b[0])
}

/// Physical DOS path of an open handle (`GetFinalPathNameByHandleW`; our own
/// name translation is bypassed because the caller holds the hook guard).
fn handle_dos_path(handle: HANDLE) -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: valid handle from the caller and a writable buffer.
        let n = unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, 0) }
            as usize;
        if n == 0 {
            return None;
        }
        // Too small: `n` is the size needed, including the NUL.
        if n < buf.len() {
            buf.truncate(n);
            break;
        }
        buf.resize(n + 1, 0);
    }
    // The result is a "verbatim" path: `\\?\C:\x` or `\\?\UNC\srv\x`.
    let unc = crate::os::windows::path::utf16(r"\\?\UNC\");
    let verbatim = crate::os::windows::path::utf16(r"\\?\");
    Some(if buf.starts_with(&unc) {
        let mut p = vec![SEP, SEP];
        p.extend_from_slice(&buf[unc.len()..]);
        p
    } else if buf.starts_with(&verbatim) {
        buf[verbatim.len()..].to_vec()
    } else {
        buf
    })
}

/// Move `src` to `dst` on another volume by copying, then delete the source
/// through the caller's handle (which has `DELETE` access, as every rename
/// handle must). Directories are copied recursively and emptied first.
fn emulate_move(handle: HANDLE, src: &[u16], dst: &[u16], replace: bool, is_dir: bool) -> NTSTATUS {
    use std::os::windows::ffi::OsStringExt;
    let path = |p: &[u16]| PathBuf::from(std::ffi::OsString::from_wide(p));
    let (src, dst) = (path(src), path(dst));
    if let Ok(m) = dst.symlink_metadata()
        && (is_dir || !replace || m.is_dir())
    {
        return STATUS_OBJECT_NAME_COLLISION;
    }
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let copied = if is_dir {
        copy_tree(&src, &dst).and_then(|()| empty_tree(&src))
    } else {
        copy_shared(&src, &dst)
    };
    if let Err(e) = copied {
        debug!("cross-volume move {} failed: {e}", src.display());
        return match e.kind() {
            std::io::ErrorKind::NotFound => STATUS_OBJECT_PATH_NOT_FOUND,
            std::io::ErrorKind::AlreadyExists => STATUS_OBJECT_NAME_COLLISION,
            _ => STATUS_ACCESS_DENIED,
        };
    }
    // FILE_DISPOSITION_INFORMATION { BOOLEAN DeleteFile }: the source is
    // deleted when the caller closes its handle, as after a real rename the
    // source name is gone.
    let delete: u8 = 1;
    let mut iosb: IO_STATUS_BLOCK = Default::default();
    // SAFETY: a one-byte information buffer; valid handle.
    let st = unsafe {
        (originals().nt_set_information_file)(
            handle,
            &mut iosb,
            (&delete as *const u8).cast(),
            1,
            FILE_DISPOSITION_INFORMATION_CLASS,
        )
    };
    debug!(
        "cross-volume move {} -> {}: {st:#x}",
        src.display(),
        dst.display()
    );
    st
}

/// Copy a file that the caller has open (share everything), keeping its
/// modification time.
fn copy_shared(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE: do not conflict
    // with the caller's own open handle.
    const SHARE_ALL: u32 = 0x7;
    let mut from = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARE_ALL)
        .open(src)?;
    let mut to = std::fs::File::create(dst)?;
    std::io::copy(&mut from, &mut to)?;
    if let Ok(t) = from.metadata().and_then(|m| m.modified()) {
        let _ = to.set_modified(t);
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_tree(&e.path(), &to)?;
        } else {
            copy_shared(&e.path(), &to)?;
        }
    }
    Ok(())
}

/// Delete everything inside `dir` (the directory itself is deleted through
/// the caller's handle).
fn empty_tree(dir: &Path) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        if e.file_type()?.is_dir() {
            std::fs::remove_dir_all(e.path())?;
        } else {
            std::fs::remove_file(e.path())?;
        }
    }
    Ok(())
}
