//! `FsRtlIsNameInExpression`-compatible wildcard matching on folded UTF-16.
//!
//! Supported metacharacters (as passed to `NtQueryDirectoryFile`):
//!
//! * `*`  any sequence (including empty)
//! * `?`  exactly one character
//! * `<`  DOS_STAR: any sequence up to (not including) the final `.`
//! * `>`  DOS_QM: any single character; at a `.` or the end of the name it
//!   matches nothing
//! * `"`  DOS_DOT: a `.`, or nothing at the end of the name
//!
//! Implemented as an NFA simulation: linear in `name.len() * pattern.len()`
//! with no backtracking, so hostile patterns cannot blow up.

const STAR: u16 = b'*' as u16;
const QM: u16 = b'?' as u16;
const DOS_STAR: u16 = b'<' as u16;
const DOS_QM: u16 = b'>' as u16;
const DOS_DOT: u16 = b'"' as u16;
const DOT: u16 = b'.' as u16;

/// A compiled, folded pattern plus scratch state, reusable across names.
#[derive(Debug, Clone)]
pub struct Pattern {
    pat: Vec<u16>,
    match_all: bool,
    has_wildcards: bool,
    cur: Vec<bool>,
    next: Vec<bool>,
}

impl Pattern {
    /// `pattern` must already be case-folded (see [`crate::os::windows::path::fold`]).
    pub fn new(folded_pattern: &[u16]) -> Pattern {
        let pat = folded_pattern.to_vec();
        let match_all = pat.is_empty() || pat == [STAR];
        let has_wildcards = pat
            .iter()
            .any(|&u| matches!(u, STAR | QM | DOS_STAR | DOS_QM | DOS_DOT));
        let n = pat.len() + 1;
        Pattern {
            pat,
            match_all,
            has_wildcards,
            cur: vec![false; n],
            next: vec![false; n],
        }
    }

    pub fn is_match_all(&self) -> bool {
        self.match_all
    }

    pub fn has_wildcards(&self) -> bool {
        self.has_wildcards
    }

    /// Match a folded name.
    pub fn matches(&mut self, name: &[u16]) -> bool {
        if self.match_all {
            return true;
        }
        if !self.has_wildcards {
            return self.pat == name;
        }
        let pat = &self.pat;
        let plen = pat.len();
        let last_dot = name.iter().rposition(|&u| u == DOT);

        self.cur.iter_mut().for_each(|b| *b = false);
        self.cur[0] = true;
        closure(pat, &mut self.cur, name.first().copied());

        for (i, &c) in name.iter().enumerate() {
            self.next.iter_mut().for_each(|b| *b = false);
            let mut any = false;
            for p in 0..plen {
                if !self.cur[p] {
                    continue;
                }
                match pat[p] {
                    STAR => {
                        self.next[p] = true;
                        any = true;
                    }
                    DOS_STAR => {
                        // may consume anything except the final dot
                        let ok = match last_dot {
                            Some(ld) => i < ld,
                            None => true,
                        };
                        if ok {
                            self.next[p] = true;
                            any = true;
                        }
                    }
                    QM => {
                        self.next[p + 1] = true;
                        any = true;
                    }
                    DOS_QM => {
                        if c != DOT {
                            self.next[p + 1] = true;
                            any = true;
                        }
                    }
                    DOS_DOT => {
                        if c == DOT {
                            self.next[p + 1] = true;
                            any = true;
                        }
                    }
                    lit => {
                        if lit == c {
                            self.next[p + 1] = true;
                            any = true;
                        }
                    }
                }
            }
            if !any {
                return false;
            }
            std::mem::swap(&mut self.cur, &mut self.next);
            closure(pat, &mut self.cur, name.get(i + 1).copied());
        }
        self.cur[plen]
    }
}

/// Epsilon closure. `lookahead` is the next name character (`None` at end).
fn closure(pat: &[u16], set: &mut [bool], lookahead: Option<u16>) {
    // Forward-only epsilon edges: a single forward pass suffices.
    for p in 0..pat.len() {
        if !set[p] {
            continue;
        }
        let eps = match pat[p] {
            STAR | DOS_STAR => true,
            DOS_QM => matches!(lookahead, None | Some(DOT)),
            DOS_DOT => lookahead.is_none(),
            _ => false,
        };
        if eps {
            set[p + 1] = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os::windows::path::{fold, utf16};

    fn m(p: &str, n: &str) -> bool {
        Pattern::new(&fold(&utf16(p))).matches(&fold(&utf16(n)))
    }

    #[test]
    fn basic() {
        assert!(m("*", "anything.txt"));
        assert!(m("*.esp", "Skyrim.ESP"));
        assert!(!m("*.esp", "Skyrim.esm"));
        assert!(m("a?c", "abc"));
        assert!(!m("a?c", "ac"));
        assert!(m("*a*b*", "xxaxxbxx"));
        assert!(!m("*a*b*", "xxbxxaxx"));
        assert!(m("exact.txt", "EXACT.TXT"));
        assert!(!m("exact.txt", "exact.tx"));
        assert!(m("**", ""));
    }

    #[test]
    fn dos_wildcards() {
        // FindFirstFile("*.*") is translated to "<.*" style patterns; "<" stops at final dot.
        assert!(m("<.txt", "a.b.txt"));
        assert!(!m("<.txt", "a.txt.bak"));
        // ">" matches nothing at a dot / end: "abc>>>" matches "abc"
        assert!(m("abc>>>", "abc"));
        assert!(m("ab>", "abc"));
        assert!(m("a>.txt", "a.txt"));
        // DOS_DOT matches dot or end of name
        assert!(m("abc\"*", "abc"));
        assert!(m("abc\"*", "abc.def"));
        assert!(m("<\"*", "noext"));
    }
}
