//! Packaging and installing Floret: `cargo xtask help` lists the commands.
//!
//! Names, layouts and parsing (`args`, `layout`, `plist`) are pure and tested;
//! `package` and `install` run cargo and the platform's own tools. They choose
//! the platform at run time wherever they can, so that every build checks the
//! code for all of them. `manifest` is for the release workflow.

#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command-line tool"
)]

mod args;
mod install;
mod layout;
mod manifest;
mod package;
mod plist;
mod process;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The version of the whole workspace, which xtask shares.
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let command = match args::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("xtask: {error:#}\n\n{}", args::USAGE);
            return ExitCode::from(2);
        }
    };
    let result = match command {
        args::Command::Package(options) => package::package(&options),
        args::Command::Install(options) => install::install(&options),
        args::Command::Uninstall { dir } => install::uninstall(dir.as_deref()),
        args::Command::Manifest { dir } => manifest::manifest(&dir),
        args::Command::Help => {
            print!("{}", args::USAGE);
            Ok(())
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask is a folder of the workspace")
}

/// Cargo's build folder. It is passed on to every build, so this need not know
/// each way to configure it.
fn target_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR").filter(|dir| !dir.is_empty()) {
        // Relative to the current folder, as for cargo.
        Some(dir) => std::path::absolute(&dir).unwrap_or_else(|_| dir.into()),
        None => workspace_root().join("target"),
    }
}

fn step(message: &str) {
    println!("==> {message}");
}

fn warn(message: &str) {
    eprintln!("warning: {message}");
}
