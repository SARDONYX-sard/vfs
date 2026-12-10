//! A suspended thread's saved registers (`CONTEXT`).
//!
//! While a thread is suspended the kernel keeps its registers in a `CONTEXT`
//! record; `GetThreadContext` / `SetThreadContext` read and replace it, and
//! the thread continues with the new values when resumed. We only need the
//! control registers (instruction and stack pointer, flags).

use std::os::windows::io::{AsRawHandle, BorrowedHandle};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, GetThreadContext, SetThreadContext};

use super::{InjectError, api};

/// `CONTEXT` must be 16-byte aligned; a `Box` keeps the type's alignment.
pub(super) struct ThreadContext(Box<CONTEXT>);

impl ThreadContext {
    pub(super) fn get(thread: BorrowedHandle<'_>) -> Result<Self, InjectError> {
        // SAFETY: CONTEXT is POD; zeroed is a valid initial state.
        let mut ctx: Box<CONTEXT> = Box::new(unsafe { std::mem::zeroed() });
        #[cfg(target_arch = "x86_64")]
        {
            ctx.ContextFlags =
                windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_CONTROL_AMD64;
        }
        #[cfg(target_arch = "x86")]
        {
            ctx.ContextFlags = windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_CONTROL_X86;
        }
        // SAFETY: valid thread handle and context buffer.
        if unsafe { GetThreadContext(thread.as_raw_handle() as HANDLE, &mut *ctx) } == 0 {
            return Err(api("GetThreadContext"));
        }
        Ok(ThreadContext(ctx))
    }

    /// The instruction pointer.
    pub(super) fn ip(&self) -> u64 {
        #[cfg(target_arch = "x86_64")]
        {
            self.0.Rip
        }
        #[cfg(target_arch = "x86")]
        {
            self.0.Eip as u64
        }
    }

    pub(super) fn set_ip(&mut self, ip: u64) {
        #[cfg(target_arch = "x86_64")]
        {
            self.0.Rip = ip;
        }
        #[cfg(target_arch = "x86")]
        {
            self.0.Eip = ip as u32;
        }
    }

    /// Store the context back into the (still suspended) thread.
    pub(super) fn set(&self, thread: BorrowedHandle<'_>) -> Result<(), InjectError> {
        // SAFETY: borrowed (valid) thread handle and an initialised context.
        if unsafe { SetThreadContext(thread.as_raw_handle() as HANDLE, &*self.0) } == 0 {
            return Err(api("SetThreadContext"));
        }
        Ok(())
    }
}
