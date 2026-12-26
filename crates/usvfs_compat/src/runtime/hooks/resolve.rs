// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/ntdll.cpp

//! Path translation and redirect helpers shared by the detours.
//!
//! Three path forms appear here (all UTF-16):
//! * **NT** (`\??\C:\Games\Data\x.esp`): what ntdll functions receive and
//!   what we pass to the originals.
//! * **DOS** (`C:\Games\Data\x.esp`, `\\server\share\x`): how virtual and
//!   physical paths are stored (snapshot, runtime changes, tracked handles).
//! * **folded** DOS: upper-cased lookup key (Windows paths are
//!   case-insensitive), always the same length as its DOS form.

use vfs_core::{NodeRef, Snapshot};
use vfs_path::{NtKeyInput, SEP, eq_ci, fold_into, nt_to_key_input};
use vfs_win::nt::*;

use super::names::device_to_dos;
use super::originals;
use crate::runtime::changes::Resolved;
use crate::runtime::dir;
use crate::runtime::handles::Tracked;
use crate::runtime::{Runtime, Scratch};

/// Fill `s.dos` / `s.folded` with the virtual DOS path addressed by `oa`.
/// Returns false for anything we never virtualise (named pipes, devices,
/// relative names below untracked handles...).
///
/// # Safety
/// `oa` must be null or the `OBJECT_ATTRIBUTES` a hooked API received.
pub(super) unsafe fn resolve(rt: &Runtime, oa: *const OBJECT_ATTRIBUTES, s: &mut Scratch) -> bool {
    if oa.is_null() {
        return false;
    }
    // SAFETY: caller contract.
    let (root, name) = unsafe { ((*oa).RootDirectory, unicode_units((*oa).ObjectName)) };
    resolve_name(rt, root, name, s)
}

/// [`resolve`] for a `(RootDirectory, name)` pair.
///
/// With a root handle the name is relative to that directory, whose virtual
/// path we must know: a merged directory we opened, the process's current
/// directory, or a tracked redirected directory.
pub(super) fn resolve_name(rt: &Runtime, root: HANDLE, name: &[u16], s: &mut Scratch) -> bool {
    s.dos.clear();
    if !root.is_null() {
        if !rt.dirs.virtual_path_of(root, &mut s.dos) && !peb::current_dir_if(root, &mut s.dos) {
            match rt.files.get(root) {
                Some(t) if t.is_dir => s.dos.extend_from_slice(&t.virtual_path),
                _ => return false,
            }
        }
        dir::join_virtual(&[], name, &mut s.dos);
    } else {
        match nt_to_key_input(name) {
            Some(NtKeyInput::Dos(d)) => s.dos.extend_from_slice(d),
            Some(NtKeyInput::Unc(r)) => {
                s.dos.extend_from_slice(&[SEP, SEP]);
                s.dos.extend_from_slice(r);
            }
            None => {
                if !device_to_dos(name, &mut s.dos) {
                    return false;
                }
            }
        }
    }
    while s.dos.len() > 2 && s.dos.last() == Some(&SEP) {
        s.dos.pop();
    }
    fold_into(&s.dos, &mut s.folded);
    true
}

/// Write the NT path of a snapshot node's physical source into `out`.
pub(super) fn source_nt(node: NodeRef<'_>, out: &mut Vec<u16>) -> bool {
    out.clear();
    node.write_source_nt(out)
}

/// The physical path of the file at the full DOS path `path`, if the VFS puts
/// it somewhere else.
pub(super) fn real_file(rt: &Runtime, path: &[u16], s: &mut Scratch) -> Option<Vec<u16>> {
    if !resolve_name(rt, std::ptr::null_mut(), &vfs_path::dos_to_nt(path), s) {
        return None;
    }
    match rt.changes.resolve(&s.dos, &s.folded) {
        Some(Resolved::Source { path, .. }) => return Some(path),
        Some(Resolved::Removed) => return None,
        None => {}
    }
    let view = rt.view();
    let node = view.snapshot()?.lookup(&s.folded)?;
    let mut real = Vec::new();
    (!node.is_dir() && node.write_source_dos(&mut real)).then_some(real)
}

pub(super) fn dos_to_nt_into(dos: &[u16], out: &mut Vec<u16>) {
    out.clear();
    out.extend_from_slice(&vfs_path::dos_to_nt(dos));
}

