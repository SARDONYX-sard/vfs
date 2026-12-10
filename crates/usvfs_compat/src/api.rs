//! Exported usvfs API (`usvfs.h`). Every export catches panics: unwinding
//! across the C ABI is undefined behaviour.

use std::ffi::{c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};

use windows_sys::Win32::Foundation::SetLastError;
use windows_sys::core::BOOL;

const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
};

use crate::controller::{self, err};
use crate::log::{error, info};
use crate::params::{LegacyUsvfsParameters, UsvfsParameters, copy_cstr};
use crate::{log, spawn};

fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        error!("panic caught at the API boundary");
        fallback
    })
}

fn set_last_error(code: u32) {
    // SAFETY: trivial FFI.
    unsafe { SetLastError(code) };
}

fn result_bool(r: Result<(), u32>) -> BOOL {
    match r {
        Ok(()) => TRUE,
        Err(code) => {
            set_last_error(code);
            FALSE
        }
    }
}

fn with_controller(f: impl FnOnce(&controller::Controller) -> Result<(), u32>) -> BOOL {
    match controller::current() {
        Some(c) => result_bool(f(&c)),
        None => {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

/// # Safety
/// `p` must be null or a NUL-terminated wide string.
unsafe fn ws<'a>(p: *const u16) -> &'a [u16] {
    // SAFETY: forwarded.
    unsafe { vfs_win::wstr(p) }
}

// ---------------------------------------------------------------------------
// VFS lifetime
// ---------------------------------------------------------------------------

/// # Safety
/// `p` must point to a valid `usvfsParameters`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsConnectVFS(p: *const UsvfsParameters) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let Some(p) = (unsafe { p.as_ref() }) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        log::set_level(p.level());
        crate::crash::install_handler(p.crash_dumps_type, p.crash_dumps_dir());
        result_bool(controller::connect(p, false))
    })
}

/// # Safety
/// `p` must point to a valid `usvfsParameters`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsCreateVFS(p: *const UsvfsParameters) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let Some(p) = (unsafe { p.as_ref() }) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        log::set_level(p.level());
        crate::crash::install_handler(p.crash_dumps_type, p.crash_dumps_dir());
        result_bool(controller::connect(p, true))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsDisconnectVFS() {
    guard((), controller::disconnect)
}

/// # Safety
/// `buffer` must be valid for `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsGetCurrentVFSName(buffer: *mut c_char, size: usize) {
    guard((), || {
        if buffer.is_null() || size == 0 {
            return;
        }
        let name = controller::current()
            .map(|c| crate::params::cstr_field(&c.params.read().current_shm_name).to_owned())
            .unwrap_or_default();
        // SAFETY: caller contract.
        let dst = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), size) };
        copy_cstr(dst, name.as_bytes());
    })
}

/// # Safety
/// `p` must point to a valid `usvfsParameters`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsUpdateParameters(p: *mut UsvfsParameters) {
    guard((), || {
        // SAFETY: caller contract.
        let Some(p) = (unsafe { p.as_ref() }) else {
            return;
        };
        log::set_level(p.level());
        if let Some(c) = controller::current() {
            // Instance and SHM names are not updated (usvfs semantics).
            let mut cur = c.params.write();
            cur.debug_mode = p.debug_mode;
            cur.log_level = p.log_level;
            cur.crash_dumps_type = p.crash_dumps_type;
            cur.crash_dumps_path = p.crash_dumps_path;
            cur.delay_process_ms = p.delay_process_ms;
            c.control.write_params(&cur);
        }
        info!("parameters updated (log level {:?})", p.level());
    })
}

// ---------------------------------------------------------------------------
// Mappings
// ---------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "system" fn usvfsClearVirtualMappings() {
    guard((), || {
        if let Some(c) = controller::current() {
            c.clear_mappings();
        }
    })
}

/// # Safety
/// Paths must be NUL-terminated wide strings.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsVirtualLinkFile(
    source: *const u16,
    destination: *const u16,
    flags: u32,
) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let (s, d) = unsafe { (ws(source), ws(destination)) };
        with_controller(|c| c.link_file(s, d, flags))
    })
}

/// # Safety
/// Paths must be NUL-terminated wide strings.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsVirtualLinkDirectoryStatic(
    source: *const u16,
    destination: *const u16,
    flags: u32,
) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let (s, d) = unsafe { (ws(source), ws(destination)) };
        with_controller(|c| c.link_directory(s, d, flags))
    })
}

