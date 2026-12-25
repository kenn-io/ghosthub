//! Process-wide runtime state shared by every scene.

use crate::{
    Appearance, Arc, AtomicBool, AtomicU64, AtomicUsize, AttachRequest, CancellationToken,
    DiagnosticKind, HashMap, HerdrCoreInventory, HerdrInventory, HerdrLaunchPrecondition,
    HerdrLaunchTarget, HerdrLifecycleReconciliation, HerdrLifecycleState, HerdrOperationKey,
    HerdrSessionName, HerdrSessionState, HostConnectionState, HostContext, HostDiagnostic,
    HostItem, HostSnapshot, KwtSshExecutable, KwtState, KwtWorktreeListing, LocalConfig,
    LocalDiscovery, LocalExecutable, LocalHerdrLifecycle, Mutex, Ordering, PendingCreation,
    PendingKwtCreation, PresentationKey, ProjectItem, Published, RefreshRuntime,
    RemoteAttachmentAttempt, RemoteConstructiveState, RemoteConstructiveTarget, RemoteEntry,
    RemoteHerdrAttachRequest, RemoteHerdrCoreAttachRequest, RemoteHerdrCreateRequest,
    RemoteTmuxAttachRequest, RemoteTmuxCreateRequest, RemoteTmuxSnapshot,
    RemoteZellijAttachRequest, RemoteZellijCreateRequest, RuntimeHost, RuntimeRemoteHost, RwLock,
    Scene, SessionItem, SessionKind, SessionName, SessionSelection, SettingsState,
    SharedCommandRunner, SshExecutable, SuppressedHerdrPresentation, Weak, WorkspaceContent,
    WorkspaceError, ZellijInventory, ZellijSessionName, apply_herdr_core_inventory,
    apply_herdr_inventory, apply_zellij_inventory, current_remote_context, is_local_host_id,
    kwt_tmux_presentation_key, refreshed_session_name, remote_snapshot_authority_matches,
    resolve_remote_herdr_attach_target, resolve_remote_herdr_core_attach_target,
    resolve_remote_zellij_attach_target, validate_herdr_launch_precondition,
};
pub(crate) fn equivalent_tmux_presentation_key(
    runtime: &Runtime,
    request: &AttachRequest,
) -> Option<PresentationKey> {
    let published_host = runtime
        .host
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let host = published_host.as_ref().filter(|published| {
        published.value.snapshot.endpoint() == &request.endpoint
            && published.value.snapshot.runtime() == &request.runtime
    })?;
    kwt_tmux_presentation_key(request, &host.value.snapshot)
}

/// Process-wide state: host connections, inventory discovery and
/// reconciliation, mutation serialization, and generation-fenced revision
/// publication. One `Runtime` exists per process and is shared by every
/// `Scene`.
#[allow(
    clippy::struct_field_names,
    reason = "`refresh_runtime` keeps the established RefreshRuntime service name"
)]
pub(crate) struct Runtime {
    /// Weak self-reference for scheduling runtime-scoped background workers
    /// without threading `&Arc<Runtime>` through every publication helper.
    pub(crate) self_weak: std::sync::OnceLock<Weak<Self>>,
    pub(crate) appearance: RwLock<Appearance>,
    pub(crate) cursor_default: crate::CursorDefault,
    pub(crate) host_scoped_inventory: bool,
    pub(crate) local_config: RwLock<Option<LocalConfig>>,
    pub(crate) local_executable: Mutex<Option<LocalExecutable>>,
    pub(crate) hosts: RwLock<Vec<HostItem>>,
    pub(crate) inventory_state: Mutex<WorkspaceContent>,
    pub(crate) revision: AtomicU64,
    pub(crate) snapshot_writers: AtomicUsize,
    pub(crate) remote_publication: Mutex<()>,
    pub(crate) presentation_generation: AtomicU64,
    pub(crate) operation_sequence: AtomicU64,
    pub(crate) host: Mutex<Option<Published<HostContext>>>,
    pub(crate) remote_hosts: Mutex<HashMap<String, RemoteEntry>>,
    pub(crate) rex_connections: crate::rex::Connections,
    pub(crate) rex_kills: crate::rex::KillCoordinator,
    pub(crate) saved_tmux_restores: Arc<crate::saved_sessions::SavedTmuxRestoreCoordinator>,
    pub(crate) t3: crate::t3::State,
    pub(crate) remote_runner: SharedCommandRunner,
    pub(crate) remote_controller: Option<KwtSshExecutable>,
    pub(crate) ssh_executable: Option<SshExecutable>,
    pub(crate) remote_kwt_bundles: Vec<(host::RemoteKwtTarget, host::KwtBundle)>,
    pub(crate) settings: Mutex<Option<SettingsState>>,
    /// Serializes every settings mutation from persistence through runtime
    /// publication, so concurrent scenes cannot publish out of persistence
    /// order and an edit cannot republish a host a racing removal deleted.
    /// Acquired before any scene navigation lock.
    pub(crate) settings_mutation: Mutex<()>,
    pub(crate) discovery_cancel: Mutex<Option<CancellationToken>>,
    /// Serializes pump passes; with `Workspace::drain_events` reduced to an
    /// inbox read, the pump is structurally the only internal consumer of
    /// worker events.
    pub(crate) event_drain: Mutex<()>,
    pub(crate) zellij_kills: Mutex<ZellijKillState>,
    /// Successful protected kills invalidate earlier opens for the same endpoint.
    pub(crate) protected_tmux_kills: Mutex<HashMap<crate::remote_workspace::KillKey, u64>>,
    /// Latched once the background event pump is scheduled.
    pub(crate) pump_started: AtomicBool,
    /// Serializes pump scheduling so `pump_started` is truthful (see
    /// `start_event_pump`).
    pub(crate) pump_scheduling: Mutex<()>,
    pub(crate) herdr_lifecycle: Mutex<HerdrLifecycleState>,
    pub(crate) session_operations: Mutex<()>,
    pub(crate) remote_constructive_in_flight: AtomicBool,
    pub(crate) refresh_generation: AtomicU64,
    pub(crate) local_reconfigure_generation: AtomicU64,
    pub(crate) refresh_finished: AtomicU64,
    pub(crate) refresh_publication: Mutex<()>,
    pub(crate) inventory_cadence_started: AtomicBool,
    pub(crate) agent_attention: Mutex<crate::agent_attention::State>,
    pub(crate) agent_hooks: Mutex<crate::agent_hooks::State>,
    pub(crate) integrations: Mutex<crate::integrations::State>,
    pub(crate) app_update: Mutex<crate::update::State>,
    pub(crate) attention_polls: Mutex<crate::remote_attention::Polls>,
    pub(crate) kwt_cadence_started: AtomicBool,
    pub(crate) kwt_refresh_generation: AtomicU64,
    pub(crate) kwt_discovery_cancel: Mutex<Option<CancellationToken>>,
    pub(crate) kwt_publication: Mutex<()>,
    pub(crate) kwt_mutation_in_flight: AtomicBool,
    pub(crate) kwt_worktree_listing: Mutex<Option<KwtWorktreeListing>>,
    pub(crate) kwt_directory_browses: Mutex<Vec<crate::kwt_directory::BrowseReservation>>,
    pub(crate) pending_kwt_creations: Mutex<Vec<PendingKwtCreation>>,
    pub(crate) discovery: Arc<dyn LocalDiscovery>,
    pub(crate) refresh_runtime: Arc<dyn RefreshRuntime>,
    pub(crate) scene_sequence: AtomicU64,
    pub(crate) scenes: Mutex<Vec<(SceneId, Weak<Scene>)>>,
    pub(crate) window_state: crate::window_state::WindowState,
    pub(crate) preview_cache_swept: AtomicBool,
}

/// Opaque identity of one scene over the shared runtime, minted
/// monotonically for the life of the process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SceneId(u64);

pub(crate) fn next_scene_id(runtime: &Runtime) -> SceneId {
    SceneId(
        runtime
            .scene_sequence
            .fetch_add(1, Ordering::AcqRel)
            .checked_add(1)
            .expect("workspace scene sequence exhausted"),
    )
}

