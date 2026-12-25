//! Updates Floret from its signed GitHub releases.
//!
//! GUI-free. Downloading and replacing files block, so callers do that on a
//! background thread. An update takes these steps:
//!
//! 1. [`Source::latest`] downloads the small manifest of the newest release and
//!    checks its signature against the keys built into this copy.
//! 2. [`Installation::prepare`] downloads the package for this platform, checks
//!    it against the manifest, unpacks it next to the installed copy and tries
//!    whether the new version starts on this computer.
//! 3. [`PreparedUpdate::install`] swaps the files, or puts the old ones back if
//!    that fails halfway.
//! 4. [`Installation::start`] starts the new version, which calls
//!    [`Installation::finish_updates`].
//!
//! The signature is what protects the user. Whoever can change what the server
//! sends, but does not have the release key, cannot make Floret install
//! anything of theirs; and because only newer versions are ever offered, they
//! cannot take it back to an older one either.

mod install;
pub mod manifest;
mod source;

use std::path::{Path, PathBuf};

pub use semver::Version;

pub use install::{Installation, NotReplaceable, PreparedUpdate, work_folders};
pub use source::{Release, Source, Transfer};

/// Where Floret is developed and released.
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("no release has been published yet")]
    NoRelease,

    #[error("could not download {url}: {reason}")]
    Download { url: String, reason: String },

    #[error("the release information is not signed with Floret's release key")]
    NotSigned,

    #[error("the release information cannot be used: {0}")]
    BadManifest(String),

    #[error("this version is too old to install the new one by itself")]
    TooOld,

    #[error("the release has no package for {0}")]
    NoPackage(String),

    #[error("the downloaded package is not the released one")]
    Damaged,

    #[error("the update was cancelled")]
    Cancelled,

    #[error("this copy cannot replace itself: {0}")]
    NotReplaceable(#[from] NotReplaceable),

    #[error("the new version does not start on this computer: {0}")]
    DoesNotStart(String),

    /// After it was installed.
    #[error("the new version is installed, but has to be started by hand: {0}")]
    NotStarted(String),

    /// The installation is incomplete. Only this error needs the user to act.
    #[error("{cause}; the old files could not be put back and are in {}", old_files.display())]
    HalfInstalled {
        cause: Box<UpdateError>,
        old_files: PathBuf,
    },

    #[error("could not {action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
}

pub type Result<T, E = UpdateError> = std::result::Result<T, E>;

impl UpdateError {
    /// For `map_err`: what was being done to which file.
    fn io(action: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.to_path_buf();
        move |source| Self::Io {
            action,
            path,
            source,
        }
    }
}

/// The version of this copy.
pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo only accepts semantic versions")
}

/// The page of a release for people: what is new, and downloads for those who
/// install it by hand. Without a version, that of the newest one.
pub fn release_page(version: Option<&Version>) -> String {
    match version {
        Some(version) => format!("{REPOSITORY}/releases/tag/v{version}"),
        None => format!("{REPOSITORY}/releases/latest"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_pages_point_at_the_repository() {
        assert_eq!(
            release_page(None),
            "https://github.com/hulyhulyhuly/floret/releases/latest"
        );
        assert_eq!(
            release_page(Some(&Version::new(1, 2, 3))),
            "https://github.com/hulyhulyhuly/floret/releases/tag/v1.2.3"
        );
    }
}
