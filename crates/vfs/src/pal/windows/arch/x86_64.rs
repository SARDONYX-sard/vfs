// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/tinjectlib/injectlib.cpp

use super::StubAddresses;
use iced_x86::{IcedError, code_asm::*};
use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT;
pub use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_CONTROL_AMD64 as CONTROL;

pub const BITNESS: u32 = 64;
pub const PROCESS_PARAMETERS: usize = 0x20;
pub const CURDIR_DOSPATH: usize = 0x38;
pub const CURDIR_HANDLE: usize = 0x48;
pub fn peb() -> *const u8 {
    let p: *const u8;
    // SAFETY: gs:[0x60] is the PEB pointer on x64 Windows.
    unsafe {
        std::arch::asm!("mov {}, gs:[0x60]", out(reg) p, options(nostack, readonly, preserves_flags))
    };
    p
}

pub fn ip(ctx: &CONTEXT) -> u64 {
    ctx.Rip
}
pub fn set_ip(ctx: &mut CONTEXT, ip: u64) {
    ctx.Rip = ip;
}

pub fn build(s: &StubAddresses) -> Result<Vec<u8>, IcedError> {
    let mut a = CodeAssembler::new(BITNESS)?;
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
