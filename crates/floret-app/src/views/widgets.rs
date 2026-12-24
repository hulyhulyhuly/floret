//! Small building blocks shared by several windows.

use std::rc::Rc;

use chrono::{DateTime, Local, Utc};
use floret_core::i18n::TextKey;
use floret_core::markdown::TaskProgress;
use floret_core::model::NoteColor;
use floret_core::storage::IMAGE_EXTENSIONS;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, TitleBar, WindowExt as _, h_flex};
use gpui_kit::{
    App, Div, InteractiveElement as _, IntoElement, ParentElement as _, Rems, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, img, px,
};

use crate::assets::Lucide;
use crate::text::{AppText, tr, tr_app, tr_app_fmt};
use crate::theme::{NotePalette, brand_mark_path, note_palette_for, ui_rems};
use crate::views::TITLE_BAR_HEIGHT_AT_100;

/// gpui-component's `TitleBar`, its height following the UI scale like the
/// text in it. Every Floret window uses this rather than `TitleBar::new()`.
pub(crate) fn title_bar() -> TitleBar {
    TitleBar::new().h(ui_rems(TITLE_BAR_HEIGHT_AT_100))
}

/// The content of a `TitleBar`: as wide as the bar leaves room for.
///
/// The bar never gets narrower than its content asks to be, and a title asks
/// for its full width even if it may be cut off. A long one would push the
/// controls (in the main window even minimize, maximize and close) out of the
/// window. This row asks for no width of its own, so whatever may shrink in it
/// does.
pub(crate) fn title_bar_row() -> Div {
    h_flex().w_0().flex_1().min_w_0().items_center()
}

