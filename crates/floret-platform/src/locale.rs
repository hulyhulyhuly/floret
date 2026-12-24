//! The user's preferred language as reported by the OS.
//!
//! Returned values are raw BCP-47 / POSIX-style tags (`zh-TW`, `zh_TW.UTF-8`,
//! `zh-Hant-HK`, `en-US`); mapping them onto the languages Floret ships is
//! the caller's job. Sources, in preference order:
//!
//! - Windows: the display language (`GetUserPreferredUILanguages`), then the
//!   regional format (`GetUserDefaultLocaleName`), then the POSIX variables
//!   (set by MSYS2/Cygwin shells, rarely otherwise).
//! - macOS: the POSIX variables when a terminal set them, then the system
//!   language list (`NSLocale.preferredLanguages`), which is what Finder- or
//!   Dock-launched apps must rely on.
//! - Linux: the POSIX variables only.
//!
//! The POSIX variables follow gettext's precedence for messages. The
//! effective locale is the first non-empty one of `LC_ALL`, `LC_MESSAGES` and
//! `LANG`. The `LANGUAGE` preference list outranks it, unless it is `C` or
//! `POSIX` (which is also what unset means): that is "no preference", and
//! `LANGUAGE` is then ignored.

/// The user's preferred locale tags, most preferred first, without
/// duplicates. Empty when the OS reports nothing usable.
pub fn system_locale_tags() -> Vec<String> {
    let mut tags = Vec::new();
    #[cfg(target_os = "windows")]
    {
        tags.extend(windows::preferred_ui_languages());
        tags.extend(windows::user_default_locale_name());
        tags.extend(env_locale_tags(env_var));
    }
    #[cfg(target_os = "macos")]
    {
        tags.extend(env_locale_tags(env_var));
        tags.extend(macos::preferred_languages());
    }
    #[cfg(target_os = "linux")]
    {
        tags.extend(env_locale_tags(env_var));
    }
    dedup_preserving_order(tags)
}

