// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/kernel32.cpp
// - src/usvfs_dll/hooks/file_information_utils.h

//! Renames and hard links: `NtSetInformationFile` with
//! `FileRenameInformation(Ex)` / `FileLinkInformation(Ex)`.
//!
//! `MoveFileExW` / `std::fs::rename` open the source (that open is already
//! redirected by `open`) and then call `NtSetInformationFile` on the handle
//! with a buffer naming the destination. We translate the destination like
//! a create (it may need to land in a mod or the overwrite folder), let the
//! kernel move the file, and record the new virtual location for every
//! process. Every other information class passes through untouched.
//!
//! The buffer (`FILE_RENAME_INFORMATION`, same layout for links):
//!
//! ```text
//! flags / ReplaceIfExists  u32 (the old form uses its first byte as a BOOLEAN)
//! RootDirectory            HANDLE (destination relative to this directory)
//! FileNameLength           u32, in bytes
//! FileName                 [u16], not NUL-terminated
//! ```

use std::ffi::c_void;
use std::sync::Arc;

use vfs_path::{SEP, eq_ci, fold_into};
use vfs_win::nt::rename_info::{NAME, NAME_LENGTH, ROOT};
use vfs_win::nt::*;

use super::copy_on_write::{self, Copy};
use super::cross_volume::move_across_volumes;
use super::resolve::*;
use super::{originals, run};
use crate::log::debug;
use crate::runtime::changes::Resolved;
use crate::runtime::handles::Tracked;
use crate::runtime::{Runtime, Scratch};

/// "Call the original with this information buffer and length."
type SetCall<'a> = &'a dyn Fn(*const c_void, u32) -> NTSTATUS;

pub(super) unsafe extern "system" fn nt_set_information_file(
    handle: HANDLE,
    iosb: *mut IO_STATUS_BLOCK,
    info: *const c_void,
    length: u32,
    class: u32,
) -> NTSTATUS {
    let orig = originals().nt_set_information_file;
    // SAFETY: forwarding (possibly with a rewritten information buffer).
    let call = |buf: *const c_void, len: u32| unsafe { orig(handle, iosb, buf, len, class) };
    if !matches!(
        class,
        FILE_RENAME_INFORMATION_CLASS
            | FILE_RENAME_INFORMATION_EX_CLASS
            | FILE_LINK_INFORMATION_CLASS
            | FILE_LINK_INFORMATION_EX_CLASS
    ) || info.is_null()
        || (length as usize) < NAME
    {
        return call(info, length);
    }
    run(
        || call(info, length),
        // SAFETY: `info` is the caller's buffer of `length` bytes.
        |rt, s| unsafe { rename_impl(rt, s, handle, info, length, class, &call) },
    )
}

/// The decoded destination buffer.
struct Request {
    root: HANDLE,
    name: Vec<u16>,
    replace_if_exists: bool,
    /// A hard link: the source keeps its name.
    is_link: bool,
}

impl Request {
    /// # Safety
    /// `info` must be readable for `length >= NAME` bytes.
    unsafe fn read(info: *const c_void, length: u32, class: u32) -> Option<Request> {
        let p = info.cast::<u8>();
        // SAFETY: caller contract; the header lies below `NAME <= length`.
        let (flags, root, name_bytes) = unsafe {
            (
                std::ptr::read_unaligned(p.cast::<u32>()),
                std::ptr::read_unaligned(p.add(ROOT).cast::<HANDLE>()),
                std::ptr::read_unaligned(p.add(NAME_LENGTH).cast::<u32>()) as usize,
            )
        };
        if NAME + name_bytes > length as usize {
            return None;
        }
        let mut name = vec![0u16; name_bytes / 2];
        // SAFETY: the name lies inside the caller's buffer (checked above).
        unsafe {
            std::ptr::copy_nonoverlapping(
                p.add(NAME),
                name.as_mut_ptr().cast::<u8>(),
                name.len() * 2,
            )
        };
        let ex = matches!(
            class,
            FILE_RENAME_INFORMATION_EX_CLASS | FILE_LINK_INFORMATION_EX_CLASS
        );
        Some(Request {
            root,
            name,
            replace_if_exists: if ex {
                flags & FILE_RENAME_REPLACE_IF_EXISTS != 0
            } else {
                flags as u8 != 0
            },
            is_link: matches!(
                class,
                FILE_LINK_INFORMATION_CLASS | FILE_LINK_INFORMATION_EX_CLASS
            ),
        })
    }
}

