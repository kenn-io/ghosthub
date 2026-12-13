//! Workspace-level T3 Code discovery, watchlist projection, cross-host Finder
//! ranking, and thread lifecycle operations (`settle`, `create`, `prepare`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use config::{
    SidebarT3ThreadVisibility, T3CodePreferences, T3DesktopClientSettingsReader,
    T3ResolvedAppearancePayload,
};
use host::t3::{
    ReleasedT3Tunnel, RetiredT3Host, T3CommandHost, T3DiscoveryResult, T3HostEndpointManager,
    T3PreparedEndpoint, T3SearchTarget, T3SshHostContext, T3ViewLease, T3WatchlistStore,
    format_utc_rfc3339,
};
use model::DiagnosticKind;
use model::t3::{
    T3HostCatalog, T3ProjectSummary, T3ServerSearchHit, T3ServerSearchResult, T3ThreadFinderItem,
    T3ThreadFinderModel, T3ThreadSummary, WatchedT3Thread, host_key_for_host, normalize_host_key,
};

use crate::{
    CancellationToken, HostConnectionState, HostDiagnostic, HostItem, Ordering, Runtime, Scene,
    SceneId, Workspace, WorkspaceError, current_remote_context, lock_live_navigation,
    next_operation_id,
};

/// Canonical T3 Code host key shared by workspace and UI layers.
#[must_use]
pub fn t3_host_key(host_id: &str) -> String {
    host_key_for_host(host_id == "local", host_id)
}

#[derive(Clone, Debug, Default)]
pub(crate) struct HostT3State {
    pub(crate) available: bool,
    pub(crate) environment_id: Option<String>,
    pub(crate) server_origin: Option<String>,
    pub(crate) threads: Vec<T3ThreadSummary>,
    pub(crate) projects: Vec<T3ProjectSummary>,
    pub(crate) diagnostic: Option<HostDiagnostic>,
}

#[derive(Default)]
struct T3HostsState {
    hosts: HashMap<String, HostT3State>,
    versions: HashMap<String, u64>,
    last_published_discovery_sequence: HashMap<String, u64>,
    published_routes: HashMap<String, String>,
    active_ops: HashMap<u64, (SceneId, CancellationToken)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DiscoveryPublishOutcome {
    Published,
    AlreadyPublished,
    Superseded,
}

struct SceneT3OpGuard<'a> {
    state: &'a State,
    op_id: u64,
    cancellation: CancellationToken,
}

impl Drop for SceneT3OpGuard<'_> {
    fn drop(&mut self) {
        self.state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active_ops
            .remove(&self.op_id);
    }
}

pub(crate) fn cancel_scene(scene: &Scene) {
    let tokens: Vec<CancellationToken> = {
        let mut inner = scene
            .runtime
            .t3
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ids: Vec<u64> = inner
            .active_ops
            .iter()
            .filter_map(|(id, (owner, _))| (*owner == scene.id).then_some(*id))
            .collect();
        ids.into_iter()
            .filter_map(|id| inner.active_ops.remove(&id).map(|(_, token)| token))
            .collect()
    };
    for token in tokens {
        token.cancel();
    }
}

/// Process-wide T3 Code state owned by `Runtime`.
pub(crate) struct State {
    endpoints: Option<Arc<T3HostEndpointManager>>,
    watchlist: Option<Arc<T3WatchlistStore>>,
    watchlist_sync_lock: Mutex<()>,
    browser_exposed_leases: Mutex<HashMap<String, T3ViewLease>>,
    discovery_generation: std::sync::atomic::AtomicU64,
    inner: Mutex<T3HostsState>,
}

impl State {
    #[must_use]
    pub(crate) fn disabled() -> Self {
        Self {
            endpoints: None,
            watchlist: None,
            watchlist_sync_lock: Mutex::new(()),
            browser_exposed_leases: Mutex::new(HashMap::new()),
            discovery_generation: std::sync::atomic::AtomicU64::new(0),
            inner: Mutex::new(T3HostsState::default()),
        }
    }

    #[must_use]
    pub(crate) fn under(state_root: &str) -> Self {
        let root = Path::new(state_root);
        Self {
            endpoints: Some(Arc::new(T3HostEndpointManager::in_state_root(root))),
            watchlist: Some(Arc::new(T3WatchlistStore::in_state_root(root))),
            watchlist_sync_lock: Mutex::new(()),
            browser_exposed_leases: Mutex::new(HashMap::new()),
            discovery_generation: std::sync::atomic::AtomicU64::new(0),
            inner: Mutex::new(T3HostsState::default()),
        }
    }

    #[must_use]
    pub(crate) fn with_components(
        endpoints: Arc<T3HostEndpointManager>,
        watchlist: Arc<T3WatchlistStore>,
    ) -> Self {
        Self {
            endpoints: Some(endpoints),
            watchlist: Some(watchlist),
            watchlist_sync_lock: Mutex::new(()),
            browser_exposed_leases: Mutex::new(HashMap::new()),
            discovery_generation: std::sync::atomic::AtomicU64::new(0),
            inner: Mutex::new(T3HostsState::default()),
        }
    }

