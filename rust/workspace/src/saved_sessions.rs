//! Saved tmux session discovery, deduplicated restoration, dismissal, and
//! kill-forget fencing across local Linux/WSL and SSH hosts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use host::{CancellationToken, SavedTmuxSession, TmuxRestoreReport};

use crate::{
    HostItem, RemoteTmuxAttachRequest, RuntimeHost, RuntimeRemoteHost, Scene, SessionSelection,
    Workspace, WorkspaceError, WorkspaceEvent, begin_snapshot_write, current_remote_context,
    is_local_host_id, lock_live_navigation, scene,
};

type RestoreKey = (String, String);
type FenceKey = (String, String, Option<String>);

struct InFlightRestore {
    continuing: bool,
    outcome: Mutex<Option<Result<TmuxRestoreReport, String>>>,
    done: Condvar,
}

impl InFlightRestore {
    const fn new(continuing: bool) -> Self {
        Self {
            continuing,
            outcome: Mutex::new(None),
            done: Condvar::new(),
        }
    }

    fn finish(&self, result: Result<TmuxRestoreReport, String>) {
        let mut guard = self
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(result);
        self.done.notify_all();
    }

    fn wait(&self) -> Result<TmuxRestoreReport, String> {
        let mut guard = self
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while guard.is_none() {
            guard = self
                .done
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        guard
            .as_ref()
            .expect("outcome populated before notify")
            .clone()
    }
}

#[derive(Default)]
struct CoordinatorState {
    active: HashMap<RestoreKey, Arc<InFlightRestore>>,
    fenced: HashMap<FenceKey, usize>,
    refreshes_in_flight: HashSet<String>,
}

/// Shared across all scenes on one `Runtime`: deduplicates overlapping restores
/// of the same saved tmux entry (so a second caller never tears down a session
/// mid-restore) and holds reference-counted kill fences until `kwt session
/// forget` finishes.
#[derive(Default)]
pub(crate) struct SavedTmuxRestoreCoordinator {
    state: Mutex<CoordinatorState>,
}

struct RestoreClaimGuard<'a> {
    coordinator: &'a SavedTmuxRestoreCoordinator,
    keys: Vec<RestoreKey>,
    flight: Arc<InFlightRestore>,
    completed: bool,
}

impl Drop for RestoreClaimGuard<'_> {
    fn drop(&mut self) {
        {
            let mut state = self
                .coordinator
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for key in &self.keys {
                if state
                    .active
                    .get(key)
                    .is_some_and(|existing| Arc::ptr_eq(existing, &self.flight))
                {
                    state.active.remove(key);
                }
            }
        }
        if !self.completed {
            self.flight.finish(Err(
                "saved tmux session restore ended unexpectedly".to_owned()
            ));
        }
    }
}

impl SavedTmuxRestoreCoordinator {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub(crate) fn is_restoring(&self, host_id: &str, entry_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
            .contains_key(&(host_id.to_owned(), entry_id.to_owned()))
    }

    pub(crate) fn fence_kill(&self, host_id: &str, session: &str, socket_name: Option<&str>) {
        let key = (
            host_id.to_owned(),
            session.to_owned(),
            socket_name.map(str::to_owned),
        );
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *state.fenced.entry(key).or_insert(0) += 1;
    }

    pub(crate) fn lift_kill_fence(&self, host_id: &str, session: &str, socket_name: Option<&str>) {
        let key = (
            host_id.to_owned(),
            session.to_owned(),
            socket_name.map(str::to_owned),
        );
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = state.fenced.get_mut(&key) {
            if *count > 1 {
                *count -= 1;
            } else {
                state.fenced.remove(&key);
            }
        }
    }

    #[must_use]
    pub(crate) fn is_kill_fenced(
        &self,
        host_id: &str,
        session: &str,
        socket_name: Option<&str>,
    ) -> bool {
        let key = (
            host_id.to_owned(),
            session.to_owned(),
            socket_name.map(str::to_owned),
        );
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fenced
            .contains_key(&key)
    }

