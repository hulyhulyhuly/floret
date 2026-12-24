//! The Markdown note editor pane, shared by the main window and quick notes.
//!
//! The pane owns the text while the user types and writes it back to
//! [`AppState`] after the configured auto-save delay, on blur, on
//! `Ctrl/Cmd+S`, before switching notes, when its window closes and when the
//! app quits. Edits made elsewhere (a task ticked in a preview, another
//! window) are loaded when the pane has no unsaved text of its own. Text that
//! cannot be saved is retried; if the pane lets go of the note first, the app
//! state keeps it ([`AppState::keep_unsaved_body`]).
//!
//! Formatting shortcuts ([`ApplyFormat`], [`InsertImage`], …) are bound in
//! [`EDITOR_CONTEXT`] by [`crate::actions`]; the toolbar tooltips show them.

use std::io::Cursor;
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use floret_core::i18n::{Locale, TextKey};
use floret_core::markdown::FormatAction;
use floret_core::model::NoteId;
use floret_core::storage::{IMAGE_EXTENSIONS, MAX_IMAGE_BYTES};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent, TabSize};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardEntry, ClipboardItem, Context, Entity, EntityInputHandler as _,
    EventEmitter, FocusHandle, Focusable, ImageFormat, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Task, Window, div, px,
};

use crate::actions::{ApplyFormat, EDITOR_CONTEXT, InsertImage, PasteImage, SaveNote, ShortcutId};
use crate::assets::Lucide;
use crate::state::{AppEvent, AppState, FloretAppGlobal, SAVE_RETRY_DELAY};
use crate::text::{AppText, tr, tr_app, tr_app_fmt};
use crate::theme::{note_text_size, ui_rems};
use crate::views::widgets::image_open_dialog;

/// Whether the pane's text is on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveStatus {
    Saved,
    Unsaved,
    Failed(SharedString),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteEditorEvent {
    /// The user changed the text (word counts may be stale).
    TextChanged,
    SaveStatusChanged,
}

pub struct NoteEditorPane {
    app: Entity<AppState>,
    editor: Entity<EditorState>,
    note_id: Option<NoteId>,
    /// The body as last loaded from or written to the store.
    synced_body: String,
    dirty: bool,
    status: SaveStatus,
    /// The pending debounced save or retry; replacing it cancels the previous
    /// one.
    pending_save: Option<Task<()>>,
    show_toolbar: bool,
    tab_size: u8,
    /// The locale the placeholder was written in.
    locale: Locale,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<NoteEditorEvent> for NoteEditorPane {}

impl Focusable for NoteEditorPane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.read(cx).focus_handle(cx)
    }
}

