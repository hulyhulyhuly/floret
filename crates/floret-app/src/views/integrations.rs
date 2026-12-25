//! The settings page for using Floret from outside: the command line and AI
//! tools. [`crate::integrations`] knows how they are set up.

use floret_platform::ai_clients::{AiClient, ClientStatus, config_snippet};
use floret_platform::command_line::{CommandLineStatus, PathAdvice, Reach};
use gpui_kit::component::button::Button;
use gpui_kit::component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui_kit::{
    App, Context, InteractiveElement as _, ParentElement as _, SharedString, Styled as _, div,
};

use crate::assets::Lucide;
use crate::integrations::{Action, Integration, Integrations};
use crate::text::{AppText, tr_app, tr_app_fmt};
use crate::views::note_actions::copy_text;
use crate::views::settings::WIDE_FIELD;

pub(crate) fn integrations_page(cx: &App) -> SettingPage {
    let integrations = Integrations::global(cx).read(cx);
    let page = SettingPage::new(tr_app(cx, AppText::Integrations))
        .icon(Icon::new(Lucide::Blocks))
        .resettable(false);
    if let Some(Err(error)) = integrations.cli() {
        let text = tr_app_fmt(cx, AppText::CliMissing, &[("error", error)]);
        // A page without a group is not shown at all.
        return page.group(
            SettingGroup::new().item(SettingItem::render(move |_, _, cx| {
                div()
                    .debug_selector(|| "cli-missing".into())
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(text.clone())
            })),
        );
    }
    page.group(command_line_group(integrations, cx))
        .group(ai_tools_group(integrations, cx))
}

fn command_line_group(integrations: &Integrations, cx: &App) -> SettingGroup {
    let command_line = integrations.command_line();
    let row = Row::new("command-line", command_line, cx, command_line_state);
    let group = SettingGroup::new()
        .title(tr_app(cx, AppText::CommandLine))
        .description(tr_app(cx, AppText::CommandLineHint))
        .item(row.item("floret-cli", Integrations::set_up_command_line));
    match command_line.status().map(|status| &status.reach) {
        Some(Reach::FolderNotOnPath(advice)) => group.item(path_line_item(advice, cx)),
        _ => group,
    }
}

fn ai_tools_group(integrations: &Integrations, cx: &App) -> SettingGroup {
    let clients = AiClient::ALL.map(|client| {
        Row::new(client.id(), integrations.client(client), cx, client_state).item(
            client.display_name(),
            move |integrations, action, cx| {
                integrations.set_up_client(client, action, cx);
            },
        )
    });
    let others = SettingItem::new(
        tr_app(cx, AppText::OtherAiTools),
        SettingField::render(|_, _, cx| {
            div()
                .debug_selector(|| "copy-mcp-config".into())
                .child(copy_button("copy-mcp-config", cx, |cx| {
                    let integrations = Integrations::global(cx).read(cx);
                    integrations.cli()?.ok().map(config_snippet)
                }))
        }),
    )
    .description(tr_app(cx, AppText::OtherAiToolsHint));
    SettingGroup::new()
        .title(tr_app(cx, AppText::AiTools))
        .description(tr_app(cx, AppText::AiToolsHint))
        .items(clients)
        .item(others)
}

/// How an integration is set up, in words, and the button that changes it, if
/// there is something to change.
type State = (String, Option<(Action, AppText)>);

fn command_line_state(status: &CommandLineStatus, cx: &App) -> State {
    let text = match &status.reach {
        Reach::ThisProgram => tr_app(cx, AppText::CommandLineReady).to_owned(),
        Reach::OtherProgram(path) => {
            tr_app_fmt(cx, AppText::CommandLineOther, &[("path", &path.display())])
        }
        Reach::FolderNotOnPath(advice) => tr_app_fmt(
            cx,
            AppText::CommandLineFolder,
            &[("folder", &advice.folder.display())],
        ),
        Reach::Nowhere => tr_app(cx, AppText::CommandLineNowhere).to_owned(),
    };
    let button = match (&status.entry, &status.reach) {
        (Some(_), _) => Some((Action::Remove, AppText::RemoveFromPath)),
        // The user took care of it, and can only undo that themselves.
        (None, Reach::ThisProgram) => None,
        (None, _) => Some((Action::Add, AppText::AddToPath)),
    };
    (text, button)
}

fn client_state(status: &ClientStatus, cx: &App) -> State {
    let connect = Some((Action::Add, AppText::Connect));
    let (text, button) = match status {
        ClientStatus::NotInstalled => (AppText::ClientNotInstalled, None),
        ClientStatus::NotRegistered => (AppText::ClientNotConnected, connect),
        ClientStatus::Registered => (
            AppText::ClientConnected,
            Some((Action::Remove, AppText::Disconnect)),
        ),
        ClientStatus::RegisteredElsewhere { command } => {
            let text = tr_app_fmt(cx, AppText::ClientElsewhere, &[("command", command)]);
            return (text, connect);
        }
    };
    (tr_app(cx, text).to_owned(), button)
}

