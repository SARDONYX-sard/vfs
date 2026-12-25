use vfs_harness::{LINKFLAG_RECURSIVE, Link, Usvfs};

use super::*;

/// A program that only a mod has, started by its virtual path: the helper
/// processes of Skyrim Together's overlay (CEF).
#[test]
fn a_child_starts_from_its_virtual_path() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (dll, probe) = build_artifacts();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("game dir").join("Data");
    std::fs::create_dir_all(&data).unwrap();
    let exe = root.join("a mod").join("tool").join("child.exe");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::copy(&probe, &exe).unwrap();

    // SAFETY: our own usvfs-compatible DLL.
    let vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_child", 0) }.unwrap();
    vfs.link(&Link::Dir {
        source: root.join("a mod"),
        destination: data.clone(),
        flags: LINKFLAG_RECURSIVE,
    })
    .unwrap();

    let shown = data.join("tool").join("child.exe").display().to_string();
    let result = |name: &str| root.join(name).display().to_string();
    let ops = [
        format!("spawn:{shown}={}", result("a.txt")),
        format!("spawnapp:{shown}={}", result("b.txt")),
        // The path has spaces: "...\game" is tried first.
        format!("spawnbare:{shown}={}", result("e.txt")),
        // Not virtual: as before.
        format!("spawn:{}={}", probe.display(), result("c.txt")),
        format!("spawn:{shown}.missing.exe={}", result("d.txt")),
    ];
    let lines = run_probe(&vfs, &probe, root, "out.txt", &ops);
    let expect = [
        format!("spawn module = {shown}"),
        format!("spawnapp module = {shown}"),
        // Started, but its own arguments are split at the space, as usual.
        r"spawnbare unknown op dir\Data\tool\child.exe".to_owned(),
        format!("module = {shown}"),
        format!("spawn module = {}", probe.display()),
    ];
    check(&lines, &expect, &vfs);
    assert!(lines[5].starts_with("spawn ! "), "{lines:?}");
}
