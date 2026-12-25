//! Finds the installed copy and puts a new version in its place.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use semver::Version;
use tempfile::TempDir;

use crate::source::{Release, Source, Transfer};
use crate::{Result, UpdateError};

/// Compiled into what `cargo xtask` packages and installs. Any other copy is
/// looked after by somebody else: by a developer, or by the package manager of
/// a Linux distribution.
const CAN_REPLACE_ITSELF: bool = option_env!("FLORET_SELF_UPDATE").is_some();

/// Start of the name of the folder an update works in. It is next to what gets
/// replaced, because only within one volume a file is moved in one step, and a
/// running program can be moved at all on Windows. The Windows installer and
/// `install.sh` know this name too.
const WORK_FOLDER_PREFIX: &str = ".floret-update-";

/// How long the new version may take to print its version. Virus scanners read
/// a new program before they let it start.
const TRY_OUT_TIMEOUT: Duration = Duration::from_secs(60);

/// How the files of Floret are arranged, in a package and where it is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// Windows: everything directly in one folder.
    Folder,
    /// macOS: `Floret.app`.
    Bundle,
    /// Linux: `bin`, `share` and so on, in a package below the folder `floret`.
    Prefix,
}

impl Layout {
    const CURRENT: Self = if cfg!(target_os = "windows") {
        Self::Folder
    } else if cfg!(target_os = "macos") {
        Self::Bundle
    } else {
        Self::Prefix
    };
}

/// Why a copy of Floret cannot replace itself.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotReplaceable {
    /// Built with plain Cargo or by a Linux distribution.
    #[error("it does not come from one of Floret's own packages")]
    NotPackaged,

    #[error("{} is not where Floret's packages put it", .0.display())]
    UnknownLayout(PathBuf),

    /// macOS runs an app from a random read-only place until the user has moved
    /// it out of the folder it was downloaded to.
    #[error("macOS runs it from a temporary place until it is moved to the Applications folder")]
    Translocated,

    #[error("this user cannot change {}", .0.display())]
    ReadOnly(PathBuf),
}

/// A copy of Floret on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    layout: Layout,
    /// Windows: the folder with the programs. macOS: `Floret.app` itself.
    /// Linux: the folder that `bin` is in, e.g. `~/.local`.
    root: PathBuf,
}

impl Installation {
    /// The copy that this process was started from. Ask when the app starts:
    /// later, an update may have moved the running program somewhere else.
    pub fn current() -> Result<Self, NotReplaceable> {
        if !CAN_REPLACE_ITSELF {
            return Err(NotReplaceable::NotPackaged);
        }
        let program = std::env::current_exe().map_err(|error| {
            tracing::warn!(%error, "the path of the running program is unknown");
            NotReplaceable::UnknownLayout(PathBuf::from("floret"))
        })?;
        Self::of_program(Layout::CURRENT, &program)
    }

