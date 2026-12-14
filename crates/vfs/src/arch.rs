//! Processor families supported by the build tools.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cpu {
    X86,
    X86_64,
    Arm,
    Aarch64,
}

impl Cpu {
    pub const NATIVE: Self = if cfg!(target_arch = "x86") {
        Cpu::X86
    } else if cfg!(target_arch = "x86_64") {
        Cpu::X86_64
    } else if cfg!(target_arch = "arm") {
        Cpu::Arm
    } else if cfg!(target_arch = "aarch64") {
        Cpu::Aarch64
    } else {
        panic!("unrecognized CPU")
    };
}