/// The user's most preferred locale tag, if the OS reports one.
pub fn system_locale_tag() -> Option<String> {
    system_locale_tags().into_iter().next()
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Locale tags from the POSIX variables, read through `lookup` so tests do
/// not depend on (or mutate) the process environment.
fn env_locale_tags(lookup: impl Fn(&str) -> Option<String>) -> Vec<String> {
    // The first variable that is set decides, even when it says `C`.
    let effective = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(&lookup)
        .find(|value| !value.trim().is_empty());
    let Some(effective) = effective.as_deref().and_then(meaningful_tag) else {
        return Vec::new();
    };
    // LANGUAGE is a colon-separated preference list.
    let mut tags: Vec<String> = lookup("LANGUAGE")
        .iter()
        .flat_map(|list| list.split(':'))
        .filter_map(meaningful_tag)
        .map(str::to_owned)
        .collect();
    tags.push(effective.to_owned());
    tags
}

/// `tag` trimmed, or `None` for blank values and the "no locale" names.
fn meaningful_tag(tag: &str) -> Option<&str> {
    let tag = tag.trim();
    let name = tag.split(['.', '@']).next().unwrap_or_default();
    match name {
        "" | "C" | "POSIX" => None,
        _ => Some(tag),
    }
}

fn dedup_preserving_order(tags: Vec<String>) -> Vec<String> {
    let mut unique: Vec<String> = Vec::with_capacity(tags.len());
    for tag in tags {
        if !unique.iter().any(|seen| seen.eq_ignore_ascii_case(&tag)) {
            unique.push(tag);
        }
    }
    unique
}

/// Splits a Win32 `MULTI_SZ` buffer (strings separated by NUL, the list
/// ended by an empty string) into its strings. Stops at the buffer end if
/// the terminator is missing, and skips undecodable entries.
#[cfg(any(target_os = "windows", test))]
fn split_multi_sz(buffer: &[u16]) -> Vec<String> {
    buffer
        .split(|&unit| unit == 0)
        .take_while(|entry| !entry.is_empty())
        .filter_map(|entry| String::from_utf16(entry).ok())
        .collect()
}

#[cfg(target_os = "windows")]
mod windows {
    use windows_sys::Win32::Globalization::{
        GetUserDefaultLocaleName, GetUserPreferredUILanguages, MUI_LANGUAGE_NAME,
    };

    use super::split_multi_sz;

    /// `LOCALE_NAME_MAX_LENGTH` from WinNls.h, in UTF-16 units including the
    /// terminator (defined here to avoid the `Win32_System_SystemServices`
    /// feature for one constant).
    const LOCALE_NAME_MAX_LENGTH: usize = 85;

    /// The user's display languages, e.g. `["zh-TW", "en-US"]`.
    pub(super) fn preferred_ui_languages() -> Vec<String> {
        let mut count = 0u32;
        let mut len = 0u32;
        // SAFETY: a null buffer with a zero length asks only for the needed
        // length; both out-pointers are valid for writes.
        let sized = unsafe {
            GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &mut count,
                std::ptr::null_mut(),
                &mut len,
            )
        };
        if sized == 0 || len == 0 {
            return Vec::new();
        }
        let mut buffer = vec![0u16; len as usize];
        // SAFETY: `buffer` holds exactly `len` writable units, as passed.
        let filled = unsafe {
            GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &mut count,
                buffer.as_mut_ptr(),
                &mut len,
            )
        };
        if filled == 0 {
            return Vec::new();
        }
        // `len` now counts the units written; never trust it past the buffer.
        buffer.truncate((len as usize).min(buffer.len()));
        split_multi_sz(&buffer)
    }

    /// The regional-format locale, e.g. `zh-TW`.
    pub(super) fn user_default_locale_name() -> Option<String> {
        let mut buffer = [0u16; LOCALE_NAME_MAX_LENGTH];
        // SAFETY: the buffer is writable for the length passed (85 fits i32).
        let written = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
        // The count includes the terminator; 0 means failure.
        let len = usize::try_from(written).ok()?.checked_sub(1)?;
        let name = String::from_utf16(buffer.get(..len)?).ok()?;
        (!name.is_empty()).then_some(name)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2_foundation::NSLocale;

    /// The system language list, e.g. `["zh-Hant-TW", "en-US"]`. NSLocale is
    /// thread-safe, so this may run on any thread.
    pub(super) fn preferred_languages() -> Vec<String> {
        NSLocale::preferredLanguages()
            .to_vec()
            .iter()
            .map(|tag| tag.to_string())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn env_tags_follow_gettext_precedence() {
        let tags = env_locale_tags(env(&[
            ("LC_ALL", ""),
            ("LC_MESSAGES", "zh_TW.UTF-8"),
            ("LANG", "en_US.UTF-8"),
            ("LANGUAGE", "fr:zh_CN"),
        ]));
        assert_eq!(tags, ["fr", "zh_CN", "zh_TW.UTF-8"]);
    }

    #[test]
    fn a_c_or_unset_locale_silences_language() {
        for effective in ["C", "C.UTF-8", "POSIX"] {
            // It also hides the lower-priority variables.
            let tags = env_locale_tags(env(&[
                ("LC_ALL", effective),
                ("LANG", "en_US.UTF-8"),
                ("LANGUAGE", "fr"),
            ]));
            assert!(tags.is_empty(), "{effective}: {tags:?}");
        }
        assert!(env_locale_tags(env(&[("LANGUAGE", "fr")])).is_empty());
        assert!(env_locale_tags(env(&[])).is_empty());
    }

    #[test]
    fn blank_values_and_entries_are_skipped() {
        let tags = env_locale_tags(env(&[
            ("LC_ALL", " "),
            ("LANG", "de_DE.UTF-8"),
            ("LANGUAGE", "::en_GB:C:"),
        ]));
        assert_eq!(tags, ["en_GB", "de_DE.UTF-8"]);
    }

    #[test]
    fn dedup_keeps_the_first_spelling() {
        assert_eq!(
            dedup_preserving_order(vec!["zh-TW".into(), "en-US".into(), "ZH-tw".into()]),
            ["zh-TW", "en-US"]
        );
    }

    #[test]
    fn multi_sz_buffers_are_split() {
        let encode = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let mut buffer = encode("zh-TW");
        buffer.push(0);
        buffer.extend(encode("en-US"));
        buffer.extend([0, 0]);
        assert_eq!(split_multi_sz(&buffer), ["zh-TW", "en-US"]);
        // A missing final terminator still yields the complete entries.
        assert_eq!(split_multi_sz(&encode("ja-JP")), ["ja-JP"]);
        assert!(split_multi_sz(&[0, 0]).is_empty());
        assert!(split_multi_sz(&[]).is_empty());
    }

    #[test]
    fn system_tags_are_meaningful_and_unique() {
        // The host's languages are not under test control; whatever it
        // reports must be non-blank and free of duplicates.
        let tags = system_locale_tags();
        for tag in &tags {
            assert!(meaningful_tag(tag).is_some(), "{tag:?}");
        }
        assert_eq!(dedup_preserving_order(tags.clone()), tags);
        assert_eq!(system_locale_tag(), tags.first().cloned());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_reports_a_locale_name() {
        // Every Windows user profile has a regional format.
        let name = windows::user_default_locale_name().expect("locale name");
        assert!(name.contains('-'), "{name:?}");
    }
}
