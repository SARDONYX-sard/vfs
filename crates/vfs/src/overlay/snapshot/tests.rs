use super::*;
use crate::os::windows::path::{display, fold, utf16};
use crate::overlay::OverlayBuilder;
use crate::overlay::format::ATTR_DIRECTORY;
use crate::overlay::format::{Metadata, NodeFlags};

fn dir_meta() -> Metadata {
    Metadata {
        attributes: ATTR_DIRECTORY,
        ..Default::default()
    }
}

fn file_meta(size: u64) -> Metadata {
    Metadata {
        attributes: 0x20,
        size,
        ..Default::default()
    }
}

/// Pretend C:\Game and C:\Game\Data exist physically.
fn physical(p: &[u16]) -> Option<Metadata> {
    let s = display(p).to_ascii_uppercase();
    matches!(s.as_str(), r"C:\GAME" | r"C:\GAME\DATA").then(dir_meta)
}

fn sample() -> OverlayBuilder {
    let mut b = OverlayBuilder::new();
    // mod A: Data\a.esp, Data\textures\x.dds
    let a = b
        .link_dir(
            &utf16(r"D:\mods\A"),
            &utf16(r"C:\Game\Data"),
            dir_meta(),
            false,
            &mut physical,
        )
        .unwrap();
    b.add_child(
        a,
        &utf16("a.esp"),
        false,
        Some(&utf16(r"D:\mods\A\a.esp")),
        file_meta(1),
        Default::default(),
    );
    let t = b.add_child(
        a,
        &utf16("textures"),
        true,
        Some(&utf16(r"D:\mods\A\textures")),
        dir_meta(),
        Default::default(),
    );
    b.add_child(
        t,
        &utf16("x.dds"),
        false,
        Some(&utf16(r"D:\mods\A\textures\x.dds")),
        file_meta(2),
        Default::default(),
    );
    // mod B overrides x.dds and adds b.dll; higher priority -> linked later
    let bdir = b
        .link_dir(
            &utf16(r"D:\mods\B"),
            &utf16(r"C:\Game\Data"),
            dir_meta(),
            false,
            &mut physical,
        )
        .unwrap();
    let t2 = b.add_child(
        bdir,
        &utf16("Textures"),
        true,
        Some(&utf16(r"D:\mods\B\Textures")),
        dir_meta(),
        Default::default(),
    );
    b.add_child(
        t2,
        &utf16("X.dds"),
        false,
        Some(&utf16(r"D:\mods\B\Textures\X.dds")),
        file_meta(3),
        Default::default(),
    );
    b.add_child(
        bdir,
        &utf16("b.dll"),
        false,
        Some(&utf16(r"D:\mods\B\b.dll")),
        file_meta(4),
        Default::default(),
    );
    // overwrite as create target
    b.link_dir(
        &utf16(r"D:\overwrite"),
        &utf16(r"C:\Game\Data"),
        dir_meta(),
        true,
        &mut physical,
    )
    .unwrap();
    b
}

fn src(n: NodeRef<'_>) -> String {
    let mut v = Vec::new();
    assert!(n.write_source_dos(&mut v));
    display(&v)
}

#[test]
fn build_and_lookup() {
    let b = sample();
    let blob = b.build(7, b"extra", &|s| display(s).ends_with(".dll"));
    let s = Snapshot::from_bytes(blob.as_bytes()).unwrap();
    assert_eq!(s.generation(), 7);
    assert_eq!(s.extra(), b"extra");

    let n = s
        .lookup(&fold(&utf16(r"c:\game\data\TEXTURES\x.DDS")))
        .unwrap();
    assert!(!n.is_dir());
    assert_eq!(n.metadata().size, 3);
    assert_eq!(src(n), r"D:\mods\B\Textures\X.dds");

    let a = s.lookup(&fold(&utf16(r"C:\Game\Data\a.esp"))).unwrap();
    // a.esp's parent (Data) now has source = overwrite -> explicit source
    assert_eq!(src(a), r"D:\mods\A\a.esp");

    let mut nt = Vec::new();
    assert!(a.write_source_nt(&mut nt));
    assert_eq!(display(&nt), r"\??\D:\mods\A\a.esp");

    let data = s.lookup(&fold(&utf16(r"C:\GAME\DATA"))).unwrap();
    assert!(data.is_dir());
    let names: Vec<_> = data.children().map(|c| display(c.name())).collect();
    assert_eq!(names, ["a.esp", "b.dll", "textures"]); // first link keeps its casing
    assert!(data.child(&fold(&utf16("B.DLL"))).is_some());
    assert!(data.child(&fold(&utf16("c.dll"))).is_none());

    let game = s.lookup(&fold(&utf16(r"C:\Game"))).unwrap();
    assert!(!game.has_source());

    assert!(
        s.lookup(&fold(&utf16(r"C:\Game\Data\missing.esp")))
            .is_none()
    );
    assert!(s.lookup(&fold(&utf16(r"C:\Game\Dat"))).is_none());
    assert!(s.lookup(&fold(&utf16(r"Game\Data"))).is_none());

    let mut vp = Vec::new();
    n.write_virtual_path(&mut vp);
    assert_eq!(display(&vp), r"C:\Game\Data\textures\x.dds");
}

