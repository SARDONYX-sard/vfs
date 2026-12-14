//! Borrowed / owned path types.

use std::fmt;

use crate::os::windows::path::{ALT_SEP, SEP, display, eq_ci, utf16};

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
