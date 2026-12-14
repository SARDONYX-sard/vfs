#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    vfs::os::windows::proxy_main()
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    vfs::os::linux::proxy_main()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() -> std::process::ExitCode {
    eprintln!("usvfs_proxy is unsupported on this platform");
    std::process::ExitCode::FAILURE
}
