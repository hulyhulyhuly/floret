//! `cargo xtask install` and `uninstall`: Floret from source, for one user.

use std::fs::OpenOptions;
use std::io::{ErrorKind, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, bail};

use crate::args::{Decision, InstallOptions, decide};
use crate::layout::{self, Os, Target};
use crate::package::{Stage, copy_bundle, system32};
use crate::process::{output, run, succeeds};
use crate::{step, warn, workspace_root};

/// Between a file's name and a timestamp, for a copy moved out of the way. The
/// Windows installer cleans up the same names.
const OLD_MARKER: &str = ".old-";

pub fn install(options: &InstallOptions) -> anyhow::Result<()> {
    let target = Target::host()?;
    let dir = absolute(options.dir.as_deref())?;
    // Before the build: nobody wants to wait minutes for it and be asked then.
    let add_ons = choose_add_ons(options)?;

    let stage = Stage::build(target)?;
    let cli = match target.os() {
        Os::Windows => install_windows(&stage, dir)?,
        Os::Macos => install_macos(&stage, dir)?,
        Os::Linux => install_linux(&stage, dir)?,
    };

    for name in add_ons {
        step(&format!("Running floret-cli setup {name} add"));
        run(Command::new(&cli).args(["setup", name, "add"]))
            .with_context(|| format!("Floret is installed, but not its add-on ({name})"))?;
    }
    Ok(())
}

pub fn uninstall(dir: Option<&Path>) -> anyhow::Result<()> {
    let dir = absolute(dir)?;
    match Target::host()?.os() {
        Os::Windows => uninstall_windows(dir),
        Os::Macos => uninstall_macos(dir),
        Os::Linux => uninstall_linux(dir),
    }
}

fn absolute(dir: Option<&Path>) -> anyhow::Result<Option<PathBuf>> {
    Ok(dir.map(std::path::absolute).transpose()?)
}

/// The names of the add-ons to set up, as `floret-cli setup` knows them.
fn choose_add_ons(options: &InstallOptions) -> anyhow::Result<Vec<&'static str>> {
    let add_ons = [
        (
            "path",
            options.cli,
            "Also make floret-cli available in terminals, by adding it to your PATH?",
        ),
        (
            "mcp",
            options.mcp,
            "Also let the AI tools on this computer read and change your notes, \
             by adding Floret's MCP server to their settings?",
        ),
    ];
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let mut chosen = Vec::new();
    for (name, choice, question) in add_ons {
        let wanted = match decide(choice, options.yes, interactive) {
            Decision::Yes => true,
            Decision::No => false,
            Decision::Ask => ask(question)?,
        };
        if wanted {
            chosen.push(name);
        }
    }
    Ok(chosen)
}

fn ask(question: &str) -> anyhow::Result<bool> {
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(is_yes(&answer))
}

fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
}

fn env_dir(name: &str) -> anyhow::Result<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .with_context(|| format!("{name} is not set"))
}

/// Lets a Floret running from `exe` save everything and quit.
fn quit_floret(exe: &Path) {
    if exe.is_file() && is_running(exe) {
        step("Quitting the running Floret");
        // Versions before 1.0 do not know the option.
        if !succeeds(Command::new(exe).arg("--quit")) {
            warn("Floret is still running; quit it yourself and start it again");
        }
    }
}