/// A copy of the caller's buffer naming the NT path `target` (absolute, so
/// `RootDirectory` is cleared). Returns the buffer (8-aligned) and its length.
///
/// # Safety
/// `info` must be readable for `NAME` bytes.
unsafe fn redirected_buffer(info: *const c_void, target: &[u16]) -> (Vec<u64>, u32) {
    let total = NAME + 2 * target.len();
    let mut buf = vec![0u64; total.div_ceil(8)];
    let b = buf.as_mut_ptr().cast::<u8>();
    // SAFETY: `buf` holds `total` bytes; the flags word comes from the
    // caller's header (caller contract), then RootDirectory, the length and
    // the new name are written.
    unsafe {
        std::ptr::copy_nonoverlapping(info.cast::<u8>(), b, ROOT);
        std::ptr::write_unaligned(b.add(ROOT).cast::<HANDLE>(), std::ptr::null_mut());
        std::ptr::write_unaligned(b.add(NAME_LENGTH).cast::<u32>(), (2 * target.len()) as u32);
        std::ptr::copy_nonoverlapping(target.as_ptr().cast::<u8>(), b.add(NAME), 2 * target.len());
    }
    (buf, total as u32)
}

/// Rename / hard link: translate the destination like a create, then move
/// the virtual mappings. `None`: neither side is virtual.
///
/// # Safety
/// `info` must be readable for `length` bytes (>= `NAME`).
unsafe fn rename_impl(
    rt: &Runtime,
    s: &mut Scratch,
    handle: HANDLE,
    info: *const c_void,
    length: u32,
    class: u32,
    call: SetCall<'_>,
) -> Option<NTSTATUS> {
    // SAFETY: caller contract.
    let req = unsafe { Request::read(info, length, class) }?;
    let src = rt.files.get(handle);
    if !virtual_destination(rt, s, &req, src.as_deref()) {
        return None;
    }
    if !req.is_link
        && let Some(src) = &src
        && eq_ci(&src.virtual_path, &s.dos)
    {
        // The same name, maybe in another case: rename it where it is, the
        // mappings stay.
        let mut real = src.real_path.clone();
        let parent = |path: &[u16]| path.iter().rposition(|&u| u == SEP);
        real.truncate(parent(&real)?);
        real.extend_from_slice(&s.dos[parent(&s.dos)?..]);
        dos_to_nt_into(&real, &mut s.target);
        // SAFETY: caller contract.
        let (buf, len) = unsafe { redirected_buffer(info, &s.target) };
        return Some(call(buf.as_ptr().cast(), len));
    }
    if let Some(src) = &src {
        if req.is_link && is_protected(rt, src) {
            // Writes to the new name would change the mod's file. Programs know
            // this answer from two drives, and copy the file instead.
            return Some(STATUS_NOT_SAME_DEVICE);
        }
        if !req.is_link
            && src.is_dir
            && let Err(e) = copy_on_write::fill_renamed_dir(rt, src)
        {
            return Some(copy_on_write::status(&e));
        }
    }
    let redirected = physical_destination(rt, s, req.replace_if_exists);
    if !redirected && src.is_none() {
        return None;
    }

    let mut st = if redirected {
        // SAFETY: caller contract.
        let (buf, len) = unsafe { redirected_buffer(info, &s.target) };
        call(buf.as_ptr().cast(), len)
    } else if is_redirected_root(rt, req.root) {
        // Relative to that handle the name is in the mod, not where the
        // program means it.
        dos_to_nt_into(&s.dos, &mut s.target);
        // SAFETY: caller contract.
        let (buf, len) = unsafe { redirected_buffer(info, &s.target) };
        call(buf.as_ptr().cast(), len)
    } else {
        call(info, length)
    };
    let dest = Destination {
        real_path: if redirected {
            nt_to_dos(&s.target)
        } else {
            s.dos.clone()
        },
        virtual_path: s.dos.clone(),
        redirected,
    };

    // The virtual paths share a volume but the physical ones do not.
    let mut emulated = false;
    if st == STATUS_NOT_SAME_DEVICE
        && !req.is_link
        && let Some(moved) = move_across_volumes(
            handle,
            src.as_deref(),
            &dest.virtual_path,
            &dest.real_path,
            req.replace_if_exists,
        )
    {
        st = moved;
        emulated = true;
    }
    if nt_success(st) {
        record_rename(rt, handle, src, dest, req.is_link, emulated);
    }
    Some(st)
}

