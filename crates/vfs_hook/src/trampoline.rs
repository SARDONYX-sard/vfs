//! Building the relay and the trampoline of a hook.

use std::ffi::c_void;

use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Decoder, DecoderOptions, FlowControl, Instruction,
    InstructionBlock,
};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::near_alloc::SLOT_SIZE;
use crate::{BITNESS, HookError, JMP_REL32_LEN, RELAY_LEN};

/// Decode whole instructions from the start of `code` (located at `ip`)
/// until at least [`JMP_REL32_LEN`] bytes are covered. Returns them and their
/// total length, which is what the patch overwrites.
///
/// Fails if one of them branches back into the overwritten bytes: after the
/// patch, that branch would land in the middle of our `jmp`.
pub(crate) fn decode_prologue(
    code: &[u8],
    ip: u64,
) -> Result<(Vec<Instruction>, usize), HookError> {
    let mut decoder = Decoder::with_ip(BITNESS, code, ip, DecoderOptions::NONE);
    let mut instrs: Vec<Instruction> = Vec::new();
    let mut len = 0usize;
    while len < JMP_REL32_LEN {
        if !decoder.can_decode() {
            return Err(HookError::Decode);
        }
        let ins = decoder.decode();
        if ins.is_invalid() {
            return Err(HookError::Decode);
        }
        len += ins.len();
        instrs.push(ins);
    }
    let end = ip + len as u64;
    let branches_inside = instrs.iter().any(|ins| {
        matches!(
            ins.flow_control(),
            FlowControl::UnconditionalBranch | FlowControl::ConditionalBranch | FlowControl::Call
        ) && ins.near_branch_target() > ip
            && ins.near_branch_target() < end
    });
    if branches_inside {
        return Err(HookError::UnsupportedPrologue);
    }
    Ok((instrs, len))
}

/// Write the relay (x86_64 only) and the trampoline into `slot`: the
/// relocated `instrs`, then a jump back to `resume` (the first byte after
/// the patch). Returns the trampoline's address.
///
/// # Safety
/// `slot` must be an exclusively owned, writable and executable block of
/// [`SLOT_SIZE`] bytes.
pub(crate) unsafe fn build(
    slot: *mut u8,
    instrs: &[Instruction],
    resume: u64,
    detour: *const c_void,
) -> Result<*mut u8, HookError> {
    let tramp = if BITNESS == 64 {
        // SAFETY: the relay fits at the start of the slot (caller contract).
        unsafe { write_abs_jmp(slot, detour as u64) };
        // SAFETY: still inside the slot.
        unsafe { slot.add(RELAY_LEN) }
    } else {
        slot
    };
    // Re-encode the copied instructions for their new address: iced fixes
    // RIP-relative operands and relative branches.
    let encoded = BlockEncoder::encode(
        BITNESS,
        InstructionBlock::new(instrs, tramp as u64),
        BlockEncoderOptions::NONE,
    )
    .map_err(|e| HookError::Relocate(e.to_string()))?;
    let body = encoded.code_buffer;
    let tail = if BITNESS == 64 { 14 } else { 5 };
    if (tramp as usize - slot as usize) + body.len() + tail > SLOT_SIZE {
        return Err(HookError::Relocate("trampoline too large".into()));
    }
    // SAFETY: bounds checked just above.
    unsafe {
        std::ptr::copy_nonoverlapping(body.as_ptr(), tramp, body.len());
        let back = tramp.add(body.len());
        if BITNESS == 64 {
            write_abs_jmp(back, resume);
        } else {
            write_rel_jmp(back, resume as usize);
        }
        FlushInstructionCache(GetCurrentProcess(), slot as *const c_void, SLOT_SIZE);
    }
    Ok(tramp)
}

/// `jmp qword ptr [rip+0]; dq addr`: an absolute jump, 14 bytes.
///
/// # Safety
/// `at` must be writable for 14 bytes.
unsafe fn write_abs_jmp(at: *mut u8, addr: u64) {
    let mut b = [0u8; 14];
    b[0] = 0xFF;
    b[1] = 0x25;
    b[6..14].copy_from_slice(&addr.to_le_bytes());
    // SAFETY: caller contract.
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), at, 14) };
}

/// `jmp rel32`: a relative jump, 5 bytes.
///
/// # Safety
/// `at` must be writable for 5 bytes.
unsafe fn write_rel_jmp(at: *mut u8, addr: usize) {
    let rel = (addr as i64 - (at as i64 + 5)) as i32;
    let mut b = [0xE9u8, 0, 0, 0, 0];
    b[1..5].copy_from_slice(&rel.to_le_bytes());
    // SAFETY: caller contract.
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), at, 5) };
}
