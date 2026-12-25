use vfs_harness::{LINKFLAG_CREATETARGET, LINKFLAG_RECURSIVE, Link, Usvfs};

use super::*;

/// Files of the game directory, of a mod, and those of both.
fn game_files(data: &Path) {
    write(&data.join("base.txt"), "base");
    write(&data.join("both").join("in.txt"), "both");
    write(&data.join("merged").join("game.txt"), "game");
}

fn mod_files(data: &Path) {
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    write(&data.join("mod.txt"), "mod");
    write(&data.join("only").join("in.txt"), "in");
    write(&data.join("only").join("set.ini"), "[s]\r\nkey=1\r\n");
    write(&data.join("both").join("set.ini"), "[s]\r\nkey=2\r\n");
    write(&data.join("merged").join("mod.txt"), "mod");
    write(&data.join("merged").join("sub").join("mod.txt"), "sub");
    write(&data.join("only2").join("deep").join("x.txt"), "x");
    std::fs::copy(
        system.join("version.dll"),
        data.join("only").join("lib.dll"),
    )
    .unwrap();
}

/// Win32 calls below a virtual directory answer as below a real one, down to
/// the error codes.
///
/// `VFS_E2E_DLL` runs another DLL with the usvfs API instead of ours.
#[test]
fn a_virtual_directory_behaves_like_a_real_one() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (dll, probe) = build_artifacts();
    let dll = std::env::var_os("VFS_E2E_DLL").map_or(dll, PathBuf::from);
    let tmp = tempfile::tempdir().unwrap();
    // `TEMP` may have a short name (`RUNNER~1`), which some calls expand.
    let root = tmp.path().canonicalize().unwrap().display().to_string();
    let root = Path::new(root.trim_start_matches(r"\\?\"));

    // Same length: some calls depend on it.
    let real = root.join("real").join("Data");
    let data = root.join("game").join("Data");
    game_files(&real);
    mod_files(&real);
    game_files(&data);
    // A longer path than the virtual one.
    let source = root.join("a mod with a long name");
    mod_files(&source);
    let overwrite = root.join("overwrite");
    std::fs::create_dir_all(&overwrite).unwrap();

    let expect = root.join("real.txt");
    let status = Command::new(&probe)
        .arg("--out")
        .arg(&expect)
        .arg(format!("win32:{}", real.display()))
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success());
    let expect = std::fs::read_to_string(&expect).unwrap();

    // SAFETY: a DLL with the usvfs API.
    let vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_win32", 0) }.unwrap();
    for (source, flags) in [
        (&source, LINKFLAG_RECURSIVE),
        (&overwrite, LINKFLAG_RECURSIVE | LINKFLAG_CREATETARGET),
    ] {
        vfs.link(&Link::Dir {
            source: source.clone(),
            destination: data.clone(),
            flags,
        })
        .unwrap();
    }
    let ops = [format!("win32:{}", data.display())];
    let lines = run_probe(&vfs, &probe, root, "virtual.txt", &ops);

    let differences: Vec<String> = expect
        .lines()
        .zip(&lines)
        .filter(|(real, seen)| real != seen)
        .map(|(real, seen)| format!("real    {real}\nvirtual {seen}"))
        .collect();
    assert!(differences.is_empty(), "\n{}", differences.join("\n"));
    assert_eq!(expect.lines().count(), lines.len());
}
