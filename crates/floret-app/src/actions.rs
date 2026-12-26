//! Application actions, their key contexts and the in-app shortcut table.
//!
//! [`SHORTCUTS`] is the single source of truth for in-app keyboard
//! shortcuts: [`register_keybindings`] binds every row, and the Settings
//! cheat sheet and the toolbar tooltips read the same rows, so what Floret
//! shows can never drift from what it binds.
//!
//! Bindings use GPUI's `secondary-` modifier (⌘ on macOS, Ctrl elsewhere) so
//! one table serves every platform. Each row is scoped by a [`Scope`], i.e. a
//! key context:
//!
//! - no context: app-wide commands that make sense from any Floret window
//!   (handled by the global fallbacks in [`crate::commands`]);
//! - [`MAIN_CONTEXT`]: the main window's root, commands about its active note;
//! - [`TILE_CONTEXT`]: a desktop tile's root. [`TILE_VIEW_CONTEXT`] is added
//!   on the same element while the tile is *not* edited in place, so plain
//!   keys such as `e` only act when no text field has focus;
//! - [`QUICK_NOTE_CONTEXT`]: a quick-note window's root;
//! - [`EDITOR_CONTEXT`]: a [`crate::views::editor::NoteEditorPane`] wherever
//!   it is hosted (main window, tiles, quick notes).
//!
//! GPUI tries the deepest matching context first. gpui-component's `Input`
//! sits below the editor, so text editing, find-in-note (`secondary-f`),
//! undo/redo and selection keys always win while a text field has focus;
//! only keys `Input` passes on (`escape` with nothing to dismiss,
//! `secondary-enter`) reach the host contexts. Bindings *without* a context
//! count as the deepest of all, so app-wide keys must not be reused anywhere.
//! The tests at the bottom pin these rules down for every desktop OS.

use std::rc::Rc;

use floret_core::i18n::TextKey;
use floret_core::markdown::FormatAction;
use floret_core::model::NoteColor;
use gpui_kit::{Action, App, KeyBinding, KeyBindingContextPredicate, SharedString};

use crate::keycaps;
use crate::text::{AppText, tr, tr_app};

gpui_kit::actions!(
    floret,
    [
        /// Create a note in the main window and select it.
        NewNote,
        /// Open a small quick-note window for a new note.
        QuickNote,
        /// Save the note being edited now, skipping the auto-save delay.
        SaveNote,
        SetEditMode,
        SetSplitMode,
        SetPreviewMode,
        TogglePinNote,
        /// Open (or close) the window's note as a desktop tile.
        OpenAsTile,
        /// Move the window's note to the OS trash, after confirming.
        DeleteActiveNote,
        ImportMarkdown,
        ExportMarkdown,
        /// Insert the image on the clipboard into the note being edited.
        PasteImage,
        /// Pick an image file and insert it into the note being edited.
        InsertImage,
        OpenSettings,
        /// Open the settings window on the keyboard shortcuts page.
        OpenShortcutsReference,
        OpenAbout,
        /// Focus the sidebar search field.
        FocusSearch,
        /// Make the whole interface larger by one step (10 %).
        ZoomIn,
        /// Make the whole interface smaller by one step (10 %).
        ZoomOut,
        /// Return the interface to 100 %.
        ZoomReset,
        Quit,
        /// Close the focused window the way its close button does.
        CloseWindow,
        /// Copy the window's note to the clipboard as Markdown.
        CopyMarkdown,
        /// Show the window's note in the main window.
        OpenInMainWindow,
        /// Start editing a tile in place.
        EditInPlace,
        /// Start or finish editing a tile in place.
        ToggleEditInPlace,
        /// Finish editing a tile in place; passes the key on otherwise.
        StopEditing,
        /// Roll a desktop tile up to its header bar, or expand it again.
        ToggleTileShade,
        ToggleAlwaysOnTop,
        TogglePinToDesktop,
        IncreaseTileOpacity,
        DecreaseTileOpacity,
        /// Switch tiles between rendered Markdown and source text.
        ToggleTileMarkdown,
        ToggleSidebar,
        /// Select the note above the active one in the sidebar.
        SelectPreviousNote,
        /// Select the note below the active one in the sidebar.
        SelectNextNote,
        /// Focus the main window's title field.
        FocusTitle,
        /// Open (or close) the command palette / quick switcher.
        OpenCommandPalette,
        /// Choose a note to link the window's note to, or to take the link back.
        LinkToNote,
    ]
);