/// What a row of the page shows of an integration.
struct Row {
    id: &'static str,
    text: SharedString,
    button: Option<(Action, AppText)>,
    is_changing: bool,
}

impl Row {
    fn new<S>(
        id: &'static str,
        integration: &Integration<S>,
        cx: &App,
        describe: impl FnOnce(&S, &App) -> State,
    ) -> Self {
        let (text, button) = match integration.status() {
            Some(status) => describe(status, cx),
            None if integration.error().is_some() => {
                (String::new(), Some((Action::Look, AppText::TryAgain)))
            }
            None => (tr_app(cx, AppText::IntegrationChecking).to_owned(), None),
        };
        // The reason of a failure matters more than what is the case since.
        let text = match integration.error() {
            Some(error) => tr_app_fmt(cx, AppText::ActionFailed, &[("error", error)]),
            None => text,
        };
        Self {
            id,
            text: text.into(),
            button,
            is_changing: integration.is_changing(),
        }
    }

    fn item(
        self,
        title: &'static str,
        set_up: impl Fn(&mut Integrations, Action, &mut Context<Integrations>) + Copy + 'static,
    ) -> SettingItem {
        let Self {
            id,
            text,
            button,
            is_changing,
        } = self;
        let field = SettingField::render(move |_, _, cx| {
            div()
                .debug_selector(move || id.into())
                .children(button.map(|(action, label)| {
                    Button::new(id)
                        .label(tr_app(cx, label))
                        .outline()
                        .small()
                        .loading(is_changing)
                        .on_click(move |_, _, cx| {
                            Integrations::global(cx)
                                .update(cx, |integrations, cx| set_up(integrations, action, cx));
                        })
                }))
        });
        SettingItem::new(title, field).description(text)
    }
}

/// The line that puts the folder of the command on the `PATH` of the user's
/// shell, which Floret leaves to them.
fn path_line_item(advice: &PathAdvice, cx: &App) -> SettingItem {
    let title = match advice.file {
        Some(file) => tr_app_fmt(cx, AppText::PathLineForFile, &[("file", &file)]),
        None => tr_app(cx, AppText::PathLineOnce).to_owned(),
    };
    let line = SharedString::from(&advice.line);
    let field = SettingField::render(move |_, _, cx| {
        let theme = cx.theme();
        let copied = line.to_string();
        h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py_1()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .text_sm()
                    .child(line.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .debug_selector(|| "copy-path-line".into())
                    .child(copy_button("copy-path-line", cx, move |_| {
                        Some(copied.clone())
                    })),
            )
    });
    SettingItem::new(title, field).layout(WIDE_FIELD)
}

