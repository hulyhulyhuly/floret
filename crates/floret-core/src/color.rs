//! The colors of notes, as names and codes. What they look like on screen
//! depends on the theme and is up to the application.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A color as screens mix it, written `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Rgb {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Rgb {
    /// `0xRRGGBB`.
    pub const fn from_u32(value: u32) -> Self {
        let [_, red, green, blue] = value.to_be_bytes();
        Self { red, green, blue }
    }

    /// `0xRRGGBB`.
    pub const fn to_u32(self) -> u32 {
        u32::from_be_bytes([0, self.red, self.green, self.blue])
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Pads the code in tables.
        f.pad(&format!("#{:06x}", self.to_u32()))
    }
}

impl FromStr for Rgb {
    type Err = UnknownColor;

    /// Reads `#rrggbb` or `#rgb`. The `#` may be missing: a shell takes the
    /// rest of the line for a comment unless the code is quoted.
    fn from_str(text: &str) -> Result<Self, UnknownColor> {
        let digits = text.trim();
        let digits = digits.strip_prefix('#').unwrap_or(digits);
        let unknown = || UnknownColor(text.trim().to_owned());
        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(unknown());
        }
        let value = u32::from_str_radix(digits, 16).map_err(|_| unknown())?;
        match digits.len() {
            6 => Ok(Self::from_u32(value)),
            // `#f80` is short for `#ff8800`.
            3 => {
                let double = |shift: u32| ((value >> shift) & 0xF) as u8 * 0x11;
                Ok(Self {
                    red: double(8),
                    green: double(4),
                    blue: double(0),
                })
            }
            _ => Err(unknown()),
        }
    }
}

impl TryFrom<String> for Rgb {
    type Error = UnknownColor;

    fn try_from(text: String) -> Result<Self, UnknownColor> {
        text.parse()
    }
}

impl From<Rgb> for String {
    fn from(color: Rgb) -> Self {
        color.to_string()
    }
}

/// The text is neither the name of a ready-made color nor a color code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a color: use {names}, or a code such as #7c3aed", names = PRESET_NAMES)]
pub struct UnknownColor(String);

/// Declares the ready-made colors, so that their order, their names and the
/// list of names in help texts cannot disagree.
macro_rules! note_colors {
    ($first:ident = $first_name:literal, $($preset:ident = $name:literal,)+) => {
        /// The color of a note's paper: a ready-made one, or any other that the
        /// user made. On disk, for scripts and for AI tools it is the name of
        /// the former and the code of the latter.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub enum NoteColor {
            #[default]
            $first,
            $($preset,)+
            Custom(Rgb),
        }

        /// The names of [`NoteColor::PRESETS`] in a sentence.
        pub const PRESET_NAMES: &str = concat!($first_name, $(", ", $name,)+);

        impl NoteColor {
            /// The ready-made colors in palette order. The order is what the
            /// number keys go by, so new ones belong at the end.
            pub const PRESETS: [Self; 1 + [$($name,)+].len()] = [Self::$first, $(Self::$preset,)+];

            /// The name of a ready-made color.
            pub const fn name(self) -> Option<&'static str> {
                match self {
                    Self::$first => Some($first_name),
                    $(Self::$preset => Some($name),)+
                    Self::Custom(_) => None,
                }
            }
        }
    };
}

note_colors! {
    Yellow = "yellow",
    Green = "green",
    Blue = "blue",
    Pink = "pink",
    Purple = "purple",
    Gray = "gray",
    Orange = "orange",
    Teal = "teal",
    Indigo = "indigo",
    Red = "red",
    Brown = "brown",
    White = "white",
}

impl fmt::Display for NoteColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Custom(color) => fmt::Display::fmt(color, f),
            preset => f.pad(preset.name().unwrap_or_default()),
        }
    }
}

impl FromStr for NoteColor {
    type Err = UnknownColor;

    fn from_str(text: &str) -> Result<Self, UnknownColor> {
        let wanted = text.trim();
        Self::PRESETS
            .into_iter()
            .find(|preset| {
                preset
                    .name()
                    .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
            })
            .map_or_else(|| wanted.parse().map(Self::Custom), Ok)
    }
}

impl TryFrom<String> for NoteColor {
    type Error = UnknownColor;

    fn try_from(text: String) -> Result<Self, UnknownColor> {
        text.parse()
    }
}

impl From<NoteColor> for String {
    fn from(color: NoteColor) -> Self {
        color.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_go_by_their_names() {
        for color in NoteColor::PRESETS {
            let name = color.name().expect("presets have names");
            assert_eq!(name.parse(), Ok(color));
            assert_eq!(name.to_uppercase().parse(), Ok(color));
            assert_eq!(color.to_string(), name);
            assert_eq!(serde_json::to_value(color).expect("json"), name);
        }
        assert_eq!(PRESET_NAMES.split(", ").count(), NoteColor::PRESETS.len());
    }

    #[test]
    fn the_first_six_colors_keep_their_places() {
        // The number keys go by the order, and people have learned them.
        assert_eq!(NoteColor::PRESETS[0], NoteColor::default());
        let names: Vec<_> = NoteColor::PRESETS[..6]
            .iter()
            .filter_map(|color| color.name())
            .collect();
        assert_eq!(names, ["yellow", "green", "blue", "pink", "purple", "gray"]);
    }

    #[test]
    fn other_colors_go_by_their_code() {
        let violet = NoteColor::Custom(Rgb {
            red: 0x7C,
            green: 0x3A,
            blue: 0xED,
        });
        for text in ["#7c3aed", "#7C3AED", " #7c3aed ", "7c3aed"] {
            assert_eq!(text.parse(), Ok(violet), "{text}");
        }
        assert_eq!(violet.to_string(), "#7c3aed");
        assert_eq!(violet.name(), None);
        assert_eq!(
            "#f80".parse(),
            Ok(NoteColor::Custom(Rgb::from_u32(0xFF_88_00)))
        );
        assert_eq!(Rgb::from_u32(0x01_02_03).to_string(), "#010203");
        assert_eq!(Rgb::from_u32(0x01_02_03).to_u32(), 0x01_02_03);
    }

    #[test]
    fn anything_else_is_refused_with_the_choices() {
        for text in [
            "", "#", "plaid", "#12", "#1234567", "#12345g", "+12345", "黃",
        ] {
            let error = text.parse::<NoteColor>().expect_err(text).to_string();
            assert!(error.contains("yellow, green"), "{error}");
            assert!(error.contains("#7c3aed"), "{error}");
        }
    }

    #[test]
    fn colors_line_up_in_a_table() {
        assert_eq!(format!("{:<8}|", NoteColor::Teal), "teal    |");
        let own = NoteColor::Custom(Rgb::from_u32(0x7C_3A_ED));
        assert_eq!(format!("{own:<8}|"), "#7c3aed |");
    }
}