/// # Safety
/// `size` must be valid; `buffer` null or valid for `*size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsCreateVFSDump(buffer: *mut c_char, size: *mut usize) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let Some(size) = (unsafe { size.as_mut() }) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let dump = controller::current().map(|c| c.dump()).unwrap_or_default();
        if !buffer.is_null() && *size > 0 {
            // SAFETY: caller contract.
            let dst = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), *size) };
            copy_cstr(dst, dump.as_bytes());
        }
        let ok = *size >= dump.len();
        *size = dump.len();
        if ok { TRUE } else { FALSE }
    })
}

// ---------------------------------------------------------------------------
// Configuration lists
// ---------------------------------------------------------------------------

/// # Safety
/// `name` must be a NUL-terminated wide string.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsBlacklistExecutable(name: *const u16) {
    guard((), || {
        // SAFETY: caller contract.
        let n = unsafe { ws(name) }.to_vec();
        if let Some(c) = controller::current() {
            c.update_config(|cfg| cfg.blacklist.push(n));
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsClearExecutableBlacklist() {
    guard((), || {
        if let Some(c) = controller::current() {
            c.update_config(|cfg| cfg.blacklist.clear());
        }
    })
}

/// # Safety
/// `suffix` must be a NUL-terminated wide string.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsAddSkipFileSuffix(suffix: *const u16) {
    guard((), || {
        // SAFETY: caller contract.
        let s = unsafe { ws(suffix) };
        if let Some(c) = controller::current() {
            c.add_skip_suffix(s);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsClearSkipFileSuffixes() {
    guard((), || {
        if let Some(c) = controller::current() {
            c.clear_skip_suffixes();
        }
    })
}

/// # Safety
/// `dir` must be a NUL-terminated wide string.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsAddSkipDirectory(dir: *const u16) {
    guard((), || {
        // SAFETY: caller contract.
        let s = unsafe { ws(dir) };
        if let Some(c) = controller::current() {
            c.add_skip_directory(s);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsClearSkipDirectories() {
    guard((), || {
        if let Some(c) = controller::current() {
            c.clear_skip_directories();
        }
    })
}

/// # Safety
/// Both arguments must be NUL-terminated wide strings.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsForceLoadLibrary(process: *const u16, library: *const u16) {
    guard((), || {
        // SAFETY: caller contract.
        let (p, l) = unsafe { (ws(process).to_vec(), ws(library).to_vec()) };
        if let Some(c) = controller::current() {
            c.update_config(|cfg| cfg.forced_libraries.push((p, l)));
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsClearLibraryForceLoads() {
    guard((), || {
        if let Some(c) = controller::current() {
            c.update_config(|cfg| cfg.forced_libraries.clear());
        }
    })
}

// ---------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------

fn live_processes() -> Vec<u32> {
    controller::current()
        .map(|c| c.control.processes())
        .unwrap_or_default()
        .into_iter()
        .filter(|&p| vfs_win::process::is_alive(p))
        .collect()
}

/// # Safety
/// `count` valid; `ids` null or valid for `*count` entries.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsGetVFSProcessList(count: *mut usize, ids: *mut u32) -> BOOL {
    guard(FALSE, || {
        // SAFETY: caller contract.
        let Some(count) = (unsafe { count.as_mut() }) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let pids = live_processes();
        if !ids.is_null() {
            for (i, &p) in pids.iter().take(*count).enumerate() {
                // SAFETY: i < *count, caller contract.
                unsafe { *ids.add(i) = p };
            }
        }
        *count = pids.len();
        TRUE
    })
}

/// # Safety
/// Both pointers must be valid. The returned buffer is released by the
/// caller with `free()` (CRT heap), as with usvfs.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsGetVFSProcessList2(
    count: *mut usize,
    buffer: *mut *mut u32,
) -> BOOL {
    unsafe extern "C" {
        fn calloc(n: usize, size: usize) -> *mut c_void;
    }
    guard(FALSE, || {
        if count.is_null() || buffer.is_null() {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        // SAFETY: checked non-null; caller contract.
        unsafe {
            *count = 0;
            *buffer = std::ptr::null_mut();
            let pids = live_processes();
            if pids.is_empty() {
                return TRUE;
            }
            let mem = calloc(pids.len(), 4) as *mut u32;
            if mem.is_null() {
                set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
                return FALSE;
            }
            std::ptr::copy_nonoverlapping(pids.as_ptr(), mem, pids.len());
            *count = pids.len();
            *buffer = mem;
        }
        TRUE
    })
}

/// Same signature as `CreateProcessW`.
///
/// # Safety
/// Same contract as `CreateProcessW`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "system" fn usvfsCreateProcessHooked(
    application_name: *const u16,
    command_line: *mut u16,
    process_attributes: *const c_void,
    thread_attributes: *const c_void,
    inherit_handles: BOOL,
    creation_flags: u32,
    environment: *const c_void,
    current_directory: *const u16,
    startup_info: *const STARTUPINFOW,
    process_information: *mut PROCESS_INFORMATION,
) -> BOOL {
    guard(FALSE, || {
        let Some(ctrl) = controller::current() else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        // Children must see everything linked so far.
        ctrl.publish();
        let params = *ctrl.params.read();
        // SAFETY: caller contract.
        let (app, cmd) = unsafe { (ws(application_name), ws(command_line)) };
        let blacklisted = ctrl.config().is_blacklisted(app, cmd);
        // SAFETY: forwarded CreateProcessW contract.
        let ok = unsafe {
            CreateProcessW(
                application_name,
                command_line,
                process_attributes.cast(),
                thread_attributes.cast(),
                inherit_handles,
                creation_flags | CREATE_SUSPENDED,
                environment,
                current_directory,
                startup_info,
                process_information,
            )
        };
        if ok == 0 {
            error!("failed to spawn {}", vfs_path::display(cmd));
            return FALSE;
        }
        // SAFETY: CreateProcessW succeeded and filled it in.
        let pi = unsafe { &*process_information };
        if !spawn::after_create(
            pi,
            blacklisted,
            creation_flags & CREATE_SUSPENDED != 0,
            &params,
        ) {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        TRUE
    })
}

// ---------------------------------------------------------------------------
// Logging / diagnostics
// ---------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "system" fn usvfsInitLogging(_to_local: bool) {
    guard((), || {
        #[cfg(feature = "log")]
        {
            log::install();
            let _ = log::ring();
        }
    })
}

/// # Safety
/// `buffer` must be valid for `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsGetLogMessages(
    buffer: *mut c_char,
    size: usize,
    blocking: bool,
) -> bool {
    guard(false, || {
        if buffer.is_null() || size == 0 {
            return false;
        }
        // SAFETY: caller contract.
        let dst = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), size) };
        dst[0] = 0;
        #[cfg(feature = "log")]
        {
            let Some(ring) = log::ring() else {
                return false;
            };
            let mut msg = Vec::new();
            loop {
                if ring.pop(&mut msg) {
                    copy_cstr(dst, &msg);
                    return true;
                }
                if !blocking {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        #[cfg(not(feature = "log"))]
        {
            // No log is ever produced; keep a blocking caller from spinning.
            if blocking {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            false
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsPrintDebugInfo() {
    guard((), || {
        if let Some(c) = controller::current() {
            crate::log::warning!("===== debug =====\n{}", c.dump());
        }
    })
}

/// Write a dump of the current process into `path` (a directory).
/// Returns 0 on success (or for `CrashDumpsType::None`), otherwise the
/// usvfs error code.
///
/// # Safety
/// `ptrs` must be null or valid exception pointers of the calling thread;
/// `path` must be null or a NUL-terminated UTF-16 string.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn usvfsCreateMiniDump(
    ptrs: *mut c_void,
    t: u8,
    path: *const u16,
) -> c_int {
    let r = std::panic::catch_unwind(|| {
        // SAFETY: caller contract.
        let dir = unsafe { vfs_win::wstr(path) };
        // SAFETY: caller contract.
        unsafe { crate::crash::write_dump(ptrs.cast(), t, dir) }
    });
    r.unwrap_or(crate::crash::code::PANIC)
}

#[unsafe(no_mangle)]
pub extern "system" fn usvfsVersionString() -> *const c_char {
    // Report the usvfs version we are ABI compatible with.
    c"0.5.7.2".as_ptr()
}

/// Convert the deprecated by-value parameter struct.
pub fn from_legacy(p: &LegacyUsvfsParameters) -> UsvfsParameters {
    UsvfsParameters {
        instance_name: p.instance_name,
        current_shm_name: p.current_shm_name,
        current_inverse_shm_name: p.current_inverse_shm_name,
        debug_mode: p.debug_mode,
        log_level: p.log_level,
        crash_dumps_type: p.crash_dumps_type,
        crash_dumps_path: p.crash_dumps_path,
        delay_process_ms: 0,
    }
}