#[test]
fn deepest_and_create_target() {
    let b = sample();
    let blob = b.build(1, &[], &|_| false);
    let s = Snapshot::from_bytes(blob.as_bytes()).unwrap();
    let q = fold(&utf16(r"C:\Game\Data\new\sub\file.txt"));
    let (n, end) = s.deepest(&q).unwrap();
    assert_eq!(end, r"C:\Game\Data".len());
    let ct = n.create_target().unwrap();
    assert_eq!(src(ct), r"D:\overwrite");
    let t = s.lookup(&fold(&utf16(r"C:\Game\Data\Textures"))).unwrap();
    assert_eq!(t.create_target().unwrap().index(), n.index());
    let game = s.lookup(&fold(&utf16(r"C:\Game"))).unwrap();
    assert!(game.create_target().is_none());
}

#[test]
fn inverse() {
    let b = sample();
    let blob = b.build(1, &[], &|s| {
        display(s).to_ascii_lowercase().ends_with(".dll")
    });
    let s = Snapshot::from_bytes(blob.as_bytes()).unwrap();
    let mut buf = Vec::new();
    let n = s
        .inverse_lookup(&fold(&utf16(r"d:\MODS\b\B.DLL")), &mut buf)
        .unwrap();
    let mut vp = Vec::new();
    n.write_virtual_path(&mut vp);
    assert_eq!(display(&vp), r"C:\Game\Data\b.dll");
    assert!(
        s.inverse_lookup(&fold(&utf16(r"D:\mods\A\a.esp")), &mut buf)
            .is_none()
    );
}

#[test]
fn missing_parent_is_rejected() {
    let mut b = OverlayBuilder::new();
    let r = b.link_file(
        &utf16(r"D:\x.txt"),
        &utf16(r"C:\Nowhere\x.txt"),
        file_meta(1),
        false,
        &mut physical,
    );
    assert_eq!(r, Err(crate::overlay::LinkError::PathNotFound));
    let r = b.link_file(
        &utf16(r"D:\x.txt"),
        &utf16(r"C:\Game\x.txt"),
        file_meta(1),
        true,
        &mut physical,
    );
    assert!(r.is_ok());
    let r = b.link_file(
        &utf16(r"D:\y.txt"),
        &utf16(r"C:\Game\X.TXT"),
        file_meta(1),
        true,
        &mut physical,
    );
    assert_eq!(r, Err(crate::overlay::LinkError::AlreadyExists));
}

#[test]
fn corrupt_blobs_are_rejected() {
    let b = sample();
    let blob = b.build(1, &[], &|_| false);
    let mut bytes = blob.as_bytes().to_vec();
    // keep alignment: copy into u64 storage
    let mut words = vec![0u64; bytes.len().div_ceil(8)];
    bytemuck::cast_slice_mut::<u64, u8>(&mut words)[..bytes.len()].copy_from_slice(&bytes);
    let view = &bytemuck::cast_slice::<u64, u8>(&words)[..bytes.len()];
    assert!(Snapshot::from_bytes(view).is_ok());
    assert!(Snapshot::from_bytes(&view[..view.len() / 2]).is_err());
    bytes[0] = b'X';
    bytemuck::cast_slice_mut::<u64, u8>(&mut words)[..bytes.len()].copy_from_slice(&bytes);
    let view = &bytemuck::cast_slice::<u64, u8>(&words)[..bytes.len()];
    assert_eq!(
        Snapshot::from_bytes(view).unwrap_err(),
        FormatError::BadMagic
    );
}

#[test]
fn many_nodes_lookup() {
    let mut b = OverlayBuilder::new();
    let d = b
        .link_dir(
            &utf16(r"D:\m"),
            &utf16(r"C:\Game\Data"),
            dir_meta(),
            false,
            &mut physical,
        )
        .unwrap();
    for i in 0..5000 {
        let name = utf16(&format!("file{i}.dds"));
        let src = utf16(&format!(r"D:\m\file{i}.dds"));
        b.add_child(
            d,
            &name,
            false,
            Some(&src),
            file_meta(i),
            Default::default(),
        );
    }
    let blob = b.build(1, &[], &|_| false);
    let s = Snapshot::from_bytes(blob.as_bytes()).unwrap();
    for i in (0..5000).step_by(97) {
        let n = s
            .lookup(&fold(&utf16(&format!(r"C:\GAME\DATA\FILE{i}.DDS"))))
            .unwrap();
        assert_eq!(n.metadata().size, i);
        // derived source (parent has the same source dir)
        assert!(n.flags().contains(NodeFlags::SOURCE_DERIVED));
        assert_eq!(src(n), format!(r"D:\m\file{i}.dds"));
    }
}
