use super::*;
use crate::os::windows::path::utf16;

#[test]
fn append_and_replay() {
    let name = format!("delta_test_{}", std::process::id());
    let w = DeltaLog::create(&name, 1).unwrap();
    let r = DeltaLog::open(&name, 1).unwrap();
    assert!(w.append(KIND_ADD, 0, &utf16(r"C:\g\a.txt"), &utf16(r"D:\o\a.txt")));
    assert!(w.append(KIND_REMOVE, FLAG_DIR, &utf16(r"C:\g\d"), &[]));
    let mut got = Vec::new();
    let (c, complete) = r.read_from(DeltaLog::start(), |rec| {
        got.push((
            rec.kind,
            rec.flags,
            rec.virtual_path.to_vec(),
            rec.source.to_vec(),
        ))
    });
    assert!(complete);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].2, utf16(r"C:\g\a.txt"));
    assert_eq!(got[0].3, utf16(r"D:\o\a.txt"));
    assert_eq!(got[1], (KIND_REMOVE, FLAG_DIR, utf16(r"C:\g\d"), vec![]));
    // Nothing new.
    assert_eq!(r.read_from(c, |_| panic!()), (c, true));
}

#[test]
fn handle_grant_roundtrip() {
    let real = utf16(r"D:\o\a.txt");
    let g = HandleGrant {
        process: ProcessId {
            pid: 0x1234_5678,
            created: 0x0123_4567_89ab_cdef,
        },
        handle: 0xfedc_ba98_7654_3210,
        real_path: &real,
    };
    let mut buf = Vec::new();
    g.encode(&mut buf);
    assert_eq!(HandleGrant::decode(&buf), Some(g));
    assert_eq!(HandleGrant::decode(&buf[..9]), None);
}
