//! Saved tmux session discovery, deduplicated restoration, dismissal, and
//! kill-forget fencing across local Linux/WSL and SSH hosts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, Weak};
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
    /// Entries a dismiss is deleting. A restore must not rebuild one: kwt
    /// would delete its launch records while its panes start.
    dismissing: HashSet<RestoreKey>,
    fenced: HashMap<FenceKey, usize>,
    /// Entries kwt rebuilt that the saved list has not caught up with. Their
    /// rows stay busy until a listing made after the restore is published;
    /// a second restore would find the name in use and open nothing.
    restored: HashSet<RestoreKey>,
    /// Hosts with a listing running.
    refreshes_in_flight: HashMap<String, Listing>,
}

struct Listing {
    /// A request arrived while this listing ran, so its result may predate
    /// that request's change.
    again: bool,
    /// Cancelled when the host is removed or reconnects, so the listing
    /// stops holding that connection.
    cancellation: CancellationToken,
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
        let key = (host_id.to_owned(), entry_id.to_owned());
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active.contains_key(&key) || state.restored.contains(&key)
    }

    /// kwt already rebuilt this entry and no newer listing has replaced it.
    fn was_restored(&self, host_id: &str, entry_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .restored
            .contains(&(host_id.to_owned(), entry_id.to_owned()))
    }

    /// A listing made after every finished restore on this host is about to
    /// be published, so it speaks for those entries now.
    fn forget_restored(&self, host_id: &str) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .restored
            .retain(|(host, _)| host != host_id);
    }

    /// Stop the host's running listing, which may be waiting on a connection
    /// the host no longer owns.
    pub(crate) fn cancel_listing(&self, host_id: &str) {
        if let Some(listing) = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .refreshes_in_flight
            .get_mut(host_id)
        {
            listing.again = false;
            listing.cancellation.cancel();
        }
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

    /// Claim the host's listing and return the token that cancels it. A
    /// caller that finds one running asks it to list again when it finishes
    /// and gets `None`.
    fn begin_refresh(&self, host_id: &str) -> Option<CancellationToken> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(listing) = state.refreshes_in_flight.get_mut(host_id) {
            listing.again = true;
            return None;
        }
        let cancellation = CancellationToken::new();
        state.refreshes_in_flight.insert(
            host_id.to_owned(),
            Listing {
                again: false,
                cancellation: cancellation.clone(),
            },
        );
        Some(cancellation)
    }

    /// Release the host's listing. True when a request arrived while it ran,
    /// so its result may be stale and the host must be listed again.
    fn end_refresh(&self, host_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .refreshes_in_flight
            .remove(host_id)
            .is_some_and(|listing| listing.again)
    }

    /// Reserve an entry for deletion. False when a restore or another
    /// dismiss already holds it.
    fn begin_dismiss(&self, host_id: &str, entry_id: &str) -> bool {
        let key = (host_id.to_owned(), entry_id.to_owned());
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !state.active.contains_key(&key)
            && !state.restored.contains(&key)
            && state.dismissing.insert(key)
    }

    fn end_dismiss(&self, host_id: &str, entry_id: &str) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dismissing
            .remove(&(host_id.to_owned(), entry_id.to_owned()));
    }

    /// Restore `entry_ids` on `host_id`, deduplicating any entries already being
    /// restored by another caller/window and leaving out any a dismiss is
    /// deleting. `on_claim` runs once the new claim is registered (so UI rows
    /// can show `restoring…`) and `run` executes `kwt session restore` for only
    /// the newly claimed IDs outside the lock.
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
                if state.dismissing.contains(&key) || state.restored.contains(&key) {
                    continue;
                }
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
            if let Ok(report) = &result {
                self.mark_restored(host_id, &claimed, report);
            }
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

impl SavedTmuxRestoreCoordinator {
    /// Record the entries kwt rebuilt, before their claim is released, so
    /// their rows never look restorable in between. A listing already
    /// running predates the restore and must not be published.
    fn mark_restored(&self, host_id: &str, claimed: &[String], report: &TmuxRestoreReport) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut any = false;
        for entry in &report.entries {
            if claimed.contains(&entry.id)
                && matches!(entry.outcome.as_str(), "restored" | "partially restored")
            {
                state
                    .restored
                    .insert((host_id.to_owned(), entry.id.clone()));
                any = true;
            }
        }
        if any && let Some(listing) = state.refreshes_in_flight.get_mut(host_id) {
            listing.again = true;
        }
    }
}

