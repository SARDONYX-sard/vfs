// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/ntdll.cpp

//! Paging through a merged listing: one `NtQueryDirectoryFile` call.
//!
//! The caller's buffer receives a chain of entries: each starts on an
//! 8-byte boundary and its first field, `NextEntryOffset`, is the distance
//! to the next one (0 for the last). Status codes follow the file system:
//! `STATUS_NO_SUCH_FILE` when the filter matches nothing at all,
//! `STATUS_NO_MORE_FILES` at the end of a listing that returned entries,
//! `STATUS_BUFFER_OVERFLOW` when not even one entry fits.

use crate::os::windows::path::fold;
use crate::os::windows::path::wildcard::Pattern;
use crate::pal::windows::sys::nt::*;
use windows_sys::Win32::System::Threading::SetEvent;

use super::layout::{entry_size, write_entry};
use super::listing::build_entries;
use super::{DirState, Enumeration, Query};
use crate::pal::windows::compat::runtime::Runtime;

/// Answer a directory query on a tracked handle.
///
/// # Safety
/// The query pointers come straight from the hooked API and must satisfy its
/// contract (`iosb` and `buffer` writable, `pattern` null or valid).
pub unsafe fn query(rt: &Runtime, dir: &DirState, q: &Query) -> NTSTATUS {
    let mut guard = dir.enumeration.lock();
    // SAFETY: caller contract.
    let pattern = unsafe { unicode_units(q.pattern) };
    if guard.is_none() || q.restart {
        // A restart rebuilds the listing: entries may have been created or
        // deleted since (`remove_dir_all` re-enumerates after deleting).
        // SAFETY: `q.handle` is the tracked directory handle being queried.
        let entries = match unsafe { build_entries(rt, dir, q.handle) } {
            Ok(e) => e,
            // SAFETY: caller contract.
            Err(status) => return unsafe { complete(q, status, 0) },
        };
        let first = guard.is_none();
        let old = guard.take().map(|e| e.pattern);
        *guard = Some(Enumeration {
            entries,
            pos: 0,
            pattern: choose_pattern(pattern, first, old),
            returned_any: false,
        });
    }
    let en = guard.as_mut().expect("initialised above");
    // SAFETY: caller contract.
    let (status, used) = unsafe { fill_buffer(en, q) };
    // SAFETY: caller contract.
    unsafe { complete(q, status, used) }
}

/// The filter of a (re)started listing: the new one if given; on a restart
/// without one, the previous filter; else "everything".
fn choose_pattern(given: &[u16], first: bool, old: Option<Pattern>) -> Pattern {
    match old {
        Some(p) if given.is_empty() && !first => p,
        _ => Pattern::new(&fold(given)),
    }
}

/// Copy the next matching entries into the caller's buffer. Returns the
/// status and the number of bytes written.
///
/// # Safety
/// `q.buffer` must be writable for `q.length` bytes.
unsafe fn fill_buffer(en: &mut Enumeration, q: &Query) -> (NTSTATUS, usize) {
    let buf = q.buffer.cast::<u8>();
    let cap = q.length as usize;
    let mut used = 0usize;
    // Start of the previously written entry, whose NextEntryOffset is
    // patched when another one follows.
    let mut prev: Option<usize> = None;
    while en.pos < en.entries.len() {
        let e = &en.entries[en.pos];
        if !en.pattern.matches(&e.folded) {
            en.pos += 1;
            continue;
        }
        let offset = (used + 7) & !7;
        let size = entry_size(q.class, e.name.len());
        if offset + size > cap {
            if prev.is_none() {
                return (STATUS_BUFFER_OVERFLOW, 0);
            }
            break;
        }
        // SAFETY: offset + size <= cap, the caller's buffer size.
        unsafe { write_entry(q.class, buf.add(offset), e) };
        if let Some(p) = prev {
            // SAFETY: p is the start of the previously written entry.
            unsafe { std::ptr::write_unaligned(buf.add(p).cast::<u32>(), (offset - p) as u32) };
        }
        prev = Some(offset);
        used = offset + size;
        en.pos += 1;
        if q.single {
            break;
        }
    }
    if prev.is_none() {
        let status = if en.returned_any {
            STATUS_NO_MORE_FILES
        } else {
            STATUS_NO_SUCH_FILE
        };
        return (status, 0);
    }
    en.returned_any = true;
    (STATUS_SUCCESS, used)
}

/// Report the result like the I/O manager: status block, then event.
///
/// # Safety
/// `q.iosb` null or writable; `q.event` null or an event handle.
unsafe fn complete(q: &Query, status: NTSTATUS, info: usize) -> NTSTATUS {
    // SAFETY: caller contract.
    unsafe {
        if !q.iosb.is_null() {
            (*q.iosb).Anonymous.Status = status;
            (*q.iosb).Information = info;
        }
        if !q.event.is_null() {
            SetEvent(q.event);
        }
    }
    status
}
