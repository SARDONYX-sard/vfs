#[cfg(any(windows, target_os = "linux"))]
mod workload;

#[cfg(any(windows, target_os = "linux"))]
fn main() {
    workload::run()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() -> std::process::ExitCode {
    eprintln!("No benchmark backend for {}", std::env::consts::OS);
    std::process::ExitCode::FAILURE
}
