//! The window in which users make a color of their own, with sliders for its hue,
//! saturation and lightness or by its code, and see what paper it makes.
//!
//! It is a window because palettes open in ones that are too small to hold all
//! this; a tile may be no wider than its buttons. It stands beside the window it
//! was opened from: the note there takes the color each time a slider is let go.
//! "Cancel" gives it its former color back. In whatever other way the window
//! closes, the color stays and joins the palette.

use floret_core::i18n::TextKey;
use floret_core::model::{NoteColor, Rgb};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, FocusHandle, Hsla, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, Rgba, Size, Styled as _, Subscription,
    Window, WindowKind, div, hsla, linear_color_stop, linear_gradient, px, relative, rgb,
};

use crate::assets::Lucide;
use crate::state::{AppEvent, AppState, FloretAppGlobal, WindowSlot};
use crate::text::{AppText, tr, tr_app};
use crate::theme::{color_code, note_palette, stationery, ui_rems};
use crate::views::color_palette::{Choice, ColorTarget, Swatches};
use crate::views::widgets::{color_dot, title_bar, title_bar_controls};
use crate::views::{open_in_slot, rescaled_window_size, update_view_in, window_options_beside};

/// The window's size at 100 % UI scale. It cannot be resized, so it follows the
/// UI scale itself.
const EDITOR_SIZE: Size<f32> = Size {
    width: 340.,
    height: 420.,
};

/// How many of the user's colors stand in a row.
const OWN_COLUMNS: usize = 12;

/// The sizes of a slider at 100 % UI scale.
const TRACK_HEIGHT: f32 = 10.;
const KNOB_DIAMETER: f32 = 16.;

/// Opens the window for the color of `target` beside `window`. If it is open
/// already, it turns to this one.
pub(crate) fn open_color_editor(target: ColorTarget, window: &Window, cx: &mut App) {
    let slot = WindowSlot::ColorEditor;
    if let Some(handle) = FloretAppGlobal::state(cx).read(cx).windows.get(slot) {
        update_view_in(handle, cx, |editor: &mut ColorEditor, window, cx| {
            editor.turn_to(target, window, cx);
        });
    }
    let mut options = window_options_beside(window, EDITOR_SIZE, cx);
    options.is_resizable = false;
    options.is_minimizable = false;
    options.kind = WindowKind::Floating;
    open_in_slot(slot, options, cx, move |window, cx| {
        window.set_window_title(tr_app(cx, AppText::CustomColor));
        cx.new(|cx| ColorEditor::new(target, window, cx))
    });
}

/// What one of the sliders sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Hue,
    Saturation,
    Lightness,
}

impl Part {
    const ALL: [Self; 3] = [Self::Hue, Self::Saturation, Self::Lightness];

    const fn label(self) -> AppText {
        match self {
            Self::Hue => AppText::ColorHue,
            Self::Saturation => AppText::ColorSaturation,
            Self::Lightness => AppText::ColorLightness,
        }
    }

    /// The slider goes from 0 to here: a hue is an angle, the others percent.
    const fn end(self) -> f32 {
        match self {
            Self::Hue => 360.,
            Self::Saturation | Self::Lightness => 100.,
        }
    }

    const fn unit(self) -> &'static str {
        match self {
            Self::Hue => "°",
            Self::Saturation | Self::Lightness => "%",
        }
    }

    /// Where the slider stands for `color`.
    fn value(self, color: Hsla) -> f32 {
        let share = match self {
            Self::Hue => color.h,
            Self::Saturation => color.s,
            Self::Lightness => color.l,
        };
        share * self.end()
    }

    /// `color` after moving the slider to `value`.
    fn with_value(self, mut color: Hsla, value: f32) -> Hsla {
        let share = value / self.end();
        match self {
            Self::Hue => color.h = share,
            Self::Saturation => color.s = share,
            Self::Lightness => color.l = share,
        }
        color
    }

    /// What `color` becomes along the slider. Between two of these it changes
    /// evenly.
    fn track(self, color: Hsla) -> Vec<Hsla> {
        match self {
            // At full strength even for a gray, where all hues look the same.
            Self::Hue => (0..=6).map(|i| hsla(i as f32 / 6., 1., 0.5, 1.)).collect(),
            Self::Saturation => [0., 100.].map(|end| self.with_value(color, end)).to_vec(),
            Self::Lightness => [0., 50., 100.]
                .map(|end| self.with_value(color, end))
                .to_vec(),
        }
    }
}

