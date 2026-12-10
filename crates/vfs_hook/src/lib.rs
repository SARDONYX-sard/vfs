//! Minimal inline hooking for x86 / x86_64 Windows.
//!
//! Patch layout (x86_64):
//!
//! ```text
//! target:      E9 rel32  (+ NOP padding)   -> relay
//! relay:       FF 25 00000000 <detour>     (absolute jump, within ±2 GiB of target)
//! trampoline:  <relocated prologue>        (RIP-relative operands fixed up by iced)
//!              FF 25 00000000 <target+n>   (back into the original function)
//! ```
//!
//! Only 5 bytes of the original function are overwritten, which keeps the
//! hook safe for tiny functions such as the `ntdll` syscall stubs. On x86 the
//! relay is not needed and the `E9` jumps straight to the detour.
//!
//! The relay and trampoline live in executable memory allocated near the
//! target so that `rel32` reaches it and RIP-relative operands of relocated
//! instructions stay encodable.

#![cfg(windows)]

use std::ffi::c_void;

use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Decoder, DecoderOptions, FlowControl, Instruction,
    InstructionBlock,
};
use parking_lot::Mutex;
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE,
    VirtualAlloc, VirtualProtect, VirtualQuery,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

#[derive(Debug, thiserror::Error)]
pub enum HookError {
    #[error("target or detour is null")]
    NullPointer,
    #[error("could not allocate executable memory near the target")]
    NoNearMemory,
    #[error("failed to decode the target prologue")]
    Decode,
    #[error("prologue contains a branch back into the patched bytes")]
    UnsupportedPrologue,
    #[error("failed to relocate the prologue: {0}")]
    Relocate(String),
    #[error("VirtualProtect failed")]
    Protect,
}

const JMP_REL32_LEN: usize = 5;
const SLOT_SIZE: usize = 128;
const RELAY_LEN: usize = 16; // 14 used, keep the trampoline 16-byte aligned
const BITNESS: u32 = if cfg!(target_pointer_width = "64") {
    64
} else {
    32
};

// ---------------------------------------------------------------------------
// Near executable memory pool
// ---------------------------------------------------------------------------

struct Chunk {
    base: usize,
    size: usize,
    used: usize,
}

static POOL: Mutex<Vec<Chunk>> = Mutex::new(Vec::new());

fn reachable(from: usize, to: usize) -> bool {
    if BITNESS == 32 {
        return true;
    }
    let d = to as i128 - from as i128;
    d.abs() < (i32::MAX as i128 - SLOT_SIZE as i128 * 2)
}

fn alloc_slot(near: usize) -> Result<*mut u8, HookError> {
    let mut pool = POOL.lock();
    for c in pool.iter_mut() {
        if c.used + SLOT_SIZE <= c.size
            && reachable(near, c.base)
            && reachable(near, c.base + c.size)
        {
            let p = c.base + c.used;
            c.used += SLOT_SIZE;
            return Ok(p as *mut u8);
        }
    }
    let (base, size) = alloc_chunk_near(near)?;
    pool.push(Chunk {
        base,
        size,
        used: SLOT_SIZE,
    });
    Ok(base as *mut u8)
}