pub(crate) fn register_scene(runtime: &Runtime, scene: &Arc<Scene>) {
    let mut scenes = runtime
        .scenes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    scenes.retain(|(_, registered)| registered.strong_count() > 0);
    scenes.push((scene.id, Arc::downgrade(scene)));
}

/// Remove one closed scene from the registry so no later broadcast,
/// fan-out, or pump pass collects it, even while background tasks still
/// hold strong references to it. Idempotent; dead registrations are pruned
/// on the way through.
pub(crate) fn unregister_scene(runtime: &Runtime, id: SceneId) {
    runtime
        .scenes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|(registered, scene)| *registered != id && scene.strong_count() > 0);
}

/// Collect strong references to every live scene in registration order,
/// pruning dead registrations. The registry lock is released before the
/// references are returned, so scene locks are only ever taken after
/// runtime locks and no caller can observe a scene mid-drop. Callers that
/// hold locks on multiple scenes at once must acquire them in the returned
/// registration order so multi-scene acquisition has one global order.
pub(crate) fn live_scenes(runtime: &Runtime) -> Vec<Arc<Scene>> {
    let mut registry = runtime
        .scenes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry.retain(|(_, registered)| registered.strong_count() > 0);
    registry
        .iter()
        .filter_map(|(_, registered)| registered.upgrade())
        .collect()
}

/// Find one live scene to re-anchor a cadence on, or clear the cadence's
/// started flag when none remains. The lookup and the clear happen under
/// the scene registry lock — the same lock scene registration takes — so a
/// concurrently registering scene is either found here or registers after
/// the clear and restarts the cadence through its startup gate. No
/// interleaving leaves a live scene behind a cleared, unscheduled cadence.
pub(crate) fn cadence_fallback_scene(
    runtime: &Runtime,
    started: &AtomicBool,
) -> Option<Arc<Scene>> {
    let mut registry = runtime
        .scenes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry.retain(|(_, registered)| registered.strong_count() > 0);
    if let Some(scene) = registry.iter().find_map(|(_, registered)| {
        registered
            .upgrade()
            .filter(|scene| !scene.closed.load(Ordering::Acquire))
    }) {
        return Some(scene);
    }
    started.store(false, Ordering::Release);
    None
}

/// One reservable Zellij kill target. Zellij sessions have no stable
/// generations, so identity is by name on one host runtime; the fence
/// keeps two confirmed kills for the same name from queuing, where the
/// later one would kill a newly discovered same-name replacement.
pub(crate) type ZellijKillKey = (String, String, String);

#[derive(Default)]
pub(crate) struct ZellijKillState {
    in_flight: std::collections::HashSet<ZellijKillKey>,
    revisions: std::collections::HashMap<ZellijKillKey, u64>,
}

pub(crate) enum ZellijKillReservation {
    /// Reserved at the dialog's expected revision.
    Reserved,
    /// A kill for the same target is already confirmed or running.
    InFlight,
    /// A kill for the same target completed after the dialog appeared;
    /// its revision moved past the dialog's, so confirming would kill a
    /// same-name replacement.
    Stale,
}

/// Reserve one Zellij kill at the revision its confirmation dialog was
/// created against. Binding the dialog to its creation-time revision
/// closes the window where a kill completes between the dialog leaving
/// its slot and the reservation: the completed kill advanced the
/// revision, so the stale dialog can no longer reserve.
pub(crate) fn reserve_zellij_kill(
    runtime: &Runtime,
    key: ZellijKillKey,
    expected_revision: u64,
) -> ZellijKillReservation {
    let mut kills = runtime
        .zellij_kills
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if kills.revisions.get(&key).copied().unwrap_or(0) != expected_revision {
        return ZellijKillReservation::Stale;
    }
    if !kills.in_flight.insert(key) {
        return ZellijKillReservation::InFlight;
    }
    ZellijKillReservation::Reserved
}

/// The revision a new confirmation dialog must bind to.
pub(crate) fn zellij_kill_revision(runtime: &Runtime, key: &ZellijKillKey) -> u64 {
    runtime
        .zellij_kills
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .revisions
        .get(key)
        .copied()
        .unwrap_or(0)
}

/// Whether a reserved kill is still current once its task holds the
/// operation lane; a completed kill of the same target advanced the
/// revision, and the stale task must refuse rather than kill again.
pub(crate) fn zellij_kill_is_current(
    runtime: &Runtime,
    key: &ZellijKillKey,
    revision: u64,
) -> bool {
    let kills = runtime
        .zellij_kills
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    kills.revisions.get(key).copied().unwrap_or(0) == revision
}

/// Release one reserved kill; a completed kill advances the target's
/// revision so anything still holding the old one is fenced.
pub(crate) fn release_zellij_kill(runtime: &Runtime, key: &ZellijKillKey, completed: bool) {
    let mut kills = runtime
        .zellij_kills
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    kills.in_flight.remove(key);
    if completed {
        *kills.revisions.entry(key.clone()).or_insert(0) += 1;
    }
}

/// Find one live, not-closed scene by id, for work that must land on
/// exactly its owning scene or nowhere.
pub(crate) fn scene_by_id(runtime: &Runtime, id: SceneId) -> Option<Arc<Scene>> {
    let registry = runtime
        .scenes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry
        .iter()
        .find(|(scene_id, _)| *scene_id == id)
        .and_then(|(_, registered)| registered.upgrade())
        .filter(|scene| !scene.closed.load(Ordering::Acquire))
}

/// Visit every live scene with strong references collected before any
/// scene lock is taken.
pub(crate) fn for_each_scene(runtime: &Runtime, mut visit: impl FnMut(&Arc<Scene>)) {
    for scene in &live_scenes(runtime) {
        visit(scene);
    }
}

pub(crate) struct SnapshotWrite<'a> {
    pub(crate) writers: &'a AtomicUsize,
}

pub(crate) fn remote_host_for_connection(
    native_host: Option<RuntimeRemoteHost>,
) -> Result<RuntimeRemoteHost, host::RemoteTmuxError> {
    native_host.ok_or_else(|| {
        host::RemoteTmuxError::transport("Native SSH support is unavailable for this host")
    })
}

pub(crate) fn pending_remote_constructive_snapshot(
    runtime: &Runtime,
    host_id: &str,
    generation: u64,
    target: &RemoteConstructiveTarget,
) -> Option<RemoteTmuxSnapshot> {
    runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(host_id)
        .and_then(|entry| {
            (entry.generation == generation
                && matches!(
                    entry.constructive_cancellation.as_ref(),
                    Some(RemoteConstructiveState::PendingReconciliation(current))
                        if current == target
                ))
            .then_some(entry.context.as_ref())
            .flatten()
            .filter(|context| context.generation == generation)
            .map(|context| context.snapshot.clone())
        })
}

pub(crate) fn pending_remote_constructive_target(
    runtime: &Runtime,
    host_id: &str,
) -> Option<RemoteConstructiveTarget> {
    runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(host_id)
        .and_then(|entry| match entry.constructive_cancellation.as_ref() {
            Some(RemoteConstructiveState::PendingReconciliation(target)) => Some(target.clone()),
            Some(RemoteConstructiveState::Active { .. }) | None => None,
        })
}

pub(crate) fn clear_pending_remote_constructive(
    runtime: &Runtime,
    host_id: &str,
    generation: u64,
    target: &RemoteConstructiveTarget,
) {
    let mut entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(entry) = entries.get_mut(host_id) else {
        return;
    };
    if entry.generation == generation
        && matches!(
            entry.constructive_cancellation.as_ref(),
            Some(RemoteConstructiveState::PendingReconciliation(current)) if current == target
        )
    {
        entry.constructive_cancellation = None;
    }
}