/// `\??\C:\x` / `\??\UNC\srv\x` -> `C:\x` / `\\srv\x`.
pub(super) fn nt_to_dos(nt: &[u16]) -> Vec<u16> {
    let mut tail = nt.get(4..).unwrap_or_default().to_vec();
    let unc: Vec<u16> = "UNC\\".encode_utf16().collect();
    if tail.starts_with(&unc) {
        tail.splice(0..4, [SEP, SEP]);
    }
    tail
}

/// Remember a handle opened through a redirect, so later calls on the
/// handle (name queries, renames, close) know its virtual identity.
///
/// # Safety
/// `handle_out` must be null or point to the handle a successful open wrote.
pub(super) unsafe fn track(
    rt: &Runtime,
    handle_out: *mut HANDLE,
    virtual_path: &[u16],
    real_path: Vec<u16>,
    is_dir: bool,
    delete_intent: bool,
) {
    if handle_out.is_null() {
        return;
    }
    // SAFETY: caller contract.
    let h = unsafe { *handle_out };
    rt.files.insert(
        h,
        Tracked {
            virtual_path: virtual_path.to_vec(),
            real_path,
            is_dir,
            delete_intent,
        },
    );
}

/// Call `f` with a copy of `oa` whose name is the NT path `target` (and no
/// root directory). Everything else the caller asked for (case sensitivity,
/// security descriptor...) is kept. `None` if `target` is too long for a
/// `UNICODE_STRING`.
///
/// # Safety
/// `oa` must be the valid `OBJECT_ATTRIBUTES` a hooked API received.
pub(super) unsafe fn with_redirect<R>(
    oa: *const OBJECT_ATTRIBUTES,
    target: &[u16],
    f: impl FnOnce(*const OBJECT_ATTRIBUTES) -> R,
) -> Option<R> {
    let name = UnicodeStr::new(target)?;
    // SAFETY: caller contract; the redirected copy lives only for this call.
    let attrs = unsafe { ObjectAttributes::redirect(oa, &name) };
    Some(f(attrs.as_ptr()))
}

/// Is `root` a directory handle that the VFS opened somewhere else (in a mod)?
pub(super) fn is_redirected_root(rt: &Runtime, root: HANDLE) -> bool {
    !root.is_null()
        && rt
            .files
            .get(root)
            .is_some_and(|t| !eq_ci(&t.real_path, &t.virtual_path))
}

/// Call the original for the path the program asked for, past the overlay.
///
/// The caller's own arguments say that, except relative to a redirected
/// directory handle: they would then name the mod's file, also one that was
/// deleted from the overlay and only the mod still has. `virtual_path` is the
/// resolved path (`s.dos`).
///
/// # Safety
/// `oa` must be the valid `OBJECT_ATTRIBUTES` a hooked API received.
pub(super) unsafe fn call_past_overlay(
    rt: &Runtime,
    virtual_path: &[u16],
    oa: *const OBJECT_ATTRIBUTES,
    call: OpenCall<'_>,
) -> NTSTATUS {
    // SAFETY: caller contract.
    let root = unsafe { (*oa).RootDirectory };
    if is_redirected_root(rt, root) {
        let target = vfs_path::dos_to_nt(virtual_path);
        // SAFETY: caller contract.
        if let Some(st) = unsafe { with_redirect(oa, &target, call) } {
            return st;
        }
    }
    call(oa)
}

/// `CreateDisposition` values of `NtCreateFile` that may create a file
/// (as opposed to `FILE_OPEN` / `FILE_OVERWRITE`, which need an existing one).
pub(super) fn is_create_disposition(d: u32) -> bool {
    matches!(
        d,
        FILE_SUPERSEDE | FILE_CREATE | FILE_OPEN_IF | FILE_OVERWRITE_IF
    )
}

pub(super) fn is_not_found(s: NTSTATUS) -> bool {
    s == STATUS_OBJECT_NAME_NOT_FOUND || s == STATUS_OBJECT_PATH_NOT_FOUND
}

