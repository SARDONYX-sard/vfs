//! DLL injection, compatible with the usvfs flow.
//!
//! A stub is written into the target process and the target thread's
//! instruction pointer is redirected to it. The kernel resumes a freshly
//! created suspended thread through `LdrInitializeThunk`, which loads
//! `kernel32` and then continues to the context we modified, so the stub runs
//! before any code of the executable:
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

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};

use iced_x86::code_asm::*;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, GetThreadContext, SetThreadContext, WriteProcessMemory,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAllocEx,
};
use windows_sys::Win32::System::Threading::{
    GetThreadTimes, OpenThread, ResumeThread, SuspendThread, THREAD_ALL_ACCESS,
};

use crate::Win32Error;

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

/// Inject `dll` into `process` by hijacking `thread` (must be suspended).
pub fn inject_suspended(
    process: BorrowedHandle<'_>,
    thread: BorrowedHandle<'_>,
    dll: &[u16],
    init_function: &str,
    user_data: &[u8],
) -> Result<(), InjectError> {
    let process = process.as_raw_handle();
    let load_library = crate::nt::proc_address("kernel32.dll", c"LoadLibraryW")
        .ok_or(InjectError::Resolve("LoadLibraryW"))? as u64;
    let get_proc = crate::nt::proc_address("kernel32.dll", c"GetProcAddress")
        .ok_or(InjectError::Resolve("GetProcAddress"))? as u64;

    // ---- data block --------------------------------------------------------
    let mut data: Vec<u8> = Vec::new();
    let dll_off = data.len();
    for u in dll.iter().copied().chain(std::iter::once(0)) {
        data.extend_from_slice(&u.to_le_bytes());
    }
    let init_off = data.len();
    data.extend_from_slice(init_function.as_bytes());
    data.push(0);
    while !data.len().is_multiple_of(16) {
        data.push(0);
    }
    let user_off = data.len();
    data.extend_from_slice(user_data);
    while !data.len().is_multiple_of(16) {
        data.push(0);
    }
    let code_off = data.len();

    // SAFETY: FFI with a valid process handle.
    let remote = unsafe {
        VirtualAllocEx(
            process as HANDLE,
            std::ptr::null(),
            code_off + 512,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        )
    } as u64;
    if remote == 0 {
        return Err(api("VirtualAllocEx"));
    }

    // ---- thread context ------------------------------------------------------
    let mut ctx = ThreadContext::get(thread)?;
    let original_ip = ctx.ip();

    let code = build_stub(
        remote + code_off as u64,
        original_ip,
        remote + dll_off as u64,
        remote + init_off as u64,
        remote + user_off as u64,
        user_data.len() as u64,
        load_library,
        get_proc,
    )
    .map_err(|e| InjectError::Asm(e.to_string()))?;
    data.extend_from_slice(&code);

    if data.len() > code_off + 512 {
        return Err(InjectError::Asm("stub too large".into()));
    }
    let mut written = 0usize;
    // SAFETY: the remote block holds code_off + 512 >= data.len() bytes.
    let ok = unsafe {
        WriteProcessMemory(
            process as HANDLE,
            remote as *const c_void,
            data.as_ptr().cast(),
            data.len(),
            &mut written,
        )
    };
    if ok == 0 {
        return Err(api("WriteProcessMemory"));
    }
    ctx.set_ip(remote + code_off as u64);
    ctx.set(thread)
}

