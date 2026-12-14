//! Case folding: Windows compares names case-insensitively by upper-casing
//! each UTF-16 unit (no Unicode normalisation, no multi-unit mappings).

use std::sync::OnceLock;

use crate::os::windows::path::{ALT_SEP, SEP};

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
