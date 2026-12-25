//! What the user sees of updates: a group in the settings, where everything about
//! them is done, and a hint in the main window's status bar that leads there.

use floret_core::i18n::TextKey;
use floret_update::{NotReplaceable, release_page};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::setting::{SettingField, SettingGroup, SettingItem};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Styled as _, div,
};

use crate::assets::Lucide;
use crate::text::{AppText, tr, tr_app, tr_app_fmt};
use crate::updates::{Asked, UpdateStatus, Updates};
use crate::views::settings::{SettingsPage, WIDE_FIELD, open_settings_window_at, switch_item};

/// Looks for a new version and shows the settings, where the answer appears.
pub(crate) fn check_for_updates(cx: &mut App) {
    open_settings_window_at(SettingsPage::General, cx);
    Updates::global(cx).update(cx, |updates, cx| updates.check(Asked::ByTheUser, cx));
}

/// The settings group: this version, what is known about a newer one, and what to
/// do about it.
pub(crate) fn updates_group(cx: &App) -> SettingGroup {
    let updates = Updates::global(cx).read(cx);
    let automatic = switch_item(
        tr_app(cx, AppText::CheckAutomatically),
        |c| c.check_for_updates,
        |c, v| c.check_for_updates = v,
        floret_core::config::AppConfig::default().check_for_updates,
    )
    .description(tr_app(cx, AppText::CheckAutomaticallyHint));
    // See `updates::run_in_background`.
    let never_asks = updates.obstacle() == Some(&NotReplaceable::NotPackaged);
    let version = SettingItem::new(
        format!("{} {}", floret_core::APP_NAME, floret_core::VERSION),
        SettingField::render(|_, _, cx| buttons(cx)),
    )
    .layout(WIDE_FIELD);
    SettingGroup::new()
        .title(tr_app(cx, AppText::Updates))
        .item(match summary(updates, cx) {
            Some(summary) => version.description(summary),
            None => version,
        })
        .item(automatic.disabled(never_asks))
}

/// What is known about a newer version, in a sentence or two.
fn summary(updates: &Updates, cx: &App) -> Option<SharedString> {
    let with =
        |text, version: &dyn std::fmt::Display| tr_app_fmt(cx, text, &[("version", version)]);
    let text = match updates.status() {
        UpdateStatus::Unknown => return None,
        UpdateStatus::Checking => tr_app(cx, AppText::CheckingForUpdates).to_owned(),
        UpdateStatus::UpToDate => tr_app(cx, AppText::UpToDate).to_owned(),
        UpdateStatus::Available(release) => {
            let reason = match (updates.obstacle(), &release.package) {
                (None, Some(package)) => {
                    let size = format!("{:.0}", (package.size as f64 / 1e6).max(1.));
                    return Some(
                        tr_app_fmt(
                            cx,
                            AppText::UpdateAvailable,
                            &[("version", &release.version), ("size", &size)],
                        )
                        .into(),
                    );
                }
                (None, None) => AppText::UpdateNoPackage,
                (Some(NotReplaceable::NotPackaged), _) => AppText::UpdateNotPackaged,
                (Some(NotReplaceable::Translocated), _) => AppText::UpdateTranslocated,
                (Some(NotReplaceable::UnknownLayout(_) | NotReplaceable::ReadOnly(_)), _) => {
                    AppText::UpdateNotWritable
                }
            };
            let available = with(AppText::UpdateAvailableByHand, &release.version);
            // Full-width punctuation needs no space after it.
            let space = if available.is_ascii() { " " } else { "" };
            format!("{available}{space}{}", tr_app(cx, reason))
        }
        UpdateStatus::Downloading(release, transfer) => {
            let size = release.package.as_ref().map_or(0, |package| package.size);
            let percent = transfer.received() * 100 / size.max(1);
            tr_app_fmt(
                cx,
                AppText::UpdateDownloading,
                &[("version", &release.version), ("percent", &percent)],
            )
        }
        UpdateStatus::Ready(release) => with(AppText::UpdateReady, &release.version),
        UpdateStatus::Installing(release) => with(AppText::UpdateInstalling, &release.version),
        UpdateStatus::Failed(release, error) => {
            let text = if release.is_some() {
                AppText::UpdateFailed
            } else {
                AppText::UpdateCheckFailed
            };
            tr_app_fmt(cx, text, &[("error", error)])
        }
    };
    Some(text.into())
}

