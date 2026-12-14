//! Encode a command for both the DLL client and the native proxy.
use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::process::Command;

pub(super) fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

const QUOTE: u16 = b'"' as u16;
const SLASH: u16 = b'\\' as u16;

pub(super) fn command_line(cmd: &Command) -> io::Result<Vec<u16>> {
    let invalid = |s: &OsStr| s.as_encoded_bytes().contains(&0);
    if invalid(cmd.get_program())
        || cmd.get_program().as_encoded_bytes().contains(&b'"')
        || cmd.get_args().any(invalid)
        || cmd
            .get_current_dir()
            .is_some_and(|p| invalid(p.as_os_str()))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid process name, argument or directory",
        ));
    }
    let mut line = vec![QUOTE];
    line.extend(cmd.get_program().encode_wide());
    line.push(QUOTE);
    for arg in cmd.get_args() {
        line.push(b' ' as u16);
        line.push(QUOTE);
        // CRT parsing collapses backslash pairs immediately before a quote.
        let mut slashes = 0;
        for unit in arg.encode_wide() {
            if unit == SLASH {
                slashes += 1;
                continue;
            }
            let count = if unit == QUOTE {
                2 * slashes + 1
            } else {
                slashes
            };
            line.extend(std::iter::repeat_n(SLASH, count));
            line.push(unit);
            slashes = 0;
        }
        line.extend(std::iter::repeat_n(SLASH, 2 * slashes));
        line.push(QUOTE);
    }
    line.push(0);
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_empty_arguments_quotes_and_trailing_slashes() {
        let mut cmd = Command::new("game.exe");
        cmd.args(["", "a b", "a\"b", "c:\\dir\\"]);
        assert_eq!(
            String::from_utf16(&command_line(&cmd).unwrap()).unwrap(),
            "\"game.exe\" \"\" \"a b\" \"a\\\"b\" \"c:\\dir\\\\\"\0"
        );
    }
}