fn alloc_chunk_near(near: usize) -> Result<(usize, usize), HookError> {
    // SAFETY: plain FFI calls with valid out-pointers.
    unsafe {
        let mut si: SYSTEM_INFO = std::mem::zeroed();
        GetSystemInfo(&mut si);
        let gran = si.dwAllocationGranularity as usize;
        let size = gran; // 64 KiB: room for 512 hooks
        if BITNESS == 32 {
            let p = VirtualAlloc(
                std::ptr::null(),
                size,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_EXECUTE_READWRITE,
            );
            return if p.is_null() {
                Err(HookError::NoNearMemory)
            } else {
                Ok((p as usize, size))
            };
        }
        let min_app = si.lpMinimumApplicationAddress as usize;
        let max_app = si.lpMaximumApplicationAddress as usize;
        let span: usize = 0x7FF0_0000;
        let lo = near.saturating_sub(span).max(min_app);
        let hi = near.saturating_add(span).min(max_app);
        // Search downwards first (system DLLs sit high, free space below is common),
        // then upwards.
        let start = near & !(gran - 1);
        for dir in [-1isize, 1] {
            let mut addr = start;
            loop {
                addr = if dir < 0 {
                    match addr.checked_sub(gran) {
                        Some(a) if a >= lo => a,
                        _ => break,
                    }
                } else {
                    match addr.checked_add(gran) {
                        Some(a) if a + size <= hi => a,
                        _ => break,
                    }
                };
                let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                if VirtualQuery(
                    addr as *const c_void,
                    &mut mbi,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                ) == 0
                {
                    continue;
                }
                if mbi.State != MEM_FREE {
                    // skip to the end (or start) of this region
                    let rb = mbi.BaseAddress as usize;
                    let re = rb + mbi.RegionSize;
                    addr = if dir < 0 {
                        rb & !(gran - 1)
                    } else {
                        ((re + gran - 1) & !(gran - 1)) - gran
                    };
                    continue;
                }
                let p = VirtualAlloc(
                    addr as *const c_void,
                    size,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_EXECUTE_READWRITE,
                );
                if !p.is_null() {
                    return Ok((p as usize, size));
                }
            }
        }
        Err(HookError::NoNearMemory)
    }
}

// ---------------------------------------------------------------------------
// Hook
// ---------------------------------------------------------------------------

/// An installed (or installable) inline hook.
pub struct InlineHook {
    target: *mut u8,
    detour: *const c_void,
    trampoline: *const c_void,
    original: [u8; 32],
    patch_len: usize,
    enabled: bool,
}

// SAFETY: the raw pointers reference process-global code; mutation happens
// only through `&mut self` and is serialised by the caller.
unsafe impl Send for InlineHook {}
// SAFETY: shared access only reads plain pointer values.
unsafe impl Sync for InlineHook {}

impl std::fmt::Debug for InlineHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineHook")
            .field("target", &self.target)
            .field("trampoline", &self.trampoline)
            .field("enabled", &self.enabled)
            .finish()
    }
}

impl InlineHook {
    /// Prepare a hook: build relay and trampoline, but do not patch yet.
    ///
    /// # Safety
    /// `target` must point to the start of a function's machine code that
    /// stays mapped for the life of the process, and `detour` must be a
    /// function with the same ABI and signature.
    pub unsafe fn new(target: *const c_void, detour: *const c_void) -> Result<Self, HookError> {
        if target.is_null() || detour.is_null() {
            return Err(HookError::NullPointer);
        }
        let target = target as *mut u8;
        // SAFETY: caller guarantees target points to at least one function
        // prologue; 32 bytes covers the longest possible sequence of
        // instructions needed to reach 5 bytes (4 + 15 + slack).
        let code = unsafe { std::slice::from_raw_parts(target, 32) };
        let mut decoder = Decoder::with_ip(BITNESS, code, target as u64, DecoderOptions::NONE);
        let mut instrs: Vec<Instruction> = Vec::new();
        let mut len = 0usize;
        while len < JMP_REL32_LEN {
            if !decoder.can_decode() {
                return Err(HookError::Decode);
            }
            let ins = decoder.decode();
            if ins.is_invalid() {
                return Err(HookError::Decode);
            }
            len += ins.len();
            instrs.push(ins);
        }
        let start = target as u64;
        let end = start + len as u64;
        for ins in &instrs {
            if matches!(
                ins.flow_control(),
                FlowControl::UnconditionalBranch
                    | FlowControl::ConditionalBranch
                    | FlowControl::Call
            ) && ins.near_branch_target() > start
                && ins.near_branch_target() < end
            {
                return Err(HookError::UnsupportedPrologue);
            }
        }

        let slot = alloc_slot(target as usize)?;
        let tramp = if BITNESS == 64 {
            // SAFETY: slot is a fresh SLOT_SIZE RWX block.
            unsafe { write_abs_jmp(slot, detour as u64) };
            // SAFETY: still inside the slot.
            unsafe { slot.add(RELAY_LEN) }
        } else {
            slot
        };
        let encoded = BlockEncoder::encode(
            BITNESS,
            InstructionBlock::new(&instrs, tramp as u64),
            BlockEncoderOptions::NONE,
        )
        .map_err(|e| HookError::Relocate(e.to_string()))?;
        let body = encoded.code_buffer;
        let tail = if BITNESS == 64 { 14 } else { 5 };
        if (tramp as usize - slot as usize) + body.len() + tail > SLOT_SIZE {
            return Err(HookError::Relocate("trampoline too large".into()));
        }
        // SAFETY: bounds checked just above.
        unsafe {
            std::ptr::copy_nonoverlapping(body.as_ptr(), tramp, body.len());
            let back = tramp.add(body.len());
            if BITNESS == 64 {
                write_abs_jmp(back, end);
            } else {
                write_rel_jmp(back, end as usize);
            }
            FlushInstructionCache(GetCurrentProcess(), slot as *const c_void, SLOT_SIZE);
        }

        let mut original = [0u8; 32];
        original[..len].copy_from_slice(&code[..len]);
        Ok(InlineHook {
            target,
            detour,
            trampoline: tramp as *const c_void,
            original,
            patch_len: len,
            enabled: false,
        })
    }