    fn begin_refresh(&self, host_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .refreshes_in_flight
            .insert(host_id.to_owned())
    }

    fn end_refresh(&self, host_id: &str) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .refreshes_in_flight
            .remove(host_id);
    }

    /// Restore `entry_ids` on `host_id`, deduplicating any entries already being
    /// restored by another caller/window. `on_claim` runs once the new claim is
    /// registered (so UI rows can show `restoring…`) and `run` executes `kwt
    /// session restore` for only the newly claimed IDs outside the lock.
    pub(crate) fn restore(
        &self,
        host_id: &str,
        entry_ids: &[String],
        continuing: bool,
        on_claim: impl FnOnce(),
        run: impl FnOnce(&[String]) -> Result<TmuxRestoreReport, String>,
    ) -> Result<TmuxRestoreReport, String> {
        let mut joined: Vec<Arc<InFlightRestore>> = Vec::new();
        let mut claimed: Vec<String> = Vec::new();
        let mut claimed_flight: Option<Arc<InFlightRestore>> = None;

        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for entry_id in entry_ids {
                let key = (host_id.to_owned(), entry_id.clone());
                if let Some(existing) = state.active.get(&key) {
                    if !joined.iter().any(|item| Arc::ptr_eq(item, existing)) {
                        joined.push(Arc::clone(existing));
                    }
                } else {
                    claimed.push(entry_id.clone());
                }
            }
            if !claimed.is_empty() {
                let flight = Arc::new(InFlightRestore::new(continuing));
                for entry_id in &claimed {
                    state
                        .active
                        .insert((host_id.to_owned(), entry_id.clone()), Arc::clone(&flight));
                }
                claimed_flight = Some(flight);
            }
        }

        if let Some(flight) = claimed_flight {
            on_claim();
            let keys: Vec<RestoreKey> = claimed
                .iter()
                .map(|entry_id| (host_id.to_owned(), entry_id.clone()))
                .collect();
            let mut guard = RestoreClaimGuard {
                coordinator: self,
                keys,
                flight: Arc::clone(&flight),
                completed: false,
            };
            let result = run(&claimed);
            guard.completed = true;
            flight.finish(result);
            drop(guard);
            joined.push(flight);
        }

        let requested: HashSet<&str> = entry_ids.iter().map(String::as_str).collect();
        let mut entries = Vec::new();
        for flight in joined {
            let report = flight.wait()?;
            for mut entry in report.entries {
                if !requested.contains(entry.id.as_str()) {
                    continue;
                }
                if continuing && !flight.continuing {
                    entry.notes.push(
                        "another window restored it without continuing its agents".to_owned(),
                    );
                }
                entries.push(entry);
            }
        }
        Ok(TmuxRestoreReport { entries })
    }
}

/// Project restorable standalone saved tmux entries for one host:
/// - keeps only the default tmux server, the one server whose standalone
///   sessions the sidebar lists, so a restored session has a row to open
/// - omits worktree/directory entries (restored via `kwt open`), `name_taken`
///   entries, already-live sessions, and kill-fenced sessions
/// - keeps only the newest entry per session name
/// - stamps live `is_restoring` state when `coordinator` is supplied, or
///   preserves the already-stamped flag on `HostItem` otherwise
pub(crate) fn project_restorable(
    host: &HostItem,
    raw: &[SavedTmuxSession],
    coordinator: Option<&SavedTmuxRestoreCoordinator>,
) -> Vec<SavedTmuxSession> {
    let live: HashSet<&str> = host
        .sessions()
        .iter()
        .map(crate::SessionItem::name)
        .collect();

    let mut newest: BTreeMap<&str, SavedTmuxSession> = BTreeMap::new();
    for entry in raw {
        if !entry.is_on_default_server() || entry.worktree || entry.name_taken {
            continue;
        }
        let fenced =
            coordinator.is_some_and(|coord| coord.is_kill_fenced(host.id(), &entry.session, None));
        if live.contains(entry.session.as_str()) || fenced {
            continue;
        }
        let key = entry.session.as_str();
        match newest.get(key) {
            Some(existing) if existing.saved_at >= entry.saved_at => {}
            _ => {
                let mut projected = entry.clone();
                if let Some(coord) = coordinator {
                    projected.is_restoring = coord.is_restoring(host.id(), &entry.id);
                }
                newest.insert(key, projected);
            }
        }
    }
    newest.into_values().collect()
}

