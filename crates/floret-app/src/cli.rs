//! Command-line handling that must finish before any GUI is created.
//!
//! Note: release builds may later switch to the Windows GUI subsystem, which
//! detaches stdout; `--version`/`--help` would then need `AttachConsole`.

use std::ffi::OsString;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Run,
    PrintVersion,
    PrintHelp,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CliError {
    #[error("unrecognized argument {0:?}")]
    UnknownArgument(String),
}

/// Parses arguments (excluding the program name). The first argument decides
/// the command, so `floret --help --version` prints help.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, CliError> {
    let Some(first) = args.into_iter().next() else {
        return Ok(Command::Run);
    };
    match first.to_str() {
        Some("-V" | "--version") => Ok(Command::PrintVersion),
        Some("-h" | "--help") => Ok(Command::PrintHelp),
        _ => Err(CliError::UnknownArgument(
            first.to_string_lossy().into_owned(),
        )),
    }
}

pub fn version_text() -> String {
    format!("floret {}", floret_core::VERSION)
}

pub fn help_text() -> String {
    format!(
        "{version}\n\
         {description}\n\n\
         Usage: floret [OPTIONS]\n\n\
         Options:\n  \
           -h, --help     Print help and exit\n  \
           -V, --version  Print version and exit\n\n\
         Environment:\n  \
           RUST_LOG       Log filter (default: info), e.g. RUST_LOG=floret=debug\n",
        version = version_text(),
        description = env!("CARGO_PKG_DESCRIPTION"),
    )
}

#[allow(clippy::print_stdout, reason = "explicitly requested CLI output")]
pub fn print_stdout(text: &str) {
    println!("{text}");
}

#[allow(clippy::print_stderr, reason = "CLI usage errors go to stderr")]
pub fn print_stderr(text: &str) {
    eprintln!("{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<Command, CliError> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn no_arguments_runs_the_gui() {
        assert_eq!(parse_strs(&[]), Ok(Command::Run));
    }

    #[test]
    fn informational_flags() {
        assert_eq!(parse_strs(&["--version"]), Ok(Command::PrintVersion));
        assert_eq!(parse_strs(&["-V"]), Ok(Command::PrintVersion));
        assert_eq!(parse_strs(&["--help"]), Ok(Command::PrintHelp));
        assert_eq!(parse_strs(&["-h", "--version"]), Ok(Command::PrintHelp));
    }

    #[test]
    fn unknown_arguments_are_rejected() {
        assert_eq!(
            parse_strs(&["--bogus"]),
            Err(CliError::UnknownArgument("--bogus".to_owned()))
        );
    }

    #[test]
    fn help_mentions_every_flag() {
        let help = help_text();
        for flag in ["--help", "--version", "-h", "-V"] {
            assert!(help.contains(flag), "missing {flag}");
        }
        assert!(help.starts_with(&version_text()));
    }
}
