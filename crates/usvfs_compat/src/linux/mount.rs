//! Child-side setup. All strings and containers are allocated before fork.
use std::ffi::{CStr, CString};
use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::ptr::null;

pub(super) struct Mount {
    pub destination: CString,
    pub lower: Vec<CString>,
    pub upper: CString,
    pub work: CString,
}

fn check(ret: libc::c_long) -> io::Result<()> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn write_map(path: &CStr, bytes: &[u8]) -> io::Result<()> {
    // SAFETY: path is terminated, bytes live through write, fd is owned here.
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        check(fd.into())?;
        let n = libc::write(fd, bytes.as_ptr().cast(), bytes.len());
        let result = if n < 0 {
            Err(io::Error::last_os_error())
        } else if n as usize != bytes.len() {
            Err(io::Error::from_raw_os_error(libc::EIO))
        } else {
            Ok(())
        };
        libc::close(fd);
        result
    }
}

// Linux uapi/linux/mount.h. Passing each layer separately avoids escaping
// commas and colons and the one-page size limit of mount(2).
const SET_FLAG: u32 = 0;
const SET_STRING: u32 = 1;
const CREATE: u32 = 6;
const MOVE_MOUNT_F_EMPTY_PATH: u32 = 4;

impl Mount {
    fn install(&self) -> io::Result<()> {
        // SAFETY: all path and option pointers remain valid for the calls.
        // Descriptors are CLOEXEC and the child exits on any setup error.
        unsafe {
            let fs = libc::syscall(libc::SYS_fsopen, c"overlay".as_ptr(), 1u32);
            check(fs)?;
            let set = |key: &CStr, value: &CStr| {
                check(libc::syscall(
                    libc::SYS_fsconfig,
                    fs,
                    SET_STRING,
                    key.as_ptr(),
                    value.as_ptr(),
                    0,
                ))
            };
            check(libc::syscall(
                libc::SYS_fsconfig,
                fs,
                SET_FLAG,
                c"userxattr".as_ptr(),
                null::<u8>(),
                0,
            ))?;
            for path in &self.lower {
                set(c"lowerdir+", path)?;
            }
            set(c"upperdir", &self.upper)?;
            set(c"workdir", &self.work)?;
            check(libc::syscall(
                libc::SYS_fsconfig,
                fs,
                CREATE,
                null::<u8>(),
                null::<u8>(),
                0,
            ))?;
            let mount = libc::syscall(libc::SYS_fsmount, fs, 1u32, 0);
            check(mount)?;
            libc::close(fs as i32);
            check(libc::syscall(
                libc::SYS_move_mount,
                mount,
                c"".as_ptr(),
                libc::AT_FDCWD,
                self.destination.as_ptr(),
                MOVE_MOUNT_F_EMPTY_PATH,
            ))?;
            libc::close(mount as i32);
        }
        Ok(())
    }
}

pub(super) fn configure(cmd: &mut Command, mounts: Vec<Mount>, cwd: CString) {
    // SAFETY: getuid/getgid have no preconditions.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let uid_map = format!("{uid} {uid} 1");
    let gid_map = format!("{gid} {gid} 1");
    // SAFETY: only raw syscalls and nonallocating error handling after fork.
    // The parent retains its original namespaces and working directory.
    unsafe {
        cmd.pre_exec(move || {
            check(libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS).into())?;
            write_map(c"/proc/self/uid_map", uid_map.as_bytes())?;
            write_map(c"/proc/self/setgroups", b"deny")?;
            write_map(c"/proc/self/gid_map", gid_map.as_bytes())?;
            check(
                libc::mount(
                    null(),
                    c"/".as_ptr(),
                    null(),
                    libc::MS_PRIVATE | libc::MS_REC,
                    null(),
                )
                .into(),
            )?;
            for mount in &mounts {
                mount.install()?;
            }
            // A cwd inherited across a mount still refers to the lower tree.
            check(libc::chdir(cwd.as_ptr()).into())
        });
    }
}