pub(crate) fn sync_restoring_flags(scene: &Scene, host_id: &str) {
    let _snapshot_write = begin_snapshot_write(&scene.runtime);
    let coordinator = &scene.runtime.saved_tmux_restores;
    let mut hosts = scene
        .runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = hosts.iter_mut().find(|host| host.id() == host_id) {
        let mut changed = false;
        for entry in &mut host.saved_tmux_sessions {
            let restoring = coordinator.is_restoring(host_id, &entry.id);
            if entry.is_restoring != restoring {
                entry.is_restoring = restoring;
                changed = true;
            }
        }
        if changed {
            scene.runtime.revision.fetch_add(1, Ordering::Release);
        }
    }
}

pub(crate) fn hide_fenced_entries(scene: &Scene, host_id: &str) {
    let _snapshot_write = begin_snapshot_write(&scene.runtime);
    let coordinator = &scene.runtime.saved_tmux_restores;
    let mut hosts = scene
        .runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = hosts.iter_mut().find(|host| host.id() == host_id) {
        let before = host.saved_tmux_sessions.len();
        host.saved_tmux_sessions.retain(|entry| {
            !coordinator.is_kill_fenced(host_id, &entry.session, entry.tmux_socket_name())
        });
        if host.saved_tmux_sessions.len() != before {
            scene.runtime.revision.fetch_add(1, Ordering::Release);
        }
    }
}

fn publish_saved_sessions(scene: &Scene, host_id: &str, sessions: Vec<SavedTmuxSession>) {
    let _snapshot_write = begin_snapshot_write(&scene.runtime);
    let coordinator = &scene.runtime.saved_tmux_restores;
    let mut hosts = scene
        .runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = hosts.iter_mut().find(|host| host.id() == host_id) {
        let projected: Vec<SavedTmuxSession> = sessions
            .into_iter()
            .filter(|entry| {
                !coordinator.is_kill_fenced(host_id, &entry.session, entry.tmux_socket_name())
            })
            .map(|mut entry| {
                entry.is_restoring = coordinator.is_restoring(host_id, &entry.id);
                entry
            })
            .collect();
        if host.saved_tmux_sessions != projected {
            host.saved_tmux_sessions = projected;
            scene.runtime.revision.fetch_add(1, Ordering::Release);
        }
    }
}

pub(crate) fn refresh_local(scene: &Arc<Scene>) {
    if scene.closed.load(Ordering::Acquire) {
        return;
    }
    let Some((host_id, host, endpoint, runtime)) = ({
        let host_lock = scene
            .runtime
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        host_lock.as_ref().and_then(|published| {
            let context = &published.value;
            scene
                .runtime
                .local_config
                .as_ref()
                .and_then(|config| config.kwt_bundle())?;
            let host_id = scene
                .runtime
                .hosts
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .find(|item| is_local_host_id(item.id()))
                .map(|item| item.id().to_owned())?;
            Some((
                host_id,
                context.host.clone(),
                context.snapshot.endpoint().clone(),
                context.snapshot.runtime().clone(),
            ))
        })
    }) else {
        return;
    };
    if !scene.runtime.saved_tmux_restores.begin_refresh(&host_id) {
        return;
    }
    let weak_scene = Arc::downgrade(scene);
    let restores = Arc::clone(&scene.runtime.saved_tmux_restores);
    let task_host_id = host_id.clone();
    let spawn_result = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-local",
        Box::new(move || {
            let result =
                host.discover_saved_tmux_sessions(&endpoint, &runtime, &CancellationToken::new());
            // The coordinator outlives this scene, so the next listing must
            // not stay blocked when the scene closed during this one.
            restores.end_refresh(&task_host_id);
            if let Some(scene) = weak_scene.upgrade()
                && let Ok(Some(sessions)) = result
            {
                publish_saved_sessions(&scene, &task_host_id, sessions);
            }
        }),
    );
    if spawn_result.is_err() {
        scene.runtime.saved_tmux_restores.end_refresh(&host_id);
    }
}

