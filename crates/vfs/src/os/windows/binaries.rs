//! Shared artifact names for the Windows runtime and distribution tools.
use crate::arch::Cpu;

impl WindowsBinaries {
    pub const fn for_cpu(cpu: Cpu) -> Option<WindowsBinaries> {
        match cpu {
            Cpu::X86 => Some(WindowsBinaries {
                dll: "usvfs_x86.dll",
                proxy: "usvfs_proxy_x86.exe",
                other_proxy: "usvfs_proxy_x64.exe",
            }),
            Cpu::X86_64 => Some(WindowsBinaries {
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
    fn proxy_targets_the_other_architecture() {
        assert!(WindowsBinaries::for_cpu(Cpu::Aarch64).is_none());
        let x86 = WindowsBinaries::for_cpu(Cpu::X86).unwrap();
        let x64 = WindowsBinaries::for_cpu(Cpu::X86_64).unwrap();
        assert_eq!(x86.proxy, x64.other_proxy);
        assert_eq!(x64.proxy, x86.other_proxy);
    }
}
