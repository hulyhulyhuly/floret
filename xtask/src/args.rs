//! Command-line grammar of `cargo xtask`.

use std::ffi::OsString;
use std::path::PathBuf;

use anyhow::{Context as _, bail};

use crate::layout::Target;

pub const USAGE: &str = "\
Usage: cargo xtask <COMMAND> [OPTIONS]

Commands:
  package [--target <TRIPLE>] [--out <DIR>]
      Build floret and floret-cli and write their release packages into DIR
      [default: target/package]

  install [--dir <DIR>] [--cli | --no-cli] [--mcp | --no-mcp] [--yes]
      Build Floret and install it for the current user
      --dir <DIR>    Windows: the program folder; macOS: the folder for
                     Floret.app; Linux: the prefix [default: ~/.local]
      --cli, --mcp   Also put floret-cli on your PATH, or add Floret's MCP
                     server to your AI tools; asked about if left out
      --yes          Ask nothing, and add only what the options name

  uninstall [--dir <DIR>]
      Undo install; notes and settings are kept

  manifest --dir <DIR>
      Write latest.json, which tells installed copies about a release, for the
      packages in DIR, and sign it with the key in FLORET_UPDATE_KEY
";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Package(PackageOptions),
    Install(InstallOptions),
    Uninstall { dir: Option<PathBuf> },
    Manifest { dir: PathBuf },
    Help,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PackageOptions {
    /// The host if missing.
    pub target: Option<Target>,
    pub out: Option<PathBuf>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct InstallOptions {
    pub dir: Option<PathBuf>,
    pub cli: Option<bool>,
    pub mcp: Option<bool>,
    pub yes: bool,
}

/// Whether to set up an add-on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Yes,
    No,
    Ask,
}

/// `choice` is what the options say about the add-on.
pub fn decide(choice: Option<bool>, yes: bool, interactive: bool) -> Decision {
    match choice {
        Some(true) => Decision::Yes,
        Some(false) => Decision::No,
        None if yes || !interactive => Decision::No,
        None => Decision::Ask,
    }
}

/// Parses the arguments without the program name.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> anyhow::Result<Command> {
    let mut args = args.into_iter();
    let command = args.next().context("which command?")?;
    let mut options = Options { args };
    match command.to_string_lossy().as_ref() {
        "package" => {
            let mut parsed = PackageOptions::default();
            while let Some((name, value)) = options.next()? {
                match name.as_str() {
                    "--target" => {
                        let triple = options.value(&name, value)?;
                        parsed.target = Some(Target::from_triple(&triple.to_string_lossy())?);
                    }
                    "--out" => parsed.out = Some(options.value(&name, value)?.into()),
                    "-h" | "--help" => return Ok(Command::Help),
                    _ => bail!("unknown option for package: {name}"),
                }
            }
            Ok(Command::Package(parsed))
        }
        "install" => {
            let mut parsed = InstallOptions::default();
            while let Some((name, value)) = options.next()? {
                if name == "--dir" {
                    parsed.dir = Some(options.value(&name, value)?.into());
                    continue;
                }
                if value.is_some() {
                    bail!("{name} takes no value");
                }
                match name.as_str() {
                    "--cli" => parsed.cli = Some(true),
                    "--no-cli" => parsed.cli = Some(false),
                    "--mcp" => parsed.mcp = Some(true),
                    "--no-mcp" => parsed.mcp = Some(false),
                    "--yes" => parsed.yes = true,
                    "-h" | "--help" => return Ok(Command::Help),
                    _ => bail!("unknown option for install: {name}"),
                }
            }
            Ok(Command::Install(parsed))
        }
        "uninstall" => {
            let mut dir = None;
            while let Some((name, value)) = options.next()? {
                match name.as_str() {
                    "--dir" => dir = Some(options.value(&name, value)?.into()),
                    "-h" | "--help" => return Ok(Command::Help),
                    _ => bail!("unknown option for uninstall: {name}"),
                }
            }
            Ok(Command::Uninstall { dir })
        }
        "manifest" => {
            let mut dir = None;
            while let Some((name, value)) = options.next()? {
                match name.as_str() {
                    "--dir" => dir = Some(options.value(&name, value)?.into()),
                    "-h" | "--help" => return Ok(Command::Help),
                    _ => bail!("unknown option for manifest: {name}"),
                }
            }
            let dir = dir.context("manifest needs --dir, the folder with the packages")?;
            Ok(Command::Manifest { dir })
        }
        "help" | "-h" | "--help" => Ok(Command::Help),
        command => bail!("unknown command: {command}"),
    }
}

