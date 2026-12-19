//! Editing global shortcuts in Settings.
//!
//! [`ShortcutEditor`] shows one action's shortcut and records a new one from
//! the next key combination pressed. A recorded combination is checked
//! against Floret's other shortcuts, then registered with the OS before it
//! is saved: if registration fails (another app owns it), the working
//! shortcut stays and the error shows inline.

use floret_core::config::HotkeyConfig;
use floret_core::i18n::TextKey;
use floret_platform::hotkey::{HotkeyAction, parse_accelerator};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyDownEvent,
    Modifiers, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div,
};

use crate::assets::Lucide;
use crate::platform_runtime::{
    configured_hotkey, configured_hotkey_mut, rebind_hotkey, resume_hotkeys, suspend_hotkeys,
};
use crate::state::FloretAppGlobal;
use crate::text::{AppText, tr, tr_app, tr_app_fmt};
use crate::theme::ui_rems;

/// Why a pressed combination cannot become a global shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordError {
    /// Plain keys (or Shift+key) would swallow normal typing system-wide.
    NeedsModifier,
    /// The key has no `global-hotkey` name.
    UnsupportedKey,
}

/// The `global-hotkey` accelerator (`Ctrl+Alt+N`) for a key combination as
/// GPUI reports it. Function keys may stand alone; anything else needs Ctrl,
/// Alt or the platform key (Cmd/Win/Super).
pub fn accelerator_for(modifiers: &Modifiers, key: &str) -> Result<String, RecordError> {
    let key_token = key_token(key).ok_or(RecordError::UnsupportedKey)?;
    if !(modifiers.control || modifiers.alt || modifiers.platform || is_function_key(key)) {
        return Err(RecordError::NeedsModifier);
    }
    let mut parts: Vec<&str> = Vec::with_capacity(5);
    if modifiers.control {
        parts.push("Ctrl");
    }
    if modifiers.alt {
        parts.push("Alt");
    }
    if modifiers.shift {
        parts.push("Shift");
    }
    if modifiers.platform {
        parts.push(if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Super"
        });
    }
    parts.push(&key_token);
    Ok(parts.join("+"))
}

/// GPUI key name (lowercase, e.g. `a`, `f5`, `pageup`, `-`) to the token
/// `global-hotkey` parses.
fn key_token(key: &str) -> Option<String> {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphanumeric() {
            return Some(c.to_ascii_uppercase().to_string());
        }
        let name = match c {
            '-' => "Minus",
            '=' => "Equal",
            ',' => "Comma",
            '.' => "Period",
            '/' => "Slash",
            ';' => "Semicolon",
            '\'' => "Quote",
            '[' => "BracketLeft",
            ']' => "BracketRight",
            '\\' => "Backslash",
            '`' => "Backquote",
            _ => return None,
        };
        return Some(name.to_owned());
    }
    if is_function_key(key) {
        return Some(key.to_ascii_uppercase());
    }
    let name = match key {
        "space" => "Space",
        "enter" => "Enter",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "escape" => "Escape",
        _ => return None,
    };
    Some(name.to_owned())
}

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number))
}

/// The other action already using `accelerator`, compared as parsed
/// shortcuts (`CmdOrCtrl+Alt+N` equals `Ctrl+Alt+N` off macOS).
pub fn conflicting_action(
    config: &HotkeyConfig,
    action: HotkeyAction,
    accelerator: &str,
) -> Option<HotkeyAction> {
    let wanted = parse_accelerator(accelerator).ok()?;
    HotkeyAction::ALL.into_iter().find(|other| {
        *other != action
            && configured_hotkey(config, *other)
                .and_then(|existing| parse_accelerator(existing).ok())
                .is_some_and(|existing| existing == wanted)
    })
}

/// Accelerator parts as shown on key caps: `CmdOrCtrl` becomes the key the
/// platform uses, `Super` the Windows key's name.
pub fn display_keys(accelerator: &str) -> Vec<SharedString> {
    accelerator
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            let shown = match part.to_ascii_uppercase().as_str() {
                "CMDORCTRL" | "CMDORCONTROL" | "COMMANDORCONTROL" | "COMMANDORCTRL" => {
                    if cfg!(target_os = "macos") {
                        "Cmd"
                    } else {
                        "Ctrl"
                    }
                }
                "SUPER" | "META" | "CMD" | "COMMAND" if cfg!(target_os = "windows") => "Win",
                "CONTROL" => "Ctrl",
                "OPTION" => "Alt",
                _ => part,
            };
            SharedString::from(shown.to_owned())
        })
        .collect()
}