/// Apply a Markdown formatting command to the editor's selection.
#[derive(Clone, Copy, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = floret, no_json)]
pub struct ApplyFormat(pub FormatAction);

/// Give the window's note a color.
#[derive(Clone, Copy, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = floret, no_json)]
pub struct SetNoteColor(pub NoteColor);

/// Key context of the main window's root element.
pub const MAIN_CONTEXT: &str = "FloretMain";
/// Key context of every note editor pane.
pub const EDITOR_CONTEXT: &str = "FloretEditor";
/// Key context of a desktop tile's root element.
pub const TILE_CONTEXT: &str = "FloretTile";
/// Added to [`TILE_CONTEXT`] while the tile shows its note instead of an editor.
pub const TILE_VIEW_CONTEXT: &str = "FloretTileView";
/// Key context of a quick-note window's root element.
pub const QUICK_NOTE_CONTEXT: &str = "FloretQuickNote";

/// Where a shortcut applies: a key context, or the whole app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    App,
    Main,
    Tile,
    TileView,
    QuickNote,
    Editor,
}

impl Scope {
    pub const fn context(self) -> Option<&'static str> {
        match self {
            Self::App => None,
            Self::Main => Some(MAIN_CONTEXT),
            Self::Tile => Some(TILE_CONTEXT),
            Self::TileView => Some(TILE_VIEW_CONTEXT),
            Self::QuickNote => Some(QUICK_NOTE_CONTEXT),
            Self::Editor => Some(EDITOR_CONTEXT),
        }
    }

    pub const fn group(self) -> ShortcutGroup {
        match self {
            Self::App => ShortcutGroup::Application,
            Self::Main => ShortcutGroup::MainWindow,
            Self::Tile | Self::TileView => ShortcutGroup::Tile,
            Self::QuickNote => ShortcutGroup::QuickNote,
            Self::Editor => ShortcutGroup::Editor,
        }
    }
}

/// A heading of the shortcut cheat sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutGroup {
    Application,
    MainWindow,
    Tile,
    QuickNote,
    Editor,
}

impl ShortcutGroup {
    /// Cheat-sheet order.
    pub const ALL: [Self; 5] = [
        Self::Application,
        Self::MainWindow,
        Self::Tile,
        Self::QuickNote,
        Self::Editor,
    ];

    pub fn title(self, cx: &App) -> &'static str {
        match self {
            Self::Application => tr_app(cx, AppText::ShortcutGroupApp),
            Self::MainWindow => tr_app(cx, AppText::ShortcutGroupMain),
            Self::Tile => tr_app(cx, AppText::ShortcutGroupTile),
            Self::QuickNote => tr(cx, TextKey::QuickNote),
            Self::Editor => tr_app(cx, AppText::ShortcutGroupEditor),
        }
    }
}

/// What the cheat sheet calls a shortcut.
#[derive(Clone, Copy, Debug)]
pub enum ShortcutLabel {
    /// A string of the core catalog.
    Core(TextKey),
    /// A string of the app-local catalog.
    Local(AppText),
}

impl ShortcutLabel {
    pub fn text(self, cx: &App) -> &'static str {
        match self {
            Self::Core(key) => tr(cx, key),
            Self::Local(key) => tr_app(cx, key),
        }
    }
}

/// One row of [`SHORTCUTS`].
pub struct Shortcut {
    pub scope: Scope,
    pub label: ShortcutLabel,
    /// GPUI keystrokes (single strokes). Alternatives for one action, or
    /// with [`Shortcut::series`] one per action of a numbered series. The
    /// first one is what tooltips show.
    pub keys: &'static [&'static str],
    /// Builds the action bound to `keys[index]`.
    action: fn(usize) -> Box<dyn Action>,
    /// Bound but left out of the cheat sheet, e.g. a fallback for a key the
    /// editor already lists.
    pub listed: bool,
    /// Key `n` triggers item `n` of a series; the cheat sheet shows a range.
    pub series: bool,
}

