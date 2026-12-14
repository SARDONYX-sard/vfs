use vfs_harness::{LINKFLAG_CREATETARGET, LINKFLAG_RECURSIVE, Link, Usvfs};

use super::*;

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
    let mut vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_changes", 0) }.unwrap();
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