    fn of_program(layout: Layout, program: &Path) -> Result<Self, NotReplaceable> {
        if program
            .components()
            .any(|part| part.as_os_str() == "AppTranslocation")
        {
            return Err(NotReplaceable::Translocated);
        }
        let unknown = || NotReplaceable::UnknownLayout(program.to_path_buf());
        let folder = program.parent().ok_or_else(unknown)?;
        let root = match layout {
            Layout::Folder => Some(folder),
            Layout::Bundle => folder.ancestors().nth(2).filter(|bundle| {
                bundle
                    .extension()
                    .is_some_and(|extension| extension == "app")
                    && bundle.join("Contents/MacOS") == folder
            }),
            Layout::Prefix => folder
                .parent()
                .filter(|prefix| prefix.join("bin") == folder),
        };
        let installation = Self {
            layout,
            root: root.ok_or_else(unknown)?.to_path_buf(),
        };
        // An update would not touch a program that somebody has renamed, and
        // would scatter files around one that was taken out of its folder.
        let has_its_name = program
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(program_file("floret")));
        if has_its_name && folder.join(program_file("floret-cli")).is_file() {
            Ok(installation)
        } else {
            Err(unknown())
        }
    }

    fn program(&self) -> PathBuf {
        program_in(self.layout, &self.root)
    }

    /// The folder whose entries an update replaces.
    fn base(&self) -> &Path {
        match self.layout {
            Layout::Folder | Layout::Prefix => &self.root,
            Layout::Bundle => self.root.parent().unwrap_or(&self.root),
        }
    }

    /// Fails if this user may not change the installation. Only trying it tells
    /// that on every system.
    fn new_work_folder(&self) -> Result<TempDir, NotReplaceable> {
        tempfile::Builder::new()
            .prefix(WORK_FOLDER_PREFIX)
            .tempdir_in(self.base())
            .map_err(|error| {
                tracing::warn!(folder = %self.base().display(), %error, "cannot update here");
                NotReplaceable::ReadOnly(self.base().to_path_buf())
            })
    }

    /// Whether an update could replace this copy, so that nobody is offered one
    /// that cannot work: on a disk image, for example.
    pub fn check_replaceable(&self) -> Result<(), NotReplaceable> {
        self.new_work_folder().map(drop)
    }

    /// Downloads and unpacks `release` next to this copy and makes sure that it
    /// starts. The installed files stay as they are.
    pub fn prepare(
        &self,
        source: &Source,
        release: &Release,
        transfer: &Transfer,
    ) -> Result<PreparedUpdate> {
        let update = self.unpacked(source, release, transfer)?;
        try_out(&update.new_program(), &release.version)?;
        transfer.check()?;
        Ok(update)
    }

    fn unpacked(
        &self,
        source: &Source,
        release: &Release,
        transfer: &Transfer,
    ) -> Result<PreparedUpdate> {
        let work_folder = self.new_work_folder()?;
        let archive = work_folder.path().join("package");
        source.download(release, &archive, transfer)?;
        let update = PreparedUpdate {
            installation: self.clone(),
            version: release.version.clone(),
            work_folder,
        };
        unpack(&archive, &update.new_files())?;
        // Only to save space: the folder goes away as a whole anyway.
        let _ = fs::remove_file(&archive);
        Ok(update)
    }

    /// Starts the installed version with `arguments`.
    pub fn start(&self, arguments: &[OsString]) -> Result<()> {
        let mut command = self.start_command(arguments);
        let started = match self.layout {
            Layout::Folder | Layout::Prefix => command.spawn().map(drop),
            // Ends as soon as it has passed the request on.
            Layout::Bundle => command.status().and_then(|status| {
                if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(format!("open: {status}")))
                }
            }),
        };
        started.map_err(|error| UpdateError::NotStarted(error.to_string()))
    }

    fn start_command(&self, arguments: &[OsString]) -> Command {
        let mut command = match self.layout {
            Layout::Folder | Layout::Prefix => Command::new(self.program()),
            // As if it was opened in Finder. Started directly, it would count
            // as a part of this process, which is about to end.
            Layout::Bundle => {
                let mut open = Command::new("/usr/bin/open");
                open.arg("-n").arg(&self.root).arg("--args");
                open
            }
        };
        command.args(arguments);
        command
    }

    /// Finishes earlier updates; for the start of the app, on a background
    /// thread. Deletes the folders they worked in and tells Windows' list of
    /// installed apps which version this is.
    pub fn finish_updates(&self) {
        #[cfg(windows)]
        if let Err(error) = windows::show_version(windows::SETUP_ENTRY, &self.root) {
            tracing::warn!(%error, "could not correct the version in the list of installed apps");
        }
        let mut leftovers = work_folders(self.base());
        // The version that has just replaced itself may still be ending. What
        // is in use for longer, like a `floret-cli mcp` that an AI tool keeps
        // running, waits for another start.
        for _ in 0..5 {
            leftovers.retain(|folder| match fs::remove_dir_all(folder) {
                Ok(()) => false,
                Err(error) => {
                    tracing::debug!(folder = %folder.display(), %error, "still in use");
                    true
                }
            });
            if leftovers.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        tracing::info!(?leftovers, "files of an earlier version are still in use");
    }
}

/// The folders that updates have left in `folder`. On macOS this is the one that
/// `Floret.app` is in, on the other systems the one Floret was installed to.
pub fn work_folders(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(WORK_FOLDER_PREFIX)
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
        })
        .map(|entry| entry.path())
        .collect()
}

/// A new version that is ready to take the place of the installed one.
/// Dropping it deletes it.
#[derive(Debug)]
pub struct PreparedUpdate {
    installation: Installation,
    version: Version,
    work_folder: TempDir,
}

impl PreparedUpdate {
    pub const fn version(&self) -> &Version {
        &self.version
    }

    fn new_files(&self) -> PathBuf {
        self.work_folder.path().join("new")
    }

