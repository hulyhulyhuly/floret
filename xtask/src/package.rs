//! `cargo xtask package`: builds the programs and writes the release packages.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, bail};

use crate::args::PackageOptions;
use crate::layout::{self, Item, Os, Source, Target};
use crate::process::{output, run, succeeds};
use crate::{VERSION, plist, step, target_dir, warn, workspace_root};

pub fn package(options: &PackageOptions) -> anyhow::Result<()> {
    let target = match options.target {
        Some(target) => target,
        None => Target::host()?,
    };
    let out = match &options.out {
        Some(out) => std::path::absolute(out)?,
        None => target_dir().join("package"),
    };
    std::fs::create_dir_all(&out).with_context(|| format!("could not create {}", out.display()))?;

    let stage = Stage::build(target)?;
    let mut assets = vec![stage.write_archive(&out)?];
    match target.os() {
        Os::Windows => assets.extend(stage.write_installer(&out)?),
        Os::Macos => assets.push(stage.write_disk_image(&out)?),
        Os::Linux => {}
    }

    step("Done");
    for asset in assets {
        println!("{}", asset.display());
    }
    Ok(())
}

/// The files of a package, laid out in a folder as they are in the archive.
pub struct Stage {
    target: Target,
    /// Holds the stage and unfinished packages; emptied before every use.
    work: PathBuf,
    /// The items that exist, which is all but a missing license list.
    items: Vec<&'static Item>,
}

impl Stage {
    /// Builds the programs for `target` and stages the package.
    pub fn build(target: Target) -> anyhow::Result<Self> {
        let host = Target::host()?;
        if host.os() != target.os() {
            bail!("{} can only be packaged on its own system", target.key());
        }
        let programs = build_programs(target)?;

        let work = target_dir().join("xtask").join(target.key());
        if work.exists() {
            std::fs::remove_dir_all(&work)
                .with_context(|| format!("could not empty {}", work.display()))?;
        }
        let mut stage = Self {
            target,
            work,
            items: Vec::new(),
        };
        for item in layout::contents(target) {
            if stage.add(item, &programs)? {
                stage.items.push(item);
            }
        }
        if target.os() == Os::Macos {
            stage.sign_bundle()?;
        }
        if can_run(host, target) {
            stage.check_programs()?;
        } else {
            warn("this machine cannot run the packaged programs, so they are not checked");
        }
        Ok(stage)
    }

    /// Where the staged file is that has `path` in the archive.
    pub fn path(&self, path: &str) -> PathBuf {
        self.work.join("stage").join(path)
    }

    pub fn items(&self) -> &[&'static Item] {
        &self.items
    }

    /// Returns whether there is such a file.
    fn add(&self, item: &Item, programs: &Path) -> anyhow::Result<bool> {
        let to = self.path(item.path);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let from = match item.source {
            Source::Program(name) => programs.join(name),
            Source::Repo(path) => workspace_root().join(path),
            Source::InfoPlist => {
                std::fs::write(&to, plist::with_version(&info_plist()?, VERSION)?)?;
                set_mode(&to, false)?;
                return Ok(true);
            }
        };
        if item.source == Source::Repo(layout::THIRD_PARTY_LICENSES) && !from.exists() {
            warn(&format!(
                "{} is missing, so the package goes without it",
                layout::THIRD_PARTY_LICENSES
            ));
            return Ok(false);
        }
        std::fs::copy(&from, &to).with_context(|| format!("could not copy {}", from.display()))?;
        set_mode(&to, item.is_executable())?;
        Ok(true)
    }

