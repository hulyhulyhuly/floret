//! "Floral stationery": warm, slightly desaturated paper tones with an ink-like
//! accent, so notes read like tinted notepaper rather than saturated UI chips.

use floret_core::model::{NoteColor, Rgb};

use super::{Paper, Stock};

pub(super) const STOCKS: [Stock; 2] = [
    // Warm ink on light paper.
    Stock {
        plain: Rgb::from_u32(0xFFFFFF),
        ink: Rgb::from_u32(0x3B3326),
        shares: [0.15, 0.28, 0.45],
        far: Rgb::from_u32(0x000000),
        dot: 1.5,
        accent: 4.6,
    },
    // Warm parchment on dark paper.
    Stock {
        plain: Rgb::from_u32(0x1B1A1C),
        ink: Rgb::from_u32(0xEDE6DA),
        shares: [0.15, 0.20, 0.33],
        far: Rgb::from_u32(0xFFFFFF),
        dot: 2.0,
        accent: 6.0,
    },
];

/// The ready-made papers are drawn by hand.
pub(super) fn paper(color: NoteColor, dark: bool) -> Paper {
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
        NoteColor::Custom(color) => return STOCKS[usize::from(dark)].dyed(color),
    };
    Paper::drawn(papers[usize::from(dark)])
}
