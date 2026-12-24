//! The two things to do with `assets/macos/Info.plist`: put the version in, and
//! read a value. It is our own file, so plain text matching is enough.

use anyhow::Context as _;

/// `plist` with the version keys set to `version`.
pub fn with_version(plist: &str, version: &str) -> anyhow::Result<String> {
    let [major, minor, patch] = crate::layout::numeric_version(version)?;
    let plist = replace_string(plist, "CFBundleShortVersionString", version)?;
    // Only numbers are allowed here, so a pre-release suffix is left out.
    replace_string(
        &plist,
        "CFBundleVersion",
        &format!("{major}.{minor}.{patch}"),
    )
}

/// The text of the `<string>` that belongs to `key`.
pub fn string_value<'a>(plist: &'a str, key: &str) -> anyhow::Result<&'a str> {
    let (start, end) = string_range(plist, key)?;
    Ok(&plist[start..end])
}

fn replace_string(plist: &str, key: &str, value: &str) -> anyhow::Result<String> {
    let (start, end) = string_range(plist, key)?;
    Ok(format!("{}{value}{}", &plist[..start], &plist[end..]))
}

fn string_range(plist: &str, key: &str) -> anyhow::Result<(usize, usize)> {
    let find = || {
        let tag = format!("<key>{key}</key>");
        let after_key = plist.find(&tag)? + tag.len();
        let value = plist[after_key..].trim_start().strip_prefix("<string>")?;
        let start = plist.len() - value.len();
        Some((start, start + value.find("</string>")?))
    };
    find().with_context(|| format!("Info.plist has no text for {key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped() -> String {
        let path = crate::workspace_root().join("assets/macos/Info.plist");
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn the_version_is_replaced_and_nothing_else() {
        let before = shipped();
        let after = with_version(&before, "12.34.56").unwrap();
        for key in ["CFBundleShortVersionString", "CFBundleVersion"] {
            assert_eq!(string_value(&after, key).unwrap(), "12.34.56");
        }
        assert_eq!(before.lines().count(), after.lines().count());
        let changed = before
            .lines()
            .zip(after.lines())
            .filter(|(before, after)| before != after);
        assert_eq!(changed.count(), 2);
    }

    #[test]
    fn a_pre_release_keeps_a_numeric_build_version() {
        let plist = with_version(&shipped(), "1.0.0-rc.1").unwrap();
        let value = |key| string_value(&plist, key).unwrap();
        assert_eq!(value("CFBundleShortVersionString"), "1.0.0-rc.1");
        assert_eq!(value("CFBundleVersion"), "1.0.0");
    }

    #[test]
    fn plain_text_is_only_an_alternate_document_type() {
        let plist = shipped();
        let document_types = plist
            .split_once("<key>CFBundleDocumentTypes</key>")
            .expect("document types")
            .1;
        let plain_text = document_types
            .split("<dict>")
            .find(|entry| entry.contains("<string>public.plain-text</string>"))
            .expect("opens plain text");
        assert_eq!(
            string_value(plain_text, "LSHandlerRank").unwrap(),
            "Alternate"
        );
        assert!(!plain_text.contains("markdown"));
    }

    #[test]
    fn a_missing_or_wrongly_typed_key_is_an_error() {
        let plist = "<key>A</key><true/><key>B</key><string>x</string>";
        assert!(string_value(plist, "A").is_err());
        assert!(string_value(plist, "C").is_err());
        assert_eq!(string_value(plist, "B").unwrap(), "x");
    }

    #[test]
    fn the_bundle_names_the_packaged_files() {
        let plist = shipped();
        let value = |key| string_value(&plist, key).unwrap();
        assert_eq!(value("CFBundleExecutable"), "floret");
        assert_eq!(value("CFBundleIconFile"), "floret.icns");
    }
}
