//! What a release offers: `latest.json` and its signature.
//!
//! `cargo xtask manifest` writes both files with these types, so the program
//! that makes a release and the ones that read it cannot drift apart.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::path::Path;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use ring::digest;
use ring::signature::{ED25519, UnparsedPublicKey};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::{Result, UpdateError};

/// Name of the manifest among the files of a release.
pub const MANIFEST_FILE: &str = "latest.json";
/// Name of the file with the Base64 text of the manifest's signature.
pub const SIGNATURE_FILE: &str = "latest.json.sig";

/// The layout of the manifest that this version understands. A release that
/// needs another one counts this up; older versions then ask the user to
/// download it by hand.
pub const SCHEMA: u32 = 1;

/// Far more than Floret needs, but not enough to fill somebody's disk.
pub const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;

/// The public half of an Ed25519 key.
pub type PublicKey = [u8; 32];

/// The keys whose signature makes a manifest trustworthy. `docs/RELEASING.md`
/// says where the private halves are and how to change to a new key.
pub const RELEASE_KEYS: &[PublicKey] = &[[
    0x1a, 0x29, 0x89, 0x6a, 0xcc, 0x2f, 0x1b, 0xe6, 0xdc, 0xf7, 0x97, 0xf9, 0x3e, 0xba, 0x77, 0x31,
    0xed, 0x0f, 0x03, 0x52, 0x06, 0x7c, 0xc7, 0xd3, 0xe5, 0x05, 0xca, 0x63, 0xf6, 0x5b, 0x5b, 0xf1,
]];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub version: Version,
    /// By platform; see [`current_platform`].
    pub packages: BTreeMap<String, Package>,
}

/// The file that brings one platform to the version of the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    /// Name of the file among those of the release.
    pub file: String,
    pub size: u64,
    /// 64 lowercase hexadecimal digits.
    pub sha256: String,
}

impl Manifest {
    /// The manifest in `bytes`, provided that one of `keys` signed exactly
    /// these bytes. `signature` is the text of [`SIGNATURE_FILE`].
    pub fn verified(bytes: &[u8], signature: &str, keys: &[PublicKey]) -> Result<Self> {
        let signature = BASE64_STANDARD
            .decode(signature.trim())
            .map_err(|_| UpdateError::NotSigned)?;
        let is_signed = keys.iter().any(|key| {
            UnparsedPublicKey::new(&ED25519, key)
                .verify(bytes, &signature)
                .is_ok()
        });
        if !is_signed {
            return Err(UpdateError::NotSigned);
        }
        Self::parse(bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        /// The one part that every future manifest keeps.
        #[derive(Deserialize)]
        struct Header {
            schema: u32,
        }
        let unusable = |error: serde_json::Error| UpdateError::BadManifest(error.to_string());
        let header: Header = serde_json::from_slice(bytes).map_err(unusable)?;
        if header.schema != SCHEMA {
            return Err(UpdateError::TooOld);
        }
        serde_json::from_slice(bytes).map_err(unusable)
    }

    /// The package for `platform`, if the release has one. Only this one is
    /// checked: an entry for another platform is none of our business.
    pub fn package(&self, platform: &str) -> Result<Option<&Package>> {
        let Some(package) = self.packages.get(platform) else {
            return Ok(None);
        };
        package.check()?;
        Ok(Some(package))
    }
}

impl Package {
    /// Describes the file at `path`, for the manifest of a new release.
    pub fn describe(path: &Path) -> io::Result<Self> {
        let name = path.file_name().and_then(OsStr::to_str);
        let name = name.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "it has no usable file name")
        })?;
        Ok(Self::of(name, &std::fs::read(path)?))
    }

    pub(crate) fn of(file: &str, contents: &[u8]) -> Self {
        Self {
            file: file.to_owned(),
            size: contents.len() as u64,
            sha256: hex(digest::digest(&digest::SHA256, contents).as_ref()),
        }
    }

    /// Whether the file name is safe in a URL and as a file name everywhere,
    /// and the rest makes sense.
    pub fn check(&self) -> Result<()> {
        let is_plain_name = !self.file.is_empty()
            && self.file.len() <= 128
            && !self.file.starts_with('.')
            && self
                .file
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
        let is_digest = self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        let problem = if !is_plain_name {
            "file name"
        } else if self.size == 0 || self.size > MAX_PACKAGE_BYTES {
            "size"
        } else if !is_digest {
            "checksum"
        } else {
            return Ok(());
        };
        Err(UpdateError::BadManifest(format!(
            "bad {problem} of {:?}",
            self.file
        )))
    }
}