pub(crate) fn set_remote_host_snapshot(
    runtime: &Runtime,
    host_id: &str,
    snapshot: &RemoteTmuxSnapshot,
) {
    let mut hosts = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(host) = hosts.iter_mut().find(|host| host.id == host_id) else {
        return;
    };
    host.connection = HostConnectionState::Ready;
    host.route_identity = Some(snapshot.route_identity().to_owned());
    host.connection_generation = Some(snapshot.lease_generation());
    host.sessions = snapshot
        .sessions()
        .iter()
        .map(SessionItem::from_discovered)
        .collect();
    host.diagnostic = None;
    host.tmux_available = snapshot.tmux_binary().is_some();
    host.tmux_diagnostic = snapshot
        .tmux_diagnostic()
        .map(|error| HostDiagnostic::new(error.kind(), error.to_string()));
    host.kwt_sessions = snapshot
        .sessions_on(host::RemoteTmuxServer::Kwt)
        .iter()
        .map(SessionItem::from_discovered)
        .collect();
    host.kwt_tmux_diagnostic = snapshot
        .kwt_tmux_diagnostic()
        .map(|error| HostDiagnostic::new(error.kind(), error.to_string()));
    crate::reconcile_kwt_session_availability(host);
    apply_herdr_inventory(host, snapshot.herdr());
    apply_herdr_core_inventory(host, snapshot.herdr_core());
    apply_zellij_inventory(host, snapshot.zellij());
    host.inventory_reads += 1;
    if runtime.remote_kwt_bundles.is_empty() {
        host.kwt_inventory_reads += 1;
        host.rex_inventory_reads += 1;
    }
    drop(hosts);
    crate::agent_attention::record_discovered(runtime, host_id, None, snapshot.sessions());
    crate::agent_attention::record_discovered(
        runtime,
        host_id,
        Some("kwt"),
        snapshot.sessions_on(host::RemoteTmuxServer::Kwt),
    );
    runtime.revision.fetch_add(1, Ordering::Release);
    crate::agent_attention::refresh_focused_scenes_for_host(runtime, host_id);
}

pub(crate) fn set_remote_herdr_launch_pending(
    runtime: &Runtime,
    host_id: &str,
    name: &str,
    pending: bool,
) {
    let mut hosts = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(session) = hosts
        .iter_mut()
        .find(|host| host.id == host_id)
        .and_then(|host| {
            host.herdr_sessions
                .iter_mut()
                .find(|session| session.name == name)
        })
    else {
        return;
    };
    if session.launch_pending != pending {
        session.launch_pending = pending;
        runtime.revision.fetch_add(1, Ordering::Release);
    }
}

pub(crate) fn set_remote_host_state(
    runtime: &Runtime,
    host_id: &str,
    connection: HostConnectionState,
    sessions: Option<Vec<SessionItem>>,
    diagnostic: Option<HostDiagnostic>,
) {
    let mut hosts = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(host) = hosts.iter_mut().find(|host| host.id == host_id) else {
        return;
    };
    host.connection = connection;
    if connection != HostConnectionState::Ready {
        host.route_identity = None;
        host.connection_generation = None;
    }
    if let Some(sessions) = sessions {
        host.sessions = sessions;
    }
    if matches!(
        connection,
        HostConnectionState::Disconnected | HostConnectionState::Unavailable
    ) {
        host.saved_tmux_sessions.clear();
    }
    if connection == HostConnectionState::Unavailable {
        host.inventory_reads += 1;
        host.kwt_inventory_reads += 1;
        host.rex_inventory_reads += 1;
    }
    host.diagnostic = diagnostic;
    runtime.revision.fetch_add(1, Ordering::Release);
}

impl Drop for SnapshotWrite<'_> {
    fn drop(&mut self) {
        self.writers.fetch_sub(1, Ordering::Release);
    }
}

pub(crate) fn begin_snapshot_write(runtime: &Runtime) -> SnapshotWrite<'_> {
    runtime.snapshot_writers.fetch_add(1, Ordering::AcqRel);
    SnapshotWrite {
        writers: &runtime.snapshot_writers,
    }
}

/// Read one scene's snapshot at a revision composed from the runtime and
/// scene revision counters. The global snapshot-writer gate still spans
/// cross-tier writes, and the composed revision is monotonic because both
/// counters only grow.
pub(crate) fn read_scene_revision_consistent<T>(
    runtime: &Runtime,
    scene: &Scene,
    mut read: impl FnMut(u64) -> T,
) -> T {
    loop {
        while runtime.snapshot_writers.load(Ordering::Acquire) != 0 {
            std::thread::yield_now();
        }
        let runtime_before = runtime.revision.load(Ordering::Acquire);
        let scene_before = scene.revision.load(Ordering::Acquire);
        let value = read(runtime_before.saturating_add(scene_before));
        if runtime.snapshot_writers.load(Ordering::Acquire) == 0
            && runtime.revision.load(Ordering::Acquire) == runtime_before
            && scene.revision.load(Ordering::Acquire) == scene_before
        {
            return value;
        }
    }
}

#[cfg(test)]
pub(crate) fn read_revision_consistent<T>(
    revision: &AtomicU64,
    writers: &AtomicUsize,
    mut read: impl FnMut(u64) -> T,
) -> T {
    loop {
        while writers.load(Ordering::Acquire) != 0 {
            std::thread::yield_now();
        }
        let before = revision.load(Ordering::Acquire);
        let value = read(before);
        if writers.load(Ordering::Acquire) == 0 && revision.load(Ordering::Acquire) == before {
            return value;
        }
    }
}

pub(crate) fn finish_herdr_launch(runtime: &Runtime, key: &HerdrOperationKey) {
    if runtime
        .herdr_lifecycle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish_launch(key)
    {
        runtime.revision.fetch_add(1, Ordering::Release);
    }
}

pub(crate) fn finish_pending_creation(runtime: &Runtime, pending: &PendingCreation) {
    if let Some(key) = &pending.herdr_operation {
        finish_herdr_launch(runtime, key);
    }
}

pub(crate) fn require_current_kwt_selection(
    runtime: &Runtime,
    selection: &SessionSelection,
) -> Result<(), WorkspaceError> {
    let Some(mode) = selection.tmux_attach_mode() else {
        return Ok(());
    };
    let hosts = runtime
        .hosts
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let exact_worktree = hosts
        .iter()
        .filter(|host| {
            host.id() == selection.host_id()
                && host.endpoint() == selection.endpoint()
                && host.connection() == HostConnectionState::Ready
        })
        .flat_map(HostItem::projects)
        .flat_map(ProjectItem::worktrees)
        .any(|worktree| {
            worktree.session_name() == selection.session()
                && worktree.tmux_socket_name() == selection.tmux_socket_name()
                && worktree.tmux_attach_mode() == mode
                && worktree.path() == selection.worktree_path().unwrap_or_default()
                && worktree.generation() == selection.worktree_generation()
        })
        || hosts
            .iter()
            .filter(|host| {
                host.id() == selection.host_id()
                    && host.endpoint() == selection.endpoint()
                    && host.connection() == HostConnectionState::Ready
            })
            .flat_map(HostItem::directory_workspaces)
            .any(|workspace| {
                workspace.session_name() == selection.session()
                    && workspace.tmux_socket_name() == selection.tmux_socket_name()
                    && workspace.tmux_attach_mode() == mode
                    && workspace.path() == selection.worktree_path().unwrap_or_default()
                    && selection.worktree_generation().is_none()
            });
    if exact_worktree {
        Ok(())
    } else {
        Err(WorkspaceError::new(
            "KWT workspace is not in the current inventory",
        ))
    }
}

pub(crate) fn capture_remote_herdr_create_request(
    runtime: &Runtime,
    host_id: &str,
    endpoint: &str,
    name: HerdrSessionName,
) -> Result<RemoteHerdrCreateRequest, WorkspaceError> {
    require_host_session_actions(
        runtime,
        &SessionSelection::herdr(host_id, endpoint, name.as_str()),
    )?;
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(host_id)
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before creating a session"))?;
    if context.snapshot.endpoint() != endpoint {
        return Err(WorkspaceError::new(
            "SSH endpoint changed; refresh before creating the session",
        ));
    }
    let HerdrInventory::Available {
        executable,
        sessions,
        ..
    } = context.snapshot.herdr()
    else {
        return Err(WorkspaceError::new(
            "Herdr is not available on this SSH host",
        ));
    };
    if sessions
        .iter()
        .any(|session| session.name() == name.as_str())
    {
        return Err(WorkspaceError::new(
            "a Herdr session with this name already exists; restart it instead",
        ));
    }
    Ok(RemoteHerdrCreateRequest {
        host_id: host_id.to_owned(),
        connection_generation: entry.generation,
        host: context.host.clone(),
        snapshot: context.snapshot.clone(),
        executable: executable.clone(),
        name: HerdrLaunchTarget::created(name),
        precondition: HerdrLaunchPrecondition::Absent,
    })
}

