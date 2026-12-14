//! Native command-line frontend. Platform code owns the child process setup.
use std::process::ExitCode;

#[cfg(any(target_os = "linux", test))]
mod args;

#[cfg(target_os = "linux")]
fn launch() -> Result<u8, String> {
    use std::os::unix::process::ExitStatusExt;
    use vfs::os::linux::UsvfsExt;
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|s| s == "--help") {
        println!("{}", args::USAGE);
        return Ok(0);
    }
    let (links, cmd) = args::parse(args)?;
    let mut vfs = vfs::Usvfs::new();
    vfs.link_all(&links).map_err(|e| e.to_string())?;
    let status = vfs
        .run(cmd, None)
        .map_err(|e| format!("launch or overlay setup failed: {e}"))?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8)
}

#[cfg(not(target_os = "linux"))]
fn launch() -> Result<u8, String> {
    Err("The native launcher currently requires Linux.".into())
}

fn main() -> ExitCode {
    match launch() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
