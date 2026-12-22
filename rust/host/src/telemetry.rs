//! Anonymous daily usage reporting matching the macOS app's `PostHog` contract.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::header::{CONTENT_TYPE, USER_AGENT};
use http::{Method, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use model::{BuildInfo, UpdateChannel};
use serde::{Deserialize, Serialize};
use url::Url;

/// Public write-only `PostHog` ingestion token shared with the macOS app.
pub const POSTHOG_PROJECT_TOKEN: &str = "phc_yqmReEse7NkCc4jceHfwFATb6VyryfB6aEnKuxan5fqv";
/// `PostHog` single-event ingestion endpoint.
pub const POSTHOG_ENDPOINT: &str = "https://us.i.posthog.com/i/v0/e/";

const APPLICATION_ACTIVE_EVENT: &str = "application active";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

static RUSTLS_PROVIDER: Once = Once::new();
static STATE_FILE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TelemetryError {
    message: String,
}

impl TelemetryError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for TelemetryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for TelemetryError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TelemetryConfiguration {
    pub project_token: String,
    pub endpoint: String,
    pub version: String,
    pub build: String,
}

impl TelemetryConfiguration {
    /// Build a live telemetry configuration for non-development builds unless
    /// disabled by `TELEMETRY_ENABLED=0` or `GHOSTHUB_TELEMETRY_ENABLED=0`.
    #[must_use]
    pub fn live(build: &BuildInfo, environment: &BTreeMap<String, String>) -> Option<Self> {
        if build.channel() == UpdateChannel::Development || !Self::telemetry_enabled(environment) {
            return None;
        }
        Some(Self {
            project_token: POSTHOG_PROJECT_TOKEN.to_owned(),
            endpoint: POSTHOG_ENDPOINT.to_owned(),
            version: build.version().to_owned(),
            build: build
                .short_commit()
                .map_or_else(|| build.target_label(), str::to_owned),
        })
    }

    /// Resolve a live configuration from the current process environment.
    #[must_use]
    pub fn live_from_env(build: &BuildInfo) -> Option<Self> {
        let mut env = BTreeMap::new();
        for key in ["TELEMETRY_ENABLED", "GHOSTHUB_TELEMETRY_ENABLED"] {
            if let Ok(value) = std::env::var(key) {
                env.insert(key.to_owned(), value);
            }
        }
        Self::live(build, &env)
    }

    #[must_use]
    pub fn telemetry_enabled(environment: &BTreeMap<String, String>) -> bool {
        environment
            .get("TELEMETRY_ENABLED")
            .map(|value| value.trim())
            != Some("0")
            && environment
                .get("GHOSTHUB_TELEMETRY_ENABLED")
                .map(|value| value.trim())
                != Some("0")
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct TelemetryState {
    #[serde(rename = "installationID")]
    installation_id: String,
    last_active_day: Option<String>,
}

/// Persisted daily deduplication and installation-ID store.
pub trait TelemetryStateStore: Send + Sync {
    /// Claim `utc_day` (`YYYY-MM-DD`). Returns `Ok(Some(installation_id))` at
    /// most once per UTC day and `Ok(None)` if today (or a later day) was
    /// already claimed.
    ///
    /// # Errors
    /// Returns an error if the state file cannot be read or written.
    fn claim_active_day(&self, utc_day: &str) -> Result<Option<String>, TelemetryError>;
}

#[derive(Clone, Debug)]
pub struct FileTelemetryStateStore {
    file_path: PathBuf,
}

impl FileTelemetryStateStore {
    #[must_use]
    pub fn new(state_root: &Path) -> Self {
        Self {
            file_path: state_root.join("telemetry.json"),
        }
    }

    #[must_use]
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    fn load(&self) -> Result<Option<TelemetryState>, TelemetryError> {
        match fs::read(&self.file_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|error| TelemetryError::new(format!("parse telemetry state: {error}"))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(TelemetryError::new(format!(
                "read telemetry state: {error}"
            ))),
        }
    }

    fn save(&self, state: &TelemetryState) -> Result<(), TelemetryError> {
        let Some(directory) = self.file_path.parent() else {
            return Err(TelemetryError::new("telemetry state path has no parent"));
        };
        fs::create_dir_all(directory)
            .map_err(|error| TelemetryError::new(format!("create telemetry dir: {error}")))?;
        let payload = serde_json::to_vec(state)
            .map_err(|error| TelemetryError::new(format!("encode telemetry state: {error}")))?;
        let mut nonce = [0_u8; 8];
        getrandom::fill(&mut nonce)
            .map_err(|error| TelemetryError::new(format!("generate temp nonce: {error}")))?;
        let temporary = directory.join(format!(".telemetry-{}.tmp", hex::encode(nonce)));
        let write_result = (|| -> Result<(), TelemetryError> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
                .map_err(|error| TelemetryError::new(format!("create temp telemetry: {error}")))?;
            file.write_all(&payload)
                .map_err(|error| TelemetryError::new(format!("write temp telemetry: {error}")))?;
            file.sync_all()
                .map_err(|error| TelemetryError::new(format!("sync temp telemetry: {error}")))?;
            drop(file);
            fs::rename(&temporary, &self.file_path)
                .map_err(|error| TelemetryError::new(format!("replace telemetry state: {error}")))
        })();
        if write_result.is_err() {
            let _ignored = fs::remove_file(&temporary);
        }
        write_result
    }
}

impl TelemetryStateStore for FileTelemetryStateStore {
    fn claim_active_day(&self, utc_day: &str) -> Result<Option<String>, TelemetryError> {
        let _guard = STATE_FILE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut state = match self.load()? {
            Some(existing) => existing,
            None => TelemetryState {
                installation_id: generate_uuid_v4()?,
                last_active_day: None,
            },
        };
        if let Some(last_active_day) = &state.last_active_day
            && utc_day <= last_active_day.as_str()
        {
            return Ok(None);
        }
        state.last_active_day = Some(utc_day.to_owned());
        self.save(&state)?;
        Ok(Some(state.installation_id))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TelemetryEvent {
    pub project_token: String,
    pub name: String,
    pub distinct_id: String,
    pub timestamp: String,
    pub version: String,
    pub build: String,
}

#[derive(Serialize)]
struct PostHogProperties<'a> {
    #[serde(rename = "$process_person_profile")]
    process_person_profile: bool,
    #[serde(rename = "$geoip_disable")]
    geoip_disable: bool,
    application: &'static str,
    source: &'static str,
    version: &'a str,
    build: &'a str,
}

#[derive(Serialize)]
struct PostHogPayload<'a> {
    api_key: &'a str,
    event: &'a str,
    distinct_id: &'a str,
    timestamp: &'a str,
    properties: PostHogProperties<'a>,
}

/// Network transport for sending one anonymous usage event.
pub trait TelemetryTransport: Send + Sync {
    /// Deliver `event` to the configured endpoint.
    ///
    /// # Errors
    /// Returns an error when the HTTP request fails or receives a non-2xx code.
    fn capture(&self, event: &TelemetryEvent) -> Result<(), TelemetryError>;
}

#[derive(Clone, Debug)]
pub struct PostHogTelemetryTransport {
    endpoint: String,
    allow_http_loopback: bool,
}

impl PostHogTelemetryTransport {
    #[must_use]
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            allow_http_loopback: false,
        }
    }

    #[cfg(test)]
    #[must_use]
    fn with_http_loopback(mut self) -> Self {
        self.allow_http_loopback = true;
        self
    }

    fn encode_payload(event: &TelemetryEvent) -> Result<Vec<u8>, TelemetryError> {
        let payload = PostHogPayload {
            api_key: &event.project_token,
            event: &event.name,
            distinct_id: &event.distinct_id,
            timestamp: &event.timestamp,
            properties: PostHogProperties {
                process_person_profile: false,
                geoip_disable: true,
                application: "ghosthub",
                source: "native_app",
                version: &event.version,
                build: &event.build,
            },
        };
        serde_json::to_vec(&payload)
            .map_err(|error| TelemetryError::new(format!("encode telemetry payload: {error}")))
    }
}

