//! How Floret is used from outside: whether terminals know `floret-cli`, and
//! which AI tools are connected to it.
//!
//! `floret-platform` finds out and makes changes. It runs other programs for
//! that, which takes seconds, so it happens on background threads.
//! [`Integrations`] knows how far it is, for [`crate::views::integrations`] to
//! show.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use floret_platform::Result;
use floret_platform::ai_clients::{AiClient, AiClients, ClientStatus};
use floret_platform::command_line::{CommandLine, CommandLineStatus};
use floret_platform::environment::{UserEnvironment, bundled_cli};
use gpui_kit::{App, AppContext as _, Context, Entity, Global, SharedString, Task};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Only finds out how it is set up.
    Look,
    Add,
    Remove,
}

/// One thing that can be set up, as far as it is known.
pub struct Integration<S> {
    /// The last answer; it stays while a new one is on its way.
    status: Option<S>,
    /// Why the last action failed.
    error: Option<SharedString>,
    /// What is going on. Starting something else drops the task, and with it an
    /// answer that would be out of date.
    work: Option<(Action, Task<()>)>,
}

impl<S> Default for Integration<S> {
    fn default() -> Self {
        Self {
            status: None,
            error: None,
            work: None,
        }
    }
}

impl<S> Integration<S> {
    pub const fn status(&self) -> Option<&S> {
        self.status.as_ref()
    }

    pub const fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    pub const fn is_changing(&self) -> bool {
        matches!(self.work, Some((Action::Add | Action::Remove, _)))
    }

    /// `now` is how things are after a change that failed.
    fn finish(&mut self, result: Result<S>, now: Option<S>) {
        self.work = None;
        (self.status, self.error) = match result {
            Ok(status) => (Some(status), None),
            Err(error) => {
                tracing::warn!(%error, "an integration could not be set up or looked at");
                (now, Some(error.to_string().into()))
            }
        };
    }
}

/// The `floret-cli` of this copy of Floret and the means to set it up.
struct Setup {
    cli: PathBuf,
    command_line: CommandLine,
    ai_clients: AiClients,
}

impl Setup {
    fn new(cli: PathBuf, environment: UserEnvironment) -> Self {
        Self {
            command_line: CommandLine::new(cli.clone(), environment.clone()),
            ai_clients: AiClients::new(cli.clone(), environment),
            cli,
        }
    }

    fn current() -> Result<Self> {
        Ok(Self::new(
            bundled_cli()?,
            UserEnvironment::of_new_terminals(),
        ))
    }

    fn command_line(&self, action: Action) -> Result<CommandLineStatus> {
        match action {
            Action::Look => self.command_line.status(),
            Action::Add => self.command_line.add().map(|change| change.status),
            Action::Remove => self.command_line.remove().map(|change| change.status),
        }
    }

    fn client(&self, client: AiClient, action: Action) -> Result<ClientStatus> {
        match action {
            Action::Look => self.ai_clients.status(client),
            Action::Add => self.ai_clients.add(client).map(|change| change.status),
            Action::Remove => self.ai_clients.remove(client).map(|change| change.status),
        }
    }
}

pub struct Integrations {
    find_setup: fn() -> Result<Setup>,
    /// `None` until somebody looks, or why there is no `floret-cli`.
    setup: Option<Result<Arc<Setup>, SharedString>>,
    command_line: Integration<CommandLineStatus>,
    clients: HashMap<AiClient, Integration<ClientStatus>>,
}

struct IntegrationsGlobal(Entity<Integrations>);

impl Global for IntegrationsGlobal {}

/// Creates the global. Nothing is looked at before the user wants to see it.
pub fn install(cx: &mut App) {
    install_with(Setup::current, cx);
}

fn install_with(find_setup: fn() -> Result<Setup>, cx: &mut App) {
    let integrations = cx.new(|_| Integrations {
        find_setup,
        setup: None,
        command_line: Integration::default(),
        clients: AiClient::ALL
            .map(|client| (client, Integration::default()))
            .into(),
    });
    cx.set_global(IntegrationsGlobal(integrations));
}

