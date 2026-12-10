//! Per-thread state of the detours: the re-entrancy guard and scratch
//! buffers.

use std::cell::{Cell, RefCell};

// ---------------------------------------------------------------------------
// Reentrancy guard and scratch buffers
// ---------------------------------------------------------------------------

thread_local! {
    static IN_HOOK: Cell<bool> = const { Cell::new(false) };
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

/// Marks the current thread as inside a detour; nested hooked calls made by
/// our own code go straight to the original functions.
pub struct HookGuard(());

impl HookGuard {
    #[inline]
    pub fn enter() -> Option<HookGuard> {
        IN_HOOK
            .try_with(|f| {
                if f.get() {
                    None
                } else {
                    f.set(true);
                    Some(HookGuard(()))
                }
            })
            .ok()
            .flatten()
    }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        let _ = IN_HOOK.try_with(|f| f.set(false));
    }
}

/// Per-thread reusable buffers (no allocation in steady state).
#[derive(Default)]
pub struct Scratch {
    /// Virtual DOS path, original case.
    pub dos: Vec<u16>,
    /// Folded lookup key.
    pub folded: Vec<u16>,
    /// Redirect target (NT form).
    pub target: Vec<u16>,
    /// Misc.
    pub tmp: Vec<u16>,
}

/// Run `f` with this thread's scratch buffers; `None` if unavailable.
pub fn with_scratch<R>(f: impl FnOnce(&mut Scratch) -> R) -> Option<R> {
    SCRATCH
        .try_with(|s| s.try_borrow_mut().ok().map(|mut s| f(&mut s)))
        .ok()
        .flatten()
}
