//! UTF-16 native Windows path primitives.
//!
//! Everything in this crate operates on UTF-16 code units (`u16`) exactly as
//! Windows hands them to us. Nothing here converts to UTF-8, allocates a
//! `String` or builds a `PathBuf` on the hot path. Ill-formed UTF-16 (lone
//! surrogates) is preserved verbatim: it is folded as an opaque code unit.
//!
//! Main pieces:
//!
//! * [`WinPath`] / [`WinPathBuf`]: borrowed / owned path views.
//! * [`fold_unit`] / [`fold_into`]: case folding used for lookup keys.
//! * [`hash_folded`]: deterministic, seedless hash usable across processes.
//! * [`normalize_dos`] / [`nt_to_key_input`]: namespace handling.
//! * [`wildcard`]: `FsRtlIsNameInExpression`-compatible matching.

#![deny(unsafe_code)]

pub mod wildcard;

use std::fmt;
use std::sync::OnceLock;

/// Path separator (`\`).
pub const SEP: u16 = b'\\' as u16;
/// Alternate separator accepted by the Win32 layer (`/`).
pub const ALT_SEP: u16 = b'/' as u16;

/// Encode a `&str` as UTF-16 (no terminator). Intended for tests, configuration
/// and other cold paths only.
pub fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Lossy UTF-16 -> UTF-8 conversion for logs and UI only.
pub fn display(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

// ---------------------------------------------------------------------------
// Borrowed / owned path types
// ---------------------------------------------------------------------------

/// Borrowed Windows path represented as UTF-16 code units.
/// The slice never contains the trailing NUL terminator.
#[repr(transparent)]
#[derive(PartialEq, Eq, Hash)]
pub struct WinPath([u16]);

impl WinPath {
    /// Wrap a slice of UTF-16 code units. Trailing NULs are not stripped:
    /// callers pass the logical length (e.g. `UNICODE_STRING::Length / 2`).
    pub fn new(units: &[u16]) -> &WinPath {
        from_units(units)
    }

    pub fn units(&self) -> &[u16] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The path without trailing separators (a bare root such as `C:\` keeps
    /// its separator).
    pub fn trim_end_separators(&self) -> &WinPath {
        let mut end = self.0.len();
        while end > 0 && is_sep(self.0[end - 1]) {
            end -= 1;
        }
        // keep "C:\" intact
        if end == 2 && self.0.len() > 2 && self.0[1] == b':' as u16 {
            end = 3;
        }
        WinPath::new(&self.0[..end])
    }

    /// Parent directory, if any.
    pub fn parent(&self) -> Option<&WinPath> {
        let p = self.trim_end_separators().units();
        let idx = p.iter().rposition(|&u| is_sep(u))?;
        let mut end = idx;
        while end > 0 && is_sep(p[end - 1]) {
            end -= 1;
        }
        if end == 0 {
            return None;
        }
        Some(WinPath::new(&p[..end]))
    }

    /// Final component.
    pub fn file_name(&self) -> Option<&WinPath> {
        let p = self.trim_end_separators().units();
        if p.is_empty() {
            return None;
        }
        let start = p.iter().rposition(|&u| is_sep(u)).map_or(0, |i| i + 1);
        if start >= p.len() {
            return None;
        }
        Some(WinPath::new(&p[start..]))
    }

    /// Case-insensitive prefix strip on a component boundary.
    pub fn strip_prefix_ci<'a>(&'a self, prefix: &WinPath) -> Option<&'a WinPath> {
        let p = prefix.trim_end_separators().units();
        let s = self.units();
        if s.len() < p.len() {
            return None;
        }
        if !eq_ci(&s[..p.len()], p) {
            return None;
        }
        let rest = &s[p.len()..];
        if rest.is_empty() {
            return Some(WinPath::new(rest));
        }
        if !is_sep(rest[0]) && !(p.last().is_some_and(|&u| is_sep(u))) {
            return None;
        }
        let mut i = 0;
        while i < rest.len() && is_sep(rest[i]) {
            i += 1;
        }
        Some(WinPath::new(&rest[i..]))
    }

    /// Iterate over non-empty components.
    pub fn components(&self) -> impl Iterator<Item = &WinPath> {
        self.0
            .split(|&u| is_sep(u))
            .filter(|c| !c.is_empty())
            .map(WinPath::new)
    }

    pub fn to_buf(&self) -> WinPathBuf {
        WinPathBuf::from_units(&self.0)
    }

    pub fn display(&self) -> String {
        display(&self.0)
    }
}

fn from_units(units: &[u16]) -> &WinPath {
    // The only unsafe code in this crate: the canonical unsized newtype cast.
    #[allow(unsafe_code)]
    // SAFETY: WinPath is repr(transparent) over [u16]; layout and metadata are identical.
    unsafe {
        &*(units as *const [u16] as *const WinPath)
    }
}

impl fmt::Debug for WinPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", display(&self.0))
    }
}

/// Owned Windows path with a maintained NUL-termination invariant, so it can
/// be handed to `PCWSTR` APIs without copying.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct WinPathBuf {
    // Invariant: exactly one trailing NUL; no interior NUL.
    units: Vec<u16>,
}

impl WinPathBuf {
    pub fn new() -> Self {
        WinPathBuf { units: vec![0] }
    }

    pub fn with_capacity(cap: usize) -> Self {
        let mut units = Vec::with_capacity(cap + 1);
        units.push(0);
        WinPathBuf { units }
    }

    /// Build from units; interior NULs truncate the path (Windows semantics).
    pub fn from_units(src: &[u16]) -> Self {
        let end = src.iter().position(|&u| u == 0).unwrap_or(src.len());
        let mut units = Vec::with_capacity(end + 1);
        units.extend_from_slice(&src[..end]);
        units.push(0);
        WinPathBuf { units }
    }

    pub fn from_str_lossless(s: &str) -> Self {
        Self::from_units(&utf16(s))
    }

    pub fn as_path(&self) -> &WinPath {
        WinPath::new(&self.units[..self.units.len() - 1])
    }

    pub fn units(&self) -> &[u16] {
        self.as_path().units()
    }

    /// NUL-terminated buffer for FFI (`PCWSTR`).
    pub fn as_nul_terminated(&self) -> &[u16] {
        &self.units
    }

    pub fn as_ptr(&self) -> *const u16 {
        self.units.as_ptr()
    }

    pub fn push_units(&mut self, more: &[u16]) {
        self.units.pop();
        self.units
            .extend(more.iter().copied().take_while(|&u| u != 0));
        self.units.push(0);
    }

    /// Append a component, inserting a separator when needed.
    pub fn push_component(&mut self, component: &[u16]) {
        let needs_sep = !self.as_path().is_empty()
            && !self.as_path().units().last().is_some_and(|&u| is_sep(u));
        self.units.pop();
        if needs_sep {
            self.units.push(SEP);
        }
        let mut c = component;
        while let Some((&first, rest)) = c.split_first() {
            if is_sep(first) {
                c = rest;
            } else {
                break;
            }
        }
        self.units.extend(c.iter().copied().take_while(|&u| u != 0));
        self.units.push(0);
    }

    pub fn joined(&self, component: &[u16]) -> WinPathBuf {
        let mut r = WinPathBuf::with_capacity(self.as_path().len() + component.len() + 1);
        r.push_units(self.units());
        r.push_component(component);
        r
    }

    pub fn into_units(mut self) -> Vec<u16> {
        self.units.pop();
        self.units
    }
}

impl Default for WinPathBuf {
    fn default() -> Self {
        Self::new()
    }
}

impl std::ops::Deref for WinPathBuf {
    type Target = WinPath;
    fn deref(&self) -> &WinPath {
        self.as_path()
    }
}

impl fmt::Debug for WinPathBuf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_path(), f)
    }
}

#[inline]
pub fn is_sep(u: u16) -> bool {
    u == SEP || u == ALT_SEP
}

// ---------------------------------------------------------------------------
// Case folding
// ---------------------------------------------------------------------------

/// Upper-case table for the whole BMP. Built once (128 KiB).
///
/// Windows compares names case-insensitively with an upcase table (NTFS keeps
/// one in `$UpCase`). We use the Unicode simple upper-case mapping, restricted
/// to 1:1 mappings inside the BMP, which matches the Windows table for the
/// overwhelming majority of characters. Surrogates are left untouched, so
/// ill-formed UTF-16 round-trips.
fn upcase_table() -> &'static [u16; 65536] {
    static TABLE: OnceLock<Box<[u16; 65536]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = Box::new([0u16; 65536]);
        for (i, slot) in t.iter_mut().enumerate() {
            let u = i as u16;
            *slot = u;
            if (0xD800..=0xDFFF).contains(&u) {
                continue;
            }
            if let Some(c) = char::from_u32(i as u32) {
                let mut up = c.to_uppercase();
                if let (Some(first), None) = (up.next(), up.next()) {
                    let v = first as u32;
                    if v <= 0xFFFF && !(0xD800..=0xDFFF).contains(&v) {
                        *slot = v as u16;
                    }
                }
            }
        }
        t
    })
}

/// Fold a single UTF-16 code unit for case-insensitive comparison.
#[inline]
pub fn fold_unit(u: u16) -> u16 {
    if u < 0x80 {
        if (b'a' as u16..=b'z' as u16).contains(&u) {
            u - 32
        } else {
            u
        }
    } else {
        upcase_table()[u as usize]
    }
}

/// Fold `src` into `dst` (cleared first). `/` becomes `\`.
#[inline]
pub fn fold_into(src: &[u16], dst: &mut Vec<u16>) {
    dst.clear();
    dst.reserve(src.len());
    for &u in src {
        dst.push(if u == ALT_SEP { SEP } else { fold_unit(u) });
    }
}

pub fn fold(src: &[u16]) -> Vec<u16> {
    let mut v = Vec::new();
    fold_into(src, &mut v);
    v
}

/// Case-insensitive equality on UTF-16 units (separators normalised).
pub fn eq_ci(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(&x, &y)| {
            let fx = if x == ALT_SEP { SEP } else { fold_unit(x) };
            let fy = if y == ALT_SEP { SEP } else { fold_unit(y) };
            fx == fy
        })
}

// ---------------------------------------------------------------------------
// Hashing
// ---------------------------------------------------------------------------

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Deterministic hash of an already folded key. Stable across processes and
/// builds (it is persisted inside shared snapshots).
#[inline]
pub fn hash_folded(folded: &[u16]) -> u64 {
    let mut h = PathHasher::new();
    h.update(folded);
    h.finish()
}

/// Incremental form of [`hash_folded`]: `update(a); update(b)` hashes the
/// concatenation `a ++ b`. Lets the snapshot builder hash every node from its
/// parent's state, and lets the hooks hash all ancestors in one pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathHasher(u64);

impl PathHasher {
    #[inline]
    pub const fn new() -> Self {
        PathHasher(FNV_OFFSET)
    }

    #[inline]
    pub fn update(&mut self, folded: &[u16]) {
        for &u in folded {
            self.push(u);
        }
    }

    #[inline]
    pub fn push(&mut self, u: u16) {
        self.0 ^= u as u64;
        self.0 = self.0.wrapping_mul(FNV_PRIME);
    }

    #[inline]
    pub fn finish(&self) -> u64 {
        fmix64(self.0)
    }
}

impl Default for PathHasher {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn fmix64(mut k: u64) -> u64 {
    k ^= k >> 33;
    k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
    k ^= k >> 33;
    k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    k ^= k >> 33;
    k
}

// ---------------------------------------------------------------------------
// Namespaces
// ---------------------------------------------------------------------------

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

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[u16]) -> String {
        display(v)
    }

    #[test]
    fn fold_ascii_and_unicode() {
        assert_eq!(s(&fold(&utf16("abc/Def\\ö"))), "ABC\\DEF\\Ö");
        // Lone surrogate survives folding.
        let lone = [0xD800u16, b'a' as u16];
        assert_eq!(fold(&lone), vec![0xD800, b'A' as u16]);
    }

    #[test]
    fn hash_is_case_insensitive_via_fold() {
        let a = fold(&utf16(r"C:\Game\Data\Foo.DDS"));
        let b = fold(&utf16(r"c:\game\data\foo.dds"));
        assert_eq!(hash_folded(&a), hash_folded(&b));
        assert_ne!(
            hash_folded(&a),
            hash_folded(&fold(&utf16(r"c:\game\data\foo.dd")))
        );
    }

    #[test]
    fn normalize() {
        let n = |x: &str| normalize_dos(&utf16(x)).map(|v| s(&v));
        assert_eq!(n(r"C:\a\b\..\c\.\d\\"), Some(r"C:\a\c\d".into()));
        assert_eq!(n(r"\\?\C:\a/b"), Some(r"C:\a\b".into()));
        assert_eq!(n(r"\??\C:\a"), Some(r"C:\a".into()));
        assert_eq!(n(r"\\srv\share\x\..\y"), Some(r"\\srv\share\y".into()));
        assert_eq!(n(r"\\?\UNC\srv\share\x"), Some(r"\\srv\share\x".into()));
        assert_eq!(n(r"C:\"), Some("C:".into()));
        assert_eq!(n(r"C:\..\.."), Some("C:".into()));
        assert_eq!(n(r"rel\x"), None);
    }

    #[test]
    fn nt_conversion() {
        assert_eq!(s(&dos_to_nt(&utf16(r"C:\x"))), r"\??\C:\x");
        assert_eq!(s(&dos_to_nt(&utf16(r"\\srv\s\x"))), r"\??\UNC\srv\s\x");
        match nt_to_key_input(&utf16(r"\??\C:\x")) {
            Some(NtKeyInput::Dos(d)) => assert_eq!(s(d), r"C:\x"),
            other => panic!("{other:?}"),
        }
        match nt_to_key_input(&utf16(r"\??\unc\srv\x")) {
            Some(NtKeyInput::Unc(d)) => assert_eq!(s(d), r"srv\x"),
            other => panic!("{other:?}"),
        }
        assert!(nt_to_key_input(&utf16(r"\Device\HarddiskVolume1\x")).is_none());
    }

    #[test]
    fn path_ops() {
        let p = WinPathBuf::from_str_lossless(r"C:\Game\Data\file.dds");
        assert_eq!(p.parent().unwrap().display(), r"C:\Game\Data");
        assert_eq!(p.file_name().unwrap().display(), "file.dds");
        let base = WinPathBuf::from_str_lossless(r"c:\game");
        assert_eq!(
            p.strip_prefix_ci(&base).unwrap().display(),
            r"Data\file.dds"
        );
        let other = WinPathBuf::from_str_lossless(r"c:\gam");
        assert!(p.strip_prefix_ci(&other).is_none());
        let j = base.joined(&utf16(r"\x\y"));
        assert_eq!(j.display(), r"c:\game\x\y");
        assert_eq!(*j.as_nul_terminated().last().unwrap(), 0);
        let comps: Vec<_> = p.components().map(|c| c.display()).collect();
        assert_eq!(comps, ["C:", "Game", "Data", "file.dds"]);
    }
}
