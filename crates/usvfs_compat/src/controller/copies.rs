//! The end of a session with copy on write: remove the copies nobody changed.
//!
//! A program that only reads a file may still open it for writing, and gets a
//! copy then (see `hooks::copy_on_write`). The delta log knows every copy: it
//! recorded each one as the new source of a virtual path that the snapshot
//! gives to a mod.

use vfs_core::Snapshot;
use vfs_path::{eq_ci, fold};

use crate::delta::{DeltaLog, FLAG_DIR, KIND_ADD, Record};
use crate::log::{debug, info};
use crate::runtime::hooks::copy_on_write::Copy;

/// Only for a session without running programs: they would look for the copies.
pub(super) fn remove_unchanged(snapshot: Snapshot<'_>, delta: &DeltaLog) {
    let mut removed = 0usize;
    delta.read_from(DeltaLog::start(), |record| {
        let Some(copy) = copy_of(snapshot, record) else {
            return;
        };
        match copy.remove_unchanged() {
            Ok(true) => removed += 1,
            Ok(false) => {}
            // Deleted or renamed by the program, or still open.
            Err(e) => debug!("keep {}: {e}", vfs_path::display(&copy.target)),
        }
    });
    if removed > 0 {
        info!("removed {removed} unchanged copies of mod files");
    }
}

/// The copy that `record` tells of, if it does.
fn copy_of(snapshot: Snapshot<'_>, record: Record<'_>) -> Option<Copy> {
    if record.kind != KIND_ADD || record.flags & FLAG_DIR != 0 {
        return None;
    }
    let node = snapshot.lookup(&fold(record.virtual_path))?;
    if node.is_dir() {
        return None;
    }
    Copy::of(node).filter(|copy| eq_ci(&copy.target, record.source))
}
