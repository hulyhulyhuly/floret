//! Floating command palette and quick switcher (`Ctrl/Cmd+J`).
//!
//! Typing searches both notes (title, category and excerpt) and built-in
//! commands, ranked with [`floret_core::fuzzy::fuzzy_score`]. A leading `>`
//! narrows the list to commands only.
//!
//! The palette is rendered as a modal overlay inside [`super::main_window::MainWindow`]
//! and reports choices back via [`CommandPaletteEvent`] so it never depends on
//! other windows or pane internals.

use std::cmp::Ordering;

use floret_core::config::{ColorTheme, ThemePreference, ZoomStep};
use floret_core::fuzzy::fuzzy_score;
use floret_core::i18n::{Locale, TextKey};
use floret_core::model::{NoteColor, NoteId, ViewMode};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    div, hsla, transparent_black,
};

use crate::actions::ShortcutId;
use crate::assets::Lucide;
use crate::state::{AppEvent, AppState, FloretAppGlobal};
use crate::text::{AppText, tr, tr_app};
use crate::theme::{note_palette_for, ui_rems};
use crate::views::widgets::{color_dot, key_cap, keystroke_caps, row_excerpt};

/// Maximum characters pulled from a note's body for search and subtitle display.
const PALETTE_EXCERPT_CHARS: usize = 90;

/// Built-in commands offered by the command palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteCommand {
    NewNote,
    QuickNote,
    ToggleTile,
    TogglePin,
    CopyMarkdown,
    ImportMarkdown,
    ExportMarkdown,
    VersionHistory,
    SetViewMode(ViewMode),
    ToggleSidebar,
    OpenSettings,
    OpenShortcuts,
    CheckForUpdates,
    OpenAbout,
    Zoom(ZoomStep),
    SetColorTheme(ColorTheme),
    SetTheme(ThemePreference),
}

/// Events emitted by [`CommandPalette`] for its host window to handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandPaletteEvent {
    /// Switch the main window to this note and close the palette.
    SelectNote(NoteId),
    /// Execute a built-in command and close the palette.
    RunCommand(PaletteCommand),
    /// Dismiss the palette without running an action.
    Dismiss,
}

/// Cached note metadata so filtering on every keystroke never re-parses Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NoteEntry {
    id: NoteId,
    color: NoteColor,
    pinned: bool,
    title: SharedString,
    category: SharedString,
    excerpt: SharedString,
}

/// One built-in command row in the palette.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CommandEntry {
    command: PaletteCommand,
    icon: Lucide,
    title: SharedString,
    /// English fallback so English queries still match commands in CJK locales.
    english_title: &'static str,
    shortcut: Option<ShortcutId>,
    active: bool,
}

/// Index into either `CommandPalette::notes` or `CommandPalette::commands`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchRef {
    Note(usize),
    Command(usize),
}

/// What a row stands for, independent of where the row currently is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemId {
    Note(NoteId),
    Command(PaletteCommand),
}

fn item_id(entry: MatchRef, notes: &[NoteEntry], commands: &[CommandEntry]) -> ItemId {
    match entry {
        MatchRef::Note(ix) => ItemId::Note(notes[ix].id),
        MatchRef::Command(ix) => ItemId::Command(commands[ix].command),
    }
}

/// The row to select after the list was rebuilt: the row now showing
/// `selected`, so Enter still acts on what was highlighted, or else the old
/// `index` clamped to the list.
fn reselect(
    matches: &[MatchRef],
    notes: &[NoteEntry],
    commands: &[CommandEntry],
    selected: Option<ItemId>,
    index: usize,
) -> usize {
    selected
        .and_then(|id| {
            matches
                .iter()
                .position(|&entry| item_id(entry, notes, commands) == id)
        })
        .unwrap_or_else(|| index.min(matches.len().saturating_sub(1)))
}

/// Splits `raw` into `(commands_only, search_text)`.
/// A leading `>` switches to commands-only mode.
fn parse_query(raw: &str) -> (bool, &str) {
    let trimmed = raw.trim_start();
    if let Some(rest) = trimmed.strip_prefix('>') {
        (true, rest.trim())
    } else {
        (false, raw.trim())
    }
}

