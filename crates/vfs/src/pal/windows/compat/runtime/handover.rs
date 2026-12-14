//! Handles duplicated between processes (`DuplicateHandle` into another
//! process): publishing them through the delta log and adopting the ones
//! granted to this process. See `hooks::lifetime`.

use crate::pal::windows::sys::nt::HANDLE;

use super::{Runtime, dir, handles};
use crate::pal::windows::compat::delta;
use crate::pal::windows::compat::log::warning;

impl Runtime {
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
    pub(super) fn import_handles(&self) {
        let view = self.view.load_full();
        for g in self.changes.take_grants() {
            let h = g.handle as usize as HANDLE;
            let is_dir = g.flags & delta::FLAG_DIR != 0;
            if g.flags & delta::FLAG_LISTING != 0
                && let Some(snap) = view.snapshot()
            {
                let folded = crate::os::windows::path::fold(&g.virtual_path);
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
}