/// Project restorable standalone saved tmux entries for one host:
/// - keeps only the default tmux server, the one server whose standalone
///   sessions the sidebar lists, so a restored session has a row to open
///   (entries from another socket directory are dropped when published)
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

/// kwt also lists default servers it saved from other socket directories and
/// restores each on the path it recorded. With a configured socket directory,
/// the server this host lists and attaches is `<directory>/tmux-<uid>/default`
/// and no other.
fn on_listed_server(socket_directory: Option<&str>, entry: &SavedTmuxSession) -> bool {
    socket_directory.is_none_or(|directory| {
        let socket = std::path::Path::new(&entry.socket.path);
        !entry.is_on_default_server()
            || socket.parent().and_then(std::path::Path::parent)
                == Some(std::path::Path::new(directory))
    })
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

fn publish_saved_sessions_locked(
    scene: &Scene,
    host_id: &str,
    socket_directory: Option<&str>,
    sessions: Vec<SavedTmuxSession>,
) {
    let coordinator = &scene.runtime.saved_tmux_restores;
    let mut hosts = scene
        .runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A disconnect clears the list under this same lock; a listing that was
    // still running then must not put it back.
    if let Some(host) = hosts.iter_mut().find(|host| {
        host.id() == host_id
            && !matches!(
                host.connection(),
                crate::HostConnectionState::Disconnected | crate::HostConnectionState::Unavailable
            )
    }) {
        coordinator.forget_restored(host_id);
        let projected: Vec<SavedTmuxSession> = sessions
            .into_iter()
            .filter(|entry| {
                on_listed_server(socket_directory, entry)
                    && !coordinator.is_kill_fenced(
                        host_id,
                        &entry.session,
                        entry.tmux_socket_name(),
                    )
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

fn publish_saved_sessions(
    scene: &Scene,
    host_id: &str,
    socket_directory: Option<&str>,
    sessions: Vec<SavedTmuxSession>,
) {
    let _snapshot_write = begin_snapshot_write(&scene.runtime);
    publish_saved_sessions_locked(scene, host_id, socket_directory, sessions);
}

pub(crate) fn publish_local_saved_sessions(
    scene: &Scene,
    host_id: &str,
    reconfigure_generation: u64,
    endpoint: &host::LocalEndpoint,
    runtime: &host::LinuxRuntimeIdentity,
    socket_directory: Option<&str>,
    sessions: Vec<SavedTmuxSession>,
) {
    let _snapshot_write = begin_snapshot_write(&scene.runtime);
    let host_guard = scene
        .runtime
        .host
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let still_current = scene
        .runtime
        .local_reconfigure_generation
        .load(Ordering::Acquire)
        == reconfigure_generation
        && host_guard.as_ref().is_some_and(|published| {
            published.value.snapshot.endpoint() == endpoint
                && published.value.snapshot.runtime() == runtime
                && published.value.host.socket_directory() == socket_directory
        });
    if !still_current {
        return;
    }
    publish_saved_sessions_locked(scene, host_id, socket_directory, sessions);
    drop(host_guard);
}

/// The scene that started a background task, or another live scene when that
/// one has closed. Saved sessions and kill fences belong to the host, which
/// every scene shows, so their follow-up work must outlive one window.
fn surviving_scene(
    scene: &Weak<Scene>,
    runtime: &Weak<crate::runtime::Runtime>,
) -> Option<Arc<Scene>> {
    let live = |scene: &Arc<Scene>| !scene.closed.load(Ordering::Acquire);
    scene.upgrade().filter(live).or_else(|| {
        let runtime = runtime.upgrade()?;
        crate::runtime::live_scenes(&runtime).into_iter().find(live)
    })
}

pub(crate) fn refresh_local(scene: &Arc<Scene>) {
    if scene.closed.load(Ordering::Acquire) {
        return;
    }
    let Some((host_id, reconfigure_generation, host, endpoint, runtime)) = ({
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
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .and_then(host::LocalConfig::kwt_bundle)?;
            let host_id = scene
                .runtime
                .hosts
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .find(|item| is_local_host_id(item.id()))
                .map(|item| item.id().to_owned())?;
            let reconfigure_generation = scene
                .runtime
                .local_reconfigure_generation
                .load(Ordering::Acquire);
            Some((
                host_id,
                reconfigure_generation,
                context.host.clone(),
                context.snapshot.endpoint().clone(),
                context.snapshot.runtime().clone(),
            ))
        })
    }) else {
        return;
    };
    let Some(cancellation) = scene.runtime.saved_tmux_restores.begin_refresh(&host_id) else {
        return;
    };
    let socket_directory = host.socket_directory().map(str::to_owned);
    let weak_scene = Arc::downgrade(scene);
    let weak_runtime = Arc::downgrade(&scene.runtime);
    let restores = Arc::clone(&scene.runtime.saved_tmux_restores);
    let task_host_id = host_id.clone();
    let spawn_result = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-local",
        Box::new(move || {
            let result = host.discover_saved_tmux_sessions(&endpoint, &runtime, &cancellation);
            // The coordinator outlives this scene, so the next listing must
            // not stay blocked when the scene closed during this one.
            let stale = restores.end_refresh(&task_host_id);
            let Some(scene) = surviving_scene(&weak_scene, &weak_runtime) else {
                return;
            };
            if stale {
                refresh_local(&scene);
            } else if !cancellation.is_cancelled()
                && let Ok(Some(sessions)) = result
            {
                publish_local_saved_sessions(
                    &scene,
                    &task_host_id,
                    reconfigure_generation,
                    &endpoint,
                    &runtime,
                    socket_directory.as_deref(),
                    sessions,
                );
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
    let Some(cancellation) = scene.runtime.saved_tmux_restores.begin_refresh(host_id) else {
        return;
    };
    let socket_directory = host.config().socket_directory().map(str::to_owned);
    let weak_scene = Arc::downgrade(scene);
    let weak_runtime = Arc::downgrade(&scene.runtime);
    let restores = Arc::clone(&scene.runtime.saved_tmux_restores);
    let task_host_id = host_id.to_owned();
    let spawn_result = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-remote",
        Box::new(move || {
            // Listing can install the kwt helper first. A host that is
            // removed or reconnects meanwhile cancels it, releasing its lease.
            let result = host.discover_saved_tmux_sessions(&snapshot, &cancellation);
            drop(snapshot);
            let stale = restores.end_refresh(&task_host_id);
            let Some(scene) = surviving_scene(&weak_scene, &weak_runtime) else {
                return;
            };
            if stale {
                refresh_remote(&scene, &task_host_id);
            } else {
                let still_current = scene
                    .runtime
                    .remote_hosts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&task_host_id)
                    .is_some_and(|entry| entry.generation == generation);
                if still_current && let Ok(sessions) = result {
                    publish_saved_sessions(
                        &scene,
                        &task_host_id,
                        socket_directory.as_deref(),
                        sessions,
                    );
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
    let weak_runtime = Arc::downgrade(&scene.runtime);
    let restores = Arc::clone(&scene.runtime.saved_tmux_restores);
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
            // Lift the fence only when kwt confirms it forgot the saved copy.
            // The fence is shared by every window, so lift it even when the
            // window that killed the session has closed.
            if result.is_ok() {
                restores.lift_kill_fence(&host_id, &session_name, socket_name.as_deref());
            }
            if let Some(scene) = surviving_scene(&weak_scene, &weak_runtime) {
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
    let weak_runtime = Arc::downgrade(&scene.runtime);
    let restores = Arc::clone(&scene.runtime.saved_tmux_restores);
    let _ = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-forget-remote",
        Box::new(move || {
            let result = host.forget_saved_tmux_session(
                &snapshot,
                &kwt_socket,
                &identity,
                &CancellationToken::new(),
            );
            if result.is_ok() {
                restores.lift_kill_fence(&host_id, &session_name, socket_name.as_deref());
            }
            if let Some(scene) = surviving_scene(&weak_scene, &weak_runtime) {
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
    opening: Option<(SavedTmuxSession, crate::SavedRestoreIntent)>,
    report: &TmuxRestoreReport,
) {
    let scene = &workspace.scene;
    if is_local_host_id(host_id) {
        let _ = workspace.refresh_reanchored();
        refresh_local(scene);
    } else {
        if let SavedTarget::Remote {
            snapshot,
            connection_generation,
            ..
        } = target
        {
            refresh_remote_inventory(scene, host_id, *connection_generation, snapshot);
        }
        refresh_remote(scene, host_id);
    }
    if let Some((entry, intent)) = opening
        && report.entries.iter().any(|item| {
            item.id == entry.id
                && matches!(item.outcome.as_str(), "restored" | "partially restored")
        })
    {
        if wait_until_listed(scene, host_id, &entry.session) {
            scene::push_operation_event(
                scene,
                WorkspaceEvent::SavedTmuxSessionRestored {
                    selection: SessionSelection::new(host_id, endpoint_name, &entry.session),
                    intent,
                },
            );
        } else if !scene.closed.load(Ordering::Acquire) {
            scene::push_operation_event(
                scene,
                WorkspaceEvent::Error(format!(
                    "Restored “{}”, but the session list does not show it yet.",
                    entry.session
                )),
            );
        }
    }
    // Reported after the open request: opening a session clears the notice,
    // and what did not come back cleanly must stay visible.
    let problems = report.problems();
    if !problems.is_empty() {
        scene::push_operation_event(scene, WorkspaceEvent::Error(problems.join("\n")));
    }
}

/// Record where the person is as they ask to restore one session.
pub(crate) fn begin_restore_intent(scene: &Scene, host_id: &str) -> crate::SavedRestoreIntent {
    crate::SavedRestoreIntent {
        id: scene.saved_restore_intent.fetch_add(1, Ordering::AcqRel) + 1,
        navigation_generation: scene.navigation_generation.load(Ordering::Acquire),
        selected_host: scene
            .selected_host
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        local_reconfigure_generation: is_local_host_id(host_id).then(|| {
            scene
                .runtime
                .local_reconfigure_generation
                .load(Ordering::Acquire)
        }),
    }
}

/// Publish a fresh session list for the connection the restore ran on.
/// Another restore or a background reconciliation can publish in between,
/// which rejects this read; read again against the list it published.
pub(crate) fn refresh_remote_inventory(
    scene: &Scene,
    host_id: &str,
    connection_generation: u64,
    expected: &host::RemoteTmuxSnapshot,
) {
    for _ in 0..3 {
        let Ok((host, snapshot)) = crate::runtime::recapture_remote_attachment_context(
            &scene.runtime,
            host_id,
            connection_generation,
            expected,
        ) else {
            return;
        };
        let cancellation = CancellationToken::new();
        let Ok(inventory) = host.refresh(snapshot.lease(), &cancellation) else {
            return;
        };
        // Publishing a new inventory generation would invalidate an in-flight open.
        let _operation = scene
            .runtime
            .session_operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if scene::publish_remote_inventory(
            scene,
            host_id,
            connection_generation,
            &snapshot,
            &cancellation,
            inventory,
        )
        .is_ok()
        {
            return;
        }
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
        let mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation = lock_live_navigation(&self.scene)?;
        let (was_auto, is_auto) = {
            let mut settings = self
                .scene
                .runtime
                .settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let settings = settings
                .as_mut()
                .ok_or_else(|| WorkspaceError::new("Agent settings storage is unavailable"))?;
            let previous = settings.config.agents();
            let mut preferences = previous;
            update(&mut preferences);
            let roots = settings.roots.clone();
            settings
                .config
                .replace_agents(&roots, preferences)
                .map_err(|error| WorkspaceError::new(error.to_string()))?;
            (
                previous.auto_install_agent_hooks,
                preferences.auto_install_agent_hooks,
            )
        };
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        drop(navigation);
        drop(mutation);
        if !was_auto && is_auto {
            crate::agent_hooks::maybe_maintain_ready_hosts(&self.scene.runtime);
        }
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
    #[allow(clippy::too_many_lines)]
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
        // An entry kwt already rebuilt is left out: asking again would find
        // its name in use, and would replace the request that opens it.
        let restores = &self.scene.runtime.saved_tmux_restores;
        let mut valid_entries = Vec::new();
        for id in requested_ids {
            if let Some(entry) = listed.iter().find(|item| item.id == id)
                && !restores.was_restored(host_id, &id)
            {
                valid_entries.push(entry.clone());
            }
        }
        if valid_entries.is_empty() {
            return Ok(());
        }
        let target = resolve_saved_target(&self.scene, host_id)?;
        let continuing = continuing || self.configured_agents().continue_interrupted_agents;
        let host_id = host_id.to_owned();
        let ids: Vec<String> = valid_entries.iter().map(|entry| entry.id.clone()).collect();
        // Asking for one session supersedes an earlier request still
        // running, so only the latest one opens.
        let opening = (valid_entries.len() == 1).then(|| {
            (
                valid_entries[0].clone(),
                begin_restore_intent(&self.scene, &host_id),
            )
        });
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
                            opening,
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
                    // Reserved under the lock a restore claims with, so a
                    // restore that started first keeps its launch records.
                    let restores = &scene.runtime.saved_tmux_restores;
                    if !restores.begin_dismiss(&host_id, &entry_id) {
                        return;
                    }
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
                    restores.end_dismiss(&host_id, &entry_id);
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
            if thread_b.is_finished() {
                release.wait();
                panic!("the second restore ended without joining the first");
            }
            thread::yield_now();
        }
        release.wait();

        let report_a = thread_a.join().unwrap().expect("thread A restore");
        let report_b = thread_b.join().unwrap().expect("thread B joined restore");

        assert_eq!(calls.load(Ordering::Acquire), 1);
        coordinator.forget_restored("ssh:studio");
        assert!(!coordinator.is_restoring("ssh:studio", "snap-1"));
        assert!(report_a.entries[0].notes.is_empty());
        assert_eq!(
            report_b.entries[0].notes,
            vec!["another window restored it without continuing its agents"]
        );
    }

    fn restored(id: &str) -> TmuxRestoreEntry {
        TmuxRestoreEntry {
            id: id.to_owned(),
            session: Some(id.to_owned()),
            outcome: "restored".to_owned(),
            reason: None,
            notes: Vec::new(),
            panes: Vec::new(),
        }
    }

    #[test]
    fn a_dismiss_and_a_restore_never_hold_the_same_entry() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        let ids = ["gone".to_owned(), "kept".to_owned()];

        // An entry being dismissed is left out of a restore that starts later.
        assert!(coordinator.begin_dismiss("local", "gone"));
        assert!(!coordinator.begin_dismiss("local", "gone"));
        let report = coordinator
            .restore(
                "local",
                &ids,
                false,
                || {},
                |claimed| {
                    assert_eq!(claimed, ["kept"]);
                    // An entry being restored cannot be dismissed.
                    assert!(!coordinator.begin_dismiss("local", "kept"));
                    Ok(TmuxRestoreReport {
                        entries: vec![restored("kept")],
                    })
                },
            )
            .expect("restore of the entry not being dismissed");
        assert_eq!(report.entries, [restored("kept")]);

        // The dismissed entry is free again once the dismiss ends.
        coordinator.end_dismiss("local", "gone");
        assert!(coordinator.begin_dismiss("local", "gone"));
    }

    #[test]
    fn a_listing_asked_for_while_one_runs_marks_that_one_stale() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        assert!(coordinator.begin_refresh("local").is_some());
        assert!(
            !coordinator.end_refresh("local"),
            "nothing changed while it ran"
        );

        assert!(coordinator.begin_refresh("local").is_some());
        assert!(
            coordinator.begin_refresh("local").is_none(),
            "one listing per host at a time"
        );
        assert!(coordinator.begin_refresh("ssh:studio").is_some());
        assert!(
            coordinator.end_refresh("local"),
            "a request during the listing means its result may be old"
        );
        assert!(!coordinator.end_refresh("ssh:studio"));
    }

    #[test]
    fn removing_a_host_cancels_only_its_own_listing() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        let studio = coordinator.begin_refresh("ssh:studio").unwrap();
        let other = coordinator.begin_refresh("ssh:other").unwrap();

        coordinator.cancel_listing("ssh:studio");

        assert!(studio.is_cancelled());
        assert!(!other.is_cancelled());
        // Nothing is listing this host; there is nothing to cancel.
        coordinator.cancel_listing("local");
    }

    #[test]
    fn a_restored_entry_stays_busy_until_a_listing_made_after_the_restore() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        // This listing started before the restore, so it may still say the
        // entry can be restored.
        assert!(coordinator.begin_refresh("local").is_some());
        let ids = ["work".to_owned(), "notes".to_owned()];
        let report = coordinator
            .restore(
                "local",
                &ids,
                false,
                || {},
                |_| {
                    let mut failed = restored("notes");
                    "failed".clone_into(&mut failed.outcome);
                    Ok(TmuxRestoreReport {
                        entries: vec![restored("work"), failed],
                    })
                },
            )
            .unwrap();
        assert_eq!(report.entries.len(), 2);

        assert!(coordinator.is_restoring("local", "work"));
        assert!(coordinator.was_restored("local", "work"));
        assert!(
            !coordinator.is_restoring("local", "notes"),
            "a failed restore can be tried again"
        );
        assert!(!coordinator.begin_dismiss("local", "work"));
        assert!(
            coordinator.end_refresh("local"),
            "the older listing is discarded"
        );

        // A second request for the rebuilt entry runs nothing.
        let again = coordinator
            .restore(
                "local",
                &["work".to_owned()],
                false,
                || {},
                |_| panic!("kwt would find the name in use"),
            )
            .unwrap();
        assert!(again.entries.is_empty());

        // A listing made afterwards speaks for the entry from then on.
        coordinator.forget_restored("local");
        assert!(!coordinator.is_restoring("local", "work"));
        assert!(coordinator.begin_dismiss("local", "work"));
    }

    #[test]
    fn only_the_latest_restore_request_on_the_selected_host_opens() {
        let workspace = Workspace::preview(crate::WorkspaceSnapshot::ready(
            crate::Appearance::default(),
            "Ubuntu",
            Vec::new(),
        ));
        let first = begin_restore_intent(&workspace.scene, "wsl");
        assert!(workspace.saved_restore_intent_is_current(&first));

        let second = begin_restore_intent(&workspace.scene, "wsl");
        assert!(!workspace.saved_restore_intent_is_current(&first));
        assert!(workspace.saved_restore_intent_is_current(&second));

        *workspace.scene.selected_host.write().unwrap() = Some("ssh:studio".to_owned());
        assert!(!workspace.saved_restore_intent_is_current(&second));

        let third = begin_restore_intent(&workspace.scene, "ssh:studio");
        workspace
            .scene
            .navigation_generation
            .fetch_add(1, Ordering::AcqRel);
        assert!(!workspace.saved_restore_intent_is_current(&third));

        let fourth = begin_restore_intent(&workspace.scene, "ssh:studio");
        let nav_before = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);
        workspace.invalidate_saved_restore_intent();
        assert!(!workspace.saved_restore_intent_is_current(&fourth));
        assert_eq!(
            workspace
                .scene
                .navigation_generation
                .load(Ordering::Acquire),
            nav_before
        );
    }

    #[test]
    fn a_configured_socket_directory_offers_only_its_own_default_server() {
        let directory = Some("/run/user/1000/tmux");
        let at = |path: &str| {
            let mut entry = saved_entry("entry", "work", "default", 100, false, false);
            path.clone_into(&mut entry.socket.path);
            entry
        };
        assert!(on_listed_server(
            directory,
            &at("/run/user/1000/tmux/tmux-1000/default")
        ));
        // kwt restores each entry on the path it recorded. These would come
        // back on a server this host does not list.
        assert!(!on_listed_server(directory, &at("/tmp/tmux-1000/default")));
        assert!(!on_listed_server(
            directory,
            &at("/run/user/1000/tmux/nested/tmux-1000/default")
        ));
        // Without a configured directory there is nothing to compare with.
        assert!(on_listed_server(None, &at("/tmp/tmux-1000/default")));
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
            saved_entry("wt", "repo-main", "default", 300, true, false),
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