struct Options<I> {
    args: I,
}

impl<I: Iterator<Item = OsString>> Options<I> {
    /// The next option's name, and its value if written as `--name=value`.
    fn next(&mut self) -> anyhow::Result<Option<(String, Option<OsString>)>> {
        let Some(arg) = self.args.next() else {
            return Ok(None);
        };
        // Only a folder may be anything but Unicode, and that can be given as
        // an argument of its own.
        let arg = arg
            .into_string()
            .map_err(|arg| anyhow::anyhow!("not valid Unicode: {}", arg.display()))?;
        if !arg.starts_with('-') {
            bail!("unexpected argument: {arg}");
        }
        Ok(Some(match arg.split_once('=') {
            Some((name, value)) => (name.to_owned(), Some(value.into())),
            None => (arg, None),
        }))
    }

    fn value(&mut self, name: &str, inline: Option<OsString>) -> anyhow::Result<OsString> {
        inline
            .or_else(|| self.args.next())
            .filter(|value| !value.is_empty())
            .with_context(|| format!("{name} needs a value"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_line(line: &str) -> anyhow::Result<Command> {
        parse(line.split_whitespace().map(OsString::from))
    }

    #[test]
    fn package_defaults_to_the_host() {
        assert_eq!(
            parse_line("package").unwrap(),
            Command::Package(PackageOptions::default())
        );
    }

    #[test]
    fn package_takes_values_in_both_spellings() {
        let expected = Command::Package(PackageOptions {
            target: Some(Target::MacosArm64),
            out: Some("dist".into()),
        });
        for line in [
            "package --target aarch64-apple-darwin --out dist",
            "package --out=dist --target=aarch64-apple-darwin",
        ] {
            assert_eq!(parse_line(line).unwrap(), expected);
        }
    }

    #[test]
    fn install_tells_unanswered_add_ons_from_refused_ones() {
        assert_eq!(
            parse_line("install --cli --dir x").unwrap(),
            Command::Install(InstallOptions {
                dir: Some("x".into()),
                cli: Some(true),
                mcp: None,
                yes: false,
            })
        );
        assert_eq!(
            parse_line("install --no-mcp --yes").unwrap(),
            Command::Install(InstallOptions {
                dir: None,
                cli: None,
                mcp: Some(false),
                yes: true,
            })
        );
    }

    #[test]
    fn manifest_has_to_be_told_where_the_packages_are() {
        let expected = Command::Manifest { dir: "out".into() };
        assert_eq!(parse_line("manifest --dir out").unwrap(), expected);
        assert!(parse_line("manifest").is_err());
    }

    #[test]
    fn mistakes_are_errors() {
        for line in [
            "",
            "pack",
            "package dist",
            "package --cli",
            "package --out",
            "package --out=",
            "package --target sparc-sun-solaris",
            "install --yes=no",
            "uninstall --yes",
            "manifest --dir=",
            "manifest --key secret",
        ] {
            assert!(parse_line(line).is_err(), "{line:?}");
        }
    }

    #[test]
    fn help_is_found_everywhere() {
        for line in ["help", "--help", "package --help", "install -h"] {
            assert_eq!(parse_line(line).unwrap(), Command::Help, "{line:?}");
        }
    }

    #[test]
    fn only_a_terminal_without_yes_is_asked() {
        assert_eq!(decide(None, false, true), Decision::Ask);
        assert_eq!(decide(None, false, false), Decision::No);
        assert_eq!(decide(None, true, true), Decision::No);
        assert_eq!(decide(Some(true), true, false), Decision::Yes);
        assert_eq!(decide(Some(false), false, true), Decision::No);
    }
}