pub(crate) fn refresh_remote(scene: &Arc<Scene>, host_id: &str) {
    if scene.closed.load(Ordering::Acquire) || scene.runtime.remote_kwt_bundles.is_empty() {
        return;
    }
    let Some((host, snapshot, generation)) = ({
        let entries = scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.get(host_id).and_then(|entry| {
            let context = current_remote_context(entry)?;
            Some((
                context.host.clone(),
                context.snapshot.clone(),
                entry.generation,
            ))
        })
    }) else {
        return;
    };
    if !scene.runtime.saved_tmux_restores.begin_refresh(host_id) {
        return;
    }
    let weak_scene = Arc::downgrade(scene);
    let restores = Arc::clone(&scene.runtime.saved_tmux_restores);
    let task_host_id = host_id.to_owned();
    let spawn_result = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-remote",
        Box::new(move || {
            let result = host.discover_saved_tmux_sessions(&snapshot, &CancellationToken::new());
            restores.end_refresh(&task_host_id);
            if let Some(scene) = weak_scene.upgrade() {
                let still_current = scene
                    .runtime
                    .remote_hosts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&task_host_id)
                    .is_some_and(|entry| entry.generation == generation);
                if still_current && let Ok(sessions) = result {
                    publish_saved_sessions(&scene, &task_host_id, sessions);
                }
            }
        }),
    );
    if spawn_result.is_err() {
        scene.runtime.saved_tmux_restores.end_refresh(host_id);
    }
}

pub(crate) fn spawn_forget_local(
    scene: &Arc<Scene>,
    host_id: String,
    host: RuntimeHost,
    target: &host::LiveSessionTarget,
) {
    let weak_scene = Arc::downgrade(scene);
    let endpoint = target.endpoint().clone();
    let runtime = target.runtime().clone();
    let session_name = target.name().to_owned();
    let socket_name = target.socket_name().map(str::to_owned);
    let kwt_socket = socket_name.as_deref().unwrap_or("default").to_owned();
    let identity = target.identity().clone();
    let _ = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-forget-local",
        Box::new(move || {
            let result = host.forget_saved_tmux_session(
                &endpoint,
                &runtime,
                &kwt_socket,
                &identity,
                &CancellationToken::new(),
            );
            if let Some(scene) = weak_scene.upgrade() {
                // Only lift the kill fence when kwt confirms it forgot the saved copy.
                if result.is_ok() {
                    scene.runtime.saved_tmux_restores.lift_kill_fence(
                        &host_id,
                        &session_name,
                        socket_name.as_deref(),
                    );
                }
                refresh_local(&scene);
            }
        }),
    );
}

pub(crate) fn spawn_forget_remote(scene: &Arc<Scene>, request: &RemoteTmuxAttachRequest) {
    let host_id = request.host_id.clone();
    let host: RuntimeRemoteHost = request.host.clone();
    let snapshot = request.snapshot.clone();
    let session_name = request.session.name().to_owned();
    let socket_name = request.selection.tmux_socket_name().map(str::to_owned);
    let kwt_socket = socket_name.as_deref().unwrap_or("default").to_owned();
    let identity = request.session.identity().clone();
    let weak_scene = Arc::downgrade(scene);
    let _ = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-forget-remote",
        Box::new(move || {
            let result = host.forget_saved_tmux_session(
                &snapshot,
                &kwt_socket,
                &identity,
                &CancellationToken::new(),
            );
            if let Some(scene) = weak_scene.upgrade() {
                if result.is_ok() {
                    scene.runtime.saved_tmux_restores.lift_kill_fence(
                        &host_id,
                        &session_name,
                        socket_name.as_deref(),
                    );
                }
                refresh_remote(&scene, &host_id);
            }
        }),
    );
}