struct ColorEditor {
    app: Entity<AppState>,
    target: ColorTarget,
    /// What "Cancel" goes back to.
    before: NoteColor,
    /// Whether the target has got a color from here.
    is_applied: bool,
    /// Where the sliders stand. The color alone would not tell: a gray has no hue,
    /// and black and white have no saturation either.
    mixed: Hsla,
    sliders: [(Part, Entity<SliderState>); 3],
    code: Entity<InputState>,
    focus: FocusHandle,
    /// The UI scale the window is sized for.
    ui_scale: f32,
    _subscriptions: Vec<Subscription>,
}

impl ColorEditor {
    fn new(target: ColorTarget, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = FloretAppGlobal::state(cx);
        let sliders = Part::ALL.map(|part| {
            let slider = cx.new(|_| SliderState::new().min(0.).max(part.end()).step(1.));
            (part, slider)
        });
        let code = cx.new(|cx| InputState::new(window, cx));
        let mut subscriptions = vec![
            cx.observe(&app, |_, _, cx| cx.notify()),
            cx.subscribe_in(&app, window, Self::on_app_event),
            cx.subscribe_in(&code, window, Self::on_code_event),
            cx.on_release(|this, cx| this.keep(cx)),
        ];
        subscriptions.extend(sliders.each_ref().map(|(part, slider)| {
            let part = *part;
            cx.subscribe_in(slider, window, move |this, _, event, window, cx| {
                this.on_slide(part, event, window, cx);
            })
        }));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let ui_scale = app.read(cx).config().ui_scale;
        let mut editor = Self {
            app,
            target,
            before: NoteColor::default(),
            is_applied: false,
            mixed: hsla(0., 1., 0.5, 1.),
            sliders,
            code,
            focus,
            ui_scale,
            _subscriptions: subscriptions,
        };
        editor.start(target, window, cx);
        editor
    }

    /// Begins with the color that `target` has.
    fn start(&mut self, target: ColorTarget, window: &mut Window, cx: &mut Context<Self>) {
        let color = target.color(cx).unwrap_or_default();
        self.target = target;
        self.before = color;
        self.is_applied = false;
        self.show(color_code(color, cx), window, cx);
    }

    /// Leaves the present target as if the window had closed, for another one.
    fn turn_to(&mut self, target: ColorTarget, window: &mut Window, cx: &mut Context<Self>) {
        if target != self.target {
            self.keep(cx);
            self.start(target, window, cx);
        }
    }

    /// The color as it is now.
    fn color(&self) -> Rgb {
        let Rgba { r, g, b, .. } = self.mixed.into();
        let [red, green, blue] = [r, g, b].map(|channel| (channel * 255.).round() as u8);
        Rgb { red, green, blue }
    }

    /// Moves the sliders to `color`.
    fn show(&mut self, color: Rgb, window: &mut Window, cx: &mut Context<Self>) {
        let mut mixed: Hsla = rgb(color.to_u32()).into();
        if mixed.s == 0. {
            mixed.h = self.mixed.h;
        }
        self.mixed = mixed;
        for (part, slider) in &self.sliders {
            let value = part.value(mixed);
            slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
        }
        self.show_code(window, cx);
        cx.notify();
    }

    fn show_code(&self, window: &mut Window, cx: &mut Context<Self>) {
        let code = self.color().to_string();
        self.code
            .update(cx, |input, cx| input.set_value(code, window, cx));
    }

    /// Gives the target the color as it is now.
    fn apply(&mut self, cx: &mut App) {
        self.is_applied = true;
        self.target.set_color(NoteColor::Custom(self.color()), cx);
    }

