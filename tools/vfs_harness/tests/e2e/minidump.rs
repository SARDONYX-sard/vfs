use super::*;

#[test]
fn create_minidump() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (dll, _) = build_artifacts();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("dumps");
    let wide: Vec<u16> = dir
        .display()
        .to_string()
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: our own DLL; the export has this signature.
    let code = unsafe {
        let lib = libloading::Library::new(&dll).unwrap();
        let f: libloading::Symbol<
            unsafe extern "system" fn(*mut std::ffi::c_void, u8, *const u16) -> i32,
        > = lib.get(b"usvfsCreateMiniDump").unwrap();
        // CrashDumpsType::Mini
        f(std::ptr::null_mut(), 1, wide.as_ptr())
    };
    assert_eq!(code, 0);
    let dumps: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "dmp"))
        .collect();
    assert_eq!(dumps.len(), 1);
    assert!(dumps[0].metadata().unwrap().len() > 0);
}
