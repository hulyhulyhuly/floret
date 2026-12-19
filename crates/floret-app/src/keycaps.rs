//! Platform-aware names for key bindings ("key caps").
//!
//! Bindings are written in GPUI's syntax (`secondary-shift-t`). This module
//! turns them into what people see on their keyboard and in other apps:
//! `⇧⌘T` on macOS, `Ctrl+Shift+T` elsewhere. It is pure, taking the OS as a
//! parameter, so every platform's notation is tested on any host.

use std::borrow::Cow;

use gpui_kit::{App, Keystroke, OperatingSystem};

/// The OS whose conventions bindings follow; `KeyBinding::load` resolves
/// `secondary-` with the same value.
pub fn host_os(cx: &App) -> OperatingSystem {
    cx.platform_info().os
}

fn is_apple(os: OperatingSystem) -> bool {
    matches!(os, OperatingSystem::Mac | OperatingSystem::Ios)
}

/// The caps of one keystroke: modifiers in the platform's customary order
/// (⌃⌥⇧⌘ on macOS, Ctrl Alt Shift Win elsewhere), then the key. A keystroke
/// that does not parse is returned verbatim as a single cap.
pub fn key_caps(keystroke: &str, os: OperatingSystem) -> Vec<Cow<'static, str>> {
    let Ok(parsed) = Keystroke::parse_with_os(keystroke, os) else {
        return vec![Cow::Owned(keystroke.to_owned())];
    };
    let mut modifiers = parsed.modifiers;
    let key = match unshifted(&parsed.key) {
        Some(base) => {
            modifiers.shift = true;
            base
        }
        None => parsed.key.as_str(),
    };

    let apple = is_apple(os);
    let platform_name = match os {
        OperatingSystem::Mac | OperatingSystem::Ios => "⌘",
        OperatingSystem::Windows => "Win",
        _ => "Super",
    };
    let names = if apple {
        [
            (modifiers.control, "⌃"),
            (modifiers.alt, "⌥"),
            (modifiers.shift, "⇧"),
            (modifiers.platform, platform_name),
            (modifiers.function, "fn"),
        ]
    } else {
        [
            (modifiers.control, "Ctrl"),
            (modifiers.alt, "Alt"),
            (modifiers.shift, "Shift"),
            (modifiers.platform, platform_name),
            (modifiers.function, "Fn"),
        ]
    };
    let mut caps: Vec<Cow<'static, str>> = names
        .into_iter()
        .filter(|(held, _)| *held)
        .map(|(_, name)| Cow::Borrowed(name))
        .collect();
    caps.push(key_name(key, apple));
    caps
}

/// A keystroke as text: `⇧⌘T` on macOS, `Ctrl+Shift+T` elsewhere.
pub fn keystroke_text(keystroke: &str, os: OperatingSystem) -> String {
    let separator = if is_apple(os) { "" } else { "+" };
    key_caps(keystroke, os).join(separator)
}

/// A tooltip naming a command and its shortcut, e.g. `Bold (Ctrl+B)`.
pub fn with_shortcut(label: &str, keystroke: &str, os: OperatingSystem) -> String {
    format!("{label} ({})", keystroke_text(keystroke, os))
}

fn key_name(key: &str, apple: bool) -> Cow<'static, str> {
    let name = match key {
        "enter" if apple => "↩",
        "enter" => "Enter",
        "backspace" if apple => "⌫",
        "backspace" => "Backspace",
        "delete" if apple => "⌦",
        "delete" => "Delete",
        "tab" if apple => "⇥",
        "tab" => "Tab",
        "escape" => "Esc",
        "space" => "Space",
        "up" => "↑",
        "down" => "↓",
        "left" => "←",
        "right" => "→",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PgUp",
        "pagedown" => "PgDn",
        // Letters, digits, symbols and function keys (`f2` → `F2`).
        other => return Cow::Owned(other.to_uppercase()),
    };
    Cow::Borrowed(name)
}