    /// The folder in the package that corresponds to the installation's root.
    fn new_root(&self) -> PathBuf {
        match self.installation.layout {
            Layout::Folder => self.new_files(),
            Layout::Bundle => self.new_files().join("Floret.app"),
            Layout::Prefix => self.new_files().join("floret"),
        }
    }

    fn new_program(&self) -> PathBuf {
        program_in(self.installation.layout, &self.new_root())
    }

    /// Replaces the installed version. If something goes wrong on the way, the
    /// old files are put back.
    ///
    /// The old files are moved aside, not deleted: programs may still be
    /// running from them. [`Installation::finish_updates`] deletes them.
    pub fn install(self) -> Result<()> {
        let old_files = self.work_folder.path().join("old");
        let swaps = self.swaps(&old_files)?;
        let result = swap_all(&swaps, &old_files);
        if result.is_ok() || matches!(result, Err(UpdateError::HalfInstalled { .. })) {
            // The old version is in there.
            let _ = self.work_folder.keep();
        }
        result
    }

    /// What has to change places, the main program last: as long as it is still
    /// the old one, a computer that crashes in between can start Floret.
    fn swaps(&self, old_files: &Path) -> Result<Vec<Swap>> {
        let new_root = self.new_root();
        let root = &self.installation.root;
        let mut swaps = match self.installation.layout {
            Layout::Folder => entries(&new_root)?
                .into_iter()
                .map(|name| Swap::new(&new_root, root, old_files, &name))
                .collect(),
            Layout::Bundle => vec![Swap {
                new: new_root,
                target: root.clone(),
                old: old_files.join("Floret.app"),
            }],
            Layout::Prefix => {
                let mut files = Vec::new();
                collect_files(&new_root, Path::new(""), &mut files)?;
                files
                    .into_iter()
                    .filter_map(|file| {
                        let target = place_in_prefix(&file, root)?;
                        Some(Swap {
                            new: new_root.join(&file),
                            target: root.join(target),
                            old: old_files.join(&file),
                        })
                    })
                    .collect::<Vec<_>>()
            }
        };
        let program = self.installation.program();
        swaps.sort_by_key(|swap| swap.target == program);
        Ok(swaps)
    }
}

/// Where a file of the Linux package belongs below `prefix`; `None` if it is not
/// to be installed. `packaging/linux/install.sh` decides what an installation
/// looks like, and this follows it.
fn place_in_prefix(file: &Path, prefix: &Path) -> Option<PathBuf> {
    if file == Path::new("install.sh") {
        // Installed only as the way to uninstall, but an unpacked package that
        // is used as it is has it at the top.
        let to_uninstall = Path::new("share/doc/floret/install.sh");
        return [to_uninstall, file]
            .into_iter()
            .find(|place| prefix.join(place).exists())
            .map(Path::to_path_buf);
    }
    // The installed menu entry names the program with its full path, the one in
    // the package does not.
    let is_menu_entry = file.starts_with("share/applications");
    (!is_menu_entry || !prefix.join(file).exists()).then(|| file.to_path_buf())
}

/// One file or folder that changes places.
#[derive(Debug)]
struct Swap {
    new: PathBuf,
    target: PathBuf,
    /// Where the old one goes, if there is one.
    old: PathBuf,
}

impl Swap {
    fn new(new_root: &Path, root: &Path, old_files: &Path, name: &Path) -> Self {
        Self {
            new: new_root.join(name),
            target: root.join(name),
            old: old_files.join(name),
        }
    }

    fn apply(&self) -> Result<()> {
        if exists(&self.target) {
            move_to(&self.target, &self.old)?;
        }
        move_to(&self.new, &self.target)
    }

    /// Makes everything as it was, however far [`Self::apply`] got.
    fn undo(&self) -> Result<()> {
        if !exists(&self.new) && exists(&self.target) {
            move_to(&self.target, &self.new)?;
        }
        if exists(&self.old) {
            move_to(&self.old, &self.target)?;
        }
        Ok(())
    }
}

/// All or nothing. `old_files` is the folder that the old files are moved to.
fn swap_all(swaps: &[Swap], old_files: &Path) -> Result<()> {
    for (index, swap) in swaps.iter().enumerate() {
        let Err(cause) = swap.apply() else {
            continue;
        };
        let mut is_undone = true;
        for swap in swaps[..=index].iter().rev() {
            if let Err(error) = swap.undo() {
                tracing::error!(file = %swap.target.display(), %error, "could not undo an update");
                is_undone = false;
            }
        }
        return Err(if is_undone {
            cause
        } else {
            UpdateError::HalfInstalled {
                cause: Box::new(cause),
                old_files: old_files.to_path_buf(),
            }
        });
    }
    Ok(())
}

