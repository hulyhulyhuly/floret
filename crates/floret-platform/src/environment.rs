//! What a terminal of the user would find: their home folder, `PATH` and login
//! shell, and the programs on that `PATH`.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::{PlatformError, Result};

/// The part of the user's environment that [`command_line`](crate::command_line)
/// and [`ai_clients`](crate::ai_clients) read and change. Tests build their own,
/// so that they never see the real one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserEnvironment {
    pub home: Option<PathBuf>,
    pub path: OsString,
    /// macOS and Linux: the login shell. It is asked for the `PATH` a terminal
    /// has, because a program started from the Dock or a menu gets a minimal one.
    /// Without a shell, or if it does not answer, `path` is used.
    pub shell: Option<PathBuf>,
    /// Windows: `HKCU`-relative key to use instead of the user's `Environment`.
    /// The machine's `PATH` then counts as empty, and running programs are not
    /// told about changes.
    pub registry_key: Option<String>,
}

impl UserEnvironment {
    /// The environment of this process, and so of the terminal it was started in.
    pub fn current() -> Self {
        Self {
            home: std::env::home_dir().filter(|home| home.is_absolute()),
            path: std::env::var_os("PATH").unwrap_or_default(),
            shell: std::env::var_os("SHELL")
                .map(PathBuf::from)
                .filter(|shell| cfg!(unix) && shell.is_absolute()),
            registry_key: None,
        }
    }

    /// What a terminal opened now would have, for a program that may have been
    /// running for days: on Windows, its own `PATH` does not have what was
    /// installed since.
    pub fn of_new_terminals() -> Self {
        let environment = Self::current();
        #[cfg(windows)]
        let environment = Self {
            path: with_folders(
                environment.path,
                crate::command_line::folders_of_new_terminals(),
            ),
            ..environment
        };
        environment
    }

    /// The `PATH` for finding and running programs.
    ///
    /// Blocks on macOS and Linux, where it runs the login shell.
    pub(crate) fn program_path(&self) -> OsString {
        #[cfg(unix)]
        if let Some(shell) = &self.shell {
            if let Some(path) = login_shell::path(shell, self.home.as_deref()) {
                return path;
            }
            tracing::warn!(shell = %shell.display(), "the login shell did not tell its PATH");
        }
        self.path.clone()
    }
}

/// The `floret-cli` shipped next to the running program, which may be
/// `floret-cli` itself.
///
/// Links are resolved: the one that [`command_line`](crate::command_line) makes
/// may go away, and nothing else should depend on it.
pub fn bundled_cli() -> Result<PathBuf> {
    let running = std::env::current_exe()?;
    // On Windows this would only turn the path into its `\\?\` form.
    #[cfg(unix)]
    let running = running.canonicalize()?;
    let cli = running.with_file_name(format!("floret-cli{}", std::env::consts::EXE_SUFFIX));
    if cli.is_file() {
        Ok(cli)
    } else {
        Err(PlatformError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            format!("there is no floret-cli at {}", cli.display()),
        )))
    }
}

/// Rejects a program whose path cannot be recorded for later use.
pub(crate) fn validate_program(program: &Path) -> Result<()> {
    let reason = if !program.is_absolute() {
        "must be absolute"
    } else if !program.is_file() {
        "there is no such program"
    } else if program
        .components()
        .any(|part| part.as_os_str() == "AppTranslocation")
    {
        // macOS runs a freshly downloaded app from a random read-only folder
        // until the user moves it.
        "this is a temporary location; move Floret to the Applications folder first"
    } else {
        return Ok(());
    };
    Err(PlatformError::InvalidArgument {
        what: "program path",
        value: program.display().to_string(),
        reason,
    })
}

/// Whether both paths lead to the same existing file or folder.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The folders of a `PATH` value. Relative ones, which mean something else in
/// every folder, are left out.
pub(crate) fn path_folders(path: &OsStr) -> Vec<PathBuf> {
    std::env::split_paths(path)
        .filter(|folder| folder.is_absolute())
        .collect()
}

