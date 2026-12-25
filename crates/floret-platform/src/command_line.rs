//! Makes `floret-cli` available as a command: says whether a new terminal finds
//! it, puts it on the user's `PATH` and takes it off again.
//!
//! On Windows the folder of the program becomes an entry of the user's `Path`
//! variable. On macOS and Linux a symbolic link goes into a folder that is on
//! the `PATH` already, so no shell file has to be edited.
//!
//! Every call blocks: it runs the login shell on macOS and Linux, and tells
//! running programs about the change on Windows. Call them on a background
//! thread.

use std::path::{Path, PathBuf};

use crate::Result;
use crate::environment::{UserEnvironment, find_program, same_file, validate_program};

const COMMAND: &str = "floret-cli";

/// What a new terminal finds when the user types `floret-cli`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    ThisProgram,
    /// Another `floret-cli` comes first on the `PATH`.
    OtherProgram(PathBuf),
    /// macOS and Linux: the command is there, but its folder is not on the
    /// `PATH`, and only the user can change that.
    FolderNotOnPath(PathAdvice),
    Nowhere,
}

/// How the user puts a folder on the `PATH` of their shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathAdvice {
    pub folder: PathBuf,
    /// The exact line, in the language of the user's shell.
    pub line: String,
    /// The file to add the line to; `None` if running it once is enough.
    pub file: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLineStatus {
    pub reach: Reach,
    /// What [`CommandLine::remove`] would take away: the folder on the `Path`
    /// (Windows) or the link (macOS and Linux). `None` if there is nothing, also
    /// if the program is reachable without Floret's doing.
    pub entry: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLineChange {
    /// `false` if everything was as wanted already.
    pub changed: bool,
    pub status: CommandLineStatus,
}

/// Puts one `floret-cli` on the user's `PATH`.
#[derive(Debug, Clone)]
pub struct CommandLine {
    program: PathBuf,
    environment: UserEnvironment,
    /// Folders for the link besides `~/.local/bin`, used only if they are on the
    /// `PATH` and writable.
    #[cfg(unix)]
    shared_folders: Vec<PathBuf>,
}

impl CommandLine {
    /// `program` is the absolute path of `floret-cli`, normally
    /// [`bundled_cli`](crate::environment::bundled_cli).
    pub fn new(program: PathBuf, environment: UserEnvironment) -> Self {
        Self {
            program,
            environment,
            #[cfg(unix)]
            shared_folders: ["/usr/local/bin", "/opt/homebrew/bin"]
                .map(PathBuf::from)
                .to_vec(),
        }
    }

    /// The first `floret-cli` in `folders`, compared with this one.
    fn find_in(&self, folders: &[PathBuf]) -> Option<Reach> {
        find_program(COMMAND, folders).map(|found| {
            if same_file(&found, &self.program) {
                Reach::ThisProgram
            } else {
                Reach::OtherProgram(found)
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Windows: the `Path` value
// ---------------------------------------------------------------------------

/// Reading and editing the text of a `Path` value.
///
/// Everything but our own entry stays exactly as it is, however odd: the value
/// is shared by every program the user has installed.
#[cfg(any(windows, test))]
mod path_value {
    /// Resolves `%NAME%`; returns `None` for unknown variables, which Windows
    /// leaves as they are.
    pub(super) type Lookup<'a> = &'a dyn Fn(&str) -> Option<String>;

    /// The entries as written. Joining them with `;` gives `text` again.
    pub(super) fn entries(text: &str) -> Vec<&str> {
        let mut quoted = false;
        // A folder name may contain `;`, and is then quoted.
        text.split(|ch| {
            quoted ^= ch == '"';
            ch == ';' && !quoted
        })
        .collect()
    }

    /// The folder an entry stands for.
    pub(super) fn folder(entry: &str, lookup: Lookup) -> String {
        expand(entry, lookup).replace('"', "").trim().to_owned()
    }

    fn expand(text: &str, lookup: Lookup) -> String {
        let mut expanded = String::with_capacity(text.len());
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('%') {
            expanded.push_str(before);
            let variable = after
                .split_once('%')
                .and_then(|(name, tail)| Some((lookup(name)?, tail)));
            match variable {
                Some((value, tail)) => {
                    expanded.push_str(&value);
                    rest = tail;
                }
                None => {
                    expanded.push('%');
                    rest = after;
                }
            }
        }
        expanded.push_str(rest);
        expanded
    }

    /// Two spellings of a folder that Windows does not distinguish are equal in
    /// this form.
    fn comparable(folder: &str) -> String {
        folder
            .replace('/', r"\")
            .trim_end_matches('\\')
            .to_lowercase()
    }

    fn names(entry: &str, wanted: &str, lookup: Lookup) -> bool {
        comparable(&folder(entry, lookup)) == comparable(wanted)
    }

    pub(super) fn contains(text: &str, wanted: &str, lookup: Lookup) -> bool {
        entries(text)
            .into_iter()
            .any(|entry| names(entry, wanted, lookup))
    }

    /// `text` with `wanted` at its end, or `None` if it would not be understood
    /// there: `wanted` contains `;` or a variable, or `text` has a quote that is
    /// never closed.
    pub(super) fn with(text: &str, wanted: &str, lookup: Lookup) -> Option<String> {
        let separator = if text.is_empty() || text.ends_with(';') {
            ""
        } else {
            ";"
        };
        let added = format!("{text}{separator}{wanted}");
        contains(&added, wanted, lookup).then_some(added)
    }

    /// `text` without any entry for `unwanted`.
    pub(super) fn without(text: &str, unwanted: &str, lookup: Lookup) -> String {
        entries(text)
            .into_iter()
            .filter(|entry| !names(entry, unwanted, lookup))
            .collect::<Vec<_>>()
            .join(";")
    }

    /// Whether programs would still get the whole `PATH`, which is the machine's
    /// followed by the user's. An environment variable holds 32,767 UTF-16 units
    /// with its terminating NUL.
    pub(super) fn fits(machine: &str, user: &str) -> bool {
        const MAX_UNITS: usize = 32_766;
        machine.encode_utf16().count() + 1 + user.encode_utf16().count() <= MAX_UNITS
    }
}

#[cfg(windows)]
pub(crate) use windows::folders_of_new_terminals;

#[cfg(windows)]
mod windows {
    use std::ffi::OsStr;
    use std::ptr;
    use std::sync::mpsc;
    use std::time::Duration;

    use windows_sys::Win32::System::Registry::{KEY_QUERY_VALUE, KEY_SET_VALUE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    use super::*;
    use crate::PlatformError;
    use crate::registry::{RegKey, TextValue};
    use crate::win32::to_wide;

    const USER_KEY: &str = "Environment";
    const MACHINE_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
    const VALUE: &str = "Path";

    impl TextValue {
        fn lookup(&self) -> impl Fn(&str) -> Option<String> + use<> {
            let expands = self.expands;
            move |name| std::env::var(name).ok().filter(|_| expands)
        }

        fn contains(&self, folder: &str) -> bool {
            path_value::contains(&self.text, folder, &self.lookup())
        }

        fn folders(&self) -> impl Iterator<Item = PathBuf> {
            path_value::entries(&self.text)
                .into_iter()
                .map(|entry| PathBuf::from(path_value::folder(entry, &self.lookup())))
                .filter(|folder| folder.is_absolute())
        }
    }

    impl CommandLine {
        pub fn status(&self) -> Result<CommandLineStatus> {
            let key = RegKey::open(self.user_key(), KEY_QUERY_VALUE)?;
            let user = match &key {
                Some(key) => read_path(key)?,
                None => empty_path(),
            };
            self.status_with(&self.machine_path()?, &user)
        }

        /// Idempotent; appends the folder of the program to the user's `Path`.
        pub fn add(&self) -> Result<CommandLineChange> {
            validate_program(&self.program)?;
            let folder = self.folder()?;
            let machine = self.machine_path()?;
            let key = RegKey::create(self.user_key(), KEY_QUERY_VALUE | KEY_SET_VALUE)?;
            let mut user = read_path(&key)?;

            let changed = !user.contains(folder) && !machine.contains(folder);
            if changed {
                let refuse = |reason| PlatformError::InvalidArgument {
                    what: "folder for PATH",
                    value: folder.to_owned(),
                    reason,
                };
                user.text =
                    path_value::with(&user.text, folder, &user.lookup()).ok_or_else(|| {
                        refuse("it contains ';' or '%', or a quote in PATH is not closed")
                    })?;
                if !path_value::fits(&machine.text, &user.text) {
                    return Err(refuse(
                        "PATH would get too long; remove unused entries first",
                    ));
                }
                self.write_path(&key, &user)?;
            }
            Ok(CommandLineChange {
                changed,
                status: self.status_with(&machine, &user)?,
            })
        }

        /// Idempotent; takes only the folder of the program off the user's
        /// `Path`, and leaves it there if other programs need it too.
        pub fn remove(&self) -> Result<CommandLineChange> {
            let folder = self.folder()?;
            let mut changed = false;
            let mut user = empty_path();
            if let Some(key) = RegKey::open(self.user_key(), KEY_QUERY_VALUE | KEY_SET_VALUE)? {
                user = read_path(&key)?;
                changed = self.owns_entry(&user)?;
                if changed {
                    user.text = path_value::without(&user.text, folder, &user.lookup());
                    self.write_path(&key, &user)?;
                }
            }
            Ok(CommandLineChange {
                changed,
                status: self.status_with(&self.machine_path()?, &user)?,
            })
        }

        fn status_with(&self, machine: &TextValue, user: &TextValue) -> Result<CommandLineStatus> {
            // Not the `PATH` of this process, which does not know about changes
            // made since it was started.
            let folders: Vec<PathBuf> = machine.folders().chain(user.folders()).collect();
            let entry = if self.owns_entry(user)? {
                Some(PathBuf::from(self.folder()?))
            } else {
                None
            };
            Ok(CommandLineStatus {
                reach: self.find_in(&folders).unwrap_or(Reach::Nowhere),
                entry,
            })
        }

        /// Whether the user's `Path` has the folder of the program, and only
        /// Floret uses that folder. Someone who copied `floret-cli` to where
        /// their other tools are must not lose those with it.
        fn owns_entry(&self, user: &TextValue) -> Result<bool> {
            let folder = self.folder()?;
            Ok(user.contains(folder) && !holds_other_programs(Path::new(folder)))
        }

        fn folder(&self) -> Result<&str> {
            self.program
                .parent()
                .filter(|folder| folder.is_absolute())
                .and_then(Path::to_str)
                .ok_or_else(|| PlatformError::InvalidArgument {
                    what: "program path",
                    value: self.program.display().to_string(),
                    reason: "must be absolute and valid Unicode",
                })
        }

        fn user_key(&self) -> &str {
            self.environment.registry_key.as_deref().unwrap_or(USER_KEY)
        }

        fn machine_path(&self) -> Result<TextValue> {
            if self.environment.registry_key.is_some() {
                return Ok(empty_path());
            }
            machine_path()
        }

        fn write_path(&self, key: &RegKey, value: &TextValue) -> Result<()> {
            key.set_text(VALUE, value)?;
            tracing::debug!("user PATH changed");
            if self.environment.registry_key.is_none() {
                announce_change();
            }
            Ok(())
        }
    }

    /// The folders on the `PATH` of a terminal that is opened now.
    pub(crate) fn folders_of_new_terminals() -> Vec<PathBuf> {
        let user = || match RegKey::open(USER_KEY, KEY_QUERY_VALUE)? {
            Some(key) => read_path(&key),
            None => Ok(empty_path()),
        };
        [machine_path(), user()]
            .into_iter()
            .filter_map(|path| {
                path.inspect_err(|error| tracing::warn!(%error, "cannot read a PATH"))
                    .ok()
            })
            .flat_map(|path| path.folders().collect::<Vec<_>>())
            .collect()
    }

    fn machine_path() -> Result<TextValue> {
        match RegKey::open_machine(MACHINE_KEY)? {
            Some(key) => read_path(&key),
            None => Ok(empty_path()),
        }
    }

    /// What a missing value stands for, with the type Windows itself creates.
    fn empty_path() -> TextValue {
        TextValue {
            text: String::new(),
            expands: true,
        }
    }

    fn read_path(key: &RegKey) -> Result<TextValue> {
        Ok(key.text(VALUE)?.unwrap_or_else(empty_path))
    }

    fn holds_other_programs(folder: &Path) -> bool {
        let is_other = |path: PathBuf| {
            let extension = path.extension().and_then(OsStr::to_str).unwrap_or_default();
            let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
            let name = name.to_lowercase();
            ["exe", "com", "bat", "cmd"]
                .iter()
                .any(|it| it.eq_ignore_ascii_case(extension))
                // `unins000.exe` is the uninstaller of Inno Setup.
                && !name.starts_with("floret")
                && !name.starts_with("unins")
        };
        std::fs::read_dir(folder)
            .is_ok_and(|items| items.flatten().any(|item| is_other(item.path())))
    }

    /// Tells running programs, above all Explorer, which starts most others, to
    /// read the environment again. The change counts either way, so this neither
    /// fails nor waits for long.
    fn announce_change() {
        const PER_WINDOW_MS: u32 = 1000;
        const TOTAL: Duration = Duration::from_secs(5);

        let (done, finished) = mpsc::channel();
        // The time-out of the call counts for each window anew, so the total is
        // limited by not waiting for the thread.
        std::thread::spawn(move || {
            let area = to_wide(USER_KEY);
            // SAFETY: `area` is NUL-terminated and outlives the call, which
            // returns only after the last window was asked; the result pointer
            // may be null.
            unsafe {
                SendMessageTimeoutW(
                    HWND_BROADCAST,
                    WM_SETTINGCHANGE,
                    0,
                    area.as_ptr() as isize,
                    SMTO_ABORTIFHUNG,
                    PER_WINDOW_MS,
                    ptr::null_mut(),
                )
            };
            // Nobody listens any more if it took too long.
            let _ = done.send(());
        });
        if finished.recv_timeout(TOTAL).is_err() {
            tracing::warn!("some programs were slow to take notice of the new PATH");
        }
    }
}

// ---------------------------------------------------------------------------
// macOS and Linux: a link in a folder on the `PATH`
// ---------------------------------------------------------------------------

/// The file bash reads in the terminals of macOS, which open login shells: only
/// the first of these that exists, and never `~/.bashrc`. A new `.bash_profile`
/// would hide the `.profile` of the user.
#[cfg(any(unix, test))]
fn bash_login_file(home: Option<&Path>) -> &'static str {
    [
        (".bash_profile", "~/.bash_profile"),
        (".bash_login", "~/.bash_login"),
        (".profile", "~/.profile"),
    ]
    .into_iter()
    .find(|(name, _)| home.is_some_and(|home| home.join(name).is_file()))
    .map_or("~/.bash_profile", |(_, shown)| shown)
}

/// The advice for a user whose login shell is `shell`.
#[cfg(any(unix, test))]
fn path_advice(
    folder: &Path,
    home: Option<&Path>,
    shell: Option<&Path>,
    is_macos: bool,
) -> PathAdvice {
    let shown = match home.and_then(|home| folder.strip_prefix(home).ok()) {
        Some(below) => format!("$HOME/{}", below.display()),
        None => folder.display().to_string(),
    };
    let export = format!(r#"export PATH="{shown}:$PATH""#);
    let shell = shell.and_then(Path::file_name).and_then(|it| it.to_str());
    let (line, file) = match shell {
        Some("fish") => (format!(r#"fish_add_path "{shown}""#), None),
        Some("zsh") => (export, Some("~/.zshrc")),
        Some("bash") if is_macos => (export, Some(bash_login_file(home))),
        Some("bash") => (export, Some("~/.bashrc")),
        _ => (export, Some("~/.profile")),
    };
    PathAdvice {
        folder: folder.to_owned(),
        line,
        file,
    }
}

#[cfg(unix)]
mod unix {
    use std::io::ErrorKind;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::PlatformError;
    use crate::environment::path_folders;

    impl CommandLine {
        pub fn status(&self) -> Result<CommandLineStatus> {
            Ok(self.status_on(&self.shell_folders()))
        }

        /// Idempotent; links the program into a folder on the `PATH`, or into
        /// `~/.local/bin` if there is no suitable one.
        ///
        /// Fails rather than replace a file or link that is not Floret's.
        pub fn add(&self) -> Result<CommandLineChange> {
            validate_program(&self.program)?;
            let folders = self.shell_folders();
            let status = self.status_on(&folders);
            let done = match &status.reach {
                Reach::ThisProgram | Reach::FolderNotOnPath(_) => true,
                // Our link is there, it just does not come first.
                Reach::OtherProgram(_) => status
                    .entry
                    .as_ref()
                    .is_some_and(|entry| same_file(entry, &self.program)),
                Reach::Nowhere => false,
            };
            if done {
                return Ok(CommandLineChange {
                    changed: false,
                    status,
                });
            }

            let has_home_folder = self.home_folder().is_some_and(|folder| folder.is_dir());
            let link = self.create_link(&folders)?;
            tracing::debug!(link = %link.display(), "command linked");
            // Some systems put ~/.local/bin on the PATH as soon as it exists.
            let folders = if has_home_folder {
                folders
            } else {
                self.shell_folders()
            };
            Ok(CommandLineChange {
                changed: true,
                status: self.status_on(&folders),
            })
        }

        /// Idempotent; removes the links to this program that [`Self::add`] makes.
        pub fn remove(&self) -> Result<CommandLineChange> {
            let mut changed = false;
            for link in self.own_links() {
                std::fs::remove_file(&link)?;
                tracing::debug!(link = %link.display(), "command link removed");
                changed = true;
            }
            Ok(CommandLineChange {
                changed,
                status: self.status()?,
            })
        }

        fn shell_folders(&self) -> Vec<PathBuf> {
            path_folders(&self.environment.program_path())
        }

        fn status_on(&self, folders: &[PathBuf]) -> CommandLineStatus {
            let reach = self.find_in(folders).unwrap_or_else(|| {
                // Linked, or the program itself is installed there.
                self.link_folders()
                    .find(|folder| same_file(&folder.join(COMMAND), &self.program))
                    .map_or(Reach::Nowhere, |folder| {
                        Reach::FolderNotOnPath(path_advice(
                            &folder,
                            self.environment.home.as_deref(),
                            self.environment.shell.as_deref(),
                            cfg!(target_os = "macos"),
                        ))
                    })
            });
            CommandLineStatus {
                reach,
                entry: self.own_links().next(),
            }
        }

        fn home_folder(&self) -> Option<PathBuf> {
            let home = self.environment.home.as_ref()?;
            Some(home.join(".local").join("bin"))
        }

        /// Where links may be, the preferred folder first.
        fn link_folders(&self) -> impl Iterator<Item = PathBuf> {
            self.home_folder()
                .into_iter()
                .chain(self.shared_folders.iter().cloned())
        }

        fn own_links(&self) -> impl Iterator<Item = PathBuf> {
            self.link_folders()
                .map(|folder| folder.join(COMMAND))
                .filter(|link| self.is_own_link(link))
        }

        /// Whether `path` is a link to this program, or to a `floret-cli` that is
        /// gone: what a Floret that was moved or deleted leaves behind.
        fn is_own_link(&self, path: &Path) -> bool {
            let Ok(target) = std::fs::read_link(path) else {
                return false;
            };
            same_file(path, &self.program)
                || (!path.exists() && target.file_name().is_some_and(|name| name == COMMAND))
        }

        fn create_link(&self, folders: &[PathBuf]) -> Result<PathBuf> {
            let home_folder = self.home_folder();
            for folder in self.link_folders().filter(|it| folders.contains(it)) {
                if home_folder.as_ref() == Some(&folder) {
                    break;
                }
                match self.link_into(&folder) {
                    // A system folder the user may not write to.
                    Err(PlatformError::Io(err))
                        if matches!(
                            err.kind(),
                            ErrorKind::PermissionDenied
                                | ErrorKind::ReadOnlyFilesystem
                                | ErrorKind::NotFound
                        ) => {}
                    result => return result,
                }
            }
            let folder = home_folder.ok_or(PlatformError::DirectoryUnavailable("home"))?;
            std::fs::create_dir_all(&folder)?;
            self.link_into(&folder)
        }

        fn link_into(&self, folder: &Path) -> Result<PathBuf> {
            let link = folder.join(COMMAND);
            if self.is_own_link(&link) {
                std::fs::remove_file(&link)?;
            }
            match symlink(&self.program, &link) {
                Ok(()) => Ok(link),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                    Err(PlatformError::Occupied { path: link })
                }
                Err(err) => Err(err.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_can_leave_a_background_thread() {
        fn assert_send<T: Send + 'static>() {}
        assert_send::<CommandLine>();
        assert_send::<Result<CommandLineStatus>>();
        assert_send::<Result<CommandLineChange>>();
    }

    // --- The text of a `Path` value -------------------------------------------

    const OURS: &str = r"C:\Users\me\AppData\Local\Programs\Floret";

    fn lookup(name: &str) -> Option<String> {
        match name.to_uppercase().as_str() {
            "USERPROFILE" => Some(r"C:\Users\me".to_owned()),
            "LOCALAPPDATA" => Some(r"C:\Users\me\AppData\Local".to_owned()),
            _ => None,
        }
    }

    #[test]
    fn entries_join_to_the_same_text() {
        for (text, count) in [
            ("", 1),
            (";", 2),
            (r"C:\a", 1),
            (r"C:\a;;C:\b;", 4),
            (r#""C:\with;semicolon";C:\b"#, 2),
            (r#"C:\a;"never closed;C:\b"#, 2),
            (r"%USERPROFILE%\bin;C:\工具; C:\spaces ", 3),
        ] {
            let entries = path_value::entries(text);
            assert_eq!(entries.len(), count, "{text}");
            assert_eq!(entries.join(";"), text);
        }
    }

    #[test]
    fn our_folder_is_appended_and_removed_without_touching_the_rest() {
        for before in [
            r"C:\a",
            r"%USERPROFILE%\AppData\Local\Microsoft\WindowsApps;C:\Program Files\Go\bin",
            r#""C:\Program Files\x;y\bin";C:\a"#,
            // Duplicates, empty entries and other spellings are not ours to fix.
            r"C:\a;C:\a;;c:\A\;C:/a",
            r"D:\工具\便箋;C:\Ünïcode\🌼",
            r"%NO_SUCH_VARIABLE%\bin;100%",
        ] {
            assert!(!path_value::contains(before, OURS, &lookup));
            let after = path_value::with(before, OURS, &lookup).expect("added");
            assert_eq!(after, format!("{before};{OURS}"));
            assert_eq!(path_value::without(&after, OURS, &lookup), before);
        }
    }

    #[test]
    fn empty_values_and_trailing_semicolons_get_no_empty_entry() {
        assert_eq!(path_value::with("", OURS, &lookup).as_deref(), Some(OURS));
        assert_eq!(path_value::without(OURS, OURS, &lookup), "");
        assert_eq!(
            path_value::with(r"C:\a;", OURS, &lookup),
            Some(format!(r"C:\a;{OURS}"))
        );
    }

    #[test]
    fn our_folder_is_recognized_in_every_spelling() {
        for ours in [
            r"C:\Users\me\AppData\Local\Programs\Floret\",
            r"c:\users\ME\appdata\local\programs\floret",
            r#""C:\Users\me\AppData\Local\Programs\Floret""#,
            r"%LOCALAPPDATA%\Programs\Floret",
            r#""%LocalAppData%\Programs\Floret\""#,
            r" C:/Users/me/AppData/Local/Programs/Floret ",
        ] {
            let text = format!(r"C:\a;{ours};C:\b;");
            assert!(path_value::contains(&text, OURS, &lookup), "{ours}");
            assert_eq!(path_value::without(&text, OURS, &lookup), r"C:\a;C:\b;");
        }
        // Several of them go together; folders above and below stay.
        let text = format!(r"{OURS};{OURS}\bin;C:\Users\me\AppData\Local\Programs;{OURS}\");
        assert_eq!(
            path_value::without(&text, OURS, &lookup),
            format!(r"{OURS}\bin;C:\Users\me\AppData\Local\Programs")
        );
    }

    #[test]
    fn variables_stay_as_they_are_in_a_value_that_does_not_expand() {
        let text = r"%LOCALAPPDATA%\Programs\Floret";
        assert!(!path_value::contains(text, OURS, &|_| None));
    }

    #[test]
    fn folders_that_path_cannot_hold_are_refused() {
        assert_eq!(path_value::with(r"C:\a", r"C:\x;y", &lookup), None);
        assert_eq!(
            path_value::with(r"C:\a", r"C:\%USERPROFILE%\x", &lookup),
            None
        );
        assert_eq!(path_value::with(r#"C:\a;"C:\b"#, OURS, &lookup), None);
        // A lone percent sign is fine.
        assert!(path_value::with(r"C:\a", r"C:\100%\x", &lookup).is_some());
    }

    #[test]
    fn the_length_limit_counts_both_values_in_utf16() {
        assert!(path_value::fits(&"m".repeat(10_000), &"u".repeat(22_765)));
        assert!(!path_value::fits(&"m".repeat(10_000), &"u".repeat(22_766)));
        assert!(!path_value::fits("", &"🌼".repeat(16_383)));
    }

    // --- Advice for shells ------------------------------------------------------

    #[test]
    fn advice_fits_the_shell() {
        let home = Path::new("/home/me");
        let folder = home.join(".local/bin");
        let advice = |shell: Option<&str>, is_macos| {
            let advice = path_advice(&folder, Some(home), shell.map(Path::new), is_macos);
            assert_eq!(advice.folder, folder);
            (advice.line, advice.file)
        };
        let export = r#"export PATH="$HOME/.local/bin:$PATH""#.to_owned();
        assert_eq!(
            advice(Some("/bin/zsh"), true),
            (export.clone(), Some("~/.zshrc"))
        );
        assert_eq!(
            advice(Some("/bin/bash"), true),
            (export.clone(), Some("~/.bash_profile"))
        );
        assert_eq!(
            advice(Some("/usr/bin/bash"), false),
            (export.clone(), Some("~/.bashrc"))
        );
        assert_eq!(advice(None, false), (export, Some("~/.profile")));
        assert_eq!(
            advice(Some("/usr/bin/fish"), false),
            (r#"fish_add_path "$HOME/.local/bin""#.to_owned(), None)
        );
        let elsewhere = path_advice(Path::new("/usr/local/bin"), Some(home), None, false);
        assert_eq!(elsewhere.line, r#"export PATH="/usr/local/bin:$PATH""#);
    }

    #[test]
    fn the_advice_never_hides_a_start_up_file_of_bash() {
        let home = tempfile::tempdir().expect("temp dir");
        let home = home.path();
        assert_eq!(bash_login_file(None), "~/.bash_profile");
        assert_eq!(bash_login_file(Some(home)), "~/.bash_profile");
        // From the last that bash looks for to the first.
        for name in [".profile", ".bash_login", ".bash_profile"] {
            std::fs::write(home.join(name), "").expect("write");
            assert_eq!(bash_login_file(Some(home)), format!("~/{name}"));
        }
    }

    // --- Windows, on a scratch key ----------------------------------------------

    #[cfg(windows)]
    mod registry {
        use windows_sys::Win32::System::Registry::{KEY_QUERY_VALUE, KEY_SET_VALUE};

        use super::*;
        use crate::PlatformError;
        use crate::registry::{RegKey, ScratchKey, TextValue};

        struct Setup {
            key: ScratchKey,
            folders: tempfile::TempDir,
        }

        impl Setup {
            fn new() -> Self {
                Self {
                    key: ScratchKey::new(),
                    folders: tempfile::tempdir().expect("temp dir"),
                }
            }

            /// A `floret-cli` in a folder of its own.
            fn install(&self, folder: &str) -> CommandLine {
                let folder = self.folders.path().join(folder);
                std::fs::create_dir_all(&folder).expect("folder");
                let program = folder.join("floret-cli.exe");
                std::fs::write(&program, "").expect("write");
                let environment = UserEnvironment {
                    home: None,
                    path: std::ffi::OsString::new(),
                    shell: None,
                    registry_key: Some(self.key.0.clone()),
                };
                CommandLine::new(program, environment)
            }

            fn path(&self) -> Option<TextValue> {
                RegKey::open(&self.key.0, KEY_QUERY_VALUE)
                    .expect("open")?
                    .text("Path")
                    .expect("read")
            }

            fn set_path(&self, text: &str, expands: bool) {
                let text = text.to_owned();
                RegKey::create(&self.key.0, KEY_SET_VALUE)
                    .expect("create")
                    .set_text("Path", &TextValue { text, expands })
                    .expect("write");
            }
        }

        #[test]
        fn a_missing_value_is_created_to_expand_variables() {
            let setup = Setup::new();
            let cli = setup.install("Floret 便箋");
            let nothing = CommandLineStatus {
                reach: Reach::Nowhere,
                entry: None,
            };
            assert_eq!(cli.status().expect("status"), nothing);
            assert!(!cli.remove().expect("nothing to remove").changed);
            assert_eq!(setup.path(), None, "looking must not create anything");

            let folder = setup.folders.path().join("Floret 便箋");
            let added = cli.add().expect("add");
            assert!(added.changed);
            assert_eq!(added.status.reach, Reach::ThisProgram);
            assert_eq!(added.status.entry.as_ref(), Some(&folder));
            let value = setup.path().expect("value");
            assert_eq!(Path::new(&value.text), folder);
            assert!(value.expands);

            let again = cli.add().expect("add twice");
            assert!(!again.changed);
            assert_eq!(again.status, added.status);

            let removed = cli.remove().expect("remove");
            assert!(removed.changed);
            assert_eq!(removed.status, nothing);
            assert_eq!(setup.path().expect("value").text, "");
        }

        #[test]
        fn type_and_other_entries_are_kept() {
            for expands in [false, true] {
                let setup = Setup::new();
                let before = r#"%USERPROFILE%\bin;;"C:\a;b";C:\工具\"#;
                setup.set_path(before, expands);
                let cli = setup.install("Floret");
                cli.add().expect("add");
                let value = setup.path().expect("value");
                assert!(value.text.starts_with(&format!("{before};")));
                assert_eq!(value.expands, expands);
                cli.remove().expect("remove");
                let value = setup.path().expect("value");
                assert_eq!((value.text.as_str(), value.expands), (before, expands));
            }
        }

        #[test]
        fn another_floret_cli_that_comes_first_is_named() {
            let setup = Setup::new();
            let (first, second) = (setup.install("first"), setup.install("second"));
            first.add().expect("add");
            let other = Reach::OtherProgram(first.program.clone());
            assert_eq!(second.status().expect("status").reach, other);
            let added = second.add().expect("add");
            assert!(added.changed);
            assert_eq!(added.status.reach, other);
            assert!(added.status.entry.is_some());

            // Each takes away only its own entry.
            first.remove().expect("remove");
            assert_eq!(second.status().expect("status").reach, Reach::ThisProgram);
        }

        #[test]
        fn a_folder_shared_with_other_programs_stays() {
            let setup = Setup::new();
            let cli = setup.install("tools");
            let tools = setup.folders.path().join("tools");
            for own in ["floret.exe", "unins000.exe", "LICENSE.txt"] {
                std::fs::write(tools.join(own), "").expect("write");
            }
            cli.add().expect("add");
            assert!(cli.status().expect("status").entry.is_some());

            std::fs::write(tools.join("other.exe"), "").expect("write");
            let removed = cli.remove().expect("remove");
            assert!(!removed.changed);
            assert_eq!(removed.status.reach, Reach::ThisProgram);
            assert_eq!(removed.status.entry, None);
        }

        #[test]
        fn a_path_that_would_get_too_long_is_left_alone() {
            let setup = Setup::new();
            let long = "x".repeat(32_760);
            setup.set_path(&long, true);
            assert!(matches!(
                setup.install("Floret").add(),
                Err(PlatformError::InvalidArgument { .. })
            ));
            assert_eq!(setup.path().expect("value").text, long);
        }
    }

    // --- macOS and Linux, in a temporary home folder ------------------------------

    #[cfg(unix)]
    mod links {
        use super::*;
        use crate::PlatformError;
        use crate::environment::testing::write_program;

        struct Setup {
            root: tempfile::TempDir,
        }

        impl Setup {
            fn new() -> Self {
                Self {
                    root: tempfile::tempdir().expect("temp dir"),
                }
            }

            fn at(&self, path: &str) -> PathBuf {
                self.root.path().join(path)
            }

            /// A `floret-cli` in `folder`, for a user with `path` as their `PATH`.
            fn install(&self, folder: &str, path: &[&str]) -> CommandLine {
                let program = write_program(&self.at(folder), COMMAND, "", "");
                let environment = UserEnvironment {
                    home: Some(self.at("home")),
                    path: std::env::join_paths(path.iter().map(|it| self.at(it))).expect("PATH"),
                    shell: None,
                    registry_key: None,
                };
                CommandLine {
                    shared_folders: vec![self.at("shared")],
                    ..CommandLine::new(program, environment)
                }
            }
        }

        #[test]
        fn the_link_goes_to_the_home_folder_if_that_is_on_the_path() {
            let setup = Setup::new();
            std::fs::create_dir(setup.at("shared")).expect("folder");
            let cli = setup.install("app", &["shared", "home/.local/bin"]);
            assert_eq!(cli.status().expect("status").reach, Reach::Nowhere);
            assert!(!cli.remove().expect("nothing to remove").changed);

            let link = setup.at("home/.local/bin/floret-cli");
            let added = cli.add().expect("add");
            assert!(added.changed);
            assert_eq!(added.status.reach, Reach::ThisProgram);
            assert_eq!(added.status.entry.as_ref(), Some(&link));
            assert_eq!(std::fs::read_link(&link).expect("link"), cli.program);
            assert!(!cli.add().expect("add twice").changed);

            let removed = cli.remove().expect("remove");
            assert!(removed.changed);
            assert_eq!(removed.status.reach, Reach::Nowhere);
            assert!(link.symlink_metadata().is_err());
            assert!(cli.program.exists());
        }

        #[test]
        fn a_shared_folder_is_used_only_if_it_is_on_the_path_and_writable() {
            let setup = Setup::new();
            let cli = setup.install("app", &["shared"]);
            // It does not exist, so it cannot be written to.
            let status = cli.add().expect("add").status;
            assert!(matches!(status.reach, Reach::FolderNotOnPath(_)));
            cli.remove().expect("remove");

            std::fs::create_dir(setup.at("shared")).expect("folder");
            let status = cli.add().expect("add").status;
            assert_eq!(status.reach, Reach::ThisProgram);
            assert_eq!(status.entry, Some(setup.at("shared/floret-cli")));
        }

        #[test]
        fn without_a_suitable_folder_the_user_is_told_what_to_do() {
            let setup = Setup::new();
            let cli = setup.install("app", &["elsewhere"]);
            let added = cli.add().expect("add");
            let Reach::FolderNotOnPath(advice) = &added.status.reach else {
                panic!("{:?}", added.status);
            };
            assert_eq!(advice.folder, setup.at("home/.local/bin"));
            assert_eq!(advice.line, r#"export PATH="$HOME/.local/bin:$PATH""#);
            assert!(!cli.add().expect("add twice").changed);
            assert!(cli.remove().expect("remove").changed);
        }

        #[test]
        fn a_program_that_is_on_the_path_itself_needs_no_link() {
            let setup = Setup::new();
            for path in ["home/.local/bin", "elsewhere"] {
                let cli = setup.install("home/.local/bin", &[path]);
                let added = cli.add().expect("add");
                assert!(!added.changed);
                assert_eq!(added.status.entry, None);
                assert!(!cli.remove().expect("remove").changed);
                assert!(cli.program.is_file(), "the program is no link of ours");
            }
        }

        #[test]
        fn foreign_files_and_links_are_never_replaced() {
            let setup = Setup::new();
            let cli = setup.install("app", &["home/.local/bin"]);
            let folder = setup.at("home/.local/bin");
            let other = write_program(&folder, COMMAND, "echo mine\n", "");
            assert_eq!(
                cli.status().expect("status").reach,
                Reach::OtherProgram(other.clone())
            );
            let refused = cli.add();
            assert!(
                matches!(&refused, Err(PlatformError::Occupied { path }) if *path == other),
                "{refused:?}"
            );
            assert!(!cli.remove().expect("remove").changed);
            assert!(other.is_file());

            // A link to a floret-cli that exists belongs to that one.
            std::fs::remove_file(&other).expect("remove");
            let second = write_program(&setup.at("second"), COMMAND, "", "");
            std::os::unix::fs::symlink(&second, &other).expect("link");
            assert!(matches!(cli.add(), Err(PlatformError::Occupied { .. })));
            assert!(!cli.remove().expect("remove").changed);
            assert_eq!(std::fs::read_link(&other).expect("link"), second);
        }

        #[test]
        fn a_link_left_by_a_moved_floret_is_replaced() {
            let setup = Setup::new();
            let cli = setup.install("app", &["home/.local/bin"]);
            let folder = setup.at("home/.local/bin");
            std::fs::create_dir_all(&folder).expect("folder");
            let link = folder.join(COMMAND);
            std::os::unix::fs::symlink(setup.at("gone/floret-cli"), &link).expect("link");
            assert_eq!(cli.status().expect("status").reach, Reach::Nowhere);
            assert_eq!(cli.add().expect("add").status.reach, Reach::ThisProgram);
            assert_eq!(std::fs::read_link(&link).expect("link"), cli.program);
        }

        #[test]
        fn a_folder_that_joins_the_path_once_it_exists_is_noticed() {
            let setup = Setup::new();
            let mut cli = setup.install("app", &["elsewhere"]);
            // What ~/.profile does on Debian and Ubuntu.
            let folder = setup.at("home/.local/bin");
            let script = format!(
                "[ -d '{0}' ] && PATH='{0}':$PATH && export PATH\neval \"$2\"\n",
                folder.display()
            );
            cli.environment.shell = Some(write_program(&setup.at("shells"), "sh", &script, ""));
            assert_eq!(cli.add().expect("add").status.reach, Reach::ThisProgram);
        }
    }
}
