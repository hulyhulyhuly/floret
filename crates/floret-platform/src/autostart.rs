//! Launch-at-login.
//!
//! Each OS has exactly one mechanism Floret uses ([`AutostartMechanism`]);
//! [`NativeAutostart`] implements it behind the [`Autostart`] contract. The
//! file formats are rendered by pure functions that compile on every platform,
//! so they are unit-tested everywhere rather than only on the OS consuming them.

use std::path::{Path, PathBuf};

use crate::{PlatformError, Result};

/// What gets registered to run at login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutostartEntry {
    /// Stable identifier (registry value name, plist label, desktop file name).
    pub app_id: String,
    pub display_name: String,
    pub executable: PathBuf,
    pub args: Vec<String>,
}

/// Native launch-at-login mechanism for the current OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartMechanism {
    /// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value.
    WindowsRunKey,
    /// A per-user launchd job, `~/Library/LaunchAgents/<label>.plist`, for
    /// bundled and unbundled builds alike (`SMAppService` is not used).
    MacLaunchAgent,
    /// `$XDG_CONFIG_HOME/autostart/<app_id>.desktop`.
    XdgAutostart,
}

impl AutostartMechanism {
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::WindowsRunKey
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacLaunchAgent
        }
        #[cfg(target_os = "linux")]
        {
            Self::XdgAutostart
        }
    }
}

pub trait Autostart {
    fn is_enabled(&self, entry: &AutostartEntry) -> Result<bool>;
    /// Idempotent: enabling twice or disabling a missing entry succeeds.
    fn set_enabled(&self, entry: &AutostartEntry, enabled: bool) -> Result<()>;
}

/// [`Autostart`] backed by [`AutostartMechanism::current`].
///
/// Enabling (re)writes the entry, so calling `set_enabled(entry, true)` at
/// startup also repairs an entry that points at a moved executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeAutostart {
    /// `HKCU`-relative key holding the run values; tests inject a scratch key
    /// so they never touch the user's real startup entries.
    #[cfg(target_os = "windows")]
    run_key: std::borrow::Cow<'static, str>,
    /// Replaces the per-user autostart directory in tests.
    #[cfg(unix)]
    dir_override: Option<PathBuf>,
}

impl NativeAutostart {
    pub const fn new() -> Self {
        Self {
            #[cfg(target_os = "windows")]
            run_key: std::borrow::Cow::Borrowed(windows_run_key::RUN_KEY),
            #[cfg(unix)]
            dir_override: None,
        }
    }
}

impl Default for NativeAutostart {
    fn default() -> Self {
        Self::new()
    }
}

/// The executable a login entry should start: normally the running binary,
/// but on Linux inside an AppImage the `$APPIMAGE` file instead.
///
/// An AppImage runs from a temporary FUSE mount (`/tmp/.mount_XXXX/...`)
/// that is different on every launch and gone after it, so `current_exe()`
/// would register a path that never exists at the next login. The AppImage
/// runtime exports the image's own stable path as `$APPIMAGE`.
pub fn launch_executable() -> std::io::Result<PathBuf> {
    Ok(select_launch_executable(
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::current_exe()?,
        cfg!(target_os = "linux"),
    ))
}

/// [`launch_executable`] without the environment: `$APPIMAGE` wins only
/// where AppImages exist and only when it is an absolute path.
fn select_launch_executable(
    appimage: Option<&std::ffi::OsStr>,
    current_exe: PathBuf,
    honor_appimage: bool,
) -> PathBuf {
    appimage
        .filter(|_| honor_appimage)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or(current_exe)
}

/// Upper bound for app ids; well within registry value name, plist label and
/// file name limits on every platform.
const MAX_APP_ID_LEN: usize = 128;

/// Rejects ids that are unsafe as a registry value name or a file name (path
/// separators, `..`, control characters) before they reach the OS.
fn validate_app_id(app_id: &str) -> Result<()> {
    let reason = if app_id.is_empty() {
        Some("must not be empty")
    } else if app_id.len() > MAX_APP_ID_LEN {
        Some("must be at most 128 bytes")
    } else if app_id.starts_with('.') {
        Some("must not start with '.'")
    } else if !app_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        Some("may only contain ASCII letters, digits, '.', '-' and '_'")
    } else {
        None
    };
    match reason {
        Some(reason) => Err(PlatformError::InvalidArgument {
            what: "app id",
            value: app_id.to_owned(),
            reason,
        }),
        None => Ok(()),
    }
}

/// Validation for entries about to be written: the login session starts them
/// from an arbitrary working directory, so the executable must be absolute.
fn validate_entry(entry: &AutostartEntry) -> Result<()> {
    validate_app_id(&entry.app_id)?;
    if entry.executable.is_absolute() {
        Ok(())
    } else {
        Err(PlatformError::InvalidArgument {
            what: "executable path",
            value: entry.executable.display().to_string(),
            reason: "must be absolute",
        })
    }
}

