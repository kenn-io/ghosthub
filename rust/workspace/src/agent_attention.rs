//! Tmux agent `Done` acknowledgement tracking and active-client session
//! observation.
//!
//! A completed agent turn (`Done`) stays visible in the sidebar until the user
//! actually views the session in a focused window and tmux confirms the active
//! connected client is displaying that exact session identity. Acknowledged
//! stamps persist across launches in the local store, bounded to the newest
//! 512 entries so the table cannot grow without limit.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use host::CancellationToken;
use session::{DiscoveredSession, SessionAgentAttention, SessionIdentity, TmuxClientIdentity};
use store::{DurableRecord, DurableWrite};

use crate::{
    AttachTarget, HostItem, RemoteSessionIdentity, RuntimeHost, RuntimeRemoteHost, SessionKind,
    WorkspaceContent, is_local_host_id,
    runtime::{Runtime, live_scenes},
    scene::Scene,
};

const STORE_NAMESPACE: &str = "agent_attention_done_v1";
const STORE_RECORD_KEY: &str = "acknowledged";
const MAX_ACKNOWLEDGED_ENTRIES: usize = 512;

#[derive(Clone, Debug, Eq, PartialEq)]
struct DiscoveredTmuxAttention {
    name: String,
    identity: SessionIdentity,
    attention: SessionAgentAttention,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum LoadState {
    #[default]
    Unloaded,
    Loaded,
}

#[derive(Default)]
pub(crate) struct State {
    loaded: LoadState,
    store_worker_running: bool,
    mutation_seq: u64,
    persisted_seq: u64,
    acknowledged: BTreeMap<String, u64>,
    discovered: HashMap<(String, Option<String>), Vec<DiscoveredTmuxAttention>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct VerifiedShownSession {
    presentation_id: u64,
    host_id: String,
    socket_name: Option<String>,
    session_identity: SessionIdentity,
}

#[derive(Default)]
pub(crate) struct ShownTmuxState {
    generation: u64,
    active_tmux_host: Option<String>,
    verified: Option<VerifiedShownSession>,
    probe_in_flight: bool,
    needs_reprobe: bool,
    #[cfg(test)]
    before_acknowledge: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Clone)]
enum ClientProbeTarget {
    Local {
        presentation_id: u64,
        host_id: String,
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
        socket_name: Option<String>,
        client: TmuxClientIdentity,
    },
    Remote {
        presentation_id: u64,
        host_id: String,
        route_identity: String,
        lease_generation: u64,
        host: RuntimeRemoteHost,
        snapshot: Box<host::RemoteTmuxSnapshot>,
        socket_name: Option<String>,
        client: TmuxClientIdentity,
    },
}

impl ClientProbeTarget {
    fn presentation_id(&self) -> u64 {
        match self {
            Self::Local {
                presentation_id, ..
            }
            | Self::Remote {
                presentation_id, ..
            } => *presentation_id,
        }
    }

    fn host_id(&self) -> &str {
        match self {
            Self::Local { host_id, .. } | Self::Remote { host_id, .. } => host_id,
        }
    }

    fn socket_name(&self) -> Option<&str> {
        match self {
            Self::Local { socket_name, .. } | Self::Remote { socket_name, .. } => {
                socket_name.as_deref()
            }
        }
    }

