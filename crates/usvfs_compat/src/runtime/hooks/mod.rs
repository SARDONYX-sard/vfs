// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/hookmanager.cpp
// - src/usvfs_dll/hooks/ntdll.h
// - src/usvfs_dll/hooks/kernel32.h

//! Detours: our replacements for a handful of ntdll / kernelbase functions.
//!
//! # Background (for readers new to Windows API hooking)
//!
//! **Where file APIs end up.** Every file operation of every program, whatever
//! the language (`std::fs`, the C runtime's `fopen`, .NET, Win32
//! `CreateFileW`), ends up in a small set of functions exported by `ntdll.dll`
//! (`NtCreateFile`, `NtQueryDirectoryFile`, ...). Those functions are the last
//! user-mode step before the system call into the kernel. Replacing them in a
//! process therefore lets us change what *every* file API of that process
//! sees, which is how the virtual file system works without a driver.
//!
//! **Inline hooks** (`vfs_hook::InlineHook`). We overwrite the first bytes of
//! the original function with a jump to our function (the *detour*). The
//! overwritten instructions are copied into a small *trampoline* followed by
//! a jump back into the original; calling the trampoline therefore runs the
//! untouched original. [`Originals`] holds those trampolines. A detour must
//! have exactly the signature and calling convention of the function it
//! replaces (`extern "system"`: stdcall on x86, the Windows x64 convention on
//! x64), because callers keep calling it like the original.
//!
//! **NT vocabulary used throughout:**
//! * `NTSTATUS`: an `i32` result code. `>= 0` is success; the two top bits
//!   tell informational / warning / error apart. Warnings such as
//!   `STATUS_BUFFER_OVERFLOW` mean "partial data written".
//! * `HANDLE`: a per-process number naming an open kernel object (file,
//!   directory, process...). Once closed, the same number can be handed out
//!   again by the next open, so we must forget a handle *before* it is closed.
//! * `OBJECT_ATTRIBUTES`: how NT functions receive a path. `ObjectName` is a
//!   `UNICODE_STRING` (UTF-16, length in *bytes*, not NUL-terminated); when
//!   `RootDirectory` is not null the name is relative to that open directory.
//! * NT paths: `\??\C:\dir\file` for drive paths, `\??\UNC\server\share\x`
//!   for network paths. `\??\` is the per-session "DOS devices" directory of
//!   the kernel object namespace; `C:` there is a link to a device such as
//!   `\Device\HarddiskVolume3`.
//! * `IO_STATUS_BLOCK`: an out structure receiving the final status and a
//!   count (bytes written, or what happened on open).
//!
//! **What a detour does.** Mostly: turn the caller's path into a virtual path
//! ([`resolve`]), look it up in the snapshot and the runtime changes, and call
//! the original function with a *rewritten copy* of the arguments (the mod's
//! physical path instead of the game path). The caller never sees the
//! difference. Handles opened that way are remembered (`Runtime::files`,
//! `Runtime::dirs`) so later calls on the handle (listing a directory, asking
//! for its name, renaming, closing) can be virtualised too.
//!
//! **Two safety nets in every detour** ([`run`]):
//! * Re-entrancy: our own code also uses file APIs (`std::fs` while copying,
//!   say). A thread-local flag (`HookGuard`) makes such nested calls go
//!   straight to the original function.
//! * Panics must not unwind into the caller's (foreign) stack frames: they are
//!   caught and the original function is called instead.
//!
//! # Files
//!
//! * [`resolve`]: path translation and redirect helpers shared by detours.
//! * [`open`]: `NtCreateFile`, `NtOpenFile`.
//! * [`attributes`]: the by-name attribute queries (`GetFileAttributesW`).
//! * [`dir_query`]: `NtQueryDirectoryFile(Ex)` (directory listings).
//! * [`lifetime`]: `NtClose`, `NtDuplicateObject` (handle bookkeeping,
//!   delete detection).
//! * [`rename`] / [`cross_volume`]: `NtSetInformationFile` renames and links.
//! * [`copy_on_write`]: copies instead of changes to the files of mods.
//! * [`names`]: `NtQueryInformationFile` / `NtQueryObject` (handle names).
//! * [`process`]: `CreateProcessInternalW`, `GetModuleFileNameW` (kernelbase).