impl TelemetryTransport for PostHogTelemetryTransport {
    fn capture(&self, event: &TelemetryEvent) -> Result<(), TelemetryError> {
        let parsed = Url::parse(&self.endpoint)
            .map_err(|_| TelemetryError::new("invalid telemetry endpoint URL"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| TelemetryError::new("telemetry endpoint URL missing host"))?;
        match parsed.scheme() {
            "https" => {}
            "http"
                if self.allow_http_loopback
                    && matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1") => {}
            _ => return Err(TelemetryError::new("telemetry endpoint must use HTTPS")),
        }

        let body = Self::encode_payload(event)?;
        let uri: Uri = parsed
            .as_str()
            .parse()
            .map_err(|_| TelemetryError::new("invalid telemetry URI"))?;
        let allow_http_loopback = self.allow_http_loopback;

        RUSTLS_PROVIDER.call_once(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| TelemetryError::new(format!("telemetry runtime: {error}")))?;
        runtime.block_on(async move {
            tokio::time::timeout(REQUEST_TIMEOUT, async move {
                let builder =
                    HttpsConnectorBuilder::new()
                        .with_native_roots()
                        .map_err(|error| {
                            TelemetryError::new(format!("load TLS certificates: {error}"))
                        })?;
                let connector = if allow_http_loopback {
                    builder.https_or_http().enable_http1().build()
                } else {
                    builder.https_only().enable_http1().build()
                };
                let client = Client::builder(TokioExecutor::new()).build(connector);
                let request = http::Request::builder()
                    .method(Method::POST)
                    .uri(&uri)
                    .header(CONTENT_TYPE, "application/json")
                    .header(USER_AGENT, "Ghosthub-Telemetry")
                    .body(Full::new(Bytes::from(body)))
                    .map_err(|error| {
                        TelemetryError::new(format!("build telemetry request: {error}"))
                    })?;
                let response = client
                    .request(request)
                    .await
                    .map_err(|error| TelemetryError::new(format!("send telemetry: {error}")))?;
                let status = response.status();
                let _ = response.into_body().collect().await;
                if status.is_success() {
                    Ok(())
                } else {
                    Err(TelemetryError::new(format!(
                        "telemetry endpoint returned HTTP {}",
                        status.as_u16()
                    )))
                }
            })
            .await
            .map_err(|_| TelemetryError::new("telemetry request timed out"))?
        })
    }
}

pub struct TelemetryReporter<
    S: TelemetryStateStore = FileTelemetryStateStore,
    T: TelemetryTransport = PostHogTelemetryTransport,
> {
    configuration: TelemetryConfiguration,
    store: S,
    transport: T,
}

impl TelemetryReporter<FileTelemetryStateStore, PostHogTelemetryTransport> {
    #[must_use]
    pub fn live(configuration: TelemetryConfiguration, state_root: &Path) -> Self {
        let transport = PostHogTelemetryTransport::new(configuration.endpoint.clone());
        Self {
            configuration,
            store: FileTelemetryStateStore::new(state_root),
            transport,
        }
    }
}

impl<S: TelemetryStateStore, T: TelemetryTransport> TelemetryReporter<S, T> {
    #[must_use]
    pub const fn with_parts(configuration: TelemetryConfiguration, store: S, transport: T) -> Self {
        Self {
            configuration,
            store,
            transport,
        }
    }