/// Scores a note across its title, category, excerpt and title+category pair.
fn score_note(query: &str, note: &NoteEntry) -> Option<i32> {
    let title = fuzzy_score(query, &note.title).map(|s| s.saturating_add(120));
    let category = (!note.category.is_empty())
        .then(|| fuzzy_score(query, &note.category).map(|s| s.saturating_add(40)))
        .flatten();
    let excerpt = (!note.excerpt.is_empty())
        .then(|| fuzzy_score(query, &note.excerpt))
        .flatten();
    let combined = (!note.category.is_empty())
        .then(|| {
            let text = format!("{} {}", note.title, note.category);
            fuzzy_score(query, &text).map(|s| s.saturating_add(20))
        })
        .flatten();
    [title, category, excerpt, combined]
        .into_iter()
        .flatten()
        .max()
}

/// Scores a command against its localized title, with an English fallback.
fn score_command(query: &str, command: &CommandEntry) -> Option<i32> {
    let localized = fuzzy_score(query, &command.title).map(|s| s.saturating_add(120));
    let english = (command.title.as_ref() != command.english_title)
        .then(|| fuzzy_score(query, command.english_title).map(|s| s.saturating_add(100)))
        .flatten();
    localized.into_iter().chain(english).max()
}

/// Filters and ranks notes and commands for `raw_query`.
fn filter_entries(
    raw_query: &str,
    notes: &[NoteEntry],
    commands: &[CommandEntry],
) -> Vec<MatchRef> {
    let (commands_only, query) = parse_query(raw_query);

    if query.is_empty() {
        let capacity = commands.len() + if commands_only { 0 } else { notes.len() };
        let mut results = Vec::with_capacity(capacity);
        if !commands_only {
            results.extend((0..notes.len()).map(MatchRef::Note));
        }
        results.extend((0..commands.len()).map(MatchRef::Command));
        return results;
    }

    let mut scored: Vec<(i32, MatchRef)> = Vec::new();
    if !commands_only {
        for (ix, note) in notes.iter().enumerate() {
            if let Some(score) = score_note(query, note) {
                scored.push((score, MatchRef::Note(ix)));
            }
        }
    }
    for (ix, command) in commands.iter().enumerate() {
        if let Some(score) = score_command(query, command) {
            scored.push((score, MatchRef::Command(ix)));
        }
    }
    // Stable sort preserves note recency / command declaration order on ties.
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    scored.into_iter().map(|(_, entry)| entry).collect()
}

/// Advances the selected row by `delta` (`-1` or `1`), wrapping at both ends.
fn step_selection(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let current = current.min(len - 1);
    match delta.cmp(&0) {
        Ordering::Less => {
            if current == 0 {
                len - 1
            } else {
                current - 1
            }
        }
        Ordering::Greater => {
            if current + 1 >= len {
                0
            } else {
                current + 1
            }
        }
        Ordering::Equal => current,
    }
}

fn note_secondary_hint(note: &NoteEntry, uncategorized: &'static str) -> SharedString {
    match (note.category.is_empty(), note.excerpt.is_empty()) {
        (false, false) => format!("{} · {}", note.category, note.excerpt).into(),
        (false, true) => note.category.clone(),
        (true, false) => note.excerpt.clone(),
        (true, true) => uncategorized.into(),
    }
}

fn snapshot_notes(state: &AppState) -> Vec<NoteEntry> {
    let untitled = state.locale().tr(TextKey::Untitled);
    state
        .notes()
        .iter()
        .map(|note| {
            let title = note.display_title(untitled);
            let raw_excerpt = note.excerpt(PALETTE_EXCERPT_CHARS + title.chars().count());
            let excerpt = row_excerpt(&raw_excerpt, &title);
            NoteEntry {
                id: note.id,
                color: note.color,
                pinned: note.pinned,
                title: title.into(),
                category: note.category.clone().into(),
                excerpt: excerpt.into(),
            }
        })
        .collect()
}

