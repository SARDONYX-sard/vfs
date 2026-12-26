//! End-to-end: load our usvfs_x64.dll like MO2 does, link mods over a fake
//! game directory, run vfs_probe hooked and check what it sees.

#![cfg(windows)]

mod child;
mod copy_on_write;
mod cross_volume;
mod minidump;
mod module_name;
mod overlay;
mod remove_dir_all;
mod runtime_changes;
mod win32;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use vfs_harness::Usvfs;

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

pub fn build_artifacts() -> (PathBuf, PathBuf) {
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

pub fn write(p: &Path, s: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

/// Run the probe hooked and return its output lines.
pub fn run_probe(
    vfs: &Usvfs,
    probe: &Path,
    root: &Path,
    name: &str,
    ops: &[String],
) -> Vec<String> {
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

pub fn check(lines: &[String], expect: &[String], vfs: &Usvfs) {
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
