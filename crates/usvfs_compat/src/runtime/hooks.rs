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

use super::dir::{self, Query};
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
    s.dos.clear();
    if !root.is_null() {
        if !rt.dirs.virtual_path_of(root, &mut s.dos) && !peb::current_dir_if(root, &mut s.dos) {
            return false;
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
fn create_redirect(snap: &Snapshot<'_>, s: &mut Scratch) -> bool {
    let Some((node, end)) = snap.deepest(&s.folded) else {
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
unsafe fn open_impl(
    rt: &Runtime,
    s: &mut Scratch,
    oa: *const OBJECT_ATTRIBUTES,
    handle_out: *mut HANDLE,
    disposition: u32,
    call: &dyn Fn(*const OBJECT_ATTRIBUTES) -> NTSTATUS,
) -> Option<NTSTATUS> {
    // SAFETY: `oa` is the OBJECT_ATTRIBUTES passed to the hooked API by its caller.
    if !unsafe { resolve(rt, oa, s) } {
        return None;
    }
    let view = rt.view();
    let snap = view.snapshot();

    if let Some(snap) = snap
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
        return unsafe { with_redirect(oa, &s.target, call) };
    }

    // Not in the snapshot: files created at runtime?
    if rt.dynamic_count.load(std::sync::atomic::Ordering::Acquire) > 0 {
        let src = rt.dynamic.read().get(&s.folded).map(|(_, src)| src.clone());
        if let Some(src) = src {
            dos_to_nt_into(&src, &mut s.target);
            // SAFETY: `oa` comes from the hooked API's caller; the redirected copy only lives for this call.
            return unsafe { with_redirect(oa, &s.target, call) };
        }
    }

    if is_create_disposition(disposition)
        && let Some(snap) = snap
        && create_redirect(&snap, s)
    {
        // SAFETY: `oa` comes from the hooked API's caller; the redirected copy only lives for this call.
        let st = unsafe { with_redirect(oa, &s.target, call) }?;
        if nt_success(st) {
            let src_dos = s.target[4..].to_vec();
            debug!(
                "created {} in {}",
                vfs_path::display(&s.dos),
                vfs_path::display(&src_dos)
            );
            rt.add_dynamic(s.folded.clone(), s.dos.clone(), unc_from_nt_tail(src_dos));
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
        |rt, s| unsafe { open_impl(rt, s, oa, file_handle, disposition, &call) },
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
        |rt, s| unsafe { open_impl(rt, s, oa, file_handle, FILE_OPEN, &call) },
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
    if rt.dynamic_count.load(std::sync::atomic::Ordering::Acquire) > 0 {
        let src = rt.dynamic.read().get(&s.folded).map(|(_, src)| src.clone());
        if let Some(src) = src {
            dos_to_nt_into(&src, &mut s.target);
            // SAFETY: `oa` comes from the hooked API's caller; the redirected copy only lives for this call.
            return unsafe { with_redirect(oa, &s.target, call) };
        }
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
        if apc.is_some() || !dir::supported_class(class) {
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
        Some(unsafe { dir::query(rt, &d, &q) })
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
        if apc.is_some()
            || !dir::supported_class(class)
            || flags & SL_RETURN_ON_DISK_ENTRIES_ONLY != 0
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
        Some(unsafe { dir::query(rt, &d, &q) })
    })
}

unsafe extern "system" fn nt_close(handle: HANDLE) -> NTSTATUS {
    let orig = originals().nt_close;
    if let Some(rt) = super::get()
        && !rt.dirs.is_empty()
    {
        rt.dirs.remove(handle);
    }
    // SAFETY: forwarding.
    unsafe { orig(handle) }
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
