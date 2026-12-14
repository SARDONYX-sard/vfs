use vfs_harness::{LINKFLAG_CREATETARGET, LINKFLAG_RECURSIVE, Link, Usvfs};

use super::*;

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
    let mut vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_rmtree", 0) }.unwrap();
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
