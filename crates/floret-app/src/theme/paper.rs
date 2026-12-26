//! The paper notes are written on: one palette per note color, light and dark.
//!
//! The ready-made papers are drawn by hand. They are "floral stationery": warm,
//! slightly desaturated paper tones with an ink-like accent, so notes read like
//! tinted notepaper rather than saturated UI chips.
//!
//! Any other color is thinned over plain paper, in the shares that the drawn
//! papers keep to as well. Whatever is hard to make out then is mixed with black
//! or white until it is not, so a note can be read in every color.

use floret_core::config::AppConfig;
use floret_core::model::{NoteColor, Rgb};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Global, Hsla, rgb};

/// Colors of one note color in one appearance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotePalette {
    /// Paper background of a note surface (tile, quick note, preview card).
    pub surface_bg: Hsla,
    /// Slightly deeper band for the headers on that surface, and what opens
    /// from them.
    pub header_bg: Hsla,
    pub border: Hsla,
    /// Saturated swatch used for color dots and pickers.
    pub dot: Hsla,
    /// Ink color for emphasis (icons, selected states) on the surface.
    pub accent: Hsla,
    /// Body text on the surface.
    pub foreground: Hsla,
}

/// How the user wants papers to look.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stationery {
    /// How strongly papers show their color, see [`AppConfig::paper_tint`].
    pub tint: f32,
}

impl Stationery {
    pub fn of(config: &AppConfig) -> Self {
        Self {
            tint: config.paper_tint,
        }
    }
}

impl Default for Stationery {
    fn default() -> Self {
        Self { tint: 1.0 }
    }
}

impl Global for Stationery {}

/// Makes the papers in all windows look the way `config` says.
pub(super) fn apply_stationery(config: &AppConfig, cx: &mut App) {
    let stationery = Stationery::of(config);
    if cx.try_global::<Stationery>() != Some(&stationery) {
        cx.set_global(stationery);
        cx.refresh_windows();
    }
}

/// The palette of `color` for a light (`dark == false`) or dark window.
pub fn note_palette(color: NoteColor, dark: bool, stationery: Stationery) -> NotePalette {
    let stock = if dark { &DARK } else { &LIGHT };
    let paper = stock.tinted(paper(color, dark), stationery.tint);
    NotePalette {
        surface_bg: hsla(paper.surface),
        header_bg: hsla(paper.header),
        border: hsla(paper.border),
        dot: hsla(paper.dot),
        accent: hsla(paper.accent),
        foreground: hsla(stock.ink),
    }
}

/// [`note_palette`] as the settings and the appearance want it.
pub fn note_palette_for(color: NoteColor, cx: &App) -> NotePalette {
    note_palette(color, cx.theme().is_dark(), stationery(cx))
}

/// The color a user starts from who makes another one out of `color`.
pub fn color_code(color: NoteColor, cx: &App) -> Rgb {
    match color {
        NoteColor::Custom(color) => color,
        drawn => paper(drawn, cx.theme().is_dark()).dot,
    }
}

/// The stationery in use.
pub fn stationery(cx: &App) -> Stationery {
    cx.try_global().copied().unwrap_or_default()
}

fn hsla(color: Rgb) -> Hsla {
    rgb(color.to_u32()).into()
}

/// A [`NotePalette`] but for the text, which is the same on every paper.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Paper {
    surface: Rgb,
    header: Rgb,
    border: Rgb,
    dot: Rgb,
    accent: Rgb,
}