enum SavedTarget {
    Local {
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
        endpoint_name: String,
    },
    Remote {
        host: RuntimeRemoteHost,
        snapshot: Box<host::RemoteTmuxSnapshot>,
        connection_generation: u64,
        endpoint_name: String,
    },
}

fn resolve_saved_target(scene: &Scene, host_id: &str) -> Result<SavedTarget, WorkspaceError> {
    if is_local_host_id(host_id) {
        let host_lock = scene
            .runtime
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let context = &host_lock
            .as_ref()
            .ok_or_else(|| WorkspaceError::new("Local host inventory is not ready"))?
            .value;
        return Ok(SavedTarget::Local {
            host: context.host.clone(),
            endpoint: context.snapshot.endpoint().clone(),
            runtime: context.snapshot.runtime().clone(),
            endpoint_name: context.snapshot.endpoint().name().to_owned(),
        });
    }
    let entries = scene
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (context, connection_generation) = entries
        .get(host_id)
        .and_then(|entry| current_remote_context(entry).map(|ctx| (ctx, entry.generation)))
        .ok_or_else(|| WorkspaceError::new("Connect this host before restoring saved sessions"))?;
    Ok(SavedTarget::Remote {
        host: context.host.clone(),
        snapshot: Box::new(context.snapshot.clone()),
        connection_generation,
        endpoint_name: context.snapshot.endpoint().to_owned(),
    })
}

/// How long a restored session may take to show up in the host's inventory
/// before the view stops waiting to open it.
const RESTORED_SESSION_LISTING_BUDGET: Duration = Duration::from_secs(15);

