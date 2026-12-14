//! UTF-16 native Windows path primitives.
//!
//! Everything in this module operates on UTF-16 code units (`u16`) exactly as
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

mod fold;
mod hash;
mod namespace;
#[cfg(test)]
mod tests;
pub mod wildcard;
mod win_path;

pub use self::fold::{eq_ci, fold, fold_into, fold_unit};
pub use self::hash::{PathHasher, hash_folded};
pub use self::namespace::{
    NtKeyInput, PathKind, classify, dos_to_nt, key_of_dos, normalize_dos, nt_to_key_input,
};
pub use self::win_path::{WinPath, WinPathBuf, is_sep};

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