/// The key a shifted symbol sits on, on a US layout.
///
/// Bindings name such symbols directly (`secondary-*`) because that is the
/// only spelling that matches on every OS, but people know the shortcut as
/// the physical keys they press, e.g. Ctrl+Shift+8.
fn unshifted(key: &str) -> Option<&'static str> {
    const SHIFTED: [(&str, &str); 21] = [
        ("~", "`"),
        ("!", "1"),
        ("@", "2"),
        ("#", "3"),
        ("$", "4"),
        ("%", "5"),
        ("^", "6"),
        ("&", "7"),
        ("*", "8"),
        ("(", "9"),
        (")", "0"),
        ("_", "-"),
        ("+", "="),
        ("{", "["),
        ("}", "]"),
        ("|", "\\"),
        (":", ";"),
        ("\"", "'"),
        ("<", ","),
        (">", "."),
        ("?", "/"),
    ];
    SHIFTED
        .iter()
        .find(|(shifted, _)| *shifted == key)
        .map(|(_, base)| *base)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: OperatingSystem = OperatingSystem::Mac;
    const WINDOWS: OperatingSystem = OperatingSystem::Windows;
    const LINUX: OperatingSystem = OperatingSystem::Linux;

    #[test]
    fn mac_uses_symbols_in_apple_order() {
        assert_eq!(key_caps("secondary-shift-t", MAC), ["⇧", "⌘", "T"]);
        assert_eq!(keystroke_text("secondary-shift-t", MAC), "⇧⌘T");
        assert_eq!(keystroke_text("secondary-alt-1", MAC), "⌥⌘1");
        assert_eq!(keystroke_text("ctrl-`", MAC), "⌃`");
        assert_eq!(keystroke_text("secondary-shift-backspace", MAC), "⇧⌘⌫");
        assert_eq!(keystroke_text("secondary-enter", MAC), "⌘↩");
    }

    #[test]
    fn other_platforms_spell_modifiers_out() {
        for os in [WINDOWS, LINUX] {
            assert_eq!(key_caps("secondary-shift-t", os), ["Ctrl", "Shift", "T"]);
            assert_eq!(keystroke_text("secondary-alt-1", os), "Ctrl+Alt+1");
            assert_eq!(keystroke_text("secondary-enter", os), "Ctrl+Enter");
            assert_eq!(
                keystroke_text("secondary-shift-backspace", os),
                "Ctrl+Shift+Backspace"
            );
        }
        assert_eq!(keystroke_text("cmd-k", WINDOWS), "Win+K");
        assert_eq!(keystroke_text("super-k", LINUX), "Super+K");
    }

    #[test]
    fn shifted_symbols_show_the_physical_keys() {
        assert_eq!(keystroke_text("secondary-*", WINDOWS), "Ctrl+Shift+8");
        assert_eq!(keystroke_text("secondary-&", LINUX), "Ctrl+Shift+7");
        assert_eq!(keystroke_text("secondary->", WINDOWS), "Ctrl+Shift+.");
        assert_eq!(keystroke_text("secondary-*", MAC), "⇧⌘8");
    }

    #[test]
    fn punctuation_and_named_keys() {
        assert_eq!(keystroke_text("secondary-alt--", WINDOWS), "Ctrl+Alt+-");
        assert_eq!(keystroke_text("secondary-alt-=", MAC), "⌥⌘=");
        assert_eq!(keystroke_text("secondary-\\", LINUX), "Ctrl+\\");
        assert_eq!(keystroke_text("secondary-/", MAC), "⌘/");
        assert_eq!(keystroke_text("escape", MAC), "Esc");
        assert_eq!(keystroke_text("enter", WINDOWS), "Enter");
        assert_eq!(keystroke_text("f2", LINUX), "F2");
        assert_eq!(keystroke_text("alt-up", WINDOWS), "Alt+↑");
        assert_eq!(keystroke_text("alt-down", MAC), "⌥↓");
    }

    #[test]
    fn unparsable_keystrokes_are_shown_verbatim() {
        assert_eq!(key_caps("ctrl-a-b", WINDOWS), ["ctrl-a-b"]);
    }

    #[test]
    fn tooltips_append_the_shortcut() {
        assert_eq!(
            with_shortcut("Bold", "secondary-b", WINDOWS),
            "Bold (Ctrl+B)"
        );
        assert_eq!(with_shortcut("編輯", "secondary-e", MAC), "編輯 (⌘E)");
    }
}
