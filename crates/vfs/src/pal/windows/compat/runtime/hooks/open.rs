// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/ntdll.cpp

//! Opening files: `NtCreateFile` / `NtOpenFile`.
//!
//! They open (or create) a file or directory and return a handle. Win32
//! `CreateFileW`, `CreateDirectoryW`, `FindFirstFileW` and friends all end up
//! here.
//!
//! Decision order for a virtual path, newest information first:
//!
//! 1. **runtime changes** (files created / deleted / renamed while the VFS
//!    runs): an added path is redirected to its physical location, a removed
//!    one skips the snapshot;
//! 2. **snapshot** (MO2's links): a file is redirected to its mod; a directory
//!    is opened physically when it exists in the game directory, otherwise in
//!    its first mod, and gets a merged listing either way;
//! 3. **creates** of unknown paths go into the overwrite folder (create
//!    target);
//! 4. anything else is left to the original call.

use std::ffi::c_void;

use crate::overlay::NodeRef;
use crate::pal::windows::sys::nt::*;

use super::resolve::*;
use super::{originals, run};
use crate::pal::windows::compat::log::debug;
use crate::pal::windows::compat::runtime::changes::Resolved;
use crate::pal::windows::compat::runtime::{Runtime, Scratch, SnapView, dir};

/// One `NtCreateFile` / `NtOpenFile` call.
struct Open<'a> {
    oa: *const OBJECT_ATTRIBUTES,
    /// Where the original writes the new handle.
    handle_out: *mut HANDLE,
    /// `FILE_OPEN`, `FILE_CREATE`, ... (`NtOpenFile` is always `FILE_OPEN`).
    disposition: u32,
    /// Opened with `DELETE` access or `FILE_DELETE_ON_CLOSE`: closing the
    /// handle may delete the file.
    delete_intent: bool,
    /// `FILE_DIRECTORY_FILE`: the caller wants a directory.
    want_dir: bool,
    call: OpenCall<'a>,
}

impl Open<'_> {
    /// Call the original on the caller's own path.
    fn call_unchanged(&self) -> NTSTATUS {
        (self.call)(self.oa)
    }

    /// Call the original on the NT path `target` instead.
    fn call_redirected(&self, target: &[u16]) -> Option<NTSTATUS> {
        // SAFETY: `oa` is the hooked API's argument (see `open_impl`).
        unsafe { with_redirect(self.oa, target, self.call) }
    }

    /// The handle a successful call wrote.
    fn handle(&self) -> HANDLE {
        // SAFETY: only called after a successful open, which wrote it.
        unsafe { *self.handle_out }
    }

    /// Remember the handle a successful call opened through a redirect.
    fn track(&self, rt: &Runtime, virtual_path: &[u16], real_path: Vec<u16>, is_dir: bool) {
        // SAFETY: only called after a successful open.
        unsafe {
            track(
                rt,
                self.handle_out,
                virtual_path,
                real_path,
                is_dir,
                self.delete_intent,
            )
        };
    }
}

/// Shared implementation of `NtCreateFile` / `NtOpenFile`. `None`: not
/// virtualised, call the original unchanged.
///
/// # Safety
/// `op.oa` and `op.handle_out` must be the hooked API's arguments.
unsafe fn open_impl(rt: &Runtime, s: &mut Scratch, op: &Open<'_>) -> Option<NTSTATUS> {
    // SAFETY: caller contract.
    if !unsafe { resolve(rt, op.oa, s) } {
        return None;
    }
    let view = rt.view();
    let snap = view.snapshot();

    let removed = match rt.changes.resolve(&s.dos, &s.folded) {
        Some(Resolved::Source { path, is_dir }) => return open_changed(rt, s, op, path, is_dir),
        Some(Resolved::Removed) => true,
        None => false,
    };
    if !removed
        && let Some(snap) = &snap
        && let Some(node) = snap.lookup(&s.folded)
    {
        return if node.is_dir() {
            open_virtual_dir(rt, s, op, node, &view)
        } else {
            open_virtual_file(rt, s, op, node)
        };
    }
    if is_create_disposition(op.disposition)
        && let Some(snap) = &snap
        && create_redirect(snap, s, removed)
    {
        return open_created(rt, s, op);
    }
    None
}

/// The path was added at runtime: open its recorded physical location.
fn open_changed(
    rt: &Runtime,
    s: &mut Scratch,
    op: &Open<'_>,
    path: Vec<u16>,
    is_dir: bool,
) -> Option<NTSTATUS> {
    dos_to_nt_into(&path, &mut s.target);
    let st = op.call_redirected(&s.target)?;
    if nt_success(st) {
        op.track(rt, &s.dos, path, is_dir || op.want_dir);
    }
    Some(st)
}

/// A file of the snapshot: open the mod's copy.
fn open_virtual_file(
    rt: &Runtime,
    s: &mut Scratch,
    op: &Open<'_>,
    node: NodeRef<'_>,
) -> Option<NTSTATUS> {
    if !source_nt(node, &mut s.target) {
        return None;
    }
    debug!(
        "redirect {} -> {}",
        crate::os::windows::path::display(&s.dos),
        crate::os::windows::path::display(&s.target)
    );
    let st = op.call_redirected(&s.target)?;
    if nt_success(st) {
        op.track(rt, &s.dos, nt_to_dos(&s.target), false);
    }
    Some(st)
}

