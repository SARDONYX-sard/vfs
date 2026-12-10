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

fn write(p: &Path, s: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

#[test]
fn overlay_end_to_end() {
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
