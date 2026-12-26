//! Copy on write: programs change copies, the mods keep their files.
//!
//! usvfs writes to an existing virtual file *in place*: the mod that provides
//! it is changed for good, also when the program was told to put its files
//! into another folder. A patcher that writes its results over the files of
//! three mods leaves those mods broken without it.
//!
//! Below a create target linked with `LINKFLAG_COPYONWRITE`, a file of
//! another mod is copied into the create target before an open that could
//! change, rename or delete it, and the program gets the copy:
//!
//! * **write**: the copy is recorded as the new source of the virtual path;
//! * **delete / rename**: happens to the copy, and `lifetime` / `rename`
//!   record the virtual path as gone. The mod still has the file, so it is
//!   back when the mods are linked again.
//!
//! An open for writing says nothing about whether the program will write: C++'s
//! `std::fstream` asks for both, also to read only. The copies such programs
//! leave are removed when the session ends ([`Copy::remove_unchanged`]).
//!
//! The game directory's own files are not in the snapshot: they are written
//! in place as before.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, ErrorKind};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use vfs_core::{NodeFlags, NodeRef};
use vfs_path::{SEP, eq_ci, fold};
use vfs_win::nt::*;
use windows_sys::Win32::Foundation::GENERIC_READ;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_DISPOSITION_INFO, FileDispositionInfo, MoveFileExW, SetFileInformationByHandle,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};

use crate::log::debug;
use crate::runtime::Runtime;
use crate::runtime::changes::Resolved;
use crate::runtime::handles::Tracked;

/// Access rights that let a program change the contents of a file.
/// `MAXIMUM_ALLOWED` includes them if the file is writable. Attributes and
/// times alone do not justify a copy.
const CHANGES_DATA: u32 =
    FILE_WRITE_DATA | FILE_APPEND_DATA | GENERIC_WRITE | GENERIC_ALL | MAXIMUM_ALLOWED;

/// Can an open with this access and disposition change the file's contents?
pub(super) fn changes_data(access: u32, disposition: u32) -> bool {
    access & CHANGES_DATA != 0 || truncates(disposition)
}

fn truncates(disposition: u32) -> bool {
    matches!(
        disposition,
        FILE_SUPERSEDE | FILE_OVERWRITE | FILE_OVERWRITE_IF
    )
}

/// A protected file or directory of the snapshot.
pub(crate) struct Copy {
    /// Where the mod has it (DOS path).
    source: Vec<u16>,
    /// Where the copy goes, inside the create target (DOS path).
    pub(crate) target: Vec<u16>,
    /// How much of `target` is the create target itself.
    target_root: usize,
}

impl Copy {
    /// `None`: the node is written in place, because its create target does
    /// not ask for copies or already provides the node itself.
    pub(crate) fn of(node: NodeRef<'_>) -> Option<Copy> {
        let create_target = node.create_target()?;
        if !create_target.flags().contains(NodeFlags::COPY_ON_WRITE) {
            return None;
        }

        let (mut source, mut target) = (Vec::new(), Vec::new());
        if !node.write_source_dos(&mut source) || !create_target.write_source_dos(&mut target) {
            return None;
        }

        let target_root = target.len();

        // The node's path below the create target.
        let (mut path, mut base) = (Vec::new(), Vec::new());
        node.write_virtual_path(&mut path);
        create_target.write_virtual_path(&mut base);
        target.extend_from_slice(&path[base.len()..]);
        (!eq_ci(&source, &target)).then_some(Copy {
            source,
            target,
            target_root,
        })
    }

    /// Create the directories the copy goes into.
    pub(super) fn create_parent(&self) -> io::Result<()> {
        match to_path(&self.target).parent() {
            Some(parent) => std::fs::create_dir_all(parent),
            None => Ok(()),
        }
    }

    /// Create the directory itself, without its files: they are copied when
    /// they are opened.
    pub(super) fn create_dir(&self) -> io::Result<()> {
        std::fs::create_dir_all(to_path(&self.target))
    }

    /// Copy the file for an open with `disposition`. Returns whether the copy
    /// is new; false if another thread or process was first.
    ///
    /// The copy gets its name when it is complete, so nobody can open half of
    /// a file.
    pub(super) fn create_file(&self, disposition: u32) -> io::Result<bool> {
        self.create_parent()?;
        let target = to_path(&self.target);
        if target.exists() {
            return Ok(false);
        }

        let unfinished = unfinished_name(&target);
        let copied = if truncates(disposition) {
            // The open drops the contents: a file to drop them from is enough.
            File::create(&unfinished).map(drop)
        } else {
            std::fs::copy(to_path(&self.source), &unfinished).map(drop)
        };
        let created = copied.and_then(|()| rename_new(&unfinished, &target));
        if !matches!(created, Ok(true)) {
            let _ = std::fs::remove_file(&unfinished);
        }
        debug!(
            "copy on write {} -> {}: {created:?}",
            vfs_path::display(&self.source),
            vfs_path::display(&self.target)
        );
        created
    }

    /// Drop a copy that [`Self::create_file`] made for an open that failed:
    /// it would cover the mod's file in the next session.
    pub(super) fn discard(&self) {
        let _ = std::fs::remove_file(to_path(&self.target));
    }

