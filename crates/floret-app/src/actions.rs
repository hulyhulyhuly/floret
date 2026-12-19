//! Application actions and their default key bindings.
//!
//! Bindings use GPUI's `secondary-` modifier (⌘ on macOS, Ctrl elsewhere) so
//! one table serves every platform. They are scoped by key context:
//!
//! - no context: app-wide commands that make sense from any Floret window
//!   (handled by the global fallbacks in [`crate::commands`]);
//! - [`MAIN_CONTEXT`]: commands about the main window's active note;
//! - [`EDITOR_CONTEXT`]: commands handled by a [`crate::views::editor::NoteEditorPane`]
//!   wherever it is hosted (main window, quick-note windows).
//!
//! The editor's own `Input` context sits deeper than both, so its bindings
//! (e.g. `secondary-f` for find-in-note) win while it has focus.

use std::rc::Rc;

use gpui_kit::{Action, App, KeyBinding, KeyBindingContextPredicate};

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
        /// Open (or close) the active note as a desktop tile.
        OpenAsTile,
        /// Move the active note to the OS trash.
        DeleteActiveNote,
        ImportMarkdown,
        ExportMarkdown,
        /// Insert the image on the clipboard into the note being edited.
        PasteImage,
        OpenSettings,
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
    ]
);

/// Key context of the main window's root element.
pub const MAIN_CONTEXT: &str = "FloretMain";
/// Key context of every note editor pane.
pub const EDITOR_CONTEXT: &str = "FloretEditor";

/// One default binding: keystrokes (with GPUI's `secondary-` alias), the
/// action and the key context it applies in.
pub struct BindingSpec {
    pub keys: &'static str,
    pub action: Box<dyn Action>,
    pub context: Option<&'static str>,
}

fn spec(keys: &'static str, action: impl Action, context: Option<&'static str>) -> BindingSpec {
    BindingSpec {
        keys,
        action: Box::new(action),
        context,
    }
}

/// Floret's default key bindings.
pub fn binding_specs() -> Vec<BindingSpec> {
    let main = Some(MAIN_CONTEXT);
    let editor = Some(EDITOR_CONTEXT);
    vec![
        // App-wide.
        spec("secondary-n", NewNote, None),
        spec("secondary-shift-n", QuickNote, None),
        spec("secondary-,", OpenSettings, None),
        spec("secondary-q", Quit, None),
        spec("f1", OpenAbout, None),
        // `=` shares its key with `+`, so both zoom in, with or without
        // Shift (as in browsers and Zed).
        spec("secondary-=", ZoomIn, None),
        spec("secondary-+", ZoomIn, None),
        spec("secondary--", ZoomOut, None),
        spec("secondary-0", ZoomReset, None),
        // Editor panes, wherever they are hosted.
        spec("secondary-s", SaveNote, editor),
        spec("secondary-shift-v", PasteImage, editor),
        // Main window.
        spec("secondary-s", SaveNote, main),
        spec("secondary-1", SetEditMode, main),
        spec("secondary-2", SetSplitMode, main),
        spec("secondary-3", SetPreviewMode, main),
        spec("secondary-p", TogglePinNote, main),
        spec("secondary-shift-t", OpenAsTile, main),
        spec("secondary-shift-backspace", DeleteActiveNote, main),
        spec("secondary-o", ImportMarkdown, main),
        spec("secondary-e", ExportMarkdown, main),
        spec("secondary-f", FocusSearch, main),
    ]
}

/// Registers [`binding_specs`] with the application.
///
/// GPUI 0.3's `KeyBinding::new` only accepts explicit modifiers and panics on
/// `secondary-`; `KeyBinding::load` resolves the alias for the host OS.
pub fn register_keybindings(cx: &mut App) {
    let bindings: Vec<KeyBinding> = binding_specs()
        .into_iter()
        .filter_map(|spec| {
            let predicate = match spec.context.map(KeyBindingContextPredicate::parse) {
                None => None,
                Some(Ok(predicate)) => Some(Rc::new(predicate)),
                Some(Err(error)) => {
                    tracing::error!(context = ?spec.context, %error, "invalid key context");
                    return None;
                }
            };
            KeyBinding::load(spec.keys, spec.action, predicate, false, None, cx)
                .inspect_err(|error| {
                    tracing::error!(keys = spec.keys, ?error, "invalid key binding");
                })
                .ok()
        })
        .collect();
    cx.bind_keys(bindings);
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui_kit::{Keystroke, OperatingSystem};

    use super::*;

    #[test]
    fn every_binding_parses_on_every_desktop_os() {
        for spec in binding_specs() {
            for os in [
                OperatingSystem::Windows,
                OperatingSystem::Mac,
                OperatingSystem::Linux,
            ] {
                for part in spec.keys.split_whitespace() {
                    assert!(
                        Keystroke::parse_with_os(part, os).is_ok(),
                        "{} on {os:?}",
                        spec.keys
                    );
                }
            }
            if let Some(context) = spec.context {
                assert!(
                    KeyBindingContextPredicate::parse(context).is_ok(),
                    "{context}"
                );
            }
        }
    }

    #[test]
    fn bindings_are_unique_per_context() {
        let mut seen = HashSet::new();
        for spec in binding_specs() {
            assert!(
                seen.insert((spec.keys, spec.context)),
                "{} is bound twice in {:?}",
                spec.keys,
                spec.context
            );
        }
    }

    #[test]
    fn zoom_works_from_every_window() {
        let app_wide = |name: &str| {
            binding_specs()
                .into_iter()
                .filter(|spec| spec.context.is_none() && spec.action.name() == name)
                .map(|spec| spec.keys)
                .collect::<Vec<_>>()
        };
        assert_eq!(app_wide("floret::ZoomIn"), ["secondary-=", "secondary-+"]);
        assert_eq!(app_wide("floret::ZoomOut"), ["secondary--"]);
        assert_eq!(app_wide("floret::ZoomReset"), ["secondary-0"]);
    }

    #[test]
    fn bound_actions_live_in_the_floret_namespace() {
        for spec in binding_specs() {
            let name = spec.action.name();
            assert!(name.starts_with("floret::"), "{name}");
        }
    }
}