    #[must_use]
    pub(crate) fn discovery_generation(&self) -> u64 {
        self.discovery_generation.load(Ordering::Acquire)
    }

    pub(crate) fn retain_browser_exposed_lease(&self, lease: T3ViewLease) {
        let origin = lease.origin().as_str().to_owned();
        self.browser_exposed_leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(origin)
            .or_insert(lease);
    }

    pub(crate) fn endpoints(&self) -> Option<&Arc<T3HostEndpointManager>> {
        self.endpoints.as_ref()
    }

    pub(crate) fn watchlist(&self) -> Option<&Arc<T3WatchlistStore>> {
        self.watchlist.as_ref()
    }

    pub(crate) fn host_snapshot(&self, host_id: &str) -> Option<HostT3State> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hosts
            .get(host_id)
            .cloned()
    }

    pub(crate) fn host_version(&self, host_id: &str) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .versions
            .get(host_id)
            .copied()
            .unwrap_or(0)
    }

    /// Records a published remote SSH route identity for `host_id`. When the
    /// route changed from a previously published identity, clears cached T3
    /// inventory, bumps the host's lifecycle version, and atomically invalidates
    /// the host's endpoint lifecycle in memory; returns a deferred teardown
    /// handle so the caller can stop the old tunnel and clear cookies outside
    /// hot locks.
    pub(crate) fn note_remote_route(
        &self,
        host_id: &str,
        route_identity: &str,
    ) -> Option<RetiredT3Host> {
        let changed = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = inner
                .published_routes
                .get(host_id)
                .is_some_and(|prev| prev != route_identity);
            inner
                .published_routes
                .insert(host_id.to_owned(), route_identity.to_owned());
            if changed {
                inner.hosts.remove(host_id);
                let version = inner.versions.entry(host_id.to_owned()).or_insert(0);
                *version = version.wrapping_add(1);
            }
            changed
        };
        if changed {
            let host_key = host_key_for_host(host_id == "local", host_id);
            self.endpoints
                .as_ref()
                .map(|endpoints| endpoints.begin_retire_host(&host_key))
        } else {
            None
        }
    }

    fn register_scene_operation(
        &self,
        scene: &Scene,
    ) -> Result<SceneT3OpGuard<'_>, WorkspaceError> {
        let _nav = lock_live_navigation(scene)?;
        let op_id = next_operation_id(&scene.runtime);
        let cancellation = CancellationToken::new();
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Re-check `scene.closed` under `self.inner` so registration cannot
        // race past `cancel_scene` after `release_scene` sets `scene.closed`.
        if scene.closed.load(Ordering::Acquire) {
            return Err(WorkspaceError::new(
                "the scene closed before this operation could start",
            ));
        }
        inner
            .active_ops
            .insert(op_id, (scene.id, cancellation.clone()));
        drop(inner);
        Ok(SceneT3OpGuard {
            state: self,
            op_id,
            cancellation,
        })
    }

    /// Atomically publishes a discovery result if the host's mutation/lifecycle
    /// version, published remote route, and monotonic flight sequence allow it.
    pub(crate) fn apply_discovery_result_if_current(
        &self,
        host_id: &str,
        host_key: &str,
        expected_version: u64,
        expected_remote_route: Option<&str>,
        discovery_sequence: u64,
        result: &T3DiscoveryResult,
    ) -> DiscoveryPublishOutcome {
        if matches!(result, T3DiscoveryResult::Failure(message) if message == "Cancelled.") {
            // Internal fencing/retirement aborts must never overwrite a
            // host's cached availability or surface a "Cancelled." error.
            return DiscoveryPublishOutcome::Superseded;
        }
        let should_sync_watchlist = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let current_version = inner.versions.get(host_id).copied().unwrap_or(0);
            if current_version != expected_version {
                return DiscoveryPublishOutcome::Superseded;
            }
            if let Some(expected_route) = expected_remote_route
                && inner
                    .published_routes
                    .get(host_id)
                    .is_some_and(|current| current != expected_route)
            {
                return DiscoveryPublishOutcome::Superseded;
            }
            let last_published = inner
                .last_published_discovery_sequence
                .get(host_id)
                .copied()
                .unwrap_or(0);
            if discovery_sequence == 0 || discovery_sequence < last_published {
                return DiscoveryPublishOutcome::Superseded;
            }
            if discovery_sequence == last_published {
                return DiscoveryPublishOutcome::AlreadyPublished;
            }
            let mut sync_watchlist = false;
            match result {
                T3DiscoveryResult::Available {
                    threads,
                    server_origin,
                    environment_id,
                    projects,
                } => {
                    inner.hosts.insert(
                        host_id.to_owned(),
                        HostT3State {
                            available: true,
                            environment_id: environment_id.clone(),
                            server_origin: server_origin.clone(),
                            threads: threads.clone(),
                            projects: projects.clone(),
                            diagnostic: None,
                        },
                    );
                    sync_watchlist = true;
                }
                T3DiscoveryResult::Unavailable => {
                    inner.hosts.insert(
                        host_id.to_owned(),
                        HostT3State {
                            available: false,
                            environment_id: None,
                            server_origin: None,
                            threads: Vec::new(),
                            projects: Vec::new(),
                            diagnostic: None,
                        },
                    );
                }
                T3DiscoveryResult::Failure(message) => {
                    let entry = inner.hosts.entry(host_id.to_owned()).or_default();
                    entry.available = false;
                    entry.diagnostic = Some(HostDiagnostic::new(
                        DiagnosticKind::Transport,
                        message.clone(),
                    ));
                }
            }
            inner
                .last_published_discovery_sequence
                .insert(host_id.to_owned(), discovery_sequence);
            sync_watchlist
        };
        if should_sync_watchlist {
            self.discovery_generation.fetch_add(1, Ordering::Release);
            self.sync_watchlist_metadata_from_latest(host_id, host_key);
        }
        DiscoveryPublishOutcome::Published
    }

    fn sync_watchlist_metadata_from_latest(&self, host_id: &str, host_key: &str) {
        let Some(watchlist) = &self.watchlist else {
            return;
        };
        let _sync = self
            .watchlist_sync_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let latest_threads = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inner
                .hosts
                .get(host_id)
                .filter(|host| host.available)
                .map(|host| host.threads.clone())
        };
        if let Some(threads) = latest_threads {
            let _ = watchlist.refresh_metadata(host_key, &threads);
        }
    }

    pub(crate) fn mark_thread_settled(&self, host_id: &str, environment_id: &str, thread_id: &str) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let version = inner.versions.entry(host_id.to_owned()).or_insert(0);
        *version = version.wrapping_add(1);
        if let Some(entry) = inner.hosts.get_mut(host_id) {
            for thread in &mut entry.threads {
                if thread.environment_id == environment_id && thread.thread_id == thread_id {
                    thread.is_settled = true;
                    thread.is_running = false;
                    thread.needs_approval = false;
                }
            }
        }
    }

    pub(crate) fn insert_created_thread(&self, host_id: &str, thread: T3ThreadSummary) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let version = inner.versions.entry(host_id.to_owned()).or_insert(0);
        *version = version.wrapping_add(1);
        let entry = inner.hosts.entry(host_id.to_owned()).or_default();
        if !entry.threads.iter().any(|existing| {
            existing.environment_id == thread.environment_id
                && existing.thread_id == thread.thread_id
        }) {
            entry.threads.insert(0, thread);
        }
    }

    pub(crate) fn clear_host(&self, host_id: &str) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.hosts.remove(host_id);
        inner.published_routes.remove(host_id);
        let version = inner.versions.entry(host_id.to_owned()).or_insert(0);
        *version = version.wrapping_add(1);
    }

    pub(crate) fn clear_host_and_begin_retire(&self, host_id: &str) -> Option<RetiredT3Host> {
        self.clear_host(host_id);
        let host_key = host_key_for_host(host_id == "local", host_id);
        self.endpoints
            .as_ref()
            .map(|endpoints| endpoints.begin_retire_host(&host_key))
    }

    /// Atomically invalidates in-flight T3 discovery and endpoint preparation
    /// for a disconnected host in memory while preserving persisted cookies.
    /// Call [`ReleasedT3Tunnel::finish`] outside hot locks or on a worker thread.
    pub(crate) fn begin_disconnect_host(&self, host_id: &str) -> Option<ReleasedT3Tunnel> {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let version = inner.versions.entry(host_id.to_owned()).or_insert(0);
            *version = version.wrapping_add(1);
        }
        let host_key = host_key_for_host(host_id == "local", host_id);
        self.endpoints
            .as_ref()
            .map(|endpoints| endpoints.begin_disconnect_host(&host_key))
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(endpoints) = &self.endpoints {
            endpoints.shutdown_all();
        }
        self.browser_exposed_leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

