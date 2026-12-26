// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/usvfs_dll/usvfs.cpp

//! Linking: `usvfsVirtualLinkFile` / `usvfsVirtualLinkDirectoryStatic`.
//!
//! A link maps a physical source (a mod's file or directory) to a virtual
//! destination (inside the game directory). Links only change the builder;
//! the publisher thread turns them into a snapshot.

use vfs_core::format::{ATTR_DIRECTORY, ATTR_NORMAL};
use vfs_core::{Metadata, NodeFlags};
use vfs_path::{SEP, fold, normalize_dos};
use vfs_win::fs;

use super::{
    Controller, LINKFLAG_COPYONWRITE, LINKFLAG_CREATETARGET, LINKFLAG_FAILIFEXISTS,
    LINKFLAG_FAILIFSKIPPED, LINKFLAG_RECURSIVE, State, err, link_error_code,
};
use crate::log::debug;

impl Controller {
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
            .link_dir(&src, destination, meta, target_flags(flags), &mut |p| {
                fs::dir_metadata(p)
            })
            .map_err(|e| link_error_code(&e))?;
        let mut result = Ok(());
        if flags & LINKFLAG_RECURSIVE != 0 {
            result = link_recursive(st, id, &src, flags);
        }
        Self::touch(st);
        self.wake.notify_all();
        result
    }
}

/// What the link flags say about the directories of the link.
fn target_flags(flags: u32) -> NodeFlags {
    let mut target = NodeFlags::empty();
    target.set(NodeFlags::CREATE_TARGET, flags & LINKFLAG_CREATETARGET != 0);
    target.set(
        NodeFlags::COPY_ON_WRITE,
        flags & LINKFLAG_CREATETARGET != 0 && flags & LINKFLAG_COPYONWRITE != 0,
    );
    target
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
                let cid = st.builder.add_child(
                    id,
                    &e.name,
                    true,
                    Some(&child_src),
                    e.meta,
                    target_flags(flags),
                );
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