fn build_commands(state: &AppState) -> Vec<CommandEntry> {
    let locale = state.locale();
    let active_note = state.active_note();
    let tile_open =
        active_note.is_some_and(|note| state.windows.tile_windows.contains_key(&note.id));
    let view_mode = state.view_mode();
    let theme = state.config().theme;

    let core_cmd = |command: PaletteCommand,
                    icon: Lucide,
                    key: TextKey,
                    shortcut: Option<ShortcutId>,
                    active: bool| CommandEntry {
        command,
        icon,
        title: locale.tr(key).into(),
        english_title: Locale::English.tr(key),
        shortcut,
        active,
    };
    let app_cmd = |command: PaletteCommand,
                   icon: Lucide,
                   key: AppText,
                   shortcut: Option<ShortcutId>,
                   active: bool| CommandEntry {
        command,
        icon,
        title: key.get(locale).into(),
        english_title: key.get(Locale::English),
        shortcut,
        active,
    };

    let mut commands = Vec::with_capacity(20);
    commands.push(core_cmd(
        PaletteCommand::NewNote,
        Lucide::SquarePen,
        TextKey::NewNote,
        Some(ShortcutId::NewNote),
        false,
    ));
    commands.push(app_cmd(
        PaletteCommand::QuickNote,
        Lucide::NotebookPen,
        AppText::PaletteNewQuickNote,
        Some(ShortcutId::QuickNote),
        false,
    ));
    if let Some(note) = active_note {
        commands.push(core_cmd(
            PaletteCommand::ToggleTile,
            Lucide::StickyNote,
            if tile_open {
                TextKey::CloseTile
            } else {
                TextKey::PinAsTile
            },
            Some(ShortcutId::MainTile),
            tile_open,
        ));
        commands.push(core_cmd(
            PaletteCommand::TogglePin,
            if note.pinned {
                Lucide::PinOff
            } else {
                Lucide::Pin
            },
            if note.pinned {
                TextKey::Unpin
            } else {
                TextKey::Pin
            },
            Some(ShortcutId::MainPin),
            note.pinned,
        ));
        commands.push(core_cmd(
            PaletteCommand::CopyMarkdown,
            Lucide::Clipboard,
            TextKey::CopyMarkdown,
            Some(ShortcutId::MainCopy),
            false,
        ));
    }
    commands.push(core_cmd(
        PaletteCommand::ImportMarkdown,
        Lucide::Download,
        TextKey::ImportMarkdown,
        Some(ShortcutId::MainImport),
        false,
    ));
    if active_note.is_some() {
        commands.push(core_cmd(
            PaletteCommand::ExportMarkdown,
            Lucide::Upload,
            TextKey::ExportMarkdown,
            Some(ShortcutId::MainExport),
            false,
        ));
        commands.push(app_cmd(
            PaletteCommand::VersionHistory,
            Lucide::RotateCcwClock,
            AppText::VersionHistory,
            None,
            false,
        ));
    }
    commands.push(app_cmd(
        PaletteCommand::SetViewMode(ViewMode::Edit),
        Lucide::PencilLine,
        AppText::PaletteModeEdit,
        Some(ShortcutId::MainEditMode),
        view_mode == ViewMode::Edit,
    ));
    commands.push(app_cmd(
        PaletteCommand::SetViewMode(ViewMode::Split),
        Lucide::Columns2,
        AppText::PaletteModeSplit,
        Some(ShortcutId::MainSplitMode),
        view_mode == ViewMode::Split,
    ));
    commands.push(app_cmd(
        PaletteCommand::SetViewMode(ViewMode::Preview),
        Lucide::BookOpenText,
        AppText::PaletteModePreview,
        Some(ShortcutId::MainPreviewMode),
        view_mode == ViewMode::Preview,
    ));
    commands.push(app_cmd(
        PaletteCommand::ToggleSidebar,
        Lucide::PanelLeft,
        AppText::ToggleSidebar,
        Some(ShortcutId::MainSidebar),
        false,
    ));
    commands.push(core_cmd(
        PaletteCommand::OpenSettings,
        Lucide::Settings,
        TextKey::Settings,
        Some(ShortcutId::Settings),
        false,
    ));
    commands.push(app_cmd(
        PaletteCommand::OpenShortcuts,
        Lucide::Keyboard,
        AppText::KeyboardShortcuts,
        Some(ShortcutId::ShortcutsReference),
        false,
    ));
    commands.push(app_cmd(
        PaletteCommand::CheckForUpdates,
        Lucide::Download,
        AppText::CheckForUpdates,
        None,
        false,
    ));
    commands.push(core_cmd(
        PaletteCommand::OpenAbout,
        Lucide::Info,
        TextKey::SettingsAbout,
        Some(ShortcutId::About),
        false,
    ));
    commands.push(app_cmd(
        PaletteCommand::Zoom(ZoomStep::In),
        Lucide::ZoomIn,
        AppText::ZoomIn,
        Some(ShortcutId::ZoomIn),
        false,
    ));
    commands.push(app_cmd(
        PaletteCommand::Zoom(ZoomStep::Out),
        Lucide::ZoomOut,
        AppText::ZoomOut,
        Some(ShortcutId::ZoomOut),
        false,
    ));
    commands.push(app_cmd(
        PaletteCommand::Zoom(ZoomStep::Reset),
        Lucide::RotateCcw,
        AppText::ZoomReset,
        Some(ShortcutId::ZoomReset),
        false,
    ));
    for color_theme in ColorTheme::ALL {
        commands.push(app_cmd(
            PaletteCommand::SetColorTheme(color_theme),
            Lucide::Palette,
            match color_theme {
                ColorTheme::Floret => AppText::PaletteThemeFloret,
                ColorTheme::KohakuGems => AppText::PaletteThemeKohakuGems,
            },
            None,
            color_theme == state.config().color_theme,
        ));
    }
    commands.push(app_cmd(
        PaletteCommand::SetTheme(ThemePreference::System),
        Lucide::Monitor,
        AppText::PaletteColorModeSystem,
        None,
        theme == ThemePreference::System,
    ));
    commands.push(app_cmd(
        PaletteCommand::SetTheme(ThemePreference::Light),
        Lucide::Sun,
        AppText::PaletteColorModeLight,
        None,
        theme == ThemePreference::Light,
    ));
    commands.push(app_cmd(
        PaletteCommand::SetTheme(ThemePreference::Dark),
        Lucide::Moon,
        AppText::PaletteColorModeDark,
        None,
        theme == ThemePreference::Dark,
    ));
    commands
}

