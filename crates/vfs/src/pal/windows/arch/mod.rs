// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/tinjectlib/injectlib.cpp

//! The injected machine-code stub (see the module docs of `inject`).
//!
//! It must leave the thread exactly as it found it: every register and the
//! flags are saved and restored, and it returns to the original instruction
//! pointer, which it pushed first. Calls follow the platform convention:
//! x64 passes the first arguments in `rcx`, `rdx` and needs a 16-byte aligned
//! stack with 32 bytes of "shadow space"; x86 `stdcall` / `cdecl` pass
//! arguments on the stack.

/// Addresses (in the target process) the stub works with.
pub(super) struct StubAddresses {
    /// Where the stub itself is placed.
    pub ip: u64,
    /// The thread's original instruction pointer, to continue at.
    pub ret: u64,
    /// The DLL path (UTF-16).
    pub dll: u64,
    /// The init export's name (ASCII).
    pub init: u64,
    pub user: u64,
    pub user_len: u64,
    pub load_library: u64,
    pub get_proc: u64,
}

#[cfg(target_arch = "x86")]
mod x86;
#[cfg(target_arch = "x86")]
pub(super) use x86::*;
#[cfg(target_arch = "x86_64")]
mod x86_64;
#[cfg(target_arch = "x86_64")]
pub(super) use x86_64::*;
