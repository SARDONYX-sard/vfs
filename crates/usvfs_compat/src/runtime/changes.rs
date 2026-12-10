//! This process's view of the shared delta log (`crate::delta`).
//!
//! Runtime changes take precedence over the snapshot:
//!
//! * **added** path: redirect to its physical location (files created through
//!   a create target, rename destinations). An added directory also redirects
//!   everything below it.
//! * **removed** path: the virtual mapping is gone (deleted or renamed away),
//!   the call goes to the real path as if the overlay had no entry. A removed
//!   directory hides its virtual subtree.
//!
//! The log also carries handles that a hooked process duplicated into another
//! one (`KIND_HANDLE`): the target process picks up the ones addressed to it
//! during the same replay, see [`Grant`].
//!
//! The hot path cost when nothing changed is two atomic loads.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use arc_swap::ArcSwapOption;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use vfs_path::SEP;

use crate::delta::{
    DeltaLog, FLAG_DIR, HandleGrant, KIND_ADD, KIND_HANDLE, KIND_REMOVE, ProcessId, Record,
};
use crate::shared::Control;

/// One runtime change.
#[derive(Debug, Clone)]
pub struct Change {
    /// Original-case virtual DOS path.
    pub virtual_path: Vec<u16>,
    /// Physical DOS path; `None` = removed.
    pub source: Option<Vec<u16>>,
    pub is_dir: bool,
}

/// Result of resolving a path against the runtime changes.
#[derive(Debug, PartialEq, Eq)]
pub enum Resolved {
    /// The virtual mapping was removed: use the real path, ignore the
    /// snapshot.
    Removed,
    /// Redirect to this physical DOS path.
    Source { path: Vec<u16>, is_dir: bool },
}

/// A tracked handle that another process duplicated into this one.
#[derive(Debug, Clone)]
pub struct Grant {
    /// Handle value in this process.
    pub handle: u64,
    /// `delta::FLAG_*`.
    pub flags: u16,
    /// Original-case virtual DOS path.
    pub virtual_path: Vec<u16>,
    /// Physical DOS path (`FLAG_REDIRECTED` only).
    pub real_path: Vec<u16>,
}

#[derive(Default)]
struct State {
    epoch: u64,
    cursor: u32,
    /// folded virtual path -> change
    entries: FxHashMap<Vec<u16>, Change>,
    /// Number of directory entries (ancestor walks are skipped when 0).
    dirs: usize,
    /// Handles granted to this process, not imported yet.
    grants: Vec<Grant>,
}

impl State {
    fn apply(&mut self, folded: Vec<u16>, change: Change) {
        if change.is_dir {
            self.dirs += 1;
        }
        if let Some(old) = self.entries.insert(folded, change)
            && old.is_dir
        {
            self.dirs -= 1;
        }
    }

    fn apply_record(&mut self, r: Record<'_>, me: ProcessId) {
        let source = match r.kind {
            KIND_ADD => Some(r.source.to_vec()),
            KIND_REMOVE => None,
            KIND_HANDLE => {
                if let Some(g) = HandleGrant::decode(r.source)
                    && g.process == me
                {
                    self.grants.push(Grant {
                        handle: g.handle,
                        flags: r.flags,
                        virtual_path: r.virtual_path.to_vec(),
                        real_path: g.real_path.to_vec(),
                    });
                }
                return;
            }
            _ => return,
        };
        let folded = vfs_path::fold(r.virtual_path);
        self.apply(
            folded,
            Change {
                virtual_path: r.virtual_path.to_vec(),
                source,
                is_dir: r.flags & FLAG_DIR != 0,
            },
        );
    }
}

pub struct Changes {
    instance: String,
    /// This process, to pick up the handles granted to it.
    me: ProcessId,
    log: ArcSwapOption<DeltaLog>,
    /// Epoch and log position this process has replayed up to.
    seen_epoch: AtomicU64,
    seen_reserved: AtomicU32,
    nonempty: AtomicBool,
    state: RwLock<State>,
}

impl Changes {
    pub fn new(instance: &str, me: ProcessId) -> Changes {
        Changes {
            instance: instance.to_owned(),
            me,
            log: ArcSwapOption::empty(),
            seen_epoch: AtomicU64::new(0),
            seen_reserved: AtomicU32::new(0),
            nonempty: AtomicBool::new(false),
            state: RwLock::new(State::default()),
        }
    }

    /// Replay new records (and follow epoch changes). Cheap when nothing
    /// changed. Returns true when handles granted to this process are
    /// waiting in [`Changes::take_grants`].
    #[inline]
    #[must_use]
    pub fn sync(&self, control: &Control) -> bool {
        let epoch = control.delta_epoch();
        if epoch == self.seen_epoch.load(Ordering::Acquire) {
            match &*self.log.load() {
                Some(log) if log.reserved() == self.seen_reserved.load(Ordering::Acquire) => {
                    return false;
                }
                None if epoch == 0 => return false,
                _ => {}
            }
        }
        self.sync_slow(epoch)
    }

