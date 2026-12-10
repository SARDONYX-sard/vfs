// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/thooklib/hooklib.cpp

//! Minimal inline hooking for x86 / x86_64 Windows.
//!
//! # How an inline hook works
//!
//! To make every call of a function `target` run our `detour` instead, we
//! overwrite the first bytes of `target`'s machine code with a jump:
//!
//! ```text
//! before:  target: 4C 8B D1        mov r10, rcx        (first instructions)
//!                  B8 55 00 00 00  mov eax, 0x55
//!                  ...
//! after:   target: E9 xx xx xx xx  jmp relay           (5 bytes overwritten)
//!                  ...                                 (rest untouched)
//! ```
//!
//! The overwritten instructions are not lost: they are copied into a
//! *trampoline*, followed by a jump back to the first untouched byte of
//! `target`. Calling the trampoline therefore behaves exactly like calling the
//! original function, which is how a detour calls "the real thing".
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
//! Only 5 bytes of the original function are overwritten (whole instructions,
//! so possibly a few more), which keeps the hook safe for tiny functions such
//! as the `ntdll` system call stubs. A `jmp rel32` only reaches ±2 GiB, so on
//! x86_64 it goes to a nearby *relay* that jumps anywhere; on x86 every
//! address is reachable and the `E9` jumps straight to the detour.
//!
//! Copied instructions must be *relocated*: an instruction addressing memory
//! relative to its own address (`[rip+0x1234]`) would point elsewhere once
//! moved. The `iced-x86` encoder rewrites those offsets for the new location
//! ([`trampoline`]); the relay and trampoline live in executable memory
//! allocated near the target ([`near_alloc`]) so the offsets stay encodable.

#![cfg(windows)]

mod near_alloc;
mod trampoline;

use std::ffi::c_void;

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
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

/// Length of `jmp rel32` (`E9` + 4-byte offset).
const JMP_REL32_LEN: usize = 5;
/// Length reserved for the relay at the start of a slot (14 used, keeps the
/// trampoline 16-byte aligned).
const RELAY_LEN: usize = 16;
const BITNESS: u32 = if cfg!(target_pointer_width = "64") {
    64
} else {
    32
};

/// An installed (or installable) inline hook.
pub struct InlineHook {
    target: *mut u8,
    detour: *const c_void,
    trampoline: *const c_void,
    /// The bytes the patch overwrites, to restore them on [`Self::disable`].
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
        let (instrs, len) = trampoline::decode_prologue(code, target as u64)?;
        let slot = near_alloc::alloc_slot(target as usize)?;
        let resume = target as u64 + len as u64;
        // SAFETY: `slot` is a fresh, exclusively owned SLOT_SIZE RWX block.
        let tramp = unsafe { trampoline::build(slot, &instrs, resume, detour)? };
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

    /// Patch the target: from now on every call runs the detour.
    ///
    /// # Safety
    /// Other threads must not be executing the first bytes of the target
    /// while it is patched.
    pub unsafe fn enable(&mut self) -> Result<(), HookError> {
        if self.enabled {
            return Ok(());
        }
        let jump_to = if BITNESS == 64 {
            // The relay sits at the start of the slot, before the trampoline.
            self.trampoline as usize - RELAY_LEN
        } else {
            self.detour as usize
        };
        // `jmp rel32`, then NOPs over the rest of the partially overwritten
        // instructions (never executed, but keeps disassembly sane).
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

    /// Overwrite the start of the target. Code pages are read-execute only,
    /// so they are made writable for the copy and restored afterwards; the
    /// CPU's instruction cache is flushed so the new bytes are seen.
    ///
    /// # Safety
    /// Same as [`Self::enable`].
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

#[cfg(test)]
mod tests;
