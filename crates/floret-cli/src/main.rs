//! `floret-cli`: command-line access to a Floret library for scripts and AI
//! agents.

mod args;
mod commands;
mod context;
mod error;
mod output;

use std::ffi::OsString;
use std::io::{self, IsTerminal as _, Read};
use std::process::ExitCode;

use clap::Parser as _;

use crate::args::{Cli, Command, NoteCommand};
use crate::commands::CommandOutput;
use crate::context::Context;
use crate::error::CliError;

fn main() -> ExitCode {
    let stdin = io::stdin();
    let is_tty = stdin.is_terminal();
    let mut stdin = stdin.lock();
    run_process(std::env::args_os(), &mut stdin, is_tty)
}

fn run_process(
    args: impl IntoIterator<Item = OsString>,
    stdin: &mut impl Read,
    stdin_is_tty: bool,
) -> ExitCode {
    let args: Vec<OsString> = args.into_iter().collect();
    let wants_json = has_json_flag(&args);

    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => {
            if !error.use_stderr() {
                output::stdout(&error.render().to_string());
                return ExitCode::SUCCESS;
            }
            if wants_json {
                let err = CliError::usage(error.to_string().trim().to_owned());
                output::stderr(&output::json_text(&err.to_json()));
            } else {
                output::stderr(&error.render().to_string());
            }
            return ExitCode::from(2);
        }
    };

    let json_mode = cli.json;
    if stdin_is_tty && command_reads_stdin(&cli.command) {
        let error = CliError::usage(
            "`--stdin` cannot read from an interactive terminal; pipe input or pass --body / --body-file",
        );
        return report_error(&error, json_mode);
    }

    let outcome = Context::open(
        cli.home.as_deref(),
        cli.data_dir.as_deref(),
        cli.no_notify,
        cli.instance_key,
    )
    .and_then(|ctx| commands::run(cli.command, &ctx, stdin));

    match outcome {
        Ok(CommandOutput::Raw(raw)) => {
            output::stdout(&raw);
            ExitCode::SUCCESS
        }
        Ok(CommandOutput::Report(report)) => {
            if json_mode {
                output::stdout(&output::json_text(&report.json));
            } else {
                output::stdout(&report.text);
            }
            ExitCode::SUCCESS
        }
        Err(error) => report_error(&error, json_mode),
    }
}

fn report_error(error: &CliError, json_mode: bool) -> ExitCode {
    if json_mode {
        output::stderr(&output::json_text(&error.to_json()));
    } else {
        output::stderr(&format!("floret-cli: {error}\n"));
    }
    ExitCode::from(error.kind.exit_code())
}

fn command_reads_stdin(command: &Command) -> bool {
    matches!(
        command,
        Command::Note(
            NoteCommand::Create(crate::args::CreateArgs {
                body: crate::args::BodySource { stdin: true, .. },
                ..
            }) | NoteCommand::Update(crate::args::UpdateArgs {
                body: crate::args::BodySource { stdin: true, .. },
                ..
            }) | NoteCommand::Append(crate::args::AppendArgs { stdin: true, .. })
        )
    )
}

/// Checks whether `--json` was passed before `--`, so clap usage errors can
/// still be formatted as JSON when the caller asked for JSON.
fn has_json_flag(args: &[OsString]) -> bool {
    for arg in args.iter().skip(1) {
        if arg == "--" {
            return false;
        }
        if arg == "--json" {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_flag_detection_stops_at_double_dash() {
        let to_os = |slice: &[&str]| slice.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(has_json_flag(&to_os(&["floret-cli", "--json", "info"])));
        assert!(has_json_flag(&to_os(&[
            "floret-cli",
            "note",
            "list",
            "--json"
        ])));
        assert!(!has_json_flag(&to_os(&[
            "floret-cli",
            "note",
            "append",
            "abcd",
            "--",
            "--json"
        ])));
        assert!(!has_json_flag(&to_os(&["floret-cli", "info"])));
    }

    #[test]
    fn stdin_flag_is_rejected_when_stdin_is_a_terminal() {
        let mut cursor = io::Cursor::new(Vec::<u8>::new());
        for argv in [
            vec!["floret-cli", "note", "create", "--stdin"],
            vec!["floret-cli", "note", "update", "0193abcd", "--stdin"],
            vec!["floret-cli", "note", "append", "0193abcd", "--stdin"],
        ] {
            let code = run_process(argv.into_iter().map(OsString::from), &mut cursor, true);
            assert_eq!(code, ExitCode::from(2));
        }
    }
}
