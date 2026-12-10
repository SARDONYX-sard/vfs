//! `UNICODE_STRING` / `OBJECT_ATTRIBUTES`: how NT functions take names.

use super::*;

/// Borrow the units of a `UNICODE_STRING`.
///
/// # Safety
/// `s` must be null or a valid `UNICODE_STRING` whose buffer outlives `'a`.
pub unsafe fn unicode_units<'a>(s: *const UNICODE_STRING) -> &'a [u16] {
    // SAFETY: forwarded contract.
    unsafe {
        if s.is_null() || (*s).Buffer.is_null() || (*s).Length == 0 {
            return &[];
        }
        std::slice::from_raw_parts((*s).Buffer, (*s).Length as usize / 2)
    }
}

/// A `UNICODE_STRING` that borrows its buffer.
///
/// The raw `UNICODE_STRING` is never handed out by value: it only escapes as
/// a pointer tied to `&self`, and `self` is tied to the borrowed units, so a
/// dangling buffer cannot be produced from safe code.
#[repr(transparent)]
pub struct UnicodeStr<'a> {
    raw: UNICODE_STRING,
    _units: std::marker::PhantomData<&'a [u16]>,
}

impl<'a> UnicodeStr<'a> {
    /// Maximum length of a `UNICODE_STRING` in UTF-16 units.
    pub const MAX_UNITS: usize = (u16::MAX as usize) / 2;

    /// `None` if `units` does not fit (a silently truncated path would make
    /// the NT call open a different object).
    pub fn new(units: &'a [u16]) -> Option<Self> {
        if units.len() > Self::MAX_UNITS {
            return None;
        }
        let bytes = (units.len() * 2) as u16;
        Some(UnicodeStr {
            raw: UNICODE_STRING {
                Length: bytes,
                MaximumLength: bytes,
                // The NT APIs we pass this to take the name as input only.
                Buffer: units.as_ptr() as *mut u16,
            },
            _units: std::marker::PhantomData,
        })
    }

    pub fn as_ptr(&self) -> *const UNICODE_STRING {
        &self.raw
    }
}

/// `OBJECT_ATTRIBUTES` that borrows its name. Copies everything but the name
/// and root from an existing (caller supplied) `OBJECT_ATTRIBUTES`.
pub struct ObjectAttributes<'a> {
    raw: OBJECT_ATTRIBUTES,
    _name: std::marker::PhantomData<&'a UnicodeStr<'a>>,
}

impl<'a> ObjectAttributes<'a> {
    /// Same attributes / security as `template`, absolute `name`, no root.
    ///
    /// # Safety
    /// `template` must point to a valid `OBJECT_ATTRIBUTES`. Its
    /// `SecurityDescriptor` / `SecurityQualityOfService` pointers are copied
    /// as-is, so the result must not outlive the call that supplied it.
    pub unsafe fn redirect(template: *const OBJECT_ATTRIBUTES, name: &'a UnicodeStr<'a>) -> Self {
        // SAFETY: caller contract.
        let mut raw = unsafe { *template };
        raw.Length = size_of::<OBJECT_ATTRIBUTES>() as u32;
        raw.RootDirectory = std::ptr::null_mut();
        raw.ObjectName = name.as_ptr();
        ObjectAttributes {
            raw,
            _name: std::marker::PhantomData,
        }
    }

    /// Plain attributes for an absolute NT name (case-insensitive).
    pub fn new(name: &'a UnicodeStr<'a>) -> Self {
        ObjectAttributes {
            raw: OBJECT_ATTRIBUTES {
                Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
                RootDirectory: std::ptr::null_mut(),
                ObjectName: name.as_ptr(),
                Attributes: OBJ_CASE_INSENSITIVE,
                SecurityDescriptor: std::ptr::null(),
                SecurityQualityOfService: std::ptr::null(),
            },
            _name: std::marker::PhantomData,
        }
    }

    pub fn as_ptr(&self) -> *const OBJECT_ATTRIBUTES {
        &self.raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_str_rejects_overlong() {
        let ok = vec![b'a' as u16; UnicodeStr::MAX_UNITS];
        let s = UnicodeStr::new(&ok).unwrap();
        // SAFETY: s borrows `ok`, alive here.
        let units = unsafe { unicode_units(s.as_ptr()) };
        assert_eq!(units.len(), UnicodeStr::MAX_UNITS);
        let too_long = vec![b'a' as u16; UnicodeStr::MAX_UNITS + 1];
        assert!(UnicodeStr::new(&too_long).is_none());
    }
}
