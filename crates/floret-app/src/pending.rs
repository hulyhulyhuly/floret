//! Changes the store could not take yet.
//!
//! A save fails while the data folder is being moved, while another process
//! holds the store lock, or when the disk is full. As long as the editor that
//! owns the text stays open it simply keeps it, but switching notes, closing
//! the window or putting a tile away would drop it. Such text is parked here
//! instead, and [`crate::library::NoteLibrary::save_pending`] writes it once
//! the store accepts writes again.

use std::collections::HashMap;

use floret_core::model::NoteId;

/// Unsaved changes by note; at most one of each kind per note, the latest.
#[derive(Debug, Default)]
pub struct PendingChanges {
    bodies: HashMap<NoteId, String>,
    tile_open: HashMap<NoteId, bool>,
}

impl PendingChanges {
    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty() && self.tile_open.is_empty()
    }

    pub fn has_body(&self, id: NoteId) -> bool {
        self.bodies.contains_key(&id)
    }

    pub fn keep_body(&mut self, id: NoteId, body: String) {
        self.bodies.insert(id, body);
    }

    /// Hands the text back, to an editor opening the note again.
    pub fn take_body(&mut self, id: NoteId) -> Option<String> {
        self.bodies.remove(&id)
    }

    pub fn keep_tile_open(&mut self, id: NoteId, open: bool) {
        self.tile_open.insert(id, open);
    }

    /// Forgets the tile state of `id`, because a newer one was saved.
    pub fn drop_tile_open(&mut self, id: NoteId) {
        self.tile_open.remove(&id);
    }

    /// Forgets everything about `id`, because the note is gone.
    pub fn drop_note(&mut self, id: NoteId) {
        self.bodies.remove(&id);
        self.tile_open.remove(&id);
    }

    /// Every kept body and tile state, for a save attempt that may put some
    /// of them back.
    pub fn drain(&mut self) -> (Vec<(NoteId, String)>, Vec<(NoteId, bool)>) {
        (
            self.bodies.drain().collect(),
            self.tile_open.drain().collect(),
        )
    }
}
