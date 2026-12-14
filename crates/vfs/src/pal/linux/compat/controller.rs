//! Named sessions shared by controllers and proxies of either pointer width.
//! Lock the directory while replacing a snapshot so readers never see partial JSON.
use super::{Backend, Running, set_last_error};
use crate::{LINKFLAG_FAILIFSKIPPED, Link, abi::params::UsvfsParameters};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};
use tempfile::NamedTempFile;

pub(crate) mod err {
    pub const ERROR_INVALID_PARAMETER: u32 = libc::EINVAL as u32;
    pub const ERROR_NOT_ENOUGH_MEMORY: u32 = libc::ENOMEM as u32;
}
pub(super) fn code(e: io::Error) -> u32 {
    e.raw_os_error().unwrap_or(match e.kind() {
        io::ErrorKind::AlreadyExists => libc::EEXIST,
        io::ErrorKind::Unsupported => libc::ENOTSUP,
        _ => libc::EINVAL,
    }) as u32
}
pub(super) fn decode(s: &[u16]) -> io::Result<String> {
    String::from_utf16(s).map_err(|_| io::Error::from_raw_os_error(libc::EILSEQ))
}

#[derive(Default, Serialize, Deserialize, Clone, PartialEq)]
struct Filters {
    suffixes: Vec<String>,
    dirs: Vec<String>,
}
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Config {
    pub blacklist: Vec<Vec<u16>>,
    pub forced_libraries: Vec<(Vec<u16>, Vec<u16>)>,
    filters: Filters,
}
#[derive(Default, Serialize, Deserialize)]
struct State {
    config: Config,
    links: Vec<(Link, Filters)>,
    children: Vec<u32>,
    clients: Vec<u32>,
}
// Reuse staged layers for consecutive links. A changed prefix means another
// controller cleared or replaced the mappings. Running jobs keep their own Arc.
#[derive(Default)]
struct Staged {
    links: Vec<(Link, Filters)>,
    backend: Arc<Backend>,
}
impl Staged {
    fn sync(&mut self, s: &State) -> io::Result<Arc<Backend>> {
        if self.links == s.links {
            return Ok(self.backend.clone());
        }
        if !s.links.starts_with(&self.links) || Arc::strong_count(&self.backend) > 1 {
            *self = Self::default();
        }
        let b = Arc::get_mut(&mut self.backend).unwrap();
        for (link, f) in &s.links[self.links.len()..] {
            b.link_filtered(link.mapping()?, &f.suffixes, &f.dirs)?;
            self.links.push((link.clone(), f.clone()));
        }
        Ok(self.backend.clone())
    }
}
pub(crate) struct Controller {
    staged: Mutex<Staged>,
    pub(super) params: Mutex<UsvfsParameters>,
    path: PathBuf,
}
static CURRENT: Mutex<Option<Arc<Controller>>> = Mutex::new(None);
// Keep private layers alive without consuming a C caller's waitpid status.
static JOBS: Mutex<Vec<(Arc<Backend>, Running)>> = Mutex::new(Vec::new());
pub(crate) fn current() -> Option<Arc<Controller>> {
    CURRENT.lock().unwrap().clone()
}
fn live(pid: u32) -> bool {
    fs::read(format!("/proc/{pid}/stat")).is_ok_and(|s| {
        s.rsplit(|&byte| byte == b')')
            .next()
            .is_some_and(|rest| !rest.starts_with(b" Z"))
    })
}
fn prune() {
    JOBS.lock().unwrap().retain(|(_, r)| live(r.child.id()));
}
pub(crate) fn disconnect() {
    CURRENT.lock().unwrap().take();
    prune();
}
impl Drop for Controller {
    fn drop(&mut self) {
        let _ = self.edit(false, |s| {
            if let Some(i) = s.clients.iter().position(|&p| p == std::process::id()) {
                s.clients.swap_remove(i);
            }
            Ok(())
        });
    }
}
pub(super) fn open(p: &UsvfsParameters, reset: bool) -> io::Result<()> {
    if p.instance().is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let dir = PathBuf::from(format!("/tmp/usvfs-{uid}"));
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&dir)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    let m = dir.symlink_metadata()?;
    if !m.is_dir() || m.uid() != uid || m.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let file = p
        .instance()
        .as_bytes()
        .iter()
        .fold(String::new(), |mut out, b| {
            use std::fmt::Write;
            write!(out, "{b:02x}").unwrap();
            out
        });
    let c = Arc::new(Controller {
        params: Mutex::new(*p),
        staged: Mutex::default(),
        path: dir.join(file),
    });
    c.edit(reset, |s| {
        s.clients.push(std::process::id());
        Ok(())
    })?;
    *CURRENT.lock().unwrap() = Some(c);
    Ok(())
}
impl Controller {
    fn edit<T>(&self, reset: bool, f: impl FnOnce(&mut State) -> io::Result<T>) -> io::Result<T> {
        let dir = self.path.parent().unwrap();
        let lock = fs::File::open(dir)?;
        lock.lock()?;
        let mut s: State = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.path)
        {
            Ok(file) => serde_json::from_reader(io::BufReader::new(file))?,
            Err(e) if reset && e.kind() == io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e),
        };
        s.clients.retain(|p| live(*p));
        s.children.retain(|p| live(*p));
        if reset {
            s.links.clear();
            s.config = Config::default();
        } else if s.clients.is_empty() && s.children.is_empty() {
            return Err(io::Error::from_raw_os_error(libc::ENOENT));
        }
        let result = f(&mut s)?;
        if s.clients.is_empty() && s.children.is_empty() {
            fs::remove_file(&self.path)?;
        } else {
            let mut tmp = NamedTempFile::new_in(dir)?;
            use std::io::Write;
            tmp.write_all(&serde_json::to_vec(&s)?)?;
            tmp.persist(&self.path)?;
        }
        Ok(result)
    }
    fn change(&self, f: impl FnOnce(&mut State)) {
        if let Err(e) = self.edit(false, |s| {
            f(s);
            Ok(())
        }) {
            set_last_error(code(e));
        }
    }
    pub(crate) fn update_config(&self, f: impl FnOnce(&mut Config)) {
        self.change(|s| f(&mut s.config))
    }
    pub(crate) fn add_skip_suffix(&self, s: &[u16]) {
        self.update_config(|c| c.filters.suffixes.push(String::from_utf16_lossy(s)))
    }
    pub(crate) fn add_skip_directory(&self, s: &[u16]) {
        self.update_config(|c| c.filters.dirs.push(String::from_utf16_lossy(s)))
    }
    pub(crate) fn clear_skip_suffixes(&self) {
        self.update_config(|c| c.filters.suffixes.clear())
    }
    pub(crate) fn clear_skip_directories(&self) {
        self.update_config(|c| c.filters.dirs.clear())
    }
    pub(crate) fn clear_mappings(&self) {
        self.change(|s| {
            s.links.clear();
            *self.staged.lock().unwrap() = Staged::default();
        })
    }
    pub(crate) fn dump(&self) -> String {
        self.edit(false, |s| {
            Ok(format!(
                "{:#?}",
                s.links.iter().map(|(l, _)| l).collect::<Vec<_>>()
            ))
        })
        .unwrap_or_default()
    }
    pub(super) fn processes(&self) -> Vec<u32> {
        prune();
        self.edit(false, |s| Ok(s.children.clone()))
            .unwrap_or_default()
    }
    pub(crate) fn link_file(&self, s: &[u16], d: &[u16], flags: u32) -> Result<(), u32> {
        self.link(s, d, flags, false).map_err(code)
    }
    pub(crate) fn link_directory(&self, s: &[u16], d: &[u16], flags: u32) -> Result<(), u32> {
        self.link(s, d, flags, true).map_err(code)
    }
    fn link(&self, src: &[u16], dst: &[u16], flags: u32, dir: bool) -> io::Result<()> {
        let source = std::path::absolute(decode(src)?)?;
        let destination = std::path::absolute(decode(dst)?)?;
        self.edit(false, |s| {
            let filter = &s.config.filters;
            let name = source
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let skip = if dir {
                filter.dirs.iter().any(|d| d == name)
            } else {
                filter.suffixes.iter().any(|x| name.ends_with(x))
            };
            if skip {
                return if flags & LINKFLAG_FAILIFSKIPPED != 0 {
                    Err(io::ErrorKind::InvalidInput.into())
                } else {
                    Ok(())
                };
            }
            let flags = flags & !LINKFLAG_FAILIFSKIPPED;
            let link = if dir {
                Link::Dir {
                    source,
                    destination,
                    flags,
                }
            } else {
                Link::File {
                    source,
                    destination,
                    flags,
                }
            };
            s.links.push((link, filter.clone()));
            self.staged.lock().unwrap().sync(s)?;
            Ok(())
        })
    }
    pub(super) fn launch(&self, cmd: Command) -> io::Result<u32> {
        prune();
        let exe = Path::new(cmd.get_program())
            .file_name()
            .ok_or(io::ErrorKind::InvalidInput)?;
        let matches = |v: &[u16]| exe == String::from_utf16_lossy(v).as_str();
        let backend = self.edit(false, |s| {
            if s.config.blacklist.iter().any(|p| matches(p)) {
                return Ok(Arc::default());
            }
            if s.config.forced_libraries.iter().any(|(p, _)| matches(p)) {
                return Err(io::ErrorKind::Unsupported.into());
            }
            self.staged.lock().unwrap().sync(s)
        })?;
        let mut running = backend.spawn(cmd)?;
        let pid = running.child.id();
        if let Err(e) = self.edit(false, |s| {
            s.children.push(pid);
            Ok(())
        }) {
            let _ = running.child.kill();
            let _ = running.child.wait();
            return Err(e);
        }
        JOBS.lock().unwrap().push((backend, running));
        Ok(pid)
    }
}
