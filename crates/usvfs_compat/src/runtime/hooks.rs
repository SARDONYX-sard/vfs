//! Detours.
//!
//! Every detour follows the same shape:
//!
//! ```text
//! guard = HookGuard::enter()  -- None: nested call from our own code -> original
//! catch_unwind(implementation) -- panic -> original
//! ```

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

use parking_lot::Mutex;
use vfs_core::{NodeRef, Snapshot};
use vfs_hook::InlineHook;
use vfs_path::{NtKeyInput, SEP, fold_into, nt_to_key_input};
use vfs_win::nt::*;
use windows_sys::Win32::System::Threading::{CREATE_SUSPENDED, PROCESS_INFORMATION};

use super::changes::Resolved;
use super::dir::{self, Query};
use super::handles::Tracked;
use super::{HookGuard, Runtime, Scratch, with_scratch};
use crate::log::{debug, error};

/// Trampolines to the original functions.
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

#[inline]
pub fn originals() -> &'static Originals {
    ORIGINALS.get().expect("hooks installed before use")
}

/// Prepare a hook and return its trampoline cast to `F`.
///
/// # Safety
/// `F` must be the function pointer type of the export.
unsafe fn prepare<F: Copy>(
    hooks: &mut Vec<InlineHook>,
    module: &str,
    name: &std::ffi::CStr,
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

pub fn install() -> Result<(), String> {
    let mut hooks = HOOKS.lock();
    if ORIGINALS.get().is_some() {
        return Ok(());
    }
    let ntdll = "ntdll.dll";
    let kbase = "kernelbase.dll";
    fn req<F>(o: Option<F>, n: &str) -> Result<F, String> {
        o.ok_or_else(|| format!("{n} not found"))
    }
    // SAFETY: each detour below has exactly the signature of its export.
    let o = unsafe {
        Originals {
            nt_create_file: req(
                prepare(
                    &mut hooks,
                    ntdll,
                    c"NtCreateFile",
                    nt_create_file as *const c_void,
                )?,
                "NtCreateFile",
            )?,
            nt_open_file: req(
                prepare(
                    &mut hooks,
                    ntdll,
                    c"NtOpenFile",
                    nt_open_file as *const c_void,
                )?,
                "NtOpenFile",
            )?,
            nt_query_attributes_file: req(
                prepare(
                    &mut hooks,
                    ntdll,
                    c"NtQueryAttributesFile",
                    nt_query_attributes_file as *const c_void,
                )?,
                "NtQueryAttributesFile",
            )?,
            nt_query_full_attributes_file: req(
                prepare(
                    &mut hooks,
                    ntdll,
                    c"NtQueryFullAttributesFile",
                    nt_query_full_attributes_file as *const c_void,
                )?,
                "NtQueryFullAttributesFile",
            )?,
            nt_query_information_by_name: prepare(
                &mut hooks,
                ntdll,
                c"NtQueryInformationByName",
                nt_query_information_by_name as *const c_void,
            )?,
            nt_query_directory_file: req(
                prepare(
                    &mut hooks,
                    ntdll,
                    c"NtQueryDirectoryFile",
                    nt_query_directory_file as *const c_void,
                )?,
                "NtQueryDirectoryFile",
            )?,
            nt_query_directory_file_ex: prepare(
                &mut hooks,
                ntdll,
                c"NtQueryDirectoryFileEx",
                nt_query_directory_file_ex as *const c_void,
            )?,
            nt_close: req(
                prepare(&mut hooks, ntdll, c"NtClose", nt_close as *const c_void)?,
                "NtClose",
            )?,
            nt_query_information_file: req(
                prepare(
                    &mut hooks,
                    ntdll,
                    c"NtQueryInformationFile",
                    nt_query_information_file as *const c_void,
                )?,
                "NtQueryInformationFile",
            )?,
            nt_set_information_file: req(
                prepare(
                    &mut hooks,
                    ntdll,
                    c"NtSetInformationFile",
                    nt_set_information_file as *const c_void,
                )?,
                "NtSetInformationFile",
            )?,
            nt_query_object: req(
                prepare(
                    &mut hooks,
                    ntdll,
                    c"NtQueryObject",
                    nt_query_object as *const c_void,
                )?,
                "NtQueryObject",
            )?,
            nt_duplicate_object: req(
                prepare(
                    &mut hooks,
                    ntdll,
                    c"NtDuplicateObject",
                    nt_duplicate_object as *const c_void,
                )?,
                "NtDuplicateObject",
            )?,
            nt_queue_apc_thread: proc_address(ntdll, c"NtQueueApcThread")
                .map(|f| std::mem::transmute::<*const c_void, NtQueueApcThreadFn>(f)),
            create_process_internal_w: prepare(
                &mut hooks,
                kbase,
                c"CreateProcessInternalW",
                create_process_internal_w as *const c_void,
            )?,
            get_module_file_name_w: prepare(
                &mut hooks,
                kbase,
                c"GetModuleFileNameW",
                get_module_file_name_w as *const c_void,
            )?,
        }
    };
    let _ = ORIGINALS.set(o);
    for h in hooks.iter_mut() {
        // SAFETY: trampolines are published in ORIGINALS before any patch.
        unsafe { h.enable() }.map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Run a detour body: reentrancy guard + scratch + panic barrier.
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

// ---------------------------------------------------------------------------
// Name resolution
// ---------------------------------------------------------------------------

/// Fill `s.dos` / `s.folded` with the virtual DOS path addressed by `oa`.
/// Returns false for anything we never virtualise.
unsafe fn resolve(rt: &Runtime, oa: *const OBJECT_ATTRIBUTES, s: &mut Scratch) -> bool {
    if oa.is_null() {
        return false;
    }
    // SAFETY: caller passes the hooked API's OBJECT_ATTRIBUTES.
    let (root, name) = unsafe { ((*oa).RootDirectory, unicode_units((*oa).ObjectName)) };
    resolve_name(rt, root, name, s)
}

/// [`resolve`] for a `(RootDirectory, name)` pair.
fn resolve_name(rt: &Runtime, root: HANDLE, name: &[u16], s: &mut Scratch) -> bool {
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
            None => return false,
        }
    }
    while s.dos.len() > 2 && s.dos.last() == Some(&SEP) {
        s.dos.pop();
    }
    fold_into(&s.dos, &mut s.folded);
    true
}

fn source_nt(node: NodeRef<'_>, out: &mut Vec<u16>) -> bool {
    out.clear();
    node.write_source_nt(out)
}

fn dos_to_nt_into(dos: &[u16], out: &mut Vec<u16>) {
    out.clear();
    out.extend_from_slice(&vfs_path::dos_to_nt(dos));
}

/// `\??\C:\x` / `\??\UNC\srv\x` -> `C:\x` / `\\srv\x`.
fn nt_to_dos(nt: &[u16]) -> Vec<u16> {
    unc_from_nt_tail(nt.get(4..).unwrap_or_default().to_vec())
}

/// Remember a handle opened through a redirect.
///
/// # Safety
/// `handle_out` must be the handle the successful call wrote.
unsafe fn track(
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

/// Call `f` with `oa` redirected to the NT path in `target`.
unsafe fn with_redirect<R>(
    oa: *const OBJECT_ATTRIBUTES,
    target: &[u16],
    f: impl FnOnce(*const OBJECT_ATTRIBUTES) -> R,
) -> Option<R> {
    let name = UnicodeStr::new(target)?;
    // SAFETY: oa is the caller's valid OBJECT_ATTRIBUTES; the redirected copy
    // lives only for this call.
    let attrs = unsafe { ObjectAttributes::redirect(oa, &name) };
    Some(f(attrs.as_ptr()))
}

fn is_create_disposition(d: u32) -> bool {
    matches!(
        d,
        FILE_SUPERSEDE | FILE_CREATE | FILE_OPEN_IF | FILE_OVERWRITE_IF
    )
}

fn is_not_found(s: NTSTATUS) -> bool {
    s == STATUS_OBJECT_NAME_NOT_FOUND || s == STATUS_OBJECT_PATH_NOT_FOUND
}

/// Does the NT path in `nt` exist physically (original API)?
fn physically_exists(nt: &[u16]) -> bool {
    let Some(name) = UnicodeStr::new(nt) else {
        return false;
    };
    let attrs = ObjectAttributes::new(&name);
    let mut info: FILE_BASIC_INFORMATION = Default::default();
    // SAFETY: valid attributes and out buffer.
    let st = unsafe { (originals().nt_query_attributes_file)(attrs.as_ptr(), &mut info) };
    nt_success(st)
}

/// For a path missing from the snapshot, pick a physical target for a
/// create: the nearest create-target directory, or the source of a virtual
/// only ancestor. Leaves the target NT path in `s.target`.
///
/// `exclude_self`: the path itself is in the snapshot but its mapping was
/// removed at runtime, so search from its parent.
fn create_redirect(snap: &Snapshot<'_>, s: &mut Scratch, exclude_self: bool) -> bool {
    let key_end = if exclude_self {
        match s.folded.iter().rposition(|&u| u == SEP) {
            Some(p) => p,
            None => return false,
        }
    } else {
        s.folded.len()
    };
    let Some((node, end)) = snap.deepest(&s.folded[..key_end]) else {
        return false;
    };
    if !node.is_dir() || end >= s.folded.len() {
        return false;
    }
    // A physically existing path is never redirected.
    dos_to_nt_into(&s.dos, &mut s.tmp);
    if physically_exists(&s.tmp) {
        return false;
    }
    let (base, base_len) = if let Some(ct) = node.create_target() {
        let mut vp = Vec::new();
        ct.write_virtual_path(&mut vp);
        (ct, vp.len())
    } else if node.has_source() {
        // The deepest virtual directory exists only virtually: create inside
        // its source.
        s.tmp.clear();
        dos_to_nt_into(&s.dos[..end], &mut s.tmp);
        if physically_exists(&s.tmp) {
            return false;
        }
        (node, end)
    } else {
        return false;
    };
    let mut target_dos = Vec::new();
    if !base.write_source_dos(&mut target_dos) {
        return false;
    }
    let rest = &s.dos[base_len..];
    target_dos.extend_from_slice(rest);
    // Make sure the parent directory exists below the target.
    if let Some(p) = target_dos.iter().rposition(|&u| u == SEP) {
        use std::os::windows::ffi::OsStringExt;
        let parent = std::ffi::OsString::from_wide(&target_dos[..p]);
        let _ = std::fs::create_dir_all(parent);
    }
    dos_to_nt_into(&target_dos, &mut s.target);
    true
}

/// Shared implementation of NtCreateFile / NtOpenFile.
#[allow(clippy::too_many_arguments)]
unsafe fn open_impl(
    rt: &Runtime,
    s: &mut Scratch,
    oa: *const OBJECT_ATTRIBUTES,
    handle_out: *mut HANDLE,
    access: u32,
    disposition: u32,
    options: u32,
    call: &dyn Fn(*const OBJECT_ATTRIBUTES) -> NTSTATUS,
) -> Option<NTSTATUS> {
    // SAFETY: `oa` is the OBJECT_ATTRIBUTES passed to the hooked API by its caller.
    if !unsafe { resolve(rt, oa, s) } {
        return None;
    }
    let view = rt.view();
    let snap = view.snapshot();
    let delete_intent = access & DELETE != 0 || options & FILE_DELETE_ON_CLOSE != 0;
    let want_dir = options & FILE_DIRECTORY_FILE != 0;

    // Runtime changes first: they are newer than the snapshot.
    let removed = match rt.changes.resolve(&s.dos, &s.folded) {
        Some(Resolved::Source { path, is_dir }) => {
            dos_to_nt_into(&path, &mut s.target);
            // SAFETY: `oa` comes from the hooked API's caller; the redirected copy only lives for this call.
            let st = unsafe { with_redirect(oa, &s.target, call) }?;
            if nt_success(st) {
                // SAFETY: the call succeeded and wrote the handle.
                unsafe {
                    track(
                        rt,
                        handle_out,
                        &s.dos,
                        path,
                        is_dir || want_dir,
                        delete_intent,
                    )
                };
            }
            return Some(st);
        }
        Some(Resolved::Removed) => true,
        None => false,
    };

    if !removed
        && let Some(snap) = snap
        && let Some(node) = snap.lookup(&s.folded)
    {
        if node.is_dir() {
            // CreateDirectory on an existing virtual directory must collide,
            // not create a physical twin.
            let mut virtual_only = false;
            let mut st = if disposition == FILE_CREATE && node.has_source() {
                STATUS_OBJECT_NAME_NOT_FOUND
            } else {
                call(oa)
            };
            if is_not_found(st) && node.has_source() && source_nt(node, &mut s.target) {
                // SAFETY: `oa` comes from the hooked API's caller; the redirected copy only lives for this call.
                st = unsafe { with_redirect(oa, &s.target, call) }?;
                virtual_only = true;
            }
            if nt_success(st) {
                // SAFETY: the API wrote the handle on success.
                let h = unsafe { *handle_out };
                rt.dirs.insert(
                    h,
                    &s.dos,
                    &s.folded,
                    node.index(),
                    view.clone(),
                    virtual_only,
                );
                // Where the opened directory physically is: its source, the
                // same name below a redirected root handle (relative opens,
                // e.g. `remove_dir_all` reopening a directory for DELETE), or
                // the virtual path itself.
                // SAFETY: `oa` is the caller's valid OBJECT_ATTRIBUTES.
                let (root, name) =
                    unsafe { ((*oa).RootDirectory, unicode_units((*oa).ObjectName)) };
                let real = if virtual_only {
                    Some(nt_to_dos(&s.target))
                } else if !root.is_null()
                    && let Some(t) = rt.files.get(root)
                {
                    let mut p = Vec::new();
                    dir::join_virtual(&t.real_path, name, &mut p);
                    Some(p)
                } else if delete_intent {
                    Some(s.dos.clone())
                } else {
                    None
                };
                if let Some(real) = real {
                    // SAFETY: the call succeeded and wrote the handle.
                    unsafe { track(rt, handle_out, &s.dos, real, true, delete_intent) };
                }
            }
            return Some(st);
        }
        if !source_nt(node, &mut s.target) {
            return None;
        }
        debug!(
            "redirect {} -> {}",
            vfs_path::display(&s.dos),
            vfs_path::display(&s.target)
        );
        // SAFETY: `oa` comes from the hooked API's caller; the redirected copy only lives for this call.
        let st = unsafe { with_redirect(oa, &s.target, call) }?;
        if nt_success(st) {
            let real = nt_to_dos(&s.target);
            // SAFETY: the call succeeded and wrote the handle.
            unsafe { track(rt, handle_out, &s.dos, real, false, delete_intent) };
        }
        return Some(st);
    }

    if is_create_disposition(disposition)
        && let Some(snap) = snap
        && create_redirect(&snap, s, removed)
    {
        // SAFETY: `oa` comes from the hooked API's caller; the redirected copy only lives for this call.
        let st = unsafe { with_redirect(oa, &s.target, call) }?;
        if nt_success(st) {
            let real = nt_to_dos(&s.target);
            debug!(
                "created {} in {}",
                vfs_path::display(&s.dos),
                vfs_path::display(&real)
            );
            rt.record_change(&s.dos, Some(&real), want_dir);
            // SAFETY: the call succeeded and wrote the handle.
            unsafe { track(rt, handle_out, &s.dos, real, want_dir, delete_intent) };
        }
        return Some(st);
    }
    None
}

/// `\??\` stripped NT path -> DOS (`UNC\x` -> `\\x`).
fn unc_from_nt_tail(mut tail: Vec<u16>) -> Vec<u16> {
    let unc: Vec<u16> = "UNC\\".encode_utf16().collect();
    if tail.starts_with(&unc) {
        tail.splice(0..4, [SEP, SEP]);
    }
    tail
}

// ---------------------------------------------------------------------------
// ntdll detours
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn nt_create_file(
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
    // SAFETY: arguments are forwarded unchanged from the hooked NtCreateFile call.
    run(
        || call(oa),
        |rt, s| unsafe {
            open_impl(
                rt,
                s,
                oa,
                file_handle,
                desired_access,
                disposition,
                options,
                &call,
            )
        },
    )
}

unsafe extern "system" fn nt_open_file(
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
    // SAFETY: arguments are forwarded unchanged from the hooked NtOpenFile call.
    run(
        || call(oa),
        |rt, s| unsafe {
            open_impl(
                rt,
                s,
                oa,
                file_handle,
                desired_access,
                FILE_OPEN,
                options,
                &call,
            )
        },
    )
}

/// Shared implementation of the by-name attribute queries.
unsafe fn query_by_name_impl(
    rt: &Runtime,
    s: &mut Scratch,
    oa: *const OBJECT_ATTRIBUTES,
    call: &dyn Fn(*const OBJECT_ATTRIBUTES) -> NTSTATUS,
) -> Option<NTSTATUS> {
    // SAFETY: `oa` is the OBJECT_ATTRIBUTES passed to the hooked API by its caller.
    if !unsafe { resolve(rt, oa, s) } {
        return None;
    }
    let view = rt.view();
    match rt.changes.resolve(&s.dos, &s.folded) {
        Some(Resolved::Source { path, .. }) => {
            dos_to_nt_into(&path, &mut s.target);
            // SAFETY: `oa` comes from the hooked API's caller; the redirected copy only lives for this call.
            return unsafe { with_redirect(oa, &s.target, call) };
        }
        Some(Resolved::Removed) => return None,
        None => {}
    }
    if let Some(snap) = view.snapshot()
        && let Some(node) = snap.lookup(&s.folded)
    {
        if node.is_dir() {
            let st = call(oa);
            if is_not_found(st) && source_nt(node, &mut s.target) {
                // SAFETY: `oa` comes from the hooked API's caller; the redirected copy only lives for this call.
                return unsafe { with_redirect(oa, &s.target, call) };
            }
            return Some(st);
        }
        if source_nt(node, &mut s.target) {
            // SAFETY: `oa` comes from the hooked API's caller; the redirected copy only lives for this call.
            return unsafe { with_redirect(oa, &s.target, call) };
        }
        return None;
    }
    None
}

unsafe extern "system" fn nt_query_attributes_file(
    oa: *const OBJECT_ATTRIBUTES,
    info: *mut FILE_BASIC_INFORMATION,
) -> NTSTATUS {
    let orig = originals().nt_query_attributes_file;
    // SAFETY: forwarding.
    let call = |a: *const OBJECT_ATTRIBUTES| unsafe { orig(a, info) };
    // SAFETY: arguments are forwarded unchanged from the hooked call.
    run(
        || call(oa),
        |rt, s| unsafe { query_by_name_impl(rt, s, oa, &call) },
    )
}

unsafe extern "system" fn nt_query_full_attributes_file(
    oa: *const OBJECT_ATTRIBUTES,
    info: *mut FILE_NETWORK_OPEN_INFORMATION,
) -> NTSTATUS {
    let orig = originals().nt_query_full_attributes_file;
    // SAFETY: forwarding.
    let call = |a: *const OBJECT_ATTRIBUTES| unsafe { orig(a, info) };
    // SAFETY: arguments are forwarded unchanged from the hooked call.
    run(
        || call(oa),
        |rt, s| unsafe { query_by_name_impl(rt, s, oa, &call) },
    )
}

unsafe extern "system" fn nt_query_information_by_name(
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
    // SAFETY: arguments are forwarded unchanged from the hooked call.
    run(
        || call(oa),
        |rt, s| unsafe { query_by_name_impl(rt, s, oa, &call) },
    )
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn nt_query_directory_file(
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
    run(fallback, |rt, _| {
        if !dir::supported_class(class) || !can_complete_inline(handle, apc, apc_ctx) {
            return None;
        }
        let d = rt.dirs.get(handle)?;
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
        // SAFETY: query pointers come from the caller.
        let st = unsafe { dir::query(rt, &d, &q) };
        queue_completion_apc(apc, apc_ctx, iosb, st);
        Some(st)
    })
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn nt_query_directory_file_ex(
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
    run(fallback, |rt, _| {
        if !dir::supported_class(class)
            || flags & SL_RETURN_ON_DISK_ENTRIES_ONLY != 0
            || !can_complete_inline(handle, apc, apc_ctx)
        {
            return None;
        }
        let d = rt.dirs.get(handle)?;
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
        // SAFETY: query pointers come from the caller.
        let st = unsafe { dir::query(rt, &d, &q) };
        queue_completion_apc(apc, apc_ctx, iosb, st);
        Some(st)
    })
}

/// Can a directory query be answered synchronously from memory?
///
/// With an APC routine the result is delivered by queueing the APC. Without
/// one, a non-null APC context on an asynchronous handle means an I/O
/// completion port is waiting for a packet we cannot post: leave those to
/// the original function.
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
/// the I/O manager does for every request that did not fail.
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
    // GetCurrentThread() pseudo handle.
    let current_thread = -2isize as HANDLE;
    // SAFETY: the routine and its arguments are the caller's, delivered on
    // the calling thread exactly like a completed I/O request.
    unsafe { queue(current_thread, apc, apc_ctx, iosb, 0) };
}

unsafe extern "system" fn nt_close(handle: HANDLE) -> NTSTATUS {
    let orig = originals().nt_close;
    let Some(rt) = super::get() else {
        // SAFETY: forwarding.
        return unsafe { orig(handle) };
    };
    rt.sync();
    // Forget the handle before it is closed: once closed, its value can be
    // reused by another thread's open.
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

/// Is `process` this process (pseudo handle or a real handle to it)?
fn is_current_process(process: HANDLE) -> bool {
    if process as isize == -1 {
        return true;
    }
    // SAFETY: trivial FFI; an invalid handle yields 0.
    unsafe {
        windows_sys::Win32::System::Threading::GetProcessId(process)
            == windows_sys::Win32::System::Threading::GetCurrentProcessId()
    }
}

/// Keep tracking duplicated handles: a delete through a duplicate, or a name
/// query on it, must behave like on the original. A duplicate in another
/// process is handed over through the delta log; that process adopts it on
/// its next hooked call. Duplicates pulled out of another process (source
/// process not this one) are not tracked.
unsafe extern "system" fn nt_duplicate_object(
    source_process: HANDLE,
    source_handle: HANDLE,
    target_process: HANDLE,
    target_handle: *mut HANDLE,
    access: u32,
    attributes: u32,
    options: u32,
) -> NTSTATUS {
    let orig = originals().nt_duplicate_object;
    let Some(rt) = super::get() else {
        // SAFETY: forwarding.
        return unsafe {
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
    };
    let close_source = options & DUPLICATE_CLOSE_SOURCE != 0;
    rt.sync();
    // Cheap pre-check: only handles we track matter.
    let tracked = rt.files.get(source_handle);
    let dir = rt.dirs.get(source_handle);
    let ours = (tracked.is_some() || dir.is_some()) && is_current_process(source_process);
    if ours && close_source {
        // The source handle is closed by this call; forget it first (its
        // value may be reused right away).
        rt.files.take(source_handle);
        rt.dirs.take(source_handle);
    }
    // SAFETY: forwarding.
    let st = unsafe {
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
    if !ours || !nt_success(st) || target_handle.is_null() {
        return st;
    }
    // SAFETY: written by the successful call.
    let new = unsafe { *target_handle };
    if !is_current_process(target_process) {
        // SAFETY: the caller's process handle, valid during its call.
        if let Some(target) = unsafe { super::handles::process_id(target_process) } {
            let _guard = HookGuard::enter();
            rt.grant_handle(target, new, tracked.as_deref(), dir.as_deref());
        }
        return st;
    }
    if let Some(t) = tracked {
        let delete_intent = if options & DUPLICATE_SAME_ACCESS != 0 {
            t.delete_intent
        } else {
            access & DELETE != 0
        };
        rt.files.insert(
            new,
            Tracked {
                delete_intent,
                ..(*t).clone()
            },
        );
    }
    if let Some(d) = dir {
        rt.dirs.insert_shared(new, d);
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
    fold_into(&t.virtual_path, &mut s.folded);
    if t.is_dir {
        // Other mods may still provide content for this directory.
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
                    return;
                }
            }
        }
        if rt.changes.has_added_below(&s.folded) {
            return;
        }
    }
    debug!("deleted {}", vfs_path::display(&t.virtual_path));
    rt.record_change(&t.virtual_path, None, t.is_dir);
}

unsafe extern "system" fn nt_set_information_file(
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
        || (length as usize) < rename_info::NAME
    {
        return call(info, length);
    }
    run(
        || call(info, length),
        // SAFETY: `info` is the caller's buffer of `length` bytes.
        |rt, s| unsafe { rename_impl(rt, s, handle, info, length, class, &call) },
    )
}

/// Rename / hard link: translate the destination like a create, then move
/// the virtual mappings.
///
/// # Safety
/// `info` must be readable for `length` bytes (>= `rename_info::NAME`).
unsafe fn rename_impl(
    rt: &Runtime,
    s: &mut Scratch,
    handle: HANDLE,
    info: *const c_void,
    length: u32,
    class: u32,
    call: &dyn Fn(*const c_void, u32) -> NTSTATUS,
) -> Option<NTSTATUS> {
    use rename_info::{NAME, NAME_LENGTH, ROOT};
    let p = info as *const u8;
    // SAFETY: caller contract; the header fields lie below `NAME <= length`.
    let (root, name_bytes) = unsafe {
        (
            std::ptr::read_unaligned(p.add(ROOT) as *const HANDLE),
            std::ptr::read_unaligned(p.add(NAME_LENGTH) as *const u32) as usize,
        )
    };
    if NAME + name_bytes > length as usize {
        return None;
    }
    let mut name = vec![0u16; name_bytes / 2];
    // SAFETY: the name lies inside the caller's buffer (checked above).
    unsafe {
        std::ptr::copy_nonoverlapping(p.add(NAME), name.as_mut_ptr().cast::<u8>(), name.len() * 2)
    };
    let src = rt.files.get(handle);

    // Virtual destination path.
    if !root.is_null() || nt_to_key_input(&name).is_some() {
        if !resolve_name(rt, root, &name, s) {
            return None;
        }
    } else if !name.contains(&SEP) {
        // Plain new name: same directory as the source.
        let src = src.as_ref()?;
        let parent = src.virtual_path.iter().rposition(|&u| u == SEP)?;
        s.dos.clear();
        s.dos.extend_from_slice(&src.virtual_path[..parent]);
        s.dos.push(SEP);
        s.dos.extend_from_slice(&name);
        fold_into(&s.dos, &mut s.folded);
    } else {
        return None;
    }

    // Physical destination.
    let view = rt.view();
    let snap = view.snapshot();
    let redirected = match rt.changes.resolve(&s.dos, &s.folded) {
        Some(Resolved::Source { path, .. }) => {
            dos_to_nt_into(&path, &mut s.target);
            true
        }
        Some(Resolved::Removed) => snap.is_some_and(|sn| create_redirect(&sn, s, true)),
        None => match snap {
            Some(sn) => match sn.lookup(&s.folded) {
                Some(node) => !node.is_dir() && source_nt(node, &mut s.target),
                None => create_redirect(&sn, s, false),
            },
            None => false,
        },
    };
    if !redirected && src.is_none() {
        return None;
    }

    let st = if redirected {
        let total = NAME + 2 * s.target.len();
        let mut buf = vec![0u64; total.div_ceil(8)];
        let b = buf.as_mut_ptr().cast::<u8>();
        // SAFETY: `buf` holds `total` bytes; the flags word is copied from
        // the caller's header, then RootDirectory (null), the length and the
        // new name are written.
        unsafe {
            std::ptr::copy_nonoverlapping(p, b, ROOT);
            std::ptr::write_unaligned(b.add(ROOT) as *mut HANDLE, std::ptr::null_mut());
            std::ptr::write_unaligned(b.add(NAME_LENGTH) as *mut u32, (2 * s.target.len()) as u32);
            std::ptr::copy_nonoverlapping(
                s.target.as_ptr().cast::<u8>(),
                b.add(NAME),
                2 * s.target.len(),
            );
        }
        call(b as *const c_void, total as u32)
    } else {
        call(info, length)
    };

    let dest_virtual = s.dos.clone();
    let real_dest = if redirected {
        nt_to_dos(&s.target)
    } else {
        dest_virtual.clone()
    };
    let is_link = matches!(
        class,
        FILE_LINK_INFORMATION_CLASS | FILE_LINK_INFORMATION_EX_CLASS
    );

    // The virtual paths are on one volume but the physical ones are not:
    // the caller expects a rename to work, so move by copy + delete (usvfs
    // does the same with SHFileOperation).
    let mut emulated = false;
    let st = if st == STATUS_NOT_SAME_DEVICE && !is_link {
        let (src_virtual, src_real) = match &src {
            Some(t) => (t.virtual_path.clone(), t.real_path.clone()),
            None => {
                let real = handle_dos_path(handle)?;
                (real.clone(), real)
            }
        };
        if same_drive(&src_virtual, &dest_virtual) {
            let replace = if matches!(class, FILE_RENAME_INFORMATION_EX_CLASS) {
                // SAFETY: the flags word is inside the caller's header.
                let flags = unsafe { std::ptr::read_unaligned(p.cast::<u32>()) };
                flags & FILE_RENAME_REPLACE_IF_EXISTS != 0
            } else {
                // SAFETY: as above (BOOLEAN ReplaceIfExists).
                unsafe { *p != 0 }
            };
            let is_dir = match &src {
                Some(t) => t.is_dir,
                None => vfs_win::fs::dir_metadata(&src_real).is_some(),
            };
            emulated = true;
            emulate_move(handle, &src_real, &real_dest, replace, is_dir)
        } else {
            st
        }
    } else {
        st
    };
    if !nt_success(st) {
        return Some(st);
    }

    let is_dir = match &src {
        Some(t) => t.is_dir,
        None => vfs_win::fs::dir_metadata(&real_dest).is_some(),
    };
    debug!(
        "{} {} -> {} ({})",
        if is_link { "link" } else { "rename" },
        src.as_ref()
            .map(|t| vfs_path::display(&t.virtual_path))
            .unwrap_or_default(),
        vfs_path::display(&dest_virtual),
        vfs_path::display(&real_dest)
    );
    if !is_link && let Some(t) = &src {
        rt.record_change(&t.virtual_path, None, t.is_dir);
    }
    if redirected {
        rt.record_change(&dest_virtual, Some(&real_dest), is_dir);
    }
    if !is_link && !emulated {
        let moved = Tracked {
            virtual_path: dest_virtual,
            real_path: real_dest,
            is_dir,
            delete_intent: src.as_ref().is_some_and(|t| t.delete_intent),
        };
        if src.is_some() {
            rt.files.update(handle, moved);
        } else {
            rt.files.insert(handle, moved);
        }
    }
    Some(st)
}

/// Do two DOS paths name the same drive letter?
fn same_drive(a: &[u16], b: &[u16]) -> bool {
    let colon = b':' as u16;
    a.len() >= 2
        && b.len() >= 2
        && a[1] == colon
        && b[1] == colon
        && vfs_path::fold_unit(a[0]) == vfs_path::fold_unit(b[0])
}

/// Physical DOS path of an open handle (`GetFinalPathNameByHandleW`; our own
/// name translation is bypassed because the caller holds the hook guard).
fn handle_dos_path(handle: HANDLE) -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: valid handle from the caller and a writable buffer.
        let n = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW(
                handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                0,
            )
        } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            buf.truncate(n);
            break;
        }
        buf.resize(n + 1, 0);
    }
    let unc = vfs_path::utf16(r"\\?\UNC\");
    let verbatim = vfs_path::utf16(r"\\?\");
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
    use std::path::PathBuf;
    let path = |p: &[u16]| PathBuf::from(std::ffi::OsString::from_wide(p));
    let (src, dst) = (path(src), path(dst));
    let status = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => STATUS_OBJECT_PATH_NOT_FOUND,
        std::io::ErrorKind::AlreadyExists => STATUS_OBJECT_NAME_COLLISION,
        _ => STATUS_ACCESS_DENIED,
    };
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
        return status(e);
    }
    let delete: u8 = 1;
    let mut iosb: IO_STATUS_BLOCK = Default::default();
    // SAFETY: FILE_DISPOSITION_INFORMATION is one BOOLEAN; valid handle.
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
fn copy_shared(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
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

fn copy_tree(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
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
fn empty_tree(dir: &std::path::Path) -> std::io::Result<()> {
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

/// The name a file system reports for `virtual_path` in
/// `FILE_NAME_INFORMATION`: the path without its drive (`\x\y`) or, for UNC,
/// `\server\share\x`.
fn file_name_part(virtual_path: &[u16]) -> &[u16] {
    if virtual_path.starts_with(&[SEP, SEP]) {
        &virtual_path[1..]
    } else if virtual_path.len() > 2 {
        &virtual_path[2..]
    } else {
        &[SEP]
    }
}

unsafe extern "system" fn nt_query_information_file(
    handle: HANDLE,
    iosb: *mut IO_STATUS_BLOCK,
    info: *mut c_void,
    length: u32,
    class: u32,
) -> NTSTATUS {
    let orig = originals().nt_query_information_file;
    // SAFETY: forwarding.
    let st = unsafe { orig(handle, iosb, info, length, class) };
    let prefix = match class {
        FILE_NAME_INFORMATION_CLASS | FILE_NORMALIZED_NAME_INFORMATION_CLASS => 4,
        FILE_ALL_INFORMATION_CLASS => FILE_ALL_INFORMATION_NAME_OFFSET + 4,
        _ => return st,
    };
    if !(st == STATUS_SUCCESS || st == STATUS_BUFFER_OVERFLOW) || info.is_null() {
        return st;
    }
    run(
        || st,
        |rt, _| {
            let t = rt.files.get(handle)?;
            let name = file_name_part(&t.virtual_path);
            let length = length as usize;
            if length < prefix {
                return None;
            }
            let bytes = 2 * name.len();
            let fit = bytes.min((length - prefix) & !1);
            let b = info.cast::<u8>();
            // SAFETY: `info` is the caller's buffer of `length` bytes; the
            // name length word sits at `prefix - 4` and `fit` bytes of name
            // fit behind it.
            unsafe {
                std::ptr::write_unaligned(b.add(prefix - 4) as *mut u32, bytes as u32);
                std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), b.add(prefix), fit);
            }
            let (status, written) = if fit == bytes {
                (STATUS_SUCCESS, prefix + bytes)
            } else {
                (STATUS_BUFFER_OVERFLOW, length)
            };
            if !iosb.is_null() {
                // SAFETY: caller's status block.
                unsafe {
                    (*iosb).Anonymous.Status = status;
                    (*iosb).Information = written;
                }
            }
            Some(status)
        },
    )
}

/// NT device path of a drive (`C:` -> `\Device\HarddiskVolume3`), cached.
fn drive_device(letter: u16) -> Option<Vec<u16>> {
    static CACHE: Mutex<Vec<(u16, Vec<u16>)>> = Mutex::new(Vec::new());
    let letter = vfs_path::fold_unit(letter);
    if let Some((_, d)) = CACHE.lock().iter().find(|(l, _)| *l == letter) {
        return Some(d.clone());
    }
    let drive = [letter, b':' as u16, 0];
    let mut buf = vec![0u16; 1024];
    // SAFETY: NUL-terminated drive name, writable buffer of the given size.
    let n = unsafe {
        windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW(
            drive.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    } as usize;
    if n == 0 {
        return None;
    }
    let end = buf[..n].iter().position(|&u| u == 0).unwrap_or(n);
    buf.truncate(end);
    // A subst drive maps to another DOS path, not to a device.
    if !buf.starts_with(&vfs_path::utf16(r"\Device\")) {
        return None;
    }
    CACHE.lock().push((letter, buf.clone()));
    Some(buf)
}

unsafe extern "system" fn nt_query_object(
    handle: HANDLE,
    class: u32,
    info: *mut c_void,
    length: u32,
    return_length: *mut u32,
) -> NTSTATUS {
    let orig = originals().nt_query_object;
    // SAFETY: forwarding.
    let st = unsafe { orig(handle, class, info, length, return_length) };
    if class != OBJECT_NAME_INFORMATION_CLASS
        || !(st == STATUS_SUCCESS
            || st == STATUS_BUFFER_OVERFLOW
            || (st == STATUS_INFO_LENGTH_MISMATCH && !return_length.is_null()))
    {
        return st;
    }
    run(
        || st,
        |rt, s| {
            let t = rt.files.get(handle)?;
            let v = &t.virtual_path;
            s.tmp.clear();
            if v.starts_with(&[SEP, SEP]) {
                s.tmp.extend_from_slice(&vfs_path::utf16(r"\Device\Mup"));
            } else {
                s.tmp.extend_from_slice(&drive_device(*v.first()?)?);
            }
            s.tmp.extend_from_slice(file_name_part(v));

            let header = size_of::<UNICODE_STRING>();
            let need = header + 2 * s.tmp.len() + 2;
            if !return_length.is_null() {
                // SAFETY: caller's out pointer.
                unsafe { *return_length = need as u32 };
            }
            if (length as usize) < need || info.is_null() || need > u16::MAX as usize {
                return Some(if st == STATUS_INFO_LENGTH_MISMATCH {
                    st
                } else {
                    STATUS_BUFFER_OVERFLOW
                });
            }
            // SAFETY: `info` holds `length >= need` bytes: the
            // UNICODE_STRING header followed by the name and its NUL.
            unsafe {
                let text = info.cast::<u8>().add(header).cast::<u16>();
                std::ptr::copy_nonoverlapping(s.tmp.as_ptr(), text, s.tmp.len());
                *text.add(s.tmp.len()) = 0;
                let us = info.cast::<UNICODE_STRING>();
                (*us).Length = (2 * s.tmp.len()) as u16;
                (*us).MaximumLength = (2 * s.tmp.len() + 2) as u16;
                (*us).Buffer = text;
            }
            Some(STATUS_SUCCESS)
        },
    )
}

// ---------------------------------------------------------------------------
// kernelbase detours
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn create_process_internal_w(
    token: HANDLE,
    application_name: *const u16,
    command_line: *mut u16,
    process_attributes: *const c_void,
    thread_attributes: *const c_void,
    inherit_handles: i32,
    creation_flags: u32,
    environment: *const c_void,
    current_directory: *const u16,
    startup_info: *const c_void,
    process_information: *mut PROCESS_INFORMATION,
    new_token: *mut HANDLE,
) -> i32 {
    let orig = originals()
        .create_process_internal_w
        .expect("hooked only if present");
    let call = |flags: u32| {
        // SAFETY: forwarding with possibly extra CREATE_SUSPENDED.
        unsafe {
            orig(
                token,
                application_name,
                command_line,
                process_attributes,
                thread_attributes,
                inherit_handles,
                flags,
                environment,
                current_directory,
                startup_info,
                process_information,
                new_token,
            )
        }
    };
    run(
        || call(creation_flags),
        |rt, _| {
            let ok = call(creation_flags | CREATE_SUSPENDED);
            if ok == 0 || process_information.is_null() {
                return Some(ok);
            }
            let view = rt.view();
            // SAFETY: caller strings are NUL-terminated or null.
            let (app, cmd) =
                unsafe { (vfs_win::wstr(application_name), vfs_win::wstr(command_line)) };
            let blacklisted = view.config.is_blacklisted(app, cmd);
            // SAFETY: filled by the successful call.
            let pi = unsafe { &*process_information };
            let params = rt.live_params();
            crate::spawn::after_create(
                pi,
                blacklisted,
                creation_flags & CREATE_SUSPENDED != 0,
                &params,
            );
            Some(ok)
        },
    )
}

unsafe extern "system" fn get_module_file_name_w(
    module: *mut c_void,
    filename: *mut u16,
    size: u32,
) -> u32 {
    let orig = originals()
        .get_module_file_name_w
        .expect("hooked only if present");
    // SAFETY: forwarding.
    let n = unsafe { orig(module, filename, size) };
    if n == 0 || n >= size || filename.is_null() {
        return n;
    }
    run(
        || n,
        |rt, s| {
            let view = rt.view();
            let snap = view.snapshot()?;
            // SAFETY: the original wrote n units.
            let got = unsafe { std::slice::from_raw_parts(filename, n as usize) };
            fold_into(got, &mut s.folded);
            let node = snap.inverse_lookup(&s.folded, &mut s.tmp)?;
            s.dos.clear();
            node.write_virtual_path(&mut s.dos);
            if s.dos.len() + 1 > size as usize {
                return None;
            }
            // SAFETY: size checked above.
            unsafe {
                std::ptr::copy_nonoverlapping(s.dos.as_ptr(), filename, s.dos.len());
                *filename.add(s.dos.len()) = 0;
            }
            Some(s.dos.len() as u32)
        },
    )
}
