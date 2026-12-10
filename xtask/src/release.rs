//! `cargo xtask release`: bump the workspace version, commit and tag.

use std::path::PathBuf;
use std::process::Command;

use crate::{Result, cargo, run, usage};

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

pub fn release(args: &[String]) -> Result<()> {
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
