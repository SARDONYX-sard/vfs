//! Target identity shared by the runtime and distribution tooling.
//! Pointer width alone cannot distinguish x86 from ARM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cpu {
    X86,
    X86_64,
    Arm,
    Aarch64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Os {
    Windows,
    Linux,
    MacOs,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target {
    pub cpu: Cpu,
    pub os: Os,
}

impl Target {
    pub const NATIVE: Self = Self {
        cpu: if cfg!(target_arch = "x86") {
            Cpu::X86
        } else if cfg!(target_arch = "x86_64") {
            Cpu::X86_64
        } else if cfg!(target_arch = "arm") {
            Cpu::Arm
        } else if cfg!(target_arch = "aarch64") {
            Cpu::Aarch64
        } else {
            panic!("unrecognized CPU")
        },
        os: if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "linux") {
            Os::Linux
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            panic!("unrecognized OS")
        },
    };

    /// Parse Rust target triples accepted by the project.
    pub fn from_triple(triple: &str) -> Option<Self> {
        let (arch, rest) = triple.split_once('-')?;
        let cpu = match arch {
            "i686" => Cpu::X86,
            "x86_64" => Cpu::X86_64,
            "arm" | "armv7" => Cpu::Arm,
            "aarch64" => Cpu::Aarch64,
            _ => return None,
        };
        let os = match rest {
            "pc-windows-msvc" => Os::Windows,
            "apple-darwin" => Os::MacOs,
            "unknown-linux-gnu"
            | "unknown-linux-musl"
            | "unknown-linux-gnueabihf"
            | "unknown-linux-musleabihf" => Os::Linux,
            _ => return None,
        };
        Some(Self { cpu, os })
    }

    pub const fn windows_binaries(self) -> Option<WindowsBinaries> {
        match (self.os, self.cpu) {
            (Os::Windows, Cpu::X86) => Some(WindowsBinaries {
                dll: "usvfs_x86.dll",
                proxy: "usvfs_proxy_x86.exe",
                other_proxy: "usvfs_proxy_x64.exe",
            }),
            (Os::Windows, Cpu::X86_64) => Some(WindowsBinaries {
                dll: "usvfs_x64.dll",
                proxy: "usvfs_proxy_x64.exe",
                other_proxy: "usvfs_proxy_x86.exe",
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WindowsBinaries {
    pub dll: &'static str,
    pub proxy: &'static str,
    pub other_proxy: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn architecture_and_os_are_independent() {
        for (triple, cpu, os) in [
            ("i686-unknown-linux-musl", Cpu::X86, Os::Linux),
            ("x86_64-unknown-linux-gnu", Cpu::X86_64, Os::Linux),
            ("armv7-unknown-linux-musleabihf", Cpu::Arm, Os::Linux),
            ("aarch64-unknown-linux-musl", Cpu::Aarch64, Os::Linux),
            ("aarch64-apple-darwin", Cpu::Aarch64, Os::MacOs),
            ("x86_64-apple-darwin", Cpu::X86_64, Os::MacOs),
        ] {
            assert_eq!(Target::from_triple(triple), Some(Target { cpu, os }));
        }
        assert!(
            Target::from_triple("aarch64-pc-windows-msvc")
                .unwrap()
                .windows_binaries()
                .is_none()
        );
        assert!(Target::from_triple("x86_64-unknown-linux-gnu/..").is_none());
    }

    #[test]
    fn proxy_targets_the_other_architecture() {
        let binaries = |triple| {
            Target::from_triple(triple)
                .unwrap()
                .windows_binaries()
                .unwrap()
        };
        let x86 = binaries("i686-pc-windows-msvc");
        let x64 = binaries("x86_64-pc-windows-msvc");
        assert_eq!(x86.proxy, x64.other_proxy);
        assert_eq!(x64.proxy, x86.other_proxy);
    }
}
