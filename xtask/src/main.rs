//! Build automation.
//!
//! ```text
//! cargo xtask dist [--target <triple>]... [--debug]
//! cargo xtask release <X.Y.Z|major|minor|patch> [--push] [--dry-run]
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
//!
//! `release` sets `workspace.package.version` in the root `Cargo.toml`
//! (an exact version, or the current one bumped), refreshes `Cargo.lock`,
//! commits `chore(release): X.Y.Z` and creates the annotated tag `X.Y.Z`,
//! which triggers the release workflow once pushed. The working tree must be
//! clean. Tagging the current version (the first release) skips the commit.
//! `--push` pushes the branch and the tag to `origin`; `--dry-run` only
//! prints the new version.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const DEFAULT_TARGETS: [&str; 2] = ["x86_64-pc-windows-msvc", "i686-pc-windows-msvc"];

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("dist") => dist(&args[1..]),
        Some("release") => release(&args[1..]),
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
    "usage:\n  cargo xtask dist [--target <triple>]... [--debug]\n  \
     cargo xtask release <X.Y.Z|major|minor|patch> [--push] [--dry-run]"
        .to_owned()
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

/// A `MAJOR.MINOR.PATCH` version (no pre-release or build metadata).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Version(u64, u64, u64);

impl Version {
    fn parse(s: &str) -> Result<Self> {
        let bad = || format!("invalid version {s:?} (expected MAJOR.MINOR.PATCH)");
        let mut it = s.split('.').map(|p| {
            if p.is_empty() || (p.len() > 1 && p.starts_with('0')) {
                return Err(bad());
            }
            p.parse::<u64>().map_err(|_| bad())
        });
        let v = Self(
            it.next().ok_or_else(bad)??,
            it.next().ok_or_else(bad)??,
            it.next().ok_or_else(bad)??,
        );
        if it.next().is_some() {
            return Err(bad());
        }
        Ok(v)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

fn git(args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .output()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn workspace_root() -> Result<PathBuf> {
    git(&["rev-parse", "--show-toplevel"]).map(PathBuf::from)
}

/// Finds the `version = "..."` line of `[workspace.package]`.
///
/// Returns the byte range of the quoted value and the parsed version.
fn workspace_version(manifest: &str) -> Result<(std::ops::Range<usize>, Version)> {
    let mut in_section = false;
    let mut offset = 0;
    for line in manifest.split_inclusive('\n') {
        let t = line.trim();
        if t.starts_with('[') {
            in_section = t == "[workspace.package]";
        } else if in_section
            && let Some(rest) = t.strip_prefix("version")
            && let Some(rest) = rest.trim_start().strip_prefix('=')
        {
            let value = rest.trim().trim_matches('"');
            let start = offset + line.find(value).ok_or("unreadable version line")?;
            return Ok((start..start + value.len(), Version::parse(value)?));
        }
        offset += line.len();
    }
    Err("no version in [workspace.package] of Cargo.toml".to_owned())
}

fn release(args: &[String]) -> Result<()> {
    let mut spec = None;
    let (mut push, mut dry_run) = (false, false);
    for a in args {
        match a.as_str() {
            "--push" => push = true,
            "--dry-run" => dry_run = true,
            s if !s.starts_with('-') && spec.is_none() => spec = Some(s),
            _ => return Err(usage()),
        }
    }
    let spec = spec.ok_or_else(usage)?;

    let root = workspace_root()?;
    let manifest_path = root.join("Cargo.toml");
    let manifest = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let (range, cur) = workspace_version(&manifest)?;
    let Version(major, minor, patch) = cur;
    let new = match spec {
        "major" => Version(major + 1, 0, 0),
        "minor" => Version(major, minor + 1, 0),
        "patch" => Version(major, minor, patch + 1),
        s => Version::parse(s.strip_prefix('v').unwrap_or(s))?,
    };
    if new < cur {
        return Err(format!("{new} is older than the current version {cur}"));
    }
    let tag = new.to_string();
    if !git(&["tag", "--list", &tag])?.is_empty() {
        return Err(format!("tag {tag} already exists"));
    }
    eprintln!("release: {cur} -> {new}");
    if dry_run {
        return Ok(());
    }
    if !git(&["status", "--porcelain"])?.is_empty() {
        return Err("the working tree has uncommitted changes".to_owned());
    }

    if new != cur {
        let mut updated = manifest;
        updated.replace_range(range, &tag);
        std::fs::write(&manifest_path, updated)
            .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
        // Rewrites the workspace members' versions in Cargo.lock only.
        run(cargo()
            .current_dir(&root)
            .args(["update", "--workspace", "--offline"]))?;
        git(&["add", "Cargo.toml", "Cargo.lock"])?;
        git(&["commit", "-m", &format!("chore(release): {tag}")])?;
    }
    git(&["tag", "-a", &tag, "-m", &tag])?;
    eprintln!("tagged {tag}");

    if push {
        let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"])?;
        run(Command::new("git").args(["push", "--atomic", "origin", &branch, &tag]))?;
    } else {
        eprintln!("push with: git push --atomic origin HEAD {tag}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version() {
        assert!(Version::parse("1.2.3") == Ok(Version(1, 2, 3)));
        for bad in ["1.2", "1.2.3.4", "01.2.3", "1..3", "a.b.c", "1.2.3-rc1"] {
            assert!(Version::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn find_workspace_version() {
        let m = "[package]\nversion = \"9.9.9\"\n\n[workspace.package]\nversion = \"0.1.0\"\nedition = \"2024\"\n";
        let (range, v) = workspace_version(m).unwrap();
        assert!(v == Version(0, 1, 0));
        assert_eq!(&m[range], "0.1.0");
    }
}
