// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/usvfs.cpp
// - src/usvfs_dll/hookcontext.cpp

//! Controller side (the process that calls `usvfsCreateVFS`, i.e. MO2).
//!
//! Owns the mutable [`OverlayBuilder`]. Link calls only mutate the builder
//! and mark it dirty; a background thread publishes a new immutable
//! snapshot generation once the burst of link calls settles (and
//! `usvfsCreateProcessHooked` publishes synchronously), so linking N files
//! costs O(N) instead of O(N^2) re-serialisation.

mod copies;
mod link;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, RwLock};
use vfs_core::{LinkError, OverlayBuilder, Snapshot};
use vfs_path::fold;
use vfs_win::shm::Mapping;

use crate::delta::DeltaLog;
use crate::log::{debug, info, warning};
use crate::params::UsvfsParameters;
use crate::shared::{Control, SharedConfig, snapshot_name};

pub const LINKFLAG_FAILIFEXISTS: u32 = 0x1;
pub const LINKFLAG_MONITORCHANGES: u32 = 0x2;
pub const LINKFLAG_CREATETARGET: u32 = 0x4;
pub const LINKFLAG_RECURSIVE: u32 = 0x8;
pub const LINKFLAG_FAILIFSKIPPED: u32 = 0x10;
/// Not in usvfs, far from its flags. With `LINKFLAG_CREATETARGET`: a file that
/// another link provides is copied into this directory before it is changed.
pub const LINKFLAG_COPYONWRITE: u32 = 0x1000_0000;

/// Every flag a link understands.
pub const LINKFLAGS: u32 = LINKFLAG_FAILIFEXISTS
    | LINKFLAG_MONITORCHANGES
    | LINKFLAG_CREATETARGET
    | LINKFLAG_RECURSIVE
    | LINKFLAG_FAILIFSKIPPED
    | LINKFLAG_COPYONWRITE;

/// Win32 error codes used by the API.
pub mod err {
    pub const ERROR_FILE_NOT_FOUND: u32 = 2;
    pub const ERROR_PATH_NOT_FOUND: u32 = 3;
    pub const ERROR_INVALID_DATA: u32 = 13;
    pub const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
    pub const ERROR_FILE_EXISTS: u32 = 80;
    pub const ERROR_INVALID_PARAMETER: u32 = 87;
    pub const ERROR_DIRECTORY: u32 = 267;
}

fn link_error_code(e: &LinkError) -> u32 {
    match e {
        LinkError::InvalidPath => err::ERROR_INVALID_PARAMETER,
        LinkError::PathNotFound => err::ERROR_PATH_NOT_FOUND,
        LinkError::AlreadyExists => err::ERROR_FILE_EXISTS,
        LinkError::NotADirectory => err::ERROR_DIRECTORY,
    }
}

struct State {
    builder: OverlayBuilder,
    /// Folded file suffixes skipped while linking.
    skip_suffixes: Vec<Vec<u16>>,
    /// Folded directory names skipped while linking.
    skip_dirs: Vec<Vec<u16>>,
    config: SharedConfig,
    dirty: bool,
    last_change: Instant,
    /// Latest published generation (kept open so new processes can map it).
    published: Option<Mapping>,
    /// Delta log of the current epoch (kept open for the instance lifetime).
    delta: Option<DeltaLog>,
}

pub struct Controller {
    pub params: RwLock<UsvfsParameters>,
    pub control: Control,
    state: Mutex<State>,
    wake: Condvar,
    stop: AtomicBool,
}

static CURRENT: RwLock<Option<Arc<Controller>>> = RwLock::new(None);
static PUBLISHER: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

pub fn current() -> Option<Arc<Controller>> {
    CURRENT.read().clone()
}

/// `usvfsConnectVFS` / `usvfsCreateVFS`.
pub fn connect(params: &UsvfsParameters, reset: bool) -> Result<(), u32> {
    disconnect();
    let instance = params.instance().to_owned();
    let control = Control::create(&instance).map_err(|e| e.0)?;
    control.block().user_count.fetch_add(1, Ordering::AcqRel);
    control.write_params(params);

    // Connecting to an existing instance imports its published tree.
    let mut builder = OverlayBuilder::new();
    let mut config = SharedConfig::default();
    let mut published = None;
    if !reset && let Some((map, b, c)) = load_published(&control, &instance) {
        builder = b;
        config = c;
        published = Some(map);
    }
    let delta = open_delta(&control, &instance, reset);
    let ctrl = Arc::new(Controller {
        params: RwLock::new(*params),
        control,
        state: Mutex::new(State {
            builder,
            skip_suffixes: Vec::new(),
            skip_dirs: Vec::new(),
            config,
            dirty: reset,
            last_change: Instant::now(),
            published,
            delta,
        }),
        wake: Condvar::new(),
        stop: AtomicBool::new(false),
    });
    if reset {
        ctrl.publish();
    }
    *CURRENT.write() = Some(ctrl.clone());
    let weak = Arc::downgrade(&ctrl);
    *PUBLISHER.lock() = Some(std::thread::spawn(move || publisher_loop(weak)));
    info!("connected to vfs instance {instance} (reset: {reset})");
    Ok(())
}

/// Keep the current delta log open, or start a new epoch (`fresh`, or no
/// epoch yet).
fn open_delta(control: &Control, instance: &str, fresh: bool) -> Option<DeltaLog> {
    let b = control.block();
    let cur = b.delta_epoch.load(Ordering::Acquire);
    if !fresh
        && cur != 0
        && let Ok(log) = DeltaLog::create(instance, cur)
    {
        return Some(log);
    }
    let epoch = cur + 1;
    match DeltaLog::create(instance, epoch) {
        Ok(log) => {
            b.delta_epoch.store(epoch, Ordering::Release);
            Some(log)
        }
        Err(e) => {
            warning!("cannot create delta log {epoch}: {e}");
            None
        }
    }
}