    #[cold]
    fn sync_slow(&self, epoch: u64) -> bool {
        let mut st = self.state.write();
        if st.epoch != epoch {
            // Granted handles stay valid across epochs.
            let grants = std::mem::take(&mut st.grants);
            *st = State {
                epoch,
                cursor: DeltaLog::start(),
                grants,
                ..State::default()
            };
            self.log
                .store(DeltaLog::open(&self.instance, epoch).map(Arc::new));
        }
        let log = self.log.load_full();
        let Some(log) = log else {
            // No log for this epoch (yet): only local changes.
            self.seen_epoch.store(epoch, Ordering::Release);
            return !st.grants.is_empty();
        };
        let reserved = log.reserved();
        let me = self.me;
        let (cursor, complete) = log.read_from(st.cursor, |r| st.apply_record(r, me));
        st.cursor = cursor;
        self.nonempty
            .store(!st.entries.is_empty(), Ordering::Release);
        self.seen_reserved
            .store(if complete { reserved } else { cursor }, Ordering::Release);
        self.seen_epoch.store(epoch, Ordering::Release);
        !st.grants.is_empty()
    }

    /// The handles granted to this process since the last call.
    pub fn take_grants(&self) -> Vec<Grant> {
        std::mem::take(&mut self.state.write().grants)
    }

    /// Hand a tracked handle to another process (see [`Grant`]). Returns
    /// false when the shared log is unavailable or full: the handle then
    /// stays untracked there.
    pub fn grant(
        &self,
        control: &Control,
        grant: &HandleGrant<'_>,
        flags: u16,
        virtual_path: &[u16],
    ) -> bool {
        let _ = self.sync(control);
        let mut src = Vec::new();
        grant.encode(&mut src);
        match &*self.log.load() {
            Some(log) => log.append(KIND_HANDLE, flags, virtual_path, &src),
            None => false,
        }
    }

    /// Record a change for every hooked process (or only for this one when
    /// the shared log is unavailable or full). Returns true like
    /// [`Changes::sync`].
    pub fn record(
        &self,
        control: &Control,
        virtual_path: &[u16],
        source: Option<&[u16]>,
        is_dir: bool,
    ) -> bool {
        let mut grants = self.sync(control);
        let flags = if is_dir { FLAG_DIR } else { 0 };
        let (kind, src) = match source {
            Some(s) => (KIND_ADD, s),
            None => (KIND_REMOVE, &[][..]),
        };
        let shared = match &*self.log.load() {
            Some(log) => log.append(kind, flags, virtual_path, src),
            None => false,
        };
        if shared {
            grants |= self.sync(control);
        } else {
            let mut st = self.state.write();
            st.apply(
                vfs_path::fold(virtual_path),
                Change {
                    virtual_path: virtual_path.to_vec(),
                    source: source.map(<[u16]>::to_vec),
                    is_dir,
                },
            );
            self.nonempty.store(true, Ordering::Release);
        }
        grants
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        !self.nonempty.load(Ordering::Acquire)
    }

    /// Resolve `dos` / `folded` (same length) against the changes: an exact
    /// entry, or the nearest changed ancestor directory.
    pub fn resolve(&self, dos: &[u16], folded: &[u16]) -> Option<Resolved> {
        if self.is_empty() {
            return None;
        }
        let st = self.state.read();
        if let Some(c) = st.entries.get(folded) {
            return Some(match &c.source {
                Some(s) => Resolved::Source {
                    path: s.clone(),
                    is_dir: c.is_dir,
                },
                None => Resolved::Removed,
            });
        }
        if st.dirs == 0 {
            return None;
        }
        let mut end = folded.len();
        while let Some(p) = folded[..end].iter().rposition(|&u| u == SEP) {
            end = p;
            if end < 2 {
                break;
            }
            let Some(c) = st.entries.get(&folded[..end]) else {
                continue;
            };
            if !c.is_dir {
                continue;
            }
            return Some(match &c.source {
                Some(s) => {
                    let mut path = s.clone();
                    path.extend_from_slice(&dos[end..]);
                    Resolved::Source {
                        path,
                        is_dir: false,
                    }
                }
                None => Resolved::Removed,
            });
        }
        None
    }

    /// Direct children of `folded_dir` that changed: `(name, source)`;
    /// `source == None` means the child was removed.
    pub fn children_of(&self, folded_dir: &[u16]) -> Vec<(Vec<u16>, Option<Vec<u16>>, bool)> {
        if self.is_empty() {
            return Vec::new();
        }
        let st = self.state.read();
        st.entries
            .iter()
            .filter_map(|(k, c)| {
                let rest = k.strip_prefix(folded_dir)?.strip_prefix(&[SEP])?;
                if rest.is_empty() || rest.contains(&SEP) {
                    return None;
                }
                let name = c.virtual_path[c.virtual_path.len() - rest.len()..].to_vec();
                Some((name, c.source.clone(), c.is_dir))
            })
            .collect()
    }

    /// Does any added change live below `folded_dir`?
    pub fn has_added_below(&self, folded_dir: &[u16]) -> bool {
        if self.is_empty() {
            return false;
        }
        let st = self.state.read();
        st.entries.iter().any(|(k, c)| {
            c.source.is_some()
                && k.strip_prefix(folded_dir)
                    .is_some_and(|r| r.first() == Some(&SEP))
        })
    }
}
