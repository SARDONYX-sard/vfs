use vfs_harness::{LINKFLAG_RECURSIVE, Link, Usvfs};

use super::*;

/// Skyrim Together, installed as a mod: it hooks our `GetModuleFileNameW`
/// detour by its name in usvfs, and must get the virtual path through it.
#[test]
fn a_program_hooks_the_module_name_detour() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (dll, probe) = build_artifacts();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("game").join("Data");
    std::fs::create_dir_all(&data).unwrap();
    let exe = root.join("mod").join("probe.exe");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::copy(&probe, &exe).unwrap();

    // SAFETY: our own usvfs-compatible DLL.
    let vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_module_name", 0) }.unwrap();
    vfs.link(&Link::Dir {
        source: root.join("mod"),
        destination: data.clone(),
        flags: LINKFLAG_RECURSIVE,
    })
    .unwrap();

    let lines = run_probe(&vfs, &exe, root, "out.txt", &["hookname".to_owned()]);
    let expect = format!(r"hookname true = {}\probe.exe", data.display());
    check(&lines, &[expect], &vfs);
}