pub(crate) fn capture_remote_tmux_create_request(
    runtime: &Runtime,
    host_id: &str,
    endpoint: &str,
    name: SessionName,
) -> Result<RemoteTmuxCreateRequest, WorkspaceError> {
    require_host_session_actions(
        runtime,
        &SessionSelection::new(host_id, endpoint, name.as_str()),
    )?;
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(host_id)
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before creating a session"))?;
    if context.snapshot.endpoint() != endpoint {
        return Err(WorkspaceError::new(
            "SSH endpoint changed; refresh before creating the session",
        ));
    }
    let executable = context
        .snapshot
        .tmux_binary()
        .ok_or_else(|| WorkspaceError::new("tmux is not available on this SSH host"))?;
    if context
        .snapshot
        .sessions()
        .iter()
        .any(|session| session.name() == name.as_str())
    {
        return Err(WorkspaceError::new(
            "a tmux session with this name already exists",
        ));
    }
    Ok(RemoteTmuxCreateRequest {
        host_id: host_id.to_owned(),
        connection_generation: entry.generation,
        host: context.host.clone(),
        snapshot: context.snapshot.clone(),
        executable: executable.to_owned(),
        name,
    })
}

pub(crate) fn capture_remote_zellij_create_request(
    runtime: &Runtime,
    host_id: &str,
    endpoint: &str,
    name: ZellijSessionName,
) -> Result<RemoteZellijCreateRequest, WorkspaceError> {
    require_host_session_actions(
        runtime,
        &SessionSelection::zellij(host_id, endpoint, name.as_str()),
    )?;
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(host_id)
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before creating a session"))?;
    if context.snapshot.endpoint() != endpoint {
        return Err(WorkspaceError::new(
            "SSH endpoint changed; refresh before creating the session",
        ));
    }
    let ZellijInventory::Available {
        executable,
        sessions,
    } = context.snapshot.zellij()
    else {
        return Err(WorkspaceError::new(
            "Zellij is not available on this SSH host",
        ));
    };
    if sessions
        .iter()
        .any(|session| session.name() == name.as_str())
    {
        return Err(WorkspaceError::new(
            "a Zellij session with this name already exists",
        ));
    }
    Ok(RemoteZellijCreateRequest {
        host_id: host_id.to_owned(),
        connection_generation: entry.generation,
        host: context.host.clone(),
        snapshot: context.snapshot.clone(),
        executable: executable.clone(),
        name,
    })
}

pub(crate) fn require_remote_tmux_selection(
    runtime: &Runtime,
    selection: &SessionSelection,
) -> Result<(), WorkspaceError> {
    selection.remote_tmux_server()?;
    require_current_kwt_selection(runtime, selection)?;
    Ok(())
}

pub(crate) fn capture_remote_tmux_attach_request(
    runtime: &Runtime,
    selection: &SessionSelection,
) -> Result<RemoteTmuxAttachRequest, WorkspaceError> {
    if selection.kind() != SessionKind::Tmux {
        return Err(WorkspaceError::new(
            "the selected session is not a tmux session",
        ));
    }
    require_remote_tmux_selection(runtime, selection)?;
    require_host_session_actions(runtime, selection)?;
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(selection.host_id())
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before opening a session"))?;
    if context.snapshot.endpoint() != selection.endpoint() {
        return Err(WorkspaceError::new(
            "SSH endpoint changed; refresh before opening the session",
        ));
    }
    let session = context
        .snapshot
        .sessions_on(selection.remote_tmux_server()?)
        .iter()
        .find(|session| session.name() == selection.session())
        .cloned()
        .ok_or_else(|| WorkspaceError::new("session is not in current remote inventory"))?;
    Ok(RemoteTmuxAttachRequest {
        host_id: selection.host_id().to_owned(),
        connection_generation: entry.generation,
        selection: selection.clone(),
        host: context.host.clone(),
        snapshot: context.snapshot.clone(),
        session,
    })
}

pub(crate) fn capture_remote_zellij_attach_request(
    runtime: &Runtime,
    selection: &SessionSelection,
) -> Result<RemoteZellijAttachRequest, WorkspaceError> {
    let request = capture_remote_zellij_request(runtime, selection)?;
    session::ZellijSessionRecord::discovered(&request.name)
        .attach_name()
        .map_err(|error| WorkspaceError::new(error.to_string()))?;
    Ok(request)
}

pub(crate) fn capture_remote_zellij_request(
    runtime: &Runtime,
    selection: &SessionSelection,
) -> Result<RemoteZellijAttachRequest, WorkspaceError> {
    if selection.kind() != SessionKind::Zellij {
        return Err(WorkspaceError::new(
            "the selected session is not a Zellij session",
        ));
    }
    require_host_session_actions(runtime, selection)?;
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(selection.host_id())
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before opening a session"))?;
    if context.snapshot.endpoint() != selection.endpoint() {
        return Err(WorkspaceError::new(
            "SSH endpoint changed; refresh before opening the session",
        ));
    }
    let ZellijInventory::Available {
        executable,
        sessions,
    } = context.snapshot.zellij()
    else {
        return Err(WorkspaceError::new(
            "Zellij is not available on this SSH host",
        ));
    };
    let session = sessions
        .iter()
        .find(|session| session.name() == selection.session())
        .ok_or_else(|| WorkspaceError::new("Zellij session is no longer active"))?;
    Ok(RemoteZellijAttachRequest {
        host_id: selection.host_id().to_owned(),
        connection_generation: entry.generation,
        selection: selection.clone(),
        host: context.host.clone(),
        snapshot: context.snapshot.clone(),
        executable: executable.clone(),
        name: session.name().to_owned(),
        kill_revision: zellij_kill_revision(
            runtime,
            &crate::remote_zellij::key_for(
                selection.host_id(),
                context.snapshot.route_identity(),
                session.name(),
            ),
        ),
    })
}

pub(crate) fn capture_remote_herdr_core_attach_request(
    runtime: &Runtime,
    selection: &SessionSelection,
) -> Result<RemoteHerdrCoreAttachRequest, WorkspaceError> {
    if selection.kind() != SessionKind::HerdrCore {
        return Err(WorkspaceError::new(
            "the selected session is not a Herdr terminal",
        ));
    }
    if !host::herdr_core::is_terminal_address(selection.session()) {
        return Err(WorkspaceError::new("Invalid Herdr terminal address."));
    }
    require_host_session_actions(runtime, selection)?;
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(selection.host_id())
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before opening a terminal"))?;
    if context.snapshot.endpoint() != selection.endpoint() {
        return Err(WorkspaceError::new(
            "SSH endpoint changed; refresh before opening the terminal",
        ));
    }
    let HerdrCoreInventory::Available {
        executable,
        listing,
    } = context.snapshot.herdr_core()
    else {
        return Err(WorkspaceError::new(
            "Herdr Core is not available on this SSH host",
        ));
    };
    let row = listing
        .rows
        .iter()
        .find(|row| !row.is_tab && row.address == selection.session())
        .ok_or_else(|| WorkspaceError::new("Herdr terminal is no longer live"))?;
    Ok(RemoteHerdrCoreAttachRequest {
        host_id: selection.host_id().to_owned(),
        connection_generation: entry.generation,
        selection: selection.clone(),
        host: context.host.clone(),
        snapshot: context.snapshot.clone(),
        executable: executable.clone(),
        address: row.address.clone(),
    })
}

