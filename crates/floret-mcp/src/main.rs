//! Standalone `floret-mcp` stdio server binary.
//!
//! Stdout is reserved strictly for JSON-RPC 2.0 responses; all logs and startup
//! errors are written to stderr.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use floret_core::config::AppConfig;
use floret_core::storage::AppDirs;
use floret_mcp::{ChangeEvent, McpService, ServiceOptions, run_process_stdio};
use floret_platform::single_instance::{
    DEFAULT_NOTIFY_TIMEOUT, InstanceMessage, notify_running_primary,
    notify_running_primary_with_key,
};
use tracing_subscriber::EnvFilter;

const USAGE: &str = "\
floret-mcp - Model Context Protocol (MCP) stdio server for Floret notes

USAGE:
    floret-mcp [OPTIONS]

OPTIONS:
    --home <PATH>       Folder holding Floret's config/ and data/ (overrides FLORET_HOME)
    --data-dir <PATH>   Notes folder to use, ignoring the one in settings
    --read-only         Refuse every write and expose only read-only tools
    --no-notify         Do not tell a running Floret app about changes
    -h, --help          Print this help and exit
    -V, --version       Print version and exit

ENVIRONMENT:
    FLORET_HOME         Root folder for config/ and data/ when --home is not set
    RUST_LOG            Diagnostic log filter written to stderr (default: warn)";

#[derive(Debug, Default, PartialEq, Eq)]
struct RunConfig {
    service: ServiceOptions,
    no_notify: bool,
    instance_key: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Run(RunConfig),
    Help,
    Version,
}

/// How the server reaches a running Floret GUI instance, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
enum NotifyMode {
    Disabled,
    DefaultApp,
    CustomKey(String),
}

impl NotifyMode {
    fn resolve(
        home: Option<&Path>,
        data_dir_override: Option<&Path>,
        resolved_data_dir: &Path,
        no_notify: bool,
        instance_key: Option<String>,
    ) -> Self {
        if no_notify {
            Self::Disabled
        } else if let Some(key) = instance_key {
            Self::CustomKey(key)
        } else if (home.is_some() || data_dir_override.is_some())
            && !matches_default_library(resolved_data_dir)
        {
            // Explicit `--home` or `--data-dir` pointing at a different library
            // must not send notifications to a GUI serving the default library.
            Self::Disabled
        } else {
            Self::DefaultApp
        }
    }

    fn notify(&self, event: &ChangeEvent) -> bool {
        let message = change_event_to_instance_message(event);
        let result = match self {
            Self::Disabled => return false,
            Self::DefaultApp => notify_running_primary(floret_core::APP_ID, &message),
            Self::CustomKey(key) => {
                notify_running_primary_with_key(key, &message, DEFAULT_NOTIFY_TIMEOUT)
            }
        };
        match result {
            Ok(delivered) => delivered,
            Err(error) => {
                tracing::warn!(?event, %error, "failed to notify running Floret app over IPC");
                false
            }
        }
    }
}

fn change_event_to_instance_message(event: &ChangeEvent) -> InstanceMessage {
    match event {
        ChangeEvent::Reload => InstanceMessage::Reload,
        ChangeEvent::OpenTile(id) => InstanceMessage::OpenTile(id.to_string()),
        ChangeEvent::CloseTile(id) => InstanceMessage::CloseTile(id.to_string()),
        ChangeEvent::OpenMain(Some(id)) => InstanceMessage::FocusNote(id.to_string()),
        ChangeEvent::OpenMain(None) => InstanceMessage::Activate,
    }
}

