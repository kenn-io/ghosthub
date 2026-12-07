//! Owner-private (`0600`) atomic persistence for T3 Code session cookies
//! (`t3-sessions.json`) and watched threads (`t3-watchlist.json`).

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use model::t3::{T3ThreadSummary, WatchedT3Thread, normalize_host_key};
use serde::{Deserialize, Serialize};

use crate::t3::protocol::{
    days_from_civil, format_unix_secs_rfc3339, parse_rfc3339_utc_secs, random_uuid_v4,
};

/// Atomically writes sensitive local state files (`t3-sessions.json`,
/// `t3-watchlist.json`) by creating a `0600` exclusive temp file before any
/// bytes are written, syncing it, and atomically renaming it into place.
///
/// # Errors
/// Returns an I/O error if the directory, temp file, write, sync, or rename fails.
pub fn write_private_atomically(path: &Path, data: &[u8]) -> io::Result<()> {
    let Some(directory) = path.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "target path has no parent directory",
        ));
    };
    create_private_dir(directory)?;

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state");
    let temp_path = directory.join(format!(".{file_name}.{}.tmp", random_uuid_v4()));

    let write_result = (|| -> io::Result<()> {
        let mut file = open_private_temp_file(&temp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        replace_file(&temp_path, path)?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    write_result
}

fn create_private_dir(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(directory)
    }
}

fn open_private_temp_file(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}

fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::windows_system::replace_file_atomically(from, to)
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
}

/// Persisted T3 Code browser-session cookie scoped to one `(hostKey, routeIdentity, environmentID)`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct T3SessionCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub is_secure: bool,
    #[serde(default, rename = "isHTTPOnly")]
    pub is_http_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
}

impl T3SessionCookie {
    #[must_use]
    pub fn cookie_header_value(&self) -> String {
        format!("{}={}", self.name, self.value)
    }

    #[must_use]
    pub fn is_expired(&self, now: SystemTime) -> bool {
        let Some(expires_at) = self.expires_at.as_deref() else {
            return false;
        };
        let Some(expires_secs) = parse_rfc3339_utc_secs(expires_at) else {
            return false;
        };
        let now_secs = i64::try_from(
            now.duration_since(UNIX_EPOCH)
                .unwrap_or(Duration::ZERO)
                .as_secs(),
        )
        .unwrap_or(0);
        expires_secs <= now_secs
    }

    /// Parses one or more HTTP `Set-Cookie` header values, preferring a cookie
    /// whose name starts with `t3_session` and falling back to the first cookie.
    #[must_use]
    pub fn parse_set_cookie_headers<'a>(
        headers: impl IntoIterator<Item = &'a str>,
        origin_host: &str,
        now: SystemTime,
    ) -> Option<Self> {
        let mut parsed = Vec::new();
        for header in headers {
            if let Some(cookie) = parse_single_set_cookie(header, origin_host, now) {
                parsed.push(cookie);
            }
        }
        parsed
            .iter()
            .find(|cookie| cookie.name.starts_with("t3_session"))
            .cloned()
            .or_else(|| parsed.into_iter().next())
    }
}

fn parse_single_set_cookie(
    header: &str,
    origin_host: &str,
    now: SystemTime,
) -> Option<T3SessionCookie> {
    let mut segments = header.split(';');
    let pair = segments.next()?.trim();
    let (name, value) = pair.split_once('=')?;
    let name = name.trim();
    let value = value.trim();
    if name.is_empty() {
        return None;
    }

    let mut domain = origin_host.to_owned();
    let mut path = "/".to_owned();
    let mut expires_at: Option<String> = None;
    let mut max_age_applied = false;
    let mut is_secure = false;
    let mut is_http_only = false;

    for raw_attr in segments {
        let attr = raw_attr.trim();
        if attr.is_empty() {
            continue;
        }
        if let Some((key, val)) = attr.split_once('=') {
            let key = key.trim();
            let val = val.trim();
            if key.eq_ignore_ascii_case("domain") && !val.is_empty() {
                val.trim_start_matches('.').clone_into(&mut domain);
            } else if key.eq_ignore_ascii_case("path") && !val.is_empty() {
                val.clone_into(&mut path);
            } else if key.eq_ignore_ascii_case("max-age") {
                if let Ok(seconds) = val.parse::<i64>() {
                    let now_secs = i64::try_from(
                        now.duration_since(UNIX_EPOCH)
                            .unwrap_or(Duration::ZERO)
                            .as_secs(),
                    )
                    .unwrap_or(0);
                    let target = if seconds <= 0 {
                        0
                    } else {
                        now_secs.saturating_add(seconds)
                    };
                    expires_at = Some(format_unix_secs_rfc3339(target));
                    max_age_applied = true;
                }
            } else if key.eq_ignore_ascii_case("expires")
                && !max_age_applied
                && let Some(secs) = parse_http_date_secs(val)
            {
                expires_at = Some(format_unix_secs_rfc3339(secs));
            }
        } else if attr.eq_ignore_ascii_case("secure") {
            is_secure = true;
        } else if attr.eq_ignore_ascii_case("httponly") {
            is_http_only = true;
        }
    }

    Some(T3SessionCookie {
        name: name.to_owned(),
        value: value.to_owned(),
        domain,
        path,
        expires_at,
        is_secure,
        is_http_only,
        route_identity: None,
        environment_id: None,
    })
}