impl NoteEditorPane {
    pub fn new(note_id: Option<NoteId>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        let (tab_size, locale) = {
            let state = app.read(cx);
            (state.config().tab_indent_size, state.locale())
        };
        let placeholder = tr_app(cx, AppText::EditorPlaceholder);
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("markdown")
                .line_number(false)
                .folding(false)
                .indent_guides(false)
                .soft_wrap(true)
                .tab_size(tab_size_of(tab_size))
                .placeholder(placeholder)
        });
        let subscriptions = vec![
            cx.subscribe_in(&editor, window, Self::on_editor_event),
            cx.subscribe_in(&app, window, Self::on_app_event),
            // Unsaved text must survive quitting from the tray or a shortcut.
            cx.on_app_quit(|this, cx| {
                this.flush(cx);
                async {}
            }),
            // ...and closing the hosting window.
            cx.on_release(|this, cx| {
                if let Err(error) = this.write_back(cx) {
                    tracing::error!(%error, "failed to save a note while closing its editor");
                }
                this.hand_over_unsaved(cx);
            }),
        ];
        let mut pane = Self {
            app,
            editor,
            note_id: None,
            synced_body: String::new(),
            dirty: false,
            status: SaveStatus::Saved,
            pending_save: None,
            show_toolbar: true,
            tab_size,
            locale,
            _subscriptions: subscriptions,
        };
        pane.set_note(note_id, window, cx);
        pane
    }

    pub fn note_id(&self) -> Option<NoteId> {
        self.note_id
    }

    pub fn status(&self) -> &SaveStatus {
        &self.status
    }

    /// The text currently in the editor (may be ahead of the store).
    pub fn text(&self, cx: &App) -> SharedString {
        self.editor.read(cx).value()
    }

    pub fn set_show_toolbar(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_toolbar = show;
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.focus(window, cx));
    }

    /// Shows another note, saving this one first.
    pub fn set_note(&mut self, id: Option<NoteId>, window: &mut Window, cx: &mut Context<Self>) {
        self.flush(cx);
        self.hand_over_unsaved(cx);
        let body = id
            .and_then(|id| self.app.read(cx).note(id))
            .map(|note| note.body.clone());
        self.note_id = id.filter(|_| body.is_some());
        self.synced_body = body.unwrap_or_default();
        self.pending_save = None;
        // Text an earlier editor of this note could not save continues here.
        let unsaved = self.note_id.and_then(|id| {
            self.app
                .update(cx, |state, _| state.take_unsaved_body(id))
                .filter(|body| *body != self.synced_body)
        });
        self.dirty = unsaved.is_some();
        let (body, status) = match unsaved {
            Some(body) => (body, SaveStatus::Unsaved),
            None => (self.synced_body.clone(), SaveStatus::Saved),
        };
        self.set_status(status, cx);
        self.editor
            .update(cx, |editor, cx| editor.set_value(body, window, cx));
        if self.dirty {
            self.retry_later(cx);
        }
        cx.notify();
    }

    /// Gives text that could not be saved to the app state, which keeps
    /// trying, because this pane is about to let go of it.
    pub fn hand_over_unsaved(&mut self, cx: &mut App) {
        let Some(id) = self.note_id.filter(|_| self.dirty) else {
            return;
        };
        let body = self.editor.read(cx).value().to_string();
        self.app
            .update(cx, |state, cx| state.keep_unsaved_body(id, body, cx));
        self.dirty = false;
    }

    /// Writes unsaved text now. Failures show in [`Self::status`].
    pub fn flush(&mut self, cx: &mut Context<Self>) {
        self.pending_save = None;
        match self.write_back(cx) {
            Ok(()) if !self.dirty => self.set_status(SaveStatus::Saved, cx),
            Ok(()) => {}
            Err(error) => {
                let message = tr_app_fmt(cx, AppText::ActionFailed, &[("error", &error)]);
                self.set_status(SaveStatus::Failed(message.into()), cx);
                self.retry_later(cx);
            }
        }
    }

    /// Persists the editor text if it differs from the store.
    fn write_back(&mut self, cx: &mut App) -> floret_core::Result<()> {
        let Some(id) = self.note_id.filter(|_| self.dirty) else {
            return Ok(());
        };
        let body = self.editor.read(cx).value().to_string();
        self.app
            .update(cx, |state, cx| state.update_note_body(id, &body, cx))?;
        self.synced_body = body;
        self.dirty = false;
        Ok(())
    }

    fn set_status(&mut self, status: SaveStatus, cx: &mut Context<Self>) {
        if self.status != status {
            self.status = status;
            cx.emit(NoteEditorEvent::SaveStatusChanged);
            cx.notify();
        }
    }

    fn on_editor_event(
        &mut self,
        editor: &Entity<EditorState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                if self.note_id.is_none() {
                    return;
                }
                self.dirty = *editor.read(cx).value() != *self.synced_body;
                let status = if self.dirty {
                    SaveStatus::Unsaved
                } else {
                    SaveStatus::Saved
                };
                self.set_status(status, cx);
                cx.emit(NoteEditorEvent::TextChanged);
                self.schedule_save(cx);
            }
            InputEvent::Blur => self.flush(cx),
            _ => {}
        }
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        let config = self.app.read(cx).config();
        if !self.dirty || !config.auto_save {
            self.pending_save = None;
            return;
        }
        let delay = Duration::from_millis(config.auto_save_delay_ms);
        self.pending_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| this.flush(cx)).ok();
        }));
    }

    /// Saves again in a while, once the store takes writes.
    fn retry_later(&mut self, cx: &mut Context<Self>) {
        self.pending_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_RETRY_DELAY).await;
            this.update(cx, |this, cx| {
                if this.app.read(cx).accepts_saves() {
                    this.flush(cx);
                } else {
                    this.retry_later(cx);
                }
            })
            .ok();
        }));
    }

    fn on_app_event(
        &mut self,
        _: &Entity<AppState>,
        event: &AppEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // Before the data folder is copied or a task toggle edits the
            // stored text: unsaved text must be in the store first.
            AppEvent::FlushEditors => self.flush(cx),
            AppEvent::NotesChanged => self.sync_body(window, cx),
            AppEvent::ConfigChanged => self.sync_settings(window, cx),
            _ => {}
        }
    }

    /// Follows the store: deleted notes and edits made elsewhere (a task
    /// ticked in a preview or tile, another window). Without unsaved text of
    /// its own the pane shows the stored text.
    fn sync_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.note_id else {
            return;
        };
        let body = self.app.read(cx).note(id).map(|note| note.body.clone());
        match body {
            // The note was deleted.
            None => {
                self.dirty = false;
                self.set_note(None, window, cx);
            }
            Some(body) if body != self.synced_body => {
                if self.dirty {
                    // Last writer wins: this pane's next save replaces the
                    // other edit, which the user can see on screen here.
                    tracing::warn!("note changed elsewhere while it has unsaved edits here");
                    self.synced_body = body;
                } else {
                    self.synced_body.clone_from(&body);
                    self.show_edit_made_elsewhere(&body, window, cx);
                }
                cx.notify();
            }
            Some(_) => {}
        }
    }

    /// Applies an edit made elsewhere as one undoable change, keeping the
    /// undo history, the selection and the scroll position. Focus stays where
    /// it is: the user may be typing in another window.
    fn show_edit_made_elsewhere(&self, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            // An input method composition owns the text it marked; replacing
            // around it would corrupt it, so it is dropped with the history.
            if editor.marked_text_range(window, cx).is_some() {
                let cursor = body.floor_char_boundary(editor.cursor().min(body.len()));
                editor.set_value(body.to_owned(), window, cx);
                editor.set_selected_range(cursor..cursor, cx);
                return;
            }
            let selection = editor.selected_range();
            let reversed = editor.is_selection_reversed();
            let (range, replacement) = minimal_edit(&editor.value(), body);
            let selection = shift_selection(selection, &range, replacement.len());
            editor.set_selected_range(range, cx);
            editor.replace(replacement, window, cx);
            editor.set_selected_range_with_direction(selection, reversed, cx);
        });
    }

    /// Follows the editor settings: tab width and the placeholder's locale.
    fn sync_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (tab_size, locale) = {
            let state = self.app.read(cx);
            (state.config().tab_indent_size, state.locale())
        };
        if locale != self.locale {
            self.locale = locale;
            let placeholder = tr_app(cx, AppText::EditorPlaceholder);
            self.editor.update(cx, |editor, cx| {
                editor.set_placeholder(placeholder, window, cx);
            });
        }
        if tab_size != self.tab_size {
            self.tab_size = tab_size;
            self.editor.update(cx, |editor, cx| {
                editor.set_tab_size(tab_size_of(tab_size), cx);
            });
        }
        cx.notify();
    }

    fn on_save(&mut self, _: &SaveNote, _: &mut Window, cx: &mut Context<Self>) {
        self.flush(cx);
    }

    fn on_apply_format(
        &mut self,
        action: &ApplyFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_format(action.0, window, cx);
    }

    fn on_insert_image(&mut self, _: &InsertImage, window: &mut Window, cx: &mut Context<Self>) {
        if self.note_id.is_some() {
            self.pick_image(window, cx);
        }
    }

    // ----- Formatting --------------------------------------------------

    fn apply_format(&mut self, action: FormatAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.note_id.is_none() {
            return;
        }
        let (text, selection) = {
            let editor = self.editor.read(cx);
            (editor.value().to_string(), editor.selected_range())
        };
        let (formatted, selection) = floret_core::markdown::apply_format(&text, selection, action);
        self.replace_text(&text, &formatted, selection, window, cx);
    }

    /// Turns `old` into `new` with one minimal edit, so undo and the scroll
    /// position behave as if the user typed it, then selects `selection`.
    fn replace_text(
        &self,
        old: &str,
        new: &str,
        selection: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (range, replacement) = minimal_edit(old, new);
        self.editor.update(cx, |editor, cx| {
            editor.set_selected_range(range, cx);
            editor.replace(replacement, window, cx);
            editor.set_selected_range(selection, cx);
            editor.focus(window, cx);
        });
    }

    /// Replaces the selection with `text`.
    fn insert_text(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.editor.update(cx, |editor, cx| {
            editor.replace(text, window, cx);
            editor.focus(window, cx);
        });
    }

    // ----- Images ------------------------------------------------------

    /// Stores image bytes and inserts a Markdown reference to them.
    fn insert_image(
        &mut self,
        bytes: &[u8],
        ext: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.note_id.is_none() {
            return;
        }
        let saved = self
            .app
            .update(cx, |state, cx| state.save_pasted_image(bytes, ext, cx));
        if let Some(path) = saved {
            self.insert_text(&format!("![]({path})"), window, cx);
        }
    }

    /// The editor's paste hook: images (or copied image files) become note
    /// images; anything else pastes as text.
    ///
    /// A clipboard may hold text and a bitmap of the same thing: Excel and
    /// Word add a picture of the copied cells or words. Text therefore wins,
    /// unless it is only a link, which is what a browser's "Copy image" may
    /// put beside the picture (its HTML is not exposed by GPUI). What GPUI
    /// exposes differs: Windows gives both; macOS and Wayland already drop the
    /// bitmap when there is text; X11 drops the text, so it is read from the
    /// OS clipboard here. `Ctrl/Cmd+Shift+V` still takes the image.
    fn handle_paste(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let has_bitmap = item
            .entries()
            .iter()
            .any(|entry| matches!(entry, ClipboardEntry::Image(_)));
        if has_bitmap && self.note_id.is_some() {
            // Not `item.text()`, which also renders copied files as text.
            let exposed = item.entries().iter().find_map(|entry| match entry {
                ClipboardEntry::String(string) => Some(string.text().clone()),
                _ => None,
            });
            match exposed {
                // The input's own paste inserts it.
                Some(text) if text_outranks_bitmap(&text) => return false,
                Some(_) => {}
                None => {
                    if let Some(text) = os_clipboard_text().filter(|t| text_outranks_bitmap(t)) {
                        self.insert_text(&text, window, cx);
                        return true;
                    }
                }
            }
        }
        self.paste_images(item, window, cx)
    }

    /// Inserts the images `item` holds; `false` if it holds none.
    fn paste_images(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.note_id.is_none() {
            return false;
        }
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    match storable_image(&image.bytes, image.format) {
                        Some((bytes, ext)) => self.insert_image(&bytes, ext, window, cx),
                        None => {
                            let reason = tr_app(cx, AppText::ImageFormatUnsupported);
                            self.toast_image_error(&reason, cx);
                        }
                    }
                    return true;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    let images: Vec<_> = paths
                        .paths()
                        .iter()
                        .filter(|path| image_extension(path).is_some())
                        .cloned()
                        .collect();
                    if images.is_empty() {
                        continue;
                    }
                    for path in images {
                        self.insert_image_file(&path, window, cx);
                    }
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    /// `Ctrl/Cmd+Shift+V`: like pasting, but only images, and with a direct
    /// OS clipboard read for formats GPUI's clipboard does not surface.
    fn on_paste_image(&mut self, _: &PasteImage, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard()
            && self.paste_images(&item, window, cx)
        {
            return;
        }
        match os_clipboard_png() {
            Some(png) => self.insert_image(&png, "png", window, cx),
            None => {
                let message = tr_app(cx, AppText::NoImageOnClipboard);
                self.app
                    .update(cx, |state, cx| state.toast(message, false, cx));
            }
        }
    }

    fn insert_image_file(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ext) = image_extension(path) else {
            return;
        };
        // The store refuses larger images anyway; refuse before loading one.
        match floret_core::storage::read_bounded(path, "image", MAX_IMAGE_BYTES) {
            Ok(bytes) => self.insert_image(&bytes, &ext, window, cx),
            Err(error) => self.toast_image_error(&error, cx),
        }
    }

    fn pick_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = image_open_dialog(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(file) = dialog.pick_file().await else {
                return;
            };
            let path = file.path().to_path_buf();
            this.update_in(cx, |this, window, cx| {
                this.insert_image_file(&path, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn toast_image_error(&self, error: &dyn std::fmt::Display, cx: &mut Context<Self>) {
        let message = tr_app_fmt(cx, AppText::ImageSaveFailed, &[("error", error)]);
        self.app
            .update(cx, |state, cx| state.toast(message, true, cx));
    }

    // ----- Rendering ---------------------------------------------------

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let format_button = |id: &'static str,
                             icon: Lucide,
                             key: TextKey,
                             action: FormatAction,
                             shortcut: Option<ShortcutId>,
                             cx: &mut Context<Self>| {
            let label = tr(cx, key);
            let tooltip = match shortcut {
                Some(shortcut) => shortcut.hint(label, cx),
                None => label.into(),
            };
            Button::new(id)
                .icon(icon)
                .ghost()
                .xsmall()
                .tooltip(tooltip)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.apply_format(action, window, cx)),
                )
        };
        let separator = |cx: &Context<Self>| {
            div()
                .flex_none()
                .w(px(1.))
                .h(ui_rems(16.))
                .mx_1()
                .bg(cx.theme().border)
        };
        h_flex()
            .id("format-toolbar")
            .flex_none()
            .gap_0p5()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .overflow_x_hidden()
            .child(format_button(
                "fmt-bold",
                Lucide::Bold,
                TextKey::FormatBold,
                FormatAction::Bold,
                Some(ShortcutId::Bold),
                cx,
            ))
            .child(format_button(
                "fmt-italic",
                Lucide::Italic,
                TextKey::FormatItalic,
                FormatAction::Italic,
                Some(ShortcutId::Italic),
                cx,
            ))
            .child(format_button(
                "fmt-strike",
                Lucide::Strikethrough,
                TextKey::FormatStrikethrough,
                FormatAction::Strikethrough,
                Some(ShortcutId::Strikethrough),
                cx,
            ))
            .child(format_button(
                "fmt-code",
                Lucide::Code,
                TextKey::FormatInlineCode,
                FormatAction::InlineCode,
                Some(ShortcutId::InlineCode),
                cx,
            ))
            .child(separator(cx))
            .child(format_button(
                "fmt-heading",
                Lucide::Heading,
                TextKey::FormatHeading,
                FormatAction::Heading(2),
                Some(ShortcutId::Heading),
                cx,
            ))
            .child(format_button(
                "fmt-bullet",
                Lucide::List,
                TextKey::FormatBulletList,
                FormatAction::BulletList,
                Some(ShortcutId::BulletList),
                cx,
            ))
            .child(format_button(
                "fmt-ordered",
                Lucide::ListOrdered,
                TextKey::FormatOrderedList,
                FormatAction::OrderedList,
                Some(ShortcutId::OrderedList),
                cx,
            ))
            .child(format_button(
                "fmt-task",
                Lucide::ListTodo,
                TextKey::FormatTaskList,
                FormatAction::TaskList,
                Some(ShortcutId::TaskList),
                cx,
            ))
            .child(format_button(
                "fmt-quote",
                Lucide::Quote,
                TextKey::FormatBlockquote,
                FormatAction::Blockquote,
                Some(ShortcutId::Blockquote),
                cx,
            ))
            .child(format_button(
                "fmt-code-block",
                Lucide::SquareCode,
                TextKey::FormatCodeBlock,
                FormatAction::CodeBlock,
                Some(ShortcutId::CodeBlock),
                cx,
            ))
            .child(separator(cx))
            .child(format_button(
                "fmt-link",
                Lucide::Link,
                TextKey::FormatLink,
                FormatAction::Link,
                Some(ShortcutId::Link),
                cx,
            ))
            .child(format_button(
                "fmt-table",
                Lucide::Table,
                TextKey::FormatTable,
                FormatAction::Table,
                None,
                cx,
            ))
            .child(
                Button::new("fmt-image")
                    .icon(Lucide::ImagePlus)
                    .ghost()
                    .xsmall()
                    .tooltip(ShortcutId::InsertImage.hint(tr_app(cx, AppText::InsertImage), cx))
                    .on_click(cx.listener(|this, _, window, cx| this.pick_image(window, cx))),
            )
            .child(
                Button::new("fmt-paste-image")
                    .icon(Lucide::ClipboardPaste)
                    .ghost()
                    .xsmall()
                    .tooltip(ShortcutId::PasteImage.hint(tr_app(cx, AppText::PasteImage), cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_paste_image(&PasteImage, window, cx);
                    })),
            )
    }
}