fn paper(color: NoteColor, dark: bool) -> Paper {
    // `[surface, header, border, dot, accent]`, in a light and in a dark window.
    let papers = match color {
        // Buttercup.
        NoteColor::Yellow => [
            [0xFFF6D5, 0xFCEAA8, 0xF0D77A, 0xF2B705, 0xA86B12],
            [0x3A3322, 0x4A4027, 0x5E512F, 0xE8B931, 0xF6CF63],
        ],
        // Sage leaf.
        NoteColor::Green => [
            [0xEEF6E4, 0xDCEDC8, 0xC2DCA6, 0x7DB46C, 0x4F7F3A],
            [0x263123, 0x2F3D2B, 0x3F5139, 0x8CC47A, 0xA9D99A],
        ],
        // Forget-me-not.
        NoteColor::Blue => [
            [0xE8F1FB, 0xD3E4F7, 0xB4CFEE, 0x5B9BD5, 0x2F6DAE],
            [0x212C38, 0x293747, 0x374A60, 0x6DAEE8, 0x9CC8F2],
        ],
        // Cherry blossom.
        NoteColor::Pink => [
            [0xFCEBF0, 0xF8D6E1, 0xF0B9CB, 0xE87DA0, 0xB4456B],
            [0x3A2730, 0x4A2F3B, 0x5F3C4C, 0xEE8FB0, 0xF5B3CA],
        ],
        // Lavender.
        NoteColor::Purple => [
            [0xF1ECFA, 0xE2D8F5, 0xCDBDEC, 0x9B7FD4, 0x6A4CA8],
            [0x2D2739, 0x382F48, 0x4A3E5F, 0xAE95E6, 0xCDB9F5],
        ],
        // Pebble linen.
        NoteColor::Gray => [
            [0xF3F1EE, 0xE6E2DC, 0xD3CDC4, 0x9C958B, 0x625C54],
            [0x2A2826, 0x34312E, 0x45413C, 0xA8A198, 0xCFC8BE],
        ],
        // Marigold.
        NoteColor::Orange => [
            [0xFFEFDD, 0xFDDDB9, 0xF4C28E, 0xF0954A, 0x9C4F0D],
            [0x3B2D20, 0x4C3825, 0x62472D, 0xF0A35F, 0xF8C190],
        ],
        // Eucalyptus.
        NoteColor::Teal => [
            [0xE3F4F1, 0xC8E9E3, 0xA3D7CE, 0x45AC9E, 0x1D6E63],
            [0x1F302E, 0x263D3A, 0x33524D, 0x5CC2B3, 0x92DBD0],
        ],
        // Cornflower.
        NoteColor::Indigo => [
            [0xEAECFC, 0xD6DAF9, 0xB9C0F1, 0x6272DB, 0x4351B5],
            [0x25283D, 0x2D314D, 0x3C4267, 0x8390F0, 0xB1BAF8],
        ],
        // Poppy.
        NoteColor::Red => [
            [0xFDEAE7, 0xFAD4CE, 0xF2B4AB, 0xE0604F, 0xAE3628],
            [0x3C2624, 0x4D2E2A, 0x643A35, 0xEC7B6B, 0xF6ABA0],
        ],
        // Pressed oak leaf.
        NoteColor::Brown => [
            [0xF5EDE4, 0xEADBCA, 0xD8C1A8, 0xA5764A, 0x76502B],
            [0x30281F, 0x3E3226, 0x534331, 0xC0956A, 0xDDBD9B],
        ],
        // Lily of the valley.
        NoteColor::White => [
            [0xFFFFFF, 0xF6F5F3, 0xDFDCD7, 0xFFFFFF, 0x57524B],
            [0x1E1D1C, 0x282725, 0x3F3C39, 0xF4F1EC, 0xDAD5CD],
        ],
        NoteColor::Custom(color) => return if dark { &DARK } else { &LIGHT }.dyed(color),
    };
    let [surface, header, border, dot, accent] = papers[usize::from(dark)].map(Rgb::from_u32);
    Paper {
        surface,
        header,
        border,
        dot,
        accent,
    }
}

/// What the papers of one appearance have in common.
struct Stock {
    /// Paper without any color.
    plain: Rgb,
    /// The text on it.
    ink: Rgb,
    /// How much of its color a paper shows in its surface, header and border.
    shares: [f32; 3],
    /// What a color needs more of to stand out from paper.
    far: Rgb,
    /// How much a dot stands out from the header, as a [`contrast`].
    dot: f32,
    /// The same for an accent.
    accent: f32,
}

/// Warm ink on light paper.
const LIGHT: Stock = Stock {
    plain: Rgb::from_u32(0xFFFFFF),
    ink: Rgb::from_u32(0x3B3326),
    shares: [0.15, 0.28, 0.45],
    far: Rgb::from_u32(0x000000),
    dot: 1.5,
    accent: 4.6,
};

