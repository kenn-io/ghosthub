//! Public channel update checking, SHA-256 verified downloads, and Windows MSI launch.

use std::cmp::Ordering;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Duration;

use http::header::{LOCATION, USER_AGENT};
use http::{StatusCode, Uri};
use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use model::{BuildInfo, UpdateChannel};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

/// Public preview (unstable) release index.
pub const DEFAULT_UNSTABLE_INDEX_URL: &str =
    "https://dl.kenn.sh/channels/unstable/install-index-v1";
/// Public stable release index.
pub const DEFAULT_STABLE_INDEX_URL: &str = "https://dl.kenn.sh/channels/stable/install-index-v1";

const INDEX_HEADER: &str = "kenn-installer-index-v1";
const METADATA_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_mins(5);
const MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

static RUSTLS_PROVIDER: Once = Once::new();

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateError {
    message: String,
}

impl UpdateError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UpdateError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallIndex {
    pub channel: String,
    pub generation: u64,
    pub version: String,
    pub manifest_url: String,
    pub manifest_sha256: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdatePackageFormat {
    Msi,
    Zip,
    TarGz,
}

impl UpdatePackageFormat {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Msi => "msi",
            Self::Zip => "zip",
            Self::TarGz => "tar.gz",
        }
    }

    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Msi => ".msi",
            Self::Zip => ".zip",
            Self::TarGz => ".tar.gz",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "msi" => Some(Self::Msi),
            "zip" => Some(Self::Zip),
            "tar.gz" => Some(Self::TarGz),
            _ => None,
        }
    }
}

/// Whether the running Windows executable came from the per-user MSI installer
/// or a portable ZIP extraction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowsInstallKind {
    InstalledMsi,
    PortableZip,
}

impl WindowsInstallKind {
    #[must_use]
    pub fn current() -> Self {
        let exe = std::env::current_exe().ok();
        let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        Self::detect_from_paths(exe.as_deref(), local_app_data.as_deref())
    }

    #[must_use]
    pub fn detect_from_paths(exe_path: Option<&Path>, local_app_data: Option<&Path>) -> Self {
        let (Some(exe), Some(local_root)) = (exe_path, local_app_data) else {
            return Self::PortableZip;
        };
        let normalized_exe = normalize_windows_path(exe);
        let msi_root = normalize_windows_path(&local_root.join("Programs").join("Ghosthub"));
        let prefix = format!("{msi_root}/");
        if normalized_exe.starts_with(&prefix) {
            Self::InstalledMsi
        } else {
            Self::PortableZip
        }
    }
}

fn normalize_windows_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let stripped = raw.strip_prefix("//?/").unwrap_or(&raw);
    stripped.trim_end_matches('/').to_ascii_lowercase()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdatePackage {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub format: UpdatePackageFormat,
    pub size: u64,
    pub sha256: String,
    pub url: String,
    pub channel: String,
    pub generation: u64,
}

impl UpdatePackage {
    #[must_use]
    pub const fn supports_msi_install(&self) -> bool {
        matches!(self.format, UpdatePackageFormat::Msi) && cfg!(windows)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateCheckResult {
    UpToDate {
        channel: String,
        latest: UpdatePackage,
    },
    NoPackageForPlatform {
        channel: String,
    },
    Available(UpdatePackage),
}

#[derive(Debug, Deserialize)]
struct ManifestDocument {
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    packages: Vec<ManifestPackage>,
}

#[derive(Debug, Deserialize)]
struct ManifestPackage {
    component: String,
    version: String,
    os: String,
    arch: String,
    format: String,
    size: u64,
    sha256: String,
    url: String,
}

#[must_use]
pub fn index_url_for(build: &BuildInfo) -> &str {
    if let Some(override_url) = build.update_index_url() {
        return override_url;
    }
    match build.channel() {
        UpdateChannel::Stable => DEFAULT_STABLE_INDEX_URL,
        UpdateChannel::Preview | UpdateChannel::Development => DEFAULT_UNSTABLE_INDEX_URL,
    }
}

fn expected_channel_for(build: &BuildInfo) -> &'static str {
    match build.channel() {
        UpdateChannel::Stable => "stable",
        UpdateChannel::Preview | UpdateChannel::Development => "unstable",
    }
}

fn is_valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Parse one `kenn-installer-index-v1` document.
///
/// # Errors
///
/// Returns an error if the header, fields, generation number, or manifest digest
/// are missing or malformed.
pub fn parse_install_index(bytes: &[u8]) -> Result<InstallIndex, UpdateError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| UpdateError::new("Update index is not valid UTF-8"))?;
    let mut lines = text.lines();
    let header = lines
        .next()
        .map(str::trim)
        .ok_or_else(|| UpdateError::new("Update index is empty"))?;
    if header != INDEX_HEADER {
        return Err(UpdateError::new(format!(
            "Unsupported update index header: {header}"
        )));
    }

    let mut channel = None;
    let mut generation = None;
    let mut version = None;
    let mut manifest_url = None;
    let mut manifest_sha256 = None;

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('\t') else {
            continue;
        };
        let value = value.trim();
        match key {
            "channel" => channel = Some(value.to_owned()),
            "generation" => {
                generation = Some(value.parse::<u64>().map_err(|_| {
                    UpdateError::new(format!("Invalid update index generation: {value}"))
                })?);
            }
            "version" => version = Some(value.to_owned()),
            "manifest_url" => manifest_url = Some(value.to_owned()),
            "manifest_sha256" => manifest_sha256 = Some(value.to_owned()),
            _ => {}
        }
    }

    let channel = channel
        .filter(|value| !value.is_empty())
        .ok_or_else(|| UpdateError::new("Update index is missing channel"))?;
    let generation =
        generation.ok_or_else(|| UpdateError::new("Update index is missing generation"))?;
    let version = version.unwrap_or_default();
    let manifest_url = manifest_url
        .filter(|value| !value.is_empty())
        .ok_or_else(|| UpdateError::new("Update index is missing manifest_url"))?;
    let manifest_sha256 = manifest_sha256
        .filter(|value| is_valid_sha256(value))
        .ok_or_else(|| UpdateError::new("Update index has a missing or invalid manifest_sha256"))?;

    Ok(InstallIndex {
        channel,
        generation,
        version,
        manifest_url,
        manifest_sha256,
    })
}