impl Render for NoteEditorPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font_size = note_text_size(self.app.read(cx).config());
        let has_note = self.note_id.is_some();
        let pane = cx.entity().downgrade();
        v_flex()
            .key_context(EDITOR_CONTEXT)
            .size_full()
            .min_h_0()
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_paste_image))
            .on_action(cx.listener(Self::on_apply_format))
            .on_action(cx.listener(Self::on_insert_image))
            .when(self.show_toolbar && has_note, |this| {
                this.child(self.render_toolbar(cx))
            })
            .child(
                div().flex_1().min_h_0().child(
                    Editor::new(&self.editor)
                        .appearance(false)
                        .bordered(false)
                        .h_full()
                        .text_size(font_size)
                        .disabled(!has_note)
                        .on_paste(move |item, window, cx| {
                            pane.update(cx, |pane, cx| pane.handle_paste(item, window, cx))
                                .unwrap_or(false)
                        }),
                ),
            )
    }
}

fn tab_size_of(size: u8) -> TabSize {
    TabSize {
        tab_size: usize::from(size),
        hard_tabs: false,
    }
}

/// The smallest single edit turning `old` into `new`: the byte range of
/// `old` to replace and its replacement. Both ends stay on char boundaries.
fn minimal_edit(old: &str, new: &str) -> (Range<usize>, String) {
    let mut prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let max_suffix = old.len().min(new.len()) - prefix;
    let mut suffix = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    (
        prefix..old.len() - suffix,
        new[prefix..new.len() - suffix].to_owned(),
    )
}

