//! Target identity shared by the runtime and distribution tooling.
//! Pointer width alone cannot distinguish x86 from ARM.
pub use crate::{arch::Cpu, os::Os};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target {
    pub cpu: Cpu,
    pub os: Os,
}

impl Target {
    pub const NATIVE: Self = Self {
        cpu: Cpu::NATIVE,
        os: Os::NATIVE,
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
        assert!(Target::from_triple("x86_64-unknown-linux-gnu/..").is_none());
    }
}
