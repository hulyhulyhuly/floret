//! Locale model.
//!
//! Tags are BCP-47 and match the locale keys of `gpui-component`'s bundled
//! `rust-i18n` catalog, so a [`Locale`] can be passed straight to
//! `gpui_kit::component::set_locale(locale.tag())`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Locale {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh-TW")]
    TraditionalChinese,
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
}

impl Locale {
    pub const ALL: [Self; 3] = [
        Self::English,
        Self::TraditionalChinese,
        Self::SimplifiedChinese,
    ];

    /// BCP-47 tag.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::TraditionalChinese => "zh-TW",
            Self::SimplifiedChinese => "zh-CN",
        }
    }

    /// Name of the locale in its own language, for the language picker.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::TraditionalChinese => "繁體中文",
            Self::SimplifiedChinese => "简体中文",
        }
    }

    /// Best-effort match of an OS or user supplied tag such as `en-US`,
    /// `zh_TW.UTF-8` or `zh-Hant-HK`. Returns `None` for unsupported languages.
    pub fn from_tag(tag: &str) -> Option<Self> {
        let normalized = tag
            .split('.')
            .next()
            .unwrap_or_default()
            .replace('_', "-")
            .to_ascii_lowercase();
        let mut parts = normalized.split('-');
        match parts.next()? {
            "en" => Some(Self::English),
            "zh" => {
                let traditional = parts.any(|p| matches!(p, "hant" | "tw" | "hk" | "mo"));
                Some(if traditional {
                    Self::TraditionalChinese
                } else {
                    Self::SimplifiedChinese
                })
            }
            _ => None,
        }
    }

    /// Like [`Locale::from_tag`], falling back to the default locale.
    pub fn resolve(tag: &str) -> Self {
        Self::from_tag(tag).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_round_trip() {
        for locale in Locale::ALL {
            assert_eq!(Locale::from_tag(locale.tag()), Some(locale));
        }
    }

    #[test]
    fn matches_os_style_tags() {
        assert_eq!(Locale::from_tag("en_US.UTF-8"), Some(Locale::English));
        assert_eq!(
            Locale::from_tag("zh-Hant-HK"),
            Some(Locale::TraditionalChinese)
        );
        assert_eq!(Locale::from_tag("zh_TW"), Some(Locale::TraditionalChinese));
        assert_eq!(Locale::from_tag("zh"), Some(Locale::SimplifiedChinese));
        assert_eq!(Locale::from_tag("fr-FR"), None);
        assert_eq!(Locale::resolve(""), Locale::English);
    }

    #[test]
    fn serde_uses_bcp47_tags() {
        let json = serde_json::to_string(&Locale::TraditionalChinese).expect("serialize");
        assert_eq!(json, "\"zh-TW\"");
    }
}