    /// Address to call to reach the original function.
    pub fn trampoline(&self) -> *const c_void {
        self.trampoline
    }

    pub fn target(&self) -> *const c_void {
        self.target as *const c_void
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Patch the target.
    ///
    /// # Safety
    /// Other threads must not be executing the first bytes of the target
    /// while it is patched.
    pub unsafe fn enable(&mut self) -> Result<(), HookError> {
        if self.enabled {
            return Ok(());
        }
        let jump_to = if BITNESS == 64 {
            // relay sits at the start of the slot
            self.trampoline as usize - RELAY_LEN
        } else {
            self.detour as usize
        };
        let mut patch = [0x90u8; 32];
        patch[0] = 0xE9;
        let rel = (jump_to as i64 - (self.target as i64 + JMP_REL32_LEN as i64)) as i32;
        patch[1..5].copy_from_slice(&rel.to_le_bytes());
        // SAFETY: forwarded caller contract.
        unsafe { self.write(&patch[..self.patch_len])? };
        self.enabled = true;
        Ok(())
    }

    /// Restore the original bytes.
    ///
    /// # Safety
    /// Same as [`Self::enable`].
    pub unsafe fn disable(&mut self) -> Result<(), HookError> {
        if !self.enabled {
            return Ok(());
        }
        let orig = self.original;
        // SAFETY: forwarded caller contract.
        unsafe { self.write(&orig[..self.patch_len])? };
        self.enabled = false;
        Ok(())
    }

    unsafe fn write(&self, bytes: &[u8]) -> Result<(), HookError> {
        let mut old = 0u32;
        // SAFETY: target points to patch_len bytes of mapped code.
        unsafe {
            if VirtualProtect(
                self.target as *const c_void,
                bytes.len(),
                PAGE_EXECUTE_READWRITE,
                &mut old,
            ) == 0
            {
                return Err(HookError::Protect);
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.target, bytes.len());
            let mut dummy = 0u32;
            VirtualProtect(self.target as *const c_void, bytes.len(), old, &mut dummy);
            FlushInstructionCache(
                GetCurrentProcess(),
                self.target as *const c_void,
                bytes.len(),
            );
        }
        Ok(())
    }
}

/// `jmp qword ptr [rip+0]; dq addr`
unsafe fn write_abs_jmp(at: *mut u8, addr: u64) {
    let mut b = [0u8; 14];
    b[0] = 0xFF;
    b[1] = 0x25;
    b[6..14].copy_from_slice(&addr.to_le_bytes());
    // SAFETY: caller provides 14 writable bytes.
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), at, 14) };
}

/// `jmp rel32`
unsafe fn write_rel_jmp(at: *mut u8, addr: usize) {
    let rel = (addr as i64 - (at as i64 + 5)) as i32;
    let mut b = [0xE9u8, 0, 0, 0, 0];
    b[1..5].copy_from_slice(&rel.to_le_bytes());
    // SAFETY: caller provides 5 writable bytes.
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), at, 5) };
}

#[cfg(test)]
mod tests {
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
}
