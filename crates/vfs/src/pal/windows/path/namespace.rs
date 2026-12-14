//! Namespaces: classifying the path forms Windows accepts and converting
//! between DOS (`C:\x`) and NT (`\??\C:\x`) paths.

use crate::os::windows::path::{SEP, fold, fold_unit, is_sep, utf16};

/// Classification of a Windows path string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    /// `C:\...`
    DriveAbsolute,
    /// `\\server\share\...`
    Unc,
    /// `\\?\C:\...` or `\\?\UNC\...`
    Verbatim,
    /// `\??\C:\...` (NT object manager DOS device namespace)
    NtDosDevices,
    /// `\Device\...` or other raw NT object paths
    NtObject,
    /// `C:foo`, `\foo`, `foo\bar`
    Relative,
}

fn starts_with(s: &[u16], prefix: &str) -> bool {
    let mut it = s.iter();
    for b in prefix.bytes() {
        match it.next() {
            Some(&u) if u == b as u16 => {}
            _ => return false,
        }
    }
    true
}

fn starts_with_ci(s: &[u16], prefix: &str) -> bool {
    let mut it = s.iter();
    for b in prefix.bytes() {
        match it.next() {
            Some(&u) if fold_unit(u) == fold_unit(b as u16) => {}
            _ => return false,
        }
    }
    true
}

fn is_drive_letter(u: u16) -> bool {
    (b'a' as u16..=b'z' as u16).contains(&u) || (b'A' as u16..=b'Z' as u16).contains(&u)
}

pub fn classify(s: &[u16]) -> PathKind {
    if starts_with(s, r"\??\") {
        PathKind::NtDosDevices
    } else if starts_with(s, r"\\?\") || starts_with(s, r"\\.\") {
        PathKind::Verbatim
    } else if s.len() >= 2 && is_sep(s[0]) && is_sep(s[1]) {
        PathKind::Unc
    } else if s.len() >= 3 && is_drive_letter(s[0]) && s[1] == b':' as u16 && is_sep(s[2]) {
        PathKind::DriveAbsolute
    } else if !s.is_empty() && s[0] == SEP {
        // `\Device\...` is an NT path; `\foo` from Win32 is rooted-relative.
        // The NT hooks only see NT paths, so treat a leading single `\` as NT.
        PathKind::NtObject
    } else {
        PathKind::Relative
    }
}

/// Given an NT path as seen by `NtCreateFile` (`\??\C:\x`, `\??\UNC\srv\x`),
/// return the slice that forms the DOS-style key input (`C:\x`) or, for UNC,
/// `None` together with the remainder after `\??\UNC\` so the caller can
/// prepend `\\`. Returns `None` for paths we never virtualise (raw devices).
pub fn nt_to_key_input(nt: &[u16]) -> Option<NtKeyInput<'_>> {
    if starts_with(nt, r"\??\") || starts_with(nt, r"\\?\") {
        let rest = &nt[4..];
        if starts_with_ci(rest, r"UNC\") {
            return Some(NtKeyInput::Unc(&rest[4..]));
        }
        if rest.len() >= 2 && is_drive_letter(rest[0]) && rest[1] == b':' as u16 {
            return Some(NtKeyInput::Dos(rest));
        }
        return None;
    }
    None
}

#[derive(Debug, Clone, Copy)]
pub enum NtKeyInput<'a> {
    /// `C:\...`
    Dos(&'a [u16]),
    /// `server\share\...` (the leading `\\` is implied)
    Unc(&'a [u16]),
}

/// Lexically normalise a DOS-style path into `C:\A\B` form:
/// strips `\\?\` / `\??\`, converts `/` to `\`, collapses repeated separators,
/// resolves `.` and `..`, and removes trailing separators (except for a bare
/// drive root, which becomes `C:`). Used on the cold (configuration) path.
///
/// Returns `None` for relative paths.
pub fn normalize_dos(input: &[u16]) -> Option<Vec<u16>> {
    let (prefix, rest): (Vec<u16>, &[u16]) = match classify(input) {
        PathKind::Verbatim | PathKind::NtDosDevices => {
            let r = &input[4..];
            if starts_with_ci(r, r"UNC\") {
                (utf16(r"\\"), &r[4..])
            } else {
                (Vec::new(), r)
            }
        }
        PathKind::Unc => (utf16(r"\\"), &input[2..]),
        PathKind::DriveAbsolute => (Vec::new(), input),
        PathKind::NtObject | PathKind::Relative => return None,
    };
    let mut comps: Vec<&[u16]> = Vec::new();
    for c in rest.split(|&u| is_sep(u)) {
        if c.is_empty() || c == [b'.' as u16] {
            continue;
        }
        if c == [b'.' as u16, b'.' as u16] {
            // never pop the root (drive / server / share)
            let min = if prefix.is_empty() { 1 } else { 2 };
            if comps.len() > min {
                comps.pop();
            }
            continue;
        }
        comps.push(c);
    }
    if comps.is_empty() {
        return None;
    }
    let mut out = prefix;
    for (i, c) in comps.iter().enumerate() {
        if i > 0 {
            out.push(SEP);
        }
        out.extend_from_slice(c);
    }
    Some(out)
}

/// Convert a normalised DOS path (`C:\x` / `\\srv\share\x`) to the NT form
/// `\??\C:\x` / `\??\UNC\srv\share\x`.
pub fn dos_to_nt(dos: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(dos.len() + 8);
    if dos.len() >= 2 && is_sep(dos[0]) && is_sep(dos[1]) {
        out.extend(utf16(r"\??\UNC\"));
        out.extend_from_slice(&dos[2..]);
    } else {
        out.extend(utf16(r"\??\"));
        out.extend_from_slice(dos);
    }
    out
}

/// Build the lookup key of a normalised DOS path (folded, `C:` root form).
pub fn key_of_dos(dos: &[u16]) -> Vec<u16> {
    fold(dos)
}
