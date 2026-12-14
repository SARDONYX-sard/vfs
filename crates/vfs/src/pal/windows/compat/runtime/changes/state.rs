//! The replayed state: folded virtual path -> latest change.

use rustc_hash::FxHashMap;

use super::{Change, Grant};
use crate::pal::windows::compat::delta::{
    FLAG_DIR, HandleGrant, KIND_ADD, KIND_HANDLE, KIND_REMOVE, ProcessId, Record,
};

/// What this process has replayed of the current epoch's log.
#[derive(Default)]
pub(super) struct State {
    pub(super) epoch: u64,
    pub(super) cursor: u32,
    /// folded virtual path -> change
    pub(super) entries: FxHashMap<Vec<u16>, Change>,
    /// Number of directory entries (ancestor walks are skipped when 0).
    pub(super) dirs: usize,
    /// Handles granted to this process, not imported yet.
    pub(super) grants: Vec<Grant>,
}

impl State {
    /// Record `change` for `folded`, keeping the directory count.
    pub(super) fn apply(&mut self, folded: Vec<u16>, change: Change) {
        if change.is_dir {
            self.dirs += 1;
        }
        if let Some(old) = self.entries.insert(folded, change)
            && old.is_dir
        {
            self.dirs -= 1;
        }
    }

    /// Apply one log record; handle grants for this process (`me`) are
    /// queued for `Changes::take_grants`.
    pub(super) fn apply_record(&mut self, r: Record<'_>, me: ProcessId) {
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
        let folded = crate::os::windows::path::fold(r.virtual_path);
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
