//! Papers of warm stone, each washed with one gem. A gem has a mark, for dots and
//! lines, and an ink, for words.

use floret_core::model::{NoteColor, Rgb};

use super::{Paper, Stock};

pub(super) const STOCKS: [Stock; 2] = [
    Stock {
        plain: Rgb::from_u32(0xFFFFFF),
        ink: Rgb::from_u32(0x24211D),
        shares: [0.11, 0.20, 0.42],
        far: Rgb::from_u32(0x000000),
        dot: 1.5,
        accent: 4.6,
    },
    Stock {
        plain: Rgb::from_u32(0x2A2724),
        ink: Rgb::from_u32(0xF3EFE9),
        shares: [0.13, 0.22, 0.42],
        far: Rgb::from_u32(0xFFFFFF),
        dot: 1.5,
        accent: 4.6,
    },
];

/// There are seven gems. The colors between them are mixed from two, or are the
/// shadow of one.
pub(super) fn paper(color: NoteColor, dark: bool) -> Paper {
    let stock = &STOCKS[usize::from(dark)];
    // `[mark, ink]`, in a light and in a dark window.
    let gem = match color {
        // Amber.
        NoteColor::Yellow => [[0xD4920A, 0x7C5300], [0xD4920A, 0xF0CF8C]],
        // Sage.
        NoteColor::Green => [[0x5A9E6F, 0x3A6B48], [0x5A9E6F, 0xA8D5B5]],
        // Sapphire.
        NoteColor::Blue => [[0x0F52BA, 0x0F52BA], [0x6F9BE6, 0xB5CDF5]],
        // Coral and taaffeite.
        NoteColor::Pink => [[0xC27593, 0x8A4460], [0xC27593, 0xEBBACB]],
        // Taaffeite.
        NoteColor::Purple => [[0xA57EAE, 0x6B4670], [0xA57EAE, 0xE8D5ED]],
        // The stone itself.
        NoteColor::Gray => [[0xA09A92, 0x4A4540], [0xA09A92, 0xD6D0C8]],
        // Amber and coral.
        NoteColor::Orange => [[0xD67F3F, 0x8A4A1C], [0xD67F3F, 0xF0BE95]],
        // Aquamarine.
        NoteColor::Teal => [[0x4C9989, 0x1B6B5A], [0x4C9989, 0xA9D8CD]],
        // Iolite.
        NoteColor::Indigo => [[0x5A4FCF, 0x5A4FCF], [0x9D94F0, 0xDDD0F0]],
        // Coral.
        NoteColor::Red => [[0xD46B6B, 0xA94646], [0xD46B6B, 0xEBA9A9]],
        // Amber in the shade.
        NoteColor::Brown => [[0x8B5E00, 0x6A4700], [0xA8782E, 0xDDC08E]],
        // Bare stone.
        NoteColor::White => {
            // `[surface, header, border, dot, accent]`.
            let bare = [
                [0xFFFFFF, 0xF2EEE8, 0xCDC5BA, 0xFFFFFF, 0x4A4540],
                [0x2A2724, 0x35312D, 0x4A4540, 0xF3EFE9, 0xD6D0C8],
            ];
            return Paper::drawn(bare[usize::from(dark)]);
        }
        NoteColor::Custom(color) => return stock.dyed(color),
    };
    let [mark, ink] = gem[usize::from(dark)].map(Rgb::from_u32);
    Paper {
        dot: mark,
        accent: ink,
        ..stock.dyed(mark)
    }
}
