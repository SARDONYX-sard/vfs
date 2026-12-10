//! `bench`: micro benchmark of the hooked file APIs.

use std::fmt::Write as _;
use std::io::Read;
use std::time::Instant;

pub fn bench(dir: &str, iters: u32, out: &mut String) {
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
