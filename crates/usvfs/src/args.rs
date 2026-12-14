use std::ffi::OsString;
use std::process::Command;
use vfs_api::{LINKFLAG_CREATETARGET, LINKFLAG_RECURSIVE, Link};

pub const USAGE: &str = "Usage: usvfs --data DIR [--mod DIR | --file SOURCE NAME | --overwrite DIR]... -- COMMAND [ARG ...]";

pub fn parse(mut args: impl Iterator<Item = OsString>) -> Result<(Vec<Link>, Command), String> {
    let mut links = Vec::new();
    let mut data = None;
    let mut linked = false;
    while let Some(option) = args.next() {
        if option == "--" {
            if !linked {
                return Err(USAGE.into());
            }
            let mut cmd = Command::new(args.next().ok_or(USAGE)?);
            cmd.args(args);
            return Ok((links, cmd));
        }
        let source = std::path::PathBuf::from(args.next().ok_or(USAGE)?);
        if option == "--data" {
            if data.is_some() && !linked {
                return Err(USAGE.into());
            }
            data = Some(source);
            linked = false;
            continue;
        }
        let destination = data.clone().ok_or(USAGE)?;
        let link = if option == "--file" {
            let name = std::path::PathBuf::from(args.next().ok_or(USAGE)?);
            if name.file_name() != Some(name.as_os_str()) {
                return Err("expected a single file name".into());
            }
            Link::File {
                source,
                destination: destination.join(name),
                flags: 0,
            }
        } else {
            let flags = if option == "--mod" {
                LINKFLAG_RECURSIVE
            } else if option == "--overwrite" {
                LINKFLAG_CREATETARGET | LINKFLAG_RECURSIVE
            } else {
                return Err(USAGE.into());
            };
            Link::Dir {
                source,
                destination,
                flags,
            }
        };

        links.push(link);
        linked = true;
    }
    Err(USAGE.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_a_mapping_for_each_root() {
        for input in [
            "-- app",
            "--data d -- app",
            "--data d --mod m --data e -- app",
            "--data d --file f ../x -- app",
        ] {
            assert!(parse(input.split_whitespace().map(Into::into)).is_err());
        }
    }
}
