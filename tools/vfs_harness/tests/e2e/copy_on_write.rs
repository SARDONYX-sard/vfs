use vfs_harness::{LINKFLAG_COPYONWRITE, LINKFLAG_CREATETARGET, LINKFLAG_RECURSIVE, Link, Usvfs};

use super::*;

/// Every file below `dir` with its text, to compare a mod before and after.
fn contents(dir: &Path) -> Vec<(String, String)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).unwrap().display().to_string();
                out.push((rel, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn link(vfs: &Usvfs, mods: &[&PathBuf], output: &Path, data: &Path) {
    let output = (output, LINKFLAG_CREATETARGET | LINKFLAG_COPYONWRITE);
    for (source, flags) in mods.iter().map(|m| (m.as_path(), 0)).chain([output]) {
        vfs.link(&Link::Dir {
            source: source.to_owned(),
            destination: data.to_owned(),
            flags: LINKFLAG_RECURSIVE | flags,
        })
        .unwrap();
    }
}

/// Whatever a program does to the files of mods, it does to copies in the
/// output folder: the mods stay as they were.
#[test]
fn mods_keep_their_files() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (dll, probe) = build_artifacts();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("game").join("Data");
    write(&data.join("base.txt"), "base");
    let mod_a = root.join("modA");
    for name in [
        "truncated",
        "appended",
        "deleted",
        "remade",
        "renamed",
        "replaced",
        "kept",
    ] {
        write(&mod_a.join(name).with_extension("txt"), name);
    }
    write(&mod_a.join("tree").join("sub").join("deep.txt"), "deep");
    write(&mod_a.join("moved").join("sub").join("deep.txt"), "deep");
    write(&mod_a.join("moved").join("gone.txt"), "gone");
    let mod_b = root.join("modB");
    write(&mod_b.join("tree").join("b.txt"), "b");
    write(&mod_b.join("moved").join("b.txt"), "b");
    let output = root.join("output");
    write(&output.join("own.txt"), "own");
    let before = (contents(&mod_a), contents(&mod_b));

    // SAFETY: our own usvfs-compatible DLL.
    let vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_copy_on_write", 0) }.unwrap();
    link(&vfs, &[&mod_a, &mod_b], &output, &data);

    let d = data.display().to_string();
    let lines = run_probe(
        &vfs,
        &probe,
        root,
        "out1.txt",
        &[
            format!(r"write:{d}\truncated.txt=new"),
            format!(r"read:{d}\truncated.txt"),
            format!(r"append:{d}\appended.txt=+more"),
            format!(r"read:{d}\appended.txt"),
            format!(r"delete:{d}\deleted.txt"),
            format!(r"exists:{d}\deleted.txt"),
            format!(r"delete:{d}\remade.txt"),
            format!(r"write:{d}\remade.txt=again"),
            format!(r"read:{d}\remade.txt"),
            format!(r"rename:{d}\renamed.txt={d}\name2.txt"),
            format!(r"exists:{d}\renamed.txt"),
            format!(r"read:{d}\name2.txt"),
            // Save as many programs do: a new file, renamed over the old one.
            format!(r"write:{d}\tmp.txt=saved"),
            format!(r"rename:{d}\tmp.txt={d}\replaced.txt"),
            format!(r"read:{d}\replaced.txt"),
            // Both names would be the mod's file, open for writing.
            format!(r"hardlink:{d}\kept.txt={d}\link.txt"),
            format!(r"write:{d}\own.txt=changed"),
            format!(r"write:{d}\base.txt=in place"),
            format!(r"rmtree:{d}\tree"),
            format!(r"exists:{d}\tree"),
            format!(r"delete:{d}\moved\gone.txt"),
            format!(r"rename:{d}\moved={d}\there"),
            format!(r"exists:{d}\moved"),
            format!(r"list:{d}\there"),
            format!(r"read:{d}\there\sub\deep.txt"),
            format!(r"read:{d}\kept.txt"),
        ],
    );
    let hard_link = lines.iter().find(|l| l.starts_with("hardlink ")).unwrap();
    assert!(hard_link.contains(" ! "), "refused: {hard_link}");
    check(
        &lines,
        &[
            format!(r"write {d}\truncated.txt = ok"),
            format!(r"read {d}\truncated.txt = new"),
            format!(r"append {d}\appended.txt = ok"),
            format!(r"read {d}\appended.txt = appended+more"),
            format!(r"delete {d}\deleted.txt = ok"),
            format!(r"exists {d}\deleted.txt = false"),
            format!(r"delete {d}\remade.txt = ok"),
            format!(r"write {d}\remade.txt = ok"),
            format!(r"read {d}\remade.txt = again"),
            format!(r"rename {d}\renamed.txt = ok"),
            format!(r"exists {d}\renamed.txt = false"),
            format!(r"read {d}\name2.txt = renamed"),
            format!(r"write {d}\tmp.txt = ok"),
            format!(r"rename {d}\tmp.txt = ok"),
            format!(r"read {d}\replaced.txt = saved"),
            hard_link.clone(),
            format!(r"write {d}\own.txt = ok"),
            format!(r"write {d}\base.txt = ok"),
            format!(r"rmtree {d}\tree = ok"),
            format!(r"exists {d}\tree = false"),
            format!(r"delete {d}\moved\gone.txt = ok"),
            format!(r"rename {d}\moved = ok"),
            format!(r"exists {d}\moved = false"),
            format!(r"list {d}\there = b.txt,sub\"),
            format!(r"read {d}\there\sub\deep.txt = deep"),
            format!(r"read {d}\kept.txt = kept"),
        ],
        &vfs,
    );

    // A second process sees the copies.
    let second = run_probe(
        &vfs,
        &probe,
        root,
        "out2.txt",
        &[
            format!(r"read:{d}\appended.txt"),
            format!(r"append:{d}\appended.txt=+2"),
            format!(r"read:{d}\appended.txt"),
            format!(r"exists:{d}\deleted.txt"),
        ],
    );
    check(
        &second,
        &[
            format!(r"read {d}\appended.txt = appended+more"),
            format!(r"append {d}\appended.txt = ok"),
            format!(r"read {d}\appended.txt = appended+more+2"),
            format!(r"exists {d}\deleted.txt = false"),
        ],
        &vfs,
    );

    assert_eq!((contents(&mod_a), contents(&mod_b)), before);
    // What was only read or deleted leaves nothing behind.
    let text = |(a, b): (&str, &str)| (a.to_owned(), b.to_owned());
    assert_eq!(
        contents(&output),
        [
            ("appended.txt", "appended+more+2"),
            ("name2.txt", "renamed"),
            ("own.txt", "changed"),
            ("remade.txt", "again"),
            ("replaced.txt", "saved"),
            (r"there\b.txt", "b"),
            (r"there\sub\deep.txt", "deep"),
            ("truncated.txt", "new"),
        ]
        .map(text)
    );
    // The game's own file is no file of a mod.
    let base = std::fs::read_to_string(data.join("base.txt")).unwrap();
    assert_eq!(base, "in place");
}

/// A program that opens files for writing and only reads them (C++'s
/// `std::fstream` does) leaves no copies: they would cover newer files of the
/// mod in the next session.
#[test]
fn unchanged_copies_go() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (dll, probe) = build_artifacts();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("game").join("Data");
    write(&data.join("base.txt"), "base");
    let mod_a = root.join("modA");
    write(&mod_a.join("top.txt"), "top");
    write(&mod_a.join("new").join("sub").join("read.txt"), "read");
    write(&mod_a.join("new").join("changed.txt"), "changed");
    write(&mod_a.join("had").join("read.txt"), "read");
    let output = root.join("output");
    std::fs::create_dir_all(output.join("had")).unwrap();

    let d = data.display().to_string();
    let files = [
        r"top.txt",
        r"new\sub\read.txt",
        r"new\changed.txt",
        r"had\read.txt",
    ];
    let mut ops = files.map(|f| format!(r"readrw:{d}\{f}")).to_vec();
    ops.push(format!(r"append:{d}\new\changed.txt=+more"));
    {
        // SAFETY: our own usvfs-compatible DLL.
        let vfs = unsafe { Usvfs::load(&dll, "vfs_e2e_unchanged_copies", 0) }.unwrap();
        link(&vfs, &[&mod_a], &output, &data);
        let lines = run_probe(&vfs, &probe, root, "out1.txt", &ops);
        check(
            &lines,
            &[
                format!(r"readrw {d}\top.txt = top"),
                format!(r"readrw {d}\new\sub\read.txt = read"),
                format!(r"readrw {d}\new\changed.txt = changed"),
                format!(r"readrw {d}\had\read.txt = read"),
                format!(r"append {d}\new\changed.txt = ok"),
            ],
            &vfs,
        );
        // Programs started later in the session still find the copies.
        assert_eq!(contents(&output).len(), files.len());
    }

    let changed = (r"new\changed.txt".to_owned(), "changed+more".to_owned());
    assert_eq!(contents(&output), [changed]);
    assert!(!output.join("new").join("sub").exists(), "made for a copy");
    assert!(output.join("had").is_dir(), "was there before");
    assert_eq!(contents(&mod_a).len(), files.len());
}