    /// Ad-hoc signatures: Apple Silicon refuses to run unsigned code. The inner
    /// program comes first, because the bundle's signature covers it.
    fn sign_bundle(&self) -> anyhow::Result<()> {
        step("Signing Floret.app");
        let [_, cli] = layout::programs(self.target);
        let bundle = self.path("Floret.app");
        for path in [&self.path(cli), &bundle] {
            run(Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(path))?;
        }
        run(Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&bundle))
    }

    fn check_programs(&self) -> anyhow::Result<()> {
        step("Checking that the packaged programs start");
        for (path, name) in layout::programs(self.target)
            .into_iter()
            .zip(["floret", "floret-cli"])
        {
            let printed = output(Command::new(self.path(path)).arg("--version"))?;
            let expected = format!("{name} {VERSION}");
            if printed.trim() != expected {
                bail!("{path} --version printed {printed:?} instead of {expected:?}");
            }
            println!("{expected}");
        }
        Ok(())
    }

    fn write_archive(&self, out: &Path) -> anyhow::Result<PathBuf> {
        let name = layout::archive_name(VERSION, self.target);
        step(&format!("Writing {name}"));
        // In the work folder all names are relative and plain ASCII, so it does
        // not matter what this tar makes of `D:\` or of Unicode.
        let mut tar = Command::new(tar_program());
        tar.current_dir(&self.work);
        match self.target.os() {
            // `-a` picks the format by the name.
            Os::Windows => tar.args(["-a", "-c", "-f"]),
            Os::Macos => tar
                // Extended attributes would become `._` files on other tars,
                // and those break the bundle's signature.
                .env("COPYFILE_DISABLE", "1")
                .args(["--no-xattrs", "-c", "-z", "-f"]),
            Os::Linux => tar.args([
                "--owner=0",
                "--group=0",
                "--numeric-owner",
                "-c",
                "-z",
                "-f",
            ]),
        };
        tar.arg(&name).args(["-C", "stage"]);
        // One by one, because `.` would put `./` before every name.
        tar.args(self.top_level());
        run(&mut tar)?;

        let listing = output(
            Command::new(tar_program())
                .current_dir(&self.work)
                .args(["-t", "-f", &name]),
        )?;
        check_listing(&listing, &self.items)?;
        self.publish(&name, out)
    }

    /// The staged files and folders that are not inside another folder.
    fn top_level(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self
            .items
            .iter()
            .map(|item| item.path.split('/').next().unwrap_or(item.path))
            .collect();
        names.dedup();
        names
    }

    /// `None` if Inno Setup is not installed.
    fn write_installer(&self, out: &Path) -> anyhow::Result<Option<PathBuf>> {
        let Some(compiler) = find_inno_setup()? else {
            warn(
                "Inno Setup 6 was not found, so there is no installer; \
                 get it from https://jrsoftware.org, or set ISCC to the path of ISCC.exe",
            );
            return Ok(None);
        };
        let stem = layout::installer_stem(VERSION);
        step(&format!("Writing {stem}.exe"));
        let [major, minor, patch] = layout::numeric_version(VERSION)?;
        run(Command::new(compiler)
            .arg("/Qp")
            .arg(format!("/DAppVersion={VERSION}"))
            .arg(format!("/DNumericVersion={major}.{minor}.{patch}.0"))
            .arg(prefixed("/DStageDir=", &self.work.join("stage")))
            .arg(prefixed("/O", &self.work))
            .arg(format!("/F{stem}"))
            .arg(workspace_root().join(r"packaging\windows\floret.iss")))?;
        self.publish(&format!("{stem}.exe"), out).map(Some)
    }

    fn write_disk_image(&self, out: &Path) -> anyhow::Result<PathBuf> {
        let name = layout::disk_image_name(VERSION, self.target);
        step(&format!("Writing {name}"));
        let folder = self.work.join("dmg");
        std::fs::create_dir_all(&folder)?;
        copy_bundle(&self.path("Floret.app"), &folder.join("Floret.app"))?;
        run(Command::new("ln")
            .args(["-s", "/Applications"])
            .arg(folder.join("Applications")))?;

        let create = || {
            run(Command::new("hdiutil")
                .args(["create", "-quiet", "-ov", "-volname", "Floret"])
                .args(["-fs", "HFS+", "-format", "UDZO", "-srcfolder"])
                .arg(&folder)
                .arg(self.work.join(&name)))
        };
        // Fails now and then with "Resource busy" while the system looks into
        // the new volume, above all on hosted CI machines.
        for _ in 0..3 {
            match create() {
                Ok(()) => return self.publish(&name, out),
                Err(error) => warn(&format!("{error:#}; trying again")),
            }
            std::thread::sleep(Duration::from_secs(5));
        }
        create()?;
        self.publish(&name, out)
    }

    /// Copies a finished package out of the work folder, so that a failure
    /// before leaves nothing in `out`.
    fn publish(&self, name: &str, out: &Path) -> anyhow::Result<PathBuf> {
        let to = out.join(name);
        std::fs::copy(self.work.join(name), &to)
            .with_context(|| format!("could not write {}", to.display()))?;
        Ok(to)
    }
}

/// Builds both programs for `target` and returns the folder they are in.
///
/// Always with `--target`, even for this machine: that has a build folder of
/// its own, so packaging neither replaces the developer's `target/release` nor
/// fails because Floret is running from there.
fn build_programs(target: Target) -> anyhow::Result<PathBuf> {
    step(&format!(
        "Building Floret {VERSION} for {}",
        target.triple()
    ));
    let target_dir = target_dir();
    // Set by the cargo that runs us.
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut build = Command::new(cargo);
    build
        .current_dir(workspace_root())
        .args(["build", "--release", "--locked"])
        .args(["--package", "floret-app", "--bin", "floret"])
        .args(["--package", "floret-cli", "--bin", "floret-cli"])
        .args(["--target", target.triple()])
        .arg("--target-dir")
        .arg(&target_dir)
        // Compiled in: this copy may replace itself with a newer version.
        .env("FLORET_SELF_UPDATE", "1");
    match target.os() {
        // Without this, Floret needs the Visual C++ Redistributable, which a
        // fresh Windows does not have.
        Os::Windows => {
            build.env(
                "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS",
                "-C target-feature=+crt-static",
            );
        }
        // The programs must run on the oldest system that the bundle allows.
        Os::Macos => {
            let plist = info_plist()?;
            let oldest = plist::string_value(&plist, "LSMinimumSystemVersion")?;
            build.env("MACOSX_DEPLOYMENT_TARGET", oldest);
        }
        Os::Linux => {}
    }
    run(&mut build).with_context(|| {
        format!(
            "could not build Floret (if the target is missing: rustup target add {})",
            target.triple()
        )
    })?;
    Ok(target_dir.join(target.triple()).join("release"))
}