    fn probe(&self) -> Option<SessionIdentity> {
        let cancel = CancellationToken::new();
        match self {
            Self::Local {
                host,
                endpoint,
                runtime,
                socket_name,
                client,
                ..
            } => host
                .attached_client_session(endpoint, runtime, socket_name.as_deref(), client, &cancel)
                .ok()
                .flatten(),
            Self::Remote {
                host,
                snapshot,
                socket_name,
                client,
                ..
            } => host
                .attached_client_session(snapshot, socket_name.as_deref(), client, &cancel)
                .ok()
                .flatten(),
        }
    }
}

fn load_persisted_map(runtime: &Runtime) -> Option<BTreeMap<String, u64>> {
    let store = runtime.window_state.store()?;
    let record = store
        .load_durable_record(STORE_NAMESPACE, STORE_RECORD_KEY)
        .ok()??;
    let parsed = serde_json::from_str::<BTreeMap<String, u64>>(&record.value_json).ok()?;
    let mut entries: BTreeMap<String, u64> = parsed
        .into_iter()
        .filter(|(key, stamp)| !key.is_empty() && *stamp > 0)
        .collect();
    prune_acknowledged(&mut entries);
    Some(entries)
}

fn prune_acknowledged(entries: &mut BTreeMap<String, u64>) {
    if entries.len() <= MAX_ACKNOWLEDGED_ENTRIES {
        return;
    }
    let mut ranked: Vec<(u64, String)> = entries
        .iter()
        .map(|(key, stamp)| (*stamp, key.clone()))
        .collect();
    ranked.sort();
    let drop_count = entries.len() - MAX_ACKNOWLEDGED_ENTRIES;
    for (_, key) in ranked.into_iter().take(drop_count) {
        entries.remove(&key);
    }
}

fn build_upsert_record(value_json: String) -> DurableWrite {
    let updated_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(0);
    DurableWrite::UpsertRecord(DurableRecord {
        namespace: STORE_NAMESPACE.to_owned(),
        record_key: STORE_RECORD_KEY.to_owned(),
        value_json,
        updated_at_ms,
    })
}

/// Schedule the single serialized background worker that loads saved `Done`
/// acknowledgements from `SQLite` (once) and persists dirty in-memory updates
/// with blocking queue backpressure. Never touches `SQLite` on the caller's
/// thread.
fn schedule_store_sync(runtime: &Runtime) {
    if !runtime.window_state.is_configured() {
        let mut state = runtime
            .agent_attention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.loaded = LoadState::Loaded;
        state.persisted_seq = state.mutation_seq;
        return;
    }
    let Some(weak) = runtime.self_weak.get().cloned() else {
        return;
    };
    {
        let mut state = runtime
            .agent_attention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.store_worker_running {
            return;
        }
        if state.loaded == LoadState::Loaded && state.persisted_seq == state.mutation_seq {
            return;
        }
        state.store_worker_running = true;
    }
    if runtime
        .refresh_runtime
        .spawn(
            "ghosthub-agent-attention-store",
            Box::new(move || {
                let Some(runtime) = weak.upgrade() else {
                    return;
                };
                run_store_sync_loop(&runtime);
            }),
        )
        .is_err()
    {
        runtime
            .agent_attention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .store_worker_running = false;
    }
}

fn run_store_sync_loop(runtime: &Runtime) {
    // 1. Load once off the UI thread and merge with any in-memory
    //    acknowledgements recorded before load completed.
    let needs_load = runtime
        .agent_attention
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .loaded
        == LoadState::Unloaded;
    if needs_load {
        let loaded = load_persisted_map(runtime);
        let merged_changed = {
            let mut state = runtime
                .agent_attention
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.loaded = LoadState::Loaded;
            let mut changed = false;
            if let Some(entries) = loaded {
                for (key, stamp) in entries {
                    let current = state.acknowledged.get(&key).copied().unwrap_or(0);
                    if stamp > current {
                        state.acknowledged.insert(key, stamp);
                        changed = true;
                    }
                }
                prune_acknowledged(&mut state.acknowledged);
            }
            changed
        };
        if merged_changed {
            runtime.revision.fetch_add(1, Ordering::Release);
        }
    }

    // 2. Drain dirty acknowledgement updates in exact mutation order, waiting
    //    for durable queue capacity off the shared lock.
    loop {
        let pending = {
            let mut state = runtime
                .agent_attention
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.persisted_seq == state.mutation_seq {
                state.store_worker_running = false;
                return;
            }
            let target_seq = state.mutation_seq;
            let json = serde_json::to_string(&state.acknowledged).ok();
            (target_seq, json)
        };
        let (target_seq, Some(value_json)) = pending else {
            runtime
                .agent_attention
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .store_worker_running = false;
            return;
        };
        let Some(store) = runtime.window_state.store() else {
            runtime
                .agent_attention
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .store_worker_running = false;
            return;
        };
        let Ok(handle) = store.enqueue_durable_blocking(build_upsert_record(value_json)) else {
            runtime
                .agent_attention
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .store_worker_running = false;
            return;
        };
        if handle.wait_blocking().is_err() {
            runtime
                .agent_attention
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .store_worker_running = false;
            return;
        }
        let mut state = runtime
            .agent_attention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.persisted_seq = state.persisted_seq.max(target_seq);
    }
}

/// Enqueue any unsaved in-memory `Done` acknowledgements before the last
/// window closes and shuts down `ghosthub.db`. Never opens the database if no
/// acknowledgements need saving.
pub(crate) fn flush_before_shutdown(runtime: &Runtime) {
    if !runtime.window_state.is_configured() {
        return;
    }
    let needs_flush = {
        let state = runtime
            .agent_attention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.persisted_seq != state.mutation_seq
    };
    if !needs_flush {
        return;
    }
    let needs_load = runtime
        .agent_attention
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .loaded
        == LoadState::Unloaded;
    if needs_load {
        let loaded = load_persisted_map(runtime);
        let mut state = runtime
            .agent_attention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.loaded = LoadState::Loaded;
        if let Some(entries) = loaded {
            for (key, stamp) in entries {
                let current = state.acknowledged.get(&key).copied().unwrap_or(0);
                if stamp > current {
                    state.acknowledged.insert(key, stamp);
                }
            }
            prune_acknowledged(&mut state.acknowledged);
        }
    }
    let pending_json = {
        let state = runtime
            .agent_attention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.persisted_seq == state.mutation_seq {
            return;
        }
        serde_json::to_string(&state.acknowledged).ok()
    };
    if let Some(value_json) = pending_json
        && let Some(store) = runtime.window_state.store()
    {
        let _ = store.enqueue_durable_blocking(build_upsert_record(value_json));
    }
}

/// Record fresh discovered tmux session identities and raw attention for one
/// host and tmux server socket. Returns `true` when the recorded entries
/// changed.
pub(crate) fn record_discovered(
    runtime: &Runtime,
    host_id: &str,
    socket_name: Option<&str>,
    sessions: &[DiscoveredSession],
) -> bool {
    let entries: Vec<DiscoveredTmuxAttention> = sessions
        .iter()
        .map(|session| DiscoveredTmuxAttention {
            name: session.name().to_owned(),
            identity: session.identity().clone(),
            attention: session.agent_attention().clone(),
        })
        .collect();
    let (changed, should_load) = {
        let mut state = runtime
            .agent_attention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (host_id.to_owned(), socket_name.map(str::to_owned));
        let changed = if state.discovered.get(&key) == Some(&entries) {
            false
        } else {
            state.discovered.insert(key, entries);
            true
        };
        let should_load = !sessions.is_empty() && state.loaded == LoadState::Unloaded;
        (changed, should_load)
    };
    if should_load {
        schedule_store_sync(runtime);
    }
    changed
}

/// Drop cached discovered tmux attention when a remote host disconnects or is
/// removed.
pub(crate) fn clear_host(runtime: &Runtime, host_id: &str) {
    let mut state = runtime
        .agent_attention
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state
        .discovered
        .retain(|(discovered_host, _), _| discovered_host != host_id);
}

/// Resolve every tmux session's visible attention against the in-memory `Done`
/// acknowledgement stamps while building a workspace snapshot. Never performs
/// disk or `SQLite` I/O on the UI thread.
pub(crate) fn project_inventory(
    runtime: &Runtime,
    hosts: &mut [HostItem],
    content: &mut WorkspaceContent,
) {
    let state = runtime
        .agent_attention
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for host in hosts.iter_mut() {
        let host_id = host.id.clone();
        resolve_session_items(&state, &host_id, None, &mut host.sessions);
        if host.is_ssh() {
            resolve_session_items(&state, &host_id, Some("kwt"), &mut host.kwt_sessions);
        }
    }
    if let WorkspaceContent::Ready { sessions, .. } = content
        && let Some(local_id) = hosts
            .iter()
            .find(|host| is_local_host_id(host.id()))
            .map(|host| host.id().to_owned())
    {
        resolve_session_items(&state, &local_id, None, sessions);
    }
}

fn resolve_session_items(
    state: &State,
    host_id: &str,
    socket_name: Option<&str>,
    items: &mut [crate::SessionItem],
) {
    let Some(discovered) = state
        .discovered
        .get(&(host_id.to_owned(), socket_name.map(str::to_owned)))
    else {
        return;
    };
    for item in items.iter_mut() {
        let Some(entry) = discovered.iter().find(|entry| entry.name == item.name) else {
            continue;
        };
        let key = session::agent_attention_key(host_id, socket_name, &entry.name, &entry.identity);
        let acknowledged = state.acknowledged.get(&key).copied();
        item.agent_activity = entry.attention.resolve(acknowledged).cloned();
    }
}

/// Acknowledge a completed agent turn if its stamp is newer than what was
/// already recorded, updating in-memory state immediately and scheduling the
/// serialized background persistence worker.
pub(crate) fn acknowledge(runtime: &Runtime, key: String, stamp: u64) -> bool {
    if key.is_empty() || stamp == 0 {
        return false;
    }
    {
        let mut state = runtime
            .agent_attention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.acknowledged.get(&key).copied().unwrap_or(0) >= stamp {
            return false;
        }
        state.acknowledged.insert(key, stamp);
        prune_acknowledged(&mut state.acknowledged);
        state.mutation_seq = state.mutation_seq.wrapping_add(1);
    }
    runtime.revision.fetch_add(1, Ordering::Release);
    schedule_store_sync(runtime);
    true
}

fn latest_done_for_session(
    runtime: &Runtime,
    host_id: &str,
    socket_name: Option<&str>,
    session_identity: &SessionIdentity,
) -> Option<(String, u64)> {
    let state = runtime
        .agent_attention
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state
        .discovered
        .get(&(host_id.to_owned(), socket_name.map(str::to_owned)))
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| &entry.identity == session_identity)
        })
        .and_then(|entry| {
            let done = entry.attention.latest_done()?;
            let key =
                session::agent_attention_key(host_id, socket_name, &entry.name, &entry.identity);
            Some((key, done.stamp()))
        })
}

/// Update window focus state, invalidating any in-flight probe on blur and
/// triggering a fresh active-client probe when focused.
pub(crate) fn on_window_focus_changed(scene: &Arc<Scene>, focused: bool) {
    scene.window_focused.store(focused, Ordering::Release);
    if !focused {
        let mut shown = scene
            .shown_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shown.generation = shown.generation.wrapping_add(1);
        shown.verified = None;
        return;
    }
    schedule_shown_session_refresh(scene);
}

