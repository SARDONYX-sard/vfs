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
mod handover;
pub mod hooks;
mod init;
mod thread;

pub use thread::{HookGuard, Scratch, with_scratch};

use std::sync::{Arc, OnceLock};

use crate::overlay::Snapshot;
use crate::pal::windows::sys::shm::Mapping;
use arc_swap::ArcSwap;
use parking_lot::Mutex;

use crate::pal::windows::compat::log::{info, warning};
use crate::pal::windows::compat::params::UsvfsParameters;
use crate::pal::windows::compat::shared::{Control, SharedConfig, snapshot_name};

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