fn info_plist() -> anyhow::Result<String> {
    let path = workspace_root().join("assets/macos/Info.plist");
    std::fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))
}

fn can_run(host: Target, target: Target) -> bool {
    host == target
        || (host == Target::MacosArm64
            && target == Target::MacosX64
            // Needs Rosetta, which is not on every Mac.
            && succeeds(Command::new("arch").args(["-x86_64", "/usr/bin/true"])))
}

/// Copies an app bundle with everything its signature covers.
pub fn copy_bundle(from: &Path, to: &Path) -> anyhow::Result<()> {
    run(Command::new("ditto").arg(from).arg(to))
}

/// Windows' own tar can write zip files. It is named by its full path, because
/// Git's GNU tar, which cannot, is often first on PATH.
fn tar_program() -> PathBuf {
    if cfg!(windows) {
        system32().join("tar.exe")
    } else {
        "tar".into()
    }
}

pub fn system32() -> PathBuf {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    PathBuf::from(windows).join("System32")
}

/// Fails unless the archive holds exactly `items`, under exactly their names.
fn check_listing(listing: &str, items: &[&Item]) -> anyhow::Result<()> {
    let mut packed: Vec<_> = listing
        .lines()
        .map(str::trim_end)
        // Folders, and the bundle's signature, which `codesign` adds.
        .filter(|path| !path.ends_with('/') && !path.contains("/_CodeSignature/"))
        .collect();
    let mut expected: Vec<_> = items.iter().map(|item| item.path).collect();
    packed.sort_unstable();
    expected.sort_unstable();
    if packed != expected {
        bail!("the archive contains {packed:?} instead of {expected:?}");
    }
    Ok(())
}

fn find_inno_setup() -> anyhow::Result<Option<PathBuf>> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(path) = var("ISCC").map(PathBuf::from) {
        // Set on purpose, so do not silently go without an installer.
        if !path.is_file() {
            bail!("ISCC is set to {}, which does not exist", path.display());
        }
        return Ok(Some(path));
    }
    let on_path = var("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default();
    let installed = [
        ("ProgramFiles(x86)", "Inno Setup 6"),
        ("ProgramFiles", "Inno Setup 6"),
        ("LOCALAPPDATA", r"Programs\Inno Setup 6"),
    ]
    .into_iter()
    .filter_map(|(base, dir)| Some(PathBuf::from(var(base)?).join(dir)));
    Ok(on_path
        .into_iter()
        .chain(installed)
        .map(|dir| dir.join("ISCC.exe"))
        .find(|path| path.is_file()))
}

fn prefixed(option: &str, path: &Path) -> OsString {
    let mut argument = OsString::from(option);
    argument.push(path);
    argument
}

/// Fixed modes, whatever the checkout and the umask say.
#[cfg(unix)]
fn set_mode(path: &Path, executable: bool) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = if executable { 0o755 } else { 0o644 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps, reason = "same signature as on Unix")]
fn set_mode(_path: &Path, _executable: bool) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(target: Target) -> Vec<&'static Item> {
        layout::contents(target).iter().collect()
    }

    #[test]
    fn folders_and_the_signature_may_be_listed_too() {
        let mut listing =
            "Floret.app/\nFloret.app/Contents/_CodeSignature/CodeResources\n".to_owned();
        for item in items(Target::MacosArm64) {
            listing.push_str(item.path);
            listing.push('\n');
        }
        check_listing(&listing, &items(Target::MacosArm64)).unwrap();
    }

    #[test]
    fn missing_additional_and_prefixed_names_are_noticed() {
        let all = "floret.exe\r\nfloret-cli.exe\r\nLICENSE.txt\r\nNOTICE.txt\r\n\
                   THIRD-PARTY-LICENSES.txt\r\n";
        let items = items(Target::WindowsX64);
        check_listing(all, &items).unwrap();
        for wrong in [
            all.replace("NOTICE.txt\r\n", ""),
            format!("{all}._floret.exe\r\n"),
            all.replace("floret.exe", "./floret.exe"),
        ] {
            assert!(check_listing(&wrong, &items).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn archives_are_made_of_top_level_names() {
        let top_level = |target| {
            let stage = Stage {
                target,
                work: PathBuf::new(),
                items: items(target),
            };
            stage.top_level()
        };
        assert_eq!(top_level(Target::LinuxX64), ["floret"]);
        assert_eq!(top_level(Target::MacosX64), ["Floret.app"]);
        assert_eq!(top_level(Target::WindowsX64).len(), 5);
    }
}
