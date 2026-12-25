//! Looks for new versions of Floret, and installs one when the user says so.
//!
//! `floret-update` does the work on background threads. [`Updates`] knows how far
//! it is, for [`crate::views::updates`] to show.
//!
//! Floret only ever asks by itself. Downloading and restarting are two separate
//! decisions of the user, so an update never comes in the way of writing.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use floret_update::{
    Installation, NotReplaceable, PreparedUpdate, Release, Source, Transfer, UpdateError,
};
use gpui_kit::{App, AppContext as _, Context, Entity, Global};

use crate::state::FloretAppGlobal;
use crate::text::{AppText, tr_app};
use crate::{cli, commands, platform_runtime};

/// The first look for a new version waits until the start is long over.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// How often to see whether a check is due. Timers stand still while a computer
/// sleeps, so one that runs for a whole day could take a week.
const CHECK_TICK: Duration = Duration::from_secs(60 * 60);
/// How often to look how far a download is.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone)]
pub enum UpdateStatus {
    /// Nobody has asked yet.
    Unknown,
    Checking,
    UpToDate,
    Available(Release),
    Downloading(Release, Arc<Transfer>),
    /// Restarting Floret installs it.
    Ready(Release),
    Installing(Release),
    /// The release is still there to try again, if the failure was not about
    /// finding it.
    Failed(Option<Release>, Arc<UpdateError>),
}

pub struct Updates {
    /// This copy, or why it cannot replace itself.
    installation: Result<Installation, NotReplaceable>,
    status: UpdateStatus,
    /// What [`Self::restart`] installs; present in [`UpdateStatus::Ready`].
    prepared: Option<PreparedUpdate>,
    /// The last time that asking worked.
    last_check: Option<SystemTime>,
}

struct UpdatesGlobal(Entity<Updates>);

impl Global for UpdatesGlobal {}

/// Creates the global. Call it early: an update moves the running program, and
/// then it can no longer be found out where it was installed.
pub fn install(cx: &mut App) {
    let updates = cx.new(|_| Updates::new(Installation::current()));
    cx.set_global(UpdatesGlobal(updates));
}

/// Finishes an earlier update, and looks for a new version from time to time.
///
/// Not for copies that do not come from Floret's own packages: a developer or a
/// Linux distribution updates those, and would not expect Floret to ask GitHub.
pub fn run_in_background(cx: &mut App) {
    let updates = Updates::global(cx);
    let installation = match &updates.read(cx).installation {
        Ok(installation) => Some(installation.clone()),
        Err(NotReplaceable::NotPackaged) => return,
        Err(reason) => {
            tracing::info!(%reason, "this copy cannot replace itself");
            None
        }
    };
    if let Some(installation) = installation {
        // A thread of its own, because it waits for the old version to end.
        std::thread::spawn(move || installation.finish_updates());
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(FIRST_CHECK_DELAY).await;
        loop {
            cx.update(|cx| {
                let is_wanted = FloretAppGlobal::state(cx)
                    .read(cx)
                    .config()
                    .check_for_updates;
                updates.update(cx, |updates, cx| {
                    if is_wanted && updates.is_check_due(SystemTime::now()) {
                        updates.check(Asked::ByTheClock, cx);
                    }
                });
            });
            cx.background_executor().timer(CHECK_TICK).await;
        }
    })
    .detach();
}

/// Who wants to know about a new version, which decides who hears of a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    ByTheUser,
    ByTheClock,
}

impl Updates {
    fn new(installation: Result<Installation, NotReplaceable>) -> Self {
        Self {
            installation,
            status: UpdateStatus::Unknown,
            prepared: None,
            last_check: None,
        }
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<UpdatesGlobal>().0.clone()
    }

    pub const fn status(&self) -> &UpdateStatus {
        &self.status
    }

    /// Why an update has to be installed by hand, if it does.
    pub fn obstacle(&self) -> Option<&NotReplaceable> {
        self.installation.as_ref().err()
    }

    /// Whether something is going on that another check would disturb.
    fn is_busy(&self) -> bool {
        matches!(
            self.status,
            UpdateStatus::Checking
                | UpdateStatus::Downloading(..)
                | UpdateStatus::Ready(_)
                | UpdateStatus::Installing(_)
        )
    }

    fn is_check_due(&self, now: SystemTime) -> bool {
        !self.is_busy()
            && self.last_check.is_none_or(|last| {
                // The clock may have been set back since.
                now.duration_since(last)
                    .map_or(true, |since| since >= CHECK_INTERVAL)
            })
    }

