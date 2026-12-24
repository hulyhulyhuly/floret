//! Asks for the newest release and downloads its package.

use std::fs::File;
use std::io::{Read, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use ring::digest;
use semver::Version;
use ureq::tls::{RootCerts, TlsConfig};

use crate::manifest::{
    MANIFEST_FILE, Manifest, Package, PublicKey, RELEASE_KEYS, SIGNATURE_FILE, current_platform,
    hex,
};
use crate::{REPOSITORY, Result, UpdateError, current_version};

/// Replaces [`REPOSITORY`] as the place to ask for releases, for trying an
/// update before it is published. It has to serve files under the same paths,
/// and they have to be signed with the release key all the same.
pub const SOURCE_ENV: &str = "FLORET_UPDATE_URL";

/// The manifest has a few hundred bytes, its signature 88.
const MAX_SMALL_FILE: u64 = 64 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// A server or network that sends nothing for this long is not coming back.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Where releases come from and whose signature they need.
pub struct Source {
    repository: String,
    keys: Vec<PublicKey>,
    agent: ureq::Agent,
}

/// The newest release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// The package for this platform, if there is one.
    pub package: Option<Package>,
}

/// How far a download is: shared between the thread that runs it and the one
/// that shows it and may cancel it.
#[derive(Debug, Default)]
pub struct Transfer {
    received: AtomicU64,
    cancelled: AtomicBool,
}

impl Transfer {
    /// Bytes downloaded so far.
    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    /// Ends the download with [`UpdateError::Cancelled`] as soon as possible.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(UpdateError::Cancelled);
        }
        Ok(())
    }
}

impl Release {
    pub(crate) fn new(manifest: &Manifest, platform: &str) -> Result<Self> {
        Ok(Self {
            version: manifest.version.clone(),
            package: manifest.package(platform)?.cloned(),
        })
    }

    pub fn is_newer_than_this_copy(&self) -> bool {
        self.version > current_version()
    }
}

impl Source {
    /// The releases of Floret on GitHub, or the place that [`SOURCE_ENV`] names.
    pub fn new() -> Self {
        match std::env::var(SOURCE_ENV) {
            Ok(url) if !url.is_empty() => {
                tracing::warn!(%url, "asking for updates somewhere else");
                Self::at(&url, RELEASE_KEYS, false)
            }
            _ => Self::at(REPOSITORY, RELEASE_KEYS, true),
        }
    }

    pub(crate) fn at(repository: &str, keys: &[PublicKey], https_only: bool) -> Self {
        #[expect(
            deprecated,
            reason = "It has no key exchange that resists quantum computers, but \
                      there is nothing to hide here: anyone may read a release, \
                      and its signature says whether it is real. The successor \
                      needs a C library that takes minutes to build."
        )]
        let provider = rustls::crypto::ring::default_provider();
        // Certificates are checked the way the operating system does it, which
        // knows those of a company's or a virus scanner's proxy.
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(Arc::new(provider))
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(https_only)
            .user_agent(format!("floret/{}", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(STALL_TIMEOUT))
            .timeout_per_read(Some(STALL_TIMEOUT))
            .build()
            .into();
        Self {
            repository: repository.trim_end_matches('/').to_owned(),
            keys: keys.to_vec(),
            agent,
        }
    }

    /// The newest release, be it newer than this copy or not.
    pub fn latest(&self) -> Result<Release> {
        let folder = format!("{}/releases/latest/download", self.repository);
        let manifest = self.small_file(&format!("{folder}/{MANIFEST_FILE}"))?;
        let signature = self.small_file(&format!("{folder}/{SIGNATURE_FILE}"))?;
        let signature = String::from_utf8(signature).map_err(|_| UpdateError::NotSigned)?;
        let manifest = Manifest::verified(&manifest, &signature, &self.keys)?;
        Release::new(&manifest, &current_platform())
    }

    fn small_file(&self, url: &str) -> Result<Vec<u8>> {
        self.get(url)?
            .with_config()
            .limit(MAX_SMALL_FILE)
            .read_to_vec()
            .map_err(|error| failed(url, &error))
    }

    fn get(&self, url: &str) -> Result<ureq::Body> {
        match self.agent.get(url).call() {
            Ok(response) => Ok(response.into_body()),
            Err(ureq::Error::StatusCode(404)) => Err(UpdateError::NoRelease),
            Err(error) => Err(failed(url, &error)),
        }
    }

    /// Downloads the package of `release` into the new file `target`. It is the
    /// released one if this succeeds; otherwise there is no file afterwards.
    pub(crate) fn download(
        &self,
        release: &Release,
        target: &Path,
        transfer: &Transfer,
    ) -> Result<()> {
        let package = release
            .package
            .as_ref()
            .ok_or_else(|| UpdateError::NoPackage(current_platform()))?;
        let url = format!(
            "{}/releases/download/v{}/{}",
            self.repository, release.version, package.file
        );
        let body = self.get(&url)?;
        if body
            .content_length()
            .is_some_and(|length| length != package.size)
        {
            return Err(UpdateError::Damaged);
        }
        // One byte more than expected is enough to notice that there is more.
        let mut reader = body.into_with_config().limit(package.size + 1).reader();
        let result = save(&mut reader, &url, package, target, transfer);
        if result.is_err() {
            // Fails if it could not even be created.
            let _ = std::fs::remove_file(target);
        }
        result
    }
}