/// A directory of the snapshot. Open the physical directory if it exists,
/// else its first mod's copy (`virtual_only`), and register the handle for a
/// merged listing (`dir_query`).
fn open_virtual_dir(
    rt: &Runtime,
    s: &mut Scratch,
    op: &Open<'_>,
    node: NodeRef<'_>,
    view: &std::sync::Arc<SnapView>,
) -> Option<NTSTATUS> {
    // CreateDirectory on an existing virtual directory must collide, not
    // create a physical twin: pretend the physical open failed.
    let mut st = if op.disposition == FILE_CREATE && node.has_source() {
        STATUS_OBJECT_NAME_NOT_FOUND
    } else {
        op.call_unchanged()
    };
    let mut virtual_only = false;
    if is_not_found(st) && node.has_source() && source_nt(node, &mut s.target) {
        st = op.call_redirected(&s.target)?;
        virtual_only = true;
    }
    if !nt_success(st) {
        return Some(st);
    }
    rt.dirs.insert(
        op.handle(),
        &s.dos,
        &s.folded,
        node.index(),
        view.clone(),
        virtual_only,
    );
    if let Some(real) = dir_real_path(rt, s, op, virtual_only) {
        op.track(rt, &s.dos, real, true);
    }
    Some(st)
}

/// Where a just-opened virtual directory physically is, if tracking it as a
/// file handle is useful: its mod copy, the same name below a redirected
/// root handle (relative opens: `remove_dir_all` reopens each directory for
/// `DELETE` by an empty name relative to itself), or the virtual path itself
/// when the handle may delete it.
fn dir_real_path(rt: &Runtime, s: &Scratch, op: &Open<'_>, virtual_only: bool) -> Option<Vec<u16>> {
    if virtual_only {
        return Some(nt_to_dos(&s.target));
    }
    // SAFETY: `oa` is the hooked API's valid argument (see `open_impl`).
    let (root, name) = unsafe { ((*op.oa).RootDirectory, unicode_units((*op.oa).ObjectName)) };
    if !root.is_null()
        && let Some(t) = rt.files.get(root)
    {
        let mut p = Vec::new();
        dir::join_virtual(&t.real_path, name, &mut p);
        return Some(p);
    }
    op.delete_intent.then(|| s.dos.clone())
}

/// A create of a path the snapshot does not know: `create_redirect` chose a
/// physical location in `s.target`; create there and record the new path for
/// every process.
fn open_created(rt: &Runtime, s: &mut Scratch, op: &Open<'_>) -> Option<NTSTATUS> {
    let st = op.call_redirected(&s.target)?;
    if nt_success(st) {
        let real = nt_to_dos(&s.target);
        debug!(
            "created {} in {}",
            crate::os::windows::path::display(&s.dos),
            crate::os::windows::path::display(&real)
        );
        rt.record_change(&s.dos, Some(&real), op.want_dir);
        op.track(rt, &s.dos, real, op.want_dir);
    }
    Some(st)
}

#[allow(clippy::too_many_arguments)]
pub(super) unsafe extern "system" fn nt_create_file(
    file_handle: *mut HANDLE,
    desired_access: u32,
    oa: *const OBJECT_ATTRIBUTES,
    iosb: *mut IO_STATUS_BLOCK,
    allocation_size: *const i64,
    file_attributes: u32,
    share_access: u32,
    disposition: u32,
    options: u32,
    ea: *const c_void,
    ea_len: u32,
) -> NTSTATUS {
    let orig = originals().nt_create_file;
    let call = |a: *const OBJECT_ATTRIBUTES| {
        // SAFETY: forwarding the caller's arguments.
        unsafe {
            orig(
                file_handle,
                desired_access,
                a,
                iosb,
                allocation_size,
                file_attributes,
                share_access,
                disposition,
                options,
                ea,
                ea_len,
            )
        }
    };
    let op = Open {
        oa,
        handle_out: file_handle,
        disposition,
        delete_intent: desired_access & DELETE != 0 || options & FILE_DELETE_ON_CLOSE != 0,
        want_dir: options & FILE_DIRECTORY_FILE != 0,
        call: &call,
    };
    // SAFETY: `oa` / `file_handle` are the hooked call's arguments.
    run(|| call(oa), |rt, s| unsafe { open_impl(rt, s, &op) })
}

pub(super) unsafe extern "system" fn nt_open_file(
    file_handle: *mut HANDLE,
    desired_access: u32,
    oa: *const OBJECT_ATTRIBUTES,
    iosb: *mut IO_STATUS_BLOCK,
    share_access: u32,
    options: u32,
) -> NTSTATUS {
    let orig = originals().nt_open_file;
    // SAFETY: forwarding the caller's arguments.
    let call = |a: *const OBJECT_ATTRIBUTES| unsafe {
        orig(file_handle, desired_access, a, iosb, share_access, options)
    };
    let op = Open {
        oa,
        handle_out: file_handle,
        disposition: FILE_OPEN,
        delete_intent: desired_access & DELETE != 0 || options & FILE_DELETE_ON_CLOSE != 0,
        want_dir: options & FILE_DIRECTORY_FILE != 0,
        call: &call,
    };
    // SAFETY: `oa` / `file_handle` are the hooked call's arguments.
    run(|| call(oa), |rt, s| unsafe { open_impl(rt, s, &op) })
}