/// Fill `s.dos` / `s.folded` with the virtual destination path. A plain new
/// name (no separator, no root) stays in the source's directory.
fn virtual_destination(
    rt: &Runtime,
    s: &mut Scratch,
    req: &Request,
    src: Option<&Tracked>,
) -> bool {
    if !req.root.is_null() || req.name.first() == Some(&SEP) {
        return resolve_name(rt, req.root, &req.name, s);
    }
    if req.name.contains(&SEP) {
        return false;
    }
    let Some(src) = src else {
        return false;
    };
    let Some(parent) = src.virtual_path.iter().rposition(|&u| u == SEP) else {
        return false;
    };
    s.dos.clear();
    s.dos.extend_from_slice(&src.virtual_path[..parent]);
    s.dos.push(SEP);
    s.dos.extend_from_slice(&req.name);
    fold_into(&s.dos, &mut s.folded);
    true
}

/// Where the destination `s.dos` physically goes; leaves its NT path in
/// `s.target`. False: use the caller's destination unchanged.
fn physical_destination(rt: &Runtime, s: &mut Scratch, replace: bool) -> bool {
    let view = rt.view();
    let snap = view.snapshot();
    match rt.changes.resolve(&s.dos, &s.folded) {
        Some(Resolved::Source { path, .. }) => {
            dos_to_nt_into(&path, &mut s.target);
            true
        }
        Some(Resolved::Removed) => snap.is_some_and(|sn| create_redirect(&sn, s, true)),
        None => match snap {
            Some(sn) => match sn.lookup(&s.folded) {
                Some(node) if node.is_dir() => false,
                Some(node) => match Copy::of(node) {
                    // The new file covers the mod's one. Without `replace` the
                    // call must fail, which it does on the mod's file.
                    Some(copy) if replace && copy.create_parent().is_ok() => {
                        dos_to_nt_into(&copy.target, &mut s.target);
                        true
                    }
                    // Replacing a mod file: overwrite it in place.
                    _ => source_nt(node, &mut s.target),
                },
                None => create_redirect(&sn, s, false),
            },
            None => false,
        },
    }
}

/// Is `file` open where a mod has it, below a create target that copies on
/// write?
fn is_protected(rt: &Runtime, file: &Tracked) -> bool {
    let view = rt.view();
    let node = view
        .snapshot()
        .and_then(|snap| snap.lookup(&vfs_path::fold(&file.virtual_path)));
    node.and_then(Copy::of)
        .is_some_and(|copy| !eq_ci(&copy.target, &file.real_path))
}

struct Destination {
    virtual_path: Vec<u16>,
    real_path: Vec<u16>,
    /// The physical destination differs from the virtual one.
    redirected: bool,
}

/// After a successful rename / link: move the virtual mappings and keep the
/// handle's tracking in step with its new name.
fn record_rename(
    rt: &Runtime,
    handle: HANDLE,
    src: Option<Arc<Tracked>>,
    dest: Destination,
    is_link: bool,
    emulated: bool,
) {
    let is_dir = match &src {
        Some(t) => t.is_dir,
        None => vfs_win::fs::dir_metadata(&dest.real_path).is_some(),
    };
    debug!(
        "{} {} -> {} ({})",
        if is_link { "link" } else { "rename" },
        src.as_ref()
            .map(|t| vfs_path::display(&t.virtual_path))
            .unwrap_or_default(),
        vfs_path::display(&dest.virtual_path),
        vfs_path::display(&dest.real_path)
    );
    if !is_link && let Some(t) = &src {
        rt.record_change(&t.virtual_path, None, t.is_dir);
    }
    if dest.redirected {
        rt.record_change(&dest.virtual_path, Some(&dest.real_path), is_dir);
    }
    // A link leaves the handle on the source; an emulated move deletes the
    // source through the handle, which then names nothing useful.
    if is_link || emulated {
        return;
    }
    let moved = Tracked {
        virtual_path: dest.virtual_path,
        real_path: dest.real_path,
        is_dir,
        delete_intent: src.as_ref().is_some_and(|t| t.delete_intent),
    };
    if src.is_some() {
        rt.files.update(handle, moved);
    } else {
        rt.files.insert(handle, moved);
    }
}
