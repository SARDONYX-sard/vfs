// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/tinjectlib/injectlib.cpp

use super::StubAddresses;
use iced_x86::{IcedError, code_asm::*};
use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT;
pub use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_CONTROL_X86 as CONTROL;

pub const BITNESS: u32 = 32;
pub const PROCESS_PARAMETERS: usize = 0x10;
pub const CURDIR_DOSPATH: usize = 0x24;
pub const CURDIR_HANDLE: usize = 0x2C;
pub fn peb() -> *const u8 {
    let p: *const u8;
    // SAFETY: fs:[0x30] is the PEB pointer on x86 Windows.
    unsafe {
        std::arch::asm!("mov {}, fs:[0x30]", out(reg) p, options(nostack, readonly, preserves_flags))
    };
    p
}

pub fn ip(ctx: &CONTEXT) -> u64 {
    ctx.Eip as u64
}
pub fn set_ip(ctx: &mut CONTEXT, ip: u64) {
    ctx.Eip = ip as u32;
}

pub fn build(s: &StubAddresses) -> Result<Vec<u8>, IcedError> {
    let mut a = CodeAssembler::new(BITNESS)?;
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