/// Only for Windows and macOS; on Linux, `install.sh` takes care of this.
fn is_running(exe: &Path) -> bool {
    if cfg!(windows) {
        // Windows lets nobody open a running program for writing. (Appending is
        // a right of its own, which it does not check.)
        const ERROR_SHARING_VIOLATION: i32 = 32;
        OpenOptions::new()
            .write(true)
            .open(exe)
            .is_err_and(|error| error.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
    } else {
        // Prints the full path of every running program, which leads around
        // symbolic links: a Floret in /tmp shows up in /private/tmp.
        let is_exe = |program: &Path| {
            program == exe
                || program.file_name() == exe.file_name()
                    && matches!(
                        (program.canonicalize(), exe.canonicalize()),
                        (Ok(program), Ok(exe)) if program == exe
                    )
        };
        output(Command::new("ps").args(["-axo", "comm="]))
            .is_ok_and(|list| list.lines().any(|line| is_exe(Path::new(line.trim_end()))))
    }
}

/// Asks the installed `cli` to undo the add-ons. It may be too old to know how,
/// which is no reason to keep it.
fn remove_add_ons(cli: &Path) {
    for name in ["mcp", "path"] {
        if cli.is_file() && !succeeds(Command::new(cli).args(["setup", name, "remove"])) {
            warn(&format!("floret-cli setup {name} remove failed"));
        }
    }
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

fn windows_dir(dir: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    match dir {
        Some(dir) => Ok(dir),
        None => Ok(env_dir("LOCALAPPDATA")?.join(r"Programs\Floret")),
    }
}

fn start_menu_shortcut() -> anyhow::Result<PathBuf> {
    Ok(env_dir("APPDATA")?.join(r"Microsoft\Windows\Start Menu\Programs\Floret.lnk"))
}

fn install_windows(stage: &Stage, dir: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let dir = windows_dir(dir)?;
    let [app, cli] = layout::programs(Target::WindowsX64).map(|name| dir.join(name));
    quit_floret(&app);

    step(&format!("Installing into {}", dir.display()));
    std::fs::create_dir_all(&dir)?;
    for item in stage.items() {
        replace_file(&stage.path(item.path), &dir.join(item.path))?;
    }
    delete_old_copies(&dir)?;

    powershell(CREATE_SHORTCUT, &app, &start_menu_shortcut()?)
        .context("Floret is installed, but not its Start menu shortcut")?;
    println!("Floret is in the Start menu.");
    Ok(cli)
}

fn uninstall_windows(dir: Option<PathBuf>) -> anyhow::Result<()> {
    let dir = windows_dir(dir)?;
    if dir.join("unins000.exe").exists() {
        bail!(
            "the Floret in {} was put there by its installer; \
             remove it in the Windows settings, under Apps",
            dir.display()
        );
    }
    let [app, cli] = layout::programs(Target::WindowsX64).map(|name| dir.join(name));
    if !app.exists() && !cli.exists() {
        bail!("there is no Floret in {}", dir.display());
    }
    quit_floret(&app);
    remove_add_ons(&cli);
    if let Err(error) = powershell(REMOVE_TRACES, &app, &start_menu_shortcut()?) {
        warn(&format!(
            "could not remove the shortcut and the login entry: {error:#}"
        ));
    }

    step(&format!("Removing Floret from {}", dir.display()));
    for item in layout::contents(Target::WindowsX64) {
        let path = dir.join(item.path);
        // Renamed first, so that a program still in use is at least not found
        // under its name any more.
        if path.exists() {
            std::fs::rename(&path, old_path(&path))
                .with_context(|| format!("could not remove {}", path.display()))?;
        }
    }
    let is_in_use = delete_old_copies(&dir)? | delete_update_folders(&dir);
    if is_in_use {
        warn(&format!(
            "a program from {} is still in use; delete the folder once it is not",
            dir.display()
        ));
    }
    // Fails if there are other files, which are not ours to delete.
    let _ = std::fs::remove_dir(&dir);
    Ok(())
}

/// Puts a copy of `from` at `to`. Windows can rename a running program but not
/// replace it, and an AI tool may keep floret-cli running for hours.
fn replace_file(from: &Path, to: &Path) -> anyhow::Result<()> {
    let replace = || {
        let new = with_suffix(to, ".new");
        std::fs::copy(from, &new)?;
        if to.exists() {
            std::fs::rename(to, old_path(to))?;
        }
        std::fs::rename(&new, to)
    };
    replace().with_context(|| format!("could not write {}", to.display()))
}

/// Deletes what [`replace_file`] moved away. Returns whether some of it is
/// still in use; the next installation tries again.
fn delete_old_copies(dir: &Path) -> anyhow::Result<bool> {
    let mut in_use = false;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if is_old_copy(&entry.file_name().to_string_lossy()) {
            in_use |= std::fs::remove_file(entry.path()).is_err();
        }
    }
    Ok(in_use)
}

/// Deletes what updates from inside the app have left. Returns whether some of it
/// is still in use.
fn delete_update_folders(dir: &Path) -> bool {
    let mut in_use = false;
    for folder in floret_update::work_folders(dir) {
        in_use |= std::fs::remove_dir_all(folder).is_err();
    }
    in_use
}

fn is_old_copy(name: &str) -> bool {
    layout::contents(Target::WindowsX64).iter().any(|item| {
        name.strip_prefix(item.path)
            .is_some_and(|rest| rest.starts_with(OLD_MARKER))
    })
}

fn old_path(path: &Path) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    with_suffix(path, &format!("{OLD_MARKER}{}", now.as_millis()))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

const CREATE_SHORTCUT: &str = "
[void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($env:FLORET_LINK))
$link = (New-Object -ComObject WScript.Shell).CreateShortcut($env:FLORET_LINK)
$link.TargetPath = $env:FLORET_EXE
$link.WorkingDirectory = [IO.Path]::GetDirectoryName($env:FLORET_EXE)
$link.Save()
";

/// Removes the shortcut and the login entry (see `autostart.rs` in
/// floret-platform), unless they start another copy of Floret.
const REMOVE_TRACES: &str = r#"
$ignoreCase = [StringComparison]::OrdinalIgnoreCase
if ([IO.File]::Exists($env:FLORET_LINK)) {
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($env:FLORET_LINK)
    if ($link.TargetPath.Equals($env:FLORET_EXE, $ignoreCase)) {
        [IO.File]::Delete($env:FLORET_LINK)
    }
}
$current = 'Software\Microsoft\Windows\CurrentVersion'
$run = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("$current\Run", $true)
$command = if ($run) { $run.GetValue('floret') }
if ("$command".StartsWith('"' + $env:FLORET_EXE + '"', $ignoreCase)) {
    $run.DeleteValue('floret')
    $approved = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey(
        "$current\Explorer\StartupApproved\Run", $true)
    if ($approved) { $approved.DeleteValue('floret', $false) }
}
"#;

/// The scripts get their paths as variables, so nothing needs quoting, and use
/// .NET directly, because PowerShell's own modules may not load when a newer
/// PowerShell started us.
fn powershell(script: &str, exe: &Path, shortcut: &Path) -> anyhow::Result<()> {
    output(
        Command::new(system32().join(r"WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!("$ErrorActionPreference = 'Stop'\n{script}"))
            .env("FLORET_EXE", exe)
            .env("FLORET_LINK", shortcut),
    )
    .map(drop)
}

// ---------------------------------------------------------------------------
// macOS
// ---------------------------------------------------------------------------

const APP_IN_BUNDLE: &str = "Contents/MacOS/floret";
const CLI_IN_BUNDLE: &str = "Contents/MacOS/floret-cli";

fn install_macos(stage: &Stage, dir: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let dir = match dir {
        Some(dir) => dir,
        None if is_writable(Path::new("/Applications")) => "/Applications".into(),
        None => env_dir("HOME")?.join("Applications"),
    };
    let bundle = dir.join("Floret.app");
    quit_floret(&bundle.join(APP_IN_BUNDLE));

    step(&format!("Installing {}", bundle.display()));
    std::fs::create_dir_all(&dir)?;
    // Copied under another name first: a failure must not leave half an app.
    let new = dir.join(format!(".Floret.app.new-{}", std::process::id()));
    copy_bundle(&stage.path("Floret.app"), &new)?;
    if bundle.exists() {
        let old = dir.join(format!(".Floret.app{OLD_MARKER}{}", std::process::id()));
        std::fs::rename(&bundle, &old)
            .with_context(|| format!("could not replace {}", bundle.display()))?;
        if let Err(error) = std::fs::rename(&new, &bundle) {
            std::fs::rename(&old, &bundle)?;
            return Err(error).context("could not put the new Floret.app in place");
        }
        std::fs::remove_dir_all(&old)?;
    } else {
        std::fs::rename(&new, &bundle)?;
    }
    Ok(bundle.join(CLI_IN_BUNDLE))
}

fn uninstall_macos(dir: Option<PathBuf>) -> anyhow::Result<()> {
    let home = env_dir("HOME")?;
    let dirs = match dir {
        Some(dir) => vec![dir],
        None => vec!["/Applications".into(), home.join("Applications")],
    };
    let bundle = dirs
        .iter()
        .map(|dir| dir.join("Floret.app"))
        .find(|bundle| bundle.join(APP_IN_BUNDLE).is_file())
        .context("Floret.app was not found")?;
    let app = bundle.join(APP_IN_BUNDLE);
    quit_floret(&app);
    remove_add_ons(&bundle.join(CLI_IN_BUNDLE));

    // See `autostart.rs` in floret-platform.
    let agent = home.join("Library/LaunchAgents/floret.plist");
    match std::fs::read_to_string(&agent) {
        Ok(plist) if launch_agent_starts(&plist, &app) => std::fs::remove_file(&agent)?,
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => warn(&format!("could not read {}: {error}", agent.display())),
    }

    step(&format!("Removing {}", bundle.display()));
    std::fs::remove_dir_all(&bundle)?;
    if let Some(dir) = bundle.parent() {
        delete_update_folders(dir);
    }
    Ok(())
}

/// Whether the login entry `plist` belongs to this `app` and not another copy.
fn launch_agent_starts(plist: &str, app: &Path) -> bool {
    let app = app.to_string_lossy();
    // Escaped as autostart.rs does, as far as folder names go.
    let app = app.replace('&', "&amp;").replace('\'', "&apos;");
    plist.contains(&format!("<string>{app}</string>"))
}

/// By trying it: `/Applications` belongs to the administrators, and its mode
/// does not tell whether the user is one.
fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".floret-{}", std::process::id()));
    std::fs::create_dir(&probe).is_ok() && std::fs::remove_dir(&probe).is_ok()
}

