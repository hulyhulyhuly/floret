//! The few registry calls Floret needs, behind a key handle that closes itself.

use std::ffi::OsStr;
use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE, WIN32_ERROR,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_BINARY, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};

use crate::win32::to_wide;

fn check(status: WIN32_ERROR) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        // Registry functions return the error instead of setting the
        // thread's last error; WIN32_ERROR codes fit in an i32.
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

/// A `REG_SZ` or `REG_EXPAND_SZ` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TextValue {
    pub(crate) text: String,
    /// `REG_EXPAND_SZ`: Windows replaces `%NAME%` when it reads the value.
    pub(crate) expands: bool,
}

fn decode_text(kind: REG_VALUE_TYPE, data: &[u16]) -> Option<TextValue> {
    let expands = match kind {
        REG_SZ => false,
        REG_EXPAND_SZ => true,
        _ => return None,
    };
    // Some programs store no terminator, others several.
    let len = data
        .iter()
        .rposition(|&unit| unit != 0)
        .map_or(0, |i| i + 1);
    let text = String::from_utf16(&data[..len]).ok()?;
    (!text.contains('\0')).then_some(TextValue { text, expands })
}

/// An open `HKEY` that is closed on drop, so no early return can leak it.
pub(crate) struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an open key handle exclusively owned by this
        // guard; it is closed exactly once, here.
        unsafe { RegCloseKey(self.0) };
    }
}

impl RegKey {
    /// Opens `HKCU\<subkey>`, or `None` if it does not exist.
    pub(crate) fn open(subkey: &str, access: REG_SAM_FLAGS) -> io::Result<Option<Self>> {
        Self::open_below(HKEY_CURRENT_USER, subkey, access)
    }

    /// Opens `HKLM\<subkey>` for reading, or `None` if it does not exist.
    pub(crate) fn open_machine(subkey: &str) -> io::Result<Option<Self>> {
        Self::open_below(HKEY_LOCAL_MACHINE, subkey, KEY_QUERY_VALUE)
    }

    fn open_below(root: HKEY, subkey: &str, access: REG_SAM_FLAGS) -> io::Result<Option<Self>> {
        let subkey = to_wide(subkey);
        let mut key: HKEY = ptr::null_mut();
        // SAFETY: `root` is a predefined handle; `subkey` is NUL-terminated and
        // outlives the call; `key` is a valid out-pointer.
        let status = unsafe { RegOpenKeyExW(root, subkey.as_ptr(), 0, access, &mut key) };
        match status {
            ERROR_FILE_NOT_FOUND => Ok(None),
            status => check(status).map(|()| Some(Self(key))),
        }
    }

