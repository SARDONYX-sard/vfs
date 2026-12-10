//! Build automation.
//!
//! ```text
//! cargo xtask dist [--target <triple>]... [--debug]
//! ```
//!
//! `dist` builds `usvfs_compat` (the DLL) and `usvfs_proxy` for every target
//! (default: x86_64 and i686 MSVC) in release mode and collects the outputs
//! under the names MO2 expects:
//!
//! ```text
//! target/dist/usvfs_x64.dll        target/dist/pdb/usvfs_x64.pdb
//! target/dist/usvfs_proxy_x64.exe  target/dist/pdb/usvfs_proxy_x64.pdb
//! target/dist/usvfs_x86.dll        target/dist/pdb/usvfs_x86.pdb
//! target/dist/usvfs_proxy_x86.exe  target/dist/pdb/usvfs_proxy_x86.pdb
//! ```
//!
//! Both crates always produce the `*_x64` file names; the i686 outputs are
//! renamed here.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const DEFAULT_TARGETS: [&str; 2] = ["x86_64-pc-windows-msvc", "i686-pc-windows-msvc"];

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("dist") => dist(&args[1..]),
        _ => Err(usage()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> String {
    "usage: cargo xtask dist [--target <triple>]... [--debug]".to_owned()
}

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

fn run(cmd: &mut Command) -> Result<()> {
    eprintln!("> {cmd:?}");
    let st = cmd.status().map_err(|e| format!("{cmd:?}: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("{cmd:?} failed: {st}"))
    }
}

fn target_dir() -> Result<PathBuf> {
    let out = cargo()
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err("cargo metadata failed".to_owned());
    }
    let v: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    v["target_directory"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| "cargo metadata: no target_directory".to_owned())
}

fn arch(target: &str) -> Result<&'static str> {
    match target.split('-').next() {
        Some("x86_64") => Ok("x64"),
        Some("i686" | "i586") => Ok("x86"),
        _ => Err(format!("unsupported target {target}")),
    }
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("copy {} -> {}: {e}", from.display(), to.display()))
}

fn dist(args: &[String]) -> Result<()> {
    let mut targets = Vec::new();
    let mut release = true;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--target" => targets.push(it.next().ok_or_else(usage)?.clone()),
            "--debug" => release = false,
            _ => return Err(usage()),
        }
    }
    if targets.is_empty() {
        targets = DEFAULT_TARGETS.iter().map(|t| (*t).to_owned()).collect();
    }

    let root = target_dir()?;
    let dist = root.join("dist");
    let pdb_dir = dist.join("pdb");
    std::fs::create_dir_all(&pdb_dir).map_err(|e| format!("{}: {e}", pdb_dir.display()))?;

    let profile = if release { "release" } else { "debug" };
    for t in &targets {
        let arch = arch(t)?;
        let mut cmd = cargo();
        cmd.args(["build", "--locked", "--target", t]);
        cmd.args(["-p", "usvfs_compat", "-p", "usvfs_proxy"]);
        if release {
            cmd.arg("--release");
        }
        run(&mut cmd)?;

        let out = root.join(t).join(profile);
        for (stem, ext, dest) in [
            ("usvfs_x64", "dll", format!("usvfs_{arch}.dll")),
            ("usvfs_proxy_x64", "exe", format!("usvfs_proxy_{arch}.exe")),
        ] {
            copy(&out.join(format!("{stem}.{ext}")), &dist.join(&dest))?;
            let pdb = out.join(format!("{stem}.pdb"));
            if pdb.exists() {
                let dest_pdb = Path::new(&dest).with_extension("pdb");
                copy(&pdb, &pdb_dir.join(dest_pdb))?;
            }
        }
    }
    eprintln!("dist: {}", dist.display());
    Ok(())
}