/// Where `selection` ends up after `replaced` became `new_len` bytes long:
/// offsets behind the edit move with the text, and offsets inside it go to
/// its end.
fn shift_selection(
    selection: Range<usize>,
    replaced: &Range<usize>,
    new_len: usize,
) -> Range<usize> {
    let shift = |offset: usize| {
        if offset <= replaced.start {
            offset
        } else if offset >= replaced.end {
            offset - replaced.len() + new_len
        } else {
            replaced.start + new_len
        }
    };
    shift(selection.start)..shift(selection.end)
}

/// Bytes and extension the store accepts for a clipboard image; formats it
/// does not take (BMP, TIFF…) are converted to PNG.
fn storable_image(bytes: &[u8], format: ImageFormat) -> Option<(Vec<u8>, &'static str)> {
    let ext = format.extension();
    if IMAGE_EXTENSIONS.contains(&ext) {
        return Some((bytes.to_vec(), ext));
    }
    let decoded = image::load_from_memory(bytes).ok()?;
    encode_png(&decoded).map(|png| (png, "png"))
}

/// Whether clipboard `text` is what was copied, rather than the bitmap that
/// came with it: any text but blank text or a lone link.
fn text_outranks_bitmap(text: &str) -> bool {
    let text = text.trim();
    let is_link = !text.contains(char::is_whitespace)
        && ["http:", "https:", "data:", "blob:", "file:"]
            .iter()
            .any(|scheme| {
                text.get(..scheme.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
            });
    !text.is_empty() && !is_link
}

/// The OS clipboard's text with Unix line endings, for when GPUI surfaces
/// only the bitmap.
fn os_clipboard_text() -> Option<String> {
    let text = arboard::Clipboard::new().ok()?.get_text().ok()?;
    Some(text.replace("\r\n", "\n"))
}

/// The OS clipboard's bitmap as PNG, read directly (GPUI's clipboard only
/// surfaces some image formats on some platforms).
fn os_clipboard_png() -> Option<Vec<u8>> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    let bitmap = clipboard.get_image().ok()?;
    let rgba = image::RgbaImage::from_raw(
        u32::try_from(bitmap.width).ok()?,
        u32::try_from(bitmap.height).ok()?,
        bitmap.bytes.into_owned(),
    )?;
    encode_png(&image::DynamicImage::ImageRgba8(rgba))
}