impl Default for Source {
    fn default() -> Self {
        Self::new()
    }
}

fn save(
    reader: &mut impl Read,
    url: &str,
    package: &Package,
    target: &Path,
    transfer: &Transfer,
) -> Result<()> {
    let mut file = File::create_new(target).map_err(UpdateError::io("create", target))?;
    let mut digest = digest::Context::new(&digest::SHA256);
    let mut buffer = vec![0; 64 * 1024];
    let mut received = 0;
    loop {
        transfer.check()?;
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return Err(UpdateError::Download {
                    url: url.to_owned(),
                    reason: error.to_string(),
                });
            }
        };
        received += count as u64;
        if received > package.size {
            return Err(UpdateError::Damaged);
        }
        digest.update(&buffer[..count]);
        file.write_all(&buffer[..count])
            .map_err(UpdateError::io("write", target))?;
        transfer.received.store(received, Ordering::Relaxed);
    }
    if received != package.size || hex(digest.finish().as_ref()) != package.sha256 {
        return Err(UpdateError::Damaged);
    }
    file.sync_all().map_err(UpdateError::io("write", target))
}

fn failed(url: &str, error: &ureq::Error) -> UpdateError {
    UpdateError::Download {
        url: url.to_owned(),
        reason: error.to_string(),
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! A web server that knows a few paths.

    use std::collections::HashMap;
    use std::io::{BufRead as _, BufReader};
    use std::net::{TcpListener, TcpStream};

    use super::*;
    use crate::manifest::SCHEMA;
    use crate::manifest::testing::{TestKey, package};

    #[derive(Clone)]
    pub enum Answer {
        File(Vec<u8>),
        /// Says nothing about the length, like a server that streams.
        FileOfUnknownLength(Vec<u8>),
        /// Hangs up before the last byte.
        CutOff(Vec<u8>),
        Redirect(String),
        Status(u16),
    }

    /// Serves `answers` by path until the test ends; everything else is 404.
    pub fn serve(answers: HashMap<String, Answer>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                // A client that hung up on purpose is part of the tests.
                let _ = answer(&stream, &answers);
            }
        });
        format!("http://{address}")
    }

    fn answer(mut stream: &TcpStream, answers: &HashMap<String, Answer>) -> std::io::Result<()> {
        let mut lines = BufReader::new(stream).lines();
        let request = lines.next().transpose()?.unwrap_or_default();
        while lines
            .next()
            .transpose()?
            .is_some_and(|line| !line.is_empty())
        {}
        let path = request.split(' ').nth(1).unwrap_or_default();
        let (status, header, body) = match answers.get(path) {
            Some(Answer::File(body)) => (200, length_of(body), body.clone()),
            Some(Answer::FileOfUnknownLength(body)) => (200, String::new(), body.clone()),
            Some(Answer::CutOff(body)) => (200, length_of(body), body[..body.len() - 1].to_vec()),
            Some(Answer::Redirect(to)) => (302, format!("Location: {to}\r\n"), Vec::new()),
            Some(Answer::Status(status)) => (*status, String::new(), Vec::new()),
            None => (404, String::new(), Vec::new()),
        };
        write!(
            stream,
            "HTTP/1.1 {status} X\r\n{header}Connection: close\r\n\r\n"
        )?;
        stream.write_all(&body)
    }

    fn length_of(body: &[u8]) -> String {
        format!("Content-Length: {}\r\n", body.len())
    }

    /// The paths of a release with `contents` as the package of this platform.
    pub struct Published {
        pub key: TestKey,
        pub manifest: Manifest,
        pub answers: HashMap<String, Answer>,
    }

    impl Published {
        pub fn new(version: &str, contents: &[u8]) -> Self {
            let version = Version::parse(version).expect("version");
            let package = package("floret-package.bin", contents);
            let answers = [(
                format!("/releases/download/v{version}/{}", package.file),
                Answer::File(contents.to_vec()),
            )];
            Self {
                key: TestKey::new(),
                manifest: Manifest {
                    schema: SCHEMA,
                    version,
                    packages: [(current_platform(), package)].into(),
                },
                answers: answers.into(),
            }
        }

        pub fn serve(mut self) -> Source {
            let text = serde_json::to_vec_pretty(&self.manifest).expect("manifest");
            let folder = "/releases/latest/download";
            self.answers
                .entry(format!("{folder}/{SIGNATURE_FILE}"))
                .or_insert(Answer::File(self.key.sign(&text).into_bytes()));
            self.answers
                .entry(format!("{folder}/{MANIFEST_FILE}"))
                .or_insert(Answer::File(text));
            Source::at(&serve(self.answers), &[self.key.public()], false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{Answer, Published, serve};
    use super::*;

    const MANIFEST_PATH: &str = "/releases/latest/download/latest.json";
    const PACKAGE_PATH: &str = "/releases/download/v9.0.0/floret-package.bin";

    fn downloaded(source: &Source, transfer: &Transfer) -> Result<Vec<u8>> {
        let folder = tempfile::tempdir().expect("temp dir");
        let target = folder.path().join("package");
        let release = source.latest().expect("release");
        let result = source.download(&release, &target, transfer);
        assert_eq!(target.exists(), result.is_ok(), "no half files");
        result.map(|()| std::fs::read(&target).expect("read"))
    }

    #[test]
    fn a_newer_release_is_found_and_downloaded() {
        let contents = vec![7; 200_000];
        let source = Published::new("9.0.0", &contents).serve();
        let release = source.latest().expect("release");
        assert_eq!(release.version, Version::new(9, 0, 0));
        assert!(release.is_newer_than_this_copy());
        assert_eq!(release.package.as_ref().expect("package").size, 200_000);

        let transfer = Transfer::default();
        assert_eq!(downloaded(&source, &transfer).expect("package"), contents);
        assert_eq!(transfer.received(), 200_000);
    }

    #[test]
    fn redirects_are_followed() {
        // GitHub answers with the address of its storage.
        let mut published = Published::new("9.0.0", b"contents");
        let real = published
            .answers
            .remove(PACKAGE_PATH)
            .expect("package is served");
        published.answers.insert(
            PACKAGE_PATH.to_owned(),
            Answer::Redirect("/storage/1".to_owned()),
        );
        published.answers.insert("/storage/1".to_owned(), real);
        let source = published.serve();
        let contents = downloaded(&source, &Transfer::default()).expect("package");
        assert_eq!(contents, b"contents");
    }

    #[test]
    fn this_version_and_older_ones_are_not_newer() {
        let version = current_version();
        for (version, is_newer) in [
            (version.to_string(), false),
            ("0.0.1".to_owned(), false),
            (format!("{version}-rc.1"), false),
            (format!("{}.0.0", version.major + 1), true),
        ] {
            let release = Published::new(&version, b"x").serve().latest();
            assert_eq!(
                release.expect("release").is_newer_than_this_copy(),
                is_newer,
                "{version}"
            );
        }
    }

    #[test]
    fn a_missing_or_unreachable_release_is_an_error_of_its_own() {
        let empty = Source::at(&serve([].into()), &[], false);
        assert!(matches!(empty.latest(), Err(UpdateError::NoRelease)));

        let mut published = Published::new("9.0.0", b"x");
        published
            .answers
            .insert(MANIFEST_PATH.to_owned(), Answer::Status(503));
        assert!(matches!(
            published.serve().latest(),
            Err(UpdateError::Download { .. })
        ));

        // Nobody listens on a port that was just given back.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("address")
            .port();
        let gone = Source::at(&format!("http://127.0.0.1:{port}"), &[], false);
        assert!(matches!(gone.latest(), Err(UpdateError::Download { .. })));
    }

    #[test]
    fn a_manifest_signed_by_somebody_else_is_refused() {
        let mut published = Published::new("9.0.0", b"x");
        published.answers.insert(
            MANIFEST_PATH.to_owned(),
            Answer::File(br#"{"schema": 1, "version": "9.0.1", "packages": {}}"#.to_vec()),
        );
        assert!(matches!(
            published.serve().latest(),
            Err(UpdateError::NotSigned)
        ));
    }

    #[test]
    fn a_huge_manifest_is_not_read_to_the_end() {
        let mut published = Published::new("9.0.0", b"x");
        published.answers.insert(
            MANIFEST_PATH.to_owned(),
            Answer::FileOfUnknownLength(vec![b' '; 70_000]),
        );
        assert!(matches!(
            published.serve().latest(),
            Err(UpdateError::Download { .. })
        ));
    }

    #[test]
    fn a_package_that_is_not_the_released_one_is_refused() {
        for answer in [
            Answer::File(b"evil bytes".to_vec()),
            Answer::File(b"longer than the good ones".to_vec()),
            Answer::File(b"short".to_vec()),
            Answer::FileOfUnknownLength(b"longer than the good ones".to_vec()),
            Answer::FileOfUnknownLength(b"short".to_vec()),
        ] {
            let mut published = Published::new("9.0.0", b"good bytes");
            published.answers.insert(PACKAGE_PATH.to_owned(), answer);
            assert!(matches!(
                downloaded(&published.serve(), &Transfer::default()),
                Err(UpdateError::Damaged)
            ));
        }
    }

    #[test]
    fn a_broken_connection_is_no_package() {
        let mut published = Published::new("9.0.0", b"good bytes");
        published.answers.insert(
            PACKAGE_PATH.to_owned(),
            Answer::CutOff(b"good bytes".to_vec()),
        );
        assert!(matches!(
            downloaded(&published.serve(), &Transfer::default()),
            Err(UpdateError::Download { .. })
        ));
    }

    #[test]
    fn a_download_can_be_cancelled() {
        let source = Published::new("9.0.0", b"good bytes").serve();
        let transfer = Transfer::default();
        transfer.cancel();
        assert!(matches!(
            downloaded(&source, &transfer),
            Err(UpdateError::Cancelled)
        ));
    }

    #[test]
    fn a_release_without_a_package_for_this_platform_is_still_found() {
        let mut published = Published::new("9.0.0", b"x");
        published.manifest.packages.clear();
        let source = published.serve();
        let release = source.latest().expect("release");
        assert!(release.is_newer_than_this_copy());
        assert_eq!(release.package, None);
        assert!(matches!(
            downloaded(&source, &Transfer::default()),
            Err(UpdateError::NoPackage(_))
        ));
    }

    #[test]
    fn the_real_source_insists_on_encryption() {
        let source = Source::at("http://127.0.0.1:9", RELEASE_KEYS, true);
        let Err(UpdateError::Download { reason, .. }) = source.latest() else {
            panic!("plain HTTP was accepted");
        };
        assert!(reason.contains("https"), "{reason}");
    }
}
