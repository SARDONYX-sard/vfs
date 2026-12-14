use std::path::Path;

use vfs_harness::{LINKFLAG_CREATETARGET, LINKFLAG_RECURSIVE, Link, Usvfs};

use super::*;

/// Renames whose physical source and destination are on different volumes
/// while the virtual paths share one. Needs a second volume: `D:\` or
/// `VFS_TEST_OTHER_VOLUME`; skipped otherwise.
#[test]
fn cross_volume_rename_end_to_end() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let other = std::env::var("VFS_TEST_OTHER_VOLUME").unwrap_or_else(|_| r"D:\".to_owned());
    let tmp = tempfile::tempdir().unwrap();
    let Ok(far) = tempfile::tempdir_in(&other) else {
        eprintln!("skipped: no writable second volume at {other}");
        return;
    };
    let drive = |p: &Path| p.display().to_string()[..2].to_uppercase();
    if drive(tmp.path()) == drive(far.path()) {
        eprintln!("skipped: {other} is on the same volume as the temp directory");
        return;
    }
    let (dll, probe) = build_artifacts();
    let root = tmp.path();
    let data = root.join("game").join("Data");
    write(&data.join("base.txt"), "base");
    let mod_a = root.join("modA");
    write(&mod_a.join("dir").join("f.txt"), "f");
    write(&mod_a.join("dir").join("sub").join("g.txt"), "g");
    write(&mod_a.join("file.txt"), "file");
    // The create target lives on the other volume.
    let overwrite = far.path().join("overwrite");
    std::fs::create_dir_all(&overwrite).unwrap();

    // SAFETY: our own usvfs-compatible DLL.
    let mut vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_xvol", 0) }.unwrap();
    for (src, flags) in [
        (&mod_a, LINKFLAG_RECURSIVE),
        (&overwrite, LINKFLAG_RECURSIVE | LINKFLAG_CREATETARGET),
    ] {
        vfs.link(&Link::Dir {
            source: src.clone(),
            destination: data.clone(),
            flags,
        })
        .unwrap();
    }
    let d = data.display().to_string();
    let lines = run_probe(
        &vfs,
        &probe,
        root,
        "out_xvol.txt",
        &[
            format!(r"rename:{d}\dir={d}\moved"),
            format!(r"rename:{d}\file.txt={d}\file2.txt"),
            format!(r"list:{d}"),
            format!(r"read:{d}\moved\sub\g.txt"),
            format!(r"read:{d}\file2.txt"),
        ],
    );
    check(
        &lines,
        &[
            format!(r"rename {d}\dir = ok"),
            format!(r"rename {d}\file.txt = ok"),
            format!(r"list {d} = base.txt,file2.txt,moved\"),
            format!(r"read {d}\moved\sub\g.txt = g"),
            format!(r"read {d}\file2.txt = file"),
        ],
        &vfs,
    );
    assert!(!mod_a.join("dir").exists());
    assert!(!mod_a.join("file.txt").exists());
    assert_eq!(
        std::fs::read_to_string(overwrite.join("moved").join("f.txt")).unwrap(),
        "f"
    );
    assert!(overwrite.join("file2.txt").exists());
}
