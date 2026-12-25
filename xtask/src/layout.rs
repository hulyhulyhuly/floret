//! What the packages are called and what is in them.
//!
//! The app's updater and the release workflow rely on these names.

use anyhow::{Context as _, bail};

/// A platform that Floret is released for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    WindowsX64,
    MacosArm64,
    LinuxX64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Macos,
    Linux,
}

impl Os {
    /// The one this runs on. Unlike [`Target::host`], it does not depend on the
    /// processor: a Mac with an Intel processor can build the package for Apple silicon.
    pub fn host() -> anyhow::Result<Self> {
        Ok(match std::env::consts::OS {
            "windows" => Self::Windows,
            "macos" => Self::Macos,
            "linux" => Self::Linux,
            os => bail!("there is no Floret package for {os}"),
        })
    }
}

impl Target {
    pub const ALL: [Self; 3] = [Self::WindowsX64, Self::MacosArm64, Self::LinuxX64];

    /// The machine this runs on, if Floret is released for it.
    pub fn host() -> anyhow::Result<Self> {
        let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
        Ok(match (os, arch) {
            ("windows", "x86_64") => Self::WindowsX64,
            ("macos", "aarch64") => Self::MacosArm64,
            ("linux", "x86_64") => Self::LinuxX64,
            _ => bail!("there is no Floret package for {os} on {arch}"),
        })
    }

    pub fn from_triple(triple: &str) -> anyhow::Result<Self> {
        Self::ALL
            .into_iter()
            .find(|target| target.triple() == triple)
            .with_context(|| {
                format!(
                    "unknown target {triple}; known are {}",
                    Self::ALL.map(Self::triple).join(", ")
                )
            })
    }

    pub const fn triple(self) -> &'static str {
        match self {
            Self::WindowsX64 => "x86_64-pc-windows-msvc",
            Self::MacosArm64 => "aarch64-apple-darwin",
            Self::LinuxX64 => "x86_64-unknown-linux-gnu",
        }
    }

    /// As in the asset names and the update manifest.
    pub const fn key(self) -> &'static str {
        match self {
            Self::WindowsX64 => "windows-x64",
            Self::MacosArm64 => "macos-arm64",
            Self::LinuxX64 => "linux-x64",
        }
    }

    pub const fn os(self) -> Os {
        match self {
            Self::WindowsX64 => Os::Windows,
            Self::MacosArm64 => Os::Macos,
            Self::LinuxX64 => Os::Linux,
        }
    }
}

/// File names of the release assets, without the folder.
pub fn asset(version: &str, target: Target, suffix: &str) -> String {
    format!("floret-{version}-{}{suffix}", target.key())
}

/// The archive that the updater downloads.
pub fn archive_name(version: &str, target: Target) -> String {
    let suffix = match target.os() {
        Os::Windows => ".zip",
        Os::Macos => ".app.tar.gz",
        Os::Linux => ".tar.gz",
    };
    asset(version, target, suffix)
}

/// The installer's name without `.exe`, which Inno Setup adds.
pub fn installer_stem(version: &str) -> String {
    asset(version, Target::WindowsX64, "-setup")
}

pub fn disk_image_name(version: &str, target: Target) -> String {
    asset(version, target, ".dmg")
}

