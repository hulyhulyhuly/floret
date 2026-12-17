//! Small helpers shared by the Win32 code paths.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

/// Encodes `text` as a NUL-terminated UTF-16 string for `PCWSTR` parameters.
///
/// Callers pass validated identifiers or file system paths, neither of which
/// can contain an interior NUL that would silently truncate the string.
pub(crate) fn to_wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_wide_appends_a_single_terminator() {
        assert_eq!(to_wide("ab"), vec![u16::from(b'a'), u16::from(b'b'), 0]);
        assert_eq!(to_wide(""), vec![0]);
    }

    #[test]
    fn to_wide_encodes_non_bmp_characters_as_surrogate_pairs() {
        assert_eq!(to_wide("🌼").len(), 3);
    }
}
