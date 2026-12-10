//! Hooked-process side: state shared by all detours.
//!
//! Hot path per hooked call:
//! 1. thread-local reentrancy guard
//! 2. one atomic load of the control block generation + one `ArcSwap` load
//! 3. UTF-16 path fold + hash into thread-local scratch buffers
//! 4. one open-addressing probe in the mapped snapshot
//!
//! No locks, no allocation, no per-layer probing.

pub mod changes;
pub mod dir;
pub mod handles;
pub mod hooks;

use std::cell::{Cell, RefCell};
use std::sync::{Arc, OnceLock};

use arc_swap::ArcSwap;
use parking_lot::Mutex;
use vfs_core::Snapshot;
use vfs_win::nt::HANDLE;
use vfs_win::shm::Mapping;

use crate::delta;
use crate::log::{info, warning};
use crate::params::UsvfsParameters;
use crate::shared::{Control, SharedConfig, snapshot_name};

/// One mapped snapshot generation.
pub struct SnapView {
    map: Option<Mapping>,
    pub generation: u64,
    pub config: SharedConfig,
}

impl SnapView {
    fn empty() -> Self {
        SnapView {
            map: None,
            generation: 0,
            config: SharedConfig::default(),
        }
    }

    /// `None` when no snapshot has been published yet.
    pub fn snapshot(&self) -> Option<Snapshot<'_>> {
        let m = self.map.as_ref()?;
        // SAFETY: the mapping was validated with `Snapshot::from_bytes` when
        // this view was created, and published generations are immutable.
        Some(unsafe { Snapshot::from_validated(m.bytes()) })
    }
}

pub struct Runtime {
    pub params: UsvfsParameters,
    instance: String,
    control: Control,
    view: ArcSwap<SnapView>,
    refresh_lock: Mutex<()>,
    pub dirs: dir::DirTable,
    /// Handles opened through a redirect.
    pub files: handles::HandleTable,
    /// Runtime changes shared through the delta log.
    pub changes: changes::Changes,
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

#[inline]
pub fn get() -> Option<&'static Runtime> {
    RUNTIME.get()
}

impl Runtime {
    fn new(params: UsvfsParameters) -> Result<Runtime, String> {
        let instance = params.instance().to_owned();
        let control = Control::open(&instance)
            .map_err(|e| format!("cannot open vfs instance {instance}: {e}"))?;
        let rt = Runtime {
            params,
            control,
            view: ArcSwap::from_pointee(SnapView::empty()),
            refresh_lock: Mutex::new(()),
            dirs: dir::DirTable::default(),
            files: handles::HandleTable::default(),
            changes: changes::Changes::new(&instance, handles::current_process_id()),
            instance,
        };
        rt.refresh();
        Ok(rt)
    }

    /// The current snapshot view (remaps if the controller published a newer
    /// generation) after catching up with the runtime changes.
    #[inline]
    pub fn view(&self) -> Arc<SnapView> {
        self.sync();
        let cur = self.view.load_full();
        if self.control.generation() == cur.generation {
            return cur;
        }
        self.refresh();
        self.view.load_full()
    }

    /// Catch up with the runtime changes and adopt the handles other
    /// processes duplicated into this one. Two atomic loads when nothing
    /// changed; call it before looking a handle up.
    #[inline]
    pub fn sync(&self) {
        if self.changes.sync(&self.control) {
            self.import_handles();
        }
    }

    #[cold]
    fn import_handles(&self) {
        let view = self.view.load_full();
        for g in self.changes.take_grants() {
            let h = g.handle as usize as HANDLE;
            let is_dir = g.flags & delta::FLAG_DIR != 0;
            if g.flags & delta::FLAG_LISTING != 0
                && let Some(snap) = view.snapshot()
            {
                let folded = vfs_path::fold(&g.virtual_path);
                if let Some(node) = snap.lookup(&folded).filter(|n| n.is_dir()) {
                    self.dirs.insert(
                        h,
                        &g.virtual_path,
                        &folded,
                        node.index(),
                        view.clone(),
                        g.flags & delta::FLAG_VIRTUAL_ONLY != 0,
                    );
                }
            }
            if g.flags & delta::FLAG_REDIRECTED != 0 {
                self.files.insert(
                    h,
                    handles::Tracked {
                        virtual_path: g.virtual_path,
                        real_path: g.real_path,
                        is_dir,
                        delete_intent: g.flags & delta::FLAG_DELETE_INTENT != 0,
                    },
                );
            }
        }
    }