impl Integrations {
    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<IntegrationsGlobal>().0.clone()
    }

    /// The program that terminals and AI tools start; `None` if it is not known
    /// yet, or why it is missing.
    pub fn cli(&self) -> Option<Result<&Path, &SharedString>> {
        self.setup
            .as_ref()
            .map(|setup| setup.as_ref().map(|setup| setup.cli.as_path()))
    }

    pub const fn command_line(&self) -> &Integration<CommandLineStatus> {
        &self.command_line
    }

    pub fn client(&self, client: AiClient) -> &Integration<ClientStatus> {
        &self.clients[&client]
    }

    /// Finds out how everything is set up. The user may have changed it, or
    /// installed a tool, since the last time.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        self.setup = Some((self.find_setup)().map(Arc::new).map_err(|error| {
            tracing::warn!(%error, "there is nothing to integrate");
            error.to_string().into()
        }));
        cx.notify();
        self.set_up_command_line(Action::Look, cx);
        for client in AiClient::ALL {
            self.set_up_client(client, Action::Look, cx);
        }
    }

    pub fn set_up_command_line(&mut self, action: Action, cx: &mut Context<Self>) {
        self.run(
            action,
            |this| &mut this.command_line,
            Setup::command_line,
            cx,
        );
    }

    pub fn set_up_client(&mut self, client: AiClient, action: Action, cx: &mut Context<Self>) {
        self.run(
            action,
            move |this| this.clients.entry(client).or_default(),
            move |setup, action| setup.client(client, action),
            cx,
        );
    }

    fn run<S: Send + 'static>(
        &mut self,
        action: Action,
        integration: impl Fn(&mut Self) -> &mut Integration<S> + 'static,
        perform: impl Fn(&Setup, Action) -> Result<S> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(Ok(setup)) = self.setup.clone() else {
            return;
        };
        let current = integration(self);
        // A change goes on until its end, but nobody has to wait for a look.
        if current.is_changing() {
            return;
        }
        let work = cx.background_executor().spawn(async move {
            let result = perform(&setup, action);
            // A change that failed may have come halfway.
            let now = match (&result, action) {
                (Err(_), Action::Add | Action::Remove) => perform(&setup, Action::Look).ok(),
                _ => None,
            };
            (result, now)
        });
        let task = cx.spawn(async move |this, cx| {
            let (result, now) = work.await;
            this.update(cx, |this, cx| {
                integration(this).finish(result, now);
                cx.notify();
            })
            .ok();
        });
        current.work = Some((action, task));
        cx.notify();
    }
}

#[cfg(test)]
pub mod testing {
    use floret_platform::PlatformError;
    use gpui_kit::TestAppContext;

    use super::*;

    /// Creates the global for a computer without any AI tool, where terminals do
    /// not know `floret-cli`. The real environment is never looked at.
    pub fn install(cx: &mut App) {
        install_with(
            || {
                let folder = std::env::temp_dir().join("floret-test-without-programs");
                let cli = folder.join(format!("floret-cli{}", std::env::consts::EXE_SUFFIX));
                let environment = UserEnvironment {
                    home: None,
                    path: "".into(),
                    shell: None,
                    registry_key: Some(r"Software\floret-test-that-never-exists".to_owned()),
                };
                Ok(Setup::new(cli, environment))
            },
            cx,
        );
    }

    /// Creates the global for a copy of Floret without `floret-cli`.
    pub fn install_without_cli(cx: &mut App) {
        install_with(|| Err(PlatformError::unsupported("this test")), cx);
    }

    pub fn set_command_line(status: CommandLineStatus, cx: &mut TestAppContext) {
        update(cx, |this| this.command_line.finish(Ok(status), None));
    }

    pub fn set_client(client: AiClient, status: ClientStatus, cx: &mut TestAppContext) {
        update(cx, |this| {
            let integration = this.clients.entry(client).or_default();
            integration.finish(Ok(status), None);
        });
    }

