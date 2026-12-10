// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/tinjectlib/injectlib.cpp

//! Injection into a process that already runs (`usvfsCreateProcessHooked`
//! with a process handle only, as usvfs supports it).
//!
//! There is no freshly created main thread to hijack, so every thread of
//! the process is suspended, the oldest one (most likely the main thread) is
//! hijacked like a suspended child, and all of them are resumed.

use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::Threading::{
    GetThreadTimes, OpenThread, ResumeThread, SuspendThread, THREAD_ALL_ACCESS,
};

use super::{InjectError, api, inject_suspended};

/// Inject into an already running process: suspend all its threads, hijack
/// the oldest one, resume all (usvfs behaviour).
pub fn inject_running(
    process: BorrowedHandle<'_>,
    pid: u32,
    dll: &[u16],
    init_function: &str,
    user_data: &[u8],
) -> Result<(), InjectError> {
    let threads = suspend_threads(pid)?;
    let oldest = threads
        .iter()
        .filter(|t| t.suspended)
        .min_by_key(|t| t.created);
    let result = match oldest {
        Some(t) => inject_suspended(process, t.handle.as_handle(), dll, init_function, user_data),
        None => Err(InjectError::NoThread),
    };
    for t in &threads {
        if t.suspended {
            // SAFETY: an open thread handle we own.
            unsafe { ResumeThread(t.handle.as_raw_handle()) };
        }
    }
    result
}

/// A thread of the target, opened (closed on drop).
struct Thread {
    handle: OwnedHandle,
    /// `SuspendThread` succeeded and it was running before.
    suspended: bool,
    /// Creation time (FILETIME).
    created: u64,
}

/// Open and suspend every thread of process `pid`. A thread-list snapshot
/// (`CreateToolhelp32Snapshot`) is the documented way to enumerate them.
fn suspend_threads(pid: u32) -> Result<Vec<Thread>, InjectError> {
    // SAFETY: plain FFI; the snapshot handle is owned right away.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return Err(api("CreateToolhelp32Snapshot"));
    }
    // SAFETY: a fresh handle we own.
    let snap = unsafe { OwnedHandle::from_raw_handle(snap) };
    let raw_snap = snap.as_raw_handle();
    // SAFETY: THREADENTRY32 is POD.
    let mut te: THREADENTRY32 = unsafe { std::mem::zeroed() };
    te.dwSize = size_of::<THREADENTRY32>() as u32;
    let mut threads = Vec::new();
    // SAFETY: valid snapshot handle and entry buffer.
    let mut more = unsafe { Thread32First(raw_snap, &mut te) } != 0;
    while more {
        if te.th32OwnerProcessID == pid
            && let Some(t) = open_and_suspend(te.th32ThreadID)
        {
            threads.push(t);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(raw_snap, &mut te) } != 0;
    }
    Ok(threads)
}

fn open_and_suspend(tid: u32) -> Option<Thread> {
    // SAFETY: plain FFI.
    let raw = unsafe { OpenThread(THREAD_ALL_ACCESS, 0, tid) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: a fresh handle we own.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SuspendThread returns the previous suspend count: 0 means it was
    // running and is now suspended by us.
    // SAFETY: valid thread handle.
    let suspended = unsafe { SuspendThread(raw) } == 0;
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut c, mut e, mut k, mut u) = (zero, zero, zero, zero);
    // SAFETY: valid thread handle and out-buffers.
    unsafe { GetThreadTimes(raw, &mut c, &mut e, &mut k, &mut u) };
    Some(Thread {
        handle,
        suspended,
        created: (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime),
    })
}