fn copy_button(
    id: &'static str,
    cx: &App,
    text: impl Fn(&App) -> Option<String> + 'static,
) -> Button {
    Button::new(id)
        .icon(Lucide::Copy)
        .label(tr_app(cx, AppText::Copy))
        .outline()
        .small()
        .on_click(move |_, _, cx| {
            if let Some(text) = text(cx) {
                copy_text(&text, cx);
            }
        })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use floret_core::config::AppConfig;
    use floret_core::i18n::Locale;
    use gpui_kit::{AnyWindowHandle, Bounds, Pixels, TestAppContext, px, size};

    use super::*;
    use crate::integrations::testing::{install_without_cli, set_client, set_command_line};
    use crate::test_app::{TestApp, bounds, click, resize};
    use crate::views::settings::{SettingsPage, open_settings_window_at};

    fn advice(file: Option<&'static str>) -> PathAdvice {
        PathAdvice {
            folder: "/home/somebody/.local/bin".into(),
            line: r#"export PATH="$HOME/.local/bin:$PATH""#.to_owned(),
            file,
        }
    }

    fn long_path() -> PathBuf {
        ["C:\\Users\\somebody\\AppData\\Local"]
            .into_iter()
            .chain(["Programs\\Floret of an earlier version"; 4])
            .chain(["floret-cli.exe"])
            .collect()
    }

    /// Every status a command line can have, with what the page offers for it.
    fn command_line_statuses() -> Vec<(CommandLineStatus, Option<Action>)> {
        let entry = || Some("/some/folder".into());
        [
            (Reach::ThisProgram, entry(), Some(Action::Remove)),
            (Reach::ThisProgram, None, None),
            (
                Reach::OtherProgram(long_path()),
                entry(),
                Some(Action::Remove),
            ),
            (Reach::OtherProgram(long_path()), None, Some(Action::Add)),
            (
                Reach::FolderNotOnPath(advice(Some("~/.zshrc"))),
                entry(),
                Some(Action::Remove),
            ),
            (
                Reach::FolderNotOnPath(advice(None)),
                entry(),
                Some(Action::Remove),
            ),
            (Reach::Nowhere, None, Some(Action::Add)),
        ]
        .into_iter()
        .map(|(reach, entry, offered)| (CommandLineStatus { reach, entry }, offered))
        .collect()
    }

    fn client_statuses() -> Vec<(ClientStatus, Option<Action>)> {
        let elsewhere = ClientStatus::RegisteredElsewhere {
            command: format!("{} mcp", long_path().display()),
        };
        vec![
            (ClientStatus::NotInstalled, None),
            (ClientStatus::NotRegistered, Some(Action::Add)),
            (ClientStatus::Registered, Some(Action::Remove)),
            (elsewhere, Some(Action::Add)),
        ]
    }

    fn open_page(page: SettingsPage, app: &TestApp, cx: &mut TestAppContext) -> AnyWindowHandle {
        cx.update(|cx| open_settings_window_at(page, cx));
        cx.run_until_parked();
        app.state
            .read_with(cx, |state, _| state.windows.settings_window)
            .expect("the settings opened")
    }

    #[gpui_kit::test]
    fn every_status_is_explained_in_every_language(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        for locale in Locale::ALL {
            app.state.update(cx, |state, cx| {
                let config = AppConfig {
                    locale: Some(locale),
                    ..state.config().clone()
                };
                assert!(state.save_config(&config, cx));
            });
            cx.update(|cx| {
                let states = command_line_statuses()
                    .iter()
                    .map(|(status, offered)| (command_line_state(status, cx), *offered))
                    .chain(
                        client_statuses()
                            .iter()
                            .map(|(status, offered)| (client_state(status, cx), *offered)),
                    )
                    .collect::<Vec<_>>();
                for ((text, button), offered) in states {
                    assert!(!text.is_empty());
                    assert!(!text.contains('{'), "{text}");
                    assert_eq!(button.map(|(action, _)| action), offered, "{text}");
                }
            });
        }
    }

    #[gpui_kit::test]
    fn the_page_looks_each_time_it_is_opened(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let reach = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let integrations = Integrations::global(cx).read(cx);
                let status = integrations.command_line().status();
                status.map(|status| status.reach.clone())
            })
        };
        let ready = CommandLineStatus {
            reach: Reach::ThisProgram,
            entry: None,
        };
        open_page(SettingsPage::General, &app, cx);
        assert_eq!(reach(cx), None, "no program is run without need");

        open_page(SettingsPage::Integrations, &app, cx);
        assert_eq!(reach(cx), Some(Reach::Nowhere));

        // Drawing the page again is no reason to look again.
        set_command_line(ready, cx);
        assert_eq!(reach(cx), Some(Reach::ThisProgram));

        open_page(SettingsPage::Storage, &app, cx);
        assert_eq!(reach(cx), Some(Reach::ThisProgram));
        open_page(SettingsPage::Integrations, &app, cx);
        assert_eq!(reach(cx), Some(Reach::Nowhere));
    }

    #[gpui_kit::test]
    fn settings_opened_on_the_page_look_at_once(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        open_page(SettingsPage::Integrations, &app, cx);
        cx.update(|cx| {
            let integrations = Integrations::global(cx).read(cx);
            assert!(integrations.command_line().status().is_some());
        });
    }

    #[gpui_kit::test]
    fn a_missing_program_is_all_the_page_talks_about(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        cx.update(install_without_cli);
        let window = open_page(SettingsPage::Integrations, &app, cx);
        assert!(bounds(window, "cli-missing", cx).is_some());
        assert_eq!(bounds(window, "command-line", cx), None);
    }

    #[gpui_kit::test]
    fn the_configuration_for_other_tools_is_copied(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_page(SettingsPage::Integrations, &app, cx);
        resize(window, size(px(820.), px(3000.)), cx);
        let button = bounds(window, "copy-mcp-config", cx).expect("drawn");
        click(window, button.center(), cx);
        cx.run_until_parked();
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("copied");
        assert!(copied.contains("mcpServers") && copied.contains("floret-cli"));
    }

    /// Paths can be long, and a button must not be pushed out by them.
    #[gpui_kit::test]
    fn every_button_stays_in_the_window(cx: &mut TestAppContext) {
        let app = TestApp::start(&["note"], cx);
        let window = open_page(SettingsPage::Integrations, &app, cx);
        let command_line = command_line_statuses();
        let clients = client_statuses();
        for scale in [1., 1.5, 2.] {
            app.zoom(scale, cx);
            for width in [px(620.), px(820.)] {
                resize(window, size(width, px(4000.)), cx);
                let check = |selector: &'static str, cx: &mut TestAppContext| {
                    let button: Bounds<Pixels> = bounds(window, selector, cx).expect("drawn");
                    assert!(
                        button.right() < width && button.left() > px(0.),
                        "{selector} at {scale}: {button:?} in {width:?}"
                    );
                };
                for (status, _) in &command_line {
                    set_command_line(status.clone(), cx);
                    check("command-line", cx);
                    if matches!(status.reach, Reach::FolderNotOnPath(_)) {
                        check("copy-path-line", cx);
                    }
                }
                for (status, _) in &clients {
                    set_client(AiClient::Codex, status.clone(), cx);
                    check("codex", cx);
                }
                check("copy-mcp-config", cx);
            }
        }
    }
}