    /// Record at most one anonymous `"application active"` event per UTC day
    /// when `sharing_enabled` is true. Returns `Ok(true)` if an event was
    /// captured and sent, `Ok(false)` if disabled or already reported today.
    ///
    /// # Errors
    /// Returns an error if state persistence or transport fails.
    pub fn record_application_active(
        &self,
        sharing_enabled: bool,
        at: SystemTime,
    ) -> Result<bool, TelemetryError> {
        if !sharing_enabled {
            return Ok(false);
        }
        let (utc_day, timestamp) = format_utc_day_and_rfc3339(at);
        let Some(installation_id) = self.store.claim_active_day(&utc_day)? else {
            return Ok(false);
        };
        let event = TelemetryEvent {
            project_token: self.configuration.project_token.clone(),
            name: APPLICATION_ACTIVE_EVENT.to_owned(),
            distinct_id: installation_id.to_ascii_lowercase(),
            timestamp,
            version: self.configuration.version.clone(),
            build: self.configuration.build.clone(),
        };
        self.transport.capture(&event)?;
        Ok(true)
    }
}

/// Format `YYYY-MM-DD` in UTC for daily deduplication.
#[must_use]
pub fn utc_day_string(at: SystemTime) -> String {
    format_utc_day_and_rfc3339(at).0
}

fn format_utc_day_and_rfc3339(at: SystemTime) -> (String, String) {
    let seconds = at
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let days = (seconds / 86_400).cast_signed();
    let secs_of_day = seconds % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    let utc_day = format!("{year:04}-{month:02}-{day:02}");
    let timestamp = format!("{utc_day}T{hour:02}:{minute:02}:{second:02}Z");
    (utc_day, timestamp)
}

/// Howard Hinnant's civil-from-days algorithm converting days since 1970-01-01
/// into `(year, month, day)`.
const fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097).cast_unsigned();
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe.cast_signed() + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    #[allow(clippy::cast_possible_truncation)]
    (year, m as u32, d as u32)
}