fn matches_default_library(data_dir: &Path) -> bool {
    let Ok(default_dirs) = AppDirs::resolve() else {
        return false;
    };
    let default_config = AppConfig::load(&default_dirs.config_file()).unwrap_or_default();
    let default_data_dir = default_config.effective_data_dir(&default_dirs);
    same_path(data_dir, &default_data_dir)
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

fn main() -> ExitCode {
    let action = match parse_args(std::env::args_os().skip(1)) {
        Ok(action) => action,
        Err(message) => {
            write_line(&mut io::stderr().lock(), &format!("floret-mcp: {message}"));
            write_line(
                &mut io::stderr().lock(),
                "Try `floret-mcp --help` for usage.",
            );
            return ExitCode::from(2);
        }
    };

    match action {
        Action::Help => {
            write_line(&mut io::stdout().lock(), USAGE);
            ExitCode::SUCCESS
        }
        Action::Version => {
            write_line(
                &mut io::stdout().lock(),
                &format!("floret-mcp {}", floret_core::VERSION),
            );
            ExitCode::SUCCESS
        }
        Action::Run(config) => {
            init_tracing();
            let service = match McpService::open(&config.service) {
                Ok(service) => service,
                Err(error) => {
                    tracing::error!(%error, "failed to open Floret library");
                    write_line(&mut io::stderr().lock(), &format!("floret-mcp: {error}"));
                    return ExitCode::FAILURE;
                }
            };

            let notify_mode = NotifyMode::resolve(
                config.service.home.as_deref(),
                config.service.data_dir.as_deref(),
                &service.data_dir(),
                config.no_notify,
                config.instance_key,
            );
            let service =
                service.with_notifier(move |event: &ChangeEvent| notify_mode.notify(event));

            tracing::info!(
                data_dir = %service.data_dir().display(),
                read_only = service.is_read_only(),
                "floret-mcp ready on stdio"
            );

            if let Err(error) = run_process_stdio(&service) {
                tracing::error!(%error, "stdio transport failed");
                write_line(&mut io::stderr().lock(), &format!("floret-mcp: {error}"));
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_env_filter(filter)
        .try_init();
}

fn write_line(out: &mut impl Write, text: &str) {
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Action, String> {
    let mut iter = args.into_iter();
    let mut config = RunConfig::default();

    while let Some(raw) = iter.next() {
        let Some(arg) = raw.to_str() else {
            return Err("unexpected non-UTF-8 argument".to_owned());
        };

        match arg {
            "-h" | "--help" => return Ok(Action::Help),
            "-V" | "--version" => return Ok(Action::Version),
            "--read-only" => config.service.read_only = true,
            "--no-notify" => config.no_notify = true,
            "--home" => {
                let value = next_path(&mut iter, "--home")?;
                config.service.home = Some(value);
            }
            "--data-dir" => {
                let value = next_path(&mut iter, "--data-dir")?;
                config.service.data_dir = Some(value);
            }
            "--instance-key" => {
                let value = next_string(&mut iter, "--instance-key")?;
                config.instance_key = Some(value);
            }
            other => {
                if let Some(value) = other.strip_prefix("--home=") {
                    if value.is_empty() {
                        return Err("--home requires a non-empty path".to_owned());
                    }
                    config.service.home = Some(PathBuf::from(value));
                } else if let Some(value) = other.strip_prefix("--data-dir=") {
                    if value.is_empty() {
                        return Err("--data-dir requires a non-empty path".to_owned());
                    }
                    config.service.data_dir = Some(PathBuf::from(value));
                } else if let Some(value) = other.strip_prefix("--instance-key=") {
                    if value.is_empty() {
                        return Err("--instance-key requires a non-empty key".to_owned());
                    }
                    config.instance_key = Some(value.to_owned());
                } else if other.starts_with('-') {
                    return Err(format!("unknown option: {other}"));
                } else {
                    return Err(format!("unexpected positional argument: {other}"));
                }
            }
        }
    }

    Ok(Action::Run(config))
}

fn next_path(iter: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<PathBuf, String> {
    let Some(value) = iter.next() else {
        return Err(format!("{flag} requires a path value"));
    };
    if value.is_empty() {
        return Err(format!("{flag} requires a non-empty path"));
    }
    Ok(PathBuf::from(value))
}

fn next_string(iter: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<String, String> {
    let Some(value) = iter.next() else {
        return Err(format!("{flag} requires a value"));
    };
    let Some(text) = value.to_str() else {
        return Err(format!("{flag} requires a valid UTF-8 value"));
    };
    if text.is_empty() {
        return Err(format!("{flag} requires a non-empty value"));
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Action, String> {
        parse_args(args.iter().map(OsString::from))
    }

    #[test]
    fn parses_supported_flags_in_separate_or_equals_form() {
        assert_eq!(parse(&[]), Ok(Action::Run(RunConfig::default())));
        assert_eq!(parse(&["--help"]), Ok(Action::Help));
        assert_eq!(parse(&["-h"]), Ok(Action::Help));
        assert_eq!(parse(&["--version"]), Ok(Action::Version));
        assert_eq!(parse(&["-V"]), Ok(Action::Version));

        assert_eq!(
            parse(&[
                "--home",
                "/tmp/h",
                "--data-dir",
                "/tmp/d",
                "--read-only",
                "--no-notify",
                "--instance-key",
                "test-key",
            ]),
            Ok(Action::Run(RunConfig {
                service: ServiceOptions {
                    home: Some(PathBuf::from("/tmp/h")),
                    data_dir: Some(PathBuf::from("/tmp/d")),
                    read_only: true,
                },
                no_notify: true,
                instance_key: Some("test-key".to_owned()),
            }))
        );

        assert_eq!(
            parse(&[
                "--home=/tmp/h",
                "--data-dir=/tmp/d",
                "--instance-key=test-key-2",
            ]),
            Ok(Action::Run(RunConfig {
                service: ServiceOptions {
                    home: Some(PathBuf::from("/tmp/h")),
                    data_dir: Some(PathBuf::from("/tmp/d")),
                    read_only: false,
                },
                no_notify: false,
                instance_key: Some("test-key-2".to_owned()),
            }))
        );
    }

    #[test]
    fn rejects_missing_values_unknown_flags_and_positionals() {
        assert!(parse(&["--home"]).is_err());
        assert!(parse(&["--home="]).is_err());
        assert!(parse(&["--data-dir"]).is_err());
        assert!(parse(&["--data-dir="]).is_err());
        assert!(parse(&["--instance-key"]).is_err());
        assert!(parse(&["--instance-key="]).is_err());
        assert!(parse(&["--unknown"]).is_err());
        assert!(parse(&["extra.md"]).is_err());
    }

    #[test]
    fn non_default_data_dir_disables_default_app_notifications() {
        let data = tempfile::tempdir().expect("data");
        assert_eq!(
            NotifyMode::resolve(None, Some(data.path()), data.path(), false, None),
            NotifyMode::Disabled
        );
        assert_eq!(
            NotifyMode::resolve(
                None,
                Some(data.path()),
                data.path(),
                false,
                Some("custom-key".into()),
            ),
            NotifyMode::CustomKey("custom-key".into())
        );
        assert_eq!(
            NotifyMode::resolve(None, None, data.path(), true, Some("custom-key".into())),
            NotifyMode::Disabled
        );
        assert_eq!(
            NotifyMode::resolve(None, None, data.path(), false, None),
            NotifyMode::DefaultApp
        );
    }
}