fn buttons(cx: &App) -> impl IntoElement + use<> {
    let updates = Updates::global(cx).read(cx);
    let button = |id: &'static str, text| Button::new(id).label(tr_app(cx, text)).small();
    let page = |id, text, version: Option<&floret_update::Version>| {
        let url = release_page(version);
        button(id, text)
            .outline()
            .on_click(move |_, _, cx| cx.open_url(&url))
    };
    let row = h_flex().gap_2().flex_wrap();
    match updates.status() {
        UpdateStatus::Available(release) => {
            let can_install = updates.obstacle().is_none() && release.package.is_some();
            row.when(can_install, |row| {
                row.child(
                    button("update-download", AppText::UpdateNow)
                        .icon(Lucide::Download)
                        .primary()
                        .on_click(|_, _, cx| act(cx, Updates::download)),
                )
                .child(page(
                    "update-notes",
                    AppText::WhatsNew,
                    Some(&release.version),
                ))
            })
            .when(!can_install, |row| {
                row.child(page(
                    "update-page",
                    AppText::OpenDownloadPage,
                    Some(&release.version),
                ))
            })
        }
        UpdateStatus::Downloading(..) => row.child(
            Button::new("update-cancel")
                .label(tr(cx, TextKey::Cancel))
                .outline()
                .small()
                .on_click(|_, _, cx| act(cx, |updates, _| updates.cancel_download())),
        ),
        UpdateStatus::Ready(release) => row
            .child(
                button("update-restart", AppText::RestartNow)
                    .icon(Lucide::RotateCcw)
                    .primary()
                    .on_click(|_, _, cx| act(cx, Updates::restart)),
            )
            .child(page(
                "update-notes",
                AppText::WhatsNew,
                Some(&release.version),
            )),
        UpdateStatus::Installing(_) => row.child(
            button("update-restart", AppText::RestartNow)
                .primary()
                .loading(true)
                .disabled(true),
        ),
        UpdateStatus::Failed(Some(_), _) => row
            .child(
                button("update-download", AppText::TryAgain)
                    .primary()
                    .on_click(|_, _, cx| act(cx, Updates::download)),
            )
            .child(page("update-page", AppText::OpenDownloadPage, None)),
        status @ (UpdateStatus::Unknown
        | UpdateStatus::Checking
        | UpdateStatus::UpToDate
        | UpdateStatus::Failed(None, _)) => row.child(
            button("update-check", AppText::CheckNow)
                .outline()
                .loading(matches!(status, UpdateStatus::Checking))
                .on_click(|_, _, cx| {
                    act(cx, |updates, cx| updates.check(Asked::ByTheUser, cx));
                }),
        ),
    }
}

fn act(cx: &mut App, action: impl FnOnce(&mut Updates, &mut gpui_kit::Context<Updates>)) {
    Updates::global(cx).update(cx, action);
}

/// The hint in the main window's status bar, if there is something to do.
pub(crate) fn status_bar_hint(cx: &App) -> Option<impl IntoElement + use<>> {
    let text = match Updates::global(cx).read(cx).status() {
        UpdateStatus::Available(_) => AppText::UpdateHint,
        UpdateStatus::Ready(_) => AppText::UpdateHintReady,
        _ => return None,
    };
    Some(
        div()
            .flex_none()
            .debug_selector(|| "update-hint".into())
            .child(
                Button::new("update-hint")
                    .icon(Lucide::Download)
                    .label(tr_app(cx, text))
                    .ghost()
                    .xsmall()
                    .on_click(|_, _, cx| open_settings_window_at(SettingsPage::General, cx)),
            ),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use floret_core::i18n::Locale;
    use floret_update::UpdateError;
    use gpui_kit::TestAppContext;

    use super::*;
    use crate::test_app::{TestApp, bounds, click};
    use crate::updates::testing::{release, set_status};

    fn shown(cx: &mut TestAppContext) -> String {
        cx.update(|cx| {
            let updates = Updates::global(cx).read(cx);
            summary(updates, cx).unwrap_or_default().to_string()
        })
    }

    #[gpui_kit::test]
    fn the_status_bar_leads_to_the_settings(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let main = app.open_main(cx);
        assert_eq!(bounds(main, "update-hint", cx), None);

        set_status(UpdateStatus::UpToDate, cx);
        assert_eq!(bounds(main, "update-hint", cx), None);

        set_status(UpdateStatus::Available(release("99.0.0")), cx);
        let hint = bounds(main, "update-hint", cx).expect("the hint is shown");
        click(main, hint.center(), cx);
        cx.run_until_parked();
        let settings = app
            .state
            .read_with(cx, |state, _| state.windows.settings_window);
        assert!(settings.is_some(), "the settings opened");
    }

    #[gpui_kit::test]
    fn every_status_is_explained_in_every_language(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let error = Arc::new(UpdateError::Damaged);
        let statuses = [
            (UpdateStatus::Checking, ""),
            (UpdateStatus::UpToDate, ""),
            (UpdateStatus::Available(release("99.0.0")), "99.0.0"),
            (
                UpdateStatus::Downloading(release("99.0.0"), Arc::default()),
                "0%",
            ),
            (UpdateStatus::Ready(release("99.0.0")), "99.0.0"),
            (UpdateStatus::Installing(release("99.0.0")), "99.0.0"),
            (UpdateStatus::Failed(None, error.clone()), "released"),
            (
                UpdateStatus::Failed(Some(release("99.0.0")), error),
                "released",
            ),
        ];
        for locale in Locale::ALL {
            app.state.update(cx, |state, cx| {
                let config = floret_core::config::AppConfig {
                    locale: Some(locale),
                    ..state.config().clone()
                };
                assert!(state.save_config(&config, cx));
            });
            for (status, expected) in &statuses {
                set_status(status.clone(), cx);
                let shown = shown(cx);
                assert!(!shown.is_empty(), "{status:?}");
                assert!(shown.contains(expected), "{locale:?}: {shown}");
                assert!(!shown.contains('{'), "{shown}");
            }
        }
    }

    #[gpui_kit::test]
    fn a_copy_that_cannot_replace_itself_says_what_to_do(cx: &mut TestAppContext) {
        // Tests are not built as a package.
        let _app = TestApp::start(&["note"], cx);
        set_status(UpdateStatus::Available(release("99.0.0")), cx);
        let shown = shown(cx);
        assert_eq!(
            shown,
            "Version 99.0.0 is available. This copy was not installed from one of Floret's \
             packages, so please update it the way you got it."
        );
    }
}