pub(crate) fn capture_remote_herdr_attach_request(
    runtime: &Runtime,
    selection: &SessionSelection,
) -> Result<RemoteHerdrAttachRequest, WorkspaceError> {
    if selection.kind() != SessionKind::Herdr {
        return Err(WorkspaceError::new(
            "the selected session is not a Herdr session",
        ));
    }
    require_host_session_actions(runtime, selection)?;
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(selection.host_id())
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before opening a session"))?;
    if context.snapshot.endpoint() != selection.endpoint() {
        return Err(WorkspaceError::new(
            "SSH endpoint changed; refresh before opening the session",
        ));
    }
    let HerdrInventory::Available {
        executable,
        sessions,
        ..
    } = context.snapshot.herdr()
    else {
        return Err(WorkspaceError::new(
            "Herdr is not available on this SSH host",
        ));
    };
    let session = sessions
        .iter()
        .find(|session| {
            session.name() == selection.session() && session.state() == HerdrSessionState::Running
        })
        .cloned()
        .ok_or_else(|| WorkspaceError::new("Herdr session is no longer running"))?;
    Ok(RemoteHerdrAttachRequest {
        host_id: selection.host_id().to_owned(),
        connection_generation: entry.generation,
        selection: selection.clone(),
        host: context.host.clone(),
        snapshot: context.snapshot.clone(),
        executable: executable.clone(),
        session,
    })
}

pub(crate) fn capture_remote_herdr_restart_request(
    runtime: &Runtime,
    selection: &SessionSelection,
) -> Result<RemoteHerdrCreateRequest, WorkspaceError> {
    if selection.kind() != SessionKind::Herdr {
        return Err(WorkspaceError::new(
            "the selected session is not a Herdr session",
        ));
    }
    require_host_session_actions(runtime, selection)?;
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(selection.host_id())
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before restarting a session"))?;
    if context.snapshot.endpoint() != selection.endpoint() {
        return Err(WorkspaceError::new(
            "SSH endpoint changed; refresh before restarting the session",
        ));
    }
    let HerdrInventory::Available {
        executable,
        sessions,
        ..
    } = context.snapshot.herdr()
    else {
        return Err(WorkspaceError::new(
            "Herdr is not available on this SSH host",
        ));
    };
    let record = sessions
        .iter()
        .find(|session| session.name() == selection.session())
        .cloned()
        .ok_or_else(|| WorkspaceError::new("Herdr session is no longer in inventory"))?;
    if record.state() != HerdrSessionState::Stopped {
        return Err(WorkspaceError::new("Herdr session is already running"));
    }
    Ok(RemoteHerdrCreateRequest {
        host_id: selection.host_id().to_owned(),
        connection_generation: entry.generation,
        host: context.host.clone(),
        snapshot: context.snapshot.clone(),
        executable: executable.clone(),
        name: HerdrLaunchTarget::discovered(&record),
        precondition: HerdrLaunchPrecondition::Stopped(record),
    })
}

pub(crate) fn require_host_session_actions(
    runtime: &Runtime,
    selection: &SessionSelection,
) -> Result<(), WorkspaceError> {
    let hosts = runtime
        .hosts
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let host = hosts
        .iter()
        .find(|host| host.id == selection.host_id() && host.endpoint == selection.endpoint())
        .ok_or_else(|| WorkspaceError::new("the selected host is not available"))?;
    if !host.accepts_session_actions() {
        let message = if is_local_host_id(&host.id) {
            "connect the local host before changing a session"
        } else {
            "wait for the SSH host connection to be ready before changing a session"
        };
        return Err(WorkspaceError::new(message));
    }
    match selection.kind() {
        SessionKind::Herdr if host.herdr_diagnostic.is_some() => {
            return Err(WorkspaceError::new(
                "refresh Herdr inventory before changing a session",
            ));
        }
        SessionKind::HerdrCore if host.herdr_core_diagnostic.is_some() => {
            return Err(WorkspaceError::new(
                "refresh Herdr terminal inventory before opening a terminal",
            ));
        }
        SessionKind::Zellij if host.zellij_diagnostic.is_some() => {
            return Err(WorkspaceError::new(
                "refresh Zellij inventory before changing a session",
            ));
        }
        SessionKind::Tmux
        | SessionKind::Herdr
        | SessionKind::HerdrCore
        | SessionKind::Zellij
        | SessionKind::Rex => {}
    }
    Ok(())
}

pub(crate) fn herdr_operation_pending_for_selection(
    runtime: &Runtime,
    selection: &SessionSelection,
) -> bool {
    let lifecycle = runtime
        .herdr_lifecycle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let remote_pending = lifecycle
        .remote
        .iter()
        .any(|operation| operation.request.selection == *selection);
    if !is_local_host_id(selection.host_id()) {
        return remote_pending;
    }
    lifecycle.launches.iter().any(|operation| {
        operation.endpoint.name() == selection.endpoint() && operation.name == selection.session()
    }) || lifecycle.in_flight.iter().any(|operation| {
        operation.key.endpoint.name() == selection.endpoint()
            && operation.key.name == selection.session()
    })
}

pub(crate) fn refresh_is_in_flight(runtime: &Runtime) -> bool {
    runtime
        .discovery_cancel
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|cancellation| !cancellation.is_cancelled())
}

#[cfg(test)]
pub(crate) fn reserve_refresh(runtime: &Runtime, cancellation: &CancellationToken) -> u64 {
    let expected = runtime.local_reconfigure_generation.load(Ordering::Acquire);
    reserve_refresh_if_current(runtime, expected, cancellation)
        .expect("test refresh generation matches")
}

pub(crate) fn reserve_refresh_if_current(
    runtime: &Runtime,
    expected_reconfigure_generation: u64,
    cancellation: &CancellationToken,
) -> Option<u64> {
    let _publication = runtime
        .refresh_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if runtime.local_reconfigure_generation.load(Ordering::Acquire)
        != expected_reconfigure_generation
    {
        return None;
    }
    let generation = runtime.refresh_generation.fetch_add(1, Ordering::AcqRel) + 1;
    if let Some(previous) = runtime
        .discovery_cancel
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .replace(cancellation.clone())
    {
        previous.cancel();
    }
    Some(generation)
}

pub(crate) fn reserve_constructive_inventory(runtime: &Runtime) -> u64 {
    let _publication = runtime
        .refresh_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let generation = runtime.refresh_generation.fetch_add(1, Ordering::AcqRel) + 1;
    if let Some(previous) = runtime
        .discovery_cancel
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        previous.cancel();
    }
    generation
}

pub(crate) fn publish_refresh(runtime: &Runtime, generation: u64, publish: impl FnOnce()) -> bool {
    let _publication = runtime
        .refresh_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if runtime.refresh_generation.load(Ordering::Acquire) != generation {
        return false;
    }
    let _snapshot_write = begin_snapshot_write(runtime);
    publish();
    true
}

pub(crate) fn invalidate_kwt_inventory(runtime: &Runtime) {
    let _publication = runtime
        .kwt_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    runtime
        .kwt_refresh_generation
        .fetch_add(1, Ordering::AcqRel);
    if let Some(cancellation) = runtime
        .kwt_discovery_cancel
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        cancellation.cancel();
    }
    if let Some(host) = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter_mut()
        .find(|host| is_local_host_id(&host.id))
    {
        host.projects.clear();
        host.directory_workspaces.clear();
        host.kwt_state = KwtState::Uninitialized;
        host.kwt_diagnostic = None;
    }
}

pub(crate) fn cancel_refresh(runtime: &Runtime) -> bool {
    let _publication = runtime
        .refresh_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let connecting = runtime
        .hosts
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|host| {
            is_local_host_id(&host.id) && host.connection == HostConnectionState::Connecting
        });
    if !connecting {
        return false;
    }
    runtime.refresh_generation.fetch_add(1, Ordering::AcqRel);
    if let Some(cancellation) = runtime
        .discovery_cancel
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        cancellation.cancel();
    }
    set_wsl_host_disconnected(runtime);
    true
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn capture_kwt_worktree_removal_context(
    runtime: &Runtime,
    host_id: &str,
    endpoint: &str,
    repository: &str,
    project_path: &str,
    registration_fingerprint: &str,
    worktree_path: &str,
    generation: &str,
    session_name: &str,
    tmux_socket_name: Option<&str>,
    tmux_attach_mode: host::KwtTmuxAttachMode,
) -> Result<
    (
        RuntimeHost,
        host::LocalEndpoint,
        host::LinuxRuntimeIdentity,
        Option<String>,
        host::KwtTmuxAttachMode,
    ),
    WorkspaceError,
