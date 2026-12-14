//! Operating system identity and platform-specific extensions.
#[cfg(target_os = "linux")]
pub mod linux;
pub mod windows;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Os {
    Windows,
    Linux,
    MacOs,
}

impl Os {
    pub const NATIVE: Self = if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "linux") {
        Os::Linux
    } else if cfg!(target_os = "macos") {
        Os::MacOs
    } else {
        panic!("unrecognized OS")
    };
}
