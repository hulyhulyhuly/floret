//! Note and category commands that need a window (file dialogs, confirmation
//! dialogs, menus). Shared by the main window, tiles and quick notes.

use floret_core::config::MAX_OWN_COLORS;
use floret_core::i18n::TextKey;
use floret_core::links::markdown_link;
use floret_core::model::{Note, NoteColor, NoteId};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _, Size, WindowExt as _, h_flex};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Div, InteractiveElement as _, ParentElement as _,
    Pixels, SharedString, Styled as _, Window, div, px,
};

use floret_platform::window_ext::WindowCapabilities;

use crate::assets::Lucide;
use crate::state::{AppEvent, FloretAppGlobal, TileLayer};
use crate::text::{AppText, tr, tr_app, tr_fmt};
use crate::theme::ui_rems;
use crate::views::color_editor::open_color_editor;
use crate::views::color_palette::{ColorTarget, own_colors};
use crate::views::history::open_version_history;
use crate::views::widgets::{
    color_dot, export_file_name, markdown_open_dialog, markdown_save_dialog,
};

/// Asks for confirmation, then moves the note to the trash.
pub fn confirm_delete_note(id: NoteId, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        alert
            .title(tr(cx, TextKey::DeleteNote))
            .description(tr(cx, TextKey::DeleteNoteConfirm))
            .confirm()
            .button_props(
                DialogButtonProps::default()
                    .ok_text(tr(cx, TextKey::Delete))
                    .ok_variant(ButtonVariant::Danger)
                    .cancel_text(tr(cx, TextKey::Cancel)),
            )
            .on_ok(move |_, _, cx| {
                let state = FloretAppGlobal::state(cx);
                state.update(cx, |state, cx| state.delete_note(id, cx));
                true
            })
    });
}

/// Picks a Markdown/text file and imports it as a new note.
pub fn import_markdown(window: &mut Window, cx: &mut App) {
    let dialog = markdown_open_dialog(window, cx);
    cx.spawn(async move |cx| {
        let Some(file) = dialog.pick_file().await else {
            return;
        };
        let path = file.path().to_path_buf();
        cx.update(|cx| crate::commands::open_file(&path, cx));
    })
    .detach();
}

/// Picks a destination and writes the note's Markdown there, including text
/// still unsaved in any editor (from the menu or the shortcut alike).
pub fn export_note(id: NoteId, window: &mut Window, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    // Unsaved text may also rename the note: suggest a file name once the
    // editors have handled the request (deferred work runs after them).
    state.update(cx, |state, cx| state.request_flush(cx));
    window.defer(cx, move |window, cx| pick_export_file(id, window, cx));
}

fn pick_export_file(id: NoteId, window: &mut Window, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let untitled = tr(cx, TextKey::Untitled);
    let Some(title) = state
        .read(cx)
        .note(id)
        .map(|note| note.display_title(untitled))
    else {
        return;
    };
    let dialog = markdown_save_dialog(&export_file_name(&title), window, cx);
    cx.spawn(async move |cx| {
        let Some(file) = dialog.save_file().await else {
            return;
        };
        let path = file.path().to_path_buf();
        cx.update(|cx| {
            // Again for text typed while the dialog was open.
            state.update(cx, |state, cx| state.request_flush(cx));
            cx.defer(move |cx| {
                state.update(cx, |state, cx| state.export_markdown_file(id, &path, cx));
            });
        });
    })
    .detach();
}

/// Opens the note as a desktop tile, or closes its tile.
pub fn toggle_tile(id: NoteId, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    let open = state.read(cx).windows.tile_windows.contains_key(&id);
    if open {
        crate::views::tile::close_tile_window(id, cx);
    } else {
        state.update(cx, |state, cx| {
            state.request(AppEvent::RequestOpenTile(id), cx);
        });
    }
}

/// Puts text on the clipboard and confirms with a toast.
pub fn copy_text(text: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    let message = tr(cx, TextKey::CopiedToClipboard);
    let state = FloretAppGlobal::state(cx);
    state.update(cx, |state, cx| state.toast(message, false, cx));
}

