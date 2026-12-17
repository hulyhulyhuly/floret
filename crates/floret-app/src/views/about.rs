//! The About window.

use floret_core::i18n::TextKey;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, TitleBar, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, Window,
    div, px, size,
};

use crate::assets::Lucide;
use crate::state::WindowSlot;
use crate::text::{tr, tr_fmt};
use crate::theme::{blossom_heart, blossom_petal};
use crate::views::{centered_window_options, open_in_slot};

/// Where the source lives; from the workspace manifest.
const REPOSITORY_URL: &str = env!("CARGO_PKG_REPOSITORY");

/// Opens the About window, or focuses it.
pub fn open_about_window(cx: &mut App) {
    let mut options = centered_window_options(380., 360., size(320., 300.), cx);
    options.is_resizable = false;
    open_in_slot(WindowSlot::About, options, cx, |window, cx| {
        window.set_window_title(floret_core::APP_NAME);
        cx.new(|_| AboutView)
    });
}

pub struct AboutView;

impl Render for AboutView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(TitleBar::new())
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .px_6()
                    .pb_6()
                    .text_center()
                    .child(
                        div()
                            .size(px(64.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(blossom_heart())
                            .text_color(blossom_petal())
                            .child(Icon::new(Lucide::Flower2).size(px(36.))),
                    )
                    .child(div().text_xl().font_semibold().child(floret_core::APP_NAME))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(tr_fmt(
                                cx,
                                TextKey::AboutVersion,
                                &[("version", &floret_core::VERSION)],
                            )),
                    )
                    .child(div().text_sm().child(tr(cx, TextKey::AboutDescription)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tr(cx, TextKey::AboutAttribution)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tr(cx, TextKey::AboutLicense)),
                    )
                    .child(
                        Button::new("source-code")
                            .icon(Lucide::Code)
                            .label(tr(cx, TextKey::AboutSourceCode))
                            .small()
                            .ghost()
                            .on_click(|_, _, cx| cx.open_url(REPOSITORY_URL)),
                    ),
            )
    }
}