pub fn action_label(action: HotkeyAction) -> TextKey {
    match action {
        HotkeyAction::NewNote => TextKey::ShortcutNewNote,
        HotkeyAction::ToggleNotes => TextKey::ShortcutToggleNotes,
        HotkeyAction::ToggleMain => TextKey::ShortcutToggleMain,
    }
}

/// One shortcut row: key caps, record, disable and reset.
pub struct ShortcutEditor {
    action: HotkeyAction,
    recording: bool,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for ShortcutEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ShortcutEditor {
    pub fn new(action: HotkeyAction, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let subscriptions = vec![
            // Clicking elsewhere cancels a recording.
            cx.on_blur(&focus_handle, window, |this, _, cx| this.stop_recording(cx)),
            // So does closing Settings mid-recording.
            cx.on_release(|this, cx| {
                if this.recording {
                    resume_hotkeys(cx);
                }
            }),
        ];
        Self {
            action,
            recording: false,
            error: None,
            focus_handle,
            _subscriptions: subscriptions,
        }
    }

    fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.recording {
            // Floret's own shortcuts would fire instead of being recorded.
            suspend_hotkeys(cx);
            self.recording = true;
        }
        self.error = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording {
            self.recording = false;
            resume_hotkeys(cx);
            cx.notify();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.recording {
            return;
        }
        // While recording, keys belong to the recorder, not to app bindings.
        cx.stop_propagation();
        let keystroke = &event.keystroke;
        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            self.stop_recording(cx);
            return;
        }
        match accelerator_for(&keystroke.modifiers, &keystroke.key) {
            Ok(accelerator) => self.apply(Some(accelerator), cx),
            Err(error) => {
                let key = match error {
                    RecordError::NeedsModifier => AppText::ShortcutNeedsModifier,
                    RecordError::UnsupportedKey => AppText::ShortcutUnsupportedKey,
                };
                self.error = Some(tr_app(cx, key).into());
                cx.notify();
            }
        }
    }

    /// Registers `accelerator` (`None` disables the shortcut), then saves it.
    fn apply(&mut self, accelerator: Option<String>, cx: &mut Context<Self>) {
        // Restores the configured shortcuts, so the rebind below replaces a
        // registered one transactionally.
        self.stop_recording(cx);
        cx.notify();
        let state = FloretAppGlobal::state(cx);
        let mut config = state.read(cx).config().clone();
        if configured_hotkey(&config.hotkeys, self.action) == accelerator.as_deref() {
            self.error = None;
            return;
        }
        if let Some(accelerator) = &accelerator
            && let Some(other) = conflicting_action(&config.hotkeys, self.action, accelerator)
        {
            let other = tr(cx, action_label(other));
            self.error = Some(tr_app_fmt(cx, AppText::ShortcutInUse, &[("action", &other)]).into());
            return;
        }
        // Register first: a combination the OS refuses leaves the working
        // shortcut in place and nothing is saved.
        if let Err(error) = rebind_hotkey(self.action, accelerator.as_deref(), cx) {
            self.error =
                Some(tr_app_fmt(cx, AppText::ShortcutRejected, &[("error", &error)]).into());
            return;
        }
        let previous = std::mem::replace(
            configured_hotkey_mut(&mut config.hotkeys, self.action),
            accelerator,
        );
        let message = tr_app(cx, AppText::ShortcutSaved);
        let saved = state.update(cx, |state, cx| {
            let saved = state.save_config(&config, cx);
            if saved {
                state.toast(message, false, cx);
            }
            saved
        });
        if !saved {
            // The failure was toasted; keep the OS in step with the file.
            if let Err(error) = rebind_hotkey(self.action, previous.as_deref(), cx) {
                tracing::warn!(%error, "failed to restore the previous shortcut");
            }
        }
        self.error = None;
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        let default = configured_hotkey(&HotkeyConfig::default(), self.action).map(str::to_owned);
        self.apply(default, cx);
    }
}