mod attributes;
pub(crate) mod copy_on_write;
mod cross_volume;
mod dir_query;
mod lifetime;
mod names;
mod open;
mod process;
mod program;
mod rename;
mod resolve;

use std::ffi::{CStr, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

use parking_lot::Mutex;
use vfs_hook::InlineHook;
use vfs_win::nt::*;

use super::{HookGuard, Runtime, Scratch, with_scratch};
use crate::log::error;

/// Trampolines to the original functions (see the module docs). Optional
/// entries are exports that older Windows versions lack.
pub struct Originals {
    pub nt_create_file: NtCreateFileFn,
    pub nt_open_file: NtOpenFileFn,
    pub nt_query_attributes_file: NtQueryAttributesFileFn,
    pub nt_query_full_attributes_file: NtQueryFullAttributesFileFn,
    pub nt_query_information_by_name: Option<NtQueryInformationByNameFn>,
    pub nt_query_directory_file: NtQueryDirectoryFileFn,
    pub nt_query_directory_file_ex: Option<NtQueryDirectoryFileExFn>,
    pub nt_close: NtCloseFn,
    pub nt_query_information_file: NtQueryInformationFileFn,
    pub nt_set_information_file: NtSetInformationFileFn,
    pub nt_query_object: NtQueryObjectFn,
    pub nt_duplicate_object: NtDuplicateObjectFn,
    /// Not hooked; used to deliver directory query APCs.
    pub nt_queue_apc_thread: Option<NtQueueApcThreadFn>,
    pub create_process_internal_w: Option<CreateProcessInternalWFn>,
    pub get_module_file_name_w: Option<GetModuleFileNameWFn>,
}

static ORIGINALS: OnceLock<Originals> = OnceLock::new();
static HOOKS: Mutex<Vec<InlineHook>> = Mutex::new(Vec::new());

const NTDLL: &str = "ntdll.dll";
const KERNELBASE: &str = "kernelbase.dll";

#[inline]
pub fn originals() -> &'static Originals {
    ORIGINALS.get().expect("hooks installed before use")
}

/// Prepare (but do not enable) a hook on `module!name` and return its
/// trampoline cast to `F`; `None` if the export does not exist.
///
/// # Safety
/// `F` must be the function pointer type of the export, and `detour` a
/// function of that same type.
unsafe fn prepare<F: Copy>(
    hooks: &mut Vec<InlineHook>,
    module: &str,
    name: &CStr,
    detour: *const c_void,
) -> Result<Option<F>, String> {
    assert_eq!(size_of::<F>(), size_of::<*const c_void>());
    let Some(target) = proc_address(module, name) else {
        return Ok(None);
    };
    // SAFETY: target is the export, detour has the matching signature (caller).
    let h = unsafe { InlineHook::new(target, detour) }.map_err(|e| format!("{name:?}: {e}"))?;
    let tramp = h.trampoline();
    hooks.push(h);
    // SAFETY: F is a fn pointer type of pointer size (asserted above).
    Ok(Some(unsafe {
        std::mem::transmute_copy::<*const c_void, F>(&tramp)
    }))
}

/// `optional!(hooks, module, c"Export", detour)`: the trampoline, or `None`
/// when the export does not exist.
macro_rules! optional {
    ($hooks:expr, $module:expr, $export:literal, $detour:path) => {
        prepare($hooks, $module, $export, $detour as *const c_void)?
    };
}

/// Like [`optional!`], but a missing export is an error.
macro_rules! required {
    ($hooks:expr, $module:expr, $export:literal, $detour:path) => {
        optional!($hooks, $module, $export, $detour)
            .ok_or_else(|| format!("{:?} not found", $export))?
    };
}