    /// Adds the color to the palette, if it is in use.
    fn keep(&self, cx: &mut App) {
        if self.is_applied {
            let color = self.color();
            self.app.update(cx, |state, cx| {
                state.change_config(|config| config.keep_own_color(color), cx);
            });
        }
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.is_applied) {
            self.target.set_color(self.before, cx);
        }
        window.remove_window();
    }

    fn on_slide(
        &mut self,
        part: Part,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
        self.mixed = part.with_value(self.mixed, value.end());
        self.show_code(window, cx);
        if matches!(event, SliderEvent::Release(_)) {
            self.apply(cx);
        }
        cx.notify();
    }

    fn on_code_event(
        &mut self,
        code: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = code.read(cx).value();
        let color = typed.parse().ok();
        match event {
            InputEvent::Change => {
                // A short code may be on its way to become a long one.
                let is_complete = typed.trim().trim_start_matches('#').len() == 6;
                if let Some(color) = color.filter(|_| is_complete) {
                    self.take(color, window, cx);
                }
            }
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                if let Some(color) = color {
                    self.take(color, window, cx);
                }
                // In full, or as it was if this is no color.
                self.show_code(window, cx);
            }
            InputEvent::Focus => {}
        }
    }

    /// Uses a color that is ready.
    fn take(&mut self, color: Rgb, window: &mut Window, cx: &mut Context<Self>) {
        if color != self.color() {
            self.show(color, window, cx);
            self.apply(cx);
        }
    }

    fn on_app_event(
        &mut self,
        app: &Entity<AppState>,
        event: &AppEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AppEvent::ConfigChanged => {
                window.set_window_title(tr_app(cx, AppText::CustomColor));
                let scale = app.read(cx).config().ui_scale;
                if scale != self.ui_scale {
                    self.ui_scale = scale;
                    window.resize(rescaled_window_size(EDITOR_SIZE, scale, window, cx));
                }
            }
            AppEvent::NotesChanged | AppEvent::LibraryReplaced
                if self.target.color(cx).is_none() =>
            {
                window.remove_window();
            }
            _ => {}
        }
    }

    // ----- Rendering -----------------------------------------------------

    /// A note on paper of the color, as light or dark windows show it.
    fn render_sample(&self, dark: bool, cx: &App) -> Div {
        let color = NoteColor::Custom(self.color());
        let paper = note_palette(color, dark, stationery(cx));
        let radius = cx.theme().radius;
        let mode = if dark {
            TextKey::ThemeDark
        } else {
            TextKey::ThemeLight
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .rounded(radius)
            .border_1()
            .border_color(paper.border)
            .bg(paper.surface_bg)
            .text_color(paper.foreground)
            .child(
                h_flex()
                    .justify_between()
                    .px_2()
                    .py_1()
                    .rounded_t(radius)
                    .border_b_1()
                    .border_color(paper.border)
                    .bg(paper.header_bg)
                    .text_sm()
                    .font_semibold()
                    .text_color(paper.accent)
                    .child(tr(cx, mode))
                    .child(div().size(ui_rems(10.)).rounded_full().bg(paper.dot)),
            )
            .child(
                div()
                    .px_2()
                    .py_1p5()
                    .text_sm()
                    .child(tr_app(cx, AppText::PaperSample)),
            )
    }

    fn render_slider(&self, part: Part, slider: &Entity<SliderState>, cx: &App) -> Div {
        let label = tr_app(cx, part.label());
        let position = relative(part.value(self.mixed) / part.end());
        // gpui-component's own bar and knob are left out: they have one color, and
        // no edge that would show a white knob on a white track.
        let knob = div()
            .absolute()
            .left(position)
            .ml(ui_rems(-KNOB_DIAMETER / 2.))
            .size(ui_rems(KNOB_DIAMETER))
            .rounded_full()
            .border_1()
            .border_color(cx.theme().foreground.opacity(0.6))
            .bg(gpui_kit::white())
            .p(ui_rems(2.))
            .child(div().size_full().rounded_full().bg(self.mixed));
        h_flex()
            .gap_3()
            .child(div().w(ui_rems(64.)).flex_none().text_sm().child(label))
            .child(
                h_flex()
                    .relative()
                    .flex_1()
                    // Room for the knob at the ends.
                    .mx(ui_rems(KNOB_DIAMETER / 2.))
                    .child(slider_track(&part.track(self.mixed)))
                    .child(knob)
                    .child(
                        Slider::new(slider)
                            .accessibility_label(label)
                            .bg(gpui_kit::transparent_black())
                            .text_color(gpui_kit::transparent_black()),
                    ),
            )
            .child(
                div()
                    .w(ui_rems(40.))
                    .flex_none()
                    .text_sm()
                    .text_right()
                    .child(format!("{:.0}{}", part.value(self.mixed), part.unit())),
            )
    }

    fn render_code(&self, cx: &App) -> Div {
        h_flex()
            .gap_3()
            .child(
                div()
                    .w(ui_rems(64.))
                    .flex_none()
                    .text_sm()
                    .child(tr_app(cx, AppText::ColorCode)),
            )
            .child(
                div()
                    .debug_selector(|| "color-code".into())
                    .w(ui_rems(110.))
                    .child(
                        Input::new(&self.code)
                            .small()
                            .font_family(cx.theme().mono_font_family.clone()),
                    ),
            )
    }

    /// The colors the user has made, to go on from one or to throw it away.
    fn render_own_colors(&self, cx: &mut Context<Self>) -> Div {
        let current = self.color();
        let kept = self.app.read(cx).config().own_colors.clone();
        let is_kept = kept.contains(&current);
        let editor = cx.entity().downgrade();
        let swatches = Swatches::new(
            self.target,
            NoteColor::Custom(current),
            14.,
            move |choice, window, cx| {
                if let Choice::Color(NoteColor::Custom(color)) = choice {
                    editor
                        .update(cx, |this, cx| this.take(color, window, cx))
                        .ok();
                }
            },
        );
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .text_sm()
                    .child(tr_app(cx, AppText::OwnColors))
                    .child(
                        Button::new("forget-color")
                            .icon(Lucide::Trash)
                            .ghost()
                            .xsmall()
                            .disabled(!is_kept)
                            .tooltip(tr_app(cx, AppText::ForgetOwnColor))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.app.update(cx, |state, cx| {
                                    let forget = |own: &Rgb| *own != current;
                                    state.change_config(
                                        |config| config.own_colors.retain(forget),
                                        cx,
                                    );
                                });
                            })),
                    ),
            )
            .child(if kept.is_empty() {
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(tr_app(cx, AppText::NoOwnColors))
            } else {
                swatches.only_own(OWN_COLUMNS, &kept, cx)
            })
    }

    fn render_buttons(cx: &mut Context<Self>) -> Div {
        h_flex()
            .flex_none()
            .justify_end()
            .px_4()
            .py_3()
            .gap_2()
            .child(
                Button::new("cancel")
                    .label(tr(cx, TextKey::Cancel))
                    .outline()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
            )
            .child(
                Button::new("done")
                    .debug_selector(|| "color-done".into())
                    .label(tr_app(cx, AppText::Done))
                    .primary()
                    .small()
                    .on_click(|_, window, _| window.remove_window()),
            )
    }
}

