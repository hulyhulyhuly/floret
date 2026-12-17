//! Command-line handling that must finish before any GUI is created.
//!
//! Note: release builds may later switch to the Windows GUI subsystem, which
//! detaches stdout; `--version`/`--help` would then need `AttachConsole`.

use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    /// Start (or activate) the GUI, optionally importing and opening a
    /// Markdown file, e.g. from an OS file association.
    Run {
        open_file: Option<PathBuf>,
    },
    PrintVersion,
    PrintHelp,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CliError {
    #[error("unrecognized argument {0:?}")]
    UnknownArgument(String),
    #[error("unexpected extra argument {0:?}: only one file can be opened")]
    ExtraArgument(String),
}

/// Parses arguments (excluding the program name).
///
/// The first informational flag wins, so `floret --help --version` prints
/// help. `--` ends option parsing, so a file literally named `--help` can
/// still be opened with `floret -- --help`.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<CliAction, CliError> {
    let mut open_file: Option<PathBuf> = None;
    let mut options_ended = false;

    for arg in args {
        if !options_ended {
            match arg.to_str() {
                Some("-V" | "--version") => return Ok(CliAction::PrintVersion),
                Some("-h" | "--help") => return Ok(CliAction::PrintHelp),
                Some("--") => {
                    options_ended = true;
                    continue;
                }
                // A lone `-` conventionally means stdin, which Floret does not read.
                Some(flag) if flag.starts_with('-') => {
                    return Err(CliError::UnknownArgument(flag.to_owned()));
                }
                None if arg.as_encoded_bytes().first() == Some(&b'-') => {
                    return Err(CliError::UnknownArgument(
                        arg.to_string_lossy().into_owned(),
                    ));
                }
                _ => {}
            }
        }
        if open_file.is_some() {
            return Err(CliError::ExtraArgument(arg.to_string_lossy().into_owned()));
        }
        open_file = Some(PathBuf::from(arg));
    }
    Ok(CliAction::Run { open_file })
}

pub fn version_text() -> String {
    format!("floret {}", floret_core::VERSION)
}

pub fn help_text() -> String {
    format!(
        "{version}\n\
         {description}\n\n\
         Usage: floret [OPTIONS] [FILE]\n\n\
         Arguments:\n  \
           [FILE]         Markdown (.md, .markdown) or text (.txt) file to import and open\n\n\
         Options:\n  \
           -h, --help     Print help and exit\n  \
           -V, --version  Print version and exit\n\n\
         If Floret is already running, the running instance is activated (and\n\
         opens FILE) instead of starting a second one.\n\n\
         Environment:\n  \
           FLORET_HOME    Keep config, notes and images under this folder\n  \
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

    fn parse_strs(args: &[&str]) -> Result<CliAction, CliError> {
        parse(args.iter().map(OsString::from))
    }

    fn run_with(file: Option<&str>) -> CliAction {
        CliAction::Run {
            open_file: file.map(PathBuf::from),
        }
    }

    #[test]
    fn no_arguments_runs_the_gui() {
        assert_eq!(parse_strs(&[]), Ok(run_with(None)));
    }

    #[test]
    fn informational_flags() {
        assert_eq!(parse_strs(&["--version"]), Ok(CliAction::PrintVersion));
        assert_eq!(parse_strs(&["-V"]), Ok(CliAction::PrintVersion));
        assert_eq!(parse_strs(&["--help"]), Ok(CliAction::PrintHelp));
        assert_eq!(parse_strs(&["-h", "--version"]), Ok(CliAction::PrintHelp));
        assert_eq!(
            parse_strs(&["note.md", "--version"]),
            Ok(CliAction::PrintVersion),
            "informational flags win wherever they appear"
        );
    }

    #[test]
    fn positional_file_is_opened() {
        assert_eq!(parse_strs(&["note.md"]), Ok(run_with(Some("note.md"))));
        assert_eq!(
            parse_strs(&[r"C:\Users\me\My Notes\todo.markdown"]),
            Ok(run_with(Some(r"C:\Users\me\My Notes\todo.markdown")))
        );
        assert_eq!(
            parse_strs(&["--", "--help"]),
            Ok(run_with(Some("--help"))),
            "`--` ends option parsing"
        );
    }

    #[test]
    fn unknown_and_extra_arguments_are_rejected() {
        assert_eq!(
            parse_strs(&["--bogus"]),
            Err(CliError::UnknownArgument("--bogus".to_owned()))
        );
        assert_eq!(
            parse_strs(&["-"]),
            Err(CliError::UnknownArgument("-".to_owned()))
        );
        assert_eq!(
            parse_strs(&["a.md", "b.md"]),
            Err(CliError::ExtraArgument("b.md".to_owned()))
        );
    }

    #[test]
    fn help_mentions_every_flag() {
        let help = help_text();
        for flag in ["--help", "--version", "-h", "-V", "[FILE]"] {
            assert!(help.contains(flag), "missing {flag}");
        }
        assert!(help.starts_with(&version_text()));
    }
}