> {
    if !is_local_host_id(host_id) {
        return Err(WorkspaceError::new(
            "KWT worktrees are available only on WSL",
        ));
    }
    let context = runtime
        .host
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .filter(|published| published.value.snapshot.endpoint().name() == endpoint)
        .map(|published| {
            (
                published.value.host.clone(),
                published.value.snapshot.endpoint().clone(),
                published.value.snapshot.runtime().clone(),
            )
        })
        .ok_or_else(|| WorkspaceError::new("refresh WSL before removing a worktree"))?;
    let hosts = runtime
        .hosts
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let item = hosts
        .iter()
        .find(|item| item.id == host_id && item.endpoint == endpoint)
        .ok_or_else(|| WorkspaceError::new("the selected local host is unavailable"))?;
    if item.connection != HostConnectionState::Ready
        || !item.kwt_available()
        || item.kwt_diagnostic.is_some()
    {
        return Err(WorkspaceError::new(
            "refresh KWT inventory before removing this worktree",
        ));
    }
    let worktree = item
        .projects
        .iter()
        .find(|project| {
            project.repository == repository
                && project.path == project_path
                && project.registration_fingerprint == registration_fingerprint
        })
        .and_then(|project| {
            project.worktrees.iter().find(|worktree| {
                worktree.path == worktree_path
                    && worktree.generation.as_deref() == Some(generation)
                    && worktree.session_name == session_name
                    && worktree.tmux_socket_name.as_deref() == tmux_socket_name
                    && worktree.tmux_attach_mode == tmux_attach_mode
            })
        })
        .ok_or_else(|| {
            WorkspaceError::new("the selected worktree changed; refresh and choose it again")
        })?;
    if worktree.is_main {
        return Err(WorkspaceError::new(
            "the primary checkout cannot be removed",
        ));
    }
    if worktree.tmux_attach_mode == host::KwtTmuxAttachMode::Protected
        && worktree.tmux_socket_name.is_none()
    {
        return Err(WorkspaceError::new(
            "refresh KWT inventory before removing this protected worktree",
        ));
    }
    Ok((
        context.0,
        context.1,
        context.2,
        worktree.tmux_socket_name.clone(),
        worktree.tmux_attach_mode,
    ))
}

pub(crate) fn remember_pending_kwt_creation(runtime: &Runtime, pending: PendingKwtCreation) {
    let mut creations = runtime
        .pending_kwt_creations
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    creations.retain(|candidate| {
        candidate.endpoint != pending.endpoint
            || candidate.repository != pending.repository
            || candidate.project_path != pending.project_path
            || candidate.registration_fingerprint != pending.registration_fingerprint
            || candidate.branch != pending.branch
    });
    creations.push(pending);
}

pub(crate) fn next_operation_id(runtime: &Runtime) -> u64 {
    runtime
        .operation_sequence
        .fetch_add(1, Ordering::AcqRel)
        .checked_add(1)
        .expect("workspace operation sequence exhausted")
}

#[allow(
    clippy::too_many_arguments,
    reason = "constructive registration binds scene, connection, navigation, and target authority in one fence"
)]
pub(crate) fn register_remote_constructive(
    runtime: &Runtime,
    scene: SceneId,
    host_id: &str,
    connection_generation: u64,
    expected: &RemoteTmuxSnapshot,
    navigation_generation: u64,
    cancellation: &CancellationToken,
    target: RemoteConstructiveTarget,
) -> Result<Arc<AtomicBool>, WorkspaceError> {
    #[cfg(test)]
    before_remote_registration();
    let mut entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get_mut(host_id)
        .ok_or_else(|| WorkspaceError::new("the SSH host is no longer configured"))?;
    let context = entry
        .context
        .as_ref()
        .ok_or_else(|| WorkspaceError::new("the SSH host disconnected before session creation"))?;
    if entry.generation != connection_generation
        || !remote_snapshot_authority_matches(&context.snapshot, expected)
    {
        return Err(WorkspaceError::new(
            "the SSH connection changed before session creation; refresh before trying again",
        ));
    }
    if entry.constructive_cancellation.is_some() {
        return Err(WorkspaceError::new(
            "another remote session is already being created or restarted",
        ));
    }
    let launched = Arc::new(AtomicBool::new(false));
    entry.constructive_cancellation = Some(RemoteConstructiveState::Active {
        scene,
        navigation_generation,
        cancellation: cancellation.clone(),
        launched: Arc::clone(&launched),
        target,
    });
    Ok(launched)
}

pub(crate) fn clear_remote_constructive_registration(runtime: &Runtime, host_id: &str) {
    if let Some(entry) = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut(host_id)
    {
        entry.constructive_cancellation = None;
    }
}

pub(crate) fn settle_remote_constructive_task(
    runtime: &Runtime,
    host_id: &str,
    navigation_generation: u64,
    succeeded: bool,
) -> Option<RemoteConstructiveTarget> {
    let mut entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries.get_mut(host_id)?;
    let operation = entry.constructive_cancellation.take()?;
    match operation {
        RemoteConstructiveState::Active {
            navigation_generation: current_generation,
            launched,
            target,
            ..
        } if current_generation == navigation_generation => {
            if succeeded || !launched.load(Ordering::Acquire) {
                None
            } else {
                entry.constructive_cancellation = Some(
                    RemoteConstructiveState::PendingReconciliation(target.clone()),
                );
                Some(target)
            }
        }
        current => {
            entry.constructive_cancellation = Some(current);
            None
        }
    }
}

/// Cancel un-launched constructive operations the initiating scene's newer
/// navigation superseded. Other scenes' constructive operations are never
/// touched; only connection-authority changes cancel across scenes.
pub(crate) fn cancel_superseded_remote_constructive_navigation(
    runtime: &Runtime,
    scene: SceneId,
    generation: u64,
) {
    for entry in runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values_mut()
    {
        let Some(RemoteConstructiveState::Active {
            scene: initiating_scene,
            navigation_generation,
            cancellation,
            launched,
            ..
        }) = entry.constructive_cancellation.as_ref()
        else {
            continue;
        };
        if *initiating_scene == scene
            && *navigation_generation < generation
            && !launched.load(Ordering::Acquire)
        {
            cancellation.cancel();
        }
    }
}

pub(crate) fn remote_constructive_is_current(
    runtime: &Runtime,
    host_id: &str,
    cancellation: &CancellationToken,
) -> bool {
    !cancellation.is_cancelled()
        && runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(host_id)
            .and_then(|entry| entry.constructive_cancellation.as_ref())
            .is_some_and(|operation| {
                matches!(
                    operation,
                    RemoteConstructiveState::Active {
                        cancellation: current,
                        ..
                    } if !current.is_cancelled()
                )
            })
}

/// Register one scene's attach attempt against a host. A previous attempt
/// by the same scene is superseded and cancelled; other scenes' in-flight
/// attempts on the same host are untouched.
pub(crate) fn register_remote_attachment(
    runtime: &Runtime,
    scene: SceneId,
    host_id: &str,
    connection_generation: u64,
    expected: &RemoteTmuxSnapshot,
    navigation_generation: u64,
    cancellation: &CancellationToken,
) -> Result<(), WorkspaceError> {
    #[cfg(test)]
    before_remote_registration();
    let mut entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get_mut(host_id)
        .ok_or_else(|| WorkspaceError::new("the SSH host is no longer configured"))?;
    let context = entry
        .context
        .as_ref()
        .ok_or_else(|| WorkspaceError::new("the SSH host disconnected before attachment"))?;
    if entry.generation != connection_generation
        || !remote_snapshot_authority_matches(&context.snapshot, expected)
    {
        return Err(WorkspaceError::new(
            "the SSH connection changed before attachment; refresh before trying again",
        ));
    }
    entry.attachment_attempts.retain(|attempt| {
        if attempt.scene == scene {
            attempt.cancellation.cancel();
            false
        } else {
            true
        }
    });
    entry.attachment_attempts.push(RemoteAttachmentAttempt {
        scene,
        navigation_generation,
        cancellation: cancellation.clone(),
    });
    Ok(())
}