/// Puts a link to the note on the clipboard, to be pasted into another one.
pub fn copy_link(id: NoteId, cx: &mut App) {
    let state = FloretAppGlobal::state(cx).read(cx);
    if let Some(note) = state.note(id) {
        let title = note.display_title(tr(cx, TextKey::Untitled));
        copy_text(&markdown_link(id, &title), cx);
    }
}

/// Lets the user choose what to link the note to, in the main window.
pub fn request_link_picker(id: NoteId, cx: &mut App) {
    let state = FloretAppGlobal::state(cx);
    // The menu that this is chosen from gives the focus back first, which the list of
    // notes needs.
    cx.defer(move |cx| {
        state.update(cx, |state, cx| {
            state.request(AppEvent::RequestLinkPicker(id), cx);
        });
    });
}

/// The note context menu: pin, tile, color, category, links, history, export, delete.
pub fn note_menu(
    menu: PopupMenu,
    id: NoteId,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let state = FloretAppGlobal::state(cx);
    let Some(note) = state.read(cx).note(id).cloned() else {
        return menu;
    };
    let tile_open = state.read(cx).windows.tile_windows.contains_key(&id);
    let (pin_label, pin_icon) = if note.pinned {
        (TextKey::Unpin, Lucide::PinOff)
    } else {
        (TextKey::Pin, Lucide::Pin)
    };
    let tile_label = if tile_open {
        TextKey::CloseTile
    } else {
        TextKey::PinAsTile
    };
    let current_color = note.color;
    let layer = TileLayer::of(&note);
    let capabilities = WindowCapabilities::current();
    let current_category = note.category;
    let set_layer = move |layer: TileLayer, cx: &mut App| {
        let state = FloretAppGlobal::state(cx);
        state.update(cx, |state, cx| state.set_note_layer(id, layer, cx));
    };

    let mut menu = menu
        .item(
            PopupMenuItem::new(tr(cx, pin_label))
                .icon(Icon::new(pin_icon))
                .on_click(move |_, _, cx| {
                    let state = FloretAppGlobal::state(cx);
                    state.update(cx, |state, cx| state.toggle_note_pinned(id, cx));
                }),
        )
        .item(
            PopupMenuItem::new(tr(cx, tile_label))
                .icon(Icon::new(Lucide::StickyNote))
                .on_click(move |_, _, cx| toggle_tile(id, cx)),
        );
    // Tile layers only where the platform can keep them (see TileLayer).
    if capabilities.always_on_top {
        menu = menu.item(
            PopupMenuItem::new(tr(cx, TextKey::AlwaysOnTop))
                .checked(layer == TileLayer::AlwaysOnTop)
                .on_click(move |_, _, cx| set_layer(layer.toggle_on_top(), cx)),
        );
    }
    if capabilities.desktop_layer {
        menu = menu.item(
            PopupMenuItem::new(tr_app(cx, AppText::PinToDesktop))
                .checked(layer == TileLayer::Desktop)
                .on_click(move |_, _, cx| set_layer(layer.toggle_desktop(), cx)),
        );
    }
    menu.separator()
        .submenu(
            tr(cx, TextKey::ColorLabel),
            window,
            cx,
            move |menu, window, cx| color_items(menu, id, current_color, window, cx),
        )
        .submenu(
            tr(cx, TextKey::MoveToCategory),
            window,
            cx,
            move |menu, window, cx| category_items(menu, id, &current_category, window, cx),
        )
        .separator()
        .item(
            PopupMenuItem::new(tr_app(cx, AppText::LinkToNote))
                .icon(Icon::new(Lucide::Link))
                .on_click(move |_, _, cx| request_link_picker(id, cx)),
        )
        .item(
            PopupMenuItem::new(tr_app(cx, AppText::CopyLink))
                .on_click(move |_, _, cx| copy_link(id, cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new(tr_app(cx, AppText::VersionHistory))
                .icon(Icon::new(Lucide::RotateCcwClock))
                .on_click(move |_, window, cx| {
                    open_version_history(id, window, cx);
                }),
        )
        .item(
            PopupMenuItem::new(tr(cx, TextKey::ExportMarkdown))
                .icon(Icon::new(Lucide::Upload))
                .on_click(move |_, window, cx| export_note(id, window, cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new(tr(cx, TextKey::DeleteNote))
                .icon(Icon::new(Lucide::Trash))
                .danger()
                .on_click(move |_, window, cx| confirm_delete_note(id, window, cx)),
        )
}

/// The note's category as a button that opens the menu to change it, for the
/// header of a window. Where room is short the name is cut off, down to the
/// icon, so a long one cannot push the controls after it out of the window.
/// How wide it gets otherwise is the caller's to limit.
pub fn category_button(note: &Note, size: Size, cx: &App) -> Div {
    let id = note.id;
    let current = note.category.clone();
    let label: SharedString = if current.is_empty() {
        tr(cx, TextKey::Uncategorized).into()
    } else {
        current.clone().into()
    };
    div()
        .debug_selector(|| "note-category".into())
        .min_w(ui_rems(28.))
        .child(
            Button::new("note-category")
                .icon(Lucide::Folder)
                .label(label)
                .ghost()
                .with_size(size)
                .tooltip(tr(cx, TextKey::MoveToCategory))
                .dropdown_menu(move |menu, window, cx| {
                    category_items(menu, id, &current, window, cx)
                }),
        )
}

/// How high the menu can get in `window`, for one that scrolls if that is not
/// enough: menus keep 8 px off the window's edges and have a border.
fn max_menu_height(window: &Window) -> Pixels {
    window.viewport_size().height - px(18.)
}

/// The ready-made colors, those the user made and a way to make another one.
fn color_items(
    menu: PopupMenu,
    id: NoteId,
    current: NoteColor,
    window: &Window,
    cx: &App,
) -> PopupMenu {
    let target = ColorTarget::Note(id);
    let item = |color: NoteColor| {
        let name: SharedString = match color {
            NoteColor::Custom(code) => code.to_string().into(),
            preset => tr(cx, preset.into()).into(),
        };
        let label = name.clone();
        PopupMenuItem::element(move |_, cx| {
            h_flex()
                .gap_2()
                .child(color_dot(color, ui_rems(10.), cx))
                .child(label.clone())
        })
        .accessibility_label(name)
        .checked(color == current)
        .on_click(move |_, _, cx| target.set_color(color, cx))
    };
    let menu = menu.scrollable(true).max_h(max_menu_height(window));
    let menu = NoteColor::PRESETS
        .into_iter()
        .fold(menu, |menu, color| menu.item(item(color)))
        .separator();
    own_colors(current, MAX_OWN_COLORS, cx)
        .into_iter()
        .fold(menu, |menu, own| menu.item(item(NoteColor::Custom(own))))
        .item(
            PopupMenuItem::new(tr_app(cx, AppText::CustomColorMenu))
                .icon(Icon::new(Lucide::Palette))
                .on_click(move |_, window, cx| open_color_editor(target, window, cx)),
        )
}

/// "Uncategorized" and every category, the note's current one checked, then
/// a way to add one.
fn category_items(
    menu: PopupMenu,
    id: NoteId,
    current: &str,
    window: &Window,
    cx: &App,
) -> PopupMenu {
    let state = FloretAppGlobal::state(cx);
    let names: Vec<String> = state
        .read(cx)
        .categories()
        .iter()
        .map(|name| name.as_str().to_owned())
        .collect();
    let menu = menu
        .scrollable(true)
        .max_h(max_menu_height(window))
        .item(
            PopupMenuItem::new(tr(cx, TextKey::Uncategorized))
                .checked(current.is_empty())
                .on_click(move |_, _, cx| {
                    let state = FloretAppGlobal::state(cx);
                    state.update(cx, |state, cx| state.set_note_category(id, "", cx));
                }),
        )
        .separator();
    names
        .into_iter()
        .fold(menu, |menu, name| {
            let checked = name == current;
            let item = PopupMenuItem::new(name.clone()).checked(checked);
            menu.item(item.on_click(move |_, _, cx| {
                let state = FloretAppGlobal::state(cx);
                state.update(cx, |state, cx| state.set_note_category(id, &name, cx));
            }))
        })
        .separator()
        .item(
            PopupMenuItem::new(tr_app(cx, AppText::NewCategoryMenu))
                .icon(Icon::new(Lucide::FolderPlus))
                .on_click(move |_, window, cx| prompt_category_for_note(id, window, cx)),
        )
}

/// Asks for a name and files the note under that category, creating it if
/// there is none by that name.
fn prompt_category_for_note(id: NoteId, window: &mut Window, cx: &mut App) {
    prompt_category_name(
        TextKey::NewCategory,
        TextKey::Create,
        String::new(),
        window,
        cx,
        move |name, cx| {
            let state = FloretAppGlobal::state(cx);
            state.update(cx, |state, cx| {
                // With the note deleted elsewhere, there is nothing left to file.
                state.set_note_category(id, name, cx) || state.note(id).is_none()
            })
        },
    );
}

/// Asks for a name and creates a category.
pub fn prompt_new_category(window: &mut Window, cx: &mut App) {
    prompt_category_name(
        TextKey::NewCategory,
        TextKey::Create,
        String::new(),
        window,
        cx,
        |name, cx| {
            let state = FloretAppGlobal::state(cx);
            state
                .update(cx, |state, cx| state.create_category(name, cx))
                .is_some()
        },
    );
}

/// Asks for a new name and renames `old`.
pub fn prompt_rename_category(old: String, window: &mut Window, cx: &mut App) {
    prompt_category_name(
        TextKey::RenameCategory,
        TextKey::Rename,
        old.clone(),
        window,
        cx,
        move |new, cx| {
            let state = FloretAppGlobal::state(cx);
            state.update(cx, |state, cx| state.rename_category(&old, new, cx))
        },
    );
}

/// Asks for confirmation, then deletes the category (its notes become
/// uncategorized).
pub fn confirm_delete_category(name: String, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let name = name.clone();
        alert
            .title(tr(cx, TextKey::DeleteCategory))
            .description(tr_fmt(
                cx,
                TextKey::DeleteCategoryConfirm,
                &[("name", &name)],
            ))
            .confirm()
            .button_props(
                DialogButtonProps::default()
                    .ok_text(tr(cx, TextKey::Delete))
                    .ok_variant(ButtonVariant::Danger)
                    .cancel_text(tr(cx, TextKey::Cancel)),
            )
            .on_ok(move |_, _, cx| {
                let state = FloretAppGlobal::state(cx);
                state.update(cx, |state, cx| state.delete_category(&name, cx));
                true
            })
    });
}

/// A dialog with one text field. `submit` returns whether to close it.
///
/// It opens once the current event is handled. By then the menu that led here
/// has closed and given the focus back, usually to the editor, and that is
/// where the dialog returns it. Opened at once, the dialog would return it to
/// the menu, which no longer exists.
fn prompt_category_name(
    title: TextKey,
    ok: TextKey,
    initial: String,
    window: &mut Window,
    cx: &mut App,
    submit: impl Fn(&str, &mut App) -> bool + 'static,
) {
    window
        .spawn(cx, async move |cx| {
            cx.update(|window, cx| open_category_dialog(title, ok, initial, window, cx, submit))
                .ok();
        })
        .detach();
}

fn open_category_dialog(
    title: TextKey,
    ok: TextKey,
    initial: String,
    window: &mut Window,
    cx: &mut App,
    submit: impl Fn(&str, &mut App) -> bool + 'static,
) {
    let placeholder = tr(cx, TextKey::CategoryNamePlaceholder);
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(initial)
    });
    let submit = std::rc::Rc::new(submit);
    window.open_alert_dialog(cx, {
        let input = input.clone();
        move |alert, _, cx| {
            let input_for_ok = input.clone();
            let submit = submit.clone();
            alert
                .title(tr(cx, title))
                .child(Input::new(&input))
                .confirm()
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(tr(cx, ok))
                        .cancel_text(tr(cx, TextKey::Cancel)),
                )
                .on_ok(move |_, window, cx| {
                    let name = input_for_ok.read(cx).value();
                    if !name.trim().is_empty() && submit(&name, cx) {
                        // Gives the focus back at once. If `true` closed the
                        // dialog, that would wait until it has faded out, and
                        // whatever is typed until then would be lost.
                        window.close_dialog(cx);
                    }
                    false
                })
        }
    });
    input.update(cx, |input, cx| input.focus(window, cx));
}