fn encode_png(image: &image::DynamicImage) -> Option<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// The lowercase extension of an image file the store accepts.
fn image_extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    IMAGE_EXTENSIONS.contains(&ext.as_str()).then_some(ext)
}

#[cfg(test)]
mod tests {
    use floret_core::storage::{DeleteMode, NoteStore as _};
    use gpui_kit::base::Root;
    use gpui_kit::{AnyWindowHandle, TestAppContext};

    use super::*;
    use crate::test_app::{TestApp, close, view};

    fn apply(old: &str, new: &str) -> String {
        let (range, replacement) = minimal_edit(old, new);
        let mut out = old.to_owned();
        out.replace_range(range, &replacement);
        out
    }

    #[test]
    fn minimal_edit_reproduces_the_new_text() {
        for (old, new) in [
            ("hello world", "hello **world**"),
            ("abc", "abc"),
            ("", "# Title"),
            ("- [ ] a", ""),
            ("aaaa", "aaaaaa"),
            ("日本語", "日本の語"),
            ("é", "è"),
        ] {
            assert_eq!(apply(old, new), new, "{old:?} -> {new:?}");
        }
        assert_eq!(
            minimal_edit("hello world", "hello **world**"),
            (6..11, "**world**".to_owned())
        );
        assert_eq!(minimal_edit("abc", "abc"), (3..3, String::new()));
    }