/// Moves a file or folder within a volume, creating the folder it goes to.
fn move_to(from: &Path, to: &Path) -> Result<()> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder).map_err(UpdateError::io("create", folder))?;
    }
    // On Windows, a virus scanner or the search index that looks into a new file
    // keeps it from being moved for a moment.
    let attempts = if cfg!(windows) { 20 } else { 1 };
    let mut attempt = 1;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if attempt == attempts || error.kind() == io::ErrorKind::NotFound => {
                return Err(UpdateError::io("move", from)(error));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
        attempt += 1;
    }
}

/// Also true for a link that leads nowhere.
fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// The names of everything directly in `folder`.
fn entries(folder: &Path) -> Result<Vec<PathBuf>> {
    fs::read_dir(folder)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| PathBuf::from(entry.file_name())))
                .collect()
        })
        .map_err(UpdateError::io("read", folder))
}

/// The paths of all files below `root`, relative to it.
fn collect_files(root: &Path, folder: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for name in entries(&root.join(folder))? {
        let path = folder.join(name);
        if root.join(&path).is_dir() {
            collect_files(root, &path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

fn program_file(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn program_in(layout: Layout, root: &Path) -> PathBuf {
    let folder = match layout {
        Layout::Folder => root.to_path_buf(),
        Layout::Bundle => root.join("Contents/MacOS"),
        Layout::Prefix => root.join("bin"),
    };
    folder.join(program_file("floret"))
}

/// The archive is the one that was signed, so what is in it can be trusted, also
/// not to fill the disk.
#[cfg(windows)]
fn unpack(archive: &Path, folder: &Path) -> Result<()> {
    let file = fs::File::open(archive).map_err(UpdateError::io("open", archive))?;
    zip::ZipArchive::new(file)
        .and_then(|mut zip| zip.extract(folder))
        .map_err(|error| UpdateError::io("unpack", archive)(io::Error::other(error)))
}

/// See the one for Windows.
#[cfg(unix)]
fn unpack(archive: &Path, folder: &Path) -> Result<()> {
    let file = fs::File::open(archive).map_err(UpdateError::io("open", archive))?;
    let contents = flate2::read::GzDecoder::new(io::BufReader::new(file));
    tar::Archive::new(contents)
        .unpack(folder)
        .map_err(UpdateError::io("unpack", archive))
}

/// Lets the new version print its version. One that needs a newer system or a
/// library that is not there fails now, while the old one is still in place.
fn try_out(program: &Path, version: &Version) -> Result<()> {
    let failed = |reason: String| UpdateError::DoesNotStart(reason);
    let mut child = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| failed(error.to_string()))?;
    let deadline = Instant::now() + TRY_OUT_TIMEOUT;
    while child
        .try_wait()
        .map_err(|error| failed(error.to_string()))?
        .is_none()
    {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed("it does not respond".to_owned()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child
        .wait_with_output()
        .map_err(|error| failed(error.to_string()))?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
    let (printed, problem) = (text(&output.stdout), text(&output.stderr));
    if output.status.success() && printed == format!("floret {version}") {
        return Ok(());
    }
    Err(failed(format!("{} {printed} {problem}", output.status)))
}

#[cfg(windows)]
mod windows {
    //! The list of installed apps, which Setup has entered Floret in.

    use std::io;
    use std::path::Path;

    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};

    /// See `AppId` in `packaging/windows/floret.iss`.
    pub(super) const SETUP_ENTRY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{F8FB052E-92AF-42D3-8489-3E80D0DE50C5}_is1";

    /// Setup has written the version it brought, which an update makes wrong.
    /// Does nothing if `folder` is not the copy that Setup has installed.
    pub(super) fn show_version(entry: &str, folder: &Path) -> io::Result<()> {
        const VERSION: &str = "DisplayVersion";

        let entry = match RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(entry, KEY_QUERY_VALUE | KEY_SET_VALUE)
        {
            Ok(entry) => entry,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let installed_in: String = entry.get_value("InstallLocation")?;
        let is_this_copy = installed_in
            .trim_end_matches('\\')
            .eq_ignore_ascii_case(folder.to_string_lossy().trim_end_matches('\\'));
        let current = crate::current_version().to_string();
        if !is_this_copy || entry.get_value::<String, _>(VERSION)? == current {
            return Ok(());
        }
        entry.set_value(VERSION, &current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::testing::Published;

    /// Writes `files` below `root`, each with its own path and `version` in it.
    fn write_files(root: &Path, version: &str, files: &[&str]) {
        for file in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            fs::write(path, format!("{file} {version}")).expect("write");
        }
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    /// What `packaging` and `xtask` put into the package of this platform, with
    /// `{exe}` for the file extension of programs.
    fn packaged_files() -> Vec<String> {
        let files: &[&str] = match Layout::CURRENT {
            Layout::Folder => &["floret{exe}", "floret-cli{exe}", "LICENSE.txt"],
            Layout::Bundle => &[
                "Floret.app/Contents/Info.plist",
                "Floret.app/Contents/MacOS/floret{exe}",
                "Floret.app/Contents/MacOS/floret-cli{exe}",
            ],
            Layout::Prefix => &[
                "floret/bin/floret{exe}",
                "floret/bin/floret-cli{exe}",
                "floret/install.sh",
                "floret/share/applications/dev.floret.Floret.desktop",
                "floret/share/doc/floret/LICENSE",
            ],
        };
        files
            .iter()
            .map(|file| file.replace("{exe}", std::env::consts::EXE_SUFFIX))
            .collect()
    }

    /// The files of `folder` in the format of this platform's packages.
    fn pack(folder: &Path) -> Vec<u8> {
        #[cfg(windows)]
        {
            use std::io::Write as _;

            // Like the `tar` of Windows, which makes the packages: the size of
            // a file follows its contents.
            let mut zip = zip::ZipWriter::new_stream(Vec::new());
            let mut files = Vec::new();
            collect_files(folder, Path::new(""), &mut files).expect("list");
            for file in files {
                let options = zip::write::SimpleFileOptions::default();
                zip.start_file(file.to_string_lossy(), options)
                    .expect("entry");
                zip.write_all(&fs::read(folder.join(&file)).expect("read"))
                    .expect("write");
            }
            zip.finish().expect("finish").into_inner()
        }
        #[cfg(unix)]
        {
            let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let mut tar = tar::Builder::new(gzip);
            tar.append_dir_all("", folder).expect("files");
            tar.into_inner().expect("tar").finish().expect("gzip")
        }
    }

    /// Version 1 of Floret in `folder`, and a server with version 9.
    fn installed_and_released(folder: &Path) -> (Installation, Source, Release) {
        let files = packaged_files();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        write_files(folder, "1", &files);
        let root = match Layout::CURRENT {
            Layout::Folder => folder.to_path_buf(),
            Layout::Bundle => folder.join("Floret.app"),
            Layout::Prefix => folder.join("floret"),
        };
        let program = program_in(Layout::CURRENT, &root);
        let installation = Installation::of_program(Layout::CURRENT, &program).expect("found");

        let package = tempfile::tempdir().expect("temp dir");
        write_files(package.path(), "9", &files);
        let source = Published::new("9.0.0", &pack(package.path())).serve();
        let release = source.latest().expect("release");
        (installation, source, release)
    }

    fn leftovers(installation: &Installation) -> usize {
        work_folders(installation.base()).len()
    }

    #[test]
    fn a_copy_is_found_by_its_program() {
        let folder = tempfile::tempdir().expect("temp dir");
        let at = |path: &str| {
            folder
                .path()
                .join(path.replace(".exe", std::env::consts::EXE_SUFFIX))
        };
        for (layout, program, cli, root) in [
            (Layout::Folder, "a/floret.exe", "a/floret-cli.exe", "a"),
            (
                Layout::Bundle,
                "b/My Floret.app/Contents/MacOS/floret.exe",
                "b/My Floret.app/Contents/MacOS/floret-cli.exe",
                "b/My Floret.app",
            ),
            (
                Layout::Prefix,
                "c/bin/floret.exe",
                "c/bin/floret-cli.exe",
                "c",
            ),
        ] {
            let (program, cli) = (at(program), at(cli));
            let found = || Installation::of_program(layout, &program);
            fs::create_dir_all(program.parent().expect("parent")).expect("folder");
            fs::write(&program, "").expect("write");
            assert_eq!(
                found(),
                Err(NotReplaceable::UnknownLayout(program.clone())),
                "taken out of its package"
            );
            fs::write(&cli, "").expect("write");
            let installation = found().expect("found");
            assert_eq!(installation.root, at(root));
            assert_eq!(installation.program(), program);
            drop(installation.new_work_folder().expect("writable"));
            assert_eq!(leftovers(&installation), 0);
        }
    }

    #[test]
    fn a_copy_that_cannot_be_replaced_is_noticed_without_a_trace() {
        let folder = tempfile::tempdir().expect("temp dir");
        let (installation, _, _) = installed_and_released(folder.path());
        assert_eq!(installation.check_replaceable(), Ok(()));
        assert_eq!(leftovers(&installation), 0);

        // Permissions would not stop an administrator, a missing folder does.
        let gone = folder.path().join("gone");
        let installation = Installation {
            layout: Layout::Folder,
            root: gone.clone(),
        };
        assert_eq!(
            installation.check_replaceable(),
            Err(NotReplaceable::ReadOnly(gone))
        );
    }

    #[test]
    fn programs_in_odd_places_are_left_alone() {
        let folder = tempfile::tempdir().expect("temp dir");
        let refused = |layout: Layout, program: &str| {
            let program = folder
                .path()
                .join(format!("{program}{}", std::env::consts::EXE_SUFFIX));
            fs::create_dir_all(program.parent().expect("parent")).expect("folder");
            fs::write(program.with_file_name(program_file("floret-cli")), "").expect("write");
            Installation::of_program(layout, &program).expect_err("refused")
        };
        for (layout, program) in [
            (Layout::Folder, "a/floret 1.0"),
            (Layout::Bundle, "a/floret"),
            (Layout::Bundle, "Floret.app/Contents/Resources/floret"),
            (Layout::Bundle, "Floret/Contents/MacOS/floret"),
            (Layout::Prefix, "a/floret"),
        ] {
            assert!(
                matches!(refused(layout, program), NotReplaceable::UnknownLayout(_)),
                "{program}"
            );
        }
        assert_eq!(
            refused(
                Layout::Bundle,
                "AppTranslocation/0A1B/d/Floret.app/Contents/MacOS/floret"
            ),
            NotReplaceable::Translocated
        );
    }

    #[test]
    fn an_update_replaces_the_files_and_leaves_no_trace() {
        let folder = tempfile::tempdir().expect("temp dir");
        let (installation, source, release) = installed_and_released(folder.path());
        fs::write(folder.path().join("notes.md"), "mine").expect("write");

        let update = installation
            .unpacked(&source, &release, &Transfer::default())
            .expect("unpacked");
        assert_eq!(update.version(), &Version::new(9, 0, 0));
        assert_eq!(leftovers(&installation), 1);
        for file in packaged_files() {
            assert_eq!(read(&folder.path().join(&file)), format!("{file} 1"));
        }

        update.install().expect("installed");
        for file in packaged_files() {
            let version = if file.ends_with(".desktop") { 1 } else { 9 };
            assert_eq!(
                read(&folder.path().join(&file)),
                format!("{file} {version}")
            );
        }
        assert_eq!(read(&folder.path().join("notes.md")), "mine");
        assert_eq!(leftovers(&installation), 1, "with the old files");

        installation.finish_updates();
        assert_eq!(leftovers(&installation), 0);
        assert!(installation.program().exists());
    }

    #[test]
    fn a_version_that_does_not_start_is_not_installed() {
        // Its program is a text file.
        let folder = tempfile::tempdir().expect("temp dir");
        let (installation, source, release) = installed_and_released(folder.path());
        let result = installation.prepare(&source, &release, &Transfer::default());
        assert!(
            matches!(result, Err(UpdateError::DoesNotStart(_))),
            "{result:?}"
        );
        assert_eq!(leftovers(&installation), 0);
        for file in packaged_files() {
            assert_eq!(read(&folder.path().join(&file)), format!("{file} 1"));
        }
    }

    #[test]
    fn a_failed_download_leaves_no_trace() {
        let folder = tempfile::tempdir().expect("temp dir");
        let (installation, source, release) = installed_and_released(folder.path());
        let transfer = Transfer::default();
        transfer.cancel();
        assert!(matches!(
            installation.prepare(&source, &release, &transfer),
            Err(UpdateError::Cancelled)
        ));
        assert_eq!(leftovers(&installation), 0);
    }

    #[test]
    fn files_go_where_the_linux_installer_puts_them() {
        let prefix = tempfile::tempdir().expect("temp dir");
        let place = |file: &str| place_in_prefix(Path::new(file), prefix.path());
        let menu_entry = "share/applications/dev.floret.Floret.desktop";

        assert_eq!(place("bin/floret"), Some("bin/floret".into()));
        assert_eq!(place(menu_entry), Some(menu_entry.into()));
        assert_eq!(place("install.sh"), None);

        write_files(prefix.path(), "1", &["install.sh", menu_entry]);
        assert_eq!(place(menu_entry), None, "has the full path of the program");
        assert_eq!(place("install.sh"), Some("install.sh".into()));

        let to_uninstall = "share/doc/floret/install.sh";
        write_files(prefix.path(), "1", &[to_uninstall]);
        assert_eq!(place("install.sh"), Some(to_uninstall.into()));
    }

    /// Swaps for `files` between `new` and `installed` in `folder`.
    fn swaps_in(folder: &Path, files: &[&str]) -> Vec<Swap> {
        let [new, installed, old] = ["new", "installed", "old"].map(|name| folder.join(name));
        files
            .iter()
            .map(|file| Swap::new(&new, &installed, &old, Path::new(file)))
            .collect()
    }

    #[test]
    fn a_failure_halfway_restores_the_old_files() {
        let folder = tempfile::tempdir().expect("temp dir");
        let folder = folder.path();
        write_files(&folder.join("installed"), "1", &["a", "c"]);
        write_files(&folder.join("new"), "2", &["a", "sub/b"]);

        // `c` is replaced by something that is not there.
        let error = swap_all(&swaps_in(folder, &["a", "sub/b", "c"]), &folder.join("old"))
            .expect_err("fails");
        assert!(
            matches!(error, UpdateError::Io { action: "move", .. }),
            "{error}"
        );
        assert_eq!(read(&folder.join("installed/a")), "a 1");
        assert!(!folder.join("installed/sub/b").exists(), "was not there");
        assert_eq!(read(&folder.join("installed/c")), "c 1");
        assert_eq!(read(&folder.join("new/a")), "a 2");
        assert_eq!(read(&folder.join("new/sub/b")), "sub/b 2");
    }

    #[test]
    fn only_folders_of_updates_are_cleaned_up() {
        let folder = tempfile::tempdir().expect("temp dir");
        let (installation, ..) = installed_and_released(folder.path());
        let base = installation.base().to_path_buf();
        write_files(
            &base,
            "1",
            &[".floret-update-abc/old/floret", ".floret-notes/a"],
        );
        fs::write(base.join(".floret-update-file"), "").expect("write");

        installation.finish_updates();
        assert!(!base.join(".floret-update-abc").exists());
        assert!(base.join(".floret-notes/a").exists());
        assert!(base.join(".floret-update-file").exists());
    }

    #[test]
    fn the_new_version_is_started_with_the_given_arguments() {
        let arguments = ["--home".into(), "a b".into()];
        let started = |layout| {
            let installation = Installation {
                layout,
                root: "root".into(),
            };
            let command = installation.start_command(&arguments);
            let words: Vec<_> = std::iter::once(command.get_program())
                .chain(command.get_args())
                .map(|word| word.to_string_lossy().into_owned())
                .collect();
            words
        };
        let program = Path::new("root").join(program_file("floret"));
        assert_eq!(
            started(Layout::Folder),
            [&program.to_string_lossy(), "--home", "a b"]
        );
        assert_eq!(
            started(Layout::Bundle),
            ["/usr/bin/open", "-n", "root", "--args", "--home", "a b"]
        );
    }

    /// Not a test: the program that keeps running in the next one.
    #[test]
    #[ignore = "started by a_running_program_can_be_replaced"]
    fn helper_that_runs_until_its_input_ends() {
        io::copy(&mut io::stdin(), &mut io::sink()).expect("read");
    }

    #[test]
    fn a_running_program_can_be_replaced() {
        let folder = tempfile::tempdir().expect("temp dir");
        let folder = folder.path();
        let name = program_file("floret");
        fs::create_dir(folder.join("installed")).expect("folder");
        let program = folder.join("installed").join(&name);
        fs::copy(std::env::current_exe().expect("this test"), &program).expect("copy");
        write_files(&folder.join("new"), "2", &[&name]);
        let mut running = Command::new(&program)
            .args(["--ignored", "helper_that_runs_until_its_input_ends"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start");
        // Its first output. macOS stops a program that is replaced while it is
        // still being loaded.
        let mut output = running.stdout.take().expect("stdout");
        io::Read::read_exact(&mut output, &mut [0]).expect("started");

        swap_all(&swaps_in(folder, &[&name]), &folder.join("old")).expect("swapped");
        assert_eq!(read(&program), format!("{name} 2"));
        assert!(running.try_wait().expect("status").is_none(), "still runs");

        drop(running.stdin.take());
        assert!(running.wait().expect("status").success());
        fs::remove_dir_all(folder.join("old")).expect("no longer in use");
    }

    #[cfg(unix)]
    #[test]
    fn the_new_version_has_to_print_its_version() {
        use std::os::unix::fs::PermissionsExt as _;

        let folder = tempfile::tempdir().expect("temp dir");
        let version = Version::new(9, 0, 0);
        let result = |name: &str, script: &str| {
            // A file of its own each time: Linux does not start one that some
            // other test's child process still has open for writing.
            let program = folder.path().join(name);
            fs::write(&program, format!("#!/bin/sh\n{script}\n")).expect("write");
            let executable = fs::Permissions::from_mode(0o755);
            fs::set_permissions(&program, executable).expect("permissions");
            try_out(&program, &version)
        };
        assert!(result("good", "echo floret 9.0.0").is_ok());
        for (name, script) in [
            ("other", "echo floret 1.0.0"),
            ("silent", "true"),
            ("failing", "echo floret 9.0.0; echo no display >&2; exit 1"),
        ] {
            let Err(UpdateError::DoesNotStart(reason)) = result(name, script) else {
                panic!("{name} was accepted");
            };
            if name == "failing" {
                assert!(reason.contains("no display"), "{reason}");
            }
        }
    }

    #[cfg(windows)]
    mod on_windows {
        use std::os::windows::fs::OpenOptionsExt as _;

        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;

        use super::*;

        /// Opens a file like a virus scanner that lets nobody else near it.
        fn lock(path: &Path) -> fs::File {
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .expect("open")
        }

        #[test]
        fn a_file_that_is_in_use_for_a_moment_is_waited_for() {
            let folder = tempfile::tempdir().expect("temp dir");
            let (from, to) = (folder.path().join("from"), folder.path().join("to"));
            fs::write(&from, "contents").expect("write");
            let file = lock(&from);
            let scanner = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                drop(file);
            });
            move_to(&from, &to).expect("moved");
            assert_eq!(read(&to), "contents");
            scanner.join().expect("scanner");
        }

        #[test]
        fn old_files_that_cannot_be_put_back_are_named() {
            let folder = tempfile::tempdir().expect("temp dir");
            let folder = folder.path();
            write_files(&folder.join("installed"), "1", &["a"]);
            write_files(&folder.join("new"), "2", &["a"]);
            let swaps = swaps_in(folder, &["a"]);
            swaps[0].apply().expect("applied");
            // Once more, but now `a` can neither be replaced nor be put back.
            write_files(&folder.join("new"), "3", &["a"]);
            let _lock = lock(&swaps[0].target);
            let error = swap_all(&swaps, &folder.join("old")).expect_err("fails");
            assert!(
                matches!(&error, UpdateError::HalfInstalled { old_files, .. }
                    if *old_files == folder.join("old")),
                "{error}"
            );
        }

        #[test]
        fn the_list_of_installed_apps_shows_the_new_version() {
            let entry = format!(r"Software\floret-update-test-{}", std::process::id());
            let user = RegKey::predef(HKEY_CURRENT_USER);
            windows::show_version(&entry, Path::new(r"C:\Floret")).expect("no entry, no problem");

            let (key, _) = user.create_subkey(&entry).expect("create");
            key.set_value("InstallLocation", &r"C:\Programs\Floret\")
                .expect("set");
            key.set_value("DisplayVersion", &"0.0.1").expect("set");
            let shown_after = |folder: &str| -> String {
                windows::show_version(&entry, Path::new(folder)).expect("written");
                key.get_value("DisplayVersion").expect("get")
            };
            let elsewhere = shown_after(r"C:\Portable\Floret");
            let here = shown_after(r"c:\programs\floret");
            user.delete_subkey_all(&entry).expect("delete");
            assert_eq!(elsewhere, "0.0.1", "another copy");
            assert_eq!(here, crate::current_version().to_string());
        }
    }
}
