use super::{
    UsvfsParameters, connect,
    controller::{self, code, decode},
};
use crate::abi::{FALSE, guard, result_bool, ws};
use std::ffi::c_void;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

#[repr(C)]
pub struct ProcessInformation {
    process: *mut c_void,
    thread: *mut c_void,
    pid: u32,
    tid: u32,
}

// CommandLineToArgvW-style quoting. Never interpret metacharacters via a shell.
fn arguments(line: &str) -> Vec<String> {
    let mut chars = line.chars().peekable();
    let mut args = Vec::new();
    loop {
        while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
        if chars.peek().is_none() {
            return args;
        }
        let mut arg = String::new();
        let mut quoted = false;
        loop {
            let mut n = 0;
            while chars.next_if_eq(&'\\').is_some() {
                n += 1;
            }
            if chars.next_if_eq(&'"').is_some() {
                arg.extend(std::iter::repeat_n('\\', n / 2));
                if n % 2 == 1 || (quoted && chars.next_if_eq(&'"').is_some()) {
                    arg.push('"');
                } else {
                    quoted = !quoted;
                }
            } else {
                arg.extend(std::iter::repeat_n('\\', n));
                match chars.next() {
                    None => break,
                    Some(' ' | '\t') if !quoted => break,
                    Some(c) => arg.push(c),
                }
            }
        }
        args.push(arg);
    }
}

/// # Safety
/// Strings must be null or terminated UTF-16. The output must be writable.
/// A Unicode environment block consists of terminated strings and an extra NUL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usvfsCreateProcessHooked(
    app: *const u16,
    line: *mut u16,
    process_attrs: *const c_void,
    thread_attrs: *const c_void,
    inherit: i32,
    flags: u32,
    env: *const c_void,
    cwd: *const u16,
    startup: *const c_void,
    out: *mut ProcessInformation,
) -> i32 {
    guard(FALSE, || {
        result_bool(
            (|| -> io::Result<()> {
                const UNICODE_ENV: u32 = 0x400;
                if out.is_null() {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                if !process_attrs.is_null()
                    || !thread_attrs.is_null()
                    || inherit != 0
                    || flags & !UNICODE_ENV != 0
                    || !startup.is_null()
                    || (!env.is_null() && flags & UNICODE_ENV == 0)
                {
                    return Err(io::ErrorKind::Unsupported.into());
                }
                // SAFETY: strings are null or terminated by contract.
                let (app, line, cwd) =
                    unsafe { (decode(ws(app))?, decode(ws(line))?, decode(ws(cwd))?) };
                let args = arguments(&line);
                let exe = if app.is_empty() {
                    args.first().ok_or(io::ErrorKind::InvalidInput)?
                } else {
                    &app
                };
                let mut cmd = Command::new(exe);
                if let Some((arg0, rest)) = args.split_first() {
                    cmd.arg0(arg0).args(rest);
                }
                if !cwd.is_empty() {
                    cmd.current_dir(cwd);
                }
                if !env.is_null() {
                    cmd.env_clear();
                    let mut ptr = env.cast::<u16>();
                    loop {
                        // SAFETY: each entry is terminated and a final empty entry ends the block.
                        let item = unsafe { ws(ptr) };
                        if item.is_empty() {
                            break;
                        }
                        let value = decode(item)?;
                        let (key, val) =
                            value.split_once('=').ok_or(io::ErrorKind::InvalidInput)?;
                        cmd.env(key, val);
                        ptr = ptr.wrapping_add(item.len() + 1);
                    }
                }
                let pid = controller::current()
                    .ok_or(io::ErrorKind::InvalidInput)?
                    .launch(cmd)?;
                // SAFETY: caller guarantees writable output. Linux callers wait by PID.
                unsafe {
                    out.write(ProcessInformation {
                        process: std::ptr::null_mut(),
                        thread: std::ptr::null_mut(),
                        pid,
                        tid: pid,
                    });
                }
                Ok(())
            })()
            .map_err(code),
        )
    })
}

pub fn proxy_main() -> ExitCode {
    const USAGE: &str = "usage: usvfs_proxy --instance NAME --executable PATH [args...]";
    let mut args = std::env::args_os().skip(1);
    let option = args.next();
    if option.as_deref() == Some("--help".as_ref()) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let run = || -> io::Result<ExitCode> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, USAGE);
        if option.as_deref() != Some("--instance".as_ref()) {
            return Err(invalid());
        }
        let name = args
            .next()
            .and_then(|s| s.into_string().ok())
            .ok_or_else(invalid)?;
        if name.len() > 64 || args.next().as_deref() != Some("--executable".as_ref()) {
            return Err(invalid());
        }
        let mut cmd = Command::new(args.next().ok_or_else(invalid)?);
        cmd.args(args);
        let mut p = UsvfsParameters::default();
        p.set_instance(&name);
        connect(&p, false).map_err(|n| io::Error::from_raw_os_error(n as i32))?;
        let pid = controller::current().unwrap().launch(cmd)?;
        let mut status = 0;
        loop {
            // SAFETY: wait on our own child with writable status storage.
            if unsafe { libc::waitpid(pid as i32, &mut status, 0) } >= 0 {
                break;
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
        Ok(ExitCode::from(if libc::WIFEXITED(status) {
            libc::WEXITSTATUS(status)
        } else {
            128 + libc::WTERMSIG(status)
        } as u8))
    };
    let result = run();
    controller::disconnect();
    result.unwrap_or_else(|e| {
        eprintln!("usvfs_proxy: {e}");
        ExitCode::FAILURE
    })
}

#[test]
fn quoted_arguments() {
    assert_eq!(
        arguments(r#""my game" "" "a b" c\"d "tail\\""#),
        ["my game", "", "a b", "c\"d", "tail\\"]
    );
}
