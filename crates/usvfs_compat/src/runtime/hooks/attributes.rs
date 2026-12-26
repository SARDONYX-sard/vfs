// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hooks/ntdll.cpp

//! Attributes by name: `NtQueryAttributesFile`,
//! `NtQueryFullAttributesFile` and `NtQueryInformationByName`.
//!
//! They read attributes (size, times, the directory flag) of a path without
//! returning a handle; `GetFileAttributesW` and `std::fs::metadata` use them.
//! Only the path needs translating, with the same decision order as an open
//! (see `open`), minus handles and creates.

use std::ffi::c_void;

use vfs_win::nt::*;

use super::resolve::*;
use super::{originals, run};
use crate::runtime::changes::Resolved;
use crate::runtime::{Runtime, Scratch};

/// Shared implementation of the by-name attribute queries: the same
/// decision order as an open, without handles or creates.
///
/// # Safety
/// `oa` must be the hooked API's argument.
unsafe fn query_by_name_impl(
    rt: &Runtime,
    s: &mut Scratch,
    oa: *const OBJECT_ATTRIBUTES,
    call: OpenCall<'_>,
) -> Option<NTSTATUS> {
    // SAFETY: caller contract.
    if !unsafe { resolve(rt, oa, s) } {
        return None;
    }
    // SAFETY: caller contract for `oa`.
    let past_overlay = |s: &Scratch| unsafe { call_past_overlay(rt, &s.dos, oa, call) };
    let view = rt.view();
    match rt.changes.resolve(&s.dos, &s.folded) {
        Some(Resolved::Source { path, .. }) => {
            dos_to_nt_into(&path, &mut s.target);
            // SAFETY: caller contract for `oa`.
            return unsafe { with_redirect(oa, &s.target, call) };
        }
        Some(Resolved::Removed) => return Some(missing_status(rt, s, past_overlay(s))),
        None => {}
    }
    let Some(node) = view.snapshot()?.lookup(&s.folded) else {
        return Some(missing_status(rt, s, past_overlay(s)));
    };
    if !node.is_dir() {
        return if source_nt(node, &mut s.target) {
            // SAFETY: caller contract for `oa`.
            unsafe { with_redirect(oa, &s.target, call) }
        } else {
            None
        };
    }
    // Directory: the physical one if it exists, else its mod copy.
    let st = past_overlay(s);
    if is_not_found(st) && source_nt(node, &mut s.target) {
        // SAFETY: caller contract for `oa`.
        return unsafe { with_redirect(oa, &s.target, call) };
    }
    Some(st)
}

pub(super) unsafe extern "system" fn nt_query_attributes_file(
    oa: *const OBJECT_ATTRIBUTES,
    info: *mut FILE_BASIC_INFORMATION,
) -> NTSTATUS {
    let orig = originals().nt_query_attributes_file;
    // SAFETY: forwarding.
    let call = |a: *const OBJECT_ATTRIBUTES| unsafe { orig(a, info) };
    // SAFETY: `oa` is the hooked call's argument.
    run(
        || call(oa),
        |rt, s| unsafe { query_by_name_impl(rt, s, oa, &call) },
    )
}

pub(super) unsafe extern "system" fn nt_query_full_attributes_file(
    oa: *const OBJECT_ATTRIBUTES,
    info: *mut FILE_NETWORK_OPEN_INFORMATION,
) -> NTSTATUS {
    let orig = originals().nt_query_full_attributes_file;
    // SAFETY: forwarding.
    let call = |a: *const OBJECT_ATTRIBUTES| unsafe { orig(a, info) };
    // SAFETY: `oa` is the hooked call's argument.
    run(
        || call(oa),
        |rt, s| unsafe { query_by_name_impl(rt, s, oa, &call) },
    )
}

pub(super) unsafe extern "system" fn nt_query_information_by_name(
    oa: *const OBJECT_ATTRIBUTES,
    iosb: *mut IO_STATUS_BLOCK,
    info: *mut c_void,
    length: u32,
    class: u32,
) -> NTSTATUS {
    let orig = originals()
        .nt_query_information_by_name
        .expect("hooked only if present");
    // SAFETY: forwarding.
    let call = |a: *const OBJECT_ATTRIBUTES| unsafe { orig(a, iosb, info, length, class) };
    // SAFETY: `oa` is the hooked call's argument.
    run(
        || call(oa),
        |rt, s| unsafe { query_by_name_impl(rt, s, oa, &call) },
    )
}