/// Update the scene's active tmux host metadata whenever scene content changes,
/// scheduling an active-client probe when a focused scene displays tmux.
pub(crate) fn on_scene_tmux_host_changed(scene: &Scene, active_tmux_host: Option<String>) {
    let has_tmux_host = active_tmux_host.is_some();
    {
        let mut shown = scene
            .shown_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shown.generation = shown.generation.wrapping_add(1);
        shown.active_tmux_host = active_tmux_host;
        shown.verified = None;
    }
    if has_tmux_host {
        schedule_shown_session_refresh_for_scene(scene);
    }
}

/// Trigger a coalesced active-client re-probe for every focused live scene
/// currently presenting a tmux session on `host_id`.
pub(crate) fn refresh_focused_scenes_for_host(runtime: &Runtime, host_id: &str) {
    for scene in live_scenes(runtime) {
        if scene.closed.load(Ordering::Acquire) || !scene.window_focused.load(Ordering::Acquire) {
            continue;
        }
        let matches_host = scene
            .shown_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active_tmux_host
            .as_deref()
            == Some(host_id);
        if matches_host {
            schedule_shown_session_refresh(&scene);
        }
    }
}

/// Trigger a coalesced active-client re-probe for one `&Scene` without
/// touching `runtime.scenes` (safe to call while scene locks are held).
pub(crate) fn schedule_shown_session_refresh_for_scene(scene: &Scene) {
    let Some(arc) = scene.self_weak.get().and_then(std::sync::Weak::upgrade) else {
        return;
    };
    schedule_shown_session_refresh(&arc);
}

/// Spawn or coalesce one background `list-clients` probe for `scene`.
/// Unfocused or closed scenes never probe or acknowledge.
pub(crate) fn schedule_shown_session_refresh(scene: &Arc<Scene>) {
    if scene.closed.load(Ordering::Acquire) || !scene.window_focused.load(Ordering::Acquire) {
        return;
    }
    {
        let mut shown = scene
            .shown_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if shown.active_tmux_host.is_none() {
            shown.verified = None;
            return;
        }
        if shown.probe_in_flight {
            shown.needs_reprobe = true;
            return;
        }
        shown.probe_in_flight = true;
        shown.needs_reprobe = false;
    }
    let weak = Arc::downgrade(scene);
    if scene
        .runtime
        .refresh_runtime
        .spawn(
            "ghosthub-tmux-client-session",
            Box::new(move || {
                let Some(scene) = weak.upgrade() else {
                    return;
                };
                run_shown_session_probe_loop(&scene);
            }),
        )
        .is_err()
    {
        let mut shown = scene
            .shown_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shown.probe_in_flight = false;
        shown.needs_reprobe = false;
    }
}

fn run_shown_session_probe_loop(scene: &Scene) {
    loop {
        let probe_generation = {
            let mut shown = scene
                .shown_tmux
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if scene.closed.load(Ordering::Acquire) || !scene.window_focused.load(Ordering::Acquire)
            {
                shown.verified = None;
                shown.probe_in_flight = false;
                shown.needs_reprobe = false;
                return;
            }
            shown.needs_reprobe = false;
            shown.generation
        };
        // `shown_tmux` is strictly a leaf lock and is never held across target
        // capture, tmux I/O, discovery lookup, or scene/runtime validation.
        let Some(target) = capture_client_probe_target(scene) else {
            let mut shown = scene
                .shown_tmux
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if shown.needs_reprobe || shown.generation != probe_generation {
                shown.needs_reprobe = false;
                continue;
            }
            shown.verified = None;
            shown.probe_in_flight = false;
            return;
        };
        let observed = target.probe();
        // Bind the candidate Done stamp BEFORE revalidating active focus and
        // presentation so a newer completion discovered after switching away
        // can never be acknowledged by this probe.
        let candidate_done = observed.as_ref().and_then(|identity| {
            latest_done_for_session(
                &scene.runtime,
                target.host_id(),
                target.socket_name(),
                identity,
            )
        });
        let still_active = !scene.closed.load(Ordering::Acquire)
            && scene.window_focused.load(Ordering::Acquire)
            && probe_target_still_active(scene, &target);
        // A change during the probe may postdate tmux's answer, so only a
        // probe that finishes on the same generation with no pending recheck
        // may publish or acknowledge its captured stamp.
        let (confirmed_done, before_acknowledge) = {
            let mut shown = scene
                .shown_tmux
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if shown.needs_reprobe || shown.generation != probe_generation {
                shown.needs_reprobe = false;
                continue;
            }
            shown.probe_in_flight = false;
            if !still_active {
                shown.verified = None;
                return;
            }
            shown.verified = observed.as_ref().map(|identity| VerifiedShownSession {
                presentation_id: target.presentation_id(),
                host_id: target.host_id().to_owned(),
                socket_name: target.socket_name().map(str::to_owned),
                session_identity: identity.clone(),
            });
            #[cfg(test)]
            let hook = shown.before_acknowledge.take();
            #[cfg(not(test))]
            let hook: Option<()> = None;
            (candidate_done, hook)
        };
        #[cfg(test)]
        if let Some(hook) = before_acknowledge {
            hook();
        }
        #[cfg(not(test))]
        let _ = before_acknowledge;
        if let Some((key, stamp)) = confirmed_done {
            acknowledge(&scene.runtime, key, stamp);
        }
        return;
    }
}

fn capture_client_probe_target(scene: &Scene) -> Option<ClientProbeTarget> {
    let (host_id, presentation_id) = match &*scene
        .state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        WorkspaceContent::Terminal {
            host_id,
            kind: SessionKind::Tmux,
            presentation_id,
            ..
        } => (host_id.clone(), *presentation_id),
        _ => return None,
    };
    if let Some(remote) = capture_remote_probe_target(scene, presentation_id) {
        return Some(remote);
    }
    capture_local_probe_target(scene, &host_id, presentation_id)
}

fn capture_remote_probe_target(scene: &Scene, presentation_id: u64) -> Option<ClientProbeTarget> {
    let (host_id, route_identity, session_identity, client) = {
        let remote_active = scene
            .remote_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = remote_active
            .as_ref()
            .filter(|active| active.presentation_id == presentation_id)?;
        let client = active
            .attached_tmux_client
            .as_ref()?
            .observed_client()?
            .clone();
        (
            active.key.host_id.clone(),
            active.key.route_identity.clone(),
            active.key.session_identity.clone(),
            client,
        )
    };
    let socket_name = match session_identity {
        RemoteSessionIdentity::Tmux(_) => None,
        RemoteSessionIdentity::KwtTmux(_) => Some("kwt".to_owned()),
        RemoteSessionIdentity::ProtectedWorktree { selection, .. } => {
            selection.tmux_socket_name().map(str::to_owned)
        }
        RemoteSessionIdentity::Herdr { .. }
        | RemoteSessionIdentity::HerdrCore(_)
        | RemoteSessionIdentity::Zellij(_) => return None,
    };
    let entries = scene
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = entries
        .get(&host_id)
        .and_then(|entry| entry.context.as_ref())
        .filter(|context| context.snapshot.route_identity() == route_identity)?;
    Some(ClientProbeTarget::Remote {
        presentation_id,
        host_id,
        route_identity,
        lease_generation: context.snapshot.lease_generation(),
        host: context.host.clone(),
        snapshot: Box::new(context.snapshot.clone()),
        socket_name,
        client,
    })
}