fn generate_uuid_v4() -> Result<String, TelemetryError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| TelemetryError::new(format!("generate installation ID: {error}")))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{}-{}-{}-{}-{}",
        hex::encode(&bytes[0..4]),
        hex::encode(&bytes[4..6]),
        hex::encode(&bytes[6..8]),
        hex::encode(&bytes[8..10]),
        hex::encode(&bytes[10..16]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::Arc;

    #[derive(Default)]
    struct RecordingTransport {
        events: Mutex<Vec<TelemetryEvent>>,
    }

    impl TelemetryTransport for Arc<RecordingTransport> {
        fn capture(&self, event: &TelemetryEvent) -> Result<(), TelemetryError> {
            self.events.lock().unwrap().push(event.clone());
            Ok(())
        }
    }

    fn test_config(endpoint: &str) -> TelemetryConfiguration {
        TelemetryConfiguration {
            project_token: POSTHOG_PROJECT_TOKEN.to_owned(),
            endpoint: endpoint.to_owned(),
            version: "0.15.0".to_owned(),
            build: "abc1234".to_owned(),
        }
    }

    #[test]
    fn live_configuration_suppresses_development_builds_and_env_opt_outs() {
        let dev = BuildInfo::new(
            "0.15.0",
            Some("abc1234".into()),
            UpdateChannel::Development,
            "linux",
            "amd64",
            None,
            None,
        );
        let stable = BuildInfo::new(
            "0.15.0",
            Some("abc1234".into()),
            UpdateChannel::Stable,
            "linux",
            "amd64",
            None,
            None,
        );
        let empty = BTreeMap::new();
        assert!(TelemetryConfiguration::live(&dev, &empty).is_none());
        let live = TelemetryConfiguration::live(&stable, &empty).expect("stable build enables");
        assert_eq!(live.version, "0.15.0");
        assert_eq!(live.build, "abc1234");

        for key in ["TELEMETRY_ENABLED", "GHOSTHUB_TELEMETRY_ENABLED"] {
            let mut disabled = BTreeMap::new();
            disabled.insert(key.to_owned(), " 0 ".to_owned());
            assert!(TelemetryConfiguration::live(&stable, &disabled).is_none());
        }
    }

    #[test]
    fn reporter_respects_opt_out_and_deduplicates_per_utc_day() {
        let root = tempfile::tempdir().unwrap();
        let store = FileTelemetryStateStore::new(root.path());
        let transport = Arc::new(RecordingTransport::default());
        let reporter = TelemetryReporter::with_parts(
            test_config(POSTHOG_ENDPOINT),
            store.clone(),
            Arc::clone(&transport),
        );

        let day1 = UNIX_EPOCH + Duration::from_hours(490_896); // 2026-01-01T00:00:00Z
        let day1_later = day1 + Duration::from_hours(1);
        let day2 = day1 + Duration::from_hours(24);

        // Opt-out must neither write state nor send events.
        assert!(!reporter.record_application_active(false, day1).unwrap());
        assert!(!store.file_path().exists());
        assert!(transport.events.lock().unwrap().is_empty());

        // First enabled activation on day 1 sends once.
        assert!(reporter.record_application_active(true, day1).unwrap());
        assert!(
            !reporter
                .record_application_active(true, day1_later)
                .unwrap()
        );
        // Next UTC day sends again with the same installation ID.
        assert!(reporter.record_application_active(true, day2).unwrap());

        let events = transport.events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].name, "application active");
        assert_eq!(events[0].timestamp, "2026-01-01T00:00:00Z");
        assert_eq!(events[1].timestamp, "2026-01-02T00:00:00Z");
        assert_eq!(events[0].distinct_id, events[1].distinct_id);
        assert_eq!(events[0].distinct_id.len(), 36);
    }

    #[test]
    fn posthog_transport_posts_expected_json_contract_and_rejects_non_https_remote() {
        let remote_http = PostHogTelemetryTransport::new("http://example.com/i/v0/e/");
        let sample = TelemetryEvent {
            project_token: POSTHOG_PROJECT_TOKEN.to_owned(),
            name: APPLICATION_ACTIVE_EVENT.to_owned(),
            distinct_id: "11111111-2222-4333-8444-555555555555".to_owned(),
            timestamp: "2026-01-01T00:00:00Z".to_owned(),
            version: "0.15.0".to_owned(),
            build: "abc1234".to_owned(),
        };
        assert!(remote_http.capture(&sample).is_err());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = vec![0_u8; 4096];
            let read = stream.read(&mut request).unwrap();
            request.truncate(read);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            String::from_utf8(request).unwrap()
        });

        let transport =
            PostHogTelemetryTransport::new(format!("http://{addr}/i/v0/e/")).with_http_loopback();
        transport.capture(&sample).unwrap();

        let raw_request = server.join().unwrap();
        let (_, body) = raw_request
            .split_once("\r\n\r\n")
            .expect("HTTP request body");
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["api_key"], POSTHOG_PROJECT_TOKEN);
        assert_eq!(parsed["event"], "application active");
        assert_eq!(parsed["distinct_id"], sample.distinct_id);
        assert_eq!(parsed["properties"]["$process_person_profile"], false);
        assert_eq!(parsed["properties"]["$geoip_disable"], true);
        assert_eq!(parsed["properties"]["application"], "ghosthub");
        assert_eq!(parsed["properties"]["source"], "native_app");
        assert_eq!(parsed["properties"]["version"], "0.15.0");
        assert_eq!(parsed["properties"]["build"], "abc1234");
    }
}
