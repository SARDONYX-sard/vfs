//! Controller side (the process that calls `usvfsCreateVFS`, i.e. MO2).
//!
//! Owns the mutable [`OverlayBuilder`]. Link calls only mutate the builder
//! and mark it dirty; a background thread publishes a new immutable
//! snapshot generation once the burst of link calls settles (and
//! `usvfsCreateProcessHooked` publishes synchronously), so linking N files
//! costs O(N) instead of O(N^2) re-serialisation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, RwLock};
use vfs_core::format::{ATTR_DIRECTORY, ATTR_NORMAL};
use vfs_core::{LinkError, Metadata, NodeFlags, OverlayBuilder, Snapshot};
use vfs_path::{SEP, fold, normalize_dos};
use vfs_win::fs;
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
        drop(c);
        if let Some(h) = PUBLISHER.lock().take() {
            let _ = h.join();
        }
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
        st.builder.clear();
        // Runtime changes of the last session are relinked by the caller.
        let instance = self.params.read().instance().to_owned();
        st.delta = open_delta(&self.control, &instance, true);
        self.changed(&mut st);
    }

    pub fn link_file(&self, source: &[u16], destination: &[u16], flags: u32) -> Result<(), u32> {
        let mut st = self.state.lock();
        let folded = fold(source);
        if st.skip_suffixes.iter().any(|s| folded.ends_with(s)) {
            debug!("file {} skipped (suffix)", vfs_path::display(source));
            return if flags & LINKFLAG_FAILIFSKIPPED != 0 {
                Err(err::ERROR_FILE_EXISTS)
            } else {
                Ok(())
            };
        }
        let src = normalize_dos(source).ok_or(err::ERROR_INVALID_PARAMETER)?;
        let meta = fs::metadata(&src).unwrap_or(Metadata {
            attributes: ATTR_NORMAL,
            ..Default::default()
        });
        let r = st.builder.link_file(
            &src,
            destination,
            meta,
            flags & LINKFLAG_FAILIFEXISTS != 0,
            &mut |p| fs::dir_metadata(p),
        );
        self.changed(&mut st);
        r.map(|_| ()).map_err(|e| link_error_code(&e))
    }

    pub fn link_directory(
        &self,
        source: &[u16],
        destination: &[u16],
        flags: u32,
    ) -> Result<(), u32> {
        if flags & LINKFLAG_FAILIFEXISTS != 0
            && normalize_dos(destination).is_some_and(|d| fs::metadata(&d).is_some())
        {
            return Err(err::ERROR_FILE_EXISTS);
        }
        let src = normalize_dos(source).ok_or(err::ERROR_INVALID_PARAMETER)?;
        let meta = fs::dir_metadata(&src).unwrap_or(Metadata {
            attributes: ATTR_DIRECTORY,
            ..Default::default()
        });
        let mut st = self.state.lock();
        let st = &mut *st;
        let id = st
            .builder
            .link_dir(
                &src,
                destination,
                meta,
                flags & LINKFLAG_CREATETARGET != 0,
                &mut |p| fs::dir_metadata(p),
            )
            .map_err(|e| link_error_code(&e))?;
        let mut result = Ok(());
        if flags & LINKFLAG_RECURSIVE != 0 {
            result = link_recursive(st, id, &src, flags);
        }
        Self::touch(st);
        self.wake.notify_all();
        result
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

/// Recursive part of `usvfsVirtualLinkDirectoryStatic`: enumerate the source
/// once and insert children directly under their parent id (no path
/// re-normalisation, no full-path hashing).
fn link_recursive(st: &mut State, parent: u32, source: &[u16], flags: u32) -> Result<(), u32> {
    let mut stack: Vec<(u32, Vec<u16>)> = vec![(parent, source.to_vec())];
    let mut child_src = Vec::new();
    while let Some((id, dir)) = stack.pop() {
        for e in fs::read_dir(&dir) {
            let folded = fold(&e.name);
            child_src.clear();
            child_src.extend_from_slice(&dir);
            child_src.push(SEP);
            child_src.extend_from_slice(&e.name);
            if e.is_dir() {
                if st.skip_dirs.contains(&folded) {
                    if flags & LINKFLAG_FAILIFSKIPPED != 0 {
                        return Err(err::ERROR_FILE_EXISTS);
                    }
                    continue;
                }
                let extra = if flags & LINKFLAG_CREATETARGET != 0 {
                    NodeFlags::CREATE_TARGET
                } else {
                    NodeFlags::empty()
                };
                let cid = st
                    .builder
                    .add_child(id, &e.name, true, Some(&child_src), e.meta, extra);
                stack.push((cid, child_src.clone()));
            } else {
                if st.skip_suffixes.iter().any(|s| folded.ends_with(s)) {
                    if flags & LINKFLAG_FAILIFSKIPPED != 0 {
                        return Err(err::ERROR_FILE_EXISTS);
                    }
                    continue;
                }
                st.builder.add_child(
                    id,
                    &e.name,
                    false,
                    Some(&child_src),
                    e.meta,
                    NodeFlags::empty(),
                );
            }
        }
    }
    Ok(())
}