/// Patch every hooked function. Idempotent.
///
/// All trampolines are published in [`ORIGINALS`] before the first function
/// is patched: a detour may run on another thread the instant its patch is
/// written, and it immediately needs its original.
pub fn install() -> Result<(), String> {
    let mut hooks = HOOKS.lock();
    if ORIGINALS.get().is_some() {
        return Ok(());
    }
    let h = &mut *hooks;
    // SAFETY: each detour below has exactly the signature of its export.
    let o = unsafe {
        Originals {
            nt_create_file: required!(h, NTDLL, c"NtCreateFile", open::nt_create_file),
            nt_open_file: required!(h, NTDLL, c"NtOpenFile", open::nt_open_file),
            nt_query_attributes_file: required!(
                h,
                NTDLL,
                c"NtQueryAttributesFile",
                attributes::nt_query_attributes_file
            ),
            nt_query_full_attributes_file: required!(
                h,
                NTDLL,
                c"NtQueryFullAttributesFile",
                attributes::nt_query_full_attributes_file
            ),
            nt_query_information_by_name: optional!(
                h,
                NTDLL,
                c"NtQueryInformationByName",
                attributes::nt_query_information_by_name
            ),
            nt_query_directory_file: required!(
                h,
                NTDLL,
                c"NtQueryDirectoryFile",
                dir_query::nt_query_directory_file
            ),
            nt_query_directory_file_ex: optional!(
                h,
                NTDLL,
                c"NtQueryDirectoryFileEx",
                dir_query::nt_query_directory_file_ex
            ),
            nt_close: required!(h, NTDLL, c"NtClose", lifetime::nt_close),
            nt_query_information_file: required!(
                h,
                NTDLL,
                c"NtQueryInformationFile",
                names::nt_query_information_file
            ),
            nt_set_information_file: required!(
                h,
                NTDLL,
                c"NtSetInformationFile",
                rename::nt_set_information_file
            ),
            nt_query_object: required!(h, NTDLL, c"NtQueryObject", names::nt_query_object),
            nt_duplicate_object: required!(
                h,
                NTDLL,
                c"NtDuplicateObject",
                lifetime::nt_duplicate_object
            ),
            nt_queue_apc_thread: proc_address(NTDLL, c"NtQueueApcThread")
                .map(|f| std::mem::transmute::<*const c_void, NtQueueApcThreadFn>(f)),
            create_process_internal_w: optional!(
                h,
                KERNELBASE,
                c"CreateProcessInternalW",
                process::create_process_internal_w
            ),
            get_module_file_name_w: optional!(
                h,
                KERNELBASE,
                c"GetModuleFileNameW",
                process::get_module_file_name_w
            ),
        }
    };
    let _ = ORIGINALS.set(o);
    for h in hooks.iter_mut() {
        // SAFETY: trampolines are published in ORIGINALS before any patch.
        unsafe { h.enable() }.map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Run a detour body with the two safety nets of the module docs.
///
/// `body` returns `None` for "not ours" (the path is not virtualised, the
/// handle is not tracked...); `fallback`, normally the untouched original
/// call, then runs instead. `fallback` also runs when the runtime is not
/// initialised, for nested calls from our own code and after a panic.
#[inline]
fn run<R>(
    fallback: impl FnOnce() -> R,
    body: impl FnOnce(&'static Runtime, &mut Scratch) -> Option<R>,
) -> R {
    let Some(rt) = super::get() else {
        return fallback();
    };
    let Some(_guard) = HookGuard::enter() else {
        return fallback();
    };
    // Handles duplicated into this process must be known before any lookup.
    rt.sync();
    let r = catch_unwind(AssertUnwindSafe(|| with_scratch(|s| body(rt, s)).flatten()));
    match r {
        Ok(Some(v)) => v,
        Ok(None) => fallback(),
        Err(_) => {
            error!("panic inside a detour; falling back to the original call");
            fallback()
        }
    }
}