/// Parses RFC 7231 IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) into Unix seconds.
fn parse_http_date_secs(raw: &str) -> Option<i64> {
    let after_day = raw.split_once(',').map_or(raw, |(_, rest)| rest).trim();
    let parts: Vec<&str> = after_day.split_whitespace().collect();
    if parts.len() < 4 {
        return None;
    }
    let day: u32 = parts[0].parse().ok()?;
    let month = match parts[1].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[2].parse().ok()?;
    let mut time_parts = parts[3].split(':');
    let hour: i64 = time_parts.next()?.parse().ok()?;
    let minute: i64 = time_parts.next()?.parse().ok()?;
    let second: i64 = time_parts.next()?.parse().ok()?;
    if time_parts.next().is_some() || hour >= 24 || minute >= 60 || second >= 60 {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredCookieOwnership {
    pub route_identity: Option<String>,
    pub environment_id: Option<String>,
}

/// Durable, owner-private (`0600`) store for T3 Code session cookies under
/// `<state_root>/t3-sessions.json`.
pub struct T3SessionCookieStore {
    file_path: PathBuf,
    lock: Mutex<()>,
}

impl T3SessionCookieStore {
    #[must_use]
    pub fn new(file_path: PathBuf) -> Self {
        Self {
            file_path,
            lock: Mutex::new(()),
        }
    }

    #[must_use]
    pub fn in_state_root(state_root: &Path) -> Self {
        Self::new(state_root.join("t3-sessions.json"))
    }

    #[must_use]
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    #[must_use]
    pub fn stored_ownership(&self, host_key: &str) -> Option<StoredCookieOwnership> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let map = self.read_map()?;
        let stored = map.get(&normalize_host_key(host_key))?;
        Some(StoredCookieOwnership {
            route_identity: stored.route_identity.clone(),
            environment_id: stored.environment_id.clone(),
        })
    }

    #[must_use]
    pub fn load_cookie(
        &self,
        host_key: &str,
        expected_route_identity: &str,
        expected_environment_id: &str,
        now: SystemTime,
    ) -> Option<T3SessionCookie> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let map = self.read_map()?;
        let stored = map.get(&normalize_host_key(host_key))?;
        let stored_route = stored
            .route_identity
            .as_deref()
            .filter(|value| !value.is_empty())?;
        let stored_env = stored
            .environment_id
            .as_deref()
            .filter(|value| !value.is_empty())?;
        if stored_route != expected_route_identity || stored_env != expected_environment_id {
            return None;
        }
        if stored.is_expired(now) {
            return None;
        }
        Some(stored.clone())
    }

    pub fn save_cookie(
        &self,
        mut cookie: T3SessionCookie,
        host_key: &str,
        route_identity: &str,
        environment_id: &str,
    ) {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut map = self.read_map().unwrap_or_default();
        cookie.route_identity = Some(route_identity.to_owned());
        cookie.environment_id = Some(environment_id.to_owned());
        map.insert(normalize_host_key(host_key), cookie);
        self.write_map(&map);
    }

    pub fn remove_cookie(&self, host_key: &str) {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mut map) = self.read_map() else {
            return;
        };
        if map.remove(&normalize_host_key(host_key)).is_some() {
            self.write_map(&map);
        }
    }

    pub fn remove_cookie_if_matching(
        &self,
        host_key: &str,
        route_identity: &str,
        environment_id: &str,
    ) {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mut map) = self.read_map() else {
            return;
        };
        let key = normalize_host_key(host_key);
        let matches = map.get(&key).is_some_and(|stored| {
            stored.route_identity.as_deref() == Some(route_identity)
                && stored.environment_id.as_deref() == Some(environment_id)
        });
        if matches {
            map.remove(&key);
            self.write_map(&map);
        }
    }

    fn read_map(&self) -> Option<BTreeMap<String, T3SessionCookie>> {
        let bytes = fs::read(&self.file_path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write_map(&self, map: &BTreeMap<String, T3SessionCookie>) {
        if let Ok(bytes) = serde_json::to_vec_pretty(map) {
            let _ = write_private_atomically(&self.file_path, &bytes);
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct WatchedThreadWire {
    host_key: String,
    #[serde(rename = "environmentID")]
    environment_id: String,
    #[serde(rename = "threadID")]
    thread_id: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    last_opened_at: String,
}

impl From<&WatchedT3Thread> for WatchedThreadWire {
    fn from(entry: &WatchedT3Thread) -> Self {
        Self {
            host_key: entry.host_key.clone(),
            environment_id: entry.environment_id.clone(),
            thread_id: entry.thread_id.clone(),
            title: entry.title.clone(),
            project_name: entry.project_name.clone(),
            branch: entry.branch.clone(),
            last_opened_at: entry.last_opened_at.clone(),
        }
    }
}

impl From<WatchedThreadWire> for WatchedT3Thread {
    fn from(wire: WatchedThreadWire) -> Self {
        Self::new(
            &wire.host_key,
            wire.environment_id,
            wire.thread_id,
            &wire.title,
            wire.project_name.as_deref(),
            wire.branch.as_deref(),
            wire.last_opened_at,
        )
    }
}

#[derive(Deserialize, Serialize)]
struct WatchlistEnvelope {
    version: u32,
    threads: Vec<WatchedThreadWire>,
}

struct WatchlistWriterState {
    loaded: bool,
    threads: Vec<WatchedT3Thread>,
}

/// Durable, owner-private (`0600`) store for T3 Code threads explicitly watched
/// in Ghosthub's sidebar under `<state_root>/t3-watchlist.json`.
///
/// Snapshot readers read from `published` without touching disk or waiting on
/// `write_lock` while mutations serialize atomic disk writes.
pub struct T3WatchlistStore {
    file_path: PathBuf,
    published: RwLock<Arc<Vec<WatchedT3Thread>>>,
    write_lock: Mutex<WatchlistWriterState>,
}

impl T3WatchlistStore {
    #[must_use]
    pub fn new(file_path: PathBuf) -> Self {
        Self {
            file_path,
            published: RwLock::new(Arc::new(Vec::new())),
            write_lock: Mutex::new(WatchlistWriterState {
                loaded: false,
                threads: Vec::new(),
            }),
        }
    }

    #[must_use]
    pub fn in_state_root(state_root: &Path) -> Self {
        Self::new(state_root.join("t3-watchlist.json"))
    }

    #[must_use]
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// Returns the latest published in-memory watched-thread snapshot without
    /// performing disk I/O or waiting on any in-progress storage write.
    #[must_use]
    pub fn snapshot(&self) -> Vec<WatchedT3Thread> {
        self.published
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .clone()
    }

    /// Loads `t3-watchlist.json` from disk on first call and publishes the
    /// result into memory. Intended for background startup hydration or
    /// direct synchronous callers.
    #[must_use]
    pub fn load_from_disk_if_needed(&self) -> Vec<WatchedT3Thread> {
        let mut guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_loaded_locked(&mut guard);
        guard.threads.clone()
    }

    #[must_use]
    pub fn all_watched(&self) -> Vec<WatchedT3Thread> {
        self.load_from_disk_if_needed()
    }

    /// Watches or updates a thread entry. Returns `(changed, updated_list)`.
    /// Mirrors Swift's 60-second timestamp debounce so repeated clicks within a
    /// minute do not churn disk writes or notifications unless metadata changed.
    pub fn watch(&self, entry: WatchedT3Thread) -> (bool, Vec<WatchedT3Thread>) {
        let mut guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_loaded_locked(&mut guard);
        if let Some(existing) = guard
            .threads
            .iter_mut()
            .find(|item| item.matches(&entry.host_key, &entry.environment_id, &entry.thread_id))
        {
            let metadata_changed = existing.title != entry.title
                || (entry.project_name.is_some() && existing.project_name != entry.project_name)
                || (entry.branch.is_some() && existing.branch != entry.branch);
            let delta_secs = timestamp_delta_secs(&existing.last_opened_at, &entry.last_opened_at);
            if !metadata_changed && delta_secs < 60 {
                return (false, guard.threads.clone());
            }
            existing.title = entry.title;
            if let Some(project) = entry.project_name {
                existing.project_name = Some(project);
            }
            if let Some(branch) = entry.branch {
                existing.branch = Some(branch);
            }
            if entry.last_opened_at > existing.last_opened_at {
                existing.last_opened_at = entry.last_opened_at;
            }
            let updated = guard.threads.clone();
            self.publish_and_save_locked(&updated);
            return (metadata_changed, updated);
        }
        guard.threads.push(entry);
        let updated = guard.threads.clone();
        self.publish_and_save_locked(&updated);
        (true, updated)
    }

    /// Removes one watched thread from Ghosthub's watchlist without modifying T3 Code.
    pub fn remove(
        &self,
        host_key: &str,
        environment_id: &str,
        thread_id: &str,
    ) -> (bool, Vec<WatchedT3Thread>) {
        let mut guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_loaded_locked(&mut guard);
        let before = guard.threads.len();
        guard
            .threads
            .retain(|entry| !entry.matches(host_key, environment_id, thread_id));
        if guard.threads.len() == before {
            return (false, guard.threads.clone());
        }
        let updated = guard.threads.clone();
        self.publish_and_save_locked(&updated);
        (true, updated)
    }

    /// Refreshes cached display metadata (title, project, branch) for watched
    /// threads on `host_key` without reordering or adding new watches.
    pub fn refresh_metadata(
        &self,
        host_key: &str,
        catalog: &[T3ThreadSummary],
    ) -> Option<Vec<WatchedT3Thread>> {
        let mut live_by_identity: HashMap<(&str, &str), &T3ThreadSummary> = HashMap::new();
        for thread in catalog {
            live_by_identity
                .entry((thread.environment_id.as_str(), thread.thread_id.as_str()))
                .or_insert(thread);
        }
        let resolved_host_key = normalize_host_key(host_key);

        let mut guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_loaded_locked(&mut guard);
        let mut modified = false;
        for entry in guard
            .threads
            .iter_mut()
            .filter(|entry| entry.host_key == resolved_host_key)
        {
            let Some(live) = live_by_identity
                .get(&(entry.environment_id.as_str(), entry.thread_id.as_str()))
                .copied()
            else {
                continue;
            };
            if entry.title != live.title {
                entry.title.clone_from(&live.title);
                modified = true;
            }
            if let Some(project) = &live.project_name
                && entry.project_name.as_deref() != Some(project.as_str())
            {
                entry.project_name = Some(project.clone());
                modified = true;
            }
            if let Some(branch) = &live.branch
                && entry.branch.as_deref() != Some(branch.as_str())
            {
                entry.branch = Some(branch.clone());
                modified = true;
            }
        }
        if !modified {
            return None;
        }
        let updated = guard.threads.clone();
        self.publish_and_save_locked(&updated);
        Some(updated)
    }

    fn ensure_loaded_locked(&self, state: &mut WatchlistWriterState) {
        if state.loaded {
            return;
        }
        let loaded = fs::read(&self.file_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<WatchlistEnvelope>(&bytes).ok())
            .map(|envelope| {
                envelope
                    .threads
                    .into_iter()
                    .map(WatchedT3Thread::from)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        state.loaded = true;
        state.threads.clone_from(&loaded);
        *self
            .published
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(loaded);
    }

    fn publish_and_save_locked(&self, threads: &[WatchedT3Thread]) {
        *self
            .published
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(threads.to_vec());
        let envelope = WatchlistEnvelope {
            version: 1,
            threads: threads.iter().map(WatchedThreadWire::from).collect(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&envelope) {
            let _ = write_private_atomically(&self.file_path, &bytes);
        }
    }
}

fn timestamp_delta_secs(previous: &str, next: &str) -> i64 {
    let (Some(prev_secs), Some(next_secs)) = (
        parse_rfc3339_utc_secs(previous),
        parse_rfc3339_utc_secs(next),
    ) else {
        return 60;
    };
    next_secs.saturating_sub(prev_secs)
}
