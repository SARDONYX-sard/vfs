// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/ntdll.cpp

//! Directory listings: `NtQueryDirectoryFile` / `NtQueryDirectoryFileEx`.
//!
//! A program lists a directory by opening it (`NtCreateFile`, see `open`) and
//! then calling `NtQueryDirectoryFile` on the handle repeatedly; each call
//! fills the caller's buffer with as many entries as fit and returns
//! `STATUS_NO_MORE_FILES` at the end. `FindFirstFileW` / `FindNextFileW` and
//! `std::fs::read_dir` are built on it.
//!
//! For directories of the snapshot, `open` registered the handle in
//! `Runtime::dirs`; here we answer from the merged listing of every mod
//! (`runtime::dir`) instead of the single physical directory.
//!
//! **Asynchronous calls.** The caller may ask to be notified instead of
//! waiting: by an event (signalled when done), an *APC* (a callback queued
//! to the calling thread, run the next time it waits "alertably") or an
//! *I/O completion port* (a queue that worker threads poll). We answer
//! from memory immediately; the event and APC can be served that way, a
//! completion port cannot (see [`can_complete_inline`]).

use std::ffi::c_void;

use crate::pal::windows::sys::nt::*;

use super::{originals, run};
use crate::pal::windows::compat::runtime::Runtime;
use crate::pal::windows::compat::runtime::dir::{self, Query};

#[allow(clippy::too_many_arguments)]
pub(super) unsafe extern "system" fn nt_query_directory_file(
    handle: HANDLE,
    event: HANDLE,
    apc: PIO_APC_ROUTINE,
    apc_ctx: *mut c_void,
    iosb: *mut IO_STATUS_BLOCK,
    info: *mut c_void,
    length: u32,
    class: u32,
    single: u8,
    file_name: *const UNICODE_STRING,
    restart: u8,
) -> NTSTATUS {
    let orig = originals().nt_query_directory_file;
    // SAFETY: forwarding.
    let fallback = || unsafe {
        orig(
            handle, event, apc, apc_ctx, iosb, info, length, class, single, file_name, restart,
        )
    };
    let q = Query {
        handle,
        event,
        iosb,
        buffer: info,
        length,
        class,
        single: single != 0,
        pattern: file_name,
        restart: restart != 0,
    };
    // SAFETY: the query holds the hooked call's arguments.
    run(fallback, |rt, _| unsafe {
        query_merged(rt, &q, apc, apc_ctx)
    })
}

/// Same as [`nt_query_directory_file`] with the booleans packed into
/// `flags` (`SL_*`). `SL_RETURN_ON_DISK_ENTRIES_ONLY` explicitly asks for the
/// physical entries only, so it is left to the original.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe extern "system" fn nt_query_directory_file_ex(
    handle: HANDLE,
    event: HANDLE,
    apc: PIO_APC_ROUTINE,
    apc_ctx: *mut c_void,
    iosb: *mut IO_STATUS_BLOCK,
    info: *mut c_void,
    length: u32,
    class: u32,
    flags: u32,
    file_name: *const UNICODE_STRING,
) -> NTSTATUS {
    let orig = originals()
        .nt_query_directory_file_ex
        .expect("hooked only if present");
    // SAFETY: forwarding.
    let fallback = || unsafe {
        orig(
            handle, event, apc, apc_ctx, iosb, info, length, class, flags, file_name,
        )
    };
    if flags & SL_RETURN_ON_DISK_ENTRIES_ONLY != 0 {
        return fallback();
    }
    let q = Query {
        handle,
        event,
        iosb,
        buffer: info,
        length,
        class,
        single: flags & SL_RETURN_SINGLE_ENTRY != 0,
        pattern: file_name,
        restart: flags & SL_RESTART_SCAN != 0,
    };
    // SAFETY: the query holds the hooked call's arguments.
    run(fallback, |rt, _| unsafe {
        query_merged(rt, &q, apc, apc_ctx)
    })
}

/// Answer a directory query from the merged listing. `None`: not a merged
/// directory, or a request we cannot complete ourselves.
///
/// # Safety
/// The pointers in `q` must be the hooked call's arguments.
unsafe fn query_merged(
    rt: &Runtime,
    q: &Query,
    apc: PIO_APC_ROUTINE,
    apc_ctx: *mut c_void,
) -> Option<NTSTATUS> {
    if !dir::supported_class(q.class) || !can_complete_inline(q.handle, apc, apc_ctx) {
        return None;
    }
    let d = rt.dirs.get(q.handle)?;
    // SAFETY: caller contract.
    let st = unsafe { dir::query(rt, &d, q) };
    queue_completion_apc(apc, apc_ctx, q.iosb, st);
    Some(st)
}

/// Can a directory query be answered synchronously from memory?
///
/// With an APC routine the result is delivered by queueing the APC. Without
/// one, a non-null APC context on an asynchronous handle means an I/O
/// completion port is waiting for a packet we cannot post: leave those to
/// the original function. A handle opened for synchronous I/O
/// (`FILE_SYNCHRONOUS_IO_*`, the common case) never uses a port.
fn can_complete_inline(handle: HANDLE, apc: PIO_APC_ROUTINE, apc_ctx: *mut c_void) -> bool {
    if apc.is_some() {
        return originals().nt_queue_apc_thread.is_some();
    }
    if apc_ctx.is_null() {
        return true;
    }
    let mut mode = 0u32;
    let mut iosb: IO_STATUS_BLOCK = Default::default();
    // SAFETY: valid out buffers of the requested size.
    let st = unsafe {
        (originals().nt_query_information_file)(
            handle,
            &mut iosb,
            (&mut mode as *mut u32).cast(),
            4,
            FILE_MODE_INFORMATION_CLASS,
        )
    };
    nt_success(st) && mode & (FILE_SYNCHRONOUS_IO_ALERT | FILE_SYNCHRONOUS_IO_NONALERT) != 0
}

/// Deliver the completion APC of an inline-completed directory query, like
/// the kernel's I/O manager does for every request that did not fail.
fn queue_completion_apc(
    apc: PIO_APC_ROUTINE,
    apc_ctx: *mut c_void,
    iosb: *mut IO_STATUS_BLOCK,
    st: NTSTATUS,
) {
    let (Some(apc), Some(queue)) = (apc, originals().nt_queue_apc_thread) else {
        return;
    };
    if nt_error(st) {
        return;
    }
    // GetCurrentThread() pseudo handle: a constant that means "this thread".
    let current_thread = -2isize as HANDLE;
    // SAFETY: the routine and its arguments are the caller's, delivered on
    // the calling thread exactly like a completed I/O request.
    unsafe { queue(current_thread, apc, apc_ctx, iosb, 0) };
}