// ---------------------------------------------------------------------------
// Pure formatters (compiled and tested on every platform)
// ---------------------------------------------------------------------------

/// Formats the command line stored in the Windows `Run` key.
///
/// The executable is always quoted: `argv[0]` is parsed without backslash
/// escapes up to the closing quote, and Windows paths cannot contain `"`.
/// Arguments follow the MSVC CRT / `CommandLineToArgvW` rules (the ones Rust's
/// `std::env::args` uses on Windows), so they round-trip byte for byte.
pub fn format_windows_run_command(exe: &Path, args: &[String]) -> String {
    let mut command = format!("\"{}\"", exe.display());
    for arg in args {
        command.push(' ');
        push_windows_arg(&mut command, arg);
    }
    command
}

fn push_windows_arg(command: &mut String, arg: &str) {
    let needs_quotes = arg.is_empty() || arg.contains([' ', '\t', '\n', '\u{b}', '"']);
    if !needs_quotes {
        command.push_str(arg);
        return;
    }

    command.push('"');
    let mut backslashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                // Escape the pending backslashes and the quote itself.
                push_repeated(command, '\\', backslashes * 2 + 1);
                command.push('"');
                backslashes = 0;
            }
            _ => {
                // Backslashes are literal unless they precede a quote.
                push_repeated(command, '\\', backslashes);
                command.push(ch);
                backslashes = 0;
            }
        }
    }
    // Double trailing backslashes so they cannot escape the closing quote.
    push_repeated(command, '\\', backslashes * 2);
    command.push('"');
}

fn push_repeated(out: &mut String, ch: char, count: usize) {
    out.extend(std::iter::repeat_n(ch, count));
}

const PLIST_PROLOGUE: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
    "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
    "<plist version=\"1.0\">\n",
);

/// Renders the `~/Library/LaunchAgents/<app_id>.plist` launchd job.
///
/// `ProcessType=Interactive` tells launchd this is a GUI app, exempting it
/// from the resource throttling applied to background agents.
pub fn render_launch_agent_plist(entry: &AutostartEntry) -> String {
    let mut arguments = String::new();
    let executable = entry.executable.to_string_lossy();
    for argument in
        std::iter::once(executable.as_ref()).chain(entry.args.iter().map(String::as_str))
    {
        arguments.push_str("\t\t<string>");
        arguments.push_str(&xml_escape(argument));
        arguments.push_str("</string>\n");
    }
    format!(
        "{PLIST_PROLOGUE}<dict>\n\
         \t<key>Label</key>\n\
         \t<string>{label}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         {arguments}\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>ProcessType</key>\n\
         \t<string>Interactive</string>\n\
         </dict>\n\
         </plist>\n",
        label = xml_escape(&entry.app_id),
    )
}

/// Escapes markup characters. Characters XML 1.0 cannot represent at all
/// (most C0 controls, unpaired surrogates' replacements aside) are dropped,
/// since even a character reference to them would make launchd reject the file.
fn xml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            '\t'
            | '\n'
            | '\r'
            | '\u{20}'..='\u{D7FF}'
            | '\u{E000}'..='\u{FFFD}'
            | '\u{10000}'.. => {
                escaped.push(ch);
            }
            _ => {}
        }
    }
    escaped
}

/// Renders the `$XDG_CONFIG_HOME/autostart/<app_id>.desktop` entry.
///
/// `Exec` follows the Desktop Entry Specification: arguments with reserved
/// characters are double-quoted with `"`, `` ` ``, `$` and `\` escaped, `%` is
/// doubled so it is never read as a field code, and the result is then escaped
/// once more as a `string` value (which is why a literal backslash ends up as
/// four).
pub fn render_xdg_desktop_entry(entry: &AutostartEntry) -> String {
    let executable = entry.executable.to_string_lossy();
    let exec = std::iter::once(executable.as_ref())
        .chain(entry.args.iter().map(String::as_str))
        .map(quote_exec_arg)
        .collect::<Vec<_>>()
        .join(" ");
    let name = if entry.display_name.trim().is_empty() {
        &entry.app_id
    } else {
        &entry.display_name
    };
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.5\n\
         Name={name}\n\
         Exec={exec}\n\
         Icon={icon}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        name = escape_desktop_value(name),
        exec = escape_desktop_value(&exec),
        icon = escape_desktop_value(&entry.app_id),
    )
}

/// Characters that force quoting in an `Exec` argument (spec list plus `\r`).
const EXEC_RESERVED: &[char] = &[
    ' ', '\t', '\n', '\r', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(',
    ')', '`',
];

fn quote_exec_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty() || arg.contains(EXEC_RESERVED);
    let mut quoted = String::with_capacity(arg.len() + 2);
    if needs_quotes {
        quoted.push('"');
    }
    for ch in arg.chars() {
        match ch {
            '%' => quoted.push_str("%%"),
            // All four are reserved, so they only ever occur inside quotes.
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            _ => quoted.push(ch),
        }
    }
    if needs_quotes {
        quoted.push('"');
    }
    quoted
}