#[allow(clippy::too_many_arguments)]
fn build_stub(
    ip: u64,
    ret: u64,
    dll: u64,
    init: u64,
    user: u64,
    user_len: u64,
    load_library: u64,
    get_proc: u64,
) -> Result<Vec<u8>, IcedError> {
    #[cfg(target_arch = "x86_64")]
    {
        let mut a = CodeAssembler::new(64)?;
        let mut done = a.create_label();
        a.mov(rax, ret)?;
        a.push(rax)?;
        a.pushfq()?;
        for r in [
            rax, rcx, rdx, rbx, rbp, rsi, rdi, r8, r9, r10, r11, r12, r13, r14, r15,
        ] {
            a.push(r)?;
        }
        a.mov(rbp, rsp)?;
        a.and(rsp, -16)?;
        a.sub(rsp, 32)?;
        a.mov(rcx, dll)?;
        a.mov(rax, load_library)?;
        a.call(rax)?;
        a.test(rax, rax)?;
        a.jz(done)?;
        a.mov(rcx, rax)?;
        a.mov(rdx, init)?;
        a.mov(rax, get_proc)?;
        a.call(rax)?;
        a.test(rax, rax)?;
        a.jz(done)?;
        a.mov(rcx, user)?;
        a.mov(rdx, user_len)?;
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
        a.assemble(ip)
    }
    #[cfg(target_arch = "x86")]
    {
        let mut a = CodeAssembler::new(32)?;
        let mut done = a.create_label();
        a.push(ret as u32)?;
        a.pushfd()?;
        a.pushad()?;
        a.mov(ebp, esp)?;
        a.and(esp, -16)?;
        a.push(dll as u32)?;
        a.mov(eax, load_library as u32)?;
        a.call(eax)?;
        a.test(eax, eax)?;
        a.jz(done)?;
        a.push(init as u32)?;
        a.push(eax)?;
        a.mov(eax, get_proc as u32)?;
        a.call(eax)?;
        a.test(eax, eax)?;
        a.jz(done)?;
        a.push(user_len as u32)?;
        a.push(user as u32)?;
        a.call(eax)?; // __cdecl: stack restored via ebp below
        a.set_label(&mut done)?;
        a.mov(esp, ebp)?;
        a.popad()?;
        a.popfd()?;
        a.ret()?;
        a.assemble(ip)
    }
}

/// Aligned CONTEXT wrapper.
struct ThreadContext(Box<CONTEXT>);

impl ThreadContext {
    fn get(thread: BorrowedHandle<'_>) -> Result<Self, InjectError> {
        // SAFETY: CONTEXT is POD; zeroed is a valid initial state. Box keeps
        // the type's 16-byte alignment.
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

    fn ip(&self) -> u64 {
        #[cfg(target_arch = "x86_64")]
        {
            self.0.Rip
        }
        #[cfg(target_arch = "x86")]
        {
            self.0.Eip as u64
        }
    }

    fn set_ip(&mut self, ip: u64) {
        #[cfg(target_arch = "x86_64")]
        {
            self.0.Rip = ip;
        }
        #[cfg(target_arch = "x86")]
        {
            self.0.Eip = ip as u32;
        }
    }

    fn set(&self, thread: BorrowedHandle<'_>) -> Result<(), InjectError> {
        // SAFETY: borrowed (valid) thread handle and an initialised context.
        if unsafe { SetThreadContext(thread.as_raw_handle() as HANDLE, &*self.0) } == 0 {
            return Err(api("SetThreadContext"));
        }
        Ok(())
    }
}

/// Inject into an already running process (no main thread handle): suspend
/// all its threads, hijack the oldest one, resume all (usvfs behaviour).
pub fn inject_running(
    process: BorrowedHandle<'_>,
    pid: u32,
    dll: &[u16],
    init_function: &str,
    user_data: &[u8],
) -> Result<(), InjectError> {
    // SAFETY: snapshot handle closed below; thread handles collected and closed.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err(api("CreateToolhelp32Snapshot"));
        }
        let mut te: THREADENTRY32 = std::mem::zeroed();
        te.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut threads: Vec<HANDLE> = Vec::new();
        let mut oldest: Option<(HANDLE, u64)> = None;
        let mut more = Thread32First(snap, &mut te) != 0;
        while more {
            if te.th32OwnerProcessID == pid {
                let t = OpenThread(THREAD_ALL_ACCESS, 0, te.th32ThreadID);
                if !t.is_null() {
                    if SuspendThread(t) == 0 {
                        let mut c = std::mem::zeroed();
                        let mut e = std::mem::zeroed();
                        let mut k = std::mem::zeroed();
                        let mut u = std::mem::zeroed();
                        GetThreadTimes(t, &mut c, &mut e, &mut k, &mut u);
                        let created = ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64;
                        if oldest.is_none_or(|(_, o)| created < o) {
                            oldest = Some((t, created));
                        }
                    }
                    threads.push(t);
                }
            }
            more = Thread32Next(snap, &mut te) != 0;
        }
        CloseHandle(snap);
        let result = match oldest {
            // SAFETY: `t` was opened above and stays open until the loop below.
            Some((t, _)) => inject_suspended(
                process,
                BorrowedHandle::borrow_raw(t),
                dll,
                init_function,
                user_data,
            ),
            None => Err(InjectError::NoThread),
        };
        for t in threads {
            ResumeThread(t);
            CloseHandle(t);
        }
        result
    }
}
