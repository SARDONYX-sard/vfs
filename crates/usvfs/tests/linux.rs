#![cfg(target_os = "linux")]

use std::fs;
use std::process::Command;
use std::time::Duration;
use vfs::os::linux::UsvfsExt;
use vfs::*;

const PROXY: &str = env!("CARGO_BIN_EXE_usvfs");

#[test]
fn virtual_working_directory_and_failed_setup() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let source = root.join("source");
    fs::create_dir(&data).unwrap();
    fs::create_dir_all(source.join("only-in-mod")).unwrap();
    fs::write(source.join("only-in-mod/file"), "contents").unwrap();
    let mut vfs = Usvfs::new();
    vfs.link(&Link::Dir {
        source: source.clone(),
        destination: data.clone(),
        flags: LINKFLAG_RECURSIVE,
    })
    .unwrap();
    assert!(vfs.dump().contains("source"));
    let (code, _) = vfs
        .run_hooked(
            std::path::Path::new("test"),
            &["-f".into(), "file".into()],
            Some(&data.join("only-in-mod")),
            Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(code, 0);

    fs::rename(source, root.join("missing")).unwrap();
    let mut cmd = Command::new("touch");
    cmd.arg(data.join("must-not-run"));
    assert!(vfs.run(cmd, None).is_err());
    assert!(!data.join("must-not-run").exists());
}

#[test]
fn process_tree_sees_layer_order_and_persistent_copy_up() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in [
        "game/sub",
        "mod a/sub",
        "mod:b,c/sub",
        "upper",
        "extra",
        "extra-mod",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    for (name, content) in [
        ("game/base", "base"),
        ("game/sub/override", "game"),
        ("mod a/sub/override", "a"),
        ("mod:b,c/sub/override", "b"),
        ("mod a/old", "old"),
        ("mod a/delete", "delete"),
        ("extra-mod/name", "other"),
        ("single", "single"),
    ] {
        fs::write(root.join(name), content).unwrap();
    }
    let launch = |script: &str| {
        Command::new(PROXY)
            .current_dir(root.join("game"))
            .args([
                "--data",
                ".",
                "--mod",
                "../mod a",
                "--mod",
                "../mod:b,c",
                "--file",
                "../single",
                "alias",
                "--overwrite",
                "../upper",
                "--data",
                "../extra",
                "--mod",
                "../extra-mod",
                "--",
                "sh",
                "-ec",
                script,
            ])
            .status()
            .unwrap()
    };
    assert!(
        launch(
            r#"
        test "$(cat sub/override)" = b
        test "$(cat alias)" = single
        test "$(cat ../extra/name)" = other
        test "$(ls -1 | paste -sd,)" = alias,base,delete,old,sub
        echo changed >sub/override
        mkdir new
        cp base new/created
        mv old renamed
        rm delete
        sh -ec 'test "$(cat new/created)" = base && test ! -e delete'
    "#
        )
        .success()
    );
    for (name, expected) in [
        ("game/sub/override", "game"),
        ("mod:b,c/sub/override", "b"),
        ("upper/sub/override", "changed\n"),
        ("upper/new/created", "base"),
        ("upper/renamed", "old"),
        ("mod a/delete", "delete"),
    ] {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), expected);
    }
    assert!(!root.join("game/new").exists());
    assert!(!root.join("game/alias").exists());
    assert_eq!(
        launch("test ! -e delete; test ! -e old; test -f renamed; exit 23").code(),
        Some(23)
    );
    assert!(!fs::read_dir(root).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".usvfs-work-")
    }));
}

#[test]
fn shallow_links_ephemeral_writes_and_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("game");
    let source = tmp.path().join("mod");
    fs::create_dir(&data).unwrap();
    fs::create_dir_all(source.join("nested")).unwrap();
    fs::write(source.join("file"), "original").unwrap();
    let mut vfs = Usvfs::new();
    let mut link = |source, flags| {
        vfs.link(&Link::Dir {
            source,
            destination: data.clone(),
            flags,
        })
    };
    assert!(link(data.clone(), LINKFLAG_RECURSIVE).is_err());
    link(source.clone(), 0).unwrap();
    assert_eq!(
        vfs.link(&Link::File {
            source: source.join("file"),
            destination: data.join("file"),
            flags: LINKFLAG_FAILIFEXISTS
        })
        .unwrap_err()
        .kind(),
        std::io::ErrorKind::AlreadyExists
    );
    let mut cmd = Command::new("sh");
    cmd.current_dir(&data)
        .args(["-ec", "test -f file; test ! -e nested; echo new >file"]);
    assert!(vfs.run(cmd, None).unwrap().success());
    assert!(!data.join("file").exists());
    assert_eq!(fs::read_to_string(source.join("file")).unwrap(), "original");
    let mut cmd = Command::new("sleep");
    cmd.arg("10");
    assert_eq!(
        vfs.run(cmd, Some(Duration::from_millis(10)))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::TimedOut
    );
}