// ---------------------------------------------------------------------------
// Linux
// ---------------------------------------------------------------------------

fn linux_prefix(dir: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    match dir {
        Some(dir) => Ok(dir),
        None => Ok(env_dir("HOME")?.join(".local")),
    }
}

fn install_linux(stage: &Stage, dir: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let prefix = linux_prefix(dir)?;
    run(Command::new("sh")
        .arg(stage.path("floret/install.sh"))
        .arg("--prefix")
        .arg(&prefix))?;
    Ok(prefix.join("bin/floret-cli"))
}

fn uninstall_linux(dir: Option<PathBuf>) -> anyhow::Result<()> {
    run(Command::new("sh")
        .arg(workspace_root().join("packaging/linux/install.sh"))
        .arg("--uninstall")
        .arg("--prefix")
        .arg(linux_prefix(dir)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_yes_counts() {
        for answer in ["y\n", "Y\r\n", " yes "] {
            assert!(is_yes(answer), "{answer:?}");
        }
        for answer in ["", "\n", "n", "yep"] {
            assert!(!is_yes(answer), "{answer:?}");
        }
    }

    /// Linux' `ps` prints only names, and does not need to: see [`is_running`].
    #[cfg(target_os = "macos")]
    #[test]
    fn a_running_program_is_found_through_a_link() {
        let this = std::env::current_exe().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(this.parent().unwrap(), &link).unwrap();
        let copy = dir.path().join(this.file_name().unwrap());
        std::fs::write(&copy, "").unwrap();

        assert!(is_running(&this));
        assert!(is_running(&link.join(this.file_name().unwrap())));
        assert!(!is_running(&copy), "another file with the same name");
    }

    #[test]
    fn replacing_leaves_the_new_file_and_an_old_copy_to_delete() {
        let dir = tempfile::tempdir().unwrap();
        let count = || std::fs::read_dir(dir.path()).unwrap().count();
        let from = dir.path().join("built.exe");
        let to = dir.path().join("floret.exe");
        std::fs::write(&from, "new").unwrap();
        std::fs::write(&to, "old").unwrap();

        replace_file(&from, &to).unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "new");
        assert_eq!(count(), 3);

        assert!(!delete_old_copies(dir.path()).unwrap());
        assert_eq!(count(), 2);
    }

    #[test]
    fn folders_of_updates_are_deleted_and_others_are_not() {
        let dir = tempfile::tempdir().unwrap();
        for folder in [".floret-update-x1/old", "notes"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        assert!(!delete_update_folders(dir.path()));
        assert!(!dir.path().join(".floret-update-x1").exists());
        assert!(dir.path().join("notes").exists());
    }

    #[test]
    #[cfg(windows)]
    fn a_running_program_is_noticed() {
        let this = std::env::current_exe().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("copy.exe");
        std::fs::copy(&this, &copy).unwrap();
        assert!(is_running(&this));
        assert!(!is_running(&copy));
    }

    #[test]
    fn only_our_own_old_copies_are_deleted() {
        assert!(is_old_copy("floret-cli.exe.old-1766620800000"));
        assert!(is_old_copy("NOTICE.txt.old-1"));
        assert!(!is_old_copy("floret-cli.exe"));
        assert!(!is_old_copy("notes.old-1"));
    }

    #[test]
    fn the_login_entry_of_another_copy_is_told_apart() {
        let plist = "<array>\n<string>/A &amp; B/Floret.app/Contents/MacOS/floret</string>";
        let starts = |app| launch_agent_starts(plist, Path::new(app));
        assert!(starts("/A & B/Floret.app/Contents/MacOS/floret"));
        assert!(!starts("/Applications/Floret.app/Contents/MacOS/floret"));
    }

    #[test]
    fn a_missing_folder_is_not_writable() {
        let dir = tempfile::tempdir().unwrap();
        assert!(is_writable(dir.path()));
        assert!(!is_writable(&dir.path().join("missing")));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