/// A bar that shows `colors` from its start to its end.
fn slider_track(colors: &[Hsla]) -> Div {
    let last = colors.len().saturating_sub(2);
    let sections = colors.windows(2).enumerate().map(|(index, ends)| {
        let gradient = linear_gradient(
            90.,
            linear_color_stop(ends[0], 0.),
            linear_color_stop(ends[1], 1.),
        );
        div()
            .flex_1()
            .h_full()
            .bg(gradient)
            .when(index == 0, |this| this.rounded_l_full())
            .when(index == last, |this| this.rounded_r_full())
    });
    h_flex()
        .absolute()
        // As far as the knob reaches.
        .left(ui_rems(-TRACK_HEIGHT / 2.))
        .right(ui_rems(-TRACK_HEIGHT / 2.))
        .h(ui_rems(TRACK_HEIGHT))
        .children(sections)
}

impl Render for ColorEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let color = NoteColor::Custom(self.color());
        let sliders = self
            .sliders
            .iter()
            .map(|(part, slider)| self.render_slider(*part, slider, cx))
            .collect::<Vec<_>>();
        v_flex()
            .id("color-editor")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let keystroke = &event.keystroke;
                if keystroke.key == "escape" && !keystroke.modifiers.modified() {
                    this.cancel(window, cx);
                }
            }))
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                title_bar()
                    // As in the About window.
                    .window_controls(false)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(color_dot(color, ui_rems(12.), cx))
                            .child(
                                div()
                                    .font_semibold()
                                    .child(tr_app(cx, AppText::CustomColor)),
                            ),
                    )
                    .when(!cfg!(target_os = "macos"), |this| {
                        this.child(div().flex_1()).child(
                            title_bar_controls().pr_1().child(
                                Button::new("color-editor-close")
                                    .icon(Lucide::Close)
                                    .ghost()
                                    .small()
                                    .tooltip(tr(cx, TextKey::Close))
                                    .on_click(|_, window, _| window.remove_window()),
                            ),
                        )
                    }),
            )
            .child(
                // A small display caps the size of the window, and a font may be
                // wider than usual.
                div()
                    .id("color-editor-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        v_flex()
                            .p_4()
                            .gap_3()
                            .child(
                                h_flex()
                                    .gap_3()
                                    .items_stretch()
                                    .child(self.render_sample(false, cx))
                                    .child(self.render_sample(true, cx)),
                            )
                            .children(sliders)
                            .child(self.render_code(cx))
                            .child(div().h(px(1.)).bg(theme.border))
                            .child(self.render_own_colors(cx)),
                    ),
            )
            .child(Self::render_buttons(cx))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AnyWindowHandle, TestAppContext};

    use super::*;
    use crate::test_app::{TestApp, bounds, click, close, view};

    fn color(app: &TestApp, note: usize, cx: &mut TestAppContext) -> NoteColor {
        app.state.read_with(cx, |state, _| {
            state.note(app.notes[note]).expect("the note exists").color
        })
    }

    fn own_colors(app: &TestApp, cx: &mut TestAppContext) -> Vec<Rgb> {
        app.state
            .read_with(cx, |state, _| state.config().own_colors.clone())
    }

    fn editor_window(app: &TestApp, cx: &mut TestAppContext) -> Option<AnyWindowHandle> {
        app.state
            .read_with(cx, |state, _| state.windows.color_editor_window)
    }

    /// Opens the window from a tile of the note, the way a user does.
    fn open(app: &TestApp, note: usize, cx: &mut TestAppContext) -> AnyWindowHandle {
        let tile = app.open_tile(app.notes[note], cx);
        for target in ["color-orb", "swatch-custom"] {
            let target = bounds(tile, target, cx).expect("drawn");
            click(tile, target.center(), cx);
        }
        cx.run_until_parked();
        editor_window(app, cx).expect("the window opened")
    }

    fn type_code(window: AnyWindowHandle, code: &str, cx: &mut TestAppContext) {
        let field = bounds(window, "color-code", cx).expect("drawn");
        click(window, field.center(), cx);
        cx.simulate_keystrokes(window, "secondary-a");
        cx.simulate_input(window, code);
    }

    #[gpui_kit::test]
    fn a_slider_colors_the_note_and_the_color_joins_the_palette(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open(&app, 0, cx);
        let editor = view::<ColorEditor>(window, cx);
        let start = editor.read_with(cx, |editor, _| editor.mixed);
        // A slider takes the arrow keys, and that for the hue is the first one.
        let slider = editor.read_with(cx, |editor, _| editor.sliders[0].1.clone());
        cx.update_window(window, |_, window, cx| {
            slider.update(cx, |slider, cx| slider.step_thumb(false, 1., window, cx));
        })
        .expect("window");
        cx.run_until_parked();
        let made = editor.read_with(cx, |editor, _| {
            assert!(editor.mixed.h > start.h, "{:?} {start:?}", editor.mixed);
            assert_eq!((editor.mixed.s, editor.mixed.l), (start.s, start.l));
            editor.color()
        });
        assert_eq!(color(&app, 0, cx), NoteColor::Custom(made));
        assert_eq!(own_colors(&app, cx), [], "only once the user is done");
        // What the window shows goes with it, unless somebody else holds it.
        drop((editor, slider));

        let done = bounds(window, "color-done", cx).expect("drawn");
        click(window, done.center(), cx);
        cx.run_until_parked();
        assert_eq!(editor_window(&app, cx), None);
        assert_eq!(color(&app, 0, cx), NoteColor::Custom(made));
        assert_eq!(own_colors(&app, cx), [made]);
    }

    #[gpui_kit::test]
    fn cancel_gives_the_note_its_former_color_back(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open(&app, 0, cx);
        type_code(window, "#00b8d9", cx);
        assert_eq!(color(&app, 0, cx).to_string(), "#00b8d9");
        cx.simulate_keystrokes(window, "escape");
        cx.run_until_parked();
        assert_eq!(editor_window(&app, cx), None);
        assert_eq!(color(&app, 0, cx), NoteColor::Yellow);
        assert_eq!(own_colors(&app, cx), []);
    }

    #[gpui_kit::test]
    fn looking_at_the_sliders_changes_nothing(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open(&app, 0, cx);
        close(window, cx);
        assert_eq!(color(&app, 0, cx), NoteColor::Yellow);
        assert_eq!(own_colors(&app, cx), []);
    }

    #[gpui_kit::test]
    fn codes_are_taken_once_they_are_complete(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open(&app, 0, cx);
        let editor = view::<ColorEditor>(window, cx);
        let code = |cx: &mut TestAppContext| {
            editor.read_with(cx, |editor, cx| editor.code.read(cx).value().to_string())
        };
        type_code(window, "#f80", cx);
        assert_eq!(color(&app, 0, cx), NoteColor::Yellow, "it may go on");
        cx.simulate_keystrokes(window, "enter");
        assert_eq!(color(&app, 0, cx).to_string(), "#ff8800");
        assert_eq!(code(cx), "#ff8800", "written in full");

        type_code(window, "7C3AED", cx);
        assert_eq!(color(&app, 0, cx).to_string(), "#7c3aed");
        type_code(window, "plaid", cx);
        cx.simulate_keystrokes(window, "enter");
        assert_eq!(color(&app, 0, cx).to_string(), "#7c3aed");
        assert_eq!(code(cx), "#7c3aed", "as it was");
    }

    #[gpui_kit::test]
    fn the_window_turns_to_the_note_it_is_opened_for(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first", "second"], cx);
        let window = open(&app, 0, cx);
        type_code(window, "#00b8d9", cx);
        assert_eq!(open(&app, 1, cx), window);
        type_code(window, "#7c3aed", cx);
        cx.simulate_keystrokes(window, "escape");
        cx.run_until_parked();
        assert_eq!(color(&app, 0, cx).to_string(), "#00b8d9", "left as it was");
        assert_eq!(color(&app, 1, cx), NoteColor::Yellow);
        assert_eq!(own_colors(&app, cx), [Rgb::from_u32(0x00B8D9)]);
    }

    #[gpui_kit::test]
    fn the_window_closes_with_its_note(cx: &mut TestAppContext) {
        let app = TestApp::start(&["first", "second"], cx);
        open(&app, 0, cx);
        app.delete_elsewhere(app.notes[1], cx);
        assert!(editor_window(&app, cx).is_some());
        app.delete_elsewhere(app.notes[0], cx);
        assert_eq!(editor_window(&app, cx), None);
    }

    #[gpui_kit::test]
    fn a_gray_leaves_the_hue_where_it_was(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open(&app, 0, cx);
        let editor = view::<ColorEditor>(window, cx);
        type_code(window, "#00b8d9", cx);
        let before = editor.read_with(cx, |editor, _| editor.mixed.h);
        type_code(window, "#808080", cx);
        assert_eq!(color(&app, 0, cx).to_string(), "#808080");
        editor.read_with(cx, |editor, _| assert_eq!(editor.mixed.h, before));
    }

    #[test]
    fn sliders_go_all_the_way() {
        let color = hsla(0.3, 0.4, 0.6, 1.);
        for part in Part::ALL {
            for value in [0., part.value(color), part.end()] {
                let moved = part.with_value(color, value);
                assert!((part.value(moved) - value).abs() < 0.001, "{part:?}");
            }
        }
    }
}
