//! The palette: the colors a note can take, as dots to click.
//!
//! The ready-made colors stand in two rows of six wherever there is a palette, so
//! each is always found at the same place. With them come the colors the user has
//! made and a button to make another one (see [`super::color_editor`]).

use std::rc::Rc;

use floret_core::i18n::TextKey;
use floret_core::model::{NoteColor, NoteId, Rgb};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Div, ElementId, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div,
};

use crate::actions::color_hint;
use crate::assets::Lucide;
use crate::state::FloretAppGlobal;
use crate::text::{AppText, tr, tr_app};
use crate::theme::{note_palette_for, ui_rems};
use crate::views::color_editor::open_color_editor;
use crate::views::widgets::color_dot;

/// How many ready-made colors stand in a row.
pub(crate) const PRESET_COLUMNS: usize = 6;

/// How much wider a swatch is than its dot, not counting its ring: a border,
/// which does not grow with the UI scale.
pub(crate) const SWATCH_PADDING: f32 = 4.;

/// What gets a color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ColorTarget {
    Note(NoteId),
    /// Notes to come.
    NewNotes,
}

impl ColorTarget {
    /// The color it has, unless it is a note that no longer exists.
    pub(crate) fn color(self, cx: &App) -> Option<NoteColor> {
        let state = FloretAppGlobal::state(cx).read(cx);
        match self {
            Self::Note(id) => state.note(id).map(|note| note.color),
            Self::NewNotes => Some(state.config().default_note_color),
        }
    }

    pub(crate) fn set_color(self, color: NoteColor, cx: &mut App) {
        FloretAppGlobal::state(cx).update(cx, |state, cx| match self {
            Self::Note(id) => state.set_note_color(id, color, cx),
            Self::NewNotes => {
                state.change_config(|config| config.default_note_color = color, cx);
            }
        });
    }

    /// Does what was chosen in a palette in `window`.
    pub(crate) fn choose(self, choice: Choice, window: &mut Window, cx: &mut App) {
        match choice {
            Choice::Color(color) => self.set_color(color, cx),
            Choice::Custom => open_color_editor(self, window, cx),
        }
    }
}

/// What a click in a palette asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Color(NoteColor),
    /// A color that is yet to be made.
    Custom,
}

/// The dots of a palette, all of one size.
pub(crate) struct Swatches {
    /// The one with a ring.
    current: NoteColor,
    /// At 100 % UI scale.
    diameter: f32,
    /// Whether number keys pick colors here, for the tooltips to tell.
    has_keys: bool,
    on_choice: Rc<dyn Fn(Choice, &mut Window, &mut App)>,
}

impl Swatches {
    pub(crate) fn new(
        target: ColorTarget,
        current: NoteColor,
        diameter: f32,
        on_choice: impl Fn(Choice, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            current,
            diameter,
            has_keys: matches!(target, ColorTarget::Note(_)),
            on_choice: Rc::new(on_choice),
        }
    }

    /// The ready-made colors.
    pub(crate) fn presets(&self, cx: &App) -> Div {
        let dots = NoteColor::PRESETS
            .into_iter()
            .enumerate()
            .map(|(index, color)| {
                let name = tr(cx, TextKey::from(color));
                let hint = if self.has_keys {
                    color_hint(index, name, cx)
                } else {
                    name.into()
                };
                self.swatch(("preset", index), color, hint, cx)
            });
        rows(PRESET_COLUMNS, dots)
    }

    /// Up to `count` colors that the user made, and the button for another one.
    pub(crate) fn own(&self, columns: usize, count: usize, cx: &App) -> Div {
        let colors = own_colors(self.current, count, cx);
        let dots = colors.into_iter().map(|own| self.own_swatch(own, cx));
        rows(columns, dots.chain([self.custom_button(cx)]))
    }

    /// Just `colors`, which the user made.
    pub(crate) fn only_own(&self, columns: usize, colors: &[Rgb], cx: &App) -> Div {
        rows(columns, colors.iter().map(|own| self.own_swatch(*own, cx)))
    }

    fn own_swatch(&self, own: Rgb, cx: &App) -> AnyElement {
        let color = NoteColor::Custom(own);
        self.swatch(("own", own.to_u32()), color, own.to_string().into(), cx)
    }

    fn swatch(
        &self,
        id: impl Into<ElementId>,
        color: NoteColor,
        hint: SharedString,
        cx: &App,
    ) -> AnyElement {
        let palette = note_palette_for(color, cx);
        self.frame(id, Choice::Color(color), hint)
            .debug_selector(|| format!("swatch-{color}"))
            .border_color(if color == self.current {
                palette.accent
            } else {
                gpui_kit::transparent_black()
            })
            .hover(|this| this.border_color(palette.border))
            .child(color_dot(color, ui_rems(self.diameter), cx))
            .into_any_element()
    }

    fn custom_button(&self, cx: &App) -> AnyElement {
        let hint = tr_app(cx, AppText::CustomColorMenu).into();
        self.frame("custom", Choice::Custom, hint)
            .debug_selector(|| "swatch-custom".into())
            .border_color(gpui_kit::transparent_black())
            .hover(|this| this.border_color(cx.theme().muted_foreground))
            .child(
                Icon::new(Lucide::Plus)
                    .size(ui_rems(self.diameter))
                    .opacity(0.7),
            )
            .into_any_element()
    }

    /// The place of one color. With its ring it has the same size everywhere in
    /// a palette.
    fn frame(&self, id: impl Into<ElementId>, choice: Choice, hint: SharedString) -> Stateful<Div> {
        let on_choice = self.on_choice.clone();
        div()
            .id(id)
            .flex_none()
            .p(ui_rems(SWATCH_PADDING / 2.))
            .rounded_full()
            .border_1()
            .cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .on_click(move |_, window, cx| on_choice(choice, window, cx))
    }
}

/// Up to `count` colors that the user made. A color that only the note still has
/// (one made by a script, or forgotten since) comes first, so that the palette
/// always shows which one is in use.
pub(crate) fn own_colors(current: NoteColor, count: usize, cx: &App) -> Vec<Rgb> {
    let kept = &FloretAppGlobal::state(cx).read(cx).config().own_colors;
    with_current(current, &kept[..kept.len().min(count)], count)
}

fn with_current(current: NoteColor, kept: &[Rgb], count: usize) -> Vec<Rgb> {
    let missing = match current {
        NoteColor::Custom(color) if !kept.contains(&color) => Some(color),
        _ => None,
    };
    missing
        .into_iter()
        .chain(kept.iter().copied())
        .take(count)
        .collect()
}

fn rows(columns: usize, dots: impl IntoIterator<Item = AnyElement>) -> Div {
    let mut dots = dots.into_iter();
    let rows = std::iter::from_fn(|| {
        let row: Vec<_> = dots.by_ref().take(columns).collect();
        (!row.is_empty()).then(|| h_flex().children(row))
    });
    v_flex().flex_none().children(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_color_in_use_is_always_among_the_own_ones() {
        let colors = [1, 2, 3, 4].map(Rgb::from_u32);
        let [first, second, third, other] = colors;
        let kept = &colors[..3];
        assert_eq!(with_current(NoteColor::Blue, kept, 3), kept);
        // Trying one color after the other moves none of them.
        assert_eq!(with_current(NoteColor::Custom(third), kept, 3), kept);
        assert_eq!(
            with_current(NoteColor::Custom(other), kept, 3),
            [other, first, second]
        );
        assert_eq!(with_current(NoteColor::Custom(other), &[], 3), [other]);
    }
}
