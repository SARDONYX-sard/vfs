// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/ntdll.cpp

//! Handle bookkeeping: `NtClose` and `NtDuplicateObject`.
//!
//! The tables `Runtime::files` / `Runtime::dirs` map handle *values* to what
//! we know about them. Handle values are recycled: after `CloseHandle(h)`
//! the next open on any thread may return the same `h` for an unrelated
//! file. So an entry must leave the tables *before* the handle is closed,
//! and every copy of a tracked handle (`DuplicateHandle`) needs its own entry.
//!
//! **Deletes.** Windows deletes a file when the last handle carrying a
//! delete request is closed (`DeleteFileW` opens with `DELETE` access, sets
//! the "delete disposition" and closes). We cannot see the disposition
//! directly, so for handles opened with delete intent we check after the
//! close whether the physical file is gone, and if so remove the virtual
//! mapping for every process.

use crate::os::windows::path::{SEP, fold_into};
use crate::pal::windows::sys::nt::*;
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetProcessId};

use super::originals;
use super::resolve::{dos_to_nt_into, physically_exists};
use super::run;
use crate::pal::windows::compat::log::debug;
use crate::pal::windows::compat::runtime::changes::Resolved;
use crate::pal::windows::compat::runtime::dir::DirState;
use crate::pal::windows::compat::runtime::handles::{self, Tracked};
use crate::pal::windows::compat::runtime::{HookGuard, Runtime, Scratch};

pub(super) unsafe extern "system" fn nt_close(handle: HANDLE) -> NTSTATUS {
    let orig = originals().nt_close;
    let Some(rt) = crate::pal::windows::compat::runtime::get() else {
        // SAFETY: forwarding.
        return unsafe { orig(handle) };
    };
    rt.sync();
    // Forget the handle before it is closed (see the module docs).
    if !rt.dirs.is_empty() {
        rt.dirs.remove(handle);
    }
    let tracked = rt.files.take(handle);
    // SAFETY: forwarding.
    let st = unsafe { orig(handle) };
    if let Some(t) = tracked
        && t.delete_intent
        && nt_success(st)
    {
        run(
            || (),
            |rt, s| {
                after_delete_intent_close(rt, s, &t);
                Some(())
            },
        );
    }
    st
}

/// A handle that could delete its file was closed: if the file is gone,
/// drop its virtual mapping for every process.
fn after_delete_intent_close(rt: &Runtime, s: &mut Scratch, t: &Tracked) {
    dos_to_nt_into(&t.real_path, &mut s.target);
    if physically_exists(&s.target) {
        return;
    }
    if t.is_dir && dir_still_provided(rt, s, t) {
        return;
    }
    debug!(
        "deleted {}",
        crate::os::windows::path::display(&t.virtual_path)
    );
    rt.record_change(&t.virtual_path, None, t.is_dir);
}

/// Does another mod (or a runtime change) still put something into the
/// virtual directory `t`, whose physical copy was just deleted? Then the
/// virtual directory stays.
fn dir_still_provided(rt: &Runtime, s: &mut Scratch, t: &Tracked) -> bool {
    fold_into(&t.virtual_path, &mut s.folded);
    let view = rt.view();
    if let Some(snap) = view.snapshot()
        && let Some(node) = snap.lookup(&s.folded)
    {
        for c in node.children() {
            s.dos.clear();
            s.dos.extend_from_slice(&t.virtual_path);
            s.dos.push(SEP);
            s.dos.extend_from_slice(c.name());
            fold_into(&s.dos, &mut s.tmp);
            if rt.changes.resolve(&s.dos, &s.tmp) != Some(Resolved::Removed) {
                return true;
            }
        }
    }
    rt.changes.has_added_below(&s.folded)
}

/// Is `process` this process? `-1` is the `GetCurrentProcess()` pseudo
/// handle; a real handle may also point to ourselves.
fn is_current_process(process: HANDLE) -> bool {
    if process as isize == -1 {
        return true;
    }
    // SAFETY: trivial FFI; an invalid handle yields 0.
    unsafe { GetProcessId(process) == GetCurrentProcessId() }
}

/// `DuplicateHandle`: make a second handle to the same open file, possibly
/// in another process (`target_process`), possibly closing the source
/// (`DUPLICATE_CLOSE_SOURCE`).
///
/// A copy must behave like the original (virtual name, delete detection,
/// merged listing). Copies within this process get their own table entries;
/// a copy in another process is handed over through the delta log and that
/// process adopts it on its next hooked call. Copies pulled *out of* another
/// process (`source_process` not us) are not tracked: only the owner knows
/// about its handles.
pub(super) unsafe extern "system" fn nt_duplicate_object(
    source_process: HANDLE,
    source_handle: HANDLE,
    target_process: HANDLE,
    target_handle: *mut HANDLE,
    access: u32,
    attributes: u32,
    options: u32,
) -> NTSTATUS {
    let orig = originals().nt_duplicate_object;
    // SAFETY: forwarding.
    let call = || unsafe {
        orig(
            source_process,
            source_handle,
            target_process,
            target_handle,
            access,
            attributes,
            options,
        )
    };
    let Some(rt) = crate::pal::windows::compat::runtime::get() else {
        return call();
    };
    rt.sync();
    // Cheap pre-check: only handles we track matter.
    let tracked = rt.files.get(source_handle);
    let dir = rt.dirs.get(source_handle);
    if tracked.is_none() && dir.is_none() || !is_current_process(source_process) {
        return call();
    }
    if options & DUPLICATE_CLOSE_SOURCE != 0 {
        // The source handle is closed by this call: forget it first.
        rt.files.take(source_handle);
        rt.dirs.take(source_handle);
    }
    let st = call();
    if !nt_success(st) || target_handle.is_null() {
        return st;
    }
    // SAFETY: written by the successful call.
    let new = unsafe { *target_handle };
    let (file, dir) = (tracked.as_deref(), dir);
    if is_current_process(target_process) {
        track_duplicate(rt, new, file, dir, access, options);
    } else {
        // SAFETY: the caller's process handle, valid during its call.
        if let Some(target) = unsafe { handles::process_id(target_process) } {
            let _guard = HookGuard::enter();
            rt.grant_handle(target, new, file, dir.as_deref());
        }
    }
    st
}

/// Register `new`, a duplicate inside this process of a tracked handle.
fn track_duplicate(
    rt: &Runtime,
    new: HANDLE,
    file: Option<&Tracked>,
    dir: Option<std::sync::Arc<DirState>>,
    access: u32,
    options: u32,
) {
    if let Some(t) = file {
        // A duplicate may ask for different access than its source.
        let delete_intent = if options & DUPLICATE_SAME_ACCESS != 0 {
            t.delete_intent
        } else {
            access & DELETE != 0
        };
        rt.files.insert(
            new,
            Tracked {
                delete_intent,
                ..t.clone()
            },
        );
    }
    if let Some(d) = dir {
        // Both handles share one kernel file object and thus one
        // enumeration position.
        rt.dirs.insert_shared(new, d);
    }
}
