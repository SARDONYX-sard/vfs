//! `hookname`: a hook on the exported `GetModuleFileNameW` detour of usvfs.
//!
//! Skyrim Together does not hook kernelbase if a `usvfs_x64.dll` is loaded, but
//! the detour in it, which it finds by its C++ name.

use std::ffi::c_void;
use std::fmt::Write as _;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use vfs_hook::InlineHook;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::core::w;

type GetModuleFileNameW = unsafe extern "system" fn(*mut c_void, *mut u16, u32) -> u32;

static HOOK: OnceLock<InlineHook> = OnceLock::new();
static CALLS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn detour(module: *mut c_void, name: *mut u16, size: u32) -> u32 {
    CALLS.fetch_add(1, Ordering::Relaxed);
    let Some(hook) = HOOK.get() else { return 0 };
    // SAFETY: the trampoline runs the hooked function, which has this type.
    unsafe {
        let original = std::mem::transmute::<*const c_void, GetModuleFileNameW>(hook.trampoline());
        original(module, name, size)
    }
}

pub fn hook(out: &mut String) {
    let name = c"?hook_GetModuleFileNameW@usvfs@@YAKPEAUHINSTANCE__@@PEA_WK@Z";
    // SAFETY: both names are NUL-terminated.
    let target =
        unsafe { GetProcAddress(GetModuleHandleW(w!("usvfs_x64.dll")), name.as_ptr().cast()) };
    let Some(target) = target else {
        writeln!(out, "hookname ! no such export").unwrap();
        return;
    };
    // SAFETY: a function of the loaded DLL, with the type of the detour.
    let hook = unsafe { InlineHook::new(target as *const c_void, detour as *const c_void) };
    // Stored before it is enabled: the detour needs it.
    let mut hook = hook.expect("hook the export");
    // SAFETY: this process has only this thread that asks for module names.
    unsafe { hook.enable() }.expect("enable the hook");
    let _ = HOOK.set(hook);

    let exe = std::env::current_exe().map(|p| p.display().to_string());
    let called = CALLS.load(Ordering::Relaxed) > 0;
    writeln!(out, "hookname {called} = {}", exe.unwrap_or_default()).unwrap();
}