/// Where a packaged file comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A program from the build folder, including `.exe` on Windows.
    Program(&'static str),
    /// A file of the repository.
    Repo(&'static str),
    /// `assets/macos/Info.plist` with the current version.
    InfoPlist,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Item {
    pub source: Source,
    /// Path in the archive, with forward slashes.
    pub path: &'static str,
}

impl Item {
    pub fn is_executable(&self) -> bool {
        matches!(self.source, Source::Program(_)) || self.path.ends_with(".sh")
    }
}

pub const THIRD_PARTY_LICENSES: &str = "THIRD-PARTY-LICENSES.txt";

/// Everything in the archive of `target`.
pub const fn contents(target: Target) -> &'static [Item] {
    const fn item(source: Source, path: &'static str) -> Item {
        Item { source, path }
    }
    use Source::{InfoPlist, Program, Repo};

    match target.os() {
        Os::Windows => {
            const {
                &[
                    item(Program("floret.exe"), "floret.exe"),
                    item(Program("floret-cli.exe"), "floret-cli.exe"),
                    item(Repo("LICENSE"), "LICENSE.txt"),
                    item(Repo("NOTICE"), "NOTICE.txt"),
                    item(Repo(THIRD_PARTY_LICENSES), THIRD_PARTY_LICENSES),
                ]
            }
        }
        Os::Macos => {
            const {
                &[
                    item(InfoPlist, "Floret.app/Contents/Info.plist"),
                    item(Program("floret"), "Floret.app/Contents/MacOS/floret"),
                    item(
                        Program("floret-cli"),
                        "Floret.app/Contents/MacOS/floret-cli",
                    ),
                    item(
                        Repo("assets/icons/floret.icns"),
                        "Floret.app/Contents/Resources/floret.icns",
                    ),
                    item(Repo("LICENSE"), "Floret.app/Contents/Resources/LICENSE"),
                    item(Repo("NOTICE"), "Floret.app/Contents/Resources/NOTICE"),
                    item(
                        Repo(THIRD_PARTY_LICENSES),
                        "Floret.app/Contents/Resources/THIRD-PARTY-LICENSES.txt",
                    ),
                ]
            }
        }
        Os::Linux => {
            const {
                &[
                    item(Program("floret"), "floret/bin/floret"),
                    item(Program("floret-cli"), "floret/bin/floret-cli"),
                    item(
                        Repo("assets/linux/dev.floret.Floret.desktop"),
                        "floret/share/applications/dev.floret.Floret.desktop",
                    ),
                    item(
                        Repo("assets/icons/floret-512.png"),
                        "floret/share/icons/hicolor/512x512/apps/dev.floret.Floret.png",
                    ),
                    item(Repo("LICENSE"), "floret/share/doc/floret/LICENSE"),
                    item(Repo("NOTICE"), "floret/share/doc/floret/NOTICE"),
                    item(
                        Repo(THIRD_PARTY_LICENSES),
                        "floret/share/doc/floret/THIRD-PARTY-LICENSES.txt",
                    ),
                    item(Repo("packaging/linux/install.sh"), "floret/install.sh"),
                ]
            }
        }
    }
}

/// Paths in the archive of the two programs: Floret and its command line tool.
pub const fn programs(target: Target) -> [&'static str; 2] {
    match target.os() {
        Os::Windows => ["floret.exe", "floret-cli.exe"],
        Os::Macos => [
            "Floret.app/Contents/MacOS/floret",
            "Floret.app/Contents/MacOS/floret-cli",
        ],
        Os::Linux => ["floret/bin/floret", "floret/bin/floret-cli"],
    }
}

/// `1.2.3-rc.1` as the parts `[1, 2, 3]`: Windows' version resources and
/// macOS' `CFBundleVersion` take nothing but numbers.
pub fn numeric_version(version: &str) -> anyhow::Result<[u16; 3]> {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let parts = core
        .split('.')
        .map(str::parse)
        .collect::<Result<Vec<u16>, _>>()
        .ok()
        .and_then(|parts| parts.try_into().ok());
    parts.with_context(|| format!("not a version: {version}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(target: Target) -> Vec<&'static str> {
        contents(target).iter().map(|item| item.path).collect()
    }

    #[test]
    fn assets_are_named_as_the_updater_expects() {
        let archives = Target::ALL.map(|target| archive_name("1.0.1", target));
        assert_eq!(
            archives,
            [
                "floret-1.0.1-windows-x64.zip",
                "floret-1.0.1-macos-arm64.app.tar.gz",
                "floret-1.0.1-linux-x64.tar.gz",
            ]
        );
        assert_eq!(installer_stem("1.0.1"), "floret-1.0.1-windows-x64-setup");
        assert_eq!(
            disk_image_name("1.0.1", Target::MacosArm64),
            "floret-1.0.1-macos-arm64.dmg"
        );
    }

    #[test]
    fn windows_files_are_at_the_root() {
        assert_eq!(
            paths(Target::WindowsX64),
            [
                "floret.exe",
                "floret-cli.exe",
                "LICENSE.txt",
                "NOTICE.txt",
                "THIRD-PARTY-LICENSES.txt",
            ]
        );
    }

    #[test]
    fn unix_archives_have_one_top_folder() {
        for (target, top) in [
            (Target::MacosArm64, "Floret.app/"),
            (Target::LinuxX64, "floret/"),
        ] {
            assert!(paths(target).iter().all(|path| path.starts_with(top)));
        }
    }

    #[test]
    fn both_programs_are_packaged_and_executable() {
        for target in Target::ALL {
            for program in programs(target) {
                let item = contents(target)
                    .iter()
                    .find(|item| item.path == program)
                    .expect("in the package");
                assert!(item.is_executable());
            }
        }
    }

    #[test]
    fn packaged_repository_files_exist() {
        for item in Target::ALL.into_iter().flat_map(contents) {
            if let Source::Repo(path) = item.source {
                assert!(crate::workspace_root().join(path).is_file(), "{path}");
            }
        }
    }

    #[test]
    fn triples_are_recognized() {
        for target in Target::ALL {
            assert_eq!(Target::from_triple(target.triple()).unwrap(), target);
        }
        assert!(Target::from_triple("windows-x64").is_err());
    }

    #[test]
    fn versions_are_reduced_to_numbers() {
        assert_eq!(numeric_version("1.2.3").unwrap(), [1, 2, 3]);
        assert_eq!(numeric_version("1.2.3-rc.1").unwrap(), [1, 2, 3]);
        assert_eq!(numeric_version("1.2.3+5.1").unwrap(), [1, 2, 3]);
        for wrong in ["", "1.2", "1.2.3.4", "1.x.3", "1.2.70000"] {
            assert!(numeric_version(wrong).is_err(), "{wrong:?}");
        }
    }
}