/// Wait for the inventory refresh that follows a restore to list `session`.
/// The view can only open a session the current inventory lists, and the
/// local refresh publishes on another thread.
fn wait_until_listed(scene: &Scene, host_id: &str, session: &str) -> bool {
    let deadline = Instant::now() + RESTORED_SESSION_LISTING_BUDGET;
    loop {
        if scene.closed.load(Ordering::Acquire) {
            return false;
        }
        let listed = scene
            .runtime
            .hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|host| host.id() == host_id)
            .is_some_and(|host| host.sessions().iter().any(|item| item.name() == session));
        if listed {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn finish_restore_report(
    workspace: &Workspace,
    target: &SavedTarget,
    host_id: &str,
    endpoint_name: &str,
    navigation_generation: u64,
    single_target: Option<SavedTmuxSession>,
    report: &TmuxRestoreReport,
) {
    let scene = &workspace.scene;
    let problems = report.problems();
    if !problems.is_empty() {
        scene::push_operation_event(scene, WorkspaceEvent::Error(problems.join("\n")));
    }
    if is_local_host_id(host_id) {
        let _ = workspace.refresh_reanchored();
        refresh_local(scene);
    } else {
        if let SavedTarget::Remote {
            host,
            snapshot,
            connection_generation,
            ..
        } = target
        {
            let cancellation = CancellationToken::new();
            if let Ok(inventory) = host.refresh(snapshot.lease(), &cancellation) {
                let _ = scene::publish_remote_inventory(
                    scene,
                    host_id,
                    *connection_generation,
                    snapshot,
                    &cancellation,
                    inventory,
                );
            }
        }
        refresh_remote(scene, host_id);
    }
    if let Some(entry) = single_target
        && report.entries.iter().any(|item| {
            item.id == entry.id
                && matches!(item.outcome.as_str(), "restored" | "partially restored")
        })
        && wait_until_listed(scene, host_id, &entry.session)
    {
        scene::push_operation_event(
            scene,
            WorkspaceEvent::SavedTmuxSessionRestored {
                selection: SessionSelection::new(host_id, endpoint_name, &entry.session),
                navigation_generation,
            },
        );
    }
}

impl Workspace {
    /// Current saved agent preferences (`[agents]` in `config.toml`).
    #[must_use]
    pub fn configured_agents(&self) -> config::AgentPreferences {
        self.scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or_else(config::AgentPreferences::default, |settings| {
                settings.config.agents()
            })
    }

    /// Persist agent preferences (`[agents]` in `config.toml`) across scenes.
    ///
    /// # Errors
    /// Returns an error if the scene is closed or settings storage is unavailable.
    pub fn update_agents(
        &self,
        update: impl FnOnce(&mut config::AgentPreferences),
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
            .ok_or_else(|| WorkspaceError::new("Agent settings storage is unavailable"))?;
        let mut preferences = settings.config.agents();
        update(&mut preferences);
        settings
            .config
            .replace_agents(&settings.roots, preferences)
            .map_err(|error| WorkspaceError::new(error.to_string()))?;
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// Restore one or more saved tmux sessions on `host_id`.
    ///
    /// Overlapping restores of the same entry share one in-flight `kwt session
    /// restore` call. When `continuing` is true or `continue_interrupted_agents`
    /// is enabled in Settings, interrupted coding agents resume with `--continue`.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, the host is disconnected, or
    /// the background task cannot be scheduled.
    pub fn restore_saved_tmux_sessions(
        &self,
        host_id: &str,
        requested_ids: Vec<String>,
        continuing: bool,
    ) -> Result<(), WorkspaceError> {
        let _navigation = lock_live_navigation(&self.scene)?;
        let listed = {
            let hosts = self
                .scene
                .runtime
                .hosts
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            hosts
                .iter()
                .find(|host| host.id() == host_id)
                .map(|host| host.saved_tmux_sessions.clone())
                .unwrap_or_default()
        };
        let mut valid_entries = Vec::new();
        for id in requested_ids {
            if let Some(entry) = listed.iter().find(|item| item.id == id) {
                valid_entries.push(entry.clone());
            }
        }
        if valid_entries.is_empty() {
            return Ok(());
        }
        let target = resolve_saved_target(&self.scene, host_id)?;
        let continuing = continuing || self.configured_agents().continue_interrupted_agents;
        let navigation_generation = self.scene.navigation_generation.load(Ordering::Acquire);
        let host_id = host_id.to_owned();
        let ids: Vec<String> = valid_entries.iter().map(|entry| entry.id.clone()).collect();
        let single_target = (valid_entries.len() == 1).then(|| valid_entries[0].clone());
        let workspace = self.clone();

        self.scene
            .runtime
            .refresh_runtime
            .spawn(
                "ghosthub-saved-tmux-restore",
                Box::new(move || {
                    let scene = Arc::clone(&workspace.scene);
                    let coordinator = &scene.runtime.saved_tmux_restores;
                    let endpoint_name = match &target {
                        SavedTarget::Local { endpoint_name, .. }
                        | SavedTarget::Remote { endpoint_name, .. } => endpoint_name.clone(),
                    };
                    let report = coordinator.restore(
                        &host_id,
                        &ids,
                        continuing,
                        || sync_restoring_flags(&scene, &host_id),
                        |claimed| match &target {
                            SavedTarget::Local {
                                host,
                                endpoint,
                                runtime,
                                ..
                            } => host
                                .restore_saved_tmux_sessions(
                                    endpoint,
                                    runtime,
                                    claimed,
                                    continuing,
                                    &CancellationToken::new(),
                                )
                                .map_err(|error| error.to_string()),
                            SavedTarget::Remote { host, snapshot, .. } => host
                                .restore_saved_tmux_sessions(
                                    snapshot,
                                    claimed,
                                    continuing,
                                    &CancellationToken::new(),
                                )
                                .map_err(|error| error.to_string()),
                        },
                    );
                    sync_restoring_flags(&scene, &host_id);

                    match report {
                        Ok(report) => finish_restore_report(
                            &workspace,
                            &target,
                            &host_id,
                            &endpoint_name,
                            navigation_generation,
                            single_target,
                            &report,
                        ),
                        Err(message) => {
                            scene::push_operation_event(&scene, WorkspaceEvent::Error(message));
                            if is_local_host_id(&host_id) {
                                refresh_local(&scene);
                            } else {
                                refresh_remote(&scene, &host_id);
                            }
                        }
                    }
                }),
            )
            .map_err(|error| {
                WorkspaceError::new(format!("Could not start saved tmux restore: {error}"))
            })
    }

    /// Delete one saved tmux session entry without restoring it.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, the host is disconnected, or
    /// the background task cannot be scheduled.
    pub fn dismiss_saved_tmux_session(
        &self,
        host_id: &str,
        entry_id: &str,
    ) -> Result<(), WorkspaceError> {
        let _navigation = lock_live_navigation(&self.scene)?;
        if self
            .scene
            .runtime
            .saved_tmux_restores
            .is_restoring(host_id, entry_id)
        {
            return Ok(());
        }
        let target = resolve_saved_target(&self.scene, host_id)?;
        let host_id = host_id.to_owned();
        let entry_id = entry_id.to_owned();
        let scene = Arc::clone(&self.scene);
        self.scene
            .runtime
            .refresh_runtime
            .spawn(
                "ghosthub-saved-tmux-dismiss",
                Box::new(move || {
                    let result = match &target {
                        SavedTarget::Local {
                            host,
                            endpoint,
                            runtime,
                            ..
                        } => host
                            .dismiss_saved_tmux_sessions(
                                endpoint,
                                runtime,
                                std::slice::from_ref(&entry_id),
                                &CancellationToken::new(),
                            )
                            .map_err(|error| error.to_string()),
                        SavedTarget::Remote { host, snapshot, .. } => host
                            .dismiss_saved_tmux_sessions(
                                snapshot,
                                std::slice::from_ref(&entry_id),
                                &CancellationToken::new(),
                            )
                            .map_err(|error| error.to_string()),
                    };
                    if let Err(message) = result {
                        scene::push_operation_event(&scene, WorkspaceEvent::Error(message));
                    }
                    if is_local_host_id(&host_id) {
                        refresh_local(&scene);
                    } else {
                        refresh_remote(&scene, &host_id);
                    }
                }),
            )
            .map_err(|error| {
                WorkspaceError::new(format!("Could not dismiss saved tmux session: {error}"))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;

    use host::{SavedTmuxSession, SavedTmuxSocket, TmuxRestoreEntry, TmuxRestoreReport};

    use super::*;

    fn saved_entry(
        id: &str,
        session: &str,
        socket_name: &str,
        saved_at: i64,
        worktree: bool,
        name_taken: bool,
    ) -> SavedTmuxSession {
        SavedTmuxSession {
            id: id.to_owned(),
            socket: SavedTmuxSocket {
                path: format!("/tmp/tmux-1000/{socket_name}"),
                name: Some(socket_name.to_owned()),
            },
            session: session.to_owned(),
            windows: 1,
            panes: 1,
            agents: vec!["claude".to_owned()],
            interrupted: vec!["claude".to_owned()],
            name_taken,
            worktree,
            saved_at,
            is_restoring: false,
        }
    }

    #[test]
    fn overlapping_restores_deduplicate_and_note_non_continuing_join() {
        let coordinator = Arc::new(SavedTmuxRestoreCoordinator::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));

        let coord_a = Arc::clone(&coordinator);
        let calls_a = Arc::clone(&calls);
        let entered_a = Arc::clone(&entered);
        let release_a = Arc::clone(&release);
        let thread_a = thread::spawn(move || {
            coord_a.restore(
                "ssh:studio",
                &["snap-1".to_owned()],
                false,
                || {},
                |claimed| {
                    calls_a.fetch_add(1, Ordering::AcqRel);
                    assert_eq!(claimed, ["snap-1"]);
                    entered_a.wait();
                    release_a.wait();
                    Ok(TmuxRestoreReport {
                        entries: vec![TmuxRestoreEntry {
                            id: "snap-1".to_owned(),
                            session: Some("work".to_owned()),
                            outcome: "restored".to_owned(),
                            reason: None,
                            notes: Vec::new(),
                            panes: Vec::new(),
                        }],
                    })
                },
            )
        });

        // Wait until thread A has claimed snap-1 and is actively running restore.
        entered.wait();
        assert!(coordinator.is_restoring("ssh:studio", "snap-1"));

        // B joins by taking another handle on A's in-flight restore. A is
        // released only after that, so B can never claim the entry itself.
        let key = ("ssh:studio".to_owned(), "snap-1".to_owned());
        let handles = || {
            coordinator
                .state
                .lock()
                .unwrap()
                .active
                .get(&key)
                .map_or(0, Arc::strong_count)
        };
        let before_join = handles();

        // Thread B asks for the same entry with continuing=true while A is running with continuing=false.
        let coord_b = Arc::clone(&coordinator);
        let calls_b = Arc::clone(&calls);
        let thread_b = thread::spawn(move || {
            coord_b.restore(
                "ssh:studio",
                &["snap-1".to_owned()],
                true,
                || {},
                |_claimed| {
                    calls_b.fetch_add(1, Ordering::AcqRel);
                    panic!("duplicate restore must not run for an already-claimed entry")
                },
            )
        });

        while handles() <= before_join {
            thread::yield_now();
        }
        release.wait();

        let report_a = thread_a.join().unwrap().expect("thread A restore");
        let report_b = thread_b.join().unwrap().expect("thread B joined restore");

        assert_eq!(calls.load(Ordering::Acquire), 1);
        assert!(!coordinator.is_restoring("ssh:studio", "snap-1"));
        assert!(report_a.entries[0].notes.is_empty());
        assert_eq!(
            report_b.entries[0].notes,
            vec!["another window restored it without continuing its agents"]
        );
    }

    #[test]
    fn kill_fence_is_ref_counted_and_hides_fenced_entries() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        coordinator.fence_kill("local", "work", None);
        coordinator.fence_kill("local", "work", None);
        assert!(coordinator.is_kill_fenced("local", "work", None));
        assert!(!coordinator.is_kill_fenced("local", "work", Some("kwt")));

        coordinator.lift_kill_fence("local", "work", None);
        assert!(
            coordinator.is_kill_fenced("local", "work", None),
            "second kill's fence remains active after lifting the first"
        );
        coordinator.lift_kill_fence("local", "work", None);
        assert!(!coordinator.is_kill_fenced("local", "work", None));
    }

    #[test]
    fn project_restorable_keeps_the_newest_default_server_session_without_a_live_or_killed_twin() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        coordinator.fence_kill("local", "killed-sess", None);

        let host = HostItem::ssh(
            "local",
            "Local",
            "linux",
            crate::HostConnectionState::Ready,
            vec![crate::SessionItem::new("already-live", 1)],
            None,
        );
        let raw = vec![
            saved_entry("old", "dev", "default", 100, false, false),
            saved_entry("new", "dev", "default", 200, false, false),
            saved_entry("wt", "repo-main", "kwt", 300, true, false),
            saved_entry("taken", "busy", "default", 300, false, true),
            saved_entry("live", "already-live", "default", 300, false, false),
            saved_entry("fenced", "killed-sess", "default", 300, false, false),
            saved_entry("kwt-standalone", "scratch", "kwt", 150, false, false),
        ];

        let projected = project_restorable(&host, &raw, Some(&coordinator));
        let ids: Vec<&str> = projected.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["new"]);
    }
}
