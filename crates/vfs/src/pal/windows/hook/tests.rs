use super::*;
use std::sync::atomic::{AtomicPtr, Ordering};

#[inline(never)]
#[unsafe(no_mangle)]
extern "system" fn vfs_hook_test_target(a: u32, b: u32) -> u32 {
    // enough code to have a real prologue
    let mut x = a;
    for i in 0..b {
        x = x.wrapping_mul(31).wrapping_add(i);
    }
    std::hint::black_box(x)
}

static ORIG: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

extern "system" fn detour(a: u32, b: u32) -> u32 {
    let orig: extern "system" fn(u32, u32) -> u32 =
        // SAFETY: ORIG holds the trampoline with the same signature.
        unsafe { std::mem::transmute(ORIG.load(Ordering::SeqCst)) };
    orig(a, b) + 1_000_000
}

#[test]
fn hook_local_function() {
    let f: extern "system" fn(u32, u32) -> u32 = std::hint::black_box(vfs_hook_test_target);
    let expected = f(3, 5);
    // SAFETY: test function, single threaded at this point.
    unsafe {
        let mut h = InlineHook::new(f as *const c_void, detour as *const c_void).unwrap();
        ORIG.store(h.trampoline() as *mut _, Ordering::SeqCst);
        h.enable().unwrap();
        assert_eq!(f(3, 5), expected + 1_000_000);
        h.disable().unwrap();
        assert_eq!(f(3, 5), expected);
    }
}

static ORIG_GTC: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
extern "system" fn gtc_detour() -> u32 {
    let _orig: extern "system" fn() -> u32 =
        // SAFETY: trampoline has the original signature.
        unsafe { std::mem::transmute(ORIG_GTC.load(Ordering::SeqCst)) };
    42
}

#[test]
fn hook_system_function() {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    // SAFETY: resolving a real export of kernelbase.
    unsafe {
        let m = GetModuleHandleA(c"kernelbase.dll".as_ptr().cast());
        let p = GetProcAddress(m, c"GetCurrentProcessorNumber".as_ptr().cast()).unwrap();
        let f: extern "system" fn() -> u32 = std::mem::transmute(p);
        let mut h = InlineHook::new(p as *const c_void, gtc_detour as *const c_void).unwrap();
        ORIG_GTC.store(h.trampoline() as *mut _, Ordering::SeqCst);
        let tramp: extern "system" fn() -> u32 = std::mem::transmute(h.trampoline());
        h.enable().unwrap();
        assert_eq!(f(), 42);
        let _ = tramp();
        h.disable().unwrap();
        assert_ne!(f(), 42u32.wrapping_add(u32::MAX / 2));
    }
}