    #[test]
    fn the_selection_follows_the_text_around_an_edit() {
        // "one two three" -> "one 2 three": bytes 4..7 become one byte.
        let shifted = |selection| shift_selection(selection, &(4..7), 1);
        assert_eq!(shifted(0..3), 0..3, "before the edit");
        assert_eq!(shifted(8..13), 6..11, "behind it");
        assert_eq!(shifted(0..13), 0..11, "around it");
        assert_eq!(shifted(5..5), 5..5, "inside it: to its end");
        assert_eq!(shifted(7..7), 5..5);
        // A pure insertion leaves a cursor at the insertion point in place.
        assert_eq!(shift_selection(4..4, &(4..4), 3), 4..4);
        assert_eq!(shift_selection(5..6, &(4..4), 3), 8..9);
    }

    #[test]
    fn image_extensions_are_filtered() {
        assert_eq!(
            image_extension(Path::new("a/B.PNG")).as_deref(),
            Some("png")
        );
        assert_eq!(image_extension(Path::new("a/b.txt")), None);
        assert_eq!(image_extension(Path::new("noext")), None);
    }

    /// An editor of its own, in a window that shows nothing else.
    fn open_editor(
        note: NoteId,
        cx: &mut TestAppContext,
    ) -> (AnyWindowHandle, Entity<NoteEditorPane>) {
        let window = cx.add_window(|window, cx| {
            let pane = cx.new(|cx| NoteEditorPane::new(Some(note), window, cx));
            pane.update(cx, |pane, cx| pane.focus(window, cx));
            Root::new(pane, window, cx)
        });
        cx.run_until_parked();
        (window.into(), view(window.into(), cx))
    }