fn load_published(
    control: &Control,
    instance: &str,
) -> Option<(Mapping, OverlayBuilder, SharedConfig)> {
    let generation = control.generation();
    if generation == 0 {
        return None;
    }
    let len = control.block().snapshot_len.load(Ordering::Acquire) as usize;
    let map = Mapping::open(&snapshot_name(instance, generation), len, false).ok()?;
    // SAFETY: snapshot generations are immutable once published.
    let bytes = unsafe { map.bytes() };
    let snap = Snapshot::from_bytes(bytes).ok()?;
    let builder = OverlayBuilder::from_snapshot(&snap);
    let config = SharedConfig::decode(snap.extra());
    Some((map, builder, config))
}

/// `usvfsDisconnectVFS`.
pub fn disconnect() {
    let old = CURRENT.write().take();
    if let Some(c) = old {
        c.stop.store(true, Ordering::Release);
        c.wake.notify_all();
        c.control.block().user_count.fetch_sub(1, Ordering::AcqRel);
        if let Some(h) = PUBLISHER.lock().take() {
            let _ = h.join();
        }
        c.remove_unchanged_copies(&c.state.lock());
        debug!("vfs disconnected");
    }
}

fn publisher_loop(weak: std::sync::Weak<Controller>) {
    const SETTLE: Duration = Duration::from_millis(50);
    loop {
        let Some(c) = weak.upgrade() else { return };
        if c.stop.load(Ordering::Acquire) {
            return;
        }
        let mut st = c.state.lock();
        if st.dirty && st.last_change.elapsed() >= SETTLE {
            drop(st);
            c.publish();
            continue;
        }
        let timeout = if st.dirty {
            SETTLE
        } else {
            Duration::from_millis(500)
        };
        c.wake.wait_for(&mut st, timeout);
    }
}

fn is_inverse_candidate(source: &[u16]) -> bool {
    let f = fold(source);
    let ext = |e: &str| {
        let e: Vec<u16> = e.encode_utf16().collect();
        f.ends_with(&e)
    };
    ext(".EXE") || ext(".DLL")
}

impl Controller {
    fn touch(st: &mut State) {
        st.dirty = true;
        st.last_change = Instant::now();
    }

    fn changed(&self, st: &mut State) {
        Self::touch(st);
        self.wake.notify_all();
    }

    /// Publish a new generation if anything changed.
    pub fn publish(&self) {
        let mut st = self.state.lock();
        if !st.dirty && st.published.is_some() {
            return;
        }
        let instance = self.params.read().instance().to_owned();
        let generation = self.control.generation() + 1;
        let blob = st
            .builder
            .build(generation, &st.config.encode(), &is_inverse_candidate);
        let map = match Mapping::create(&snapshot_name(&instance, generation), blob.len()) {
            Ok(m) => m,
            Err(e) => {
                warning!("failed to publish snapshot generation {generation}: {e}");
                return;
            }
        };
        // SAFETY: freshly created mapping of exactly blob.len() bytes that
        // no other process knows about until `generation` is stored below.
        unsafe {
            std::ptr::copy_nonoverlapping(blob.as_bytes().as_ptr(), map.as_ptr(), blob.len())
        };
        let b = self.control.block();
        b.snapshot_len.store(blob.len() as u64, Ordering::Release);
        b.generation.store(generation, Ordering::Release);
        st.published = Some(map);
        st.dirty = false;
        debug!(
            "published generation {generation}: {} nodes, {} bytes",
            st.builder.len(),
            blob.len()
        );
    }

    pub fn clear_mappings(&self) {
        let mut st = self.state.lock();
        self.remove_unchanged_copies(&st);
        st.builder.clear();
        // Runtime changes of the last session are relinked by the caller.
        let instance = self.params.read().instance().to_owned();
        st.delta = open_delta(&self.control, &instance, true);
        self.changed(&mut st);
    }

    /// Call before the snapshot or the delta log of the session is dropped.
    fn remove_unchanged_copies(&self, st: &State) {
        let (Some(published), Some(delta)) = (&st.published, &st.delta) else {
            return;
        };
        if !self.control.live_processes().is_empty() {
            return;
        }
        // SAFETY: `publish` built it or `load_published` validated it, and
        // published generations are immutable.
        let snapshot = unsafe { Snapshot::from_validated(published.bytes()) };
        copies::remove_unchanged(snapshot, delta);
    }

    pub fn dump(&self) -> String {
        self.state.lock().builder.dump()
    }

    pub fn config(&self) -> SharedConfig {
        self.state.lock().config.clone()
    }

    pub fn update_config(&self, f: impl FnOnce(&mut SharedConfig)) {
        let mut st = self.state.lock();
        f(&mut st.config);
        self.changed(&mut st);
    }

    pub fn add_skip_suffix(&self, s: &[u16]) {
        self.state.lock().skip_suffixes.push(fold(s));
    }

    pub fn clear_skip_suffixes(&self) {
        self.state.lock().skip_suffixes.clear();
    }

    pub fn add_skip_directory(&self, s: &[u16]) {
        self.state.lock().skip_dirs.push(fold(s));
    }

    pub fn clear_skip_directories(&self) {
        self.state.lock().skip_dirs.clear();
    }
}