impl Render for ShortcutEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let config = FloretAppGlobal::state(cx).read(cx).config().clone();
        let current = configured_hotkey(&config.hotkeys, self.action).map(str::to_owned);
        let default = configured_hotkey(&HotkeyConfig::default(), self.action).map(str::to_owned);
        let focused = self.focus_handle.is_focused(window);

        let key_cap = |label: SharedString| {
            div()
                .flex_none()
                .px_1p5()
                .rounded(ui_rems(4.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary)
                .text_xs()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(label)
        };
        let shown = if self.recording {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(tr(cx, TextKey::ShortcutRecordHint))
                .into_any_element()
        } else if let Some(accelerator) = &current {
            h_flex()
                .gap_0p5()
                .children(display_keys(accelerator).into_iter().map(key_cap))
                .into_any_element()
        } else {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(tr(cx, TextKey::ShortcutDisabled))
                .into_any_element()
        };

        v_flex()
            .items_end()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        h_flex()
                            .id(("shortcut-recorder", self.action as usize))
                            .track_focus(&self.focus_handle)
                            .capture_key_down(cx.listener(Self::on_key_down))
                            .min_w(ui_rems(160.))
                            .h(ui_rems(26.))
                            .px_2()
                            .gap_1()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius)
                            .border_1()
                            .border_color(if self.recording && focused {
                                theme.ring
                            } else {
                                theme.input
                            })
                            .cursor_pointer()
                            .child(shown)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_recording(window, cx);
                            })),
                    )
                    .child(
                        Button::new(("shortcut-record", self.action as usize))
                            .icon(Lucide::Keyboard)
                            .ghost()
                            .xsmall()
                            .tooltip(tr_app(cx, AppText::ShortcutRecord))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_recording(window, cx);
                            })),
                    )
                    .child(
                        Button::new(("shortcut-clear", self.action as usize))
                            .icon(Lucide::Eraser)
                            .ghost()
                            .xsmall()
                            .disabled(current.is_none())
                            .tooltip(tr_app(cx, AppText::ShortcutClear))
                            .on_click(cx.listener(|this, _, _, cx| this.apply(None, cx))),
                    )
                    .child(
                        Button::new(("shortcut-reset", self.action as usize))
                            .icon(Lucide::RotateCcw)
                            .ghost()
                            .xsmall()
                            .disabled(current == default)
                            .tooltip(tr(cx, TextKey::ResetToDefault))
                            .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
                    ),
            )
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .max_w(ui_rems(300.))
                        .text_xs()
                        .text_color(theme.danger)
                        .child(error),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mods(control: bool, alt: bool, shift: bool, platform: bool) -> Modifiers {
        Modifiers {
            control,
            alt,
            shift,
            platform,
            function: false,
        }
    }

    #[test]
    fn combinations_become_parseable_accelerators() {
        let cases = [
            (mods(true, true, false, false), "n", "Ctrl+Alt+N"),
            (mods(true, false, true, false), "5", "Ctrl+Shift+5"),
            (mods(false, true, false, false), "space", "Alt+Space"),
            (mods(true, false, false, false), "-", "Ctrl+Minus"),
            (mods(true, true, false, false), "pageup", "Ctrl+Alt+PageUp"),
            (mods(false, false, false, false), "f9", "F9"),
            (mods(false, false, true, false), "f12", "Shift+F12"),
        ];
        for (modifiers, key, expected) in cases {
            let accelerator = accelerator_for(&modifiers, key).expect(expected);
            assert_eq!(accelerator, expected);
            parse_accelerator(&accelerator).expect("global-hotkey accepts it");
        }
        let platform = accelerator_for(&mods(false, false, false, true), "k").expect("platform");
        parse_accelerator(&platform).expect("platform key parses");
    }

    #[test]
    fn typing_keys_need_a_modifier() {
        assert_eq!(
            accelerator_for(&mods(false, false, false, false), "a"),
            Err(RecordError::NeedsModifier)
        );
        assert_eq!(
            accelerator_for(&mods(false, false, true, false), "a"),
            Err(RecordError::NeedsModifier)
        );
        assert_eq!(
            accelerator_for(&mods(true, false, false, false), "§"),
            Err(RecordError::UnsupportedKey)
        );
        assert_eq!(
            accelerator_for(&mods(true, false, false, false), "f25"),
            Err(RecordError::UnsupportedKey)
        );
    }

    #[test]
    fn conflicts_compare_parsed_shortcuts() {
        let config = HotkeyConfig {
            new_note: Some("CmdOrCtrl+Alt+N".to_owned()),
            toggle_notes: Some("CmdOrCtrl+Alt+H".to_owned()),
            toggle_main: None,
        };
        let same_as_new_note = if cfg!(target_os = "macos") {
            "Cmd+Alt+N"
        } else {
            "Ctrl+Alt+N"
        };
        assert_eq!(
            conflicting_action(&config, HotkeyAction::ToggleMain, same_as_new_note),
            Some(HotkeyAction::NewNote)
        );
        // An action never conflicts with itself.
        assert_eq!(
            conflicting_action(&config, HotkeyAction::NewNote, same_as_new_note),
            None
        );
        assert_eq!(
            conflicting_action(&config, HotkeyAction::ToggleMain, "Ctrl+Alt+M"),
            None
        );
    }

    #[test]
    fn key_caps_use_platform_names() {
        let keys = display_keys("CmdOrCtrl+Shift+N");
        let expected_primary = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        assert_eq!(
            keys,
            vec![
                SharedString::from(expected_primary),
                "Shift".into(),
                "N".into()
            ]
        );
        assert!(display_keys(" + ").is_empty());
    }
}