/// Hydrates `t3-watchlist.json` on a background thread and bumps the runtime
/// revision when persisted entries become available, so `workspace.snapshot()`
/// never performs disk I/O or stalls startup rendering.
pub(crate) fn start_watchlist_loader(runtime: &Arc<Runtime>) {
    let Some(watchlist) = runtime.t3.watchlist().cloned() else {
        return;
    };
    let weak_runtime = Arc::downgrade(runtime);
    let _ = std::thread::Builder::new()
        .name("ghosthub-t3-watchlist-load".to_owned())
        .spawn(move || {
            let loaded = watchlist.load_from_disk_if_needed();
            if !loaded.is_empty()
                && let Some(runtime) = weak_runtime.upgrade()
            {
                runtime.revision.fetch_add(1, Ordering::Release);
            }
        });
}

/// Without a native terminal host (Windows with or without WSL), T3 still
/// runs on the desktop. Only project this host into T3 workflows.
pub(crate) fn local_only_host(runtime: &Runtime, hosts: &[HostItem]) -> Option<Box<HostItem>> {
    if runtime.t3.endpoints().is_none() || hosts.iter().any(|host| host.id() == "local") {
        return None;
    }
    let mut host = HostItem::local(
        &host::LocalEndpoint::Native,
        None,
        HostConnectionState::Ready,
        Vec::new(),
        None,
    );
    host.tmux_available = false;
    Some(Box::new(host))
}