/// The answer `st` of the original call for `s.dos`, which the VFS does not
/// know. In a directory that only a mod has, the file system misses the
/// directory (`ERROR_PATH_NOT_FOUND`), the program just the file
/// (`ERROR_FILE_NOT_FOUND`).
pub(super) fn missing_status(rt: &Runtime, s: &Scratch, st: NTSTATUS) -> NTSTATUS {
    if st != STATUS_OBJECT_PATH_NOT_FOUND {
        return st;
    }
    let Some(end) = s.folded.iter().rposition(|&u| u == SEP) else {
        return st;
    };
    let is_dir = match rt.changes.resolve(&s.dos[..end], &s.folded[..end]) {
        Some(Resolved::Source { path, .. }) => vfs_win::fs::dir_metadata(&path).is_some(),
        Some(Resolved::Removed) => false,
        None => rt
            .view()
            .snapshot()
            .and_then(|snap| snap.lookup(&s.folded[..end]).map(|node| node.is_dir()))
            .unwrap_or(false),
    };
    if is_dir {
        STATUS_OBJECT_NAME_NOT_FOUND
    } else {
        st
    }
}

/// Does the NT path `nt` exist physically? Asks the original
/// `NtQueryAttributesFile`, so the overlay is not consulted.
pub(super) fn physically_exists(nt: &[u16]) -> bool {
    let Some(name) = UnicodeStr::new(nt) else {
        return false;
    };
    let attrs = ObjectAttributes::new(&name);
    let mut info: FILE_BASIC_INFORMATION = Default::default();
    // SAFETY: valid attributes and out buffer.
    let st = unsafe { (originals().nt_query_attributes_file)(attrs.as_ptr(), &mut info) };
    nt_success(st)
}

/// Pick the physical location for a file created at the virtual path in
/// `s.dos` that the snapshot does not know, and leave its NT path in
/// `s.target`. Creates the parent directories there.
///
/// `exclude_self`: the path itself is in the snapshot but its mapping was
/// removed at runtime, so the search starts at its parent.
pub(super) fn create_redirect(snap: &Snapshot<'_>, s: &mut Scratch, exclude_self: bool) -> bool {
    let Some((base, base_len)) = create_base(snap, s, exclude_self) else {
        return false;
    };
    // Physical base + the part of the virtual path below the base.
    let mut target_dos = Vec::new();
    if !base.write_source_dos(&mut target_dos) {
        return false;
    }
    target_dos.extend_from_slice(&s.dos[base_len..]);
    if let Some(p) = target_dos.iter().rposition(|&u| u == SEP) {
        use std::os::windows::ffi::OsStringExt;
        let parent = std::ffi::OsString::from_wide(&target_dos[..p]);
        let _ = std::fs::create_dir_all(parent);
    }
    dos_to_nt_into(&target_dos, &mut s.target);
    true
}

/// The virtual directory whose physical source receives a new file below
/// `s.dos`, with the length of its virtual path (a prefix of `s.dos`):
///
/// * the nearest create-target directory (MO2's overwrite folder), or
/// * the deepest existing virtual directory when it exists only virtually
///   (its physical twin is missing, so the new file goes into its source).
///
/// `None` when the path exists physically or should not be redirected.
fn create_base<'a>(
    snap: &Snapshot<'a>,
    s: &mut Scratch,
    exclude_self: bool,
) -> Option<(NodeRef<'a>, usize)> {
    let key_end = if exclude_self {
        s.folded.iter().rposition(|&u| u == SEP)?
    } else {
        s.folded.len()
    };
    let (node, end) = snap.deepest(&s.folded[..key_end])?;
    if !node.is_dir() || end >= s.folded.len() {
        return None;
    }
    // A physically existing path is never redirected.
    dos_to_nt_into(&s.dos, &mut s.tmp);
    if physically_exists(&s.tmp) {
        return None;
    }
    if let Some(ct) = node.create_target() {
        let mut vp = Vec::new();
        ct.write_virtual_path(&mut vp);
        return Some((ct, vp.len()));
    }
    if !node.has_source() {
        return None;
    }
    dos_to_nt_into(&s.dos[..end], &mut s.tmp);
    (!physically_exists(&s.tmp)).then_some((node, end))
}

/// "Call the original function, with these `OBJECT_ATTRIBUTES`": how a
/// detour hands its original call (every other argument already bound) to a
/// shared implementation, which may pass redirected attributes.
pub(super) type OpenCall<'a> = &'a dyn Fn(*const OBJECT_ATTRIBUTES) -> NTSTATUS;
