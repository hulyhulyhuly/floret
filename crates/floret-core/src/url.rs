//! Percent-encoding, for the URLs that Floret writes into Markdown and reads from it.

use std::fmt::Write as _;

/// `text` as a part of a URL. Letters, digits and `-._~` stay as they are, and so do
/// the characters of `keep`, which must be ASCII. What is left ends neither a
/// Markdown link nor an HTML attribute early.
pub fn percent_encode(text: &str, keep: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        let stays = byte.is_ascii_alphanumeric()
            || b"-._~".contains(&byte)
            || keep.as_bytes().contains(&byte);
        if stays {
            out.push(char::from(byte));
        } else {
            // Writing into a String cannot fail.
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// What `text` stands for, or `None` if it is not percent-encoded UTF-8.
pub fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_survives_the_round_trip() {
        for text in ["plain-text_1.0~", "a b/c:d", "100%", "計畫", "<\"')\\>"] {
            let encoded = percent_encode(text, "/:");
            assert!(encoded.is_ascii() && !encoded.contains([' ', '<', '"', ')']));
            assert_eq!(percent_decode(&encoded).as_deref(), Some(text));
        }
        assert_eq!(percent_encode("a b/c:d", "/:"), "a%20b/c:d");
        assert_eq!(percent_encode("a/b", ""), "a%2Fb");
    }

    #[test]
    fn what_is_no_encoding_is_refused() {
        for text in ["%", "%4", "%zz", "%FF", "%計"] {
            assert_eq!(percent_decode(text), None, "{text}");
        }
    }
}
