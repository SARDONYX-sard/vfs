use super::*;

fn s(v: &[u16]) -> String {
    display(v)
}

#[test]
fn fold_ascii_and_unicode() {
    assert_eq!(s(&fold(&utf16("abc/Def\\ö"))), "ABC\\DEF\\Ö");
    // Lone surrogate survives folding.
    let lone = [0xD800u16, b'a' as u16];
    assert_eq!(fold(&lone), vec![0xD800, b'A' as u16]);
}

#[test]
fn hash_is_case_insensitive_via_fold() {
    let a = fold(&utf16(r"C:\Game\Data\Foo.DDS"));
    let b = fold(&utf16(r"c:\game\data\foo.dds"));
    assert_eq!(hash_folded(&a), hash_folded(&b));
    assert_ne!(
        hash_folded(&a),
        hash_folded(&fold(&utf16(r"c:\game\data\foo.dd")))
    );
}

#[test]
fn normalize() {
    let n = |x: &str| normalize_dos(&utf16(x)).map(|v| s(&v));
    assert_eq!(n(r"C:\a\b\..\c\.\d\\"), Some(r"C:\a\c\d".into()));
    assert_eq!(n(r"\\?\C:\a/b"), Some(r"C:\a\b".into()));
    assert_eq!(n(r"\??\C:\a"), Some(r"C:\a".into()));
    assert_eq!(n(r"\\srv\share\x\..\y"), Some(r"\\srv\share\y".into()));
    assert_eq!(n(r"\\?\UNC\srv\share\x"), Some(r"\\srv\share\x".into()));
    assert_eq!(n(r"C:\"), Some("C:".into()));
    assert_eq!(n(r"C:\..\.."), Some("C:".into()));
    assert_eq!(n(r"rel\x"), None);
}

#[test]
fn nt_conversion() {
    assert_eq!(s(&dos_to_nt(&utf16(r"C:\x"))), r"\??\C:\x");
    assert_eq!(s(&dos_to_nt(&utf16(r"\\srv\s\x"))), r"\??\UNC\srv\s\x");
    match nt_to_key_input(&utf16(r"\??\C:\x")) {
        Some(NtKeyInput::Dos(d)) => assert_eq!(s(d), r"C:\x"),
        other => panic!("{other:?}"),
    }
    match nt_to_key_input(&utf16(r"\??\unc\srv\x")) {
        Some(NtKeyInput::Unc(d)) => assert_eq!(s(d), r"srv\x"),
        other => panic!("{other:?}"),
    }
    assert!(nt_to_key_input(&utf16(r"\Device\HarddiskVolume1\x")).is_none());
}

#[test]
fn path_ops() {
    let p = WinPathBuf::from_str_lossless(r"C:\Game\Data\file.dds");
    assert_eq!(p.parent().unwrap().display(), r"C:\Game\Data");
    assert_eq!(p.file_name().unwrap().display(), "file.dds");
    let base = WinPathBuf::from_str_lossless(r"c:\game");
    assert_eq!(
        p.strip_prefix_ci(&base).unwrap().display(),
        r"Data\file.dds"
    );
    let other = WinPathBuf::from_str_lossless(r"c:\gam");
    assert!(p.strip_prefix_ci(&other).is_none());
    let j = base.joined(&utf16(r"\x\y"));
    assert_eq!(j.display(), r"c:\game\x\y");
    assert_eq!(*j.as_nul_terminated().last().unwrap(), 0);
    let comps: Vec<_> = p.components().map(|c| c.display()).collect();
    assert_eq!(comps, ["C:", "Game", "Data", "file.dds"]);
}