    fn update(cx: &mut TestAppContext, change: impl FnOnce(&mut Integrations)) {
        cx.update(|cx| {
            Integrations::global(cx).update(cx, |this, cx| {
                change(this);
                cx.notify();
            });
        });
        cx.run_until_parked();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use floret_platform::PlatformError;
    use floret_platform::command_line::Reach;
    use gpui_kit::TestAppContext;

    use super::*;

    fn integrations(cx: &mut TestAppContext) -> Entity<Integrations> {
        cx.update(|cx| {
            testing::install(cx);
            Integrations::global(cx)
        })
    }

    /// Runs `perform` in place of what would be done to Codex.
    fn run(
        integrations: &Entity<Integrations>,
        action: Action,
        perform: impl Fn(Action) -> Result<ClientStatus> + Send + 'static,
        cx: &mut TestAppContext,
    ) {
        integrations.update(cx, |this, cx| {
            this.run(
                action,
                |this| this.clients.entry(AiClient::Codex).or_default(),
                move |_, action| perform(action),
                cx,
            );
        });
    }

    fn codex<T>(
        integrations: &Entity<Integrations>,
        cx: &TestAppContext,
        read: impl FnOnce(&Integration<ClientStatus>) -> T,
    ) -> T {
        integrations.read_with(cx, |this, _| read(this.client(AiClient::Codex)))
    }

    #[gpui_kit::test]
    fn looking_tells_everything_there_is_to_know(cx: &mut TestAppContext) {
        let integrations = integrations(cx);
        integrations.read_with(cx, |this, _| {
            assert!(this.cli().is_none());
            assert!(this.command_line().status().is_none());
        });

        integrations.update(cx, Integrations::look);
        cx.run_until_parked();
        integrations.read_with(cx, |this, _| {
            assert!(matches!(this.cli(), Some(Ok(_))));
            let status = this.command_line().status().expect("known");
            assert_eq!(status.reach, Reach::Nowhere);
            for client in AiClient::ALL {
                assert_eq!(
                    this.client(client).status(),
                    Some(&ClientStatus::NotInstalled)
                );
            }
        });
    }

    #[gpui_kit::test]
    fn a_change_is_not_started_twice_and_overtakes_a_look(cx: &mut TestAppContext) {
        let integrations = integrations(cx);
        integrations.update(cx, Integrations::look);
        let changes = Arc::new(AtomicUsize::new(0));
        for _ in 0..2 {
            let changes = changes.clone();
            let add = move |_| {
                changes.fetch_add(1, Ordering::Relaxed);
                Ok(ClientStatus::Registered)
            };
            run(&integrations, Action::Add, add, cx);
            assert!(codex(&integrations, cx, Integration::is_changing));
        }
        // Nor is it given up for a look.
        integrations.update(cx, Integrations::look);
        cx.run_until_parked();
        assert_eq!(changes.load(Ordering::Relaxed), 1);
        codex(&integrations, cx, |codex| {
            assert!(!codex.is_changing());
            assert_eq!(codex.status(), Some(&ClientStatus::Registered));
        });
    }

    #[gpui_kit::test]
    fn a_failed_change_tells_why_and_what_is_left(cx: &mut TestAppContext) {
        let integrations = integrations(cx);
        integrations.update(cx, Integrations::look);
        cx.run_until_parked();
        let fail = || Err(PlatformError::unsupported("this test"));
        let halfway = move |action| match action {
            Action::Look => Ok(ClientStatus::NotRegistered),
            Action::Add | Action::Remove => fail(),
        };
        run(&integrations, Action::Add, halfway, cx);
        cx.run_until_parked();
        codex(&integrations, cx, |codex| {
            assert_eq!(codex.status(), Some(&ClientStatus::NotRegistered));
            assert!(codex.error().is_some_and(|it| it.contains("this test")));
        });

        run(&integrations, Action::Look, move |_| fail(), cx);
        cx.run_until_parked();
        codex(&integrations, cx, |codex| {
            assert_eq!(codex.status(), None, "nobody knows any more");
            assert!(codex.error().is_some());
        });

        let answer = |_| Ok(ClientStatus::NotRegistered);
        run(&integrations, Action::Look, answer, cx);
        cx.run_until_parked();
        assert!(codex(&integrations, cx, |codex| codex.error().is_none()));
    }

    #[gpui_kit::test]
    fn without_the_program_there_is_nothing_to_set_up(cx: &mut TestAppContext) {
        let integrations = cx.update(|cx| {
            testing::install_without_cli(cx);
            Integrations::global(cx)
        });
        integrations.update(cx, Integrations::look);
        cx.run_until_parked();
        integrations.read_with(cx, |this, _| {
            assert!(matches!(this.cli(), Some(Err(_))));
            assert!(this.command_line().status().is_none());
        });
    }
}
