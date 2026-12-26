//! The paper notes are written on: one palette per note color, light and dark.
//!
//! Each color theme says in a module of its own what the ready-made papers look
//! like. Any other color is thinned over the theme's plain paper, in the shares
//! that the ready-made ones keep to as well. Whatever is hard to make out then is
//! mixed with black or white until it is not, so a note can be read in every
//! color.

mod floret;
mod kohaku_gems;

use floret_core::config::{AppConfig, ColorTheme};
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
    pub theme: ColorTheme,
    /// How strongly papers show their color, see [`AppConfig::paper_tint`].
    pub tint: f32,
}

impl Stationery {
    pub fn of(config: &AppConfig) -> Self {
        Self {
            theme: config.color_theme,
            tint: config.paper_tint,
        }
    }
}

impl Default for Stationery {
    fn default() -> Self {
        Self {
            theme: ColorTheme::default(),
            tint: 1.0,
        }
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
    let stock = stock(stationery.theme, dark);
    let paper = stock.tinted(paper(color, stationery.theme, dark), stationery.tint);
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
        preset => paper(preset, stationery(cx).theme, cx.theme().is_dark()).dot,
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

impl Paper {
    /// `[surface, header, border, dot, accent]`.
    fn drawn(colors: [u32; 5]) -> Self {
        let [surface, header, border, dot, accent] = colors.map(Rgb::from_u32);
        Self {
            surface,
            header,
            border,
            dot,
            accent,
        }
    }
}

fn paper(color: NoteColor, theme: ColorTheme, dark: bool) -> Paper {
    match theme {
        ColorTheme::Floret => floret::paper(color, dark),
        ColorTheme::KohakuGems => kohaku_gems::paper(color, dark),
    }
}

/// What the papers of one theme and appearance have in common.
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

fn stock(theme: ColorTheme, dark: bool) -> &'static Stock {
    let stocks = match theme {
        ColorTheme::Floret => &floret::STOCKS,
        ColorTheme::KohakuGems => &kohaku_gems::STOCKS,
    };
    &stocks[usize::from(dark)]
}

/// The least [`contrast`] of text to a surface, and of a title to a header.
const TEXT_CONTRAST: f32 = 7.0;
const TITLE_CONTRAST: f32 = 4.5;
/// The least contrast of a border to the surface it surrounds.
const BORDER_CONTRAST: f32 = 1.3;

impl Stock {
    /// Paper that shows `color`.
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
pub(super) fn contrast(a: Rgb, b: Rgb) -> f32 {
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

    /// Every theme, in a light and in a dark window.
    fn all_looks() -> impl Iterator<Item = (ColorTheme, bool)> {
        ColorTheme::ALL
            .into_iter()
            .flat_map(|theme| [(theme, false), (theme, true)])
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
    fn ready_made_papers_are_shown_as_they_were_drawn() {
        for (theme, dark) in all_looks() {
            for color in NoteColor::PRESETS {
                let drawn = paper(color, theme, dark);
                let shown = stock(theme, dark).tinted(drawn, 1.);
                assert_eq!(shown, drawn, "{color}, {theme:?}, dark: {dark}");
            }
        }
    }

    #[test]
    fn every_color_makes_paper_that_can_be_read() {
        let tints = [*PAPER_TINT_RANGE.start(), 1., *PAPER_TINT_RANGE.end()];
        for (theme, dark) in all_looks() {
            let stock = stock(theme, dark);
            for (color, tint) in all_colors().flat_map(|color| tints.map(|tint| (color, tint))) {
                let paper = stock.tinted(paper(color, theme, dark), tint);
                let context = format!("{color} at {tint}, {theme:?}, dark: {dark}: {paper:?}");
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

    #[test]
    fn papers_suit_their_appearance() {
        for (theme, color) in ColorTheme::ALL
            .into_iter()
            .flat_map(|theme| all_colors().map(move |color| (theme, color)))
        {
            let stationery = Stationery { theme, tint: 1. };
            let light = note_palette(color, false, stationery);
            let dark = note_palette(color, true, stationery);
            assert!(light.surface_bg.l > light.foreground.l, "{color}");
            assert!(dark.surface_bg.l < dark.foreground.l, "{color}");
        }
    }

    #[test]
    fn color_dots_are_distinguishable() {
        for (theme, dark) in all_looks() {
            let dots = NoteColor::PRESETS.map(|color| paper(color, theme, dark).dot);
            for (index, dot) in dots.iter().enumerate() {
                assert!(!dots[index + 1..].contains(dot), "{dot}, dark: {dark}");
            }
        }
    }

    #[test]
    fn a_stronger_tint_shows_more_of_the_color() {
        let color = NoteColor::Custom(Rgb::from_u32(0x7C3AED));
        for color in [NoteColor::Yellow, NoteColor::Blue, color] {
            for (theme, dark) in all_looks() {
                let saturation = |tint| {
                    let stationery = Stationery { theme, tint };
                    let surface = note_palette(color, dark, stationery).surface_bg;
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
