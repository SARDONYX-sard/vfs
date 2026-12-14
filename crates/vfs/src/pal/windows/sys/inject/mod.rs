// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/tinjectlib/injectlib.cpp

//! DLL injection, compatible with the usvfs flow.
//!
//! "Injecting" means making another process load our DLL and call its
//! `InitHooks` export before the program's own code runs, so the hooks are
//! in place from the start.
//!
//! How: the process is created *suspended* (its main thread exists but has
//! not run a single instruction). We copy a small machine-code *stub* plus
//! its data into the target's memory, then change the suspended thread's
//! instruction pointer (part of its saved register *context*) to the stub.
//! When the thread is resumed, the kernel first runs the loader
//! (`LdrInitializeThunk`, which maps `kernel32`) and then continues at the
//! instruction pointer we set, so the stub runs before any code of the
//! executable:
//!
//! ```text
//! push <original rip>
//! save all registers + flags
//! h = LoadLibraryW(dll)
//! f = GetProcAddress(h, init)
//! f(user_data, user_data_len)            ; __cdecl InitHooks(LPVOID, size_t)
//! restore registers + flags
//! ret                                    ; continue at the original rip
//! ```
//!
//! `LoadLibraryW` / `GetProcAddress` are resolved in *our* process: system
//! DLLs are mapped at the same address in every process of a boot session
//! (for the same bitness), so the addresses are valid in the target too.
//!
//! Files: `arch` assembles the stub, [`context`] reads / writes the
//! thread's registers, [`running`] injects into a process that already runs.

mod context;
mod running;

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAllocEx,
};

use self::context::ThreadContext;
pub use self::running::inject_running;
use crate::pal::windows::arch::{self, StubAddresses};
use crate::pal::windows::sys::Win32Error;

#[derive(Debug, thiserror::Error)]
pub enum InjectError {
    #[error("{0} failed: {1}")]
    Api(&'static str, Win32Error),
    #[error("could not resolve {0}")]
    Resolve(&'static str),
    #[error("assembler: {0}")]
    Asm(String),
    #[error("no thread to inject into")]
    NoThread,
}

fn api(name: &'static str) -> InjectError {
    InjectError::Api(name, Win32Error::last())
}

/// Room for the assembled stub behind the data block.
const STUB_ROOM: usize = 512;

/// Inject `dll` into `process` by hijacking `thread` (must be suspended).
pub fn inject_suspended(
    process: BorrowedHandle<'_>,
    thread: BorrowedHandle<'_>,
    dll: &[u16],
    init_function: &str,
    user_data: &[u8],
) -> Result<(), InjectError> {
    let process = process.as_raw_handle() as HANDLE;
    let load_library = crate::pal::windows::sys::nt::proc_address("kernel32.dll", c"LoadLibraryW")
        .ok_or(InjectError::Resolve("LoadLibraryW"))? as u64;
    let get_proc = crate::pal::windows::sys::nt::proc_address("kernel32.dll", c"GetProcAddress")
        .ok_or(InjectError::Resolve("GetProcAddress"))? as u64;

    let mut block = DataBlock::new(dll, init_function, user_data);
    // SAFETY: FFI with a valid process handle (borrowed for this call).
    let remote = unsafe {
        VirtualAllocEx(
            process,
            std::ptr::null(),
            block.code_off + STUB_ROOM,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        )
    } as u64;
    if remote == 0 {
        return Err(api("VirtualAllocEx"));
    }

    let mut ctx = ThreadContext::get(thread)?;
    let entry = remote + block.code_off as u64;
    let code = arch::build(&StubAddresses {
        ip: entry,
        ret: ctx.ip(),
        dll: remote + block.dll_off as u64,
        init: remote + block.init_off as u64,
        user: remote + block.user_off as u64,
        user_len: user_data.len() as u64,
        load_library,
        get_proc,
    })
    .map_err(|e| InjectError::Asm(e.to_string()))?;
    if code.len() > STUB_ROOM {
        return Err(InjectError::Asm("stub too large".into()));
    }
    block.bytes.extend_from_slice(&code);

    let mut written = 0usize;
    // SAFETY: the remote block holds code_off + STUB_ROOM >= bytes.len().
    let ok = unsafe {
        WriteProcessMemory(
            process,
            remote as *const c_void,
            block.bytes.as_ptr().cast(),
            block.bytes.len(),
            &mut written,
        )
    };
    if ok == 0 {
        return Err(api("WriteProcessMemory"));
    }
    ctx.set_ip(entry);
    ctx.set(thread)
}

/// What the stub needs in the target's memory, in one block:
///
/// ```text
/// dll path (UTF-16, NUL) | init name (ASCII, NUL) | pad 16 | user data | pad 16 | stub code
/// ```
struct DataBlock {
    bytes: Vec<u8>,
    dll_off: usize,
    init_off: usize,
    user_off: usize,
    /// Where the stub code goes (appended later).
    code_off: usize,
}

impl DataBlock {
    fn new(dll: &[u16], init_function: &str, user_data: &[u8]) -> DataBlock {
        let pad16 = |v: &mut Vec<u8>| v.resize(v.len().next_multiple_of(16), 0);
        let mut bytes = Vec::new();
        let dll_off = bytes.len();
        for u in dll.iter().copied().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let init_off = bytes.len();
        bytes.extend_from_slice(init_function.as_bytes());
        bytes.push(0);
        pad16(&mut bytes);
        let user_off = bytes.len();
        bytes.extend_from_slice(user_data);
        pad16(&mut bytes);
        DataBlock {
            code_off: bytes.len(),
            bytes,
            dll_off,
            init_off,
            user_off,
        }
    }
}
