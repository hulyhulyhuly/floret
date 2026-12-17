//! The About window: emblem, version, tagline, license, source and credits.

use std::f32::consts::TAU;

use floret_core::i18n::TextKey;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, StyledExt as _, TitleBar, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Div, IntoElement, ParentElement as _, Render, Styled as _,
    Window, div, px, size,
};

use crate::assets::Lucide;
use crate::state::WindowSlot;
use crate::text::{AppText, tr, tr_app, tr_fmt};
use crate::theme::{blossom_heart, blossom_petal};
use crate::views::widgets::title_bar_controls;
use crate::views::{centered_window_options, open_in_slot};

/// Where the source lives; from the workspace manifest.
const REPOSITORY_URL: &str = env!("CARGO_PKG_REPOSITORY");
const LICENSE_URL: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/LICENSE");
/// The project whose design Floret's look follows (MIT licensed).
const FLORAL_NOTEPAPER_URL: &str = "https://github.com/Achilng/floral-notepaper";
const TECH_BADGES: [&str; 3] = ["Pure Rust", "GPUI", "Zero WebView"];

/// Opens the About window, or focuses it.
pub fn open_about_window(cx: &mut App) {
    let mut options = centered_window_options(420., 520., size(380., 480.), cx);
    options.is_resizable = false;
    options.is_minimizable = false;
    open_in_slot(WindowSlot::About, options, cx, |window, cx| {
        window.set_window_title(&format!(
            "{} {}",
            tr(cx, TextKey::SettingsAbout),
            floret_core::APP_NAME
        ));
        cx.new(|_| AboutView)
    });
}

pub struct AboutView;

/// Floret's blossom drawn with GPUI shapes: five amber petals around a
/// cream heart, on a soft halo.
fn emblem() -> Div {
    const SIZE: f32 = 88.;
    const PETAL: f32 = 34.;
    const ORBIT: f32 = 19.;
    let center = SIZE / 2.;
    let petals = (0..5).map(|index| {
        let angle = -TAU / 4. + TAU * index as f32 / 5.;
        div()
            .absolute()
            .left(px(center + ORBIT * angle.cos() - PETAL / 2.))
            .top(px(center + ORBIT * angle.sin() - PETAL / 2.))
            .size(px(PETAL))
            .rounded_full()
            .bg(blossom_petal().opacity(0.92))
    });
    div()
        .relative()
        .flex_none()
        .size(px(SIZE))
        .rounded_full()
        .bg(blossom_petal().opacity(0.12))
        .children(petals)
        .child(
            div()
                .absolute()
                .left(px(center - 13.))
                .top(px(center - 13.))
                .size(px(26.))
                .rounded_full()
                .bg(blossom_heart())
                .border_2()
                .border_color(blossom_petal()),
        )
}

fn link_button(id: &'static str, icon: Lucide, label: &str, url: &'static str) -> Button {
    Button::new(id)
        .icon(icon)
        .label(label.to_owned())
        .ghost()
        .small()
        .on_click(move |_, _, cx| cx.open_url(url))
}

impl Render for AboutView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let badge = |label: &'static str| {
            div()
                .px_2()
                .py_0p5()
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary)
                .text_xs()
                .text_color(theme.secondary_foreground)
                .child(label)
        };

        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                // A fixed-size dialog: only a close button (the default
                // controls would show minimize and maximize regardless).
                // macOS keeps its native traffic lights instead.
                TitleBar::new()
                    .window_controls(false)
                    .when(!cfg!(target_os = "macos"), |this| {
                        this.child(div().flex_1()).child(
                            title_bar_controls().pr_1().child(
                                Button::new("about-close")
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
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .px_8()
                    .pb_6()
                    .text_center()
                    .child(emblem())
                    .child(
                        div()
                            .pt_2()
                            .text_2xl()
                            .font_semibold()
                            .child(floret_core::APP_NAME),
                    )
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
                    .child(div().text_sm().child(tr_app(cx, AppText::AboutTagline)))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .justify_center()
                            .children(TECH_BADGES.map(badge)),
                    )
                    .child(
                        h_flex()
                            .pt_1()
                            .gap_1()
                            .justify_center()
                            .child(link_button(
                                "about-source",
                                Lucide::Github,
                                tr(cx, TextKey::AboutSourceCode),
                                REPOSITORY_URL,
                            ))
                            .child(link_button(
                                "about-license",
                                Lucide::Scale,
                                &format!("MIT {}", tr_app(cx, AppText::AboutLicenseLink)),
                                LICENSE_URL,
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tr(cx, TextKey::AboutLicense)),
                    )
                    .child(div().w(px(220.)).h(px(1.)).my_2().bg(theme.border))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child(tr_app(cx, AppText::AboutAcknowledgements)),
                    )
                    .child(
                        div()
                            .max_w(px(320.))
                            .text_xs()
                            .child(tr_app(cx, AppText::AboutFloralCredit)),
                    )
                    .child(link_button(
                        "about-floral",
                        Lucide::Heart,
                        "Achilng/floral-notepaper",
                        FLORAL_NOTEPAPER_URL,
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_point_at_the_projects() {
        assert_eq!(REPOSITORY_URL, "https://github.com/hulyhulyhuly/floret");
        assert!(LICENSE_URL.starts_with(REPOSITORY_URL));
        assert!(FLORAL_NOTEPAPER_URL.ends_with("Achilng/floral-notepaper"));
    }
}