/// Modal command palette / quick switcher overlay.
pub struct CommandPalette {
    input: Entity<InputState>,
    scroll_handle: ScrollHandle,
    notes: Vec<NoteEntry>,
    commands: Vec<CommandEntry>,
    matches: Vec<MatchRef>,
    selected: usize,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CommandPaletteEvent> for CommandPalette {}

impl Focusable for CommandPalette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl CommandPalette {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        let placeholder = tr_app(cx, AppText::CommandPalettePlaceholder);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        input.update(cx, |input, cx| input.focus(window, cx));

        let (notes, commands) = {
            let state = app.read(cx);
            (snapshot_notes(state), build_commands(state))
        };
        let matches = filter_entries("", &notes, &commands);

        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value();
                    this.update_matches(&query, cx);
                }
            }),
            cx.subscribe_in(&app, window, |this, app, event, window, cx| match event {
                // The active note decides which commands exist and how they read.
                AppEvent::NotesChanged
                | AppEvent::LibraryReplaced
                | AppEvent::ActiveNoteChanged(_) => {
                    this.refresh_catalog(app, cx);
                }
                AppEvent::ConfigChanged => {
                    let placeholder = tr_app(cx, AppText::CommandPalettePlaceholder);
                    this.input.update(cx, |input, cx| {
                        input.set_placeholder(placeholder, window, cx);
                    });
                    this.refresh_catalog(app, cx);
                }
                _ => {}
            }),
        ];

        Self {
            input,
            scroll_handle: ScrollHandle::new(),
            notes,
            commands,
            matches,
            selected: 0,
            _subscriptions: subscriptions,
        }
    }

    fn refresh_catalog(&mut self, app: &Entity<AppState>, cx: &mut Context<Self>) {
        let selected = self
            .matches
            .get(self.selected)
            .map(|&entry| item_id(entry, &self.notes, &self.commands));
        let state = app.read(cx);
        self.notes = snapshot_notes(state);
        self.commands = build_commands(state);
        let query = self.input.read(cx).value();
        self.matches = filter_entries(&query, &self.notes, &self.commands);
        let index = reselect(
            &self.matches,
            &self.notes,
            &self.commands,
            selected,
            self.selected,
        );
        if index != self.selected {
            self.selected = index;
            self.scroll_handle.scroll_to_item(index);
        }
        cx.notify();
    }

    /// Filters for a newly typed query, starting at the best match.
    fn update_matches(&mut self, query: &str, cx: &mut Context<Self>) {
        self.matches = filter_entries(query, &self.notes, &self.commands);
        self.selected = 0;
        if !self.matches.is_empty() {
            self.scroll_handle.scroll_to_item(0);
        }
        cx.notify();
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.matches.is_empty() {
            return;
        }
        self.selected = step_selection(self.selected, self.matches.len(), delta);
        self.scroll_handle.scroll_to_item(self.selected);
        cx.notify();
    }

    fn execute_selected(&mut self, cx: &mut Context<Self>) {
        self.execute_at(self.selected, cx);
    }

    fn execute_at(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(&entry) = self.matches.get(index) else {
            return;
        };
        let event = match entry {
            MatchRef::Note(note_ix) => CommandPaletteEvent::SelectNote(self.notes[note_ix].id),
            MatchRef::Command(cmd_ix) => {
                CommandPaletteEvent::RunCommand(self.commands[cmd_ix].command)
            }
        };
        cx.emit(event);
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.emit(CommandPaletteEvent::Dismiss);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.modified() {
            return;
        }
        match keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.dismiss(cx);
            }
            "up" => {
                cx.stop_propagation();
                self.move_selection(-1, cx);
            }
            "down" => {
                cx.stop_propagation();
                self.move_selection(1, cx);
            }
            "enter" => {
                cx.stop_propagation();
                self.execute_selected(cx);
            }
            _ => {}
        }
    }

    fn render_row(&self, ix: usize, entry: MatchRef, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let is_selected = ix == self.selected;

        match entry {
            MatchRef::Note(note_ix) => {
                let note = &self.notes[note_ix];
                let palette = note_palette_for(note.color, cx);
                let secondary = note_secondary_hint(note, tr(cx, TextKey::Uncategorized));
                h_flex()
                    .id(("palette-row", ix))
                    .mx_1()
                    .px_2()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .border_l_2()
                    .border_color(if is_selected {
                        palette.dot
                    } else {
                        transparent_black()
                    })
                    .when(is_selected, |this| this.bg(theme.list_active))
                    .hover(|this| this.bg(theme.list_hover))
                    .child(
                        div()
                            .flex_none()
                            .w(ui_rems(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(color_dot(note.color, ui_rems(9.), cx)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .font_medium()
                                    .child(note.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(secondary),
                            ),
                    )
                    .when(note.pinned, |this| {
                        this.child(
                            Icon::new(Lucide::Pin)
                                .xsmall()
                                .text_color(theme.muted_foreground),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.execute_at(ix, cx);
                    }))
                    .into_any_element()
            }
            MatchRef::Command(cmd_ix) => {
                let cmd = &self.commands[cmd_ix];
                let kind_label = tr_app(cx, AppText::PaletteKindCommand);
                h_flex()
                    .id(("palette-row", ix))
                    .mx_1()
                    .px_2()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .border_l_2()
                    // Not `primary`, which is there to be written on.
                    .border_color(if is_selected {
                        theme.link
                    } else {
                        transparent_black()
                    })
                    .when(is_selected, |this| this.bg(theme.list_active))
                    .hover(|this| this.bg(theme.list_hover))
                    .child(
                        div()
                            .flex_none()
                            .w(ui_rems(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(cmd.icon).small().text_color(if is_selected {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .font_medium()
                                    .child(cmd.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(kind_label),
                            ),
                    )
                    .when(cmd.active, |this| {
                        this.child(Icon::new(Lucide::Check).xsmall().text_color(theme.link))
                    })
                    .when_some(cmd.shortcut, |this, shortcut| {
                        this.child(keystroke_caps(shortcut.shortcut().keys[0], cx))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.execute_at(ix, cx);
                    }))
                    .into_any_element()
            }
        }
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let backdrop = hsla(0., 0., 0., if theme.is_dark() { 0.45 } else { 0.22 });
        let rows: Vec<AnyElement> = self
            .matches
            .iter()
            .enumerate()
            .map(|(ix, &entry)| self.render_row(ix, entry, cx))
            .collect();

        let results = if rows.is_empty() {
            div()
                .flex_none()
                .py_8()
                .px_4()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(tr_app(cx, AppText::CommandPaletteNoResults))
                .into_any_element()
        } else {
            v_flex()
                .relative()
                .flex_initial()
                .min_h_0()
                .w_full()
                .child(
                    v_flex()
                        .id("command-palette-list")
                        .flex_initial()
                        .min_h_0()
                        .w_full()
                        .max_h(ui_rems(336.))
                        .py_1()
                        .gap_0p5()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll_handle)
                        .children(rows),
                )
                .vertical_scrollbar(&self.scroll_handle)
                .into_any_element()
        };

        let footer = h_flex()
            .flex_none()
            .px_3()
            .py_1p5()
            .gap_3()
            .items_center()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(key_cap("↑↓", cx))
                    .child(tr_app(cx, AppText::PaletteHintNavigate)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(key_cap("↵", cx))
                    .child(tr_app(cx, AppText::PaletteHintSelect)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(key_cap("Esc", cx))
                    .child(tr(cx, TextKey::Close)),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(key_cap(">", cx))
                    .child(tr_app(cx, AppText::PaletteHintCommands)),
            );

        v_flex()
            .id("command-palette-overlay")
            .relative()
            .size_full()
            .items_center()
            .pt(ui_rems(56.))
            .pb_6()
            .px_4()
            .capture_key_down(cx.listener(Self::on_key_down))
            .child(
                div()
                    .id("command-palette-backdrop")
                    .absolute()
                    .inset_0()
                    .bg(backdrop)
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.dismiss(cx)),
                    ),
            )
            .child(
                v_flex()
                    .id("command-palette-card")
                    .relative()
                    .flex_initial()
                    .w(ui_rems(520.))
                    .max_w_full()
                    .max_h(ui_rems(420.))
                    .min_h_0()
                    .overflow_hidden()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .shadow_xl()
                    .occlude()
                    .child(
                        div()
                            .flex_none()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                Input::new(&self.input)
                                    .appearance(false)
                                    .bordered(false)
                                    .cleanable(true)
                                    .prefix(
                                        Icon::new(Lucide::Search)
                                            .small()
                                            .text_color(theme.muted_foreground),
                                    ),
                            ),
                    )
                    .child(results)
                    .child(footer),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_note(title: &str, category: &str, excerpt: &str) -> NoteEntry {
        NoteEntry {
            id: NoteId::new(),
            color: NoteColor::Yellow,
            pinned: false,
            title: title.to_owned().into(),
            category: category.to_owned().into(),
            excerpt: excerpt.to_owned().into(),
        }
    }

    fn sample_cmd(
        command: PaletteCommand,
        title: &str,
        english_title: &'static str,
    ) -> CommandEntry {
        CommandEntry {
            command,
            icon: Lucide::Command,
            title: title.to_owned().into(),
            english_title,
            shortcut: None,
            active: false,
        }
    }

    #[test]
    fn parse_query_detects_commands_only_prefix() {
        assert_eq!(parse_query(""), (false, ""));
        assert_eq!(parse_query("  notes  "), (false, "notes"));
        assert_eq!(parse_query(">"), (true, ""));
        assert_eq!(parse_query("  >  dark  "), (true, "dark"));
        assert_eq!(parse_query(">theme"), (true, "theme"));
    }

    #[test]
    fn empty_query_lists_notes_then_commands_unless_prefixed() {
        let notes = [sample_note("First", "", ""), sample_note("Second", "", "")];
        let commands = [
            sample_cmd(PaletteCommand::NewNote, "New Note", "New Note"),
            sample_cmd(PaletteCommand::OpenSettings, "Settings", "Settings"),
        ];

        assert_eq!(
            filter_entries("", &notes, &commands),
            [
                MatchRef::Note(0),
                MatchRef::Note(1),
                MatchRef::Command(0),
                MatchRef::Command(1),
            ]
        );
        assert_eq!(
            filter_entries(">", &notes, &commands),
            [MatchRef::Command(0), MatchRef::Command(1)]
        );
    }

    #[test]
    fn fuzzy_ranking_prefers_title_matches_and_supports_cjk_and_english_fallback() {
        let notes = [
            sample_note("Shopping List", "Home", "Buy dark chocolate"),
            sample_note("專案規劃", "工作", "第三季里程碑"),
        ];
        let commands = [
            sample_cmd(
                PaletteCommand::SetTheme(ThemePreference::Dark),
                "深淺模式：深色",
                "Color Mode: Dark",
            ),
            sample_cmd(PaletteCommand::OpenSettings, "設定", "Settings"),
        ];

        // "dark" matches the command's English fallback above an excerpt-only note match.
        let results = filter_entries("dark", &notes, &commands);
        assert_eq!(results, [MatchRef::Command(0), MatchRef::Note(0)]);

        // Commands-only mode excludes notes even when they match.
        assert_eq!(
            filter_entries("> dark", &notes, &commands),
            [MatchRef::Command(0)]
        );

        // Localized CJK search works for both notes and commands.
        assert_eq!(
            filter_entries("專案", &notes, &commands),
            [MatchRef::Note(1)]
        );
        assert_eq!(
            filter_entries("設定", &notes, &commands),
            [MatchRef::Command(1)]
        );
        // Category search finds notes in that category.
        assert_eq!(
            filter_entries("工作", &notes, &commands),
            [MatchRef::Note(1)]
        );
    }

    #[test]
    fn selection_follows_the_item_across_a_catalog_refresh() {
        let notes = [sample_note("First", "", ""), sample_note("Second", "", "")];
        let commands = [sample_cmd(PaletteCommand::TogglePin, "Pin", "Pin")];
        let selected = item_id(MatchRef::Note(1), &notes, &commands);

        // The note moved to the top, e.g. because it was just saved.
        let reordered = [notes[1].clone(), notes[0].clone()];
        let matches = filter_entries("", &reordered, &commands);
        assert_eq!(
            reselect(&matches, &reordered, &commands, Some(selected), 1),
            0
        );

        // A command keeps its identity when its title changes.
        let selected = item_id(MatchRef::Command(0), &notes, &commands);
        let renamed = [
            sample_cmd(PaletteCommand::NewNote, "New Note", "New Note"),
            sample_cmd(PaletteCommand::TogglePin, "Unpin", "Unpin"),
        ];
        let matches = filter_entries("", &notes, &renamed);
        assert_eq!(reselect(&matches, &notes, &renamed, Some(selected), 2), 3);

        // A vanished item leaves the old row, clamped to the list.
        let gone = Some(ItemId::Note(NoteId::new()));
        let matches = filter_entries("", &notes, &commands);
        assert_eq!(reselect(&matches, &notes, &commands, gone, 1), 1);
        assert_eq!(reselect(&matches, &notes, &commands, gone, 9), 2);
        assert_eq!(reselect(&[], &notes, &commands, gone, 9), 0);
    }

    #[test]
    fn step_selection_wraps_around_both_ends() {
        assert_eq!(step_selection(0, 0, 1), 0);
        assert_eq!(step_selection(0, 0, -1), 0);
        assert_eq!(step_selection(0, 1, 1), 0);
        assert_eq!(step_selection(0, 1, -1), 0);
        assert_eq!(step_selection(0, 3, 1), 1);
        assert_eq!(step_selection(2, 3, 1), 0);
        assert_eq!(step_selection(0, 3, -1), 2);
        assert_eq!(step_selection(2, 3, -1), 1);
    }

    #[test]
    fn note_secondary_hint_formats_category_and_excerpt() {
        assert_eq!(
            note_secondary_hint(&sample_note("T", "Work", "Body"), "Uncategorized"),
            "Work · Body"
        );
        assert_eq!(
            note_secondary_hint(&sample_note("T", "Work", ""), "Uncategorized"),
            "Work"
        );
        assert_eq!(
            note_secondary_hint(&sample_note("T", "", "Body"), "Uncategorized"),
            "Body"
        );
        assert_eq!(
            note_secondary_hint(&sample_note("T", "", ""), "Uncategorized"),
            "Uncategorized"
        );
    }
}