    /// Opens `HKCU\<subkey>`, creating it (and missing parents) if needed.
    pub(crate) fn create(subkey: &str, access: REG_SAM_FLAGS) -> io::Result<Self> {
        let subkey = to_wide(subkey);
        let mut key: HKEY = ptr::null_mut();
        // SAFETY: `subkey` is NUL-terminated and outlives the call; null
        // class, security attributes and disposition pointers are
        // documented as optional; `key` is a valid out-pointer.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                access,
                ptr::null(),
                &mut key,
                ptr::null_mut(),
            )
        };
        check(status).map(|()| Self(key))
    }

    pub(crate) fn has_value(&self, name: &str) -> io::Result<bool> {
        let name = to_wide(name);
        // SAFETY: valid key and NUL-terminated name; null type/data/size
        // pointers are allowed and turn the call into an existence probe.
        let status = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        match status {
            ERROR_FILE_NOT_FOUND => Ok(false),
            status => check(status).map(|()| true),
        }
    }

    pub(crate) fn set_string(&self, name: &str, value: impl AsRef<OsStr>) -> io::Result<()> {
        self.set_wide(name, REG_SZ, &to_wide(value))
    }

    pub(crate) fn set_text(&self, name: &str, value: &TextValue) -> io::Result<()> {
        let kind = if value.expands { REG_EXPAND_SZ } else { REG_SZ };
        self.set_wide(name, kind, &to_wide(&value.text))
    }

    /// `data` includes the terminating NUL, as string values do.
    fn set_wide(&self, name: &str, kind: REG_VALUE_TYPE, data: &[u16]) -> io::Result<()> {
        let name = to_wide(name);
        let byte_len = u32::try_from(std::mem::size_of_val(data))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "registry value too large"))?;
        // SAFETY: valid key and NUL-terminated name; `data` is valid for
        // `byte_len` bytes for the duration of the call.
        let status = unsafe {
            RegSetValueExW(
                self.0,
                name.as_ptr(),
                0,
                kind,
                data.as_ptr().cast(),
                byte_len,
            )
        };
        check(status)
    }

    /// Reads a string value with its type and without expanding variables.
    ///
    /// A value that [`Self::set_text`] could not write back as it was (another
    /// type, broken UTF-16, text after a NUL) is an error, not an approximation.
    pub(crate) fn text(&self, name: &str) -> io::Result<Option<TextValue>> {
        let wide_name = to_wide(name);
        let mut data = vec![0u16; 1024];
        loop {
            let mut kind: REG_VALUE_TYPE = 0;
            let mut byte_len = u32::try_from(data.len() * 2).unwrap_or(u32::MAX);
            // SAFETY: valid key and NUL-terminated name; `data` is writable for
            // `byte_len` bytes.
            let status = unsafe {
                RegQueryValueExW(
                    self.0,
                    wide_name.as_ptr(),
                    ptr::null(),
                    &mut kind,
                    data.as_mut_ptr().cast(),
                    &mut byte_len,
                )
            };
            match status {
                ERROR_FILE_NOT_FOUND => return Ok(None),
                // `byte_len` is now the size needed; it may have grown again by
                // the next call, hence the loop.
                ERROR_MORE_DATA => data.resize((byte_len as usize).div_ceil(2), 0),
                status => {
                    check(status)?;
                    data.truncate(byte_len as usize / 2);
                    return decode_text(kind, &data).map(Some).ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("the registry value {name} is not plain text"),
                        )
                    });
                }
            }
        }
    }

    /// The first byte of a `REG_BINARY` value; `None` if there is no such
    /// value, it is empty or it has another type.
    pub(crate) fn first_byte(&self, name: &str) -> io::Result<Option<u8>> {
        let name = to_wide(name);
        // Task Manager writes 12 bytes; leave room for a longer format.
        let mut buffer = [0u8; 64];
        let mut byte_len = 64u32;
        // SAFETY: valid key and NUL-terminated name; `buffer` holds
        // `byte_len` bytes.
        let status = unsafe {
            RegGetValueW(
                self.0,
                ptr::null(),
                name.as_ptr(),
                RRF_RT_REG_BINARY,
                ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut byte_len,
            )
        };
        match status {
            ERROR_FILE_NOT_FOUND | ERROR_UNSUPPORTED_TYPE => Ok(None),
            status => check(status).map(|()| (byte_len > 0).then(|| buffer[0])),
        }
    }

    /// Returns whether a value was deleted (`false` if it did not exist).
    pub(crate) fn delete_value(&self, name: &str) -> io::Result<bool> {
        let name = to_wide(name);
        // SAFETY: valid key and NUL-terminated name.
        let status = unsafe { RegDeleteValueW(self.0, name.as_ptr()) };
        match status {
            ERROR_FILE_NOT_FOUND => Ok(false),
            status => check(status).map(|()| true),
        }
    }
}

/// Scratch `HKCU\Software\floret-test-<uuid>` key standing in for a real one,
/// deleted on drop (also when the test panics).
#[cfg(test)]
pub(crate) struct ScratchKey(pub(crate) String);

#[cfg(test)]
impl ScratchKey {
    pub(crate) fn new() -> Self {
        Self(format!(
            r"Software\floret-test-{}",
            uuid::Uuid::now_v7().simple()
        ))
    }
}

#[cfg(test)]
impl Drop for ScratchKey {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Registry::RegDeleteTreeW;

        let subkey = to_wide(&self.0);
        // SAFETY: NUL-terminated subkey relative to the predefined HKCU handle.
        let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, subkey.as_ptr()) };
        if status != ERROR_FILE_NOT_FOUND
            && let Err(err) = check(status)
        {
            tracing::warn!(%err, key = %self.0, "failed to delete scratch registry key");
        }
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::{KEY_SET_VALUE, REG_BINARY};

    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn text_is_decoded_only_if_it_can_be_written_back() {
        let text = |text: &str, expands| {
            Some(TextValue {
                text: text.to_owned(),
                expands,
            })
        };
        assert_eq!(decode_text(REG_SZ, &wide("a\0")), text("a", false));
        assert_eq!(decode_text(REG_EXPAND_SZ, &wide("a\0\0")), text("a", true));
        assert_eq!(decode_text(REG_SZ, &wide("no end")), text("no end", false));
        assert_eq!(decode_text(REG_SZ, &[]), text("", false));

        assert_eq!(decode_text(REG_SZ, &wide("a\0b\0")), None);
        assert_eq!(decode_text(REG_SZ, &[0xD800, 0]), None);
        assert_eq!(decode_text(REG_BINARY, &wide("a")), None);
    }

    #[test]
    fn text_values_round_trip_at_any_length() {
        let scratch = ScratchKey::new();
        let key = RegKey::create(&scratch.0, KEY_QUERY_VALUE | KEY_SET_VALUE).expect("create");
        assert_eq!(key.text("Path").expect("read"), None);
        for (text, expands) in [
            (String::new(), false),
            ("%USERPROFILE%\\便箋 🌼".to_owned(), true),
            ("x".repeat(20_000), true),
        ] {
            let value = TextValue { text, expands };
            key.set_text("Path", &value).expect("write");
            assert_eq!(key.text("Path").expect("read"), Some(value));
        }
    }
}