/// Escapes a `string`/`localestring` value; a leading space becomes `\s`
/// because parsers trim whitespace around `=`.
fn escape_desktop_value(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for (index, ch) in value.chars().enumerate() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\t' => escaped.push_str("\\t"),
            '\r' => escaped.push_str("\\r"),
            ' ' if index == 0 => escaped.push_str("\\s"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Whether an existing autostart desktop file is active. The XDG Autostart
/// spec disables entries with `Hidden=true`, and GNOME (e.g. via Tweaks)
/// disables them with `X-GNOME-Autostart-enabled=false`.
#[cfg(any(target_os = "linux", test))]
fn xdg_entry_is_active(contents: &str) -> bool {
    let mut in_main_group = false;
    for line in contents.lines().map(str::trim) {
        if line.starts_with('[') {
            in_main_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_main_group {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match (key.trim(), value.trim()) {
            ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false") => return false,
            _ => {}
        }
    }
    true
}

// ---------------------------------------------------------------------------
// File-based mechanisms (macOS LaunchAgent, XDG autostart)
// ---------------------------------------------------------------------------

/// A mechanism that stores one file per app id in a directory.
///
/// Compiled on Windows for tests too, so the file logic is exercised on every
/// CI runner.
#[cfg(any(unix, test))]
#[derive(Debug, Clone, Copy)]
struct FileMechanism {
    extension: &'static str,
    render: fn(&AutostartEntry) -> String,
    is_active: fn(&str) -> bool,
}

#[cfg(any(target_os = "macos", test))]
const LAUNCH_AGENT: FileMechanism = FileMechanism {
    extension: "plist",
    render: render_launch_agent_plist,
    // launchd loads every plist present at login.
    is_active: |_| true,
};

#[cfg(any(target_os = "linux", test))]
const XDG_AUTOSTART: FileMechanism = FileMechanism {
    extension: "desktop",
    render: render_xdg_desktop_entry,
    is_active: xdg_entry_is_active,
};

#[cfg(any(unix, test))]
#[derive(Debug)]
struct FileAutostart {
    dir: PathBuf,
    mechanism: FileMechanism,
}

#[cfg(any(unix, test))]
impl FileAutostart {
    fn path(&self, app_id: &str) -> Result<PathBuf> {
        validate_app_id(app_id)?;
        Ok(self
            .dir
            .join(format!("{app_id}.{}", self.mechanism.extension)))
    }

    fn is_enabled(&self, entry: &AutostartEntry) -> Result<bool> {
        let path = self.path(&entry.app_id)?;
        match std::fs::read_to_string(&path) {
            Ok(contents) => Ok((self.mechanism.is_active)(&contents)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    fn set_enabled(&self, entry: &AutostartEntry, enabled: bool) -> Result<()> {
        let path = self.path(&entry.app_id)?;
        if enabled {
            validate_entry(entry)?;
            std::fs::create_dir_all(&self.dir)?;
            write_atomically(&path, (self.mechanism.render)(entry).as_bytes())?;
            tracing::debug!(path = %path.display(), "autostart entry written");
        } else {
            match std::fs::remove_file(&path) {
                Ok(()) => tracing::debug!(path = %path.display(), "autostart entry removed"),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }
}

/// Writes via a sibling temp file and a rename, so a crash or full disk never
/// leaves a truncated entry that the login session would choke on.
#[cfg(any(unix, test))]
fn write_atomically(path: &Path, contents: &[u8]) -> Result<()> {
    use std::io::Write as _;

    let file_name = path
        .file_name()
        .ok_or(PlatformError::InvalidArgument {
            what: "autostart path",
            value: path.display().to_string(),
            reason: "has no file name",
        })?
        .to_string_lossy();
    let temp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));

    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        // Best effort: the original error is what matters to the caller.
        let _ = std::fs::remove_file(&temp);
    }
    Ok(result?)
}

#[cfg(unix)]
impl NativeAutostart {
    /// Isolated directory for tests.
    #[cfg(test)]
    fn with_directory(dir: PathBuf) -> Self {
        Self {
            dir_override: Some(dir),
        }
    }

    fn backend(&self) -> Result<FileAutostart> {
        #[cfg(target_os = "macos")]
        let (default_dir, mechanism) = (
            dirs::home_dir()
                .map(|home| home.join("Library").join("LaunchAgents"))
                .ok_or(PlatformError::DirectoryUnavailable("home")),
            LAUNCH_AGENT,
        );
        #[cfg(target_os = "linux")]
        let (default_dir, mechanism) = (
            // `$XDG_CONFIG_HOME` when set to an absolute path, else `~/.config`.
            dirs::config_dir()
                .map(|config| config.join("autostart"))
                .ok_or(PlatformError::DirectoryUnavailable("config")),
            XDG_AUTOSTART,
        );

        let dir = match &self.dir_override {
            Some(dir) => dir.clone(),
            None => default_dir?,
        };
        Ok(FileAutostart { dir, mechanism })
    }
}

#[cfg(unix)]
impl Autostart for NativeAutostart {
    fn is_enabled(&self, entry: &AutostartEntry) -> Result<bool> {
        self.backend()?.is_enabled(entry)
    }

    fn set_enabled(&self, entry: &AutostartEntry, enabled: bool) -> Result<()> {
        self.backend()?.set_enabled(entry, enabled)
    }
}

// ---------------------------------------------------------------------------
// Windows `Run` key
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
mod windows_run_key {
    use std::ffi::OsStr;
    use std::io;
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
        REG_SAM_FLAGS, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };

    use super::{Autostart, AutostartEntry, NativeAutostart, validate_app_id, validate_entry};
    use crate::Result;
    use crate::win32::to_wide;

    pub(super) const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    fn check(status: WIN32_ERROR) -> io::Result<()> {
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            // Registry functions return the error instead of setting the
            // thread's last error; WIN32_ERROR codes fit in an i32.
            Err(io::Error::from_raw_os_error(status as i32))
        }
    }

    /// An open `HKEY` that is closed on drop, so no early return can leak it.
    pub(super) struct RegKey(HKEY);

    impl Drop for RegKey {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an open key handle exclusively owned by this
            // guard; it is closed exactly once, here.
            unsafe { RegCloseKey(self.0) };
        }
    }

    impl RegKey {
        /// Opens `HKCU\<subkey>`, or `None` if it does not exist.
        pub(super) fn open(subkey: &str, access: REG_SAM_FLAGS) -> io::Result<Option<Self>> {
            let subkey = to_wide(subkey);
            let mut key: HKEY = ptr::null_mut();
            // SAFETY: `subkey` is NUL-terminated and outlives the call; `key`
            // is a valid out-pointer.
            let status =
                unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, access, &mut key) };
            match status {
                ERROR_FILE_NOT_FOUND => Ok(None),
                status => check(status).map(|()| Some(Self(key))),
            }
        }

        /// Opens `HKCU\<subkey>`, creating it (and missing parents) if needed.
        pub(super) fn create(subkey: &str, access: REG_SAM_FLAGS) -> io::Result<Self> {
            let subkey = to_wide(subkey);
            let mut key: HKEY = ptr::null_mut();
            // SAFETY: `subkey` is NUL-terminated and outlives the call; null
            // class, security attributes and disposition pointers are
            // documented as optional; `key` is a valid out-pointer.
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    access,
                    ptr::null(),
                    &mut key,
                    ptr::null_mut(),
                )
            };
            check(status).map(|()| Self(key))
        }

        pub(super) fn has_value(&self, name: &str) -> io::Result<bool> {
            let name = to_wide(name);
            // SAFETY: valid key and NUL-terminated name; null type/data/size
            // pointers are allowed and turn the call into an existence probe.
            let status = unsafe {
                RegQueryValueExW(
                    self.0,
                    name.as_ptr(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            match status {
                ERROR_FILE_NOT_FOUND => Ok(false),
                status => check(status).map(|()| true),
            }
        }

        pub(super) fn set_string(&self, name: &str, value: impl AsRef<OsStr>) -> io::Result<()> {
            let name = to_wide(name);
            // REG_SZ data includes the terminating NUL.
            let data = to_wide(value);
            let byte_len = u32::try_from(std::mem::size_of_val(data.as_slice())).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "registry value too large")
            })?;
            // SAFETY: valid key and NUL-terminated name; `data` is valid for
            // `byte_len` bytes for the duration of the call.
            let status = unsafe {
                RegSetValueExW(
                    self.0,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr().cast(),
                    byte_len,
                )
            };
            check(status)
        }

        /// Returns whether a value was deleted (`false` if it did not exist).
        pub(super) fn delete_value(&self, name: &str) -> io::Result<bool> {
            let name = to_wide(name);
            // SAFETY: valid key and NUL-terminated name.
            let status = unsafe { RegDeleteValueW(self.0, name.as_ptr()) };
            match status {
                ERROR_FILE_NOT_FOUND => Ok(false),
                status => check(status).map(|()| true),
            }
        }

        /// Reads a `REG_SZ` value; used by tests to verify what was written.
        #[cfg(test)]
        pub(super) fn get_string(&self, name: &str) -> io::Result<Option<String>> {
            use windows_sys::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};

            let name = to_wide(name);
            let mut byte_len = 0u32;
            // SAFETY: probe call with a null buffer; `byte_len` receives the size.
            let status = unsafe {
                RegGetValueW(
                    self.0,
                    ptr::null(),
                    name.as_ptr(),
                    RRF_RT_REG_SZ,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut byte_len,
                )
            };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            check(status)?;
            let mut buffer = vec![0u16; (byte_len as usize).div_ceil(2)];
            // SAFETY: `buffer` holds at least `byte_len` bytes.
            let status = unsafe {
                RegGetValueW(
                    self.0,
                    ptr::null(),
                    name.as_ptr(),
                    RRF_RT_REG_SZ,
                    ptr::null_mut(),
                    buffer.as_mut_ptr().cast(),
                    &mut byte_len,
                )
            };
            check(status)?;
            let len = buffer
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(buffer.len());
            Ok(Some(String::from_utf16_lossy(&buffer[..len])))
        }
    }

    impl NativeAutostart {
        /// Isolated `HKCU`-relative key for tests.
        #[cfg(test)]
        pub(super) fn with_run_key(run_key: String) -> Self {
            Self {
                run_key: run_key.into(),
            }
        }
    }

    impl Autostart for NativeAutostart {
        fn is_enabled(&self, entry: &AutostartEntry) -> Result<bool> {
            validate_app_id(&entry.app_id)?;
            match RegKey::open(&self.run_key, KEY_QUERY_VALUE)? {
                Some(key) => Ok(key.has_value(&entry.app_id)?),
                None => Ok(false),
            }
        }

        fn set_enabled(&self, entry: &AutostartEntry, enabled: bool) -> Result<()> {
            if enabled {
                validate_entry(entry)?;
                let command = super::format_windows_run_command(&entry.executable, &entry.args);
                RegKey::create(&self.run_key, KEY_SET_VALUE)?.set_string(&entry.app_id, command)?;
                tracing::debug!(app_id = %entry.app_id, "autostart run value written");
            } else {
                validate_app_id(&entry.app_id)?;
                if let Some(key) = RegKey::open(&self.run_key, KEY_SET_VALUE)?
                    && key.delete_value(&entry.app_id)?
                {
                    tracing::debug!(app_id = %entry.app_id, "autostart run value removed");
                }
            }
            Ok(())
        }
    }

    /// Deletes a scratch test key and everything below it.
    #[cfg(test)]
    pub(super) fn delete_tree(subkey: &str) -> io::Result<()> {
        use windows_sys::Win32::System::Registry::RegDeleteTreeW;

        let subkey = to_wide(subkey);
        // SAFETY: NUL-terminated subkey relative to the predefined HKCU handle.
        let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, subkey.as_ptr()) };
        match status {
            ERROR_FILE_NOT_FOUND => Ok(()),
            status => check(status),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(executable: PathBuf, args: &[&str]) -> AutostartEntry {
        AutostartEntry {
            app_id: "dev.floret.Floret".to_owned(),
            display_name: "Floret".to_owned(),
            executable,
            args: args.iter().map(|&arg| arg.to_owned()).collect(),
        }
    }

    /// An absolute path on the current platform.
    fn absolute_exe() -> PathBuf {
        std::env::temp_dir().join("Floret App").join("floret")
    }

    #[test]
    fn launch_executable_prefers_a_valid_appimage_path() {
        let exe = absolute_exe();
        let image = std::env::temp_dir().join("Floret-x86_64.AppImage");
        assert_eq!(
            select_launch_executable(Some(image.as_os_str()), exe.clone(), true),
            image
        );
        // Ignored where AppImages do not exist, when unset, empty or relative.
        assert_eq!(
            select_launch_executable(Some(image.as_os_str()), exe.clone(), false),
            exe
        );
        assert_eq!(select_launch_executable(None, exe.clone(), true), exe);
        for bad in ["", "Floret.AppImage", "./Floret.AppImage"] {
            assert_eq!(
                select_launch_executable(Some(std::ffi::OsStr::new(bad)), exe.clone(), true),
                exe,
                "{bad:?}"
            );
        }
        assert!(launch_executable().expect("current exe").is_absolute());
    }

    #[test]
    fn mechanism_matches_target() {
        let mechanism = AutostartMechanism::current();
        if cfg!(target_os = "windows") {
            assert_eq!(mechanism, AutostartMechanism::WindowsRunKey);
        } else if cfg!(target_os = "macos") {
            assert_eq!(mechanism, AutostartMechanism::MacLaunchAgent);
        } else {
            assert_eq!(mechanism, AutostartMechanism::XdgAutostart);
        }
    }

    #[test]
    fn app_id_validation() {
        for valid in ["floret", "dev.floret.Floret", "floret_2-beta"] {
            validate_app_id(valid).unwrap_or_else(|err| panic!("{valid}: {err}"));
        }
        let too_long = "x".repeat(129);
        for invalid in [
            "",
            ".hidden",
            "..",
            "a/b",
            r"a\b",
            "a b",
            "nul\0",
            too_long.as_str(),
        ] {
            assert!(
                matches!(
                    validate_app_id(invalid),
                    Err(PlatformError::InvalidArgument { .. })
                ),
                "{invalid:?} should be rejected"
            );
        }
    }

    #[test]
    fn entries_require_absolute_executables() {
        let relative = entry(PathBuf::from("floret"), &[]);
        assert!(matches!(
            validate_entry(&relative),
            Err(PlatformError::InvalidArgument {
                what: "executable path",
                ..
            })
        ));
        validate_entry(&entry(absolute_exe(), &[])).expect("absolute path accepted");
    }

    // --- Windows command line -------------------------------------------------

    #[test]
    fn windows_command_quotes_executable_and_leaves_simple_args_bare() {
        let command = format_windows_run_command(
            Path::new(r"C:\Program Files\Floret\floret.exe"),
            &["--minimized".to_owned(), "plain".to_owned()],
        );
        assert_eq!(
            command,
            r#""C:\Program Files\Floret\floret.exe" --minimized plain"#
        );
    }

    #[test]
    fn windows_command_follows_msvc_quoting_rules() {
        let cases: &[(&str, &str)] = &[
            ("", r#""""#),
            ("two words", r#""two words""#),
            (r#"say "hi""#, r#""say \"hi\"""#),
            // Backslashes are literal unless they precede a quote…
            (r"C:\dir\file", r"C:\dir\file"),
            (r"C:\my dir\", r#""C:\my dir\\""#),
            // …in which case they are doubled, plus one for the quote.
            (r#"a\"b"#, r#""a\\\"b""#),
            ("tab\there", "\"tab\there\""),
        ];
        for (arg, expected) in cases {
            let command = format_windows_run_command(Path::new(r"C:\f.exe"), &[(*arg).to_owned()]);
            assert_eq!(
                command,
                format!(r#""C:\f.exe" {expected}"#),
                "argument {arg:?}"
            );
        }
    }

    // --- LaunchAgent plist ------------------------------------------------------

    #[test]
    fn plist_contains_label_arguments_and_run_at_load() {
        let plist = render_launch_agent_plist(&entry(
            PathBuf::from("/Applications/Floret.app/Contents/MacOS/floret"),
            &["--minimized"],
        ));
        assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist"));
        assert!(plist.contains("\t<key>Label</key>\n\t<string>dev.floret.Floret</string>\n"));
        assert!(plist.contains(
            "\t<key>ProgramArguments</key>\n\t<array>\n\
             \t\t<string>/Applications/Floret.app/Contents/MacOS/floret</string>\n\
             \t\t<string>--minimized</string>\n\t</array>\n"
        ));
        assert!(plist.contains("\t<key>RunAtLoad</key>\n\t<true/>\n"));
        assert!(plist.ends_with("</dict>\n</plist>\n"));
    }

    #[test]
    fn plist_escapes_markup_and_drops_unrepresentable_characters() {
        let mut entry = entry(
            PathBuf::from("/opt/R&D <tools>/floret"),
            &["it's \"quoted\"", "bell\u{7}"],
        );
        entry.app_id = "a&b".to_owned();
        let plist = render_launch_agent_plist(&entry);
        assert!(plist.contains("<string>a&amp;b</string>"));
        assert!(plist.contains("<string>/opt/R&amp;D &lt;tools&gt;/floret</string>"));
        assert!(plist.contains("<string>it&apos;s &quot;quoted&quot;</string>"));
        assert!(plist.contains("<string>bell</string>"));
        assert!(!plist.contains('\u{7}'));
    }

    // --- XDG desktop entry ----------------------------------------------------

    #[test]
    fn desktop_entry_has_required_keys() {
        let desktop =
            render_xdg_desktop_entry(&entry(PathBuf::from("/usr/bin/floret"), &["--minimized"]));
        assert_eq!(
            desktop,
            "[Desktop Entry]\nType=Application\nVersion=1.5\nName=Floret\n\
             Exec=/usr/bin/floret --minimized\nIcon=dev.floret.Floret\nTerminal=false\n\
             X-GNOME-Autostart-enabled=true\n"
        );
    }

    #[test]
    fn desktop_entry_quotes_reserved_characters_and_escapes_field_codes() {
        let desktop = render_xdg_desktop_entry(&entry(
            PathBuf::from("/home/me/My Apps/floret"),
            &["100%", "$HOME", r"back\slash", "", "a\"b"],
        ));
        let exec = desktop
            .lines()
            .find_map(|line| line.strip_prefix("Exec="))
            .expect("Exec line");
        // Quoting escapes `$` and `\` once; the string-value layer then doubles
        // every backslash, hence `\\$` and four backslashes for a literal one.
        assert_eq!(
            exec,
            r#""/home/me/My Apps/floret" 100%% "\\$HOME" "back\\\\slash" "" "a\\"b""#
        );
    }

    #[test]
    fn desktop_entry_escapes_name_and_falls_back_to_app_id() {
        let mut named = entry(PathBuf::from("/usr/bin/floret"), &[]);
        named.display_name = " Floret\nNotes".to_owned();
        assert!(render_xdg_desktop_entry(&named).contains("Name=\\sFloret\\nNotes\n"));

        named.display_name = "  ".to_owned();
        assert!(render_xdg_desktop_entry(&named).contains("Name=dev.floret.Floret\n"));
    }

    #[test]
    fn xdg_activity_honors_hidden_and_gnome_flags_in_main_group_only() {
        let rendered = render_xdg_desktop_entry(&entry(PathBuf::from("/usr/bin/floret"), &[]));
        assert!(xdg_entry_is_active(&rendered));
        assert!(!xdg_entry_is_active("[Desktop Entry]\nHidden = true\n"));
        assert!(!xdg_entry_is_active(
            "[Desktop Entry]\nX-GNOME-Autostart-enabled=false\n"
        ));
        assert!(xdg_entry_is_active(
            "[Desktop Entry]\nName=x\n[Desktop Action other]\nHidden=true\n"
        ));
    }

    // --- File-based mechanisms (run on every platform) -------------------------

    fn file_round_trip(mechanism: FileMechanism) {
        let temp = tempfile::tempdir().expect("temp dir");
        // A nested directory proves `set_enabled` creates missing parents.
        let backend = FileAutostart {
            dir: temp.path().join("autostart"),
            mechanism,
        };
        let entry = entry(absolute_exe(), &["--minimized"]);

        assert!(!backend.is_enabled(&entry).expect("query"));
        backend
            .set_enabled(&entry, false)
            .expect("disabling a missing entry is a no-op");

        backend.set_enabled(&entry, true).expect("enable");
        backend.set_enabled(&entry, true).expect("enable twice");
        assert!(backend.is_enabled(&entry).expect("query"));

        let path = backend.path(&entry.app_id).expect("path");
        let written = std::fs::read_to_string(&path).expect("entry file");
        assert_eq!(written, (mechanism.render)(&entry));
        let leftovers: Vec<_> = std::fs::read_dir(&backend.dir)
            .expect("list")
            .map(|item| item.expect("dir entry").file_name())
            .collect();
        assert_eq!(
            leftovers.len(),
            1,
            "temp files must not linger: {leftovers:?}"
        );

        backend.set_enabled(&entry, false).expect("disable");
        backend.set_enabled(&entry, false).expect("disable twice");
        assert!(!backend.is_enabled(&entry).expect("query"));
        assert!(!path.exists());
    }

    #[test]
    fn launch_agent_files_round_trip() {
        file_round_trip(LAUNCH_AGENT);
    }

    #[test]
    fn xdg_files_round_trip() {
        file_round_trip(XDG_AUTOSTART);
    }

    #[test]
    fn xdg_entry_disabled_by_the_desktop_reads_as_disabled() {
        let temp = tempfile::tempdir().expect("temp dir");
        let backend = FileAutostart {
            dir: temp.path().to_owned(),
            mechanism: XDG_AUTOSTART,
        };
        let entry = entry(absolute_exe(), &[]);
        backend.set_enabled(&entry, true).expect("enable");
        let path = backend.path(&entry.app_id).expect("path");
        let disabled = std::fs::read_to_string(&path).expect("read").replace(
            "X-GNOME-Autostart-enabled=true",
            "X-GNOME-Autostart-enabled=false",
        );
        std::fs::write(&path, disabled).expect("simulate GNOME Tweaks");

        assert!(!backend.is_enabled(&entry).expect("query"));
        backend.set_enabled(&entry, true).expect("re-enable");
        assert!(backend.is_enabled(&entry).expect("query"));
    }

    #[test]
    fn file_backend_rejects_traversal_ids() {
        let temp = tempfile::tempdir().expect("temp dir");
        let backend = FileAutostart {
            dir: temp.path().to_owned(),
            mechanism: XDG_AUTOSTART,
        };
        let mut evil = entry(absolute_exe(), &[]);
        evil.app_id = "../escape".to_owned();
        assert!(backend.set_enabled(&evil, true).is_err());
        assert!(backend.is_enabled(&evil).is_err());
        assert!(
            !temp
                .path()
                .parent()
                .expect("parent")
                .join("escape.desktop")
                .exists()
        );
    }

    // --- Native backend round trips in isolated locations -----------------------

    #[cfg(unix)]
    #[test]
    fn native_autostart_round_trips_in_isolated_directory() {
        let temp = tempfile::tempdir().expect("temp dir");
        let autostart = NativeAutostart::with_directory(temp.path().to_owned());
        let entry = entry(absolute_exe(), &["--minimized"]);

        assert!(!autostart.is_enabled(&entry).expect("query"));
        autostart.set_enabled(&entry, true).expect("enable");
        assert!(autostart.is_enabled(&entry).expect("query"));
        autostart.set_enabled(&entry, false).expect("disable");
        assert!(!autostart.is_enabled(&entry).expect("query"));
    }

    #[cfg(target_os = "windows")]
    mod registry {
        use super::*;
        use windows_sys::Win32::System::Registry::KEY_QUERY_VALUE;

        use crate::autostart::windows_run_key::{RegKey, delete_tree};

        /// Scratch `HKCU\Software\floret-test-<uuid>` key, deleted on drop
        /// (also when the test panics), standing in for the real `Run` key.
        struct ScratchKey(String);

        impl ScratchKey {
            fn new() -> Self {
                Self(format!(
                    r"Software\floret-test-{}",
                    uuid::Uuid::now_v7().simple()
                ))
            }
        }

        impl Drop for ScratchKey {
            fn drop(&mut self) {
                if let Err(err) = delete_tree(&self.0) {
                    tracing::warn!(%err, key = %self.0, "failed to delete scratch registry key");
                }
            }
        }

        #[test]
        fn scratch_key_cleanup_removes_the_key_itself() {
            let scratch = ScratchKey::new();
            let name = scratch.0.clone();
            NativeAutostart::with_run_key(name.clone())
                .set_enabled(&entry(PathBuf::from(r"C:\floret.exe"), &[]), true)
                .expect("enable");
            drop(scratch);
            assert!(
                RegKey::open(&name, KEY_QUERY_VALUE)
                    .expect("open")
                    .is_none()
            );
        }

        #[test]
        fn default_targets_the_real_run_key() {
            assert_eq!(
                NativeAutostart::new().run_key,
                r"Software\Microsoft\Windows\CurrentVersion\Run"
            );
        }

        #[test]
        fn run_value_round_trips_in_scratch_key() {
            let scratch = ScratchKey::new();
            let autostart = NativeAutostart::with_run_key(scratch.0.clone());
            let entry = entry(
                PathBuf::from(r"C:\Program Files\Floret\floret.exe"),
                &["--minimized"],
            );

            // Neither the key nor the value exists yet.
            assert!(!autostart.is_enabled(&entry).expect("query"));
            autostart
                .set_enabled(&entry, false)
                .expect("disabling a missing key is a no-op");

            autostart.set_enabled(&entry, true).expect("enable");
            autostart.set_enabled(&entry, true).expect("enable twice");
            assert!(autostart.is_enabled(&entry).expect("query"));

            let key = RegKey::open(&scratch.0, KEY_QUERY_VALUE)
                .expect("open")
                .expect("key created");
            assert_eq!(
                key.get_string(&entry.app_id).expect("read").as_deref(),
                Some(r#""C:\Program Files\Floret\floret.exe" --minimized"#)
            );

            autostart.set_enabled(&entry, false).expect("disable");
            autostart.set_enabled(&entry, false).expect("disable twice");
            assert!(!autostart.is_enabled(&entry).expect("query"));
            assert_eq!(key.get_string(&entry.app_id).expect("read"), None);
        }

        #[test]
        fn entries_are_independent_values() {
            let scratch = ScratchKey::new();
            let autostart = NativeAutostart::with_run_key(scratch.0.clone());
            let first = entry(PathBuf::from(r"C:\floret.exe"), &[]);
            let second = AutostartEntry {
                app_id: "dev.floret.Other".to_owned(),
                ..first.clone()
            };

            autostart.set_enabled(&first, true).expect("enable first");
            assert!(!autostart.is_enabled(&second).expect("query second"));
            autostart.set_enabled(&second, true).expect("enable second");
            autostart.set_enabled(&first, false).expect("disable first");
            assert!(autostart.is_enabled(&second).expect("query second"));
        }

        #[test]
        fn invalid_entries_never_reach_the_registry() {
            let scratch = ScratchKey::new();
            let autostart = NativeAutostart::with_run_key(scratch.0.clone());
            let mut bad = entry(PathBuf::from("relative.exe"), &[]);
            assert!(autostart.set_enabled(&bad, true).is_err());
            bad.executable = PathBuf::from(r"C:\floret.exe");
            bad.app_id = r"..\Run".to_owned();
            assert!(autostart.set_enabled(&bad, true).is_err());
            assert!(autostart.is_enabled(&bad).is_err());
            assert!(
                RegKey::open(&scratch.0, KEY_QUERY_VALUE)
                    .expect("open")
                    .is_none(),
                "rejected entries must not create the key"
            );
        }
    }
}
