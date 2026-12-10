//! End-to-end: load our usvfs_x64.dll like MO2 does, link mods over a fake
//! game directory, run vfs_probe hooked and check what it sees.

#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use vfs_harness::{LINKFLAG_CREATETARGET, LINKFLAG_RECURSIVE, Link, Usvfs};

fn target_dir() -> PathBuf {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()
        .expect("cargo metadata");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("metadata json");
    let dir = PathBuf::from(v["target_directory"].as_str().expect("target_directory"));
    dir.join(if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    })
}

fn build_artifacts() -> (PathBuf, PathBuf) {
    let profile = if cfg!(debug_assertions) {
        None
    } else {
        Some("--release")
    };
    let mut cmd = Command::new(env!("CARGO"));
    cmd.args(["build", "-p", "usvfs_compat", "-p", "vfs_probe"]);
    if let Some(p) = profile {
        cmd.arg(p);
    }
    let st = cmd.status().expect("cargo build");
    assert!(st.success());
    let t = target_dir();
    (t.join("usvfs_x64.dll"), t.join("vfs_probe.exe"))
}

/// The DLL keeps one controller per process: tests must not overlap.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn write(p: &Path, s: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

#[test]
fn overlay_end_to_end() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (dll, probe) = build_artifacts();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let game = root.join("game");
    let data = game.join("Data");
    write(&data.join("base.txt"), "base");
    write(&data.join("override.txt"), "game");
    write(&data.join("sub").join("basesub.txt"), "basesub");
    let mod_a = root.join("modA");
    write(&mod_a.join("override.txt"), "modA");
    write(&mod_a.join("a.txt"), "a");
    write(&mod_a.join("newdir").join("deep.txt"), "deep");
    let mod_b = root.join("modB");
    write(&mod_b.join("override.txt"), "modB");
    write(&mod_b.join("sub").join("b.txt"), "b");
    let overwrite = root.join("overwrite");
    std::fs::create_dir_all(&overwrite).unwrap();

    // SAFETY: our own usvfs-compatible DLL.
    let vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_test", 0) }.unwrap();
    for (src, flags) in [
        (&mod_a, LINKFLAG_RECURSIVE),
        (&mod_b, LINKFLAG_RECURSIVE),
        (&overwrite, LINKFLAG_RECURSIVE | LINKFLAG_CREATETARGET),
    ] {
        vfs.link(&Link::Dir {
            source: src.clone(),
            destination: data.clone(),
            flags,
        })
        .unwrap();
    }
    let dump = vfs.dump();
    assert!(dump.contains("override.txt"), "{dump}");

    let out = root.join("out.txt");
    let d = data.display().to_string();
    let ops = vec![
        "--out".to_owned(),
        out.display().to_string(),
        format!(r"read:{d}\override.txt"),
        format!(r"read:{d}\base.txt"),
        format!(r"read:{d}\a.txt"),
        format!(r"read:{d}\newdir\deep.txt"),
        format!(r"read:{d}\sub\b.txt"),
        format!(r"list:{d}"),
        format!(r"list:{d}\sub"),
        format!(r"list:{d}\newdir"),
        format!(r"exists:{d}\missing.txt"),
        format!(r"exists:{d}\newdir"),
        format!(r"size:{d}\override.txt"),
        // relative to the current directory (handle-relative NT open)
        r"read:game\Data\a.txt".to_owned(),
        format!(r"write:{d}\created.txt=new"),
        format!(r"read:{d}\created.txt"),
        format!(r"list:{d}"),
    ];
    let (code, _) = vfs
        .run_hooked(&probe, &ops, Some(root), Duration::from_secs(30))
        .unwrap();
    let logs = vfs.logs();
    let result = std::fs::read_to_string(&out)
        .unwrap_or_else(|e| panic!("no output ({e}); logs:\n{}", logs.join("\n")));
    assert_eq!(code, 0, "{result}");

    let expect = [
        format!(r"read {d}\override.txt = modB"),
        format!(r"read {d}\base.txt = base"),
        format!(r"read {d}\a.txt = a"),
        format!(r"read {d}\newdir\deep.txt = deep"),
        format!(r"read {d}\sub\b.txt = b"),
        format!(r"list {d} = a.txt,base.txt,newdir\,override.txt,sub\"),
        format!(r"list {d}\sub = b.txt,basesub.txt"),
        format!(r"list {d}\newdir = deep.txt"),
        format!(r"exists {d}\missing.txt = false"),
        format!(r"exists {d}\newdir = true"),
        format!(r"size {d}\override.txt = 4"),
        r"read game\Data\a.txt = a".to_owned(),
        format!(r"write {d}\created.txt = ok"),
        format!(r"read {d}\created.txt = new"),
        format!(r"list {d} = a.txt,base.txt,created.txt,newdir\,override.txt,sub\"),
    ];
    let lines: Vec<&str> = result.lines().collect();
    for (i, e) in expect.iter().enumerate() {
        assert_eq!(
            lines.get(i).copied(),
            Some(e.as_str()),
            "line {i}\nfull output:\n{result}\nlogs:\n{}",
            logs.join("\n")
        );
    }

    // The game directory itself is untouched; the new file went to overwrite.
    assert!(!data.join("created.txt").exists());
    assert_eq!(
        std::fs::read_to_string(overwrite.join("created.txt")).unwrap(),
        "new"
    );
    assert_eq!(
        std::fs::read_to_string(data.join("override.txt")).unwrap(),
        "game"
    );
    assert!(!data.join("a.txt").exists());
}

/// Run the probe hooked and return its output lines.
fn run_probe(vfs: &Usvfs, probe: &Path, root: &Path, name: &str, ops: &[String]) -> Vec<String> {
    let out = root.join(name);
    let mut args = vec!["--out".to_owned(), out.display().to_string()];
    args.extend_from_slice(ops);
    let (code, _) = vfs
        .run_hooked(probe, &args, Some(root), Duration::from_secs(30))
        .unwrap();
    let result = std::fs::read_to_string(&out)
        .unwrap_or_else(|e| panic!("no output ({e}); logs:\n{}", vfs.logs().join("\n")));
    assert_eq!(code, 0, "{result}");
    result.lines().map(str::to_owned).collect()
}

fn check(lines: &[String], expect: &[String], vfs: &Usvfs) {
    for (i, e) in expect.iter().enumerate() {
        assert_eq!(
            lines.get(i).map(String::as_str),
            Some(e.as_str()),
            "line {i}\nfull output:\n{}\nlogs:\n{}",
            lines.join("\n"),
            vfs.logs().join("\n")
        );
    }
}

/// Deletes, renames, new directories, name queries and the current
/// directory, and that a second hooked process sees the same changes.
#[test]
fn runtime_changes_end_to_end() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (dll, probe) = build_artifacts();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("game").join("Data");
    write(&data.join("base.txt"), "base");
    write(&data.join("override.txt"), "game");
    let mod_a = root.join("modA");
    write(&mod_a.join("override.txt"), "modA");
    write(&mod_a.join("a.txt"), "a");
    write(&mod_a.join("newdir").join("deep.txt"), "deep");
    let mod_b = root.join("modB");
    write(&mod_b.join("override.txt"), "modB");
    write(&mod_b.join("sub").join("b.txt"), "b");
    write(&mod_b.join("sub").join("c.txt"), "c");
    let overwrite = root.join("overwrite");
    std::fs::create_dir_all(&overwrite).unwrap();

    // SAFETY: our own usvfs-compatible DLL.
    let vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_changes", 0) }.unwrap();
    for (src, flags) in [
        (&mod_a, LINKFLAG_RECURSIVE),
        (&mod_b, LINKFLAG_RECURSIVE),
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
    let first = run_probe(
        &vfs,
        &probe,
        root,
        "out1.txt",
        &[
            format!(r"delete:{d}\a.txt"),
            format!(r"exists:{d}\a.txt"),
            format!(r"delete:{d}\override.txt"),
            format!(r"read:{d}\override.txt"),
            format!(r"rename:{d}\newdir\deep.txt={d}\newdir\moved.txt"),
            format!(r"read:{d}\newdir\moved.txt"),
            format!(r"exists:{d}\newdir\deep.txt"),
            format!(r"list:{d}\newdir"),
            format!(r"mkdir:{d}\made"),
            format!(r"write:{d}\made\x.txt=x"),
            format!(r"copy:{d}\sub\b.txt={d}\made\b2.txt"),
            format!(r"list:{d}\made"),
            format!(r"final:{d}\sub\b.txt"),
            format!(r"cd:{d}\newdir"),
            "cwd".to_owned(),
            "read:moved.txt".to_owned(),
            format!(r"list:{d}"),
            format!(r"apclist:{d}"),
            format!(r"dupdelete:{d}\sub\b.txt"),
            format!(r"list:{d}\sub"),
            format!(r"xdup:{d}\sub\c.txt"),
            format!(r"list:{d}\sub"),
        ],
    );
    check(
        &first,
        &[
            format!(r"delete {d}\a.txt = ok"),
            format!(r"exists {d}\a.txt = false"),
            format!(r"delete {d}\override.txt = ok"),
            format!(r"read {d}\override.txt = game"),
            format!(r"rename {d}\newdir\deep.txt = ok"),
            format!(r"read {d}\newdir\moved.txt = deep"),
            format!(r"exists {d}\newdir\deep.txt = false"),
            format!(r"list {d}\newdir = moved.txt"),
            format!(r"mkdir {d}\made = ok"),
            format!(r"write {d}\made\x.txt = ok"),
            format!(r"copy {d}\sub\b.txt = ok"),
            format!(r"list {d}\made = b2.txt,x.txt"),
            format!(r"final {d}\sub\b.txt = \\?\{d}\sub\b.txt"),
            format!(r"cd {d}\newdir = ok"),
            format!(r"cwd = {d}\newdir"),
            r"read moved.txt = deep".to_owned(),
            format!(r"list {d} = base.txt,made\,newdir\,override.txt,sub\"),
            format!(r"apclist {d} = base.txt,made,newdir,override.txt,sub (apc: true)"),
            format!(r"dupdelete {d}\sub\b.txt = ok"),
            format!(r"list {d}\sub = c.txt"),
            // A handle duplicated into a child process keeps its virtual
            // name there, and a delete through it leaves the overlay.
            format!(r"adopt final = \\?\{d}\sub\c.txt"),
            r"adopt delete = ok".to_owned(),
            format!(r"xdup {d}\sub\c.txt = ok"),
            format!(r"list {d}\sub = "),
        ],
        &vfs,
    );

    // A second process sees the changes made by the first one.
    let second = run_probe(
        &vfs,
        &probe,
        root,
        "out2.txt",
        &[
            format!(r"list:{d}"),
            format!(r"read:{d}\newdir\moved.txt"),
            format!(r"read:{d}\made\x.txt"),
            format!(r"read:{d}\override.txt"),
            format!(r"exists:{d}\sub\b.txt"),
        ],
    );
    check(
        &second,
        &[
            format!(r"list {d} = base.txt,made\,newdir\,override.txt,sub\"),
            format!(r"read {d}\newdir\moved.txt = deep"),
            format!(r"read {d}\made\x.txt = x"),
            format!(r"read {d}\override.txt = game"),
            format!(r"exists {d}\sub\b.txt = false"),
        ],
        &vfs,
    );

    // Physical effects: mod files were deleted / moved, new things went to
    // overwrite, the game directory is untouched.
    assert!(!mod_a.join("a.txt").exists());
    assert!(!mod_b.join("override.txt").exists());
    assert!(!mod_b.join("sub").join("c.txt").exists());
    assert!(mod_a.join("override.txt").exists());
    assert!(!mod_a.join("newdir").join("deep.txt").exists());
    assert_eq!(
        std::fs::read_to_string(overwrite.join("newdir").join("moved.txt")).unwrap(),
        "deep"
    );
    assert_eq!(
        std::fs::read_to_string(overwrite.join("made").join("x.txt")).unwrap(),
        "x"
    );
    assert!(overwrite.join("made").join("b2.txt").exists());
    assert!(!data.join("made").exists());
    assert_eq!(
        std::fs::read_to_string(data.join("override.txt")).unwrap(),
        "game"
    );
}

#[test]
fn create_minidump() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (dll, _) = build_artifacts();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("dumps");
    let wide: Vec<u16> = dir
        .display()
        .to_string()
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: our own DLL; the export has this signature.
    let code = unsafe {
        let lib = libloading::Library::new(&dll).unwrap();
        let f: libloading::Symbol<
            unsafe extern "system" fn(*mut std::ffi::c_void, u8, *const u16) -> i32,
        > = lib.get(b"usvfsCreateMiniDump").unwrap();
        // CrashDumpsType::Mini
        f(std::ptr::null_mut(), 1, wide.as_ptr())
    };
    assert_eq!(code, 0);
    let dumps: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "dmp"))
        .collect();
    assert_eq!(dumps.len(), 1);
    assert!(dumps[0].metadata().unwrap().len() > 0);
}