/// Verify the raw manifest bytes against `expected_sha256` and select the best
/// Ghosthub package for `(target_os, target_arch)` and `install_kind`.
///
/// # Errors
///
/// Returns an error if the manifest digest does not match or the manifest JSON
/// or selected package metadata is invalid.
pub fn parse_and_verify_manifest(
    bytes: &[u8],
    expected_sha256: &str,
    channel: &str,
    generation: u64,
    target_os: &str,
    target_arch: &str,
    install_kind: WindowsInstallKind,
) -> Result<Option<UpdatePackage>, UpdateError> {
    if !is_valid_sha256(expected_sha256) {
        return Err(UpdateError::new("Expected manifest SHA-256 is invalid"));
    }
    let actual_sha256 = hex::encode(Sha256::digest(bytes));
    if actual_sha256 != expected_sha256 {
        return Err(UpdateError::new(
            "Update manifest SHA-256 verification failed",
        ));
    }

    let manifest: ManifestDocument = serde_json::from_slice(bytes)
        .map_err(|error| UpdateError::new(format!("Invalid update manifest JSON: {error}")))?;
    if let Some(manifest_channel) = manifest.channel.as_deref()
        && manifest_channel != channel
    {
        return Err(UpdateError::new(format!(
            "Update manifest channel {manifest_channel} does not match expected channel {channel}"
        )));
    }

    let mut windows_msi = None;
    let mut windows_zip = None;
    let mut linux_tar = None;

    for pkg in manifest.packages {
        if pkg.component != "ghosthub" || pkg.os != target_os || pkg.arch != target_arch {
            continue;
        }
        let Some(format) = UpdatePackageFormat::parse(&pkg.format) else {
            continue;
        };
        if pkg.version.trim().is_empty() {
            return Err(UpdateError::new("Update package has an empty version"));
        }
        if pkg.size == 0 || pkg.size > MAX_PACKAGE_BYTES {
            return Err(UpdateError::new(format!(
                "Update package size is out of bounds: {} bytes",
                pkg.size
            )));
        }
        if !is_valid_sha256(&pkg.sha256) {
            return Err(UpdateError::new("Update package has an invalid SHA-256"));
        }
        let candidate = UpdatePackage {
            version: pkg.version,
            os: pkg.os,
            arch: pkg.arch,
            format,
            size: pkg.size,
            sha256: pkg.sha256,
            url: pkg.url,
            channel: channel.to_owned(),
            generation,
        };
        match (target_os, format) {
            ("windows", UpdatePackageFormat::Msi) => windows_msi = Some(candidate),
            ("windows", UpdatePackageFormat::Zip) => windows_zip = Some(candidate),
            ("linux", UpdatePackageFormat::TarGz) => linux_tar = Some(candidate),
            _ => {}
        }
    }

    Ok(match target_os {
        "windows" => match install_kind {
            WindowsInstallKind::InstalledMsi => windows_msi.or(windows_zip),
            WindowsInstallKind::PortableZip => windows_zip.or(windows_msi),
        },
        "linux" => linux_tar,
        _ => None,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PseudoVersion<'a> {
    timestamp: &'a str,
    commit: &'a str,
}

fn parse_pseudo_version(raw: &str) -> Option<PseudoVersion<'_>> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let rest = trimmed.strip_prefix("0.0.0-")?;
    let (timestamp, commit) = rest.split_once('-')?;
    if timestamp.len() == 14
        && timestamp.bytes().all(|byte| byte.is_ascii_digit())
        && commit.len() >= 7
        && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        Some(PseudoVersion { timestamp, commit })
    } else {
        None
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum PrereleaseIdent {
    Numeric(u128),
    Alphanumeric(String),
}

impl Ord for PrereleaseIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::Alphanumeric(_)) => Ordering::Less,
            (Self::Alphanumeric(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::Alphanumeric(a), Self::Alphanumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrereleaseIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Semver {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<PrereleaseIdent>,
}

impl Ord for Semver {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(
                || match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => self.prerelease.cmp(&other.prerelease),
                },
            )
    }
}

impl PartialOrd for Semver {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_semver(raw: &str) -> Option<Semver> {
    if parse_pseudo_version(raw).is_some() {
        return None;
    }
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    // Strip optional build metadata (+...) per SemVer 2.0.0 §10.
    let without_build = trimmed.split_once('+').map_or(trimmed, |(left, _)| left);
    let (core, pre_str) = match without_build.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
        Some(_) => return None,
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let mut prerelease = Vec::new();
    if let Some(pre) = pre_str {
        for segment in pre.split('.') {
            if segment.is_empty() {
                return None;
            }
            if segment.bytes().all(|byte| byte.is_ascii_digit()) {
                prerelease.push(PrereleaseIdent::Numeric(segment.parse().ok()?));
            } else {
                prerelease.push(PrereleaseIdent::Alphanumeric(segment.to_owned()));
            }
        }
    }
    Some(Semver {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn commits_match(left: &str, right: &str) -> bool {
    let left = left.trim().to_ascii_lowercase();
    let right = right.trim().to_ascii_lowercase();
    let min_len = left.len().min(right.len());
    min_len >= 7 && (left.starts_with(&right) || right.starts_with(&left))
}

/// Determine whether `candidate` represents a newer build than `installed`.
#[must_use]
pub fn is_update_available(installed: &BuildInfo, candidate: &UpdatePackage) -> bool {
    let installed_pseudo = parse_pseudo_version(installed.version());
    let candidate_pseudo = parse_pseudo_version(&candidate.version);

    let installed_commit = installed
        .commit()
        .or_else(|| installed_pseudo.as_ref().map(|pseudo| pseudo.commit));
    let candidate_commit = candidate_pseudo.as_ref().map(|pseudo| pseudo.commit);

    if let (Some(a), Some(b)) = (installed_commit, candidate_commit)
        && commits_match(a, b)
    {
        return false;
    }

    if let (Some(a), Some(b)) = (&installed_pseudo, &candidate_pseudo) {
        return b.timestamp > a.timestamp
            || (b.timestamp == a.timestamp && !commits_match(a.commit, b.commit));
    }

    let installed_semver = parse_semver(installed.version());
    let candidate_semver = parse_semver(&candidate.version);

    if let (Some(a), Some(b)) = (&installed_semver, &candidate_semver) {
        return b > a;
    }

    if installed_pseudo.is_some() && candidate_semver.is_some() {
        return true;
    }

    installed.version().trim() != candidate.version.trim()
}

fn parse_validated_url(url: &str, allow_http_loopback: bool) -> Result<Url, UpdateError> {
    let parsed =
        Url::parse(url).map_err(|_| UpdateError::new(format!("Invalid update URL: {url}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| UpdateError::new(format!("Update URL is missing host: {url}")))?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if allow_http_loopback && is_loopback_host(host) => Ok(parsed),
        "http" => Err(UpdateError::new(
            "Refusing insecure HTTP update URL; HTTPS is required",
        )),
        other => Err(UpdateError::new(format!(
            "Unsupported update URL scheme: {other}"
        ))),
    }
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

fn origins_match(left: &Url, right: &Url) -> bool {
    left.scheme() == right.scheme()
        && left.host_str() == right.host_str()
        && left.port_or_known_default() == right.port_or_known_default()
}

fn resolve_redirect(current: &Url, location: &str) -> Result<Url, UpdateError> {
    current
        .join(location)
        .map_err(|_| UpdateError::new(format!("Invalid redirect target: {location}")))
}

fn ensure_rustls_provider() {
    RUSTLS_PROVIDER.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn build_http_client(
    allow_http_loopback: bool,
) -> Result<
    Client<
        hyper_rustls::HttpsConnector<hyper_util::client::legacy::connect::HttpConnector>,
        Empty<Bytes>,
    >,
    UpdateError,
> {
    ensure_rustls_provider();
    let builder = HttpsConnectorBuilder::new()
        .with_native_roots()
        .map_err(|error| {
            UpdateError::new(format!("Failed to load system TLS certificates: {error}"))
        })?;
    let connector = if allow_http_loopback {
        builder.https_or_http().enable_http1().build()
    } else {
        builder.https_only().enable_http1().build()
    };
    Ok(Client::builder(TokioExecutor::new()).build(connector))
}

async fn send_get_following_redirects(
    url: &str,
    expected_origin: &Url,
    allow_http_loopback: bool,
) -> Result<hyper::Response<hyper::body::Incoming>, UpdateError> {
    let client = build_http_client(allow_http_loopback)?;
    let mut current = parse_validated_url(url, allow_http_loopback)?;
    let mut saw_https = current.scheme() == "https";

    for _ in 0..=MAX_REDIRECTS {
        if !origins_match(&current, expected_origin) {
            return Err(UpdateError::new(
                "Refusing cross-origin update request or redirect",
            ));
        }
        let is_https = current.scheme() == "https";
        if saw_https && !is_https {
            return Err(UpdateError::new(
                "Refusing redirect that downgrades HTTPS to HTTP",
            ));
        }
        saw_https |= is_https;

        let uri: Uri = current
            .as_str()
            .parse()
            .map_err(|_| UpdateError::new(format!("Invalid update URI: {current}")))?;
        let request = http::Request::builder()
            .method(http::Method::GET)
            .uri(&uri)
            .header(USER_AGENT, "Ghosthub-Updater")
            .body(Empty::<Bytes>::new())
            .map_err(|error| UpdateError::new(format!("Failed to build HTTP request: {error}")))?;

        let response = client
            .request(request)
            .await
            .map_err(|error| UpdateError::new(format!("Update request failed: {error}")))?;
        let status = response.status();
        if matches!(
            status,
            StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT
        ) {
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| UpdateError::new("Redirect response is missing Location header"))?;
            let resolved = resolve_redirect(&current, location)?;
            current = parse_validated_url(resolved.as_str(), allow_http_loopback)?;
            continue;
        }
        if !status.is_success() {
            return Err(UpdateError::new(format!(
                "Update server returned HTTP {}",
                status.as_u16()
            )));
        }
        return Ok(response);
    }

    Err(UpdateError::new("Too many redirects while fetching update"))
}

fn fetch_bytes_with_policy(
    url: &str,
    expected_origin: &Url,
    max_bytes: u64,
    timeout: Duration,
    allow_http_loopback: bool,
) -> Result<Vec<u8>, UpdateError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| UpdateError::new(format!("Failed to start update runtime: {error}")))?;
    runtime.block_on(async move {
        tokio::time::timeout(timeout, async move {
            let mut response =
                send_get_following_redirects(url, expected_origin, allow_http_loopback).await?;
            let mut out = Vec::new();
            while let Some(frame) = response.body_mut().frame().await {
                let frame = frame.map_err(|error| {
                    UpdateError::new(format!("Failed while reading update response: {error}"))
                })?;
                if let Some(chunk) = frame.data_ref() {
                    let next_len = out.len().saturating_add(chunk.len()) as u64;
                    if next_len > max_bytes {
                        return Err(UpdateError::new(
                            "Update metadata exceeded maximum allowed size",
                        ));
                    }
                    out.extend_from_slice(chunk);
                }
            }
            Ok(out)
        })
        .await
        .map_err(|_| UpdateError::new("Update check timed out"))?
    })
}

/// Check the configured public release index for a newer Ghosthub build.
///
/// # Errors
///
/// Returns an error on network failure, invalid index/manifest data, or
/// manifest SHA-256 mismatch.
pub fn check_for_updates(build: &BuildInfo) -> Result<UpdateCheckResult, UpdateError> {
    check_for_updates_with_options(
        build,
        index_url_for(build),
        WindowsInstallKind::current(),
        false,
    )
}

/// Check one specific index URL for updates. Production callers must pass
/// `allow_http_loopback = false`.
///
/// # Errors
///
/// Returns an error on network failure, invalid index/manifest data, or
/// manifest SHA-256 mismatch.
pub fn check_for_updates_from_url(
    build: &BuildInfo,
    index_url: &str,
    allow_http_loopback: bool,
) -> Result<UpdateCheckResult, UpdateError> {
    check_for_updates_with_options(
        build,
        index_url,
        WindowsInstallKind::current(),
        allow_http_loopback,
    )
}

fn check_for_updates_with_options(
    build: &BuildInfo,
    index_url: &str,
    install_kind: WindowsInstallKind,
    allow_http_loopback: bool,
) -> Result<UpdateCheckResult, UpdateError> {
    let origin = parse_validated_url(index_url, allow_http_loopback)?;
    let index_bytes = fetch_bytes_with_policy(
        index_url,
        &origin,
        MAX_METADATA_BYTES,
        METADATA_TIMEOUT,
        allow_http_loopback,
    )?;
    let index = parse_install_index(&index_bytes)?;
    let expected_channel = expected_channel_for(build);
    if index.channel != expected_channel {
        return Err(UpdateError::new(format!(
            "Update index channel {} does not match expected channel {expected_channel}",
            index.channel
        )));
    }
    let manifest_url = parse_validated_url(&index.manifest_url, allow_http_loopback)?;
    if !origins_match(&manifest_url, &origin) {
        return Err(UpdateError::new(
            "Refusing update manifest from a different origin than the channel index",
        ));
    }
    if origin.host_str() == Some("dl.kenn.sh") {
        let expected_path = format!(
            "/channels/by-generation/{}/{}/manifest.json",
            index.channel, index.generation
        );
        if manifest_url.path() != expected_path {
            return Err(UpdateError::new(
                "Update manifest URL is not canonical for this channel generation",
            ));
        }
    }

    let manifest_bytes = fetch_bytes_with_policy(
        manifest_url.as_str(),
        &origin,
        MAX_METADATA_BYTES,
        METADATA_TIMEOUT,
        allow_http_loopback,
    )?;
    let candidate = parse_and_verify_manifest(
        &manifest_bytes,
        &index.manifest_sha256,
        &index.channel,
        index.generation,
        build.target_os(),
        build.target_arch(),
        install_kind,
    )?;
    let Some(package) = candidate else {
        return Ok(UpdateCheckResult::NoPackageForPlatform {
            channel: index.channel,
        });
    };
    let package_url = parse_validated_url(&package.url, allow_http_loopback)?;
    if !origins_match(&package_url, &origin) {
        return Err(UpdateError::new(
            "Refusing update package from a different origin than the channel index",
        ));
    }
    if origin.host_str() == Some("dl.kenn.sh") {
        let expected_prefix = format!("/objects/sha256/{}/", package.sha256);
        if !package_url.path().starts_with(&expected_prefix) {
            return Err(UpdateError::new(
                "Update package URL does not match its content-addressed SHA-256 path",
            ));
        }
    }
    if is_update_available(build, &package) {
        Ok(UpdateCheckResult::Available(package))
    } else {
        Ok(UpdateCheckResult::UpToDate {
            channel: index.channel,
            latest: package,
        })
    }
}

fn sanitized_package_filename(package: &UpdatePackage) -> String {
    let suffix = package.format.extension();
    if let Some(segment) = package.url.rsplit('/').next()
        && !segment.is_empty()
        && segment.len() <= 160
        && segment.ends_with(suffix)
        && !segment.contains("..")
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return segment.to_owned();
    }
    format!(
        "ghosthub-{}-{}-{}{suffix}",
        package.os,
        package.arch,
        package.sha256.get(..12).unwrap_or("pkg")
    )
}

fn ensure_private_updates_dir(updates_dir: &Path) -> Result<(), UpdateError> {
    if !updates_dir.is_absolute() {
        return Err(UpdateError::new(
            "Updates directory must be an absolute path",
        ));
    }
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(updates_dir).map_err(|error| {
        UpdateError::new(format!("Failed to create updates directory: {error}"))
    })?;

    let metadata = fs::symlink_metadata(updates_dir).map_err(|error| {
        UpdateError::new(format!("Failed to inspect updates directory: {error}"))
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(UpdateError::new(
            "Refusing to download updates into a symbolic link or non-directory",
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = metadata.mode() & 0o777;
        if mode & 0o022 != 0 {
            return Err(UpdateError::new(
                "Refusing to download updates into a group- or world-writable directory",
            ));
        }
        // SAFETY: `geteuid` has no preconditions and returns the effective UID of this process.
        #[allow(unsafe_code)]
        let current_uid = unsafe { libc::geteuid() };
        if metadata.uid() != current_uid {
            return Err(UpdateError::new(
                "Refusing to download updates into a directory owned by another user",
            ));
        }
    }

    Ok(())
}

fn file_matches_package(path: &Path, package: &UpdatePackage) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() != package.size {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => hasher.update(&buffer[..read]),
            Err(_) => return false,
        }
    }
    hex::encode(hasher.finalize()) == package.sha256
}

fn create_exclusive_part_file(
    updates_dir: &Path,
    filename: &str,
) -> Result<(PathBuf, File), UpdateError> {
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|error| {
        UpdateError::new(format!("Failed to generate temporary suffix: {error}"))
    })?;
    let part_path = updates_dir.join(format!("{filename}.part.{}", hex::encode(random)));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(&part_path)
        .map_err(|error| UpdateError::new(format!("Failed to create download file: {error}")))?;
    Ok((part_path, file))
}

/// Download `package` into a verified private `updates_dir` and check both its
/// byte size and SHA-256 digest before publishing the destination file.
///
/// # Errors
///
/// Returns an error if the directory is unsafe, the download fails, exceeds
/// `package.size`, or fails SHA-256 verification.
pub fn download_verified_package(
    package: &UpdatePackage,
    updates_dir: &Path,
) -> Result<PathBuf, UpdateError> {
    download_verified_package_with_policy(package, updates_dir, false)
}

/// Download `package` with explicit loopback HTTP policy (tests only).
///
/// # Errors
///
/// Returns an error if the directory is unsafe, the download fails, exceeds
/// `package.size`, or fails SHA-256 verification.
pub fn download_verified_package_with_policy(
    package: &UpdatePackage,
    updates_dir: &Path,
    allow_http_loopback: bool,
) -> Result<PathBuf, UpdateError> {
    if !is_valid_sha256(&package.sha256) || package.size == 0 || package.size > MAX_PACKAGE_BYTES {
        return Err(UpdateError::new("Invalid update package metadata"));
    }
    ensure_private_updates_dir(updates_dir)?;
    let filename = sanitized_package_filename(package);
    let destination = updates_dir.join(&filename);
    if let Ok(meta) = fs::symlink_metadata(&destination)
        && meta.file_type().is_symlink()
    {
        return Err(UpdateError::new(
            "Refusing to write update over a symbolic link",
        ));
    }
    if file_matches_package(&destination, package) {
        return Ok(destination);
    }

    let origin = parse_validated_url(&package.url, allow_http_loopback)?;
    let (part_path, file) = create_exclusive_part_file(updates_dir, &filename)?;
    let result = stream_download_and_verify(
        &package.url,
        &origin,
        package.size,
        &package.sha256,
        file,
        allow_http_loopback,
    );
    if let Err(error) = result {
        let _ = fs::remove_file(&part_path);
        return Err(error);
    }

    if let Ok(meta) = fs::symlink_metadata(&destination) {
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&part_path);
            return Err(UpdateError::new(
                "Refusing to replace a symbolic link with an update package",
            ));
        }
        let _ = fs::remove_file(&destination);
    }
    fs::rename(&part_path, &destination).map_err(|error| {
        let _ = fs::remove_file(&part_path);
        UpdateError::new(format!("Failed to finalize verified update file: {error}"))
    })?;
    Ok(destination)
}

fn stream_download_and_verify(
    url: &str,
    expected_origin: &Url,
    expected_size: u64,
    expected_sha256: &str,
    mut file: File,
    allow_http_loopback: bool,
) -> Result<(), UpdateError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| UpdateError::new(format!("Failed to start download runtime: {error}")))?;

    runtime.block_on(async move {
        tokio::time::timeout(DOWNLOAD_TIMEOUT, async move {
            let mut response =
                send_get_following_redirects(url, expected_origin, allow_http_loopback).await?;
            let mut hasher = Sha256::new();
            let mut written: u64 = 0;

            while let Some(frame) = response.body_mut().frame().await {
                let frame = frame.map_err(|error| {
                    UpdateError::new(format!("Download interrupted: {error}"))
                })?;
                if let Some(chunk) = frame.data_ref() {
                    written = written.saturating_add(chunk.len() as u64);
                    if written > expected_size {
                        return Err(UpdateError::new(
                            "Downloaded update exceeded expected package size",
                        ));
                    }
                    file.write_all(chunk).map_err(|error| {
                        UpdateError::new(format!("Failed to write download file: {error}"))
                    })?;
                    hasher.update(chunk);
                }
            }
            file.flush().map_err(|error| {
                UpdateError::new(format!("Failed to flush download file: {error}"))
            })?;
            if written != expected_size {
                return Err(UpdateError::new(format!(
                    "Downloaded update size mismatch (expected {expected_size} bytes, got {written})"
                )));
            }
            let actual_sha256 = hex::encode(hasher.finalize());
            if actual_sha256 != expected_sha256 {
                return Err(UpdateError::new(
                    "Downloaded update SHA-256 verification failed",
                ));
            }
            Ok(())
        })
        .await
        .map_err(|_| UpdateError::new("Update download timed out"))?
    })
}

/// Launch a verified Windows `.msi` installer via `msiexec.exe /i <path>` as a
/// detached process so the upgrade can proceed independently of Ghosthub.
///
/// # Errors
///
/// Returns an error on non-Windows hosts, invalid paths, or if `msiexec.exe`
/// cannot be started.
pub fn launch_windows_msi(msi_path: &Path) -> Result<(), UpdateError> {
    if !msi_path.is_absolute()
        || !msi_path.is_file()
        || msi_path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("msi"))
    {
        return Err(UpdateError::new(
            "Installer path must be an existing absolute .msi file",
        ));
    }
    #[cfg(windows)]
    {
        let msiexec = crate::windows_system::msiexec_executable().map_err(|error| {
            UpdateError::new(format!("Failed to locate Windows Installer: {error}"))
        })?;
        std::process::Command::new(&msiexec)
            .arg("/i")
            .arg(msi_path)
            .spawn()
            .map_err(|error| {
                UpdateError::new(format!(
                    "Failed to launch Windows Installer ({}): {error}",
                    Path::new(&msiexec).display()
                ))
            })?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = msi_path;
        Err(UpdateError::new(
            "Windows MSI installation is only supported on Windows",
        ))
    }
}

