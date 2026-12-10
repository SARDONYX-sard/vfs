//! Workload executable launched *inside* the virtual file system.
//!
//! ```text
//! vfs_probe --out <file> <op>...
//!   read:<path>            print file content
//!   list:<dir>             print sorted entry names (dirs get a trailing '\')
//!   exists:<path>          print true/false
//!   size:<path>            print metadata length
//!   write:<path>=<text>    create/overwrite a file
//!   module                 print GetModuleFileNameW of the probe itself
//!   bench:<dir>:<iters>    micro benchmark (attributes / open+read / enumerate)
//! ```
//!
//! Results go to `--out` (a path outside the VFS) one line per op, so the
//! harness can compare them without console plumbing.

use std::fmt::Write as _;
use std::io::Read;
use std::time::Instant;

fn op(spec: &str, out: &mut String) {
    let (cmd, arg) = spec.split_once(':').unwrap_or((spec, ""));
    match cmd {
        "read" => match std::fs::read_to_string(arg) {
            Ok(s) => writeln!(out, "read {arg} = {}", s.trim_end()).unwrap(),
            Err(e) => writeln!(out, "read {arg} ! {}", e.kind()).unwrap(),
        },
        "list" => match std::fs::read_dir(arg) {
            Ok(rd) => {
                let mut names: Vec<String> = rd
                    .filter_map(Result::ok)
                    .map(|e| {
                        let mut n = e.file_name().to_string_lossy().into_owned();
                        if e.file_type().is_ok_and(|t| t.is_dir()) {
                            n.push('\\');
                        }
                        n
                    })
                    .collect();
                names.sort_by_key(|n| n.to_lowercase());
                writeln!(out, "list {arg} = {}", names.join(",")).unwrap();
            }
            Err(e) => writeln!(out, "list {arg} ! {}", e.kind()).unwrap(),
        },
        "exists" => writeln!(out, "exists {arg} = {}", std::path::Path::new(arg).exists()).unwrap(),
        "size" => match std::fs::metadata(arg) {
            Ok(m) => writeln!(out, "size {arg} = {}", m.len()).unwrap(),
            Err(e) => writeln!(out, "size {arg} ! {}", e.kind()).unwrap(),
        },
        "write" => {
            let (path, text) = arg.split_once('=').unwrap_or((arg, ""));
            match std::fs::write(path, text) {
                Ok(()) => writeln!(out, "write {path} = ok").unwrap(),
                Err(e) => writeln!(out, "write {path} ! {}", e.kind()).unwrap(),
            }
        }
        "module" => {
            let p = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            writeln!(out, "module = {p}").unwrap();
        }
        "bench" => {
            let (dir, iters) = arg.rsplit_once(':').unwrap_or((arg, "100"));
            bench(dir, iters.parse().unwrap_or(100), out);
        }
        _ => writeln!(out, "unknown op {spec}").unwrap(),
    }
}

fn bench(dir: &str, iters: u32, out: &mut String) {
    let files: Vec<std::path::PathBuf> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.path())
            .collect(),
        Err(e) => {
            writeln!(out, "bench {dir} ! {}", e.kind()).unwrap();
            return;
        }
    };
    let missing: Vec<std::path::PathBuf> = (0..files.len().max(1))
        .map(|i| std::path::Path::new(dir).join(format!("missing_{i}.none")))
        .collect();
    let mut buf = Vec::with_capacity(64 * 1024);

    let mut time = |name: &str, n: usize, f: &mut dyn FnMut()| {
        let t = Instant::now();
        for _ in 0..iters {
            f();
        }
        let ns = t.elapsed().as_nanos() as f64 / (iters as f64 * n.max(1) as f64);
        writeln!(out, "bench {name} = {ns:.0} ns/op").unwrap();
    };
    time("metadata", files.len(), &mut || {
        for f in &files {
            let _ = std::hint::black_box(std::fs::metadata(f));
        }
    });
    time("missing", missing.len(), &mut || {
        for f in &missing {
            let _ = std::hint::black_box(std::fs::metadata(f));
        }
    });
    time("open_read", files.len(), &mut || {
        for f in &files {
            if let Ok(mut h) = std::fs::File::open(f) {
                buf.clear();
                let _ = h.read_to_end(&mut buf);
            }
        }
    });
    time("enumerate", 1, &mut || {
        if let Ok(rd) = std::fs::read_dir(dir) {
            std::hint::black_box(rd.count());
        }
    });
    writeln!(out, "bench files = {}", files.len()).unwrap();
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut out_path = None;
    let mut ops = Vec::new();
    while let Some(a) = args.next() {
        if a == "--out" {
            out_path = args.next();
        } else {
            ops.push(a);
        }
    }
    let mut out = String::new();
    for o in &ops {
        op(o, &mut out);
    }
    match out_path {
        Some(p) => std::fs::write(p, out).expect("write --out"),
        None => print!("{out}"),
    }
}