impl Shortcut {
    const fn new(
        scope: Scope,
        label: ShortcutLabel,
        keys: &'static [&'static str],
        action: fn(usize) -> Box<dyn Action>,
    ) -> Self {
        Self {
            scope,
            label,
            keys,
            action,
            listed: true,
            series: false,
        }
    }

    const fn unlisted(mut self) -> Self {
        self.listed = false;
        self
    }

    const fn series(mut self) -> Self {
        self.series = true;
        self
    }

    /// The action bound to `keys[index]`.
    pub fn action(&self, index: usize) -> Box<dyn Action> {
        (self.action)(index)
    }
}

/// Builds a unit action, for [`Shortcut::action`].
fn unit<A: Action + Default>(_: usize) -> Box<dyn Action> {
    Box::new(A::default())
}

/// One key for each of the first [`NoteColor::PRESETS`], in palette order. There
/// are more of these than digits.
const COLOR_KEYS: &[&str; 10] = &[
    "secondary-alt-1",
    "secondary-alt-2",
    "secondary-alt-3",
    "secondary-alt-4",
    "secondary-alt-5",
    "secondary-alt-6",
    "secondary-alt-7",
    "secondary-alt-8",
    "secondary-alt-9",
    "secondary-alt-0",
];

fn set_color(index: usize) -> Box<dyn Action> {
    Box::new(SetNoteColor(NoteColor::PRESETS[index]))
}

/// Declares [`ShortcutId`] and [`SHORTCUTS`] from one list, so every id
/// indexes its own row.
macro_rules! shortcut_table {
    ($($id:ident => $row:expr,)+) => {
        /// Names a row of [`SHORTCUTS`], e.g. for a tooltip that shows the key.
        #[allow(
            dead_code,
            reason = "every row of SHORTCUTS gets an id so indices stay aligned, even rows without a button tooltip"
        )]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum ShortcutId {
            $($id,)+
        }

        impl ShortcutId {
            #[cfg(test)]
            pub const ALL: &'static [Self] = &[$(Self::$id,)+];
        }

        /// Every in-app keyboard shortcut, in cheat-sheet order.
        pub const SHORTCUTS: &[Shortcut] = &[$($row,)+];
    };
}

use ShortcutLabel::{Core, Local};