/// `path` with those of `folders` at its end that it does not have yet.
#[cfg(windows)]
fn with_folders(path: OsString, folders: Vec<PathBuf>) -> OsString {
    let known = path_folders(&path);
    let added: Vec<PathBuf> = folders
        .into_iter()
        .filter(|folder| !known.contains(folder))
        .collect();
    if added.is_empty() {
        return path;
    }
    std::env::join_paths(known.into_iter().chain(added)).unwrap_or_else(|error| {
        tracing::warn!(%error, "a new PATH entry cannot be used");
        path
    })
}

/// The first program called `name`, as a shell would look it up.
pub(crate) fn find_program(name: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    let file_names = program_file_names(name);
    folders
        .iter()
        .flat_map(|folder| file_names.iter().map(|file| folder.join(file)))
        .find(|file| is_program(file))
}

#[cfg(unix)]
fn program_file_names(name: &str) -> Vec<String> {
    vec![name.to_owned()]
}

#[cfg(unix)]
pub(crate) fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(windows)]
fn program_file_names(name: &str) -> Vec<String> {
    runnable_extensions(&std::env::var("PATHEXT").unwrap_or_default())
        .into_iter()
        .map(|extension| format!("{name}{extension}"))
        .collect()
}

/// The extensions of `PATHEXT`, in its order, that can be started without
/// looking up another program for them (as `.js` or `.py` need).
#[cfg(windows)]
fn runnable_extensions(pathext: &str) -> Vec<String> {
    const RUNNABLE: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];
    let mut listed: Vec<String> = pathext
        .split(';')
        .map(|extension| extension.trim().to_lowercase())
        .filter(|extension| RUNNABLE.contains(&extension.as_str()))
        .collect();
    if listed.is_empty() {
        listed.extend(RUNNABLE.map(str::to_owned));
    }
    listed
}

#[cfg(windows)]
pub(crate) fn is_program(path: &Path) -> bool {
    // An app from the Microsoft Store is a link that only Windows itself can
    // follow, so asking for its target may fail.
    path.metadata()
        .or_else(|_| path.symlink_metadata())
        .is_ok_and(|meta| !meta.is_dir())
}

/// What a program did within its time.
#[derive(Debug)]
pub(crate) struct Finished {
    /// `None` if it ran out of time and was stopped.
    pub(crate) status: Option<ExitStatus>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

/// Runs a program unattended: no window, no input, no terminal and no longer
/// than `timeout`.
pub(crate) fn run(command: &mut Command, timeout: Duration) -> io::Result<Finished> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    detach(command);
    let mut child = command.spawn()?;
    let stdout = Capture::start(child.stdout.take());
    let stderr = Capture::start(child.stderr.take());

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            kill_tree(&mut child);
            child.wait()?;
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };

    // Something the program left running may hold the pipes open for ever, so
    // take what is there by then.
    let deadline = Instant::now() + Duration::from_millis(500);
    Ok(Finished {
        status,
        stdout: stdout.finish(deadline),
        stderr: stderr.finish(deadline),
    })
}

/// Collects a pipe on its own thread, so that a full pipe never blocks the
/// program and an open one never blocks us.
struct Capture {
    data: Arc<Mutex<Vec<u8>>>,
    reader: Option<JoinHandle<()>>,
}

impl Capture {
    /// Far more than any answer; only bounds a program gone wild.
    const MAX_BYTES: usize = 4 * 1024 * 1024;

    fn start(pipe: Option<impl Read + Send + 'static>) -> Self {
        let data = Arc::new(Mutex::new(Vec::new()));
        let reader = pipe.map(|mut pipe| {
            let data = Arc::clone(&data);
            std::thread::spawn(move || {
                let mut buffer = [0; 8192];
                while let Ok(count @ 1..) = pipe.read(&mut buffer) {
                    let mut data = data.lock().unwrap_or_else(PoisonError::into_inner);
                    if data.len() < Self::MAX_BYTES {
                        data.extend_from_slice(&buffer[..count]);
                    }
                }
            })
        });
        Self { data, reader }
    }