    fn show(
        window: AnyWindowHandle,
        pane: &Entity<NoteEditorPane>,
        note: NoteId,
        cx: &mut TestAppContext,
    ) {
        cx.update_window(window, |_, window, cx| {
            pane.update(cx, |pane, cx| pane.set_note(Some(note), window, cx));
        })
        .expect("window");
        cx.run_until_parked();
    }

    fn text(pane: &Entity<NoteEditorPane>, cx: &TestAppContext) -> String {
        pane.read_with(cx, |pane, cx| pane.text(cx).to_string())
    }

    #[gpui_kit::test]
    fn unsaved_text_survives_switching_notes_while_saving_fails(cx: &mut TestAppContext) {
        let app = TestApp::start(&["other", "note"], cx);
        let (other, note) = (app.notes[0], app.notes[1]);
        let (window, pane) = open_editor(note, cx);
        app.refuse_saves(true, cx);
        cx.simulate_input(window, "typed ");
        show(window, &pane, other, cx);
        assert_eq!(text(&pane, cx), "other");
        assert_eq!(app.body_on_disk(note), "note");

        // Coming back continues where the user left off...
        show(window, &pane, note, cx);
        assert_eq!(text(&pane, cx), "typed note");
        // ...and the text is written by itself once the store takes it.
        app.refuse_saves(false, cx);
        app.wait(SAVE_RETRY_DELAY, cx);
        assert_eq!(app.body_on_disk(note), "typed note");
        pane.read_with(cx, |pane, _| assert_eq!(*pane.status(), SaveStatus::Saved));
    }