/// `std::fs::remove_dir_all` on a directory merged from two mods.
#[test]
fn remove_dir_all_end_to_end() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (dll, probe) = build_artifacts();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("game").join("Data");
    write(&data.join("base.txt"), "base");
    let mod_a = root.join("modA");
    write(&mod_a.join("tree").join("a.txt"), "a");
    write(&mod_a.join("tree").join("sub").join("x.txt"), "x");
    let mod_b = root.join("modB");
    write(&mod_b.join("tree").join("b.txt"), "b");
    write(&mod_b.join("tree").join("sub").join("y.txt"), "y");
    let overwrite = root.join("overwrite");
    std::fs::create_dir_all(&overwrite).unwrap();

    // SAFETY: our own usvfs-compatible DLL.
    let vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_rmtree", 0) }.unwrap();
    for (src, flags) in [
        (&mod_a, LINKFLAG_RECURSIVE),
        (&mod_b, LINKFLAG_RECURSIVE),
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
        "out_rmtree.txt",
        &[
            format!(r"list:{d}\tree"),
            format!(r"rmtree:{d}\tree"),
            format!(r"exists:{d}\tree"),
            format!(r"list:{d}"),
        ],
    );
    check(
        &lines,
        &[
            format!(r"list {d}\tree = a.txt,b.txt,sub\"),
            format!(r"rmtree {d}\tree = ok"),
            format!(r"exists {d}\tree = false"),
            format!(r"list {d} = base.txt"),
        ],
        &vfs,
    );
    let again = run_probe(
        &vfs,
        &probe,
        root,
        "out_rmtree2.txt",
        &[format!(r"list:{d}")],
    );
    check(&again, &[format!(r"list {d} = base.txt")], &vfs);
    for f in [
        mod_a.join("tree").join("a.txt"),
        mod_a.join("tree").join("sub").join("x.txt"),
        mod_b.join("tree").join("b.txt"),
        mod_b.join("tree").join("sub").join("y.txt"),
    ] {
        assert!(!f.exists(), "{}", f.display());
    }
    assert!(data.join("base.txt").exists());
}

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
    let vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_xvol", 0) }.unwrap();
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