    /// Asks for the newest release.
    pub fn check(&mut self, asked: Asked, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let before = std::mem::replace(&mut self.status, UpdateStatus::Checking);
        cx.notify();
        let answer = cx
            .background_executor()
            .spawn(async { Source::new().latest() });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            this.update(cx, |this, cx| this.answered(answer, asked, before, cx))
                .ok();
        })
        .detach();
    }

    fn answered(
        &mut self,
        answer: Result<Release, UpdateError>,
        asked: Asked,
        before: UpdateStatus,
        cx: &mut Context<Self>,
    ) {
        self.status = match answer {
            Ok(release) => {
                self.last_check = Some(SystemTime::now());
                if release.is_newer_than_this_copy() {
                    tracing::info!(version = %release.version, "there is a new version");
                    if let Ok(installation) = &self.installation
                        && let Err(reason) = installation.check_replaceable()
                    {
                        tracing::info!(%reason, "this copy cannot replace itself");
                        self.installation = Err(reason);
                    }
                    UpdateStatus::Available(release)
                } else {
                    UpdateStatus::UpToDate
                }
            }
            Err(error) => {
                tracing::info!(%error, "could not look for a new version");
                match asked {
                    Asked::ByTheUser => UpdateStatus::Failed(None, Arc::new(error)),
                    // Being offline is nothing to bother anybody with. The next
                    // tick tries again.
                    Asked::ByTheClock => before,
                }
            }
        };
        cx.notify();
    }

    /// Downloads the available version and gets it ready.
    pub fn download(&mut self, cx: &mut Context<Self>) {
        let (UpdateStatus::Available(release) | UpdateStatus::Failed(Some(release), _)) =
            &self.status
        else {
            return;
        };
        let Ok(installation) = self.installation.clone() else {
            return;
        };
        let release = release.clone();
        let transfer = Arc::new(Transfer::default());
        self.status = UpdateStatus::Downloading(release.clone(), transfer.clone());
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { installation.prepare(&Source::new(), &release, &transfer) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| this.downloaded(result, cx)).ok();
        })
        .detach();
        Self::show_progress(cx);
    }

    /// Redraws while a download runs.
    fn show_progress(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut shown = 0;
            loop {
                cx.background_executor().timer(PROGRESS_INTERVAL).await;
                let goes_on = this.update(cx, |this, cx| {
                    let UpdateStatus::Downloading(_, transfer) = &this.status else {
                        return false;
                    };
                    let received = transfer.received();
                    if received != shown {
                        shown = received;
                        cx.notify();
                    }
                    true
                });
                if !matches!(goes_on, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    pub fn cancel_download(&self) {
        if let UpdateStatus::Downloading(_, transfer) = &self.status {
            transfer.cancel();
        }
    }

    fn downloaded(&mut self, result: Result<PreparedUpdate, UpdateError>, cx: &mut Context<Self>) {
        let UpdateStatus::Downloading(release, _) = &self.status else {
            return;
        };
        let release = release.clone();
        self.status = match result {
            Ok(prepared) => {
                tracing::info!(version = %release.version, "the new version is ready");
                self.prepared = Some(prepared);
                UpdateStatus::Ready(release)
            }
            Err(UpdateError::Cancelled) => UpdateStatus::Available(release),
            // Only trying it tells. Trying again would not help, so from now on
            // the user is told how to update by hand.
            Err(UpdateError::NotReplaceable(reason)) => {
                tracing::warn!(%reason, "this copy cannot replace itself");
                self.installation = Err(reason);
                UpdateStatus::Available(release)
            }
            Err(error) => failed(release, error),
        };
        cx.notify();
    }

    /// Saves everything, puts the downloaded version in place of this one,
    /// starts it and quits.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.status, UpdateStatus::Ready(_)) {
            return;
        }
        FloretAppGlobal::state(cx).update(cx, |state, cx| state.request_flush(cx));
        let this = cx.weak_entity();
        // Deferred work runs after the `FlushEditors` subscribers.
        cx.defer(move |cx| {
            this.update(cx, |this, cx| this.install_and_restart(cx))
                .ok();
        });
    }

    fn install_and_restart(&mut self, cx: &mut Context<Self>) {
        let app = FloretAppGlobal::state(cx);
        let is_saved = {
            let app = app.read(cx);
            app.accepts_saves() && !app.has_unsaved_text()
        };
        if !is_saved {
            let message = tr_app(cx, AppText::UpdateNotSaved);
            app.update(cx, |app, cx| app.toast(message, true, cx));
            return;
        }
        let (UpdateStatus::Ready(release), Ok(installation)) =
            (&self.status, self.installation.clone())
        else {
            return;
        };
        let Some(prepared) = self.prepared.take() else {
            return;
        };
        let release = release.clone();
        self.status = UpdateStatus::Installing(release.clone());
        cx.notify();
        let arguments = start_arguments(platform_runtime::portable_home());
        let work = cx.background_executor().spawn(async move {
            prepared.install()?;
            installation.start(&arguments)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => {
                    tracing::info!(version = %release.version, "the new version takes over");
                    commands::quit(cx);
                }
                Err(error) => {
                    this.status = failed(release, error);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

fn failed(release: Release, error: UpdateError) -> UpdateStatus {
    tracing::error!(version = %release.version, %error, "could not update");
    UpdateStatus::Failed(Some(release), Arc::new(error))
}

/// How the new version is started: with the same notes as this one.
fn start_arguments(home: Option<&Path>) -> Vec<OsString> {
    let mut arguments = vec![cli::AFTER_UPDATE_FLAG.into()];
    if let Some(home) = home {
        arguments.extend([cli::HOME_FLAG.into(), home.into()]);
    }
    arguments
}

#[cfg(test)]
pub(crate) mod testing {
    use floret_update::Version;
    use floret_update::manifest::Package;
    use gpui_kit::TestAppContext;

    use super::*;

    pub fn release(version: &str) -> Release {
        Release {
            version: Version::parse(version).expect("version"),
            package: Some(Package {
                file: "floret.zip".to_owned(),
                size: 12_300_000,
                sha256: "0".repeat(64),
            }),
        }
    }

    /// Shows `status`, however it came to be.
    pub fn set_status(status: UpdateStatus, cx: &mut TestAppContext) {
        cx.update(|cx| {
            Updates::global(cx).update(cx, |updates, cx| {
                updates.status = status;
                cx.notify();
            });
        });
        cx.run_until_parked();
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::testing::{release, set_status};
    use super::*;
    use crate::test_app::TestApp;

    fn unreachable() -> UpdateError {
        UpdateError::Download {
            url: "https://example.org".to_owned(),
            reason: "no network".to_owned(),
        }
    }

    /// The status after `answer` to a question that `asked` in the state `before`.
    fn status_after(
        answer: Result<Release, UpdateError>,
        asked: Asked,
        before: UpdateStatus,
        cx: &mut TestAppContext,
    ) -> UpdateStatus {
        cx.update(|cx| {
            Updates::global(cx).update(cx, |updates, cx| {
                updates.status = UpdateStatus::Checking;
                updates.answered(answer, asked, before, cx);
                updates.status().clone()
            })
        })
    }

    #[gpui_kit::test]
    fn an_answer_tells_newer_from_older(cx: &mut TestAppContext) {
        let _app = TestApp::start(&[], cx);
        let mut status = |version| {
            let answer = Ok(release(version));
            status_after(answer, Asked::ByTheClock, UpdateStatus::Unknown, cx)
        };
        assert!(matches!(status("99.0.0"), UpdateStatus::Available(_)));
        assert!(matches!(status("0.0.1"), UpdateStatus::UpToDate));
        assert!(matches!(
            status(floret_core::VERSION),
            UpdateStatus::UpToDate
        ));
    }

    #[gpui_kit::test]
    fn only_the_user_hears_that_asking_failed(cx: &mut TestAppContext) {
        let _app = TestApp::start(&[], cx);
        let found = || UpdateStatus::Available(release("99.0.0"));
        assert!(matches!(
            status_after(Err(unreachable()), Asked::ByTheUser, found(), cx),
            UpdateStatus::Failed(None, _)
        ));
        assert!(matches!(
            status_after(Err(unreachable()), Asked::ByTheClock, found(), cx),
            UpdateStatus::Available(_)
        ));
    }

    #[gpui_kit::test]
    fn a_check_is_due_once_a_day(cx: &mut TestAppContext) {
        let _app = TestApp::start(&[], cx);
        let now = SystemTime::now();
        let hours = |hours: u64| Duration::from_secs(hours * 60 * 60);
        let is_due = |last_check, cx: &mut TestAppContext| {
            cx.update(|cx| {
                Updates::global(cx).update(cx, |updates, _| {
                    updates.last_check = last_check;
                    updates.is_check_due(now)
                })
            })
        };
        assert!(is_due(None, cx));
        assert!(!is_due(Some(now - hours(23)), cx));
        assert!(is_due(Some(now - hours(24)), cx));
        assert!(is_due(Some(now + hours(48)), cx), "the clock was wrong");

        for busy in [
            UpdateStatus::Checking,
            UpdateStatus::Downloading(release("99.0.0"), Arc::default()),
            UpdateStatus::Ready(release("99.0.0")),
        ] {
            set_status(busy, cx);
            assert!(!is_due(None, cx));
        }
    }

    #[gpui_kit::test]
    fn a_download_ends_ready_cancelled_or_failed(cx: &mut TestAppContext) {
        let _app = TestApp::start(&[], cx);
        let mut status_after = |error| {
            let downloading = UpdateStatus::Downloading(release("99.0.0"), Arc::default());
            set_status(downloading, cx);
            cx.update(|cx| {
                Updates::global(cx).update(cx, |updates, cx| {
                    updates.downloaded(Err(error), cx);
                    updates.status().clone()
                })
            })
        };
        assert!(matches!(
            status_after(UpdateError::Cancelled),
            UpdateStatus::Available(_)
        ));
        assert!(matches!(
            status_after(unreachable()),
            UpdateStatus::Failed(Some(_), _)
        ));

        let read_only = NotReplaceable::ReadOnly("Program Files".into());
        assert!(matches!(
            status_after(read_only.clone().into()),
            UpdateStatus::Available(_)
        ));
        cx.update(|cx| {
            let updates = Updates::global(cx).read(cx);
            assert_eq!(updates.obstacle(), Some(&read_only), "update by hand");
        });
    }

    #[test]
    fn the_new_version_opens_the_same_notes() {
        assert_eq!(start_arguments(None), ["--after-update"]);
        assert_eq!(
            start_arguments(Some(Path::new("My Notes"))),
            ["--after-update", "--home", "My Notes"]
        );
    }
}
