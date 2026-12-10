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

use iced_x86::IcedError;
use iced_x86::code_asm::*;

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

/// Assemble the stub for the current architecture.
pub(super) fn build(a: &StubAddresses) -> Result<Vec<u8>, IcedError> {
    #[cfg(target_arch = "x86_64")]
    {
        build_x64(a)
    }
    #[cfg(target_arch = "x86")]
    {
        build_x86(a)
    }
}

#[cfg(target_arch = "x86_64")]
fn build_x64(s: &StubAddresses) -> Result<Vec<u8>, IcedError> {
    let mut a = CodeAssembler::new(64)?;
    let mut done = a.create_label();
    // Return address for the final `ret`, then all registers.
    a.mov(rax, s.ret)?;
    a.push(rax)?;
    a.pushfq()?;
    for r in [
        rax, rcx, rdx, rbx, rbp, rsi, rdi, r8, r9, r10, r11, r12, r13, r14, r15,
    ] {
        a.push(r)?;
    }
    // Align the stack and reserve the shadow space for our calls.
    a.mov(rbp, rsp)?;
    a.and(rsp, -16)?;
    a.sub(rsp, 32)?;
    // h = LoadLibraryW(dll); if !h goto done
    a.mov(rcx, s.dll)?;
    a.mov(rax, s.load_library)?;
    a.call(rax)?;
    a.test(rax, rax)?;
    a.jz(done)?;
    // f = GetProcAddress(h, init); if !f goto done
    a.mov(rcx, rax)?;
    a.mov(rdx, s.init)?;
    a.mov(rax, s.get_proc)?;
    a.call(rax)?;
    a.test(rax, rax)?;
    a.jz(done)?;
    // f(user, user_len)
    a.mov(rcx, s.user)?;
    a.mov(rdx, s.user_len)?;
    a.call(rax)?;
    a.set_label(&mut done)?;
    a.mov(rsp, rbp)?;
    for r in [
        r15, r14, r13, r12, r11, r10, r9, r8, rdi, rsi, rbp, rbx, rdx, rcx, rax,
    ] {
        a.pop(r)?;
    }
    a.popfq()?;
    a.ret()?;
    a.assemble(s.ip)
}

#[cfg(target_arch = "x86")]
fn build_x86(s: &StubAddresses) -> Result<Vec<u8>, IcedError> {
    let mut a = CodeAssembler::new(32)?;
    let mut done = a.create_label();
    a.push(s.ret as u32)?;
    a.pushfd()?;
    a.pushad()?;
    a.mov(ebp, esp)?;
    a.and(esp, -16)?;
    // h = LoadLibraryW(dll)   (stdcall: callee pops)
    a.push(s.dll as u32)?;
    a.mov(eax, s.load_library as u32)?;
    a.call(eax)?;
    a.test(eax, eax)?;
    a.jz(done)?;
    // f = GetProcAddress(h, init)
    a.push(s.init as u32)?;
    a.push(eax)?;
    a.mov(eax, s.get_proc as u32)?;
    a.call(eax)?;
    a.test(eax, eax)?;
    a.jz(done)?;
    // f(user, user_len)   (cdecl: the stack is restored from ebp below)
    a.push(s.user_len as u32)?;
    a.push(s.user as u32)?;
    a.call(eax)?;
    a.set_label(&mut done)?;
    a.mov(esp, ebp)?;
    a.popad()?;
    a.popfd()?;
    a.ret()?;
    a.assemble(s.ip)
}
