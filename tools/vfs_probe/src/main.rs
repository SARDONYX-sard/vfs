//! Workload executable launched *inside* the virtual file system.
//!
//! ```text
//! vfs_probe --out <file> <op>...
//!   read:<path>            print file content
//!   readrw:<path>          the same, opened for writing too (as `std::fstream` does)
//!   list:<dir>             print sorted entry names (dirs get a trailing '\')
//!   exists:<path>          print true/false
//!   size:<path>            print metadata length
//!   write:<path>=<text>    create/overwrite a file
//!   append:<path>=<text>   write at the end of an existing file
//!   delete:<path>          delete a file
//!   rmdir:<path>           remove an empty directory
//!   rmtree:<path>          remove a directory recursively
//!   mkdir:<path>           create a directory
//!   rename:<from>=<to>     rename / move
//!   copy:<from>=<to>       copy a file
//!   hardlink:<file>=<new>  give a file a second name
//!   final:<path>           canonical path (GetFinalPathNameByHandleW)
//!   cd:<dir>               set the current directory
//!   cwd                    print the current directory
//!   apclist:<dir>          list through NtQueryDirectoryFile with an APC
//!   dupdelete:<path>       delete through a DuplicateHandle copy, original closed first
//!   xdup:<path>            hand a handle to a child probe (`adopt`) that reports its
//!                          final path and deletes the file through it
//!   adopt                  read a handle value from stdin (see `xdup`)
//!   module                 print GetModuleFileNameW of the probe itself
//!   hookname               hook GetModuleFileNameW as Skyrim Together does under MO2,
//!                          then print whether the hook ran and what it returned
//!   spawn:<exe>=<file>     run another probe, `<exe> --out <file> module`, by its
//!                          command line only (as Chromium does), print what it wrote
//!   spawnbare:<exe>=<file> the same, without quotes around the path
//!   spawnapp:<exe>=<file>  the same, with the path as the application name too
//!   win32:<dir>            many Win32 calls below a directory, see `win32`
//!   bench:<dir>:<iters>    micro benchmark (attributes / open+read / enumerate)
//! ```
//!
//! Results go to `--out` (a path outside the VFS) one line per op, so the
//! harness can compare them without console plumbing.

mod apc;
mod bench;
mod handles;
mod module_name;
mod spawn;
mod win32;

use std::fmt::Write as _;

fn op(spec: &str, out: &mut String) {
    let (cmd, arg) = spec.split_once(':').unwrap_or((spec, ""));
    match cmd {
        "read" => match std::fs::read_to_string(arg) {
            Ok(s) => writeln!(out, "read {arg} = {}", s.trim_end()).unwrap(),
            Err(e) => writeln!(out, "read {arg} ! {}", e.kind()).unwrap(),
        },
        "readrw" => {
            let file = std::fs::OpenOptions::new().read(true).write(true).open(arg);
            match file.and_then(std::io::read_to_string) {
                Ok(s) => writeln!(out, "readrw {arg} = {}", s.trim_end()).unwrap(),
                Err(e) => writeln!(out, "readrw {arg} ! {}", e.kind()).unwrap(),
            }
        }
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
        "append" => {
            use std::io::Write as _;
            let (path, text) = arg.split_once('=').unwrap_or((arg, ""));
            let file = std::fs::OpenOptions::new().append(true).open(path);
            let done = file.and_then(|mut f| f.write_all(text.as_bytes()));
            report(out, "append", path, done);
        }
        "delete" => report(out, "delete", arg, std::fs::remove_file(arg)),
        "rmdir" => report(out, "rmdir", arg, std::fs::remove_dir(arg)),
        "rmtree" => report(out, "rmtree", arg, std::fs::remove_dir_all(arg)),
        "mkdir" => report(out, "mkdir", arg, std::fs::create_dir(arg)),
        "rename" => {
            let (from, to) = arg.split_once('=').unwrap_or((arg, ""));
            report(out, "rename", from, std::fs::rename(from, to));
        }
        "copy" => {
            let (from, to) = arg.split_once('=').unwrap_or((arg, ""));
            report(out, "copy", from, std::fs::copy(from, to).map(|_| ()));
        }
        "hardlink" => {
            let (file, new) = arg.split_once('=').unwrap_or((arg, ""));
            report(out, "hardlink", file, std::fs::hard_link(file, new));
        }
        "final" => match std::fs::canonicalize(arg) {
            Ok(p) => writeln!(out, "final {arg} = {}", p.display()).unwrap(),
            Err(e) => writeln!(out, "final {arg} ! {}", e.kind()).unwrap(),
        },
        "cd" => report(out, "cd", arg, std::env::set_current_dir(arg)),
        "cwd" => match std::env::current_dir() {
            Ok(p) => writeln!(out, "cwd = {}", p.display()).unwrap(),
            Err(e) => writeln!(out, "cwd ! {}", e.kind()).unwrap(),
        },
        "apclist" => apc::apc_list(arg, out),
        "dupdelete" => report(out, "dupdelete", arg, handles::dup_delete(arg)),
        "xdup" => {
            let r = handles::cross_dup(arg, out);
            report(out, "xdup", arg, r);
        }
        "adopt" => handles::adopt(out),
        "module" => {
            let p = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            writeln!(out, "module = {p}").unwrap();
        }
        "win32" => win32::run(arg, out),
        "hookname" => module_name::hook(out),
        "spawn" | "spawnbare" | "spawnapp" => {
            let (exe, file) = arg.split_once('=').unwrap_or((arg, ""));
            match spawn::spawn(exe, file, cmd) {
                Ok(text) => writeln!(out, "{cmd} {}", text.trim_end()).unwrap(),
                Err(e) => writeln!(out, "{cmd} ! {e}").unwrap(),
            }
        }
        "bench" => {
            let (dir, iters) = arg.rsplit_once(':').unwrap_or((arg, "100"));
            bench::bench(dir, iters.parse().unwrap_or(100), out);
        }
        _ => writeln!(out, "unknown op {spec}").unwrap(),
    }
}

fn report(out: &mut String, name: &str, arg: &str, r: std::io::Result<()>) {
    match r {
        Ok(()) => writeln!(out, "{name} {arg} = ok").unwrap(),
        Err(e) => writeln!(out, "{name} {arg} ! {}", e.kind()).unwrap(),
    }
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
