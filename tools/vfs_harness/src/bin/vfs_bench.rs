//! Compare usvfs-ABI DLLs on the same synthetic mod setup.
//!
//! ```text
//! vfs_bench --probe <vfs_probe.exe> [--mods 50] [--files 200] [--iters 20]
//!           [--dll <usvfs_x64.dll>]...
//! ```
//!
//! For each DLL: link `mods` mods (each `files` files, half of them
//! overriding the previous mod) onto a fake `Data` directory, then run the
//! probe's micro benchmark inside the VFS. A native run on a physically
//! merged copy is reported as the baseline.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use vfs_harness::{LINKFLAG_CREATETARGET, LINKFLAG_RECURSIVE, Link, Usvfs};

struct Opts {
    probe: PathBuf,
    dlls: Vec<PathBuf>,
    mods: usize,
    files: usize,
    iters: u32,
}

fn parse() -> Opts {
    let mut o = Opts {
        probe: PathBuf::new(),
        dlls: Vec::new(),
        mods: 50,
        files: 200,
        iters: 20,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let v = it.next().unwrap_or_else(|| panic!("missing value for {a}"));
        match a.as_str() {
            "--probe" => o.probe = v.into(),
            "--dll" => o.dlls.push(v.into()),
            "--mods" => o.mods = v.parse().unwrap(),
            "--files" => o.files = v.parse().unwrap(),
            "--iters" => o.iters = v.parse().unwrap(),
            _ => panic!("unknown argument {a}"),
        }
    }
    assert!(o.probe.is_file(), "--probe must point to vfs_probe.exe");
    o
}

fn write(p: &Path, s: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

/// game/Data with `files` base files; mod i has `files` files, the first half
/// shared with mod i-1 (overrides), the second half unique.
fn fixture(root: &Path, mods: usize, files: usize) -> (PathBuf, Vec<PathBuf>, PathBuf) {
    let data = root.join("game").join("Data");
    for f in 0..files {
        write(&data.join(format!("base_{f:05}.dat")), "base content");
    }
    let mut mod_dirs = Vec::new();
    for m in 0..mods {
        let dir = root.join("mods").join(format!("mod_{m:04}"));
        for f in 0..files {
            let name = if f < files / 2 {
                format!("shared_{f:05}.dat")
            } else {
                format!("mod{m:04}_{f:05}.dat")
            };
            write(&dir.join(&name), &format!("mod {m}"));
        }
        mod_dirs.push(dir);
    }
    let overwrite = root.join("overwrite");
    std::fs::create_dir_all(&overwrite).unwrap();
    (data, mod_dirs, overwrite)
}

fn copy_merged(data: &Path, mods: &[PathBuf], dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for src in std::iter::once(data).chain(mods.iter().map(|p| p.as_path())) {
        for e in std::fs::read_dir(src).unwrap() {
            let e = e.unwrap();
            std::fs::copy(e.path(), dst.join(e.file_name())).unwrap();
        }
    }
}

fn run_probe_native(probe: &Path, dir: &Path, iters: u32, out: &Path) -> String {
    let st = std::process::Command::new(probe)
        .args([
            "--out",
            &out.display().to_string(),
            &format!("bench:{}:{iters}", dir.display()),
        ])
        .status()
        .unwrap();
    assert!(st.success());
    std::fs::read_to_string(out).unwrap()
}

fn main() {
    let o = parse();
    let tmp = std::env::temp_dir().join(format!("vfs_bench_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (data, mods, overwrite) = fixture(&tmp, o.mods, o.files);
    println!(
        "fixture: {} mods x {} files, {} base files, iters {}",
        o.mods, o.files, o.files, o.iters
    );

    let merged = tmp.join("merged");
    copy_merged(&data, &mods, &merged);
    let out = tmp.join("out.txt");
    println!(
        "\n== native (physically merged copy)\n{}",
        run_probe_native(&o.probe, &merged, o.iters, &out)
    );

    #[cfg(target_os = "linux")]
    let native = [PathBuf::from("Linux OverlayFS")];
    #[cfg(target_os = "linux")]
    let backends = &native;
    #[cfg(windows)]
    let backends = &o.dlls;
    for dll in backends {
        #[cfg(target_os = "linux")]
        let vfs = Usvfs::new();
        #[cfg(windows)]
        let instance = format!("vfs_bench_{}", std::process::id());
        // SAFETY: the user passes usvfs-ABI DLLs.
        #[cfg(windows)]
        let vfs = match unsafe { Usvfs::load(dll, &instance, 3) } {
            Ok(v) => v,
            Err(e) => {
                println!("== {}: load failed: {e}", dll.display());
                continue;
            }
        };
        let t = Instant::now();
        for m in &mods {
            vfs.link(&Link::Dir {
                source: m.clone(),
                destination: data.clone(),
                flags: LINKFLAG_RECURSIVE,
            })
            .unwrap();
        }
        vfs.link(&Link::Dir {
            source: overwrite.clone(),
            destination: data.clone(),
            flags: LINKFLAG_RECURSIVE | LINKFLAG_CREATETARGET,
        })
        .unwrap();
        let link_time = t.elapsed();
        let args = vec![
            "--out".to_owned(),
            out.display().to_string(),
            format!("bench:{}:{}", data.display(), o.iters),
        ];
        let _ = std::fs::remove_file(&out);
        let r = vfs.run_hooked(&o.probe, &args, None, Duration::from_secs(600));
        println!("\n== {}", dll.display());
        println!(
            "link {} mods: {:.1} ms",
            mods.len(),
            link_time.as_secs_f64() * 1e3
        );
        match r {
            Ok((code, wall)) => {
                println!(
                    "hooked run: exit {code}, wall {:.1} ms",
                    wall.as_secs_f64() * 1e3
                );
                print!(
                    "{}",
                    std::fs::read_to_string(&out).unwrap_or_else(|_| "(no output)\n".into())
                );
            }
            Err(e) => println!("hooked run failed: {e}"),
        }
        drop(vfs);
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