    /// Remove the copy if it still is what [`Self::create_file`] made, and the
    /// directories made for it. It would cover the mod's file in the next
    /// session, also when the mod has a newer one by then. Returns whether it
    /// was removed.
    pub(crate) fn remove_unchanged(&self) -> io::Result<bool> {
        let target = to_path(&self.target);
        {
            // Nobody else may have it open: a write after the comparison would
            // be lost.
            let copy = OpenOptions::new()
                .access_mode(GENERIC_READ | DELETE)
                .share_mode(0)
                .open(&target)?;
            let source = File::open(to_path(&self.source))?;
            if !same_file_contents(&source, &copy)? {
                return Ok(false);
            }
            delete_on_close(&copy)?;
        }

        // Up to the create target, or the first directory with something in it.
        let root = to_path(&self.target[..self.target_root]);
        for dir in target.ancestors().skip(1).take_while(|&dir| dir != root) {
            if std::fs::remove_dir(dir).is_err() {
                break;
            }
        }
        Ok(true)
    }
}

/// Copying keeps the time of the last write, so most changed files are told
/// apart without reading them.
fn same_file_contents(a: &File, b: &File) -> io::Result<bool> {
    let (meta_a, meta_b) = (a.metadata()?, b.metadata()?);
    if meta_a.len() != meta_b.len() || meta_a.last_write_time() != meta_b.last_write_time() {
        return Ok(false);
    }

    let (mut a, mut b) = (BufReader::new(a), BufReader::new(b));
    loop {
        let (left, right) = (a.fill_buf()?, b.fill_buf()?);
        let len = left.len().min(right.len());
        if len == 0 {
            return Ok(left.is_empty() && right.is_empty());
        }
        if left[..len] != right[..len] {
            return Ok(false);
        }
        a.consume(len);
        b.consume(len);
    }
}

/// Delete the open file (opened with `DELETE`) when its handle is closed.
fn delete_on_close(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: the handle is open, and `info` is what the class asks for.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The answer to an open whose copy could not be made. Never the mod's file
/// instead: it would be changed.
pub(super) fn status(error: &io::Error) -> NTSTATUS {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_DISK_FULL: i32 = 112;
    match (error.raw_os_error(), error.kind()) {
        (Some(ERROR_SHARING_VIOLATION), _) => STATUS_SHARING_VIOLATION,
        (Some(ERROR_DISK_FULL), _) => STATUS_DISK_FULL,
        (_, ErrorKind::NotFound) => STATUS_OBJECT_NAME_NOT_FOUND,
        _ => STATUS_ACCESS_DENIED,
    }
}

/// A directory opened for a rename or delete is an empty copy (see
/// [`Copy::create_dir`]). Before a rename moves it, copy what it shows into it.
pub(super) fn fill_renamed_dir(rt: &Runtime, dir: &Tracked) -> io::Result<()> {
    let view = rt.view();
    let Some(snap) = view.snapshot() else {
        return Ok(());
    };
    let Some(node) = snap.lookup(&fold(&dir.virtual_path)) else {
        return Ok(());
    };
    match Copy::of(node) {
        Some(copy) if eq_ci(&copy.target, &dir.real_path) => fill(rt, node),
        _ => Ok(()),
    }
}

fn fill(rt: &Runtime, dir: NodeRef<'_>) -> io::Result<()> {
    let mut path = Vec::new();
    for child in dir.children() {
        path.clear();
        child.write_virtual_path(&mut path);
        // Deleted, or already a file of the create target.
        let change = rt.changes.resolve(&path, &fold(&path));
        if change == Some(Resolved::Removed) {
            continue;
        }

        if child.is_dir() {
            if let Some(copy) = Copy::of(child) {
                copy.create_dir()?;
            }
            fill(rt, child)?;
        } else if change.is_none()
            && let Some(copy) = Copy::of(child)
        {
            copy.create_file(FILE_OPEN)?;
        }
    }
    Ok(())
}

/// Next to the target (the last rename must stay on the volume), and unique
/// among the threads that copy the same file at the same time.
fn unfinished_name(target: &Path) -> PathBuf {
    // SAFETY: trivial FFI.
    let (process, thread) = unsafe { (GetCurrentProcessId(), GetCurrentThreadId()) };
    let mut name = target.as_os_str().to_owned();
    name.push(format!(".{process:x}-{thread:x}.vfs-copy"));
    name.into()
}

/// Rename a file, but never over an existing one (as `std::fs::rename`
/// would): returns false then.
fn rename_new(from: &Path, to: &Path) -> io::Result<bool> {
    let (from, to) = (verbatim(from), verbatim(to));
    // SAFETY: both strings are NUL-terminated and live for the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
        return Ok(true);
    }
    match io::Error::last_os_error() {
        e if e.kind() == ErrorKind::AlreadyExists => Ok(false),
        e => Err(e),
    }
}

/// `C:\x` -> `\\?\C:\x`, NUL-terminated: no limit of 260 units.
fn verbatim(path: &Path) -> Vec<u16> {
    let dos: Vec<u16> = path.as_os_str().encode_wide().collect();
    // The NT form differs in its second unit only: `\??\C:\x`.
    let mut path = vfs_path::dos_to_nt(&dos);
    path[1] = SEP;
    path.push(0);
    path
}

fn to_path(dos: &[u16]) -> PathBuf {
    OsString::from_wide(dos).into()
}
