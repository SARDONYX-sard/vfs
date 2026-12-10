// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/thooklib/ttrampolinepool.cpp

//! Executable memory near a hooked function.
//!
//! The 5-byte `jmp rel32` written over a target can only reach ±2 GiB, and
//! relocated RIP-relative instructions (x86_64) must stay within ±2 GiB of
//! what they address. So the relay and trampoline of each hook are placed in
//! memory allocated close to the target. On x86 every address is reachable
//! and any allocation works.
//!
//! Memory comes from Windows in *allocation granularity* units (64 KiB);
//! each such chunk is split into [`SLOT_SIZE`] slots, one per hook.

use std::ffi::c_void;

use parking_lot::Mutex;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE,
    VirtualAlloc, VirtualQuery,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

use crate::{BITNESS, HookError};

/// Bytes reserved per hook (relay + trampoline).
pub(crate) const SLOT_SIZE: usize = 128;

/// One allocated chunk, handed out slot by slot.
struct Chunk {
    base: usize,
    size: usize,
    used: usize,
}

static POOL: Mutex<Vec<Chunk>> = Mutex::new(Vec::new());

/// Can a `rel32` at `from` reach `to` (with some slack for the slot)?
fn reachable(from: usize, to: usize) -> bool {
    if BITNESS == 32 {
        return true;
    }
    let d = to as i128 - from as i128;
    d.abs() < (i32::MAX as i128 - SLOT_SIZE as i128 * 2)
}

/// A fresh `SLOT_SIZE` block of read-write-execute memory reachable from
/// `near`.
pub(crate) fn alloc_slot(near: usize) -> Result<*mut u8, HookError> {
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

/// Allocate one chunk within ±2 GiB of `near`: walk the address space in
/// granularity steps, downwards first (system DLLs sit high, so free space
/// below them is common), then upwards, and take the first free region.
fn alloc_chunk_near(near: usize) -> Result<(usize, usize), HookError> {
    // SAFETY: plain FFI call with a valid out-pointer.
    let si: SYSTEM_INFO = unsafe {
        let mut si = std::mem::zeroed();
        GetSystemInfo(&mut si);
        si
    };
    let gran = si.dwAllocationGranularity as usize;
    let size = gran; // 64 KiB: room for 512 hooks
    if BITNESS == 32 {
        return alloc_at(0, size).ok_or(HookError::NoNearMemory);
    }
    let span: usize = 0x7FF0_0000;
    let lo = near
        .saturating_sub(span)
        .max(si.lpMinimumApplicationAddress as usize);
    let hi = near
        .saturating_add(span)
        .min(si.lpMaximumApplicationAddress as usize);
    let start = near & !(gran - 1);
    for down in [true, false] {
        let mut addr = start;
        loop {
            addr = match step(addr, gran, size, down, lo, hi) {
                Some(a) => a,
                None => break,
            };
            match region_at(addr) {
                // Busy: jump past this region (to its start or its end).
                Some(mbi) if mbi.State != MEM_FREE => {
                    let rb = mbi.BaseAddress as usize;
                    let re = rb + mbi.RegionSize;
                    addr = if down {
                        rb & !(gran - 1)
                    } else {
                        ((re + gran - 1) & !(gran - 1)) - gran
                    };
                }
                Some(_) => {
                    if let Some(p) = alloc_at(addr, size) {
                        return Ok(p);
                    }
                }
                None => {}
            }
        }
    }
    Err(HookError::NoNearMemory)
}

/// The next candidate address one granule further, within `[lo, hi]`.
fn step(addr: usize, gran: usize, size: usize, down: bool, lo: usize, hi: usize) -> Option<usize> {
    if down {
        addr.checked_sub(gran).filter(|&a| a >= lo)
    } else {
        addr.checked_add(gran).filter(|&a| a + size <= hi)
    }
}

/// What the address space looks like at `addr` (`VirtualQuery`).
fn region_at(addr: usize) -> Option<MEMORY_BASIC_INFORMATION> {
    // SAFETY: `VirtualQuery` only inspects the address; valid out-buffer.
    unsafe {
        let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        let n = VirtualQuery(
            addr as *const c_void,
            &mut mbi,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        );
        (n != 0).then_some(mbi)
    }
}

/// Reserve and commit `size` RWX bytes at `addr` (0: anywhere).
fn alloc_at(addr: usize, size: usize) -> Option<(usize, usize)> {
    // SAFETY: allocating fresh memory has no preconditions.
    let p = unsafe {
        VirtualAlloc(
            addr as *const c_void,
            size,
            MEM_RESERVE | MEM_COMMIT,
            PAGE_EXECUTE_READWRITE,
        )
    };
    (!p.is_null()).then_some((p as usize, size))
}