/// Projects cached T3 Code discovery results onto `hosts` and computes the
/// current watched thread list and unwatched attention count.
pub(crate) fn project_inventory<'a>(
    runtime: &Runtime,
    hosts: impl Iterator<Item = &'a mut HostItem>,
) -> (Vec<WatchedT3Thread>, usize) {
    let watched = runtime
        .t3
        .watchlist()
        .map(|store| store.snapshot())
        .unwrap_or_default();
    let visibility = runtime
        .settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map_or(SidebarT3ThreadVisibility::WatchedOnly, |settings| {
            settings.config.t3_code().sidebar_visibility
        });

    let mut catalogs = Vec::with_capacity(hosts.size_hint().0);
    for host in hosts {
        let host_is_connected = !host.is_ssh() || host.connection() == HostConnectionState::Ready;
        if let Some(t3_state) = runtime.t3.host_snapshot(host.id()) {
            let online = host_is_connected && t3_state.available;
            host.set_t3_inventory(
                online,
                t3_state.environment_id,
                t3_state.server_origin,
                t3_state.threads.clone(),
                t3_state.projects,
                t3_state.diagnostic,
            );
            catalogs.push(T3HostCatalog {
                host_id: host.id().to_owned(),
                host_key: host_key_for_host(host.id() == "local", host.id()),
                host_name: host.name().to_owned(),
                threads: t3_state.threads,
                is_online: online,
            });
        } else {
            catalogs.push(T3HostCatalog {
                host_id: host.id().to_owned(),
                host_key: host_key_for_host(host.id() == "local", host.id()),
                host_name: host.name().to_owned(),
                threads: Vec::new(),
                is_online: false,
            });
        }
    }

    let unwatched_attention_count = match visibility {
        SidebarT3ThreadVisibility::WatchedOnly => {
            T3ThreadFinderModel::unwatched_attention_count(&catalogs, &watched)
        }
        SidebarT3ThreadVisibility::ActiveAndWatched => 0,
    };

    (watched, unwatched_attention_count)
}

/// Projects visible sidebar T3 thread rows for one host according to the
/// user's `SidebarT3ThreadVisibility` preference.
#[must_use]
pub fn project_sidebar_t3_threads(
    host: &HostItem,
    watched: &[WatchedT3Thread],
    visibility: SidebarT3ThreadVisibility,
) -> Vec<T3ThreadSummary> {
    let host_key = host_key_for_host(host.id() == "local", host.id());
    let live_by_id: HashMap<(&str, &str), &T3ThreadSummary> = host
        .t3_threads()
        .iter()
        .map(|thread| {
            (
                (thread.environment_id.as_str(), thread.thread_id.as_str()),
                thread,
            )
        })
        .collect();

    let mut rows = Vec::new();
    let mut seen: HashSet<(&str, &str)> = HashSet::new();

    for entry in watched
        .iter()
        .filter(|entry| normalize_host_key(&entry.host_key) == host_key)
    {
        let key = (entry.environment_id.as_str(), entry.thread_id.as_str());
        if !seen.insert(key) {
            continue;
        }
        let live_match = live_by_id.get(&key).copied();
        rows.push(entry.sidebar_summary(live_match, host.t3_available()));
    }

    if visibility == SidebarT3ThreadVisibility::ActiveAndWatched && host.t3_available() {
        for thread in host.t3_threads() {
            let key = (thread.environment_id.as_str(), thread.thread_id.as_str());
            if !seen.contains(&key) && thread.is_sidebar_active() {
                seen.insert(key);
                rows.push(thread.clone());
            }
        }
    }

    rows
}

fn resolve_command_host(
    runtime: &Runtime,
    host_id: &str,
) -> Result<(String, T3CommandHost), WorkspaceError> {
    if host_id == "wsl" {
        return Err(WorkspaceError::new(
            "T3 Code over WSL is not supported yet.",
        ));
    }
    if host_id == "local" {
        return Ok(("local".to_owned(), T3CommandHost::Local));
    }
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(host_id)
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before using T3 Code"))?;
    let ssh_executable = runtime
        .ssh_executable
        .clone()
        .ok_or_else(|| WorkspaceError::new("OpenSSH executable is unavailable"))?;
    let host_key = host_key_for_host(false, host_id);
    let command_host = T3CommandHost::Ssh(T3SshHostContext {
        target: entry.config.target().clone(),
        ssh_executable,
        lease: context.snapshot.lease().clone(),
        runner: Arc::clone(&runtime.remote_runner),
    });
    Ok((host_key, command_host))
}