/// Format a safe shell command for extracting a verified downloaded archive
/// into a fresh staging folder so the user can replace the installation after
/// quitting Ghosthub.
#[must_use]
pub fn manual_upgrade_command(package: &UpdatePackage, archive_path: &Path) -> String {
    let raw = archive_path.display().to_string();
    match package.format {
        UpdatePackageFormat::TarGz => {
            let quoted = raw.replace('\'', "'\\''");
            format!("mkdir -p ghosthub-update && tar -xzf '{quoted}' -C ghosthub-update")
        }
        UpdatePackageFormat::Zip => {
            let quoted = raw.replace('\'', "''");
            format!("Expand-Archive -Path '{quoted}' -DestinationPath .\\ghosthub-update -Force")
        }
        UpdatePackageFormat::Msi => {
            let quoted = raw.replace('"', "\"\"");
            format!("msiexec /i \"{quoted}\"")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    fn sample_build(
        version: &str,
        commit: Option<&str>,
        channel: UpdateChannel,
        os: &str,
        arch: &str,
    ) -> BuildInfo {
        BuildInfo::new(
            version,
            commit.map(str::to_owned),
            channel,
            os,
            arch,
            None,
            None,
        )
    }

    fn sample_package(version: &str, format: UpdatePackageFormat) -> UpdatePackage {
        UpdatePackage {
            version: version.to_owned(),
            os: "windows".to_owned(),
            arch: "arm64".to_owned(),
            format,
            size: 1024,
            sha256: "a".repeat(64),
            url: "https://dl.kenn.sh/objects/sha256/aaa/Ghosthub.msi".to_owned(),
            channel: "unstable".to_owned(),
            generation: 623,
        }
    }

    #[test]
    fn parse_install_index_reads_valid_fields_and_rejects_bad_headers_or_digests() {
        let sha = "17a11a597fe30900da83d2aaa20a3616cdf2dbf20400aed7813cf267ad42f97f";
        let raw = format!(
            "kenn-installer-index-v1\n\
             channel\tunstable\n\
             generation\t623\n\
             version\tv0.12.1-nightly.2813\n\
             manifest_url\thttps://dl.kenn.sh/channels/by-generation/unstable/623/manifest.json\n\
             manifest_sha256\t{sha}\n"
        );
        let parsed = parse_install_index(raw.as_bytes()).expect("valid index");
        assert_eq!(parsed.channel, "unstable");
        assert_eq!(parsed.generation, 623);
        assert_eq!(parsed.manifest_sha256, sha);
        assert!(parsed.manifest_url.ends_with("/623/manifest.json"));

        // Mutate only the header so the assertion specifically proves header validation.
        let bad_header = raw.replacen("kenn-installer-index-v1", "wrong-header", 1);
        let header_err = parse_install_index(bad_header.as_bytes()).expect_err("bad header");
        assert!(header_err.message().contains("header"));

        let bad_digest = raw.replacen(sha, "not-a-hash", 1);
        assert!(parse_install_index(bad_digest.as_bytes()).is_err());
    }

    #[test]
    fn parse_and_verify_manifest_checks_digest_and_respects_install_kind() {
        let sha_a = "1".repeat(64);
        let sha_b = "2".repeat(64);
        let sha_c = "3".repeat(64);
        let manifest = format!(
            r#"{{
                "packages": [
                    {{"component":"other","version":"v1.0.0","os":"windows","arch":"arm64","format":"msi","size":10,"sha256":"{sha_a}","url":"https://example.com/other.msi"}},
                    {{"component":"ghosthub","version":"v0.0.0-20261201120000-abcdef012345","os":"windows","arch":"arm64","format":"zip","size":20,"sha256":"{sha_a}","url":"https://example.com/ghosthub.zip"}},
                    {{"component":"ghosthub","version":"v0.0.0-20261201120000-abcdef012345","os":"windows","arch":"arm64","format":"msi","size":30,"sha256":"{sha_b}","url":"https://example.com/Ghosthub.msi"}},
                    {{"component":"ghosthub","version":"v0.0.0-20261201120000-abcdef012345","os":"linux","arch":"amd64","format":"tar.gz","size":40,"sha256":"{sha_c}","url":"https://example.com/ghosthub.tar.gz"}}
                ]
            }}"#
        );
        let manifest_sha = hex::encode(Sha256::digest(manifest.as_bytes()));

        assert!(
            parse_and_verify_manifest(
                manifest.as_bytes(),
                &"0".repeat(64),
                "unstable",
                623,
                "windows",
                "arm64",
                WindowsInstallKind::InstalledMsi,
            )
            .is_err()
        );

        let installed = parse_and_verify_manifest(
            manifest.as_bytes(),
            &manifest_sha,
            "unstable",
            623,
            "windows",
            "arm64",
            WindowsInstallKind::InstalledMsi,
        )
        .expect("valid manifest")
        .expect("installed windows package");
        assert_eq!(installed.format, UpdatePackageFormat::Msi);
        assert_eq!(installed.sha256, sha_b);

        let portable = parse_and_verify_manifest(
            manifest.as_bytes(),
            &manifest_sha,
            "unstable",
            623,
            "windows",
            "arm64",
            WindowsInstallKind::PortableZip,
        )
        .expect("valid manifest")
        .expect("portable windows package");
        assert_eq!(portable.format, UpdatePackageFormat::Zip);
        assert_eq!(portable.sha256, sha_a);

        let linux = parse_and_verify_manifest(
            manifest.as_bytes(),
            &manifest_sha,
            "unstable",
            623,
            "linux",
            "amd64",
            WindowsInstallKind::PortableZip,
        )
        .expect("valid manifest")
        .expect("linux package");
        assert_eq!(linux.format, UpdatePackageFormat::TarGz);
        assert_eq!(linux.sha256, sha_c);

        assert!(
            parse_and_verify_manifest(
                manifest.as_bytes(),
                &manifest_sha,
                "unstable",
                623,
                "linux",
                "arm64",
                WindowsInstallKind::PortableZip,
            )
            .expect("valid manifest")
            .is_none()
        );
    }

    #[test]
    fn windows_install_kind_distinguishes_per_user_msi_folder_from_portable_paths() {
        let local = Path::new(r"C:\Users\alice\AppData\Local");
        assert_eq!(
            WindowsInstallKind::detect_from_paths(
                Some(Path::new(
                    r"C:\Users\alice\AppData\Local\Programs\Ghosthub\ghosthub.exe"
                )),
                Some(local),
            ),
            WindowsInstallKind::InstalledMsi
        );
        assert_eq!(
            WindowsInstallKind::detect_from_paths(
                Some(Path::new(r"C:\Users\alice\Downloads\ghosthub\ghosthub.exe")),
                Some(local),
            ),
            WindowsInstallKind::PortableZip
        );
    }

    #[test]
    fn version_comparison_handles_commits_pseudo_versions_and_semver_prereleases() {
        let older_preview = sample_build(
            "v0.0.0-20261124031047-ae8cf34d0d84",
            Some("ae8cf34d0d84e153b2ad19d4c557e14af0b76e83"),
            UpdateChannel::Preview,
            "windows",
            "arm64",
        );
        assert!(!is_update_available(
            &older_preview,
            &sample_package(
                "v0.0.0-20261124031047-ae8cf34d0d84",
                UpdatePackageFormat::Msi,
            )
        ));
        assert!(is_update_available(
            &older_preview,
            &sample_package(
                "v0.0.0-20261201190000-6b5140c12345",
                UpdatePackageFormat::Msi,
            )
        ));
        assert!(!is_update_available(
            &older_preview,
            &sample_package(
                "v0.0.0-20261120010000-111111122222",
                UpdatePackageFormat::Msi,
            )
        ));

        let stable_14 = sample_build("0.14.0", None, UpdateChannel::Stable, "linux", "amd64");
        assert!(!is_update_available(
            &stable_14,
            &sample_package("v0.14.0", UpdatePackageFormat::TarGz)
        ));
        assert!(is_update_available(
            &stable_14,
            &sample_package("v0.14.1", UpdatePackageFormat::TarGz)
        ));
        assert!(!is_update_available(
            &stable_14,
            &sample_package("v0.13.9", UpdatePackageFormat::TarGz)
        ));
    }

    #[test]
    fn version_comparison_follows_semver_prerelease_precedence() {
        let nightly_1 = sample_build(
            "0.14.0-nightly.1",
            None,
            UpdateChannel::Preview,
            "linux",
            "amd64",
        );
        assert!(is_update_available(
            &nightly_1,
            &sample_package("0.14.0-nightly.2", UpdatePackageFormat::TarGz)
        ));
        assert!(is_update_available(
            &sample_build(
                "0.14.0-nightly.9",
                None,
                UpdateChannel::Preview,
                "linux",
                "amd64"
            ),
            &sample_package("0.14.0-nightly.10", UpdatePackageFormat::TarGz)
        ));
        assert!(!is_update_available(
            &sample_build(
                "0.14.0-nightly.2",
                None,
                UpdateChannel::Preview,
                "linux",
                "amd64"
            ),
            &sample_package("0.14.0-nightly.1", UpdatePackageFormat::TarGz)
        ));
        assert!(is_update_available(
            &sample_build(
                "0.14.0-rc.1",
                None,
                UpdateChannel::Preview,
                "linux",
                "amd64"
            ),
            &sample_package("0.14.0-rc.2", UpdatePackageFormat::TarGz)
        ));
        assert!(is_update_available(
            &sample_build(
                "0.14.0-rc.2",
                None,
                UpdateChannel::Preview,
                "linux",
                "amd64"
            ),
            &sample_package("0.14.0", UpdatePackageFormat::TarGz)
        ));

        let dev_same_commit = sample_build(
            "0.14.0-dev",
            Some("6b5140c1234567890"),
            UpdateChannel::Development,
            "linux",
            "amd64",
        );
        assert!(!is_update_available(
            &dev_same_commit,
            &sample_package(
                "v0.0.0-20261201190000-6b5140c12345",
                UpdatePackageFormat::TarGz,
            )
        ));
    }

    #[test]
    fn redirect_resolution_follows_rfc3986_and_enforces_same_origin() {
        let base = Url::parse("https://dl.kenn.sh/channels/unstable/install-index-v1").unwrap();
        assert_eq!(
            resolve_redirect(&base, "manifest.json").unwrap().as_str(),
            "https://dl.kenn.sh/channels/unstable/manifest.json"
        );
        assert_eq!(
            resolve_redirect(&base, "../stable/install-index-v1")
                .unwrap()
                .as_str(),
            "https://dl.kenn.sh/channels/stable/install-index-v1"
        );
        assert_eq!(
            resolve_redirect(&base, "?gen=2").unwrap().as_str(),
            "https://dl.kenn.sh/channels/unstable/install-index-v1?gen=2"
        );
        let scheme_relative = resolve_redirect(&base, "//evil.example/pkg.msi").unwrap();
        assert_eq!(scheme_relative.host_str(), Some("evil.example"));
        assert!(!origins_match(&scheme_relative, &base));
    }

    fn ok_response(body: Vec<u8>) -> (String, Vec<u8>) {
        (
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            ),
            body,
        )
    }

    fn spawn_http_server(
        routes: Vec<(String, String, Vec<u8>)>,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback test server");
        let addr = listener.local_addr().expect("local addr");
        let handle = thread::spawn(move || {
            for _ in 0..routes.len() {
                let (mut stream, _) = listener.accept().expect("accept request");
                let mut req = [0_u8; 4096];
                let n = stream.read(&mut req).expect("read request");
                let first_line = std::str::from_utf8(&req[..n])
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("");
                let response = routes
                    .iter()
                    .find(|(route, _, _)| route == path)
                    .map_or_else(
                        || {
                            (
                                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                    .to_owned(),
                                Vec::new(),
                            )
                        },
                        |(_, status_headers, body)| (status_headers.clone(), body.clone()),
                    );
                stream
                    .write_all(response.0.as_bytes())
                    .expect("write response headers");
                stream.write_all(&response.1).expect("write response body");
            }
        });
        (format!("http://{addr}"), handle)
    }

    fn spawn_update_fixture_server(payload: &[u8]) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind server");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");
        let payload_sha = hex::encode(Sha256::digest(payload));
        let manifest = format!(
            r#"{{"packages":[{{"component":"ghosthub","version":"v0.0.0-20261201190000-6b5140c12345","os":"linux","arch":"amd64","format":"tar.gz","size":{},"sha256":"{payload_sha}","url":"{base}/downloads/redirect-pkg"}}]}}"#,
            payload.len()
        );
        let manifest_sha = hex::encode(Sha256::digest(manifest.as_bytes()));
        let index = format!(
            "kenn-installer-index-v1\nchannel\tunstable\ngeneration\t624\nversion\tv0.12.1\nmanifest_url\t{base}/manifest.json\nmanifest_sha256\t{manifest_sha}\n"
        );
        let (index_h, index_b) = ok_response(index.into_bytes());
        let (manifest_h, manifest_b) = ok_response(manifest.into_bytes());
        let (pkg_h, pkg_b) = ok_response(payload.to_vec());
        let routes = [
            ("/index".to_owned(), index_h, index_b),
            ("/manifest.json".to_owned(), manifest_h, manifest_b),
            (
                "/downloads/redirect-pkg".to_owned(),
                "HTTP/1.1 302 Found\r\nLocation: ghosthub_update_linux_amd64.tar.gz\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_owned(),
                Vec::new(),
            ),
            (
                "/downloads/ghosthub_update_linux_amd64.tar.gz".to_owned(),
                pkg_h,
                pkg_b,
            ),
        ];
        let handle = thread::spawn(move || {
            for _ in 0..routes.len() {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut req = [0_u8; 4096];
                let n = stream.read(&mut req).expect("read");
                let path = std::str::from_utf8(&req[..n])
                    .unwrap_or("")
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("");
                let (headers, body) = routes
                    .iter()
                    .find(|(route, _, _)| route == path)
                    .map(|(_, h, b)| (h.as_str(), b.as_slice()))
                    .expect("matched route");
                stream.write_all(headers.as_bytes()).expect("headers");
                stream.write_all(body).expect("body");
            }
        });
        (base, handle)
    }

    #[test]
    fn loopback_end_to_end_check_download_verification_and_tamper_rejection() {
        let payload = b"verified-installer-payload-bytes".to_vec();
        let tampered_payload = b"corrupted-installer-payload-byte".to_vec();
        let (base, server) = spawn_update_fixture_server(&payload);

        let installed = sample_build(
            "v0.0.0-20261124031047-ae8cf34d0d84",
            Some("ae8cf34d0d84"),
            UpdateChannel::Preview,
            "linux",
            "amd64",
        );

        // Production policy must refuse plaintext HTTP.
        assert!(check_for_updates_from_url(&installed, &format!("{base}/index"), false).is_err());

        let result = check_for_updates_from_url(&installed, &format!("{base}/index"), true)
            .expect("loopback update check succeeds");
        let UpdateCheckResult::Available(package) = result else {
            panic!("expected available update, got {result:?}");
        };
        assert_eq!(package.version, "v0.0.0-20261201190000-6b5140c12345");

        let dir = std::env::temp_dir().join(format!("ghosthub-update-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let downloaded = download_verified_package_with_policy(&package, &dir, true)
            .expect("verified download succeeds");
        assert_eq!(fs::read(&downloaded).expect("read verified"), payload);
        // Second call reuses the verified cached file without hitting the server.
        let reused = download_verified_package_with_policy(&package, &dir, true)
            .expect("cached verified download reused");
        assert_eq!(reused, downloaded);
        server.join().expect("server thread finished");

        // Tampered download must fail verification and leave no partial file behind.
        let (bad_h, bad_b) = ok_response(tampered_payload);
        let (bad_base, bad_server) =
            spawn_http_server(vec![("/bad.tar.gz".to_owned(), bad_h, bad_b)]);
        let bad_pkg = UpdatePackage {
            url: format!("{bad_base}/bad.tar.gz"),
            ..package
        };
        let bad_dir = dir.join("bad");
        let err = download_verified_package_with_policy(&bad_pkg, &bad_dir, true)
            .expect_err("tampered digest must fail");
        assert!(err.message().contains("SHA-256"));
        assert!(
            fs::read_dir(&bad_dir)
                .expect("read bad dir")
                .next()
                .is_none()
        );
        bad_server.join().expect("bad server finished");

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn download_rejects_symlinks_and_group_writable_update_directories() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root =
            std::env::temp_dir().join(format!("ghosthub-update-perm-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let pkg = sample_package("v0.14.1", UpdatePackageFormat::TarGz);
        let open_dir = root.join("world-writable");
        fs::create_dir(&open_dir).unwrap();
        fs::set_permissions(&open_dir, fs::Permissions::from_mode(0o777)).unwrap();
        let err = download_verified_package_with_policy(&pkg, &open_dir, true)
            .expect_err("world-writable directory must be rejected");
        assert!(err.message().contains("writable"));

        let link_dir = root.join("link-dir");
        let target_dir = root.join("real-dir");
        fs::create_dir(&target_dir).unwrap();
        fs::set_permissions(&target_dir, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&target_dir, &link_dir).unwrap();
        let err = download_verified_package_with_policy(&pkg, &link_dir, true)
            .expect_err("symlink directory must be rejected");
        assert!(err.message().contains("symbolic link"));

        let dest_link = target_dir.join(sanitized_package_filename(&pkg));
        let decoy = root.join("decoy");
        fs::write(&decoy, b"keep").unwrap();
        symlink(&decoy, &dest_link).unwrap();
        let err = download_verified_package_with_policy(&pkg, &target_dir, true)
            .expect_err("symlink destination must be rejected");
        assert!(err.message().contains("symbolic link"));
        assert_eq!(fs::read(&decoy).unwrap(), b"keep");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn overridden_index_url_rejects_unstable_index_for_stable_build() {
        let manifest_sha = "b".repeat(64);
        let unstable_index = format!(
            "kenn-installer-index-v1\n\
             channel\tunstable\n\
             generation\t624\n\
             version\tv0.14.0-nightly.1\n\
             manifest_url\thttp://127.0.0.1/manifest.json\n\
             manifest_sha256\t{manifest_sha}\n"
        );
        let (unstable_h, unstable_b) = ok_response(unstable_index.into_bytes());
        let (unstable_base, unstable_server) =
            spawn_http_server(vec![("/index".to_owned(), unstable_h, unstable_b)]);
        let stable_overridden = BuildInfo::new(
            "0.14.0",
            None,
            UpdateChannel::Stable,
            "linux",
            "amd64",
            None,
            Some(format!("{unstable_base}/index")),
        );
        let err =
            check_for_updates_from_url(&stable_overridden, index_url_for(&stable_overridden), true)
                .expect_err("stable build must reject unstable index even with overridden URL");
        assert!(
            err.message()
                .contains("does not match expected channel stable"),
            "unexpected error: {}",
            err.message()
        );
        unstable_server.join().expect("unstable server finished");
    }

    #[test]
    fn overridden_index_url_accepts_matching_stable_channel_and_rejects_preview() {
        let pkg_sha = "a".repeat(64);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stable server");
        let addr = listener.local_addr().expect("stable server addr");
        let stable_base = format!("http://{addr}");
        let stable_manifest = format!(
            r#"{{"channel":"stable","packages":[{{"component":"ghosthub","version":"v0.14.1","os":"linux","arch":"amd64","format":"tar.gz","size":128,"sha256":"{pkg_sha}","url":"{stable_base}/ghosthub.tar.gz"}}]}}"#
        );
        let stable_manifest_sha = hex::encode(Sha256::digest(stable_manifest.as_bytes()));
        let stable_index = format!(
            "kenn-installer-index-v1\n\
             channel\tstable\n\
             generation\t96\n\
             version\tv0.14.1\n\
             manifest_url\t{stable_base}/manifest.json\n\
             manifest_sha256\t{stable_manifest_sha}\n"
        );
        let (stable_idx_h, stable_idx_b) = ok_response(stable_index.into_bytes());
        let (stable_man_h, stable_man_b) = ok_response(stable_manifest.into_bytes());
        let stable_server = thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut req = [0_u8; 4096];
                let n = stream.read(&mut req).expect("read");
                let path = std::str::from_utf8(&req[..n])
                    .unwrap_or("")
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("");
                let (headers, body) = match path {
                    "/index" => (stable_idx_h.as_str(), stable_idx_b.as_slice()),
                    "/manifest.json" => (stable_man_h.as_str(), stable_man_b.as_slice()),
                    other => panic!("unexpected path: {other}"),
                };
                stream.write_all(headers.as_bytes()).expect("headers");
                stream.write_all(body).expect("body");
            }
        });

        let preview_overridden = BuildInfo::new(
            "0.14.0-nightly.1",
            None,
            UpdateChannel::Preview,
            "linux",
            "amd64",
            None,
            Some(format!("{stable_base}/index")),
        );
        let err = check_for_updates_from_url(
            &preview_overridden,
            index_url_for(&preview_overridden),
            true,
        )
        .expect_err("preview build must reject stable index even with overridden URL");
        assert!(
            err.message()
                .contains("does not match expected channel unstable"),
            "unexpected error: {}",
            err.message()
        );

        let matching_stable = BuildInfo::new(
            "0.14.0",
            None,
            UpdateChannel::Stable,
            "linux",
            "amd64",
            None,
            Some(format!("{stable_base}/index")),
        );
        let result =
            check_for_updates_from_url(&matching_stable, index_url_for(&matching_stable), true)
                .expect("stable build accepts matching overridden stable index");
        let UpdateCheckResult::Available(package) = result else {
            panic!("expected available update, got {result:?}");
        };
        assert_eq!(package.channel, "stable");
        assert_eq!(package.version, "v0.14.1");
        stable_server.join().expect("stable server finished");
    }

    #[test]
    fn parse_and_verify_manifest_rejects_mismatched_manifest_channel() {
        let sha = "1".repeat(64);
        let manifest = format!(
            r#"{{"channel":"unstable","packages":[{{"component":"ghosthub","version":"v0.14.1","os":"linux","arch":"amd64","format":"tar.gz","size":40,"sha256":"{sha}","url":"https://example.com/ghosthub.tar.gz"}}]}}"#
        );
        let manifest_sha = hex::encode(Sha256::digest(manifest.as_bytes()));
        let err = parse_and_verify_manifest(
            manifest.as_bytes(),
            &manifest_sha,
            "stable",
            96,
            "linux",
            "amd64",
            WindowsInstallKind::PortableZip,
        )
        .expect_err("manifest with mismatched channel must be rejected");
        assert!(err.message().contains("does not match expected channel"));
    }
}