/// How the packages for this platform are called, e.g. `windows-x64`.
pub fn current_platform() -> String {
    let os = std::env::consts::OS;
    match std::env::consts::ARCH {
        "x86_64" => format!("{os}-x64"),
        "aarch64" => format!("{os}-arm64"),
        other => format!("{os}-{other}"),
    }
}

/// `bytes` as lowercase hexadecimal digits, as checksums are written.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            write!(text, "{byte:02x}").expect("writing to a string never fails");
            text
        })
}

#[cfg(test)]
pub(crate) mod testing {
    //! A release key for tests; the real one is never on a developer's disk.

    use ring::signature::{Ed25519KeyPair, KeyPair as _};

    use super::*;

    pub struct TestKey(Ed25519KeyPair);

    impl TestKey {
        pub fn new() -> Self {
            let random = ring::rand::SystemRandom::new();
            let document = Ed25519KeyPair::generate_pkcs8(&random).expect("key");
            Self(Ed25519KeyPair::from_pkcs8(document.as_ref()).expect("key"))
        }

        pub fn public(&self) -> PublicKey {
            self.0
                .public_key()
                .as_ref()
                .try_into()
                .expect("Ed25519 keys have 32 bytes")
        }

        pub fn sign(&self, bytes: &[u8]) -> String {
            BASE64_STANDARD.encode(self.0.sign(bytes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::TestKey;
    use super::*;

    const MANIFEST: &str = r#"{
        "schema": 1,
        "version": "1.2.3",
        "notes": "a field of the future",
        "packages": {
            "windows-x64": {
                "file": "floret-1.2.3-windows-x64.zip",
                "size": 12,
                "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
            }
        }
    }"#;

    #[test]
    fn a_signed_manifest_is_read() {
        let key = TestKey::new();
        // The file ends with a line break, as text files do.
        let signature = format!("{}\n", key.sign(MANIFEST.as_bytes()));
        let keys = [TestKey::new().public(), key.public()];
        let manifest =
            Manifest::verified(MANIFEST.as_bytes(), &signature, &keys).expect("verified");
        assert_eq!(manifest.version, Version::new(1, 2, 3));
        let package = manifest.package("windows-x64").expect("usable");
        assert_eq!(package.expect("package").size, 12);
        assert_eq!(manifest.package("linux-x64").expect("usable"), None);
    }

    #[test]
    fn anything_but_the_signed_bytes_is_refused() {
        let key = TestKey::new();
        let signature = key.sign(MANIFEST.as_bytes());
        let is_refused = |bytes: &str, signature: &str, keys: &[PublicKey]| {
            matches!(
                Manifest::verified(bytes.as_bytes(), signature, keys),
                Err(UpdateError::NotSigned)
            )
        };
        let keys = [key.public()];
        let changed = MANIFEST.replace("1.2.3", "1.2.4");
        assert!(is_refused(&changed, &signature, &keys));
        assert!(is_refused(MANIFEST, &signature, &[TestKey::new().public()]));
        assert!(is_refused(MANIFEST, &signature, &[]));
        assert!(is_refused(MANIFEST, "", &keys));
        assert!(is_refused(MANIFEST, "not Base64!", &keys));
        assert!(is_refused(
            MANIFEST,
            &TestKey::new().sign(MANIFEST.as_bytes()),
            &keys
        ));
        assert!(!is_refused(MANIFEST, &signature, &keys));
    }

    #[test]
    fn a_manifest_of_the_future_is_told_apart_from_a_broken_one() {
        let key = TestKey::new();
        let read = |text: &str| {
            Manifest::verified(text.as_bytes(), &key.sign(text.as_bytes()), &[key.public()])
        };
        assert!(matches!(
            read(r#"{"schema": 2, "releases": []}"#),
            Err(UpdateError::TooOld)
        ));
        for broken in ["", "{}", r#"{"schema": 1}"#, "[1]"] {
            assert!(
                matches!(read(broken), Err(UpdateError::BadManifest(_))),
                "{broken}"
            );
        }
    }

    #[test]
    fn only_sensible_packages_are_accepted() {
        let good = Package::of("floret-1.0.0-linux-x64.tar.gz", b"contents");
        assert!(good.check().is_ok());
        let with = |change: fn(&mut Package)| {
            let mut package = good.clone();
            change(&mut package);
            package.check().is_err()
        };
        assert!(with(|package| package.file.clear()));
        assert!(with(|package| package.file = "../floret".to_owned()));
        assert!(with(|package| package.file = r"a\b".to_owned()));
        assert!(with(|package| package.file = "C:floret".to_owned()));
        assert!(with(|package| package.file = "..".to_owned()));
        assert!(with(|package| package.file = "a?b=c".to_owned()));
        assert!(with(|package| package.file = "a".repeat(129)));
        assert!(with(|package| package.size = 0));
        assert!(with(|package| package.size = MAX_PACKAGE_BYTES + 1));
        assert!(with(|package| package.sha256.clear()));
        assert!(with(|package| package.sha256 = "g".repeat(64)));
        assert!(with(
            |package| package.sha256 = package.sha256.to_uppercase()
        ));
    }

    #[test]
    fn a_file_is_described_by_its_name_size_and_checksum() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("floret-1.0.0-linux-x64.tar.gz");
        std::fs::write(&path, "contents").expect("write");
        let package = Package::describe(&path).expect("described");
        assert_eq!(package.file, "floret-1.0.0-linux-x64.tar.gz");
        assert_eq!(package.size, 8);
        assert_eq!(
            package.sha256,
            "d1b2a59fbea7e20077af9f91b27e95e865061b270be03ff539ab3b73587882e8"
        );
        assert!(package.check().is_ok());
        assert!(Package::describe(&folder.path().join("missing")).is_err());
    }

    #[test]
    fn an_odd_package_only_matters_on_its_own_platform() {
        let odd = Package {
            file: "a/b".to_owned(),
            ..Package::of("floret.zip", b"x")
        };
        let manifest = Manifest {
            schema: SCHEMA,
            version: Version::new(1, 0, 0),
            packages: [
                ("amiga-68k".to_owned(), odd),
                ("linux-x64".to_owned(), Package::of("floret.tar.gz", b"x")),
            ]
            .into(),
        };
        assert!(matches!(manifest.package("linux-x64"), Ok(Some(_))));
        assert!(manifest.package("amiga-68k").is_err());
    }

    #[test]
    fn this_platform_is_one_that_releases_have() {
        let platform = current_platform();
        assert!(
            ["windows-x64", "macos-arm64", "linux-x64"].contains(&platform.as_str())
                // Without a package, but people build Floret there, and CI may run there.
                || ["macos-x64", "linux-arm64"].contains(&platform.as_str()),
            "{platform}"
        );
    }

    #[test]
    fn hexadecimal_digits_are_lowercase_and_padded() {
        assert_eq!(hex(&[0x00, 0x0a, 0xff]), "000aff");
        assert_eq!(hex(&[]), "");
    }
}