impl Workspace {
    /// Returns the current persisted T3 Code preferences (or defaults).
    #[must_use]
    pub fn t3_code_preferences(&self) -> T3CodePreferences {
        self.scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or_else(T3CodePreferences::default, |settings| {
                settings.config.t3_code()
            })
    }

    /// Persists T3 Code preferences (`[t3-code]` in `config.toml`) across scenes.
    ///
    /// # Errors
    /// Returns an error if the scene is closed or settings storage is unavailable.
    pub fn update_t3_code_preferences(
        &self,
        update: impl FnOnce(&mut T3CodePreferences),
    ) -> Result<(), WorkspaceError> {
        let _mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _navigation = lock_live_navigation(&self.scene)?;
        let mut settings = self
            .scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let settings = settings
            .as_mut()
            .ok_or_else(|| WorkspaceError::new("T3 Code settings storage is unavailable"))?;
        let mut preferences = settings.config.t3_code();
        update(&mut preferences);
        settings
            .config
            .replace_t3_code(&settings.roots, preferences)
            .map_err(|error| WorkspaceError::new(error.to_string()))?;
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// Resolves the T3 Code web appearance payload combining local T3 Desktop
    /// `client-settings.json` with Ghosthub's saved overrides.
    #[must_use]
    pub fn resolved_t3_appearance_payload(
        &self,
        ghosthub_appearance_mode: &str,
    ) -> T3ResolvedAppearancePayload {
        let prefs = self.t3_code_preferences().appearance;
        let desktop_file = T3DesktopClientSettingsReader::default_settings_file();
        T3DesktopClientSettingsReader::resolved_payload(
            prefs,
            ghosthub_appearance_mode,
            desktop_file.as_deref(),
        )
    }

    /// Returns the latest published in-memory watched T3 Code threads without
    /// blocking on disk I/O.
    #[must_use]
    pub fn watched_t3_threads(&self) -> Vec<WatchedT3Thread> {
        self.scene
            .runtime
            .t3
            .watchlist()
            .map(|store| store.snapshot())
            .unwrap_or_default()
    }

    /// Adds or updates a watched T3 Code thread in `t3-watchlist.json`.
    /// No-ops if this window handle has already been closed.
    #[must_use]
    pub fn watch_t3_thread(&self, entry: WatchedT3Thread) -> Vec<WatchedT3Thread> {
        let Some(store) = self.scene.runtime.t3.watchlist() else {
            return Vec::new();
        };
        let Ok(_navigation) = lock_live_navigation(&self.scene) else {
            return store.snapshot();
        };
        let (changed, updated) = store.watch(entry);
        if changed {
            self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        }
        updated
    }

    /// Removes a watched T3 Code thread from Ghosthub's watchlist without
    /// modifying or settling it in T3 Code. No-ops if this window handle has
    /// already been closed.
    #[must_use]
    pub fn unwatch_t3_thread(
        &self,
        host_key: &str,
        environment_id: &str,
        thread_id: &str,
    ) -> Vec<WatchedT3Thread> {
        let Some(store) = self.scene.runtime.t3.watchlist() else {
            return Vec::new();
        };
        let Ok(_navigation) = lock_live_navigation(&self.scene) else {
            return store.snapshot();
        };
        let (changed, updated) = store.remove(host_key, environment_id, thread_id);
        if changed {
            self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        }
        updated
    }

    /// Ranks cross-host T3 Code threads for the compact T3 Thread Finder.
    #[must_use]
    pub fn t3_finder_items(
        &self,
        query: &str,
        server_hits: &[T3ServerSearchHit],
    ) -> Vec<T3ThreadFinderItem> {
        let snapshot = self.snapshot();
        let catalogs: Vec<T3HostCatalog> = snapshot
            .t3_hosts()
            .map(|host| T3HostCatalog {
                host_id: host.id().to_owned(),
                host_key: host_key_for_host(host.id() == "local", host.id()),
                host_name: host.name().to_owned(),
                threads: host.t3_threads().to_vec(),
                is_online: host.t3_available(),
            })
            .collect();
        T3ThreadFinderModel::items(
            &catalogs,
            snapshot.t3_watched_threads(),
            query,
            server_hits,
            T3ThreadFinderModel::DEFAULT_RECENT_LIMIT,
            T3ThreadFinderModel::DEFAULT_SEARCH_LIMIT,
        )
    }

    /// Synchronously polls one host's T3 Code server and updates cached workspace inventory.
    ///
    /// # Errors
    /// Returns an error if T3 Code state is disabled or the target host is disconnected.
    pub fn refresh_t3_host(
        &self,
        host_id: &str,
        force_probe: bool,
    ) -> Result<T3DiscoveryResult, WorkspaceError> {
        let op = self
            .scene
            .runtime
            .t3
            .register_scene_operation(&self.scene)?;
        let endpoints = self
            .scene
            .runtime
            .t3
            .endpoints()
            .cloned()
            .ok_or_else(|| WorkspaceError::new("T3 Code backend is unavailable"))?;
        // Capture both workspace and endpoint lifecycle versions BEFORE
        // resolving the host so a concurrent removal or route change cannot
        // let a stale `command_host` reopen a retired tunnel or cookie.
        let expected_version = self.scene.runtime.t3.host_version(host_id);
        let expected_host_key = host_key_for_host(host_id == "local", host_id);
        let expected_lifecycle = endpoints.host_lifecycle_version(&expected_host_key);
        let (host_key, command_host) = resolve_command_host(&self.scene.runtime, host_id)?;
        let expected_remote_route = matches!(command_host, T3CommandHost::Ssh(_))
            .then(|| command_host.route_identity().to_owned());
        if self.scene.runtime.t3.host_version(host_id) != expected_version
            || op.cancellation.is_cancelled()
        {
            return Ok(T3DiscoveryResult::Failure("Cancelled.".to_owned()));
        }
        let (discovery_sequence, result) = endpoints.discover_threads_in_lifecycle_sequenced(
            &host_key,
            &command_host,
            force_probe,
            Some(expected_lifecycle),
            &op.cancellation,
        );
        if op.cancellation.is_cancelled() {
            return Ok(T3DiscoveryResult::Failure("Cancelled.".to_owned()));
        }
        match self.scene.runtime.t3.apply_discovery_result_if_current(
            host_id,
            &host_key,
            expected_version,
            expected_remote_route.as_deref(),
            discovery_sequence,
            &result,
        ) {
            DiscoveryPublishOutcome::Published => {
                self.scene.runtime.revision.fetch_add(1, Ordering::Release);
                Ok(result)
            }
            DiscoveryPublishOutcome::AlreadyPublished => Ok(result),
            DiscoveryPublishOutcome::Superseded => {
                Ok(T3DiscoveryResult::Failure("Cancelled.".to_owned()))
            }
        }
    }

    /// Fans out `orchestration.searchThreads` across all online T3 Code hosts in parallel.
    #[must_use]
    pub fn search_t3_threads(&self, query: &str, limit_per_host: usize) -> T3ServerSearchResult {
        let Ok(op) = self.scene.runtime.t3.register_scene_operation(&self.scene) else {
            return T3ServerSearchResult::default();
        };
        let Some(endpoints) = self.scene.runtime.t3.endpoints() else {
            return T3ServerSearchResult::default();
        };
        let snapshot = self.snapshot();
        let targets: Vec<T3SearchTarget> = snapshot
            .t3_hosts()
            .filter(|host| host.t3_available())
            .map(|host| T3SearchTarget {
                host_id: host.id().to_owned(),
                host_key: host_key_for_host(host.id() == "local", host.id()),
                host_name: host.name().to_owned(),
            })
            .collect();
        endpoints.search_threads(query, &targets, limit_per_host, &op.cancellation)
    }

    /// Dispatches `thread.settle`, marks the cached catalog entry settled, and
    /// removes the thread from Ghosthub's watchlist.
    ///
    /// # Errors
    /// Returns an error if the backend is unavailable or T3 Code rejects the settle command.
    pub fn settle_t3_thread(
        &self,
        host_id: &str,
        environment_id: &str,
        thread_id: &str,
    ) -> Result<(), WorkspaceError> {
        let op = self
            .scene
            .runtime
            .t3
            .register_scene_operation(&self.scene)?;
        let endpoints = self
            .scene
            .runtime
            .t3
            .endpoints()
            .cloned()
            .ok_or_else(|| WorkspaceError::new("T3 Code backend is unavailable"))?;
        let expected_host_key = host_key_for_host(host_id == "local", host_id);
        let expected_lifecycle = endpoints.host_lifecycle_version(&expected_host_key);
        let (host_key, command_host) = resolve_command_host(&self.scene.runtime, host_id)?;
        endpoints
            .settle_thread_in_lifecycle(
                &host_key,
                &command_host,
                thread_id,
                environment_id,
                Some(expected_lifecycle),
                &op.cancellation,
            )
            .map_err(|error| WorkspaceError::new(error.message()))?;
        self.scene
            .runtime
            .t3
            .mark_thread_settled(host_id, environment_id, thread_id);
        if let Some(watchlist) = self.scene.runtime.t3.watchlist() {
            let _ = watchlist.remove(&host_key, environment_id, thread_id);
        }
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// Creates a new T3 Code thread on `host_id`, watches it immediately, and
    /// inserts it into cached host inventory.
    ///
    /// # Errors
    /// Returns an error if the host is disconnected or T3 Code rejects thread creation.
    pub fn create_t3_thread(
        &self,
        host_id: &str,
        project_id: Option<&str>,
        workspace_root: Option<&str>,
        title: Option<&str>,
    ) -> Result<T3ThreadSummary, WorkspaceError> {
        let op = self
            .scene
            .runtime
            .t3
            .register_scene_operation(&self.scene)?;
        let endpoints = self
            .scene
            .runtime
            .t3
            .endpoints()
            .cloned()
            .ok_or_else(|| WorkspaceError::new("T3 Code backend is unavailable"))?;
        let expected_host_key = host_key_for_host(host_id == "local", host_id);
        let expected_lifecycle = endpoints.host_lifecycle_version(&expected_host_key);
        let (host_key, command_host) = resolve_command_host(&self.scene.runtime, host_id)?;
        let created = endpoints
            .create_thread_in_lifecycle(
                &host_key,
                &command_host,
                project_id,
                workspace_root,
                title,
                Some(expected_lifecycle),
                &op.cancellation,
            )
            .map_err(|error| WorkspaceError::new(error.message()))?;
        self.scene
            .runtime
            .t3
            .insert_created_thread(host_id, created.clone());
        if let Some(watchlist) = self.scene.runtime.t3.watchlist() {
            let _ = watchlist.watch(WatchedT3Thread::new(
                &host_key,
                created.environment_id.clone(),
                created.thread_id.clone(),
                &created.title,
                created.project_name.as_deref(),
                created.branch.as_deref(),
                created
                    .updated_at
                    .clone()
                    .unwrap_or_else(|| format_utc_rfc3339(SystemTime::now())),
            ));
        }
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        Ok(created)
    }

    /// Monotonic counter incremented whenever a host publishes a fresh
    /// `Available` T3 discovery snapshot.
    #[must_use]
    pub fn t3_discovery_generation(&self) -> u64 {
        self.scene.runtime.t3.discovery_generation()
    }

    /// Spawns a non-blocking background refresh of T3 Code inventory across the
    /// local host (when present) and all connected SSH hosts.
    pub fn refresh_all_t3_hosts_async(&self, force: bool) {
        if self.scene.runtime.t3.endpoints().is_none() {
            return;
        }
        let host_ids: Vec<String> = self
            .snapshot()
            .t3_hosts()
            .filter(|host| !host.is_ssh() || host.accepts_session_actions())
            .map(|host| host.id().to_owned())
            .collect();
        for host_id in host_ids {
            let workspace = self.clone();
            let _ = self.scene.runtime.refresh_runtime.spawn(
                "ghosthub-t3-refresh",
                Box::new(move || {
                    let _ = workspace.refresh_t3_host(&host_id, force);
                }),
            );
        }
    }

    /// Retains a browser-exposed loopback listener lease on the process-wide
    /// runtime until application exit so freed loopback ports cannot be claimed
    /// by another local account after disconnect, replacement, or window close.
    /// Directory that holds one embedded-view profile per T3 Code host, next
    /// to the T3 watchlist in Ghosthub's state root.
    #[must_use]
    pub fn t3_view_profiles_root(&self) -> Option<PathBuf> {
        let watchlist = self.scene.runtime.t3.watchlist()?;
        Some(watchlist.file_path().parent()?.join("t3-views"))
    }

    pub fn retain_t3_browser_lease(&self, prepared: T3PreparedEndpoint) {
        if let Some(lease) = prepared.listener_lease {
            self.scene.runtime.t3.retain_browser_exposed_lease(lease);
        }
    }

    /// Builds the direct loopback URL for opening a T3 Code thread on a
    /// verified server origin (`http://127.0.0.1:<port>/<env>/<thread>`).
    #[must_use]
    pub fn t3_thread_url(origin: &str, environment_id: &str, thread_id: &str) -> Option<String> {
        T3ThreadSummary::thread_url_for_origin(origin, environment_id, thread_id)
    }

    /// Prepares a host's verified T3 Code loopback endpoint and view lease for
    /// opening a thread in an embedded `WebView` or external browser.
    ///
    /// # Errors
    /// Returns an error if the host is disconnected or preparation fails.
    pub fn prepare_t3_endpoint(
        &self,
        host_id: &str,
        force_repair: bool,
        force_reauth: bool,
    ) -> Result<T3PreparedEndpoint, WorkspaceError> {
        let op = self
            .scene
            .runtime
            .t3
            .register_scene_operation(&self.scene)?;
        let endpoints = self
            .scene
            .runtime
            .t3
            .endpoints()
            .cloned()
            .ok_or_else(|| WorkspaceError::new("T3 Code backend is unavailable"))?;
        let expected_version = self.scene.runtime.t3.host_version(host_id);
        let expected_host_key = host_key_for_host(host_id == "local", host_id);
        let expected_lifecycle = endpoints.host_lifecycle_version(&expected_host_key);
        let (host_key, command_host) = resolve_command_host(&self.scene.runtime, host_id)?;
        if self.scene.runtime.t3.host_version(host_id) != expected_version
            || op.cancellation.is_cancelled()
        {
            return Err(WorkspaceError::new("Cancelled."));
        }
        let prepared = endpoints
            .prepare_endpoint_load_in_lifecycle(
                &host_key,
                &command_host,
                force_repair,
                force_reauth,
                Some(expected_lifecycle),
                &op.cancellation,
            )
            .map_err(|error| WorkspaceError::new(error.to_string()))?;
        if self.scene.runtime.t3.host_version(host_id) != expected_version
            || op.cancellation.is_cancelled()
        {
            return Err(WorkspaceError::new("Cancelled."));
        }
        Ok(prepared)
    }

    /// Retires a host's T3 Code tunnel, cached catalog, and optionally persisted cookie.
    pub fn retire_t3_host(&self, host_id: &str, remove_persisted_cookie: bool) {
        let Ok(navigation) = lock_live_navigation(&self.scene) else {
            return;
        };
        let retired = self.scene.runtime.t3.clear_host_and_begin_retire(host_id);
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        drop(navigation);
        if let Some(retired) = retired {
            retired.finish(remove_persisted_cookie);
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_t3_components_for_tests(
        appearance: config::TerminalAppearance,
        local_spec: Option<crate::LocalHostSpec>,
        settings: config::ApplicationConfig,
        roots: config::Roots,
        endpoints: Arc<T3HostEndpointManager>,
        watchlist: Arc<T3WatchlistStore>,
    ) -> Self {
        let (mut runtime, selected_host) = Self::application_runtime(
            appearance,
            local_spec,
            Arc::new(crate::SystemLocalDiscovery::new()),
            Arc::new(crate::ThreadRefreshRuntime),
        );
        runtime.t3 = State::with_components(endpoints, watchlist);
        *runtime
            .settings
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(crate::SettingsState {
            config: settings,
            roots,
        });
        let runtime = Arc::new(runtime);
        start_watchlist_loader(&runtime);
        Self {
            scene: crate::attach_scene(
                runtime,
                crate::WorkspaceContent::Shell,
                selected_host,
                None,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::t3::T3ThreadSummary;

    fn sample_thread(is_running: bool, title: &str) -> T3ThreadSummary {
        T3ThreadSummary {
            environment_id: "env-1".to_owned(),
            thread_id: "thr-1".to_owned(),
            title: title.to_owned(),
            project_name: Some("demo".to_owned()),
            server_origin: "http://127.0.0.1:41234".to_owned(),
            branch: Some("main".to_owned()),
            is_running,
            is_pinned: false,
            is_settled: false,
            is_snoozed: false,
            needs_approval: is_running,
            pull_request_count: 0,
            is_imported: false,
            is_offline: false,
            updated_at: Some("2026-12-07T00:00:00Z".to_owned()),
        }
    }

    #[test]
    fn older_discovery_sequence_cannot_overwrite_newer_published_snapshot() {
        let temp = tempfile::tempdir().expect("tempdir");
        let watchlist = Arc::new(T3WatchlistStore::in_state_root(temp.path()));
        let _ = watchlist.watch(WatchedT3Thread::new(
            "local",
            "env-1",
            "thr-1",
            "Initial",
            Some("demo"),
            Some("main"),
            "2026-12-07T00:00:00Z",
        ));
        let endpoints = Arc::new(T3HostEndpointManager::in_state_root(temp.path()));
        let state = State::with_components(endpoints, Arc::clone(&watchlist));

        let older_running = T3DiscoveryResult::Available {
            threads: vec![sample_thread(true, "Still running")],
            server_origin: Some("http://127.0.0.1:41234".to_owned()),
            environment_id: Some("env-1".to_owned()),
            projects: Vec::new(),
        };
        let newer_completed = T3DiscoveryResult::Available {
            threads: vec![sample_thread(false, "Completed")],
            server_origin: Some("http://127.0.0.1:41234".to_owned()),
            environment_id: Some("env-1".to_owned()),
            projects: Vec::new(),
        };

        // Newer flight (seq 2) publishes first.
        assert_eq!(
            state.apply_discovery_result_if_current("local", "local", 0, None, 2, &newer_completed),
            DiscoveryPublishOutcome::Published
        );
        // Older flight (seq 1) arriving late must be rejected without reverting state or watchlist.
        assert_eq!(
            state.apply_discovery_result_if_current("local", "local", 0, None, 1, &older_running),
            DiscoveryPublishOutcome::Superseded
        );
        // Coalesced sibling from seq 2 must be treated idempotently without returning Superseded.
        assert_eq!(
            state.apply_discovery_result_if_current("local", "local", 0, None, 2, &newer_completed),
            DiscoveryPublishOutcome::AlreadyPublished
        );

        let snap = state.host_snapshot("local").expect("local snapshot");
        assert_eq!(snap.threads.len(), 1);
        assert!(!snap.threads[0].is_running);
        assert!(!snap.threads[0].needs_approval);
        assert_eq!(snap.threads[0].title, "Completed");
        assert_eq!(watchlist.snapshot()[0].title, "Completed");
    }
}