#[cfg(test)]
thread_local! {
    pub(crate) static BEFORE_REMOTE_REGISTRATION: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn before_remote_registration() {
    if let Some(before) = BEFORE_REMOTE_REGISTRATION.with_borrow_mut(Option::take) {
        before();
    }
}

pub(crate) fn clear_remote_attachment_registration(
    runtime: &Runtime,
    host_id: &str,
    navigation_generation: u64,
) {
    let mut entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(entry) = entries.get_mut(host_id) {
        // Navigation generations are runtime-minted and unique, so the
        // generation alone identifies the finished attempt.
        entry
            .attachment_attempts
            .retain(|attempt| attempt.navigation_generation != navigation_generation);
    }
}

/// Cancel and remove one scene's attach attempts on every host. Navigation
/// in one scene must not cancel another scene's in-flight attempt, so this
/// is the only scene-initiated cancellation path.
pub(crate) fn cancel_scene_remote_attachments(runtime: &Runtime, scene: SceneId) {
    for entry in runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values_mut()
    {
        entry.attachment_attempts.retain(|attempt| {
            if attempt.scene == scene {
                attempt.cancellation.cancel();
                false
            } else {
                true
            }
        });
    }
}

/// Cancel and remove one scene's in-flight remote session renames when that
/// scene closes. Ordinary navigation within a live scene leaves submitted
/// renames running.
pub(crate) fn cancel_scene_remote_renames(runtime: &Runtime, scene: SceneId) {
    for entry in runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values_mut()
    {
        entry.renames.retain(|operation| {
            if operation.scene == scene {
                operation.cancellation.cancel();
                false
            } else {
                true
            }
        });
    }
}

pub(crate) fn with_current_remote_constructive<T>(
    runtime: &Runtime,
    host_id: &str,
    connection_generation: u64,
    expected: &RemoteTmuxSnapshot,
    cancellation: &CancellationToken,
    launch: impl FnOnce() -> Result<T, WorkspaceError>,
) -> Result<T, WorkspaceError> {
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(host_id)
        .ok_or_else(|| WorkspaceError::new("the SSH host is no longer configured"))?;
    let context = entry
        .context
        .as_ref()
        .ok_or_else(|| WorkspaceError::new("the SSH host disconnected before session creation"))?;
    let active = entry
        .constructive_cancellation
        .as_ref()
        .is_some_and(|operation| {
            matches!(
                operation,
                RemoteConstructiveState::Active {
                    cancellation: current,
                    ..
                } if !current.is_cancelled()
            )
        });
    if cancellation.is_cancelled()
        || !active
        || entry.generation != connection_generation
        || !remote_snapshot_authority_matches(&context.snapshot, expected)
    {
        return Err(WorkspaceError::new(
            "the SSH connection changed before session creation; refresh before trying again",
        ));
    }
    launch()
}

pub(crate) fn recapture_remote_attachment_context(
    runtime: &Runtime,
    host_id: &str,
    connection_generation: u64,
    expected: &RemoteTmuxSnapshot,
) -> Result<(RuntimeRemoteHost, RemoteTmuxSnapshot), WorkspaceError> {
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(host_id)
        .ok_or_else(|| WorkspaceError::new("the SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("the SSH host disconnected before attachment"))?;
    if entry.generation != connection_generation
        || context.snapshot.endpoint() != expected.endpoint()
        || context.snapshot.route_identity() != expected.route_identity()
        || context.snapshot.lease_generation() != expected.lease_generation()
    {
        return Err(WorkspaceError::new(
            "the SSH connection changed before attachment; refresh before trying again",
        ));
    }
    Ok((context.host.clone(), context.snapshot.clone()))
}

pub(crate) fn recapture_remote_tmux_attach_request(
    runtime: &Runtime,
    request: &RemoteTmuxAttachRequest,
) -> Result<RemoteTmuxAttachRequest, WorkspaceError> {
    require_remote_tmux_selection(runtime, &request.selection)?;
    let (host, snapshot) = recapture_remote_attachment_context(
        runtime,
        &request.host_id,
        request.connection_generation,
        &request.snapshot,
    )?;
    let session = snapshot
        .sessions_on(request.selection.remote_tmux_server()?)
        .iter()
        .find(|session| session.identity() == request.session.identity())
        .cloned()
        .ok_or_else(|| {
            WorkspaceError::new(
                "the remote tmux session changed while waiting; refresh before opening it",
            )
        })?;
    Ok(RemoteTmuxAttachRequest {
        host_id: request.host_id.clone(),
        connection_generation: request.connection_generation,
        selection: SessionSelection {
            session: session.name().to_owned(),
            ..request.selection.clone()
        },
        host,
        snapshot,
        session,
    })
}

pub(crate) fn recapture_remote_herdr_attach_request(
    runtime: &Runtime,
    request: &RemoteHerdrAttachRequest,
) -> Result<RemoteHerdrAttachRequest, WorkspaceError> {
    let (host, snapshot) = recapture_remote_attachment_context(
        runtime,
        &request.host_id,
        request.connection_generation,
        &request.snapshot,
    )?;
    let (executable, session) = resolve_remote_herdr_attach_target(
        snapshot.herdr(),
        &request.executable,
        &request.session,
    )?;
    Ok(RemoteHerdrAttachRequest {
        host_id: request.host_id.clone(),
        connection_generation: request.connection_generation,
        selection: SessionSelection::herdr(&request.host_id, snapshot.endpoint(), session.name()),
        host,
        snapshot,
        executable,
        session,
    })
}

pub(crate) fn recapture_remote_zellij_attach_request(
    runtime: &Runtime,
    request: &RemoteZellijAttachRequest,
) -> Result<RemoteZellijAttachRequest, WorkspaceError> {
    crate::remote_zellij::require_attach_revision(runtime, request)?;
    let (host, snapshot) = recapture_remote_attachment_context(
        runtime,
        &request.host_id,
        request.connection_generation,
        &request.snapshot,
    )?;
    let (executable, session) =
        resolve_remote_zellij_attach_target(snapshot.zellij(), &request.executable, &request.name)?;
    Ok(RemoteZellijAttachRequest {
        host_id: request.host_id.clone(),
        connection_generation: request.connection_generation,
        selection: SessionSelection::zellij(&request.host_id, snapshot.endpoint(), session.name()),
        host,
        snapshot,
        executable,
        name: session.name().to_owned(),
        kill_revision: request.kill_revision,
    })
}

pub(crate) fn recapture_remote_herdr_core_attach_request(
    runtime: &Runtime,
    request: &RemoteHerdrCoreAttachRequest,
) -> Result<RemoteHerdrCoreAttachRequest, WorkspaceError> {
    let (host, snapshot) = recapture_remote_attachment_context(
        runtime,
        &request.host_id,
        request.connection_generation,
        &request.snapshot,
    )?;
    let (executable, address) = resolve_remote_herdr_core_attach_target(
        snapshot.herdr_core(),
        &request.executable,
        &request.address,
    )?;
    Ok(RemoteHerdrCoreAttachRequest {
        host_id: request.host_id.clone(),
        connection_generation: request.connection_generation,
        selection: SessionSelection::herdr_core(&request.host_id, snapshot.endpoint(), &address),
        host,
        snapshot,
        executable,
        address,
    })
}

/// Recapture a queued remote Herdr construction against the latest
/// same-connection snapshot and revalidate its launch target.
///
/// Another scene's operation may publish refreshed inventory while a
/// construction waits for the operation lane; the connection is unchanged,
/// so only the inventory generation moved. Launch and publication must use
/// the recaptured snapshot or the launch fence would misread the queued
/// construction as stale. Connection-generation checks are unchanged.
pub(crate) fn recapture_remote_herdr_create_request(
    runtime: &Runtime,
    request: &RemoteHerdrCreateRequest,
) -> Result<RemoteHerdrCreateRequest, WorkspaceError> {
    let (host, snapshot) = recapture_remote_attachment_context(
        runtime,
        &request.host_id,
        request.connection_generation,
        &request.snapshot,
    )
    .map_err(|_| {
        WorkspaceError::new(
            "the SSH connection changed before session creation; refresh before trying again",
        )
    })?;
    let HerdrInventory::Available {
        executable,
        sessions,
        ..
    } = snapshot.herdr()
    else {
        return Err(WorkspaceError::new(
            "Herdr is not available on this SSH host",
        ));
    };
    if executable != &request.executable {
        return Err(WorkspaceError::new(
            "the remote Herdr executable changed; refresh before creating the session",
        ));
    }
    let current = sessions
        .iter()
        .find(|session| session.name() == request.name.as_str());
    validate_herdr_launch_precondition(&request.precondition, current)?;
    Ok(RemoteHerdrCreateRequest {
        host_id: request.host_id.clone(),
        connection_generation: request.connection_generation,
        host,
        snapshot,
        executable: request.executable.clone(),
        name: request.name.clone(),
        precondition: request.precondition.clone(),
    })
}

pub(crate) fn recapture_remote_tmux_create_request(
    runtime: &Runtime,
    request: &RemoteTmuxCreateRequest,
) -> Result<RemoteTmuxCreateRequest, WorkspaceError> {
    let (host, snapshot) = recapture_remote_attachment_context(
        runtime,
        &request.host_id,
        request.connection_generation,
        &request.snapshot,
    )
    .map_err(|_| {
        WorkspaceError::new(
            "the SSH connection changed before session creation; refresh before trying again",
        )
    })?;
    if snapshot.tmux_binary() != Some(request.executable.as_str()) {
        return Err(WorkspaceError::new(
            "the remote tmux executable changed; refresh before creating the session",
        ));
    }
    if snapshot
        .sessions()
        .iter()
        .any(|session| session.name() == request.name.as_str())
    {
        return Err(WorkspaceError::new(
            "a tmux session with this name already exists",
        ));
    }
    Ok(RemoteTmuxCreateRequest {
        host_id: request.host_id.clone(),
        connection_generation: request.connection_generation,
        host,
        snapshot,
        executable: request.executable.clone(),
        name: request.name.clone(),
    })
}

/// Recapture a queued remote Zellij construction exactly as
/// `recapture_remote_herdr_create_request` does for Herdr.
pub(crate) fn recapture_remote_zellij_create_request(
    runtime: &Runtime,
    request: &RemoteZellijCreateRequest,
) -> Result<RemoteZellijCreateRequest, WorkspaceError> {
    let (host, snapshot) = recapture_remote_attachment_context(
        runtime,
        &request.host_id,
        request.connection_generation,
        &request.snapshot,
    )
    .map_err(|_| {
        WorkspaceError::new(
            "the SSH connection changed before session creation; refresh before trying again",
        )
    })?;
    let ZellijInventory::Available {
        executable,
        sessions,
    } = snapshot.zellij()
    else {
        return Err(WorkspaceError::new(
            "Zellij is not available on this SSH host",
        ));
    };
    if executable != &request.executable {
        return Err(WorkspaceError::new(
            "the remote Zellij executable changed; refresh before creating the session",
        ));
    }
    if sessions
        .iter()
        .any(|session| session.name() == request.name.as_str())
    {
        return Err(WorkspaceError::new(
            "a Zellij session with this name already exists",
        ));
    }
    Ok(RemoteZellijCreateRequest {
        host_id: request.host_id.clone(),
        connection_generation: request.connection_generation,
        host,
        snapshot,
        executable: request.executable.clone(),
        name: request.name.clone(),
    })
}

pub(crate) fn finish_herdr_lifecycle_state(runtime: &Runtime, operation_id: u64) {
    let _snapshot_write = begin_snapshot_write(runtime);
    runtime
        .herdr_lifecycle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish(operation_id);
    runtime.revision.fetch_add(1, Ordering::Release);
}

pub(crate) fn current_inventory_session_name(
    runtime: &Runtime,
    key: &PresentationKey,
) -> Option<String> {
    runtime
        .host
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .and_then(|published| {
            refreshed_session_name(
                key,
                &published.value.snapshot,
                published.value.host.socket_directory(),
            )
        })
}

pub(crate) fn publish_herdr_lifecycle_uncertain(
    runtime: &Runtime,
    pending: &LocalHerdrLifecycle,
    suppressed: Vec<SuppressedHerdrPresentation>,
    message: &str,
) {
    let _snapshot_write = begin_snapshot_write(runtime);
    let reconcile_after_generation = runtime.refresh_generation.load(Ordering::Acquire);
    runtime
        .herdr_lifecycle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .mark_uncertain(pending, reconcile_after_generation, suppressed);
    let mut hosts = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = hosts
        .iter_mut()
        .find(|host| is_local_host_id(&host.id) && host.endpoint == pending.endpoint.name())
    {
        host.herdr_diagnostic = Some(HostDiagnostic::new(
            DiagnosticKind::Transport,
            message.to_owned(),
        ));
        runtime.revision.fetch_add(1, Ordering::Release);
    }
}

pub(crate) fn set_herdr_inventory(runtime: &Runtime, inventory: &HerdrInventory) {
    let mut hosts = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(host) = hosts.iter_mut().find(|host| is_local_host_id(&host.id)) else {
        return;
    };
    apply_herdr_inventory(host, inventory);
}

/// Remove one successfully killed Zellij session from shared inventory
/// before its kill revision advances, and fence in-flight refreshes whose
/// snapshots predate the kill: stale inventory must neither authorize a
/// new kill request against a same-name replacement nor restore the dead
/// name after this removal.
pub(crate) fn remove_killed_zellij_session(
    runtime: &Runtime,
    endpoint: &host::LocalEndpoint,
    runtime_identity: &host::LinuxRuntimeIdentity,
    name: &str,
) {
    let _publication = runtime
        .refresh_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A refresh captured before the kill would republish the dead session;
    // advancing the fence under the publication lock refuses it, exactly
    // like a cancellation.
    runtime.refresh_generation.fetch_add(1, Ordering::AcqRel);
    let _snapshot_write = begin_snapshot_write(runtime);
    {
        let mut host = runtime
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(published) = host.as_mut() else {
            return;
        };
        // A restarted runtime published between the kill's final check and
        // this removal owns any same-name session it lists; neither the
        // snapshot nor the visible host item may lose it.
        if published.value.snapshot.endpoint() != endpoint
            || published.value.snapshot.runtime() != runtime_identity
        {
            return;
        }
        published.value.snapshot = published
            .value
            .snapshot
            .clone()
            .without_zellij_session(name);
    }
    let mut hosts = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = hosts
        .iter_mut()
        .find(|host| is_local_host_id(&host.id) && host.endpoint == endpoint.name())
    {
        let before = host.zellij_sessions.len();
        host.zellij_sessions
            .retain(|session| session.name() != name);
        if host.zellij_sessions.len() != before {
            runtime.revision.fetch_add(1, Ordering::Release);
        }
    }
}

pub(crate) fn set_herdr_core_inventory(runtime: &Runtime, inventory: &HerdrCoreInventory) {
    let mut hosts = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(host) = hosts.iter_mut().find(|host| is_local_host_id(&host.id)) else {
        return;
    };
    apply_herdr_core_inventory(host, inventory);
}

pub(crate) fn set_zellij_inventory(runtime: &Runtime, inventory: &ZellijInventory) {
    let mut hosts = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(host) = hosts.iter_mut().find(|host| is_local_host_id(&host.id)) else {
        return;
    };
    apply_zellij_inventory(host, inventory);
}

pub(crate) fn reconcile_herdr_lifecycle_fences(
    runtime: &Runtime,
    snapshot: &HostSnapshot,
    publication_generation: u64,
    release_recoveries: bool,
) -> HerdrLifecycleReconciliation {
    runtime
        .herdr_lifecycle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .reconcile(snapshot, publication_generation, release_recoveries)
}

pub(crate) fn set_wsl_host_disconnected(runtime: &Runtime) {
    let mut hosts = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = hosts.iter_mut().find(|host| is_local_host_id(&host.id)) {
        host.connection = HostConnectionState::Disconnected;
        host.diagnostic = None;
        runtime.revision.fetch_add(1, Ordering::Release);
    }
}

pub(crate) fn next_presentation_id(runtime: &Runtime) -> u64 {
    runtime
        .presentation_generation
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1)
}