    /// Hand a tracked handle that was duplicated into `target` over to that
    /// process. `None` file and dir: nothing to hand over.
    pub fn grant_handle(
        &self,
        target: delta::ProcessId,
        handle: HANDLE,
        file: Option<&handles::Tracked>,
        dir: Option<&dir::DirState>,
    ) {
        let mut flags = 0;
        let (virtual_path, real_path): (&[u16], &[u16]) = match (file, dir) {
            (Some(t), _) => {
                flags |= delta::FLAG_REDIRECTED;
                if t.is_dir {
                    flags |= delta::FLAG_DIR;
                }
                if t.delete_intent {
                    flags |= delta::FLAG_DELETE_INTENT;
                }
                (&t.virtual_path, &t.real_path)
            }
            (None, Some(d)) => (&d.virtual_path, &[]),
            (None, None) => return,
        };
        if let Some(d) = dir {
            flags |= delta::FLAG_LISTING | delta::FLAG_DIR;
            if d.is_virtual_only() {
                flags |= delta::FLAG_VIRTUAL_ONLY;
            }
        }
        let grant = delta::HandleGrant {
            process: target,
            handle: handle as usize as u64,
            real_path,
        };
        if !self
            .changes
            .grant(&self.control, &grant, flags, virtual_path)
        {
            warning!(
                "cannot hand a duplicated handle over to process {}",
                target.pid
            );
        }
    }

    fn refresh(&self) {
        let _g = self.refresh_lock.lock();
        for _ in 0..8 {
            let generation = self.control.generation();
            if generation == self.view.load().generation {
                return;
            }
            if generation == 0 {
                return;
            }
            let Ok(map) = Mapping::open(&snapshot_name(&self.instance, generation), 0, false)
            else {
                // Superseded and already closed by the controller: retry.
                continue;
            };
            // SAFETY: published generations are immutable.
            let parsed = Snapshot::from_bytes(unsafe { map.bytes() }).map(|s| {
                (
                    s.generation(),
                    s.node_count(),
                    SharedConfig::decode(s.extra()),
                )
            });
            match parsed {
                Ok((g, nodes, config)) if g == generation => {
                    self.view.store(Arc::new(SnapView {
                        map: Some(map),
                        generation,
                        config,
                    }));
                    info!("mapped snapshot generation {generation} ({nodes} nodes)");
                    return;
                }
                Ok(_) => continue,
                Err(e) => {
                    warning!("snapshot generation {generation} rejected: {e}");
                    return;
                }
            }
        }
    }

    /// Record a runtime change (see [`changes`]); `source == None` removes
    /// the virtual mapping of `virtual_path`.
    pub fn record_change(&self, virtual_path: &[u16], source: Option<&[u16]>, is_dir: bool) {
        if self
            .changes
            .record(&self.control, virtual_path, source, is_dir)
        {
            self.import_handles();
        }
    }

    /// Current parameters (the controller may update them at runtime).
    pub fn live_params(&self) -> UsvfsParameters {
        self.control.read_params()
    }
}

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

// ---------------------------------------------------------------------------
// Initialisation (InitHooks)
// ---------------------------------------------------------------------------

/// Called by the injection stub: `void __cdecl InitHooks(LPVOID, size_t)`.
///
/// # Safety
/// `user_data` must point to `user_data_size` readable bytes containing a
/// `usvfsParameters`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitHooks(user_data: *const std::ffi::c_void, user_data_size: usize) {
    let r = std::panic::catch_unwind(|| {
        if user_data.is_null() || user_data_size < size_of::<UsvfsParameters>() {
            return;
        }
        // SAFETY: caller contract; unaligned read of a POD struct.
        let params = unsafe { std::ptr::read_unaligned(user_data as *const UsvfsParameters) };
        init(params);
    });
    if r.is_err() {
        crate::log::error!("panic during InitHooks");
    }
}

fn init(params: UsvfsParameters) {
    crate::log::set_level(params.level());
    crate::crash::install_handler(params.crash_dumps_type, params.crash_dumps_dir());
    if params.debug_mode {
        // SAFETY: trivial FFI.
        while unsafe { windows_sys::Win32::System::Diagnostics::Debug::IsDebuggerPresent() } == 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    if params.delay_process_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(
            params.delay_process_ms as u64,
        ));
    }
    if RUNTIME.get().is_some() {
        info!("InitHooks called twice; ignoring");
        return;
    }
    let rt = match Runtime::new(params) {
        Ok(rt) => rt,
        Err(e) => {
            crate::log::error!("{e}");
            return;
        }
    };
    // SAFETY: trivial FFI.
    let pid = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessId() };
    rt.control.register_process(pid);
    let rt = RUNTIME.get_or_init(|| rt);

    if let Err(e) = hooks::install() {
        crate::log::error!("failed to install hooks: {e}");
        return;
    }
    info!(
        "hooks installed in process {pid} (instance {})",
        rt.instance
    );

    // Force-load libraries configured for this executable.
    let exe = vfs_win::process::module_path(None).unwrap_or_default();
    let name = exe.rsplit(|&u| u == vfs_path::SEP).next().unwrap_or(&[]);
    for lib in rt.view().config.libraries_for(name) {
        let w = vfs_win::wide_units(&lib);
        // SAFETY: NUL-terminated path.
        let h = unsafe {
            windows_sys::Win32::System::LibraryLoader::LoadLibraryExW(
                w.as_ptr(),
                std::ptr::null_mut(),
                0,
            )
        };
        if h.is_null() {
            crate::log::error!("failed to force load {}", vfs_path::display(&lib));
        } else {
            info!("force loaded {}", vfs_path::display(&lib));
        }
    }
}
