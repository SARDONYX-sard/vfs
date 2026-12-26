use super::*;
use crate::NodeFlags;
use crate::OverlayBuilder;
use crate::format::Metadata;
use vfs_path::{fold, utf16};

#[test]
fn builder_from_snapshot_roundtrip() {
    let mut b = OverlayBuilder::new();
    let mut phys = |_: &[u16]| {
        Some(Metadata {
            attributes: 0x10,
            ..Default::default()
        })
    };
    let d = b
        .link_dir(
            &utf16(r"D:\m"),
            &utf16(r"C:\G\Data"),
            Metadata::default(),
            NodeFlags::CREATE_TARGET,
            &mut phys,
        )
        .unwrap();
    b.add_child(
        d,
        &utf16("x.esp"),
        false,
        Some(&utf16(r"D:\other\x.esp")),
        Metadata::default(),
        Default::default(),
    );
    let blob = b.build(3, &[], &|_| false);
    let s = Snapshot::from_bytes(blob.as_bytes()).unwrap();
    let b2 = OverlayBuilder::from_snapshot(&s);
    assert_eq!(b.dump(), b2.dump());
    // SAFETY: same blob as validated above.
    let t = unsafe { Snapshot::from_validated(blob.as_bytes()) };
    assert!(t.lookup(&fold(&utf16(r"C:\G\DATA\X.ESP"))).is_some());
}