// Key choices that are not obvious:
// - Symbols reached with Shift (`*`, `&`, `>`) are bound by the symbol: macOS
//   and Linux report Ctrl+Shift+8 as `ctrl-*` without Shift, so
//   `secondary-shift-8` would never match there.
// - Inline code uses Ctrl+` on every OS: ⌘` cycles windows on macOS.
// - Opacity uses `=`/`-`: `[`/`]` need AltGr on many layouts and
//   `alt-up`/`alt-down` move lines or switch workspaces elsewhere.
shortcut_table! {
    // Application.
    NewNote => Shortcut::new(Scope::App, Core(TextKey::NewNote), &["secondary-n"], unit::<NewNote>),
    QuickNote => Shortcut::new(Scope::App, Core(TextKey::QuickNote), &["secondary-shift-n"], unit::<QuickNote>),
    Settings => Shortcut::new(Scope::App, Core(TextKey::Settings), &["secondary-,"], unit::<OpenSettings>),
    ShortcutsReference => Shortcut::new(Scope::App, Local(AppText::KeyboardShortcuts), &["secondary-/"], unit::<OpenShortcutsReference>),
    About => Shortcut::new(Scope::App, Core(TextKey::SettingsAbout), &["f1"], unit::<OpenAbout>),
    // `=` shares its key with `+`, so both zoom in, with or without
    // Shift (as in browsers and Zed).
    ZoomIn => Shortcut::new(Scope::App, Local(AppText::ZoomIn), &["secondary-=", "secondary-+"], unit::<ZoomIn>),
    ZoomOut => Shortcut::new(Scope::App, Local(AppText::ZoomOut), &["secondary--"], unit::<ZoomOut>),
    ZoomReset => Shortcut::new(Scope::App, Local(AppText::ZoomReset), &["secondary-0"], unit::<ZoomReset>),
    Quit => Shortcut::new(Scope::App, Core(TextKey::TrayQuit), &["secondary-q"], unit::<Quit>),

    // Main window.
    MainSave => Shortcut::new(Scope::Main, Local(AppText::Save), &["secondary-s"], unit::<SaveNote>).unlisted(),
    MainCommandPalette => Shortcut::new(Scope::Main, Local(AppText::CommandPalette), &["secondary-j"], unit::<OpenCommandPalette>),
    MainEditMode => Shortcut::new(Scope::Main, Core(TextKey::ModeEdit), &["secondary-1"], unit::<SetEditMode>),
    MainSplitMode => Shortcut::new(Scope::Main, Core(TextKey::ModeSplit), &["secondary-2"], unit::<SetSplitMode>),
    MainPreviewMode => Shortcut::new(Scope::Main, Core(TextKey::ModePreview), &["secondary-3"], unit::<SetPreviewMode>),
    MainSearch => Shortcut::new(Scope::Main, Local(AppText::SearchNotes), &["secondary-f"], unit::<FocusSearch>),
    MainPreviousNote => Shortcut::new(Scope::Main, Local(AppText::PreviousNote), &["alt-up"], unit::<SelectPreviousNote>),
    MainNextNote => Shortcut::new(Scope::Main, Local(AppText::NextNote), &["alt-down"], unit::<SelectNextNote>),
    MainEditTitle => Shortcut::new(Scope::Main, Local(AppText::EditTitle), &["f2"], unit::<FocusTitle>),
    MainSidebar => Shortcut::new(Scope::Main, Local(AppText::ToggleSidebar), &["secondary-\\"], unit::<ToggleSidebar>),
    MainPin => Shortcut::new(Scope::Main, Local(AppText::TogglePinNote), &["secondary-p"], unit::<TogglePinNote>),
    MainTile => Shortcut::new(Scope::Main, Core(TextKey::PinAsTile), &["secondary-shift-t"], unit::<OpenAsTile>),
    MainCopy => Shortcut::new(Scope::Main, Core(TextKey::CopyMarkdown), &["secondary-shift-c"], unit::<CopyMarkdown>),
    MainLink => Shortcut::new(Scope::Main, Local(AppText::LinkToNote), &["secondary-l"], unit::<LinkToNote>),
    MainColor => Shortcut::new(Scope::Main, Local(AppText::NoteColorSeries), COLOR_KEYS, set_color).series(),
    MainImport => Shortcut::new(Scope::Main, Core(TextKey::ImportMarkdown), &["secondary-o"], unit::<ImportMarkdown>),
    MainExport => Shortcut::new(Scope::Main, Core(TextKey::ExportMarkdown), &["secondary-e"], unit::<ExportMarkdown>),
    MainDelete => Shortcut::new(Scope::Main, Core(TextKey::DeleteNote), &["secondary-shift-backspace"], unit::<DeleteActiveNote>),
    MainClose => Shortcut::new(Scope::Main, Local(AppText::CloseWindow), &["secondary-w"], unit::<CloseWindow>),

    // Desktop tiles.
    TileEdit => Shortcut::new(Scope::TileView, Local(AppText::EditInPlace), &["enter", "e"], unit::<EditInPlace>),
    TileToggleEdit => Shortcut::new(Scope::Tile, Local(AppText::ToggleEditing), &["secondary-e"], unit::<ToggleEditInPlace>),
    TileStopEditing => Shortcut::new(Scope::Tile, Local(AppText::DoneEditing), &["escape"], unit::<StopEditing>),
    TileOpenMain => Shortcut::new(Scope::Tile, Local(AppText::OpenInMainWindow), &["secondary-enter"], unit::<OpenInMainWindow>),
    TileShade => Shortcut::new(Scope::Tile, Local(AppText::ToggleTileShade), &["secondary-shift-s"], unit::<ToggleTileShade>),
    TileOnTop => Shortcut::new(Scope::Tile, Core(TextKey::AlwaysOnTop), &["secondary-shift-p"], unit::<ToggleAlwaysOnTop>),
    TileDesktop => Shortcut::new(Scope::Tile, Local(AppText::PinToDesktop), &["secondary-shift-d"], unit::<TogglePinToDesktop>),
    TileMoreOpaque => Shortcut::new(Scope::Tile, Local(AppText::IncreaseOpacity), &["secondary-alt-="], unit::<IncreaseTileOpacity>),
    TileLessOpaque => Shortcut::new(Scope::Tile, Local(AppText::DecreaseOpacity), &["secondary-alt--"], unit::<DecreaseTileOpacity>),
    TileMarkdown => Shortcut::new(Scope::Tile, Core(TextKey::TileRenderMarkdown), &["secondary-shift-m"], unit::<ToggleTileMarkdown>),
    TileCopy => Shortcut::new(Scope::Tile, Core(TextKey::CopyMarkdown), &["secondary-shift-c"], unit::<CopyMarkdown>),
    TileLink => Shortcut::new(Scope::Tile, Local(AppText::LinkToNote), &["secondary-l"], unit::<LinkToNote>),
    TileColor => Shortcut::new(Scope::Tile, Local(AppText::NoteColorSeries), COLOR_KEYS, set_color).series(),
    TileDelete => Shortcut::new(Scope::Tile, Core(TextKey::DeleteNote), &["secondary-shift-backspace"], unit::<DeleteActiveNote>),
    TileClose => Shortcut::new(Scope::Tile, Core(TextKey::CloseTile), &["secondary-w"], unit::<CloseWindow>),

    // Quick notes.
    QuickNoteClose => Shortcut::new(Scope::QuickNote, Local(AppText::SaveAndClose), &["secondary-enter", "secondary-w", "escape"], unit::<CloseWindow>),
    QuickNoteTile => Shortcut::new(Scope::QuickNote, Core(TextKey::PinAsTile), &["secondary-shift-t"], unit::<OpenAsTile>),
    QuickNoteOpenMain => Shortcut::new(Scope::QuickNote, Local(AppText::OpenInMainWindow), &["secondary-shift-o"], unit::<OpenInMainWindow>),
    QuickNoteCopy => Shortcut::new(Scope::QuickNote, Core(TextKey::CopyMarkdown), &["secondary-shift-c"], unit::<CopyMarkdown>),
    QuickNoteColor => Shortcut::new(Scope::QuickNote, Local(AppText::NoteColorSeries), COLOR_KEYS, set_color).series(),

    // Markdown editor, wherever it is hosted.
    EditorSave => Shortcut::new(Scope::Editor, Local(AppText::Save), &["secondary-s"], unit::<SaveNote>),
    Bold => Shortcut::new(Scope::Editor, Core(TextKey::FormatBold), &["secondary-b"], |_| Box::new(ApplyFormat(FormatAction::Bold))),
    Italic => Shortcut::new(Scope::Editor, Core(TextKey::FormatItalic), &["secondary-i"], |_| Box::new(ApplyFormat(FormatAction::Italic))),
    Strikethrough => Shortcut::new(Scope::Editor, Core(TextKey::FormatStrikethrough), &["secondary-shift-x"], |_| Box::new(ApplyFormat(FormatAction::Strikethrough))),
    InlineCode => Shortcut::new(Scope::Editor, Core(TextKey::FormatInlineCode), &["ctrl-`"], |_| Box::new(ApplyFormat(FormatAction::InlineCode))),
    Link => Shortcut::new(Scope::Editor, Core(TextKey::FormatLink), &["secondary-k"], |_| Box::new(ApplyFormat(FormatAction::Link))),
    Heading => Shortcut::new(Scope::Editor, Core(TextKey::FormatHeading), &["secondary-shift-h"], |_| Box::new(ApplyFormat(FormatAction::Heading(2)))),
    BulletList => Shortcut::new(Scope::Editor, Core(TextKey::FormatBulletList), &["secondary-*"], |_| Box::new(ApplyFormat(FormatAction::BulletList))),
    OrderedList => Shortcut::new(Scope::Editor, Core(TextKey::FormatOrderedList), &["secondary-&"], |_| Box::new(ApplyFormat(FormatAction::OrderedList))),
    TaskList => Shortcut::new(Scope::Editor, Core(TextKey::FormatTaskList), &["secondary-shift-l"], |_| Box::new(ApplyFormat(FormatAction::TaskList))),
    Blockquote => Shortcut::new(Scope::Editor, Core(TextKey::FormatBlockquote), &["secondary->"], |_| Box::new(ApplyFormat(FormatAction::Blockquote))),
    CodeBlock => Shortcut::new(Scope::Editor, Core(TextKey::FormatCodeBlock), &["secondary-shift-k"], |_| Box::new(ApplyFormat(FormatAction::CodeBlock))),
    InsertImage => Shortcut::new(Scope::Editor, Local(AppText::InsertImage), &["secondary-shift-i"], unit::<InsertImage>),
    PasteImage => Shortcut::new(Scope::Editor, Local(AppText::PasteImage), &["secondary-shift-v"], unit::<PasteImage>),
}