/// Warm parchment on dark paper.
const DARK: Stock = Stock {
    plain: Rgb::from_u32(0x1B1A1C),
    ink: Rgb::from_u32(0xEDE6DA),
    shares: [0.15, 0.20, 0.33],
    far: Rgb::from_u32(0xFFFFFF),
    dot: 2.0,
    accent: 6.0,
};

/// The least [`contrast`] of text to a surface, and of a title to a header.
const TEXT_CONTRAST: f32 = 7.0;
const TITLE_CONTRAST: f32 = 4.5;
/// The least contrast of a border to the surface it surrounds.
const BORDER_CONTRAST: f32 = 1.3;

impl Stock {
    /// Paper of a color for which none has been drawn.
    fn dyed(&self, color: Rgb) -> Paper {
        let [surface, header, border] = self.shares.map(|share| mix(self.plain, color, share));
        Paper {
            surface,
            header,
            border: set_off(border, surface, BORDER_CONTRAST, self.far),
            dot: set_off(color, header, self.dot, self.far),
            accent: set_off(color, header, self.accent, self.far),
        }
    }

    /// `paper` with `tint` times as much color. The text stays legible, and what
    /// stood out from the paper still does.
    fn tinted(&self, paper: Paper, tint: f32) -> Paper {
        let wash = |color| mix(self.plain, color, tint);
        let surface = set_off(wash(paper.surface), self.ink, TEXT_CONTRAST, self.plain);
        let header = set_off(wash(paper.header), self.ink, TITLE_CONTRAST, self.plain);
        let border_contrast = BORDER_CONTRAST.min(contrast(paper.border, paper.surface));
        let on_header = |color, least: f32| {
            let least = least.min(contrast(color, paper.header));
            set_off(color, header, least, self.far)
        };
        Paper {
            surface,
            header,
            border: set_off(wash(paper.border), surface, border_contrast, self.far),
            dot: on_header(paper.dot, self.dot),
            accent: on_header(paper.accent, self.accent),
        }
    }
}

/// `color` with as much of `far` in it as it takes for a [`contrast`] of `least`
/// to `ground`.
fn set_off(color: Rgb, ground: Rgb, least: f32, far: Rgb) -> Rgb {
    if contrast(color, ground) >= least {
        return color;
    }
    let (mut too_little, mut enough) = (0., 1.);
    // By then, a step is smaller than one of the 256 of a channel.
    for _ in 0..8 {
        let share = (too_little + enough) / 2.;
        if contrast(mix(color, far, share), ground) >= least {
            enough = share;
        } else {
            too_little = share;
        }
    }
    mix(color, far, enough)
}

/// The color at `share` of the way from one to another; past it if more than 1.
fn mix(from: Rgb, to: Rgb, share: f32) -> Rgb {
    let channel = |from: u8, to: u8| {
        let (from, to) = (f32::from(from), f32::from(to));
        // The cast ends at 0 and 255.
        (from + (to - from) * share).round() as u8
    };
    Rgb {
        red: channel(from.red, to.red),
        green: channel(from.green, to.green),
        blue: channel(from.blue, to.blue),
    }
}

/// How well two colors can be told apart: the contrast ratio of the Web Content
/// Accessibility Guidelines, from 1 (not at all) to 21 (black and white).
fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn luminance(color: Rgb) -> f32 {
    let linear = |channel: u8| {
        let value = f32::from(channel) / 255.;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.red) + 0.7152 * linear(color.green) + 0.0722 * linear(color.blue)
}

#[cfg(test)]
mod tests {
    use floret_core::config::PAPER_TINT_RANGE;

    use super::*;

    /// Colors from all over the place, black and white among them.
    fn any_colors() -> impl Iterator<Item = Rgb> {
        let steps = [0x00, 0x33, 0x66, 0x99, 0xCC, 0xFF];
        steps.into_iter().flat_map(move |red| {
            steps
                .into_iter()
                .flat_map(move |green| steps.map(|blue| Rgb { red, green, blue }).into_iter())
        })
    }

    fn all_colors() -> impl Iterator<Item = NoteColor> {
        NoteColor::PRESETS
            .into_iter()
            .chain(any_colors().map(NoteColor::Custom))
    }

