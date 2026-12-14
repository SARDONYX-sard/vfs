#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    vfs::os::windows::proxy_main()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!(
        "The cross-bitness proxy requires Windows. On Linux run cargo run -p usvfs -- --help"
    );
    std::process::ExitCode::FAILURE
}
