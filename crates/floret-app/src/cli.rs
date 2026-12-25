//! Command-line handling that must finish before any GUI is created.
//!
//! Windows release builds use the GUI subsystem (no console window flashes
//! up at login), so they start without a console. [`run`] attaches to the
//! console of the shell that started Floret before it prints anything, so
//! `--version`, `--help` and usage errors still show there.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

/// Starts without showing the main window; launch-at-login entries pass it.
pub const HIDDEN_FLAG: &str = "--hidden";
/// Relocates every app folder, as `FLORET_HOME` does.
pub const HOME_FLAG: &str = "--home";
/// Ends a running Floret, for installers.
pub const QUIT_FLAG: &str = "--quit";
/// How an update starts the new version, while the old one is still quitting.
/// Not in the help: it is of no use to anybody else.
pub const AFTER_UPDATE_FLAG: &str = "--after-update";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    /// Start (or activate) the GUI.
    Run(GuiStart),
    Quit,
    PrintVersion,
    PrintHelp,
}

/// How the GUI is started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuiStart {
    /// A Markdown file to import and open, e.g. from an OS file association.
    pub open_file: Option<PathBuf>,
    /// Stay in the tray (and on restored tiles) instead of opening the main
    /// window; see [`HIDDEN_FLAG`].
    pub hidden: bool,
    /// See [`HOME_FLAG`].
    pub home: Option<PathBuf>,
    /// See [`AFTER_UPDATE_FLAG`].
    pub after_update: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CliError {
    #[error("unrecognized argument {0:?}")]
    UnknownArgument(String),
    #[error("{0} needs a folder")]
    MissingValue(&'static str),
    #[error("unexpected extra argument {0:?}: only one file can be opened")]
    ExtraArgument(String),
}

/// Parses arguments (excluding the program name).
///
/// The first informational flag wins, so `floret --help --version` prints
/// help. `--` ends option parsing, so a file literally named `--help` can
/// still be opened with `floret -- --help`.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<CliAction, CliError> {
    let mut start = GuiStart::default();
    let mut options_ended = false;
    let mut args = args.into_iter();
    let folder = |value: Option<OsString>| {
        value
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or(CliError::MissingValue(HOME_FLAG))
    };

    while let Some(arg) = args.next() {
        if !options_ended {
            match arg.to_str() {
                Some("-V" | "--version") => return Ok(CliAction::PrintVersion),
                Some("-h" | "--help") => return Ok(CliAction::PrintHelp),
                Some(QUIT_FLAG) => return Ok(CliAction::Quit),
                Some(HIDDEN_FLAG) => {
                    start.hidden = true;
                    continue;
                }
                Some(AFTER_UPDATE_FLAG) => {
                    start.after_update = true;
                    continue;
                }
                Some(HOME_FLAG) => {
                    let value = args
                        .next()
                        .filter(|value| !value.as_encoded_bytes().starts_with(b"-"));
                    start.home = Some(folder(value)?);
                    continue;
                }
                Some(flag)
                    if flag
                        .strip_prefix(HOME_FLAG)
                        .is_some_and(|rest| rest.starts_with('=')) =>
                {
                    let value = &flag[HOME_FLAG.len() + 1..];
                    start.home = Some(folder(Some(value.into()))?);
                    continue;
                }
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
        if start.open_file.is_some() {
            return Err(CliError::ExtraArgument(arg.to_string_lossy().into_owned()));
        }
        start.open_file = Some(PathBuf::from(arg));
    }
    Ok(CliAction::Run(start))
}

/// What `main` does after the command line is handled.
#[derive(Debug)]
pub enum Invocation {
    /// Start (or activate) the GUI.
    Gui(GuiStart),
    /// Ask the running instance to quit and wait until it has.
    Quit,
    /// The command line was answered on the console; exit with this code.
    Exit(ExitCode),
}

/// Handles `args` (excluding the program name): prints the version, help or
/// a usage error to the parent console, or asks for the GUI.
pub fn run(args: impl IntoIterator<Item = OsString>) -> Invocation {
    match reply_to(parse(args)) {
        Ok(invocation) => invocation,
        Err(reply) => {
            // Only now: a GUI start must not grab the console of the shell
            // that launched it.
            floret_platform::console::attach_parent_console();
            if reply.is_error {
                print_stderr(&reply.text);
            } else {
                print_stdout(&reply.text);
            }
            Invocation::Exit(ExitCode::from(reply.exit_code))
        }
    }
}

/// Console output answering the command line.
#[derive(Debug, PartialEq, Eq)]
struct Reply {
    text: String,
    is_error: bool,
    exit_code: u8,
}

/// The GUI request, or the console reply to print instead.
fn reply_to(parsed: Result<CliAction, CliError>) -> Result<Invocation, Reply> {
    let (text, is_error, exit_code) = match parsed {
        Ok(CliAction::Run(start)) => return Ok(Invocation::Gui(start)),
        Ok(CliAction::Quit) => return Ok(Invocation::Quit),
        Ok(CliAction::PrintVersion) => (version_text(), false, 0),
        Ok(CliAction::PrintHelp) => (help_text(), false, 0),
        // 2 is the customary exit code for command-line misuse.
        Err(error) => (format!("floret: {error}\n\n{}", help_text()), true, 2),
    };
    Err(Reply {
        text,
        is_error,
        exit_code,
    })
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
           {hidden}       Start in the tray without opening the main window\n                 \
           (used by Launch at Login; ignored when FILE is given)\n  \
           {home} <DIR>   Keep config, notes and images under DIR (like FLORET_HOME)\n  \
           {quit}         Save everything and quit the running Floret; wait until\n                 \
           it has (fails after 15 seconds)\n  \
           -h, --help     Print help and exit\n  \
           -V, --version  Print version and exit\n\n\
         If Floret is already running, the running instance is activated (and\n\
         opens FILE) instead of starting a second one.\n\n\
         Environment:\n  \
           FLORET_HOME    Keep config, notes and images under this folder\n  \
           RUST_LOG       Log filter (default: info), e.g. RUST_LOG=floret=debug\n",
        version = version_text(),
        description = env!("CARGO_PKG_DESCRIPTION"),
        hidden = HIDDEN_FLAG,
        home = HOME_FLAG,
        quit = QUIT_FLAG,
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
        CliAction::Run(GuiStart {
            open_file: file.map(PathBuf::from),
            ..GuiStart::default()
        })
    }

    fn run_hidden(file: Option<&str>) -> CliAction {
        CliAction::Run(GuiStart {
            open_file: file.map(PathBuf::from),
            hidden: true,
            ..GuiStart::default()
        })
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
        assert_eq!(
            parse_strs(&["--hidden", "--help"]),
            Ok(CliAction::PrintHelp)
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
    fn hidden_flag_combines_with_an_optional_file() {
        assert_eq!(parse_strs(&["--hidden"]), Ok(run_hidden(None)));
        assert_eq!(
            parse_strs(&["--hidden", "note.md"]),
            Ok(run_hidden(Some("note.md")))
        );
        assert_eq!(
            parse_strs(&["note.md", "--hidden"]),
            Ok(run_hidden(Some("note.md")))
        );
        assert_eq!(
            parse_strs(&["--hidden", "--hidden"]),
            Ok(run_hidden(None)),
            "repeating the flag is harmless"
        );
        assert_eq!(
            parse_strs(&["--", "--hidden"]),
            Ok(run_with(Some("--hidden"))),
            "after `--` it is a file name"
        );
    }

    #[test]
    fn home_takes_a_folder() {
        let with_home = |file: Option<&str>| {
            CliAction::Run(GuiStart {
                open_file: file.map(PathBuf::from),
                home: Some(PathBuf::from("My Notes")),
                ..GuiStart::default()
            })
        };
        assert_eq!(parse_strs(&["--home", "My Notes"]), Ok(with_home(None)));
        assert_eq!(
            parse_strs(&["--home=My Notes", "a.md"]),
            Ok(with_home(Some("a.md")))
        );
        for bad in [
            &["--home"][..],
            &["--home="],
            &["--home", ""],
            &["--home", "--hidden"],
        ] {
            assert_eq!(
                parse_strs(bad),
                Err(CliError::MissingValue(HOME_FLAG)),
                "{bad:?}"
            );
        }
        assert_eq!(parse_strs(&["--", "--home"]), Ok(run_with(Some("--home"))));
    }

    #[test]
    fn updates_and_installers_have_flags_of_their_own() {
        assert_eq!(parse_strs(&["--quit"]), Ok(CliAction::Quit));
        assert_eq!(
            parse_strs(&["--after-update", "--home", "Notes"]),
            Ok(CliAction::Run(GuiStart {
                home: Some("Notes".into()),
                after_update: true,
                ..GuiStart::default()
            }))
        );
        assert!(matches!(
            reply_to(parse_strs(&["--quit"])),
            Ok(Invocation::Quit)
        ));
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
        assert_eq!(
            parse_strs(&["--hidden=yes"]),
            Err(CliError::UnknownArgument("--hidden=yes".to_owned()))
        );
    }

    #[test]
    fn console_replies_and_exit_codes() {
        let reply = |args: &[&str]| reply_to(parse_strs(args)).expect_err("console reply");
        assert_eq!(
            reply(&["--version"]),
            Reply {
                text: version_text(),
                is_error: false,
                exit_code: 0
            }
        );
        assert_eq!(
            reply(&["--help"]),
            Reply {
                text: help_text(),
                is_error: false,
                exit_code: 0
            }
        );
        let error = reply(&["--bogus"]);
        assert!(error.is_error && error.exit_code == 2);
        assert!(
            error
                .text
                .starts_with("floret: unrecognized argument \"--bogus\"")
        );
        assert!(error.text.ends_with(&help_text()));
    }

    #[test]
    fn gui_starts_print_nothing() {
        let invocation = reply_to(parse_strs(&["--hidden", "note.md"])).expect("gui");
        let Invocation::Gui(start) = invocation else {
            panic!("not a start: {invocation:?}");
        };
        assert_eq!(CliAction::Run(start), run_hidden(Some("note.md")));
    }

    #[test]
    fn help_mentions_every_flag() {
        let help = help_text();
        for flag in [
            "--help",
            "--version",
            "-h",
            "-V",
            "[FILE]",
            HIDDEN_FLAG,
            HOME_FLAG,
            QUIT_FLAG,
        ] {
            assert!(help.contains(flag), "missing {flag}");
        }
        assert!(help.starts_with(&version_text()));
    }
}
