//! `cargo xtask dist`: build and collect the MO2 file set.

use std::path::{Path, PathBuf};

use crate::{Result, cargo, run, usage};

#[cfg(not(target_os = "linux"))]
const DEFAULT_TARGETS: [&str; 2] = ["x86_64-pc-windows-msvc", "i686-pc-windows-msvc"];
#[cfg(target_os = "linux")]
const DEFAULT_TARGETS: [&str; 1] = ["x86_64-unknown-linux-gnu"];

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

pub fn dist(args: &[String]) -> Result<()> {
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
    std::fs::create_dir_all(&dist).map_err(|e| format!("{}: {e}", dist.display()))?;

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
        if t.contains("-linux-") {
            copy(&out.join("usvfs_proxy_x64"), &dist.join("usvfs"))?;
            continue;
        }
        std::fs::create_dir_all(&pdb_dir).map_err(|e| format!("{}: {e}", pdb_dir.display()))?;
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
