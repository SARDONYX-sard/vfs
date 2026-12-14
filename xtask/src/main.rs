//! Build automation.
//!
//! ```text
//! cargo xtask dist [--target <triple>]... [--debug]
//! cargo xtask release <X.Y.Z|major|minor|patch> [--push] [--dry-run]
//! ```
//!
//! On Linux `dist` defaults to x86_64 GNU/Linux and produces target/dist/usvfs.
//! On Windows `dist` builds `usvfs_compat` (the DLL) and `usvfs_proxy` for every target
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

mod dist;
mod release;

use std::process::{Command, ExitCode};

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("dist") => dist::dist(&args[1..]),
        Some("release") => release::release(&args[1..]),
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