/// One key of a shortcut, drawn as a small key cap.
pub(crate) fn key_cap(label: impl Into<SharedString>, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex_none()
        .px_1p5()
        .rounded(ui_rems(4.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .text_xs()
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .child(label.into())
}

/// The key caps of one GPUI keystroke (`secondary-shift-t`) in the host
/// OS's notation, see [`crate::keycaps`].
pub(crate) fn keystroke_caps(keystroke: &str, cx: &App) -> Div {
    let os = crate::keycaps::host_os(cx);
    h_flex().gap_0p5().children(
        crate::keycaps::key_caps(keystroke, os)
            .into_iter()
            .map(|cap| key_cap(cap, cx)),
    )
}

/// A round swatch of a note color. `diameter` is usually a [`ui_rems`]
/// length, so the dot grows with the UI scale.
pub(crate) fn color_dot(color: NoteColor, diameter: Rems, cx: &App) -> Div {
    let palette = note_palette_for(color, cx);
    div()
        .flex_none()
        .size(diameter)
        .rounded_full()
        .bg(palette.dot)
        .border_1()
        .border_color(palette.border)
}

/// A row for clickable controls inside a `TitleBar`.
///
/// The bar is a window drag region. On Windows the OS asks GPUI which area
/// is under the pointer and starts a native move for the drag region, so a
/// control's press would never reach it; on macOS and Linux the bar starts
/// the move itself. Occluding the row keeps the drag region out of the hit
/// test (and the bar's handlers quiet) wherever a control sits, while the
/// rest of the bar still drags the window.
pub(crate) fn title_bar_controls() -> Div {
    h_flex()
        .flex_none()
        .items_center()
        .occlude()
        .debug_selector(|| "title-bar-controls".into())
}

/// A thin line between groups of [`title_bar_controls`] on note paper.
pub(crate) fn title_bar_separator(palette: &NotePalette) -> Div {
    div()
        .flex_none()
        .w(px(1.))
        .h(ui_rems(14.))
        .mx_0p5()
        .bg(palette.border)
}

/// One clickable dot per note color, the `current` one ringed. Usable in a
/// title bar when placed inside [`title_bar_controls`]. `tooltip` makes one
/// from a color's index and name, such as [`crate::actions::color_hint`].
pub(crate) fn color_swatches(
    current: NoteColor,
    diameter: Rems,
    tooltip: impl Fn(usize, &str, &App) -> SharedString,
    cx: &App,
    on_pick: impl Fn(NoteColor, &mut Window, &mut App) + 'static,
) -> Div {
    let on_pick = Rc::new(on_pick);
    h_flex().flex_none().gap_0p5().items_center().children(
        NoteColor::ALL
            .into_iter()
            .enumerate()
            .map(|(index, color)| {
                let palette = note_palette_for(color, cx);
                let hint = tooltip(index, tr(cx, TextKey::from(color)), cx);
                let on_pick = on_pick.clone();
                div()
                    .id(("note-color", color as usize))
                    .debug_selector(|| format!("swatch-{color:?}"))
                    .flex_none()
                    .p(ui_rems(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(if color == current {
                        palette.accent
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .cursor_pointer()
                    .hover(|this| this.border_color(palette.border))
                    .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                    .child(color_dot(color, diameter, cx))
                    .on_click(move |_, window, cx| on_pick(color, window, cx))
            }),
    )
}

/// Shows an app toast in `window` (the main window has its own status-bar
/// toasts; other windows use the component notification layer).
pub(crate) fn show_window_toast(
    message: SharedString,
    is_error: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let notification = if is_error {
        Notification::error(message)
    } else {
        Notification::success(message)
    };
    window.push_notification(notification, cx);
}

/// Floret's Lily of the Valley mark, used in title bars; follows the active theme.
pub(crate) fn blossom_badge(cx: &App) -> impl IntoElement {
    img(brand_mark_path(cx.theme().is_dark()))
        .flex_none()
        .size(ui_rems(20.))
}

/// A compact, scaled pill showing GFM task completion (e.g. `3/5`).
///
/// Uses a quiet tint while tasks remain and an accented check pill once every
/// task is done (`progress.is_complete()`). `on_note_paper` adapts colors for
/// a tinted tile header versus the main window's neutral sidebar.
pub(crate) fn task_progress_badge(
    progress: TaskProgress,
    palette: &NotePalette,
    on_note_paper: bool,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let complete = progress.is_complete();
    let (bg, fg, border) = match (on_note_paper, complete) {
        (true, true) => (
            palette.accent.opacity(0.18),
            palette.accent,
            palette.accent.opacity(0.45),
        ),
        (true, false) => (
            palette.surface_bg.opacity(0.7),
            palette.foreground.opacity(0.8),
            palette.border,
        ),
        (false, true) => (
            theme.success.opacity(0.14),
            theme.success,
            theme.success.opacity(0.35),
        ),
        (false, false) => (theme.secondary, theme.muted_foreground, theme.border),
    };
    let icon = if complete {
        Lucide::Check
    } else {
        Lucide::ListTodo
    };

    h_flex()
        .flex_none()
        .items_center()
        .gap(ui_rems(3.))
        .px(ui_rems(5.))
        .py(ui_rems(1.))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_xs()
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .child(Icon::new(icon).size(ui_rems(11.)))
        .child(SharedString::from(format!(
            "{}/{}",
            progress.done, progress.total
        )))
}

/// "Just now", "5 min ago", "Yesterday" or a local date.
pub(crate) fn relative_time(timestamp: DateTime<Utc>, cx: &App) -> String {
    let elapsed = Utc::now().signed_duration_since(timestamp);
    let minutes = elapsed.num_minutes();
    if minutes < 1 {
        tr_app(cx, AppText::JustNow).to_owned()
    } else if minutes < 60 {
        tr_app_fmt(cx, AppText::MinutesAgo, &[("count", &minutes)])
    } else if elapsed.num_hours() < 24 {
        tr_app_fmt(cx, AppText::HoursAgo, &[("count", &elapsed.num_hours())])
    } else if elapsed.num_hours() < 48 {
        tr_app(cx, AppText::Yesterday).to_owned()
    } else {
        timestamp
            .with_timezone(&Local)
            .format("%Y-%m-%d")
            .to_string()
    }
}

/// A muted, centered message for empty states.
pub(crate) fn empty_state(message: impl Into<gpui_kit::SharedString>, cx: &App) -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(message.into())
}

/// Markdown/text file filters for import dialogs.
const MARKDOWN_EXTENSIONS: [&str; 2] = ["md", "markdown"];
const TEXT_EXTENSIONS: [&str; 1] = ["txt"];

/// An "open Markdown file" dialog, modal to `window`.
pub(crate) fn markdown_open_dialog(window: &Window, cx: &App) -> rfd::AsyncFileDialog {
    rfd::AsyncFileDialog::new()
        .set_parent(window)
        .add_filter(tr_app(cx, AppText::MarkdownFiles), &MARKDOWN_EXTENSIONS)
        .add_filter(tr_app(cx, AppText::TextFiles), &TEXT_EXTENSIONS)
}

/// A "save as Markdown" dialog suggesting `file_name`.
pub(crate) fn markdown_save_dialog(
    file_name: &str,
    window: &Window,
    cx: &App,
) -> rfd::AsyncFileDialog {
    rfd::AsyncFileDialog::new()
        .set_parent(window)
        .set_file_name(file_name)
        .add_filter(tr_app(cx, AppText::MarkdownFiles), &MARKDOWN_EXTENSIONS)
        .add_filter(tr_app(cx, AppText::TextFiles), &TEXT_EXTENSIONS)
}

/// An "open image" dialog limited to the formats the store accepts.
pub(crate) fn image_open_dialog(window: &Window, cx: &App) -> rfd::AsyncFileDialog {
    rfd::AsyncFileDialog::new()
        .set_parent(window)
        .add_filter(tr_app(cx, AppText::ImageFiles), &IMAGE_EXTENSIONS)
}

/// An excerpt without the leading text a row already shows as its title
/// (a derived title is the note's first line, so the excerpt would otherwise
/// repeat it). Only strips at a word boundary.
pub(crate) fn row_excerpt(excerpt: &str, title: &str) -> String {
    match excerpt.strip_prefix(title) {
        Some(rest) if !title.is_empty() && (rest.is_empty() || rest.starts_with(' ')) => {
            rest.trim_start().to_owned()
        }
        _ => excerpt.to_owned(),
    }
}

/// A file name for exporting a note titled `title`: path separators and
/// characters Windows forbids are replaced, and `.md` is appended.
pub(crate) fn export_file_name(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    let stem = if trimmed.is_empty() { "note" } else { trimmed };
    format!("{stem}.md")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_file_names_are_safe() {
        assert_eq!(export_file_name("Groceries"), "Groceries.md");
        assert_eq!(export_file_name("a/b: c?"), "a-b- c-.md");
        assert_eq!(export_file_name("  ..  "), "note.md");
        assert_eq!(export_file_name("日記"), "日記.md");
    }
}
