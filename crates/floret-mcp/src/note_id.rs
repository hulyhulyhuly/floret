//! Note id abbreviations: Git-style short ids and their resolution.
//!
//! Re-exports the canonical helpers from [`floret_core::model`] so `floret-mcp`
//! and `floret-cli` share one implementation and identical error messages.

use floret_core::model::NoteId;

pub use floret_core::model::{
    NOTE_ID_PREFIX_MIN_LEN, NoteIdLookupError, resolve_note_id, unique_prefix_len,
};

/// The first `len` digits of `id`'s lowercase, hyphen-free hex form (all 32 if
/// `len` is larger), which [`resolve_note_id`] accepts back.
pub fn short_id(id: NoteId, len: usize) -> String {
    id.short(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> NoteId {
        text.parse().expect("valid uuid")
    }

    #[test]
    fn short_id_round_trips_through_core_resolver() {
        let a = id("0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b");
        let b = id("0193a4b2-c3d5-7000-8000-000000000000");
        let len = unique_prefix_len(&[a, b], NOTE_ID_PREFIX_MIN_LEN);
        assert_eq!(len, 12);
        assert_eq!(short_id(a, len), "0193a4b2c3d4");
        assert_eq!(resolve_note_id(&short_id(a, len), [a, b]), Ok(a));
        assert_eq!(resolve_note_id(&short_id(b, len), [a, b]), Ok(b));
    }
}