    #[gpui_kit::test]
    fn unsaved_text_survives_closing_the_window_while_saving_fails(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let (window, pane) = open_editor(app.notes[0], cx);
        app.refuse_saves(true, cx);
        cx.simulate_input(window, "typed ");
        drop(pane);
        close(window, cx);
        app.wait(SAVE_RETRY_DELAY, cx);
        assert_eq!(app.body_on_disk(app.notes[0]), "note", "still refused");

        app.refuse_saves(false, cx);
        app.wait(SAVE_RETRY_DELAY, cx);
        assert_eq!(app.body_on_disk(app.notes[0]), "typed note");
    }

    #[gpui_kit::test]
    fn kept_text_is_written_when_the_app_quits(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let (window, pane) = open_editor(app.notes[0], cx);
        app.refuse_saves(true, cx);
        cx.simulate_input(window, "typed ");
        drop(pane);
        close(window, cx);
        app.refuse_saves(false, cx);
        cx.quit();
        assert_eq!(app.body_on_disk(app.notes[0]), "typed note");
    }

    #[gpui_kit::test]
    fn an_edit_made_elsewhere_keeps_the_undo_history(cx: &mut TestAppContext) {
        let app = TestApp::start(&["one two"], cx);
        let note = app.notes[0];
        let (window, pane) = open_editor(note, cx);
        cx.simulate_input(window, "zero ");
        pane.update(cx, |pane, cx| pane.flush(cx));
        app.edit_elsewhere(note, "zero one 2", cx);
        assert_eq!(text(&pane, cx), "zero one 2");
        pane.read_with(cx, |pane, cx| {
            assert_eq!(pane.editor.read(cx).cursor(), "zero ".len());
            assert_eq!(*pane.status(), SaveStatus::Saved, "nothing to save here");
        });

        cx.simulate_keystrokes(window, "secondary-z");
        assert_eq!(text(&pane, cx), "zero one two", "undoes the other edit");
        cx.simulate_keystrokes(window, "secondary-z");
        assert_eq!(text(&pane, cx), "one two", "and the typing before it");
        // Undoing is an edit like any other.
        pane.update(cx, |pane, cx| pane.flush(cx));
        assert_eq!(app.body_on_disk(note), "one two");
    }

    #[gpui_kit::test]
    fn typing_wins_over_an_edit_made_elsewhere(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let (window, pane) = open_editor(app.notes[0], cx);
        cx.simulate_input(window, "typed ");
        app.edit_elsewhere(app.notes[0], "from the CLI", cx);
        assert_eq!(text(&pane, cx), "typed note");
        pane.update(cx, |pane, cx| pane.flush(cx));
        assert_eq!(app.body_on_disk(app.notes[0]), "typed note");
    }

    #[gpui_kit::test]
    fn a_note_deleted_elsewhere_leaves_the_editor(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let (window, pane) = open_editor(app.notes[0], cx);
        cx.simulate_input(window, "typed ");
        // Not reloaded: the failing save is what notices the deletion.
        app.other_process()
            .delete(app.notes[0], DeleteMode::Permanent)
            .expect("delete");
        pane.update(cx, |pane, cx| pane.flush(cx));
        cx.run_until_parked();
        pane.read_with(cx, |pane, _| assert_eq!(pane.note_id(), None));
        app.wait(SAVE_RETRY_DELAY, cx);
        assert!(app.other_process().list().expect("list").is_empty());
    }

    #[test]
    fn copied_text_outranks_the_bitmap_beside_it() {
        for text in [
            "1\t2\n3\t4\n",
            "A sentence from a document.",
            "see https://example.com/cat.png",
            "https://example.com/a\nhttps://example.com/b",
            "Note:",
            "圖片",
        ] {
            assert!(text_outranks_bitmap(text), "{text:?}");
        }
        for text in [
            "",
            " \n\t",
            "https://example.com/cat.png",
            "HTTP://example.com/cat?size=2\n",
            "data:image/png;base64,AAAA",
            "blob:https://example.com/1234",
            "file:///tmp/cat.png",
        ] {
            assert!(!text_outranks_bitmap(text), "{text:?}");
        }
    }

    #[test]
    fn storable_formats_pass_through() {
        let (bytes, ext) = storable_image(b"\x89PNG", ImageFormat::Png).expect("png");
        assert_eq!((bytes.as_slice(), ext), (&b"\x89PNG"[..], "png"));
        assert_eq!(storable_image(b"not a bmp", ImageFormat::Bmp), None);
    }
}
