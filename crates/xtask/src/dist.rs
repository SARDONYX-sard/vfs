//! Build and collect platform-specific artifacts.
use crate::{Result, cargo, run, usage};
use std::path::{Path, PathBuf};

use vfs::os::windows::WindowsBinaries;
use vfs::target::{Cpu, Os, Target};

enum Distribution {
    Windows(WindowsBinaries),
    Linux(Cpu),
}

impl Distribution {
    fn for_target(target: Target) -> Result<Self> {
        match target.os {
            Os::Linux => Ok(Self::Linux(target.cpu)),
            Os::Windows => WindowsBinaries::for_cpu(target.cpu)
                .map(Self::Windows)
                .ok_or_else(|| format!("unsupported Windows CPU {:?}", target.cpu)),
            Os::MacOs => Err("the macOS backend is not implemented".to_owned()),
        }
    }

    fn packages(&self, static_musl: bool) -> &'static [&'static str] {
        match self {
            Self::Windows(_) => &["usvfs_compat", "usvfs_proxy"],
            Self::Linux(_) if static_musl => &["usvfs"],
            Self::Linux(_) => &["usvfs", "usvfs_compat", "usvfs_proxy"],
        }
    }

    fn collect(&self, out: &Path, dist: &Path, launcher: &Path, static_musl: bool) -> Result<()> {
        let names = match self {
            Self::Windows(names) => names,
            Self::Linux(cpu) => {
                copy(&out.join("usvfs"), &launcher.join("usvfs"))?;
                if static_musl {
                    return Ok(());
                }
                let suffix = match cpu {
                    Cpu::X86 => "x86",
                    Cpu::X86_64 => "x64",
                    Cpu::Arm => "arm",
                    Cpu::Aarch64 => "aarch64",
                };
                copy(
                    &out.join("libusvfs_x64.so"),
                    &dist.join(format!("usvfs_{suffix}.so")),
                )?;
                return copy(
                    &out.join("usvfs_proxy_x64"),
                    &dist.join(format!("usvfs_proxy_{suffix}")),
                );
            }
        };
        let pdb_dir = dist.join("pdb");
        std::fs::create_dir_all(&pdb_dir).map_err(|e| format!("{}: {e}", pdb_dir.display()))?;
        for (stem, ext, dest) in [
            ("usvfs_x64", "dll", names.dll),
            ("usvfs_proxy_x64", "exe", names.proxy),
        ] {
            copy(&out.join(format!("{stem}.{ext}")), &dist.join(dest))?;
            let pdb = out.join(format!("{stem}.pdb"));
            if pdb.exists() {
                let dest_pdb = Path::new(dest).with_extension("pdb");
                copy(&pdb, &pdb_dir.join(dest_pdb))?;
            }
        }

        Ok(())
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

    // Native Unix builds let Cargo select the host architecture and libc.
    if targets.is_empty() && Target::NATIVE.os == Os::Windows {
        targets.extend([
            "x86_64-pc-windows-msvc".to_owned(),
            "i686-pc-windows-msvc".to_owned(),
        ]);
    }
    let root = target_dir()?;
    let dist = root.join("dist");
    let profile = if release { "release" } else { "debug" };
    let multiple = targets.len() > 1;
    let build = |platform: Distribution, target: Option<&str>| -> Result<()> {
        let mut cmd = cargo();
        cmd.args(["build", "--locked"]);
        let mut out = root.clone();
        let mut dest = dist.clone();
        if let Some(t) = target {
            cmd.args(["--target", t]);
            out.push(t);
            if multiple && matches!(platform, Distribution::Linux(_)) {
                dest.push(t);
            }
        }
        let static_musl = target.map_or(cfg!(target_env = "musl"), |t| t.contains("musl"));
        for package in platform.packages(static_musl) {
            cmd.args(["-p", package]);
        }
        if release {
            cmd.arg("--release");
        }
        run(&mut cmd)?;
        std::fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        platform.collect(&out.join(profile), &dist, &dest, static_musl)
    };
    if targets.is_empty() {
        build(Distribution::for_target(Target::NATIVE)?, None)?;
    }
    for target in targets {
        let parsed =
            Target::from_triple(&target).ok_or_else(|| format!("unsupported target {target}"))?;
        build(Distribution::for_target(parsed)?, Some(&target))?;
    }
    eprintln!("dist: {}", dist.display());
    Ok(())
}