fn capture_local_probe_target(
    scene: &Scene,
    host_id: &str,
    presentation_id: u64,
) -> Option<ClientProbeTarget> {
    let request = {
        let attachment = scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        attachment.active()?.request.clone()
    };
    if request.host_id != host_id {
        return None;
    }
    let socket_name = match &request.target {
        AttachTarget::Tmux(_) | AttachTarget::DiscoveredWorktree { .. } => None,
        AttachTarget::Worktree {
            tmux_socket_name, ..
        }
        | AttachTarget::DirectoryWorkspace {
            tmux_socket_name, ..
        } => tmux_socket_name.clone(),
        AttachTarget::ProtectedWorktree {
            tmux_socket_name, ..
        } => Some(tmux_socket_name.clone()),
        AttachTarget::Herdr { .. }
        | AttachTarget::HerdrCore { .. }
        | AttachTarget::Zellij { .. } => return None,
    };
    let client = request.attached_tmux_client?.observed_client()?.clone();
    Some(ClientProbeTarget::Local {
        presentation_id,
        host_id: request.host_id,
        host: request.host,
        endpoint: request.endpoint,
        runtime: request.runtime,
        socket_name,
        client,
    })
}

fn probe_target_still_active(scene: &Scene, target: &ClientProbeTarget) -> bool {
    let current_id = match &*scene
        .state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        WorkspaceContent::Terminal {
            kind: SessionKind::Tmux,
            presentation_id,
            ..
        } => Some(*presentation_id),
        _ => None,
    };
    if current_id != Some(target.presentation_id()) {
        return false;
    }
    match target {
        ClientProbeTarget::Local {
            endpoint, runtime, ..
        } => scene
            .runtime
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_none_or(|published| {
                published.value.snapshot.endpoint() == endpoint
                    && published.value.snapshot.runtime() == runtime
            }),
        ClientProbeTarget::Remote {
            host_id,
            route_identity,
            lease_generation,
            ..
        } => scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(host_id)
            .and_then(|entry| entry.context.as_ref())
            .is_some_and(|context| {
                context.snapshot.route_identity() == route_identity
                    && context.snapshot.lease_generation() == *lease_generation
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SystemLocalDiscovery;
    use crate::tests::{ManualRefreshRuntime, remote_kill_refresh_fixture};
    use host::{
        CommandOutput, CommandRunner, HostSnapshot, LocalConfig, LocalEndpoint, LocalHost,
        RemoteTmuxSnapshot, WslExecutable,
    };
    use session::apply_agent_activity;
    use std::collections::VecDeque;
    use std::ffi::{OsStr, OsString};
    use std::path::Path;
    use std::sync::Mutex;
    use std::time::Duration;

    struct QueueRunner {
        responses: Mutex<VecDeque<std::io::Result<CommandOutput>>>,
    }

    impl QueueRunner {
        fn new(responses: Vec<std::io::Result<CommandOutput>>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
            }
        }
    }

    impl CommandRunner for QueueRunner {
        fn run(
            &self,
            _program: &OsStr,
            _args: &[OsString],
            _cancellation: &CancellationToken,
            _timeout: Duration,
        ) -> std::io::Result<CommandOutput> {
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected command invocation")
        }
    }

    fn dummy_surface_handle() -> Arc<surface::SurfaceStore> {
        Arc::new(surface::SurfaceStore::new(surface::SurfaceFrame::blank(
            1,
            surface::GridSize::new(80, 24).expect("grid"),
        )))
    }

    fn discovered_session(
        name: &str,
        pid: u32,
        session_id: &str,
        created_at: u64,
        panes: &[u8],
    ) -> DiscoveredSession {
        let mut sessions = vec![DiscoveredSession::new(
            name,
            SessionIdentity::new(pid, session_id, created_at),
            0,
        )];
        apply_agent_activity(&mut sessions, panes);
        sessions.pop().expect("single session")
    }

    fn temp_state_root(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ghosthub-agent-attention-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp state dir");
        path
    }

    fn workspace_with_store(
        state_root: &Path,
        refresh: Arc<ManualRefreshRuntime>,
    ) -> crate::Workspace {
        let workspace = crate::Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            refresh,
        );
        let crate::Workspace { scene } = workspace;
        let runtime = Arc::clone(&scene.runtime);
        drop(scene);
        let mut runtime = Arc::try_unwrap(runtime).ok().expect("single runtime owner");
        runtime.self_weak = std::sync::OnceLock::new();
        runtime.window_state =
            crate::window_state::WindowState::under(state_root.to_str().expect("utf-8 temp path"));
        crate::Workspace {
            scene: crate::scene::attach_scene(
                Arc::new(runtime),
                WorkspaceContent::Shell,
                None,
                None,
            ),
        }
    }

    #[test]
    fn done_acknowledgements_reveal_working_distinguish_replacements_and_persist() {
        let state_root = temp_state_root("persist");
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let workspace = workspace_with_store(&state_root, Arc::clone(&refresh));

        // Taking a snapshot before any tmux sessions exist must never open
        // `ghosthub.db` on the UI thread.
        let _ = workspace.snapshot();
        assert!(!state_root.join("ghosthub.db").exists());

        let work = discovered_session(
            "work",
            20,
            "$1",
            30,
            b"20|$1|30|%0|done 100 codex\n20|$1|30|%1|working 90 claude\n",
        );
        let host = HostItem::local(
            &LocalEndpoint::Native,
            None,
            crate::HostConnectionState::Ready,
            vec![crate::SessionItem::from_discovered(&work)],
            None,
        );
        *workspace.scene.runtime.hosts.write().unwrap() = vec![host];
        record_discovered(
            &workspace.scene.runtime,
            "local",
            None,
            std::slice::from_ref(&work),
        );

        // Unacknowledged Done outranks Working.
        let before = workspace.snapshot();
        assert_eq!(
            before.hosts()[0].sessions()[0]
                .agent_activity()
                .expect("unseen done")
                .label(),
            "Codex finished"
        );

        // Acknowledging the exact identity reveals the concurrent Working pane.
        let key = session::agent_attention_key("local", None, "work", work.identity());
        assert!(acknowledge(&workspace.scene.runtime, key, 100));
        let after = workspace.snapshot();
        assert_eq!(
            after.hosts()[0].sessions()[0]
                .agent_activity()
                .expect("fallback working")
                .label(),
            "Claude is working"
        );

        // Same-named replacement session gets a fresh identity and shows Done.
        let replacement = discovered_session("work", 20, "$1", 31, b"20|$1|31|%0|done 100 codex\n");
        workspace.scene.runtime.hosts.write().unwrap()[0].sessions =
            vec![crate::SessionItem::from_discovered(&replacement)];
        record_discovered(&workspace.scene.runtime, "local", None, &[replacement]);
        assert_eq!(
            workspace.snapshot().hosts()[0].sessions()[0]
                .agent_activity()
                .expect("replacement done")
                .label(),
            "Codex finished"
        );

        // Run the background store worker, flush store, and reopen in a fresh
        // runtime: the original identity remains acknowledged across restarts.
        while !refresh.work.lock().unwrap().is_empty() {
            refresh.run_next_work();
        }
        let report = workspace
            .scene
            .runtime
            .window_state
            .store()
            .expect("store")
            .shutdown(Duration::from_secs(2));
        assert!(report.completed_before_deadline);
        assert!(report.uncommitted_durable_writes.is_empty());
        let reopen_refresh = Arc::new(ManualRefreshRuntime::default());
        let reopened = workspace_with_store(&state_root, Arc::clone(&reopen_refresh));
        *reopened.scene.runtime.hosts.write().unwrap() = vec![HostItem::local(
            &LocalEndpoint::Native,
            None,
            crate::HostConnectionState::Ready,
            vec![crate::SessionItem::from_discovered(&work)],
            None,
        )];
        record_discovered(&reopened.scene.runtime, "local", None, &[work]);
        // Before the background load runs, snapshot() does zero SQLite I/O.
        let revision_before_load = reopened.snapshot().revision();
        assert_eq!(reopen_refresh.work.lock().unwrap().len(), 1);
        reopen_refresh.run_next_work();
        let after_load = reopened.snapshot();
        assert!(after_load.revision() > revision_before_load);
        assert_eq!(
            after_load.hosts()[0].sessions()[0]
                .agent_activity()
                .expect("persisted ack reveals working")
                .label(),
            "Claude is working"
        );
        assert!(
            reopened
                .scene
                .runtime
                .window_state
                .store()
                .expect("store")
                .shutdown(Duration::from_secs(2))
                .completed_before_deadline
        );
        let _ = std::fs::remove_dir_all(&state_root);
    }

    #[test]
    fn background_load_preserves_acknowledgements_made_while_loading_and_saves_merged_map() {
        let state_root = temp_state_root("merge-load");
        let first_refresh = Arc::new(ManualRefreshRuntime::default());
        let first = workspace_with_store(&state_root, Arc::clone(&first_refresh));
        let old_key = "local|default|prior|1|$1|10".to_owned();
        let newer_key = "local|default|fresh|1|$2|20".to_owned();
        assert!(acknowledge(&first.scene.runtime, old_key.clone(), 100));
        while !first_refresh.work.lock().unwrap().is_empty() {
            first_refresh.run_next_work();
        }
        assert!(
            first
                .scene
                .runtime
                .window_state
                .store()
                .expect("store")
                .shutdown(Duration::from_secs(2))
                .completed_before_deadline
        );

        // Reopen: acknowledge a newer stamp AND a brand-new key BEFORE the
        // background load runs.
        let second_refresh = Arc::new(ManualRefreshRuntime::default());
        let second = workspace_with_store(&state_root, Arc::clone(&second_refresh));
        let work = discovered_session("prior", 1, "$1", 10, b"1|$1|10|%0|done 100 codex\n");
        record_discovered(
            &second.scene.runtime,
            "local",
            None,
            std::slice::from_ref(&work),
        );
        // Load task is queued, not yet run; user acknowledges `fresh` while
        // load is pending.
        assert!(acknowledge(&second.scene.runtime, newer_key.clone(), 250));
        assert_eq!(second_refresh.work.lock().unwrap().len(), 1);
        second_refresh.run_next_work();

        assert!(
            second
                .scene
                .runtime
                .window_state
                .store()
                .expect("store")
                .shutdown(Duration::from_secs(2))
                .completed_before_deadline
        );

        // Reopen a third time: BOTH `prior` (from initial disk state) and
        // `fresh` (acknowledged while loading) must be present on disk.
        let third_refresh = Arc::new(ManualRefreshRuntime::default());
        let third = workspace_with_store(&state_root, Arc::clone(&third_refresh));
        schedule_store_sync(&third.scene.runtime);
        third_refresh.run_next_work();
        let state = third.scene.runtime.agent_attention.lock().unwrap();
        assert_eq!(state.acknowledged.get(&old_key), Some(&100));
        assert_eq!(state.acknowledged.get(&newer_key), Some(&250));
        drop(state);
        assert!(
            third
                .scene
                .runtime
                .window_state
                .store()
                .expect("store")
                .shutdown(Duration::from_secs(2))
                .completed_before_deadline
        );
        let _ = std::fs::remove_dir_all(&state_root);
    }

    #[test]
    fn acknowledged_map_prunes_oldest_stamps_at_capacity() {
        let mut entries = BTreeMap::new();
        for index in 0..(MAX_ACKNOWLEDGED_ENTRIES + 5) {
            entries.insert(
                format!("local|default|s-{index:04}|1|${index}|100"),
                (index as u64) + 1,
            );
        }
        prune_acknowledged(&mut entries);
        assert_eq!(entries.len(), MAX_ACKNOWLEDGED_ENTRIES);
        for dropped in 0..5 {
            assert!(
                !entries.contains_key(&format!("local|default|s-{dropped:04}|1|${dropped}|100"))
            );
        }
        assert!(entries.contains_key("local|default|s-0005|1|$5|100"));
        assert!(entries.contains_key(&format!(
            "local|default|s-{:04}|1|${}|100",
            MAX_ACKNOWLEDGED_ENTRIES + 4,
            MAX_ACKNOWLEDGED_ENTRIES + 4
        )));
    }

    const TEST_BOOT_ID: &str = "11111111-2222-3333-4444-555555555555";
    const TEST_RUNTIME_STDOUT: &[u8] = b"Linux version 6.6.0-microsoft-standard-WSL2\n\
11111111-2222-3333-4444-555555555555\n\
1 (init) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 42 0\n";

    fn install_local_tmux_scene(
        workspace: &crate::Workspace,
        sessions: &[DiscoveredSession],
        active_session: &DiscoveredSession,
        runner: crate::SharedCommandRunner,
        client: TmuxClientIdentity,
    ) {
        let host_snapshot =
            HostSnapshot::test_fixture("Ubuntu", TEST_BOOT_ID, 42, sessions.to_vec());
        let host = LocalHost::wsl(
            LocalConfig::with_distro("Ubuntu").expect("valid WSL config"),
            runner,
            WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe").expect("wsl path"),
        );
        *workspace.scene.runtime.host.lock().unwrap() = Some(crate::Published::new(
            crate::HostContext {
                host: host.clone(),
                snapshot: host_snapshot.clone(),
            },
            1,
        ));
        *workspace.scene.runtime.hosts.write().unwrap() = vec![HostItem::local(
            host_snapshot.endpoint(),
            None,
            crate::HostConnectionState::Ready,
            sessions
                .iter()
                .map(crate::SessionItem::from_discovered)
                .collect(),
            None,
        )];
        record_discovered(&workspace.scene.runtime, "wsl", None, sessions);
        let request = crate::AttachRequest {
            host_id: "wsl".to_owned(),
            host,
            endpoint: host_snapshot.endpoint().clone(),
            runtime: host_snapshot.runtime().clone(),
            name: active_session.name().to_owned(),
            target: AttachTarget::Tmux(active_session.identity().clone()),
            attached_tmux_client: Some(session::AttachedTmuxClient::new(
                active_session.identity().clone(),
                client,
            )),
            exact_worktree_attach: false,
            attach_only: false,
            inventory_generation: 1,
        };
        workspace
            .scene
            .attachment
            .lock()
            .unwrap()
            .reserve_with_fallback(request, host::AttachTerm::Xterm256Color, None);
        crate::scene::set_scene_state(
            &workspace.scene,
            WorkspaceContent::Terminal {
                host_id: "wsl".to_owned(),
                endpoint: "Ubuntu".to_owned(),
                session: active_session.name().to_owned(),
                kind: SessionKind::Tmux,
                presentation_id: 7,
                surface: dummy_surface_handle(),
            },
        );
    }

    #[test]
    fn focused_local_client_probe_acknowledges_switched_session_only() {
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let workspace = crate::Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        let session_a =
            discovered_session("alpha", 42, "$1", 100, b"42|$1|100|%0|done 200 codex\n");
        let session_b =
            discovered_session("beta", 42, "$2", 101, b"42|$2|101|%1|done 205 claude\n");
        let sessions = vec![session_a.clone(), session_b];
        let ok = |stdout: &[u8]| {
            Ok(CommandOutput {
                status: 0,
                stdout: stdout.to_vec(),
                stderr: Vec::new(),
            })
        };
        let runner: crate::SharedCommandRunner = Arc::new(QueueRunner::new(vec![
            ok(TEST_RUNTIME_STDOUT),
            // list-clients reports the client switched inside tmux to $2 (beta).
            ok(b"42|99|1700000001|/dev/pts/7|$2|101|%1\n"),
            ok(TEST_RUNTIME_STDOUT),
        ]));
        install_local_tmux_scene(
            &workspace,
            &sessions,
            &session_a,
            runner,
            TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7"),
        );

        // While unfocused, nothing probes and neither session is acknowledged.
        assert!(refresh.work.lock().unwrap().is_empty());
        let unfocused = workspace.snapshot();
        assert_eq!(
            unfocused.hosts()[0].sessions()[0]
                .agent_activity()
                .unwrap()
                .title(),
            "Done"
        );
        assert_eq!(
            unfocused.hosts()[0].sessions()[1]
                .agent_activity()
                .unwrap()
                .title(),
            "Done"
        );

        // Focusing the window schedules the probe; tmux confirms client is
        // showing beta ($2), so beta clears and alpha stays Done.
        workspace.set_window_focused(true);
        assert_eq!(refresh.work.lock().unwrap().len(), 1);
        refresh.run_next_work();

        let after = workspace.snapshot();
        assert_eq!(
            after.hosts()[0].sessions()[0]
                .agent_activity()
                .expect("alpha still unseen")
                .label(),
            "Codex finished"
        );
        assert!(after.hosts()[0].sessions()[1].agent_activity().is_none());
    }

    #[test]
    fn recheck_during_in_flight_probe_discards_stale_result_and_reprobes() {
        struct ReprobeHookRunner {
            scene: Arc<Scene>,
            calls: std::sync::atomic::AtomicUsize,
        }

        impl CommandRunner for ReprobeHookRunner {
            fn run(
                &self,
                _program: &OsStr,
                _args: &[OsString],
                _cancellation: &CancellationToken,
                _timeout: Duration,
            ) -> std::io::Result<CommandOutput> {
                let step = self.calls.fetch_add(1, Ordering::AcqRel);
                let stdout = match step {
                    // Probe #1 returns stale $1 (alpha), but mid-probe a recheck
                    // arrives (for example an inventory update after switch-client).
                    1 => {
                        schedule_shown_session_refresh(&self.scene);
                        b"42|99|1700000001|/dev/pts/7|$1|100|%0\n".as_slice()
                    }
                    // Probe #2 returns fresh $2 (beta).
                    4 => b"42|99|1700000001|/dev/pts/7|$2|101|%1\n".as_slice(),
                    // require_runtime calls
                    _ => TEST_RUNTIME_STDOUT,
                };
                Ok(CommandOutput {
                    status: 0,
                    stdout: stdout.to_vec(),
                    stderr: Vec::new(),
                })
            }
        }

        let refresh = Arc::new(ManualRefreshRuntime::default());
        let workspace = crate::Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        let session_a =
            discovered_session("alpha", 42, "$1", 100, b"42|$1|100|%0|done 200 codex\n");
        let session_b =
            discovered_session("beta", 42, "$2", 101, b"42|$2|101|%1|done 205 claude\n");
        let sessions = vec![session_a.clone(), session_b];
        let runner: crate::SharedCommandRunner = Arc::new(ReprobeHookRunner {
            scene: Arc::clone(&workspace.scene),
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        install_local_tmux_scene(
            &workspace,
            &sessions,
            &session_a,
            runner,
            TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7"),
        );

        workspace.set_window_focused(true);
        assert_eq!(refresh.work.lock().unwrap().len(), 1);
        refresh.run_next_work();

        // Probe #1's stale answer ($1) was discarded; only Probe #2 ($2) was acknowledged.
        let after = workspace.snapshot();
        assert_eq!(
            after.hosts()[0].sessions()[0]
                .agent_activity()
                .expect("stale probe must not acknowledge alpha")
                .label(),
            "Codex finished"
        );
        assert!(after.hosts()[0].sessions()[1].agent_activity().is_none());
    }

    fn framed_ssh_response(args: &[OsString], payload: &str) -> CommandOutput {
        let script = args
            .iter()
            .filter_map(|arg| arg.to_str())
            .find(|arg| arg.contains("GHOSTHUB_TMUX_CLIENT_SESSION_"))
            .expect("framed client session probe script");
        let marker_at = |needle: &str| {
            let start = script.find(needle).expect("marker prefix");
            let rest = &script[start..];
            let end = rest.find('\'').expect("closing quote");
            rest[..end].to_owned()
        };
        let begin = marker_at("GHOSTHUB_TMUX_CLIENT_SESSION_");
        let end = begin.replace("_BEGIN", "_END");
        let status = format!("{end}_STATUS_");
        CommandOutput {
            status: 0,
            stdout: format!("{begin}\n{payload}{status}0\n{end}\n").into_bytes(),
            stderr: format!("{begin}\n{end}\n").into_bytes(),
        }
    }

    fn remote_host_with_runner(
        config: &host::RemoteTmuxConfig,
        runner: crate::SharedCommandRunner,
    ) -> RuntimeRemoteHost {
        let controller = host::KwtSshExecutable::from_absolute(
            std::env::current_exe().expect("test executable path"),
        )
        .expect("absolute controller path");
        let ssh = host::SshExecutable::system().expect("system SSH");
        host::RemoteTmuxHost::new(
            config.clone(),
            &controller,
            &ssh,
            &std::env::temp_dir().join("ghosthub-test-ssh-kwt"),
            runner,
        )
    }

    #[test]
    fn pre_guard_tmux_3_2_clears_done_locally_without_enabling_pane_splits() {
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let workspace = crate::Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        let session = discovered_session("work", 42, "$1", 100, b"42|$1|100|%0|done 200 codex\n");
        let ok = |stdout: &[u8]| {
            Ok(CommandOutput {
                status: 0,
                stdout: stdout.to_vec(),
                stderr: Vec::new(),
            })
        };
        let runner: crate::SharedCommandRunner = Arc::new(QueueRunner::new(vec![
            ok(TEST_RUNTIME_STDOUT),
            ok(b"42|99|1700000001|/dev/pts/7|$1|100|%0\n"),
            ok(TEST_RUNTIME_STDOUT),
        ]));
        let host_snapshot =
            HostSnapshot::test_fixture("Ubuntu", TEST_BOOT_ID, 42, vec![session.clone()]);
        let host = LocalHost::wsl(
            LocalConfig::with_distro("Ubuntu").expect("valid WSL config"),
            runner,
            WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe").expect("wsl path"),
        );
        *workspace.scene.runtime.host.lock().unwrap() = Some(crate::Published::new(
            crate::HostContext {
                host: host.clone(),
                snapshot: host_snapshot.clone(),
            },
            1,
        ));
        *workspace.scene.runtime.hosts.write().unwrap() = vec![HostItem::local(
            host_snapshot.endpoint(),
            None,
            crate::HostConnectionState::Ready,
            vec![crate::SessionItem::from_discovered(&session)],
            None,
        )];
        record_discovered(
            &workspace.scene.runtime,
            "wsl",
            None,
            std::slice::from_ref(&session),
        );
        let pre_guard = session::AttachedTmuxClient::with_observed_client_only(
            session.identity().clone(),
            TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7"),
        );
        let request = crate::AttachRequest {
            host_id: "wsl".to_owned(),
            host,
            endpoint: host_snapshot.endpoint().clone(),
            runtime: host_snapshot.runtime().clone(),
            name: "work".to_owned(),
            target: AttachTarget::Tmux(session.identity().clone()),
            attached_tmux_client: Some(pre_guard),
            exact_worktree_attach: false,
            attach_only: false,
            inventory_generation: 1,
        };
        workspace
            .scene
            .attachment
            .lock()
            .unwrap()
            .reserve_with_fallback(request, host::AttachTerm::Xterm256Color, None);
        crate::scene::set_scene_state(
            &workspace.scene,
            WorkspaceContent::Terminal {
                host_id: "wsl".to_owned(),
                endpoint: "Ubuntu".to_owned(),
                session: "work".to_owned(),
                kind: SessionKind::Tmux,
                presentation_id: 7,
                surface: dummy_surface_handle(),
            },
        );
        // Pane split safeguard stays disabled on tmux < 3.4, while Done clears.
        assert!(!workspace.snapshot().supports_pane_split());
        workspace.set_window_focused(true);
        refresh.run_next_work();
        assert!(
            workspace.snapshot().hosts()[0].sessions()[0]
                .agent_activity()
                .is_none()
        );
        assert!(!workspace.snapshot().supports_pane_split());
    }

    fn install_remote_tmux_scene(
        workspace: &crate::Workspace,
        done_session: &DiscoveredSession,
        runner: crate::SharedCommandRunner,
        attached_client: session::AttachedTmuxClient,
    ) {
        let (source, remote_request) = remote_kill_refresh_fixture();
        let mut entry = source
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .remove(&remote_request.host_id)
            .unwrap();
        let remote_host = remote_host_with_runner(&entry.config, runner);
        let remote_snapshot = RemoteTmuxSnapshot::test_fixture(
            remote_request.snapshot.endpoint(),
            remote_request.snapshot.route_identity(),
            remote_request.snapshot.lease_generation(),
            vec![done_session.clone()],
            host::HerdrInventory::Unavailable,
            host::ZellijInventory::Unavailable,
        )
        .with_live_lease();
        let lease = remote_snapshot.lease().clone();
        entry.native_host = Some(remote_host.clone());
        entry.context = Some(crate::RemoteHostContext {
            generation: entry.generation,
            host: remote_host,
            snapshot: remote_snapshot,
        });
        workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .insert(remote_request.host_id.clone(), entry);
        *workspace.scene.runtime.hosts.write().unwrap() = vec![HostItem::ssh(
            &remote_request.host_id,
            "Dev",
            remote_request.snapshot.endpoint(),
            crate::HostConnectionState::Ready,
            vec![crate::SessionItem::from_discovered(done_session)],
            None,
        )];
        record_discovered(
            &workspace.scene.runtime,
            &remote_request.host_id,
            None,
            std::slice::from_ref(done_session),
        );
        let selection = crate::SessionSelection::new(
            &remote_request.host_id,
            remote_request.snapshot.endpoint(),
            done_session.name(),
        );
        *workspace.scene.remote_active.lock().unwrap() = Some(crate::RemoteActive {
            navigation_generation: 0,
            connection_generation: 1,
            key: crate::RemotePresentationKey {
                host_id: remote_request.host_id.clone(),
                endpoint: remote_request.snapshot.endpoint().to_owned(),
                route_identity: remote_request.snapshot.route_identity().to_owned(),
                lease_generation: remote_request.snapshot.lease_generation(),
                session_identity: RemoteSessionIdentity::Tmux(done_session.identity().clone()),
            },
            selection,
            worker_generation: 1,
            lease,
            presentation_id: 11,
            term: host::AttachTerm::Xterm256Color,
            retainable: true,
            identity_mismatch_marker: None,
            host: None,
            attached_tmux_client: Some(attached_client),
        });
        crate::scene::set_scene_state(
            &workspace.scene,
            WorkspaceContent::Terminal {
                host_id: remote_request.host_id,
                endpoint: remote_request.snapshot.endpoint().to_owned(),
                session: done_session.name().to_owned(),
                kind: SessionKind::Tmux,
                presentation_id: 11,
                surface: dummy_surface_handle(),
            },
        );
    }

    #[test]
    fn pre_guard_tmux_3_2_clears_done_over_ssh_without_enabling_pane_splits() {
        struct RemoteClientProbeRunner(&'static str);
        impl CommandRunner for RemoteClientProbeRunner {
            fn run(
                &self,
                _program: &OsStr,
                args: &[OsString],
                _cancellation: &CancellationToken,
                _timeout: Duration,
            ) -> std::io::Result<CommandOutput> {
                Ok(framed_ssh_response(args, self.0))
            }
        }

        let remote_refresh = Arc::new(ManualRefreshRuntime::default());
        let remote_ws = crate::Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            remote_refresh.clone(),
        );
        let peer = remote_ws.open_scene();
        let done_session =
            discovered_session("review", 77, "$9", 500, b"77|$9|500|%3|done 300 gemini\n");
        install_remote_tmux_scene(
            &remote_ws,
            &done_session,
            Arc::new(RemoteClientProbeRunner(
                "77|555|1700000100|/dev/pts/4|$9|500|%3\n",
            )),
            session::AttachedTmuxClient::with_observed_client_only(
                done_session.identity().clone(),
                TmuxClientIdentity::new(555, 1_700_000_100, "/dev/pts/4"),
            ),
        );
        assert!(!remote_ws.snapshot().supports_pane_split());
        assert_eq!(
            peer.snapshot().hosts()[0].sessions()[0]
                .agent_activity()
                .unwrap()
                .label(),
            "Gemini finished"
        );
        remote_ws.set_window_focused(true);
        remote_refresh.run_next_work();
        assert!(
            peer.snapshot().hosts()[0].sessions()[0]
                .agent_activity()
                .is_none()
        );
        assert!(!remote_ws.snapshot().supports_pane_split());
    }

    #[test]
    fn switching_away_during_probe_does_not_clear_new_done_turn() {
        struct SwitchAwayRunner {
            scene: Arc<Scene>,
            calls: std::sync::atomic::AtomicUsize,
        }

        impl CommandRunner for SwitchAwayRunner {
            fn run(
                &self,
                _program: &OsStr,
                _args: &[OsString],
                _cancellation: &CancellationToken,
                _timeout: Duration,
            ) -> std::io::Result<CommandOutput> {
                let step = self.calls.fetch_add(1, Ordering::AcqRel);
                let stdout = match step {
                    1 => b"42|99|1700000001|/dev/pts/7|$1|100|%0\n".as_slice(),
                    // Right as the trailing runtime check completes, the user
                    // leaves alpha and a new Done turn (stamp 300) arrives.
                    2 => {
                        crate::scene::set_scene_state(&self.scene, WorkspaceContent::Shell);
                        let newer = discovered_session(
                            "alpha",
                            42,
                            "$1",
                            100,
                            b"42|$1|100|%0|done 300 codex\n",
                        );
                        record_discovered(
                            &self.scene.runtime,
                            "wsl",
                            None,
                            std::slice::from_ref(&newer),
                        );
                        TEST_RUNTIME_STDOUT
                    }
                    _ => TEST_RUNTIME_STDOUT,
                };
                Ok(CommandOutput {
                    status: 0,
                    stdout: stdout.to_vec(),
                    stderr: Vec::new(),
                })
            }
        }

        let refresh = Arc::new(ManualRefreshRuntime::default());
        let workspace = crate::Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        let initial = discovered_session("alpha", 42, "$1", 100, b"");
        let runner: crate::SharedCommandRunner = Arc::new(SwitchAwayRunner {
            scene: Arc::clone(&workspace.scene),
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        install_local_tmux_scene(
            &workspace,
            std::slice::from_ref(&initial),
            &initial,
            runner,
            TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7"),
        );

        workspace.set_window_focused(true);
        assert_eq!(refresh.work.lock().unwrap().len(), 1);
        refresh.run_next_work();

        // The new Done turn (300) discovered after leaving alpha stays unseen.
        assert_eq!(
            workspace.snapshot().hosts()[0].sessions()[0]
                .agent_activity()
                .expect("new Done turn after leaving must stay visible")
                .label(),
            "Codex finished"
        );
    }

    #[test]
    fn switching_away_after_display_validation_does_not_clear_new_done_turn() {
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let workspace = crate::Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        let initial = discovered_session("alpha", 42, "$1", 100, b"42|$1|100|%0|done 200 codex\n");
        let ok = |stdout: &[u8]| {
            Ok(CommandOutput {
                status: 0,
                stdout: stdout.to_vec(),
                stderr: Vec::new(),
            })
        };
        let runner: crate::SharedCommandRunner = Arc::new(QueueRunner::new(vec![
            ok(TEST_RUNTIME_STDOUT),
            ok(b"42|99|1700000001|/dev/pts/7|$1|100|%0\n"),
            ok(TEST_RUNTIME_STDOUT),
        ]));
        install_local_tmux_scene(
            &workspace,
            std::slice::from_ref(&initial),
            &initial,
            runner,
            TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7"),
        );

        // Pause after display validation succeeds (before acknowledge runs),
        // switch away from alpha, and publish a newer Done turn (stamp 300).
        let hook_scene = Arc::clone(&workspace.scene);
        workspace
            .scene
            .shown_tmux
            .lock()
            .unwrap()
            .before_acknowledge = Some(Box::new(move || {
            crate::scene::set_scene_state(&hook_scene, WorkspaceContent::Shell);
            let newer =
                discovered_session("alpha", 42, "$1", 100, b"42|$1|100|%0|done 300 claude\n");
            record_discovered(
                &hook_scene.runtime,
                "wsl",
                None,
                std::slice::from_ref(&newer),
            );
        }));

        workspace.set_window_focused(true);
        assert_eq!(refresh.work.lock().unwrap().len(), 1);
        refresh.run_next_work();

        // Only stamp 200 (verified while alpha was shown) was acknowledged;
        // stamp 300 (discovered after leaving alpha) remains visible.
        let key = session::agent_attention_key("wsl", None, "alpha", initial.identity());
        assert_eq!(
            workspace
                .scene
                .runtime
                .agent_attention
                .lock()
                .unwrap()
                .acknowledged
                .get(&key)
                .copied(),
            Some(200)
        );
        assert_eq!(
            workspace.snapshot().hosts()[0].sessions()[0]
                .agent_activity()
                .expect("post-switch Done turn must remain visible")
                .label(),
            "Claude finished"
        );
    }

    #[test]
    fn concurrent_acknowledgements_preserve_all_entries_across_reopen() {
        let state_root = temp_state_root("concurrent-ack");
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let workspace = workspace_with_store(&state_root, Arc::clone(&refresh));
        let barrier = Arc::new(std::sync::Barrier::new(2));

        let runtime_a = Arc::clone(&workspace.scene.runtime);
        let runtime_b = Arc::clone(&workspace.scene.runtime);
        let barrier_a = Arc::clone(&barrier);
        let barrier_b = Arc::clone(&barrier);

        let thread_a = std::thread::spawn(move || {
            barrier_a.wait();
            for i in 0..20_u64 {
                assert!(acknowledge(
                    &runtime_a,
                    format!("local|default|a-{i}|1|${i}|100"),
                    100 + i,
                ));
            }
        });
        let thread_b = std::thread::spawn(move || {
            barrier_b.wait();
            for i in 0..20_u64 {
                assert!(acknowledge(
                    &runtime_b,
                    format!("local|default|b-{i}|2|${i}|200"),
                    200 + i,
                ));
            }
        });
        thread_a.join().expect("thread_a");
        thread_b.join().expect("thread_b");
        while !refresh.work.lock().unwrap().is_empty() {
            refresh.run_next_work();
        }

        let report = workspace
            .scene
            .runtime
            .window_state
            .store()
            .expect("store")
            .shutdown(Duration::from_secs(2));
        assert!(report.completed_before_deadline);
        assert!(report.uncommitted_durable_writes.is_empty());

        let reopen_refresh = Arc::new(ManualRefreshRuntime::default());
        let reopened = workspace_with_store(&state_root, Arc::clone(&reopen_refresh));
        schedule_store_sync(&reopened.scene.runtime);
        reopen_refresh.run_next_work();
        let state = reopened.scene.runtime.agent_attention.lock().unwrap();
        for i in 0..20_u64 {
            assert_eq!(
                state
                    .acknowledged
                    .get(&format!("local|default|a-{i}|1|${i}|100")),
                Some(&(100 + i))
            );
            assert_eq!(
                state
                    .acknowledged
                    .get(&format!("local|default|b-{i}|2|${i}|200")),
                Some(&(200 + i))
            );
        }
        drop(state);
        assert!(
            reopened
                .scene
                .runtime
                .window_state
                .store()
                .expect("store")
                .shutdown(Duration::from_secs(2))
                .completed_before_deadline
        );
        let _ = std::fs::remove_dir_all(&state_root);
    }

    #[test]
    fn concurrent_probe_validation_and_session_switch_do_not_deadlock() {
        struct GatedRemoteRunner {
            entered_tx: std::sync::mpsc::Sender<()>,
            release_rx: Mutex<std::sync::mpsc::Receiver<()>>,
        }
        impl CommandRunner for GatedRemoteRunner {
            fn run(
                &self,
                _program: &OsStr,
                args: &[OsString],
                _cancellation: &CancellationToken,
                _timeout: Duration,
            ) -> std::io::Result<CommandOutput> {
                let _ = self.entered_tx.send(());
                let _ = self.release_rx.lock().unwrap().recv();
                Ok(framed_ssh_response(
                    args,
                    "77|555|1700000100|/dev/pts/4|$9|500|%3\n",
                ))
            }
        }

        let refresh = Arc::new(ManualRefreshRuntime::default());
        let workspace = crate::Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Mutex::new(release_rx);

        let done_session =
            discovered_session("review", 77, "$9", 500, b"77|$9|500|%3|done 300 gemini\n");
        install_remote_tmux_scene(
            &workspace,
            &done_session,
            Arc::new(GatedRemoteRunner {
                entered_tx,
                release_rx,
            }),
            session::AttachedTmuxClient::new(
                done_session.identity().clone(),
                TmuxClientIdentity::new(555, 1_700_000_100, "/dev/pts/4"),
            ),
        );
        workspace.set_window_focused(true);
        let probe_task = refresh
            .work
            .lock()
            .unwrap()
            .pop_front()
            .expect("probe task");
        let probe_thread = std::thread::spawn(probe_task);
        entered_rx.recv().expect("probe reached SSH runner");

        // Hold `remote_hosts` while calling `set_scene_state` (the exact lock
        // order of `publish_remote_worker`), and release the probe simultaneously.
        let remote_entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
        release_tx.send(()).expect("release probe");
        crate::scene::set_scene_state(&workspace.scene, WorkspaceContent::Shell);
        drop(remote_entries);

        probe_thread
            .join()
            .expect("probe finished without deadlock");
    }
}