    fn finish(self, deadline: Instant) -> String {
        while self.reader.as_ref().is_some_and(|it| !it.is_finished()) && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        let data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&data).into_owned()
    }
}

#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    command.creation_flags(CREATE_NO_WINDOW);
}

/// Stops the child and what it started: `codex.cmd` is only a script that runs
/// the real program.
#[cfg(windows)]
fn kill_tree(child: &mut Child) {
    let taskkill = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join(r"System32\taskkill.exe"));
    if let Some(taskkill) = taskkill {
        let mut command = Command::new(taskkill);
        command
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        detach(&mut command);
        if let Err(err) = command.status() {
            tracing::warn!(%err, "failed to run taskkill");
        }
    }
    // Fails if it is gone already, which is the point.
    let _ = child.kill();
}

/// Starts the child in a session of its own. An interactive shell would
/// otherwise take over the terminal `floret-cli` runs in, or be stopped by it.
#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;

    // SAFETY: the closure runs between fork and exec, where only
    // async-signal-safe calls are allowed; `setsid` is one, and reading errno
    // does not allocate.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Stops the child and what it started, which share the process group that
/// [`detach`] made.
#[cfg(unix)]
fn kill_tree(child: &mut Child) {
    if let Ok(group) = libc::pid_t::try_from(child.id()) {
        // SAFETY: no memory is involved. The child has not been waited for, so
        // its id cannot belong to anything else yet.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    // Fails if it is gone already, which is the point.
    let _ = child.kill();
}

#[cfg(unix)]
mod login_shell {
    use std::ffi::OsString;
    use std::path::Path;
    use std::process::Command;
    use std::time::Duration;

    use super::run;

    /// Start-up files may take a while (version managers), but a shell that waits
    /// for something must not hold us up for long.
    const TIMEOUT: Duration = Duration::from_secs(10);

    /// Surrounds the answer, since start-up files may print anything.
    const MARK: &str = "__FLORET_PATH__";

    /// The `PATH` that `shell` has as an interactive login shell.
    pub(super) fn path(shell: &Path, home: Option<&Path>) -> Option<OsString> {
        path_within(shell, home, TIMEOUT)
    }

    pub(super) fn path_within(
        shell: &Path,
        home: Option<&Path>,
        timeout: Duration,
    ) -> Option<OsString> {
        // `$PATH` is a list in some shells, so a POSIX shell prints the exported
        // variable instead. Single quotes mean the same to all of them.
        let script = format!(r#"/bin/sh -c 'printf %s "{MARK}${{PATH}}{MARK}"'"#);
        let mut command = Command::new(shell);
        command.arg("-lic").arg(script);
        if let Some(home) = home {
            command.env("HOME", home);
        }
        let finished = run(&mut command, timeout)
            .inspect_err(|err| tracing::warn!(%err, "failed to start the login shell"))
            .ok()?;
        // An answer counts even if the shell then hung or failed.
        answer(&finished.stdout).map(OsString::from)
    }

    pub(super) fn answer(output: &str) -> Option<&str> {
        let (before, _) = output.rsplit_once(MARK)?;
        let (_, path) = before.rsplit_once(MARK)?;
        (!path.is_empty()).then_some(path)
    }
}

/// Helpers for tests that put programs of their own on a `PATH`.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Writes a script that can be started as `name`: `batch` on Windows, `sh`
    /// elsewhere.
    pub(crate) fn write_program(folder: &Path, name: &str, sh: &str, batch: &str) -> PathBuf {
        std::fs::create_dir_all(folder).expect("folder");
        // Git may have changed the line ends of included scripts.
        let (sh, batch) = (sh.replace('\r', ""), batch.replace('\r', ""));
        if cfg!(windows) {
            let path = folder.join(format!("{name}.cmd"));
            std::fs::write(
                &path,
                format!("@echo off\r\n{}", batch.replace('\n', "\r\n")),
            )
            .expect("write");
            return path;
        }
        let path = folder.join(name);
        // Another process writes it. If this one did, a child that another test
        // starts meanwhile would inherit the open file, and Linux refuses to run
        // a file that is open for writing.
        let mut writer = Command::new("/bin/sh")
            .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .expect("sh");
        io::Write::write_all(
            &mut writer.stdin.take().expect("stdin"),
            format!("#!/bin/sh\n{sh}").as_bytes(),
        )
        .expect("write");
        assert!(writer.wait().expect("wait").success());
        path
    }
}

#[cfg(test)]
mod tests {
    use super::testing::write_program;
    use super::*;

    #[test]
    fn output_and_exit_code_are_collected_and_input_is_closed() {
        let temp = tempfile::tempdir().expect("temp dir");
        // Reading input would wait for ever if it were not closed.
        let program = write_program(
            temp.path(),
            "talk",
            "cat\necho out\necho err >&2\nexit 3\n",
            "set /p line=\necho out\n>&2 echo err\nexit /b 3\n",
        );
        let finished = run(&mut Command::new(program), Duration::from_secs(20)).expect("run");
        assert_eq!(finished.status.and_then(|it| it.code()), Some(3));
        assert_eq!(finished.stdout.trim(), "out");
        assert_eq!(finished.stderr.trim(), "err");
    }

    #[test]
    fn a_program_that_hangs_is_stopped_with_what_it_started() {
        let temp = tempfile::tempdir().expect("temp dir");
        // The script waits for a program of its own, which holds the pipes.
        let program = write_program(
            temp.path(),
            "hang",
            "echo before\nsleep 60\necho after\n",
            "echo before\nping -n 60 127.0.0.1 >nul\necho after\n",
        );
        let printed_within = |timeout: Duration| {
            let started = Instant::now();
            let finished = run(&mut Command::new(&program), timeout).expect("run");
            assert!(finished.status.is_none());
            assert!(started.elapsed() < timeout + Duration::from_secs(20));
            finished.stdout.trim().to_owned()
        };
        // A busy computer may not even get the script started in a short time.
        let printed = [2, 10, 30]
            .map(Duration::from_secs)
            .into_iter()
            .map(printed_within)
            .find(|printed| !printed.is_empty());
        assert_eq!(printed.as_deref(), Some("before"));
    }

    #[test]
    fn programs_are_found_in_path_order_and_folders_are_skipped() {
        let temp = tempfile::tempdir().expect("temp dir");
        let folders = ["a", "b", "c"].map(|name| temp.path().join(name));
        assert_eq!(find_program("tool", &folders), None);
        let last = write_program(&folders[2], "tool", "", "");
        std::fs::create_dir_all(folders[0].join("tool")).expect("folder of that name");
        // Not runnable: no execute bit, or no extension Windows knows.
        std::fs::create_dir_all(&folders[1]).expect("folder");
        std::fs::write(folders[1].join("tool"), "text").expect("write");
        assert_eq!(find_program("tool", &folders), Some(last));

        let path = std::env::join_paths([Path::new("relative"), &folders[2]]).expect("join");
        assert_eq!(path_folders(&path), [folders[2].clone()]);
    }

    #[test]
    fn only_lasting_programs_are_accepted() {
        let temp = tempfile::tempdir().expect("temp dir");
        let program = temp.path().join("floret-cli");
        assert!(validate_program(&program).is_err(), "missing");
        std::fs::write(&program, "").expect("write");
        validate_program(&program).expect("absolute and there");
        assert!(validate_program(Path::new("floret-cli")).is_err());

        let moved = temp.path().join("AppTranslocation/0/d/Floret.app");
        std::fs::create_dir_all(&moved).expect("folder");
        std::fs::write(moved.join("floret-cli"), "").expect("write");
        assert!(validate_program(&moved.join("floret-cli")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn folders_added_since_the_start_come_last_and_once() {
        let folders = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        let path = OsString::from(r"C:\a;C:\b");
        assert_eq!(
            with_folders(path.clone(), folders(&[r"C:\b", r"C:\new tools", r"C:\a"])),
            r"C:\a;C:\b;C:\new tools"
        );
        assert_eq!(with_folders(path.clone(), folders(&[r"C:\a"])), path);
        // A quote cannot be part of a `PATH`.
        assert_eq!(with_folders(path.clone(), folders(&["C:\\\""])), path);

        let own = std::env::var_os("PATH").unwrap_or_default();
        // `floret-cli` must not use tools that its terminal does not have. Its
        // tests rely on that to stay away from the real ones.
        assert_eq!(UserEnvironment::current().path, own);
        let own = path_folders(&own);
        let new = path_folders(&UserEnvironment::of_new_terminals().path);
        assert_eq!(new[..own.len()], own, "nothing is lost or reordered");
    }

    #[cfg(windows)]
    #[test]
    fn only_extensions_that_run_by_themselves_are_looked_for() {
        assert_eq!(
            runnable_extensions(".COM;.EXE;.BAT;.CMD;.VBS;.JS;.PY"),
            [".com", ".exe", ".bat", ".cmd"]
        );
        assert_eq!(runnable_extensions(".CMD; .exe"), [".cmd", ".exe"]);
        assert_eq!(runnable_extensions("").len(), 4);
    }

    #[cfg(unix)]
    mod shells {
        use super::*;

        fn environment(shell: PathBuf) -> UserEnvironment {
            UserEnvironment {
                home: None,
                path: "/from/process".into(),
                shell: Some(shell),
                registry_key: None,
            }
        }

        /// A shell that runs `start_up` before the command it is given.
        fn shell(folder: &Path, start_up: &str) -> PathBuf {
            let script = format!("[ \"$1\" = -lic ] || exit 9\n{start_up}\neval \"$2\"\n");
            write_program(folder, "shell", &script, "")
        }

        #[test]
        fn the_login_shell_is_asked_even_if_it_is_chatty() {
            let temp = tempfile::tempdir().expect("temp dir");
            let shell = shell(
                temp.path(),
                "echo Welcome; echo PATH=/fake\nPATH='/from/shell:/my tools'; export PATH\n\
                 trap 'echo Bye' EXIT",
            );
            assert_eq!(environment(shell).program_path(), "/from/shell:/my tools");
        }

        #[test]
        fn a_shell_without_an_answer_falls_back_to_the_process() {
            let temp = tempfile::tempdir().expect("temp dir");
            let refusing = write_program(temp.path(), "nologin", "echo go away; exit 1\n", "");
            for shell in [refusing, temp.path().join("missing")] {
                assert_eq!(environment(shell).program_path(), "/from/process");
            }
        }

        #[test]
        fn a_shell_that_hangs_is_given_up() {
            let temp = tempfile::tempdir().expect("temp dir");
            let shell = shell(temp.path(), "sleep 60");
            let started = Instant::now();
            let timeout = Duration::from_millis(500);
            assert_eq!(login_shell::path_within(&shell, None, timeout), None);
            assert!(started.elapsed() < Duration::from_secs(20));
        }

        #[test]
        fn real_shells_answer() {
            // Not the start-up files of whoever runs the tests.
            let home = tempfile::tempdir().expect("temp dir");
            for shell in ["/bin/sh", "/bin/bash", "/bin/zsh", "/usr/bin/fish"].map(PathBuf::from) {
                if shell.exists() {
                    let path = login_shell::path(&shell, Some(home.path()));
                    assert!(path.is_some(), "{}", shell.display());
                }
            }
        }

        #[test]
        fn the_last_complete_answer_counts() {
            let mark = "__FLORET_PATH__";
            let answer = |text: &str| login_shell::answer(text).map(str::to_owned);
            assert_eq!(
                answer(&format!("+ {mark}x{mark}\n{mark}/bin{mark}bye")),
                Some("/bin".to_owned())
            );
            assert_eq!(answer("nothing"), None);
            assert_eq!(answer(&format!("{mark}/bin")), None);
            assert_eq!(answer(&format!("{mark}{mark}")), None);
        }
    }
}
