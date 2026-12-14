#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
mod windows;
#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows::main()
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, ExitCode};
    use usvfs_x64::linux::{LINKFLAG_CREATETARGET, LINKFLAG_RECURSIVE, Link, Usvfs};
    const USAGE: &str = "Usage: usvfs --data DIR [--mod DIR | --file SOURCE NAME | --overwrite DIR]... -- COMMAND [ARG ...]";
    fn launch() -> Result<u8, String> {
        let mut args = std::env::args_os().skip(1);
        let mut data = None;
        let mut linked = false;
        let vfs = Usvfs::new();
        while let Some(option) = args.next() {
            if option == "--help" {
                println!("{USAGE}");
                return Ok(0);
            }
            if option == "--" {
                if !linked {
                    return Err(USAGE.into());
                }
                let mut cmd = Command::new(args.next().ok_or(USAGE)?);
                cmd.args(args);
                let status = vfs
                    .run(cmd, None)
                    .map_err(|e| format!("launch or overlay setup failed: {e}"))?;
                return Ok(status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
                    as u8);
            }
            let source = std::path::PathBuf::from(args.next().ok_or(USAGE)?);
            if option == "--data" {
                if data.is_some() && !linked {
                    return Err(USAGE.into());
                }
                data = Some(source);
                linked = false;
                continue;
            }
            let destination = data.clone().ok_or(USAGE)?;
            let link = if option == "--file" {
                let name = std::path::PathBuf::from(args.next().ok_or(USAGE)?);
                if name.file_name() != Some(name.as_os_str()) {
                    return Err("expected a single file name".into());
                }
                Link::File {
                    source,
                    destination: destination.join(name),
                    flags: 0,
                }
            } else {
                let flags = if option == "--mod" {
                    LINKFLAG_RECURSIVE
                } else if option == "--overwrite" {
                    LINKFLAG_CREATETARGET | LINKFLAG_RECURSIVE
                } else {
                    return Err(USAGE.into());
                };
                Link::Dir {
                    source,
                    destination,
                    flags,
                }
            };
            vfs.link(&link).map_err(|e| format!("{link:?}: {e}"))?;
            linked = true;
        }
        Err(USAGE.into())
    }
    match launch() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