    #[test]
    fn contrast_goes_from_none_to_that_of_black_on_white() {
        let [black, white, gray] = [0x000000, 0xFFFFFF, 0x767676].map(Rgb::from_u32);
        assert!((contrast(black, white) - 21.).abs() < 0.01);
        assert!((contrast(white, white) - 1.).abs() < f32::EPSILON);
        // The well-known lightest gray for text on white.
        assert!((contrast(gray, white) - 4.54).abs() < 0.01);
    }

    #[test]
    fn mixing_goes_from_one_color_to_the_other_and_past_it() {
        let [from, to] = [0x204080, 0x406080].map(Rgb::from_u32);
        assert_eq!(mix(from, to, 0.), from);
        assert_eq!(mix(from, to, 1.), to);
        assert_eq!(mix(from, to, 0.5), Rgb::from_u32(0x305080));
        assert_eq!(mix(from, to, 2.), Rgb::from_u32(0x608080));
        assert_eq!(mix(from, to, 100.), Rgb::from_u32(0xFFFF80));
        assert_eq!(mix(from, to, -100.), Rgb::from_u32(0x000080));
    }

    #[test]
    fn drawn_papers_are_shown_as_they_were_drawn() {
        for color in NoteColor::PRESETS {
            for (dark, stock) in [(false, &LIGHT), (true, &DARK)] {
                let drawn = paper(color, dark);
                assert_eq!(stock.tinted(drawn, 1.), drawn, "{color}, dark: {dark}");
            }
        }
    }

    #[test]
    fn every_color_makes_paper_that_can_be_read() {
        let tints = [*PAPER_TINT_RANGE.start(), 1., *PAPER_TINT_RANGE.end()];
        for color in all_colors() {
            for (dark, stock) in [(false, &LIGHT), (true, &DARK)] {
                for tint in tints {
                    let paper = stock.tinted(paper(color, dark), tint);
                    let context = format!("{color} at {tint}, dark: {dark}: {paper:?}");
                    // What rounding to whole channels may take away again.
                    let slack = 0.1;
                    let text = contrast(stock.ink, paper.surface);
                    assert!(text >= TEXT_CONTRAST - slack, "text {text}, {context}");
                    let title = contrast(stock.ink, paper.header);
                    assert!(title >= TITLE_CONTRAST - slack, "title {title}, {context}");
                    // Not all of the first papers reach what later ones do.
                    let least = if color.name().is_some() { 3.6 } else { 4.5 };
                    let accent = contrast(paper.accent, paper.header);
                    assert!(accent >= least - slack, "accent {accent}, {context}");
                    let border = contrast(paper.border, paper.surface);
                    assert!(border >= 1.2, "border {border}, {context}");
                }
            }
        }
    }

    #[test]
    fn papers_suit_their_appearance() {
        for color in all_colors() {
            let light = note_palette(color, false, Stationery::default());
            let dark = note_palette(color, true, Stationery::default());
            assert!(light.surface_bg.l > light.foreground.l, "{color}");
            assert!(dark.surface_bg.l < dark.foreground.l, "{color}");
        }
    }

    #[test]
    fn color_dots_are_distinguishable() {
        for dark in [false, true] {
            let dots = NoteColor::PRESETS.map(|color| paper(color, dark).dot);
            for (index, dot) in dots.iter().enumerate() {
                assert!(!dots[index + 1..].contains(dot), "{dot}, dark: {dark}");
            }
        }
    }

    #[test]
    fn a_stronger_tint_shows_more_of_the_color() {
        let color = NoteColor::Custom(Rgb::from_u32(0x7C3AED));
        for color in [NoteColor::Yellow, NoteColor::Blue, color] {
            for dark in [false, true] {
                let saturation = |tint| {
                    let surface = note_palette(color, dark, Stationery { tint }).surface_bg;
                    // Of all light, how much is colored: `s` alone is high for
                    // the palest of papers.
                    surface.s * (1. - (2. * surface.l - 1.).abs())
                };
                assert!(saturation(0.5) < saturation(1.), "{color}, dark: {dark}");
                assert!(saturation(1.) < saturation(2.), "{color}, dark: {dark}");
            }
        }
    }
}