impl ShortcutId {
    pub fn shortcut(self) -> &'static Shortcut {
        &SHORTCUTS[self as usize]
    }

    /// `label (key)` for a tooltip, the key in the host OS's notation.
    pub fn hint(self, label: &str, cx: &App) -> SharedString {
        keycaps::with_shortcut(label, self.shortcut().keys[0], keycaps::host_os(cx)).into()
    }
}

/// `label (key)` for the color at `index` of the palette, like
/// [`ShortcutId::hint`], or just the label if it has no key. The keys are the
/// same in every window that shows a note, and color that note.
pub fn color_hint(index: usize, label: &str, cx: &App) -> SharedString {
    match COLOR_KEYS.get(index) {
        Some(keys) => keycaps::with_shortcut(label, keys, keycaps::host_os(cx)).into(),
        None => label.to_owned().into(),
    }
}

/// Registers every row of [`SHORTCUTS`] with the application.
///
/// GPUI 0.3's `KeyBinding::new` only accepts explicit modifiers and panics on
/// `secondary-`; `KeyBinding::load` resolves the alias for the host OS.
pub fn register_keybindings(cx: &mut App) {
    let mut bindings = Vec::new();
    for shortcut in SHORTCUTS {
        let context = shortcut.scope.context();
        let predicate = match context.map(KeyBindingContextPredicate::parse) {
            None => None,
            Some(Ok(predicate)) => Some(Rc::new(predicate)),
            Some(Err(error)) => {
                tracing::error!(?context, %error, "invalid key context");
                continue;
            }
        };
        for (index, keys) in shortcut.keys.iter().enumerate() {
            let action = shortcut.action(index);
            match KeyBinding::load(keys, action, predicate.clone(), false, None, cx) {
                Ok(binding) => bindings.push(binding),
                Err(error) => tracing::error!(keys, ?error, "invalid key binding"),
            }
        }
    }
    cx.bind_keys(bindings);
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use gpui_kit::{Keystroke, Modifiers, OperatingSystem};

    use super::*;

    const DESKTOP_OSES: [OperatingSystem; 3] = [
        OperatingSystem::Windows,
        OperatingSystem::Mac,
        OperatingSystem::Linux,
    ];

    /// What a keystroke matches: GPUI compares modifiers and key exactly.
    type Chord = (Modifiers, String);

    fn chord(keys: &str, os: OperatingSystem) -> Chord {
        let keystroke =
            Keystroke::parse_with_os(keys, os).unwrap_or_else(|_| panic!("{keys} on {os:?}"));
        (keystroke.modifiers, keystroke.key)
    }

    /// Every binding resolved for `os`: (scope, chord, action name, source).
    fn bindings(os: OperatingSystem) -> Vec<(Scope, Chord, &'static str, &'static str)> {
        SHORTCUTS
            .iter()
            .flat_map(|shortcut| {
                shortcut.keys.iter().enumerate().map(move |(index, keys)| {
                    (
                        shortcut.scope,
                        chord(keys, os),
                        shortcut.action(index).name(),
                        *keys,
                    )
                })
            })
            .collect()
    }

    // Keys gpui-component binds in the `Input` context (gpui-base 1.0,
    // `input/base/state.rs`). `Input` sits below every Floret context, so a
    // Floret binding on one of these never fires while a text field has
    // focus, and an app-wide one (no context, hence deepest) would break it.
    const INPUT_KEYS: &[&str] = &[
        "backspace",
        "shift-backspace",
        "delete",
        "shift-delete",
        "enter",
        "shift-enter",
        "secondary-enter",
        "escape",
        "up",
        "down",
        "left",
        "right",
        "pageup",
        "pagedown",
        "tab",
        "shift-tab",
        "shift-left",
        "shift-right",
        "shift-up",
        "shift-down",
        "home",
        "end",
        "shift-home",
        "shift-end",
    ];
    const INPUT_KEYS_MAC: &[&str] = &[
        "ctrl-h",
        "ctrl-backspace",
        "cmd-backspace",
        "ctrl-k",
        "cmd-delete",
        "alt-backspace",
        "alt-delete",
        "ctrl-b",
        "ctrl-f",
        "cmd-]",
        "cmd-[",
        "cmd-alt-up",
        "cmd-alt-down",
        "ctrl-shift-a",
        "ctrl-shift-e",
        "shift-cmd-left",
        "shift-cmd-right",
        "alt-shift-left",
        "alt-shift-right",
        "ctrl-cmd-space",
        "cmd-a",
        "cmd-c",
        "cmd-x",
        "cmd-v",
        "ctrl-a",
        "cmd-left",
        "ctrl-e",
        "cmd-right",
        "cmd-z",
        "cmd-shift-z",
        "cmd-up",
        "cmd-down",
        "alt-left",
        "alt-right",
        "cmd-shift-up",
        "cmd-shift-down",
        "cmd-.",
        "cmd-f",
        "cmd-shift-f",
    ];
    const INPUT_KEYS_NOT_MAC: &[&str] = &[
        "ctrl-backspace",
        "ctrl-delete",
        "ctrl-]",
        "ctrl-[",
        "ctrl-home",
        "ctrl-end",
        "ctrl-shift-home",
        "ctrl-shift-end",
        "ctrl-shift-left",
        "ctrl-shift-right",
        "ctrl-a",
        "ctrl-c",
        "ctrl-x",
        "ctrl-v",
        "ctrl-left",
        "ctrl-right",
        "ctrl-z",
        "ctrl-y",
        "ctrl-.",
        "ctrl-f",
        "ctrl-h",
    ];
    const INPUT_KEYS_WINDOWS: &[&str] = &[
        "shift-alt-left",
        "shift-alt-right",
        "ctrl-alt-up",
        "ctrl-alt-down",
    ];
    const INPUT_KEYS_LINUX: &[&str] = &[
        "alt-shift-left",
        "alt-shift-right",
        "shift-alt-up",
        "shift-alt-down",
    ];

    fn input_chords(os: OperatingSystem) -> Vec<Chord> {
        let per_os: &[&[&str]] = match os {
            OperatingSystem::Mac => &[INPUT_KEYS, INPUT_KEYS_MAC],
            OperatingSystem::Windows => &[INPUT_KEYS, INPUT_KEYS_NOT_MAC, INPUT_KEYS_WINDOWS],
            _ => &[INPUT_KEYS, INPUT_KEYS_NOT_MAC, INPUT_KEYS_LINUX],
        };
        per_os
            .iter()
            .flat_map(|keys| keys.iter())
            .map(|keys| chord(keys, os))
            .collect()
    }

    #[test]
    fn every_binding_is_one_keystroke_that_parses_on_every_desktop_os() {
        for shortcut in SHORTCUTS {
            assert!(!shortcut.keys.is_empty());
            for keys in shortcut.keys {
                assert_eq!(keys.split_whitespace().count(), 1, "{keys}");
                for os in DESKTOP_OSES {
                    chord(keys, os);
                }
            }
            if let Some(context) = shortcut.scope.context() {
                assert!(
                    KeyBindingContextPredicate::parse(context).is_ok(),
                    "{context}"
                );
            }
        }
    }

    #[test]
    fn keys_are_unique_within_each_context() {
        for os in DESKTOP_OSES {
            let mut seen = HashMap::new();
            for (scope, chord, _, keys) in bindings(os) {
                if let Some(previous) = seen.insert((scope, chord), keys) {
                    panic!("{keys} and {previous} collide in {scope:?} on {os:?}");
                }
            }
        }
    }

    #[test]
    fn app_wide_keys_are_not_reused_in_any_context() {
        // Context-free bindings outrank every context in GPUI, so a reused
        // key would silently shadow the context binding.
        for os in DESKTOP_OSES {
            let all = bindings(os);
            for (_, app_chord, _, app_keys) in all.iter().filter(|b| b.0 == Scope::App) {
                for (scope, chord, _, keys) in all.iter().filter(|b| b.0 != Scope::App) {
                    assert!(
                        chord != app_chord,
                        "app-wide {app_keys} shadows {keys} in {scope:?} on {os:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn tile_view_keys_do_not_overlap_tile_keys() {
        // Both contexts sit on the same element; an overlap would be decided
        // by registration order alone.
        for os in DESKTOP_OSES {
            let all = bindings(os);
            for (_, view_chord, _, view_keys) in all.iter().filter(|b| b.0 == Scope::TileView) {
                for (_, chord, _, keys) in all.iter().filter(|b| b.0 == Scope::Tile) {
                    assert!(chord != view_chord, "{view_keys} vs {keys} on {os:?}");
                }
            }
        }
    }

    #[test]
    fn host_keys_do_not_conflict_with_the_editor_they_host() {
        // The editor sits inside the main window, tiles and quick notes; a
        // shared key must mean the same action in both.
        for os in DESKTOP_OSES {
            let all = bindings(os);
            let editor: HashMap<&Chord, &str> = all
                .iter()
                .filter(|b| b.0 == Scope::Editor)
                .map(|(_, chord, action, _)| (chord, *action))
                .collect();
            for (scope, chord, action, keys) in all.iter().filter(|b| {
                matches!(
                    b.0,
                    Scope::Main | Scope::Tile | Scope::TileView | Scope::QuickNote
                )
            }) {
                if let Some(editor_action) = editor.get(chord) {
                    assert_eq!(
                        action, editor_action,
                        "{keys} in {scope:?} on {os:?} is shadowed by the editor"
                    );
                }
            }
        }
    }

    #[test]
    fn text_input_keys_keep_working() {
        // Keys `Input` hands on to its parents may be reused on purpose.
        const PROPAGATED_BY_INPUT: [&str; 2] = ["escape", "secondary-enter"];
        for os in DESKTOP_OSES {
            let input = input_chords(os);
            for (scope, chord, _, keys) in bindings(os) {
                // A tile in view mode has no text field to break.
                let exempt = scope == Scope::TileView
                    || (scope != Scope::App && PROPAGATED_BY_INPUT.contains(&keys))
                    // Find-in-note while typing, the sidebar search otherwise.
                    || (scope == Scope::Main && keys == "secondary-f");
                if !exempt {
                    assert!(
                        !input.contains(&chord),
                        "{keys} in {scope:?} collides with text input on {os:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn series_bind_one_distinct_action_per_key() {
        for shortcut in SHORTCUTS.iter().filter(|s| s.series) {
            let actions: Vec<_> = (0..shortcut.keys.len())
                .map(|i| shortcut.action(i))
                .collect();
            for (i, a) in actions.iter().enumerate() {
                for b in &actions[i + 1..] {
                    assert!(!a.partial_eq(b.as_ref()), "{a:?}");
                }
            }
        }
        assert!(
            set_color(0).partial_eq(&SetNoteColor(NoteColor::PRESETS[0])),
            "colors follow the palette order"
        );
    }

    #[test]
    fn ids_index_their_rows_and_groups_are_populated() {
        assert_eq!(ShortcutId::ALL.len(), SHORTCUTS.len());
        assert_eq!(ShortcutId::TileClose.shortcut().scope, Scope::Tile);
        assert_eq!(ShortcutId::Bold.shortcut().scope, Scope::Editor);
        for group in ShortcutGroup::ALL {
            assert!(
                SHORTCUTS
                    .iter()
                    .any(|s| s.listed && s.scope.group() == group),
                "{group:?}"
            );
        }
    }

    #[test]
    fn zoom_works_from_every_window() {
        let app_wide = |name: &str| {
            SHORTCUTS
                .iter()
                .filter(|shortcut| shortcut.scope == Scope::App)
                .flat_map(|shortcut| {
                    shortcut
                        .keys
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| shortcut.action(*index).name() == name)
                        .map(|(_, keys)| *keys)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(app_wide("floret::ZoomIn"), ["secondary-=", "secondary-+"]);
        assert_eq!(app_wide("floret::ZoomOut"), ["secondary--"]);
        assert_eq!(app_wide("floret::ZoomReset"), ["secondary-0"]);
    }

    #[test]
    fn bound_actions_live_in_the_floret_namespace() {
        for shortcut in SHORTCUTS {
            for index in 0..shortcut.keys.len() {
                let name = shortcut.action(index).name();
                assert!(name.starts_with("floret::"), "{name}");
            }
        }
    }
}
