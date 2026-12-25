//! `cargo xtask manifest`: writes `latest.json`, which tells installed copies
//! about a release, and signs it.
//!
//! The types are those of `floret-update`, which reads the files again. Only the
//! signing is here: what users run has no code for it.

use std::path::Path;

use anyhow::{Context as _, bail};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use floret_update::manifest::{
    MANIFEST_FILE, Manifest, Package, PublicKey, RELEASE_KEYS, SCHEMA, SIGNATURE_FILE,
};
use ring::signature::Ed25519KeyPair;

use crate::layout::{self, Target};
use crate::{VERSION, step};

/// The private key, as PEM or as the Base64 text in it (Ed25519, PKCS#8).
const KEY_VARIABLE: &str = "FLORET_UPDATE_KEY";

pub fn manifest(dir: &Path) -> anyhow::Result<()> {
    let key = std::env::var(KEY_VARIABLE)
        .with_context(|| format!("{KEY_VARIABLE} must hold the private update key"))?;
    let key = parse_key(&key).with_context(|| format!("{KEY_VARIABLE} cannot be used"))?;
    step(&format!("Writing and signing {MANIFEST_FILE}"));
    let manifest = write(dir, VERSION, &key, RELEASE_KEYS)?;
    for (platform, package) in &manifest.packages {
        println!("{platform}: {} ({} bytes)", package.file, package.size);
    }
    Ok(())
}

/// Describes the packages of `version` in `dir`. A release has all of them, so
/// that nobody is told about a version they cannot get.
fn write(
    dir: &Path,
    version: &str,
    key: &Ed25519KeyPair,
    trusted: &[PublicKey],
) -> anyhow::Result<Manifest> {
    let packages = Target::ALL
        .into_iter()
        .map(|target| {
            let path = dir.join(layout::archive_name(version, target));
            let package = Package::describe(&path)
                .with_context(|| format!("could not read {}", path.display()))?;
            Ok((target.key().to_owned(), package))
        })
        .collect::<anyhow::Result<_>>()?;
    let manifest = Manifest {
        schema: SCHEMA,
        version: version.parse()?,
        packages,
    };
    let bytes = format!("{}\n", serde_json::to_string_pretty(&manifest)?).into_bytes();
    let signature = BASE64_STANDARD.encode(key.sign(&bytes));

    // As installed copies do it. A release signed with a key they do not know
    // could never be installed by any of them.
    let read = Manifest::verified(&bytes, &signature, trusted)
        .context("installed copies would refuse the manifest; is this the right key?")?;
    for target in Target::ALL {
        if read.package(target.key())?.is_none() {
            bail!("the manifest lost the package for {}", target.key());
        }
    }

    let write = |name: &str, contents: &[u8]| {
        let path = dir.join(name);
        std::fs::write(&path, contents)
            .with_context(|| format!("could not write {}", path.display()))
    };
    write(MANIFEST_FILE, &bytes)?;
    write(SIGNATURE_FILE, format!("{signature}\n").as_bytes())?;
    Ok(manifest)
}

/// Errors say nothing about the text, which is a secret.
fn parse_key(text: &str) -> anyhow::Result<Ed25519KeyPair> {
    let base64: String = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("-----"))
        .collect();
    let document = BASE64_STANDARD
        .decode(base64)
        .ok()
        .context("it is neither PEM nor Base64")?;
    // OpenSSL leaves out the public half, which the strict variant insists on.
    // Whether it is the right one shows when the signature is checked.
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(&document)
        .map_err(|error| anyhow::anyhow!("it is no Ed25519 key in PKCS#8: {error}"))
}

#[cfg(test)]
mod tests {
    use ring::signature::KeyPair as _;

    use super::*;

    /// A key as `openssl genpkey -algorithm ed25519` writes it.
    fn pem(seed: u8) -> String {
        // PKCS#8, version 1, id-Ed25519, and the 32 bytes that follow.
        let mut document = vec![
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        document.extend([seed; 32]);
        format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64_STANDARD.encode(document)
        )
    }

    fn public(key: &Ed25519KeyPair) -> PublicKey {
        key.public_key().as_ref().try_into().expect("32 bytes")
    }

    fn release(version: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        for target in Target::ALL {
            let name = layout::archive_name(version, target);
            std::fs::write(dir.path().join(name), target.key()).expect("write");
        }
        dir
    }

    #[test]
    fn installed_copies_accept_what_is_written() {
        let dir = release("1.2.3");
        let key = parse_key(&pem(1)).expect("key");
        write(dir.path(), "1.2.3", &key, &[public(&key)]).expect("written");

        let bytes = std::fs::read(dir.path().join(MANIFEST_FILE)).expect("manifest");
        let signature =
            std::fs::read_to_string(dir.path().join(SIGNATURE_FILE)).expect("signature");
        let manifest = Manifest::verified(&bytes, &signature, &[public(&key)]).expect("signed");
        assert_eq!(manifest.version.to_string(), "1.2.3");
        assert_eq!(manifest.packages.len(), Target::ALL.len());
        let windows = manifest.package("windows-x64").expect("valid");
        let windows = windows.expect("there");
        assert_eq!(windows.file, "floret-1.2.3-windows-x64.zip");
        assert_eq!(windows.size, "windows-x64".len() as u64);
    }

    #[test]
    fn nothing_is_written_that_installed_copies_would_refuse() {
        let dir = release("1.2.3");
        let (right, wrong) = (parse_key(&pem(1)), parse_key(&pem(2)));
        let (right, wrong) = (right.expect("key"), wrong.expect("key"));
        assert!(write(dir.path(), "1.2.3", &wrong, &[public(&right)]).is_err());

        // A package of this version is missing.
        let error = write(dir.path(), "1.2.4", &right, &[public(&right)]).expect_err("missing");
        assert!(format!("{error:#}").contains("floret-1.2.4-windows-x64.zip"));
        assert!(!dir.path().join(MANIFEST_FILE).exists());
        assert!(!dir.path().join(SIGNATURE_FILE).exists());
    }

    #[test]
    fn a_key_is_read_from_pem_and_from_its_base64_text() {
        let pem = pem(1);
        let bare = pem.lines().nth(1).expect("the Base64 text");
        let expected = public(&parse_key(&pem).expect("PEM"));
        assert_eq!(public(&parse_key(bare).expect("Base64")), expected);
        let windows = pem.replace('\n', "\r\n");
        assert_eq!(public(&parse_key(&windows).expect("CRLF")), expected);
    }

    #[test]
    fn a_bad_key_is_refused_without_being_shown() {
        for text in ["", "c2VjcmV0", "not a secret!"] {
            let error = format!("{:#}", parse_key(text).expect_err("refused"));
            assert!(text.is_empty() || !error.contains(text), "{error}");
        }
    }

    #[test]
    fn platforms_are_called_as_the_updater_calls_them() {
        // CI may use a Mac with an Intel processor, for which there is no package.
        if let Ok(host) = Target::host() {
            assert_eq!(host.key(), floret_update::manifest::current_platform());
        }
    }
}
