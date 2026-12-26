//! A Rex session owns one session-scoped control channel and one ordinary
//! client per tiled pane of its active window.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

use host::rex::{Direction, KillOutcome, Layout, Message, View, WindowView};
use serde_json::json;
use surface::{GridSize, PixelSize, SurfaceStore};

use crate::{
    CancellationToken, KillTarget, Ordering, Runtime, Scene, SessionKind, SessionSelection,
    TerminalWorker, Workspace, WorkspaceContent, WorkspaceError, WorkspaceEvent,
    begin_snapshot_write, bump_scene_revision, drop_matching_kill_confirmations,
    next_presentation_id, runtime, scene,
};

use host::rex::Channel;
mod focus;
mod inventory;
mod kill;
mod pane;
pub(crate) mod ssh;
pub(crate) use inventory::{Refresh, cancel, cancel_scene, refresh};
pub(crate) use kill::KillCoordinator;
pub(crate) use pane::prompt_connection_generation;
pub(crate) use ssh::Connections;
pub(crate) use ssh::session_refused;

pub const WINDOW_TAB_STRIP_HEIGHT: f32 = 30.0;
pub const PANE_HEADER_HEIGHT: f32 = 26.0;
pub const DIVIDER_WIDTH: f32 = 5.0;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RexWindowTab {
    pub id: String,
    pub title: String,
    pub raw_label: String,
    pub is_active: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RexRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone)]
pub struct RexPaneSnapshot {
    pub id: String,
    pub title: String,
    pub presentation_id: u64,
    pub surface: Arc<SurfaceStore>,
    pub rect: RexRect,
    pub focused: bool,
    pub connecting: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RexDivider {
    pub id: String,
    pub before: String,
    pub after: String,
    pub rect: RexRect,
    pub parent: RexRect,
    pub direction: Direction,
    pub ratio: f64,
}

#[derive(Clone)]
pub struct RexWindowSnapshot {
    pub selection: SessionSelection,
    pub session_id: String,
    pub title: String,
    pub raw_label: String,
    pub windows: Vec<RexWindowTab>,
    pub active_window_id: Option<String>,
    pub has_view: bool,
    pub read_only: bool,
    pub panes: Vec<RexPaneSnapshot>,
    pub dividers: Vec<RexDivider>,
    pub error: Option<String>,
}

#[derive(Clone)]
pub(crate) struct RemoteRexKillTarget {
    pub(crate) host_id: String,
    pub(crate) endpoint: String,
    pub(crate) session_id: String,
    pub(crate) session_title: String,
    pub(crate) connection_generation: u64,
    pub(crate) host: crate::RuntimeRemoteHost,
    pub(crate) snapshot: host::RemoteTmuxSnapshot,
}

enum RequestKind {
    Other,
    Close,
    FocusBlock { window_generation: u64 },
    FocusWindow,
}

struct Pane {
    id: u64,
    title: String,
    surface: Arc<SurfaceStore>,
    worker: Option<TerminalWorker>,
    slot: Option<Arc<ssh::Slot>>,
    pending: Option<pane::Pending>,
    queued: bool,
    generation: u64,
    rect: RexRect,
    accepted_size: Option<(GridSize, PixelSize)>,
    error: Option<String>,
}

struct Control {
    channel: Channel,
    connection: ssh::Connection,
}

pub(crate) struct Window {
    selection: SessionSelection,
    connection_generation: u64,
    snapshot: host::RemoteTmuxSnapshot,
    host: crate::RuntimeRemoteHost,
    helper: String,
    session_id: String,
    navigation: u64,
    cancellation: CancellationToken,
    control: Option<Control>,
    started: Instant,
    title: String,
    raw_label: String,
    detail: String,
    windows: Vec<RexWindowTab>,
    active_window_id: Option<String>,
    tab_generation: u64,
    has_view: bool,
    view: Option<WindowView>,
    last_session_view: Option<(View, BTreeMap<String, host::rex::PaneTitle>)>,
    revision: Option<u64>,
    panes: BTreeMap<String, Pane>,
    focused: Option<String>,
    requests: BTreeMap<u64, RequestKind>,
    requested_focus: focus::Focus,
    requested_tab: focus::Focus,
    next_request: u64,
    term: host::AttachTerm,
    error: Option<String>,
    ended: bool,
    geometry: (f32, f32, f32, f32),
    dividers: Vec<RexDivider>,
    resize_pending: bool,
}

fn lock(scene: &Scene) -> MutexGuard<'_, Option<Window>> {
    scene
        .rex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

// Callers hold the scene's navigation lock through the worker operation.
pub(crate) fn accepts_input(scene: &Scene, presentation: Option<u64>) -> bool {
    lock(scene).as_ref().is_none_or(|window| {
        window.focused_input_pane().is_some_and(|pane| {
            pane.error.is_none()
                && !pane.queued
                && pane.pending.is_none()
                && presentation.is_none_or(|id| id == pane.id)
        })
    })
}

fn error(message: impl Into<String>) -> WorkspaceError {
    WorkspaceError::new(message)
}

pub(crate) fn snapshot(scene: &Scene) -> Option<RexWindowSnapshot> {
    lock(scene).as_ref().map(|w| RexWindowSnapshot {
        selection: w.selection.clone(),
        session_id: w.session_id.clone(),
        title: w.title.clone(),
        raw_label: w.raw_label.clone(),
        windows: w.windows.clone(),
        active_window_id: w.active_window_id.clone(),
        has_view: w.has_view,
        read_only: false,
        error: w.error.clone(),
        panes: w
            .panes
            .iter()
            .map(|(id, p)| RexPaneSnapshot {
                id: id.clone(),
                title: p.title.clone(),
                presentation_id: p.id,
                surface: p.surface.clone(),
                rect: p.rect,
                focused: w.focused.as_ref() == Some(id),
                connecting: p.queued || p.pending.is_some(),
                error: p.error.clone(),
            })
            .collect(),
        dividers: w.dividers.clone(),
    })
}

pub(crate) fn preview_source(
    scene: &Scene,
    presentation_id: u64,
) -> Option<(String, String, crate::RuntimeRemoteHost, host::SshLease)> {
    let state = lock(scene);
    let w = state.as_ref()?;
    w.panes
        .values()
        .any(|pane| pane.id == presentation_id)
        .then(|| {
            (
                w.selection.host_id().to_owned(),
                w.selection.endpoint().to_owned(),
                w.host.clone(),
                w.snapshot.lease().clone(),
            )
        })
}

pub(crate) fn project_inventory(scene: &Scene, hosts: &mut [crate::HostItem]) {
    let state = lock(scene);
    let Some(w) = state.as_ref() else {
        return;
    };
    if scene
        .runtime
        .rex_kills
        .is_killed(w.selection.host_id(), &w.session_id)
    {
        return;
    }
    let Some(host) = hosts
        .iter_mut()
        .find(|h| h.id() == w.selection.host_id() && h.endpoint() == w.selection.endpoint())
    else {
        return;
    };
    let window_ids: Vec<String> = w.windows.iter().map(|tab| tab.id.clone()).collect();
    if let Some(row) = host
        .rex_sessions
        .iter_mut()
        .find(|row| row.id == w.session_id)
    {
        row.title.clone_from(&w.title);
        row.raw_label.clone_from(&w.raw_label);
        row.detail.clone_from(&w.detail);
        if w.has_view {
            row.window_ids = window_ids;
        }
    } else {
        host.rex_sessions.push(host::rex::Session {
            id: w.session_id.clone(),
            title: w.title.clone(),
            raw_label: w.raw_label.clone(),
            detail: w.detail.clone(),
            window_ids,
        });
    }
}

pub(crate) fn active_session_title(
    scene: &Scene,
    host_id: &str,
    endpoint: &str,
    session_id: &str,
) -> Option<String> {
    lock(scene)
        .as_ref()
        .filter(|w| {
            w.selection.host_id() == host_id
                && w.selection.endpoint() == endpoint
                && w.session_id == session_id
        })
        .map(|w| w.title.clone())
}

pub(crate) fn detach(scene: &Scene) {
    let previous = lock(scene).take();
    if let Some(window) = &previous {
        drop(take_active_worker(scene));
        runtime::clear_remote_attachment_registration(
            &scene.runtime,
            window.selection.host_id(),
            window.navigation,
        );
    }
    if previous.is_some() || pending_on_host(scene, None) {
        scene::restore_scene_inventory_state(scene);
    }
    drop(previous);
}

pub(crate) fn detach_session_everywhere(runtime: &Runtime, host_id: &str, session_id: &str) {
    for scene in runtime::live_scenes(runtime) {
        let Ok(_navigation) = scene::lock_live_navigation(&scene) else {
            continue;
        };
        let matches_open = lock(&scene)
            .as_ref()
            .is_some_and(|w| w.selection.host_id() == host_id && w.session_id == session_id);
        if matches_open {
            detach(&scene);
            bump_scene_revision(&scene);
        }
    }
}

fn remove_session_from_inventory(
    runtime: &Runtime,
    host_id: &str,
    connection_generation: u64,
    snapshot: &host::RemoteTmuxSnapshot,
    session_id: &str,
) {
    let _publication = runtime
        .remote_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let current = {
        let entries = runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.get(host_id).is_some_and(|entry| {
            entry.generation == connection_generation
                && crate::current_remote_context(entry).is_some_and(|context| {
                    context.snapshot.route_identity() == snapshot.route_identity()
                        && context.snapshot.lease_generation() == snapshot.lease_generation()
                })
        })
    };
    if !current {
        return;
    }
    let _write = begin_snapshot_write(runtime);
    let mut hosts = runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = hosts.iter_mut().find(|h| h.id() == host_id) {
        host.rex_sessions.retain(|s| s.id != session_id);
    }
    runtime.revision.fetch_add(1, Ordering::Release);
}

fn finalize_removed_session(
    workspace: &Workspace,
    target: &RemoteRexKillTarget,
    selection: &SessionSelection,
    confirmed_killed: bool,
) {
    workspace
        .scene
        .runtime
        .rex_kills
        .finish(&target.host_id, &target.session_id, confirmed_killed);
    drop_matching_kill_confirmations(
        &workspace.scene.runtime,
        |pending| {
            matches!(&pending.target, KillTarget::RemoteRex(other)
                if other.host_id == target.host_id && other.session_id == target.session_id)
        },
        |sel| sel == selection,
    );
    remove_session_from_inventory(
        &workspace.scene.runtime,
        &target.host_id,
        target.connection_generation,
        &target.snapshot,
        &target.session_id,
    );
    detach_session_everywhere(
        &workspace.scene.runtime,
        &target.host_id,
        &target.session_id,
    );
    refresh(&workspace.scene, &target.host_id);
}

pub(crate) fn run_confirmed_kill(workspace: &Workspace, target: &RemoteRexKillTarget) {
    enum KillAbort {
        SceneClosed,
        Error(WorkspaceError),
    }
    let precheck: Result<(), KillAbort> = (|| {
        let _publication = workspace
            .scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _navigation =
            scene::lock_live_navigation(&workspace.scene).map_err(|_| KillAbort::SceneClosed)?;
        runtime::recapture_remote_attachment_context(
            &workspace.scene.runtime,
            &target.host_id,
            target.connection_generation,
            &target.snapshot,
        )
        .map_err(KillAbort::Error)?;
        Ok(())
    })();
    if let Err(abort) = precheck {
        workspace
            .scene
            .runtime
            .rex_kills
            .finish(&target.host_id, &target.session_id, false);
        if let KillAbort::Error(err) = abort {
            refresh(&workspace.scene, &target.host_id);
            workspace.push_operation_error(err.to_string());
        }
        return;
    }

    let cancellation = CancellationToken::new();
    let result = target
        .host
        .kill_rex_session(&target.snapshot, &target.session_id, &cancellation)
        .map_err(|e| error(e.to_string()));

    let selection = SessionSelection::rex(&target.host_id, &target.endpoint, &target.session_id);
    match result {
        Ok(KillOutcome::Killed) => finalize_removed_session(workspace, target, &selection, true),
        Ok(KillOutcome::AlreadyGone) => {
            // Do NOT tombstone AlreadyGone: only confirmed kills are remembered.
            finalize_removed_session(workspace, target, &selection, false);
        }
        Ok(KillOutcome::Uncertain(detail)) => {
            workspace
                .scene
                .runtime
                .rex_kills
                .finish(&target.host_id, &target.session_id, false);
            refresh(&workspace.scene, &target.host_id);
            workspace.push_operation_error(format!(
                "Could not confirm whether Rex killed “{}”: {detail}",
                target.session_title
            ));
        }
        Err(err) => {
            workspace
                .scene
                .runtime
                .rex_kills
                .finish(&target.host_id, &target.session_id, false);
            refresh(&workspace.scene, &target.host_id);
            workspace.push_operation_error(err.to_string());
        }
    }
}

pub(crate) fn is_on_host(scene: &Scene, host_id: &str) -> bool {
    lock(scene)
        .as_ref()
        .is_some_and(|window| window.selection.host_id() == host_id)
        || pending_on_host(scene, Some(host_id))
}

fn pending_on_host(scene: &Scene, host: Option<&str>) -> bool {
    matches!(
        &*scene.state.read().unwrap_or_else(std::sync::PoisonError::into_inner),
        WorkspaceContent::Attaching { kind: SessionKind::Rex, host_id, .. }
            if host.is_none_or(|id| id == host_id)
    )
}

fn take_active_worker(scene: &Scene) -> Option<TerminalWorker> {
    scene::clear_pending_paste(scene);
    let worker = scene
        .worker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .invalidate();
    if let Some(worker) = &worker {
        let _ = worker.cancel_paste();
        scene::retire_clipboard_writes(scene, worker);
    }
    crate::clear_terminal_notice(scene);
    worker
}

/// The active event pump owns clipboard and lifecycle events for the focused
/// pane. Match the worker's surface so a focus change during event extraction
/// still retires the right client, even if that pane is now in the background.
pub(crate) fn pane_failed(
    scene: &Scene,
    surface: &Arc<SurfaceStore>,
    message: String,
    session_refused: bool,
) -> bool {
    if lock(scene).is_none() {
        return false;
    }
    let Ok(_navigation) = scene::lock_live_navigation(scene) else {
        return false;
    };
    let mut state = lock(scene);
    let Some(window) = state.as_mut() else {
        return false;
    };
    let Some((id, pane)) = window
        .panes
        .iter_mut()
        .find(|(_, pane)| Arc::ptr_eq(&pane.surface, surface))
    else {
        return false;
    };
    if window.focused.as_ref() == Some(id) {
        drop(take_active_worker(scene));
    }

    pane.fail(message, session_refused);
    bump_scene_revision(scene);
    true
}

#[allow(
    clippy::too_many_lines,
    reason = "Keep the fenced navigation and background handoff together."
)]
pub(crate) fn open(
    workspace: &Workspace,
    selection: &SessionSelection,
) -> Result<(), WorkspaceError> {
    let scene = &workspace.scene;
    let _publication = scene
        .runtime
        .remote_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _navigation = scene::lock_live_navigation(scene)?;
    if lock(scene).as_ref().is_some_and(|w| {
        &w.selection == selection
            && w.error.is_none()
            && runtime::recapture_remote_attachment_context(
                &scene.runtime,
                selection.host_id(),
                w.connection_generation,
                &w.snapshot,
            )
            .is_ok()
    }) {
        return Ok(());
    }
    runtime::require_host_session_actions(&scene.runtime, selection)?;
    let (generation, host, snapshot) = {
        let entries = scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = entries
            .get(selection.host_id())
            .ok_or_else(|| error("SSH host is no longer configured"))?;
        let context = crate::current_remote_context(entry)
            .ok_or_else(|| error("Connect this SSH host before opening Rex."))?;
        (
            entry.generation,
            context.host.clone(),
            context.snapshot.clone(),
        )
    };
    if snapshot.endpoint() != selection.endpoint() {
        return Err(error("SSH endpoint changed; choose the Rex session again."));
    }
    let (helper, session) = {
        let hosts = scene
            .runtime
            .hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let item = hosts
            .iter()
            .find(|h| h.id() == selection.host_id())
            .ok_or_else(|| error("SSH host is no longer configured"))?;
        if item.rex_diagnostic.is_some() {
            return Err(error("Refresh Rex inventory before opening this session."));
        }
        let helper = item
            .rex_helper
            .clone()
            .ok_or_else(|| error("Rex discovery is still loading."))?;
        let session = item
            .rex_sessions
            .iter()
            .find(|s| s.id == selection.session())
            .cloned()
            .ok_or_else(|| error("Rex session is no longer available."))?;
        (helper, session)
    };
    if scene
        .runtime
        .rex_kills
        .is_killed(selection.host_id(), &session.id)
    {
        return Err(error("Rex session is no longer available."));
    }
    let navigation = workspace.begin_navigation();
    workspace.settle_local_navigation_before_remote()?;
    workspace.retain_active_presentation()?;
    let previous = scene
        .remote_active
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(active) = previous {
        let worker = take_active_worker(scene);
        if let Some(worker) = worker
            && active.retainable
        {
            crate::insert_remote_retained_presentation(
                &scene.runtime,
                &scene.remote_retained,
                crate::RemoteRetainedPresentation { active, worker },
            );
        }
        scene::restore_scene_inventory_state(scene);
    }
    let cancellation = CancellationToken::new();
    runtime::register_remote_attachment(
        &scene.runtime,
        scene.id,
        selection.host_id(),
        generation,
        &snapshot,
        navigation,
        &cancellation,
    )?;
    scene::set_scene_state(
        scene,
        WorkspaceContent::Attaching {
            host_id: selection.host_id().to_owned(),
            endpoint: selection.endpoint().to_owned(),
            session: session.title.clone(),
            kind: SessionKind::Rex,
        },
    );
    let registered_host = selection.host_id().to_owned();
    let task_scene = Arc::clone(scene);
    let selection = selection.clone();
    let task = move || {
        let result: Result<bool, WorkspaceError> = (|| {
            // Keep the learned limits alive across releases of refused slots.
            let pool = task_scene
                .runtime
                .rex_connections
                .pool(snapshot.route_identity());
            let (term, control) = loop {
                let connection = pool.acquire(
                    &task_scene,
                    &host,
                    &snapshot,
                    selection.host_id(),
                    navigation,
                    &cancellation,
                )?;
                let started = (|| {
                    let term = host.probe_term_on_lease(&connection.lease, &cancellation)?;
                    let plan = host.rex_control_plan(&connection.lease, &helper, &session.id)?;
                    let channel = Channel::start(&plan, &cancellation)?;
                    Ok::<_, host::RemoteTmuxError>((term, channel))
                })();
                match started {
                    Ok((term, channel)) => {
                        break (
                            term,
                            Control {
                                channel,
                                connection,
                            },
                        );
                    }
                    Err(e) if e.session_refused() && !cancellation.is_cancelled() => {
                        connection.slot.refused();
                    }
                    Err(e) => return Err(error(e.to_string())),
                }
            };
            let _publication = task_scene
                .runtime
                .remote_publication
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _navigation = scene::lock_live_navigation(&task_scene)?;
            if !scene::remote_attachment_is_current(
                &task_scene,
                selection.host_id(),
                navigation,
                &cancellation,
            ) {
                return Ok(false);
            }
            if task_scene
                .runtime
                .rex_kills
                .is_killed(selection.host_id(), &session.id)
            {
                return Ok(false);
            }
            runtime::recapture_remote_attachment_context(
                &task_scene.runtime,
                selection.host_id(),
                generation,
                &snapshot,
            )?;
            *lock(&task_scene) = Some(Window {
                selection: selection.clone(),
                connection_generation: generation,
                snapshot,
                host,
                helper,
                session_id: session.id,
                title: session.title,
                raw_label: session.raw_label,
                detail: session.detail,
                windows: Vec::new(),
                active_window_id: None,
                tab_generation: 0,
                has_view: false,
                navigation,
                cancellation: cancellation.clone(),
                control: Some(control),
                started: Instant::now(),
                view: None,
                last_session_view: None,
                revision: None,
                panes: BTreeMap::new(),
                focused: None,
                requests: BTreeMap::new(),
                requested_focus: focus::Focus::default(),
                requested_tab: focus::Focus::default(),
                next_request: 1,
                term,
                error: None,
                ended: false,
                geometry: (800.0, 600.0, 8.0, 18.0),
                dividers: Vec::new(),
                resize_pending: false,
            });
            bump_scene_revision(&task_scene);
            Ok(true)
        })();
        if !matches!(result, Ok(true))
            && let Ok(_navigation) = scene::lock_live_navigation(&task_scene)
        {
            runtime::clear_remote_attachment_registration(
                &task_scene.runtime,
                selection.host_id(),
                navigation,
            );
            if task_scene.navigation_generation.load(Ordering::Acquire) == navigation
                && pending_on_host(&task_scene, Some(selection.host_id()))
            {
                scene::restore_scene_inventory_state(&task_scene);
                if let Err(e) = result
                    && !cancellation.is_cancelled()
                {
                    scene::push_lossless_event(&task_scene, WorkspaceEvent::Error(e.to_string()));
                }
            }
        }
    };
    scene
        .runtime
        .refresh_runtime
        .spawn("ghosthub-rex-window", Box::new(task))
        .map_err(|e| {
            runtime::clear_remote_attachment_registration(
                &scene.runtime,
                &registered_host,
                navigation,
            );
            scene::restore_scene_inventory_state(scene);
            error(format!("Cannot open Rex: {e}"))
        })
}

#[allow(
    clippy::too_many_lines,
    reason = "Control messages and pane exits settle under the same publication fence."
)]
pub(crate) fn tick(scene: &Arc<Scene>) {
    let _publication = scene
        .runtime
        .remote_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Ok(_navigation) = scene::lock_live_navigation(scene) else {
        return;
    };
    let mut state = lock(scene);
    let Some(window) = state.as_mut() else {
        return;
    };
    if window.error.is_some() {
        return;
    }
    let result: Result<(), WorkspaceError> = (|| {
        if window.cancellation.is_cancelled() {
            return Err(error("The Rex connection changed."));
        }
        runtime::recapture_remote_attachment_context(
            &scene.runtime,
            window.selection.host_id(),
            window.connection_generation,
            &window.snapshot,
        )?;
        if !window.has_view && window.started.elapsed() > Duration::from_secs(20) {
            return Err(error(
                "Rex did not send a session layout. Try reconnecting.",
            ));
        }
        let control = window
            .control
            .as_ref()
            .ok_or_else(|| error("The Rex connection closed."))?;
        control
            .connection
            .lease
            .ensure_live()
            .map_err(|e| error(e.to_string()))?;
        for _ in 0..8 {
            let Some(message) = window.control.as_ref().and_then(|c| c.channel.next()) else {
                break;
            };
            match message.map_err(error)? {
                Message::View { view, terminals } => {
                    window.apply_session_view(scene, &view, &terminals)?;
                }
                Message::Reply {
                    id,
                    result,
                    error: reply_error,
                } => {
                    let revision = result.and_then(|r| r.revision);
                    match window.requests.remove(&id) {
                        Some(RequestKind::FocusBlock { window_generation })
                            if window_generation == window.tab_generation =>
                        {
                            window.requested_focus.reply(
                                id,
                                revision,
                                reply_error.is_some(),
                                window.revision,
                            );
                            if window.requested_focus.requested().is_none()
                                && let Some(block_id) = window
                                    .view
                                    .as_ref()
                                    .and_then(|v| v.focused_block_id.as_ref())
                                    .filter(|block_id| window.pane_visible(block_id))
                                    .cloned()
                            {
                                window.focus(scene, &block_id)?;
                            }
                        }
                        Some(RequestKind::FocusWindow) => {
                            window.handle_focus_window_reply(
                                scene,
                                id,
                                revision,
                                reply_error.is_some(),
                            )?;
                        }
                        Some(RequestKind::Close) => {
                            // The program can exit before Rex receives the close.
                            if reply_error.as_ref().is_some_and(|e| e.code == "not_found") {
                                continue;
                            }
                        }
                        Some(RequestKind::FocusBlock { .. } | RequestKind::Other) | None => {}
                    }
                    if let Some(e) = reply_error {
                        scene::push_lossless_event(scene, WorkspaceEvent::Error(e.message));
                    }
                }
                Message::Ended => {
                    window.ended = true;
                    return Ok(());
                }
            }
        }
        let mut changed = window.poll_pane_launch(scene)?;
        for (id, pane) in &mut window.panes {
            let mut stopped = None;
            let mut refused = false;
            if let Some(worker) = &pane.worker {
                for _ in 0..8 {
                    match worker.try_event() {
                        Ok(Some(terminal::TerminalEvent::ConfirmPaste(id))) => {
                            let _ = worker.resolve_paste(id, false);
                        }
                        Ok(Some(
                            terminal::TerminalEvent::ClipboardRead(_)
                            | terminal::TerminalEvent::ClipboardWrite { .. },
                        )) => {}
                        Ok(Some(terminal::TerminalEvent::Exited { code, output_tail })) => {
                            refused = session_refused(code, &output_tail);
                            stopped = Some(if code == 0 {
                                "Program ended.".to_owned()
                            } else {
                                "Attachment closed.".to_owned()
                            });
                            break;
                        }
                        Ok(Some(terminal::TerminalEvent::Error(e))) => {
                            stopped = Some(e);
                            break;
                        }
                        Ok(None) => break,
                        Err(e) => {
                            stopped = Some(e.to_string());
                            break;
                        }
                    }
                }
            } else if window.focused.as_ref() == Some(id)
                && pane.error.is_none()
                && !pane.queued
                && pane.pending.is_none()
                && scene
                    .worker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .active()
                    .is_none()
            {
                stopped = Some("Attachment closed.".to_owned());
            }
            if let Some(message) = stopped {
                pane.fail(message, refused);
                changed = true;
            }
            let generation = pane.surface.load().generation();
            changed |= pane.generation != generation;
            pane.generation = generation;
        }
        if window.resize_pending {
            window.resize_panes(scene)?;
        }
        if changed {
            if let Some(id) = window.focused.clone() {
                window.focus(scene, &id)?;
            }
            bump_scene_revision(scene);
        }
        Ok(())
    })();
    if window.ended {
        drop(take_active_worker(scene));
        runtime::clear_remote_attachment_registration(
            &scene.runtime,
            window.selection.host_id(),
            window.navigation,
        );
        state.take();
        scene::restore_scene_inventory_state(scene);
    } else if let Err(e) = result {
        window.error = Some(e.to_string());
        window.control.take();
        drop(take_active_worker(scene));
        for pane in window.panes.values_mut() {
            pane.worker.take();
            pane.slot.take();

            pane.pending.take();
            pane.queued = false;
        }
        runtime::clear_remote_attachment_registration(
            &scene.runtime,
            window.selection.host_id(),
            window.navigation,
        );
        bump_scene_revision(scene);
    }
}

impl Window {
    fn pane_visible(&self, id: &str) -> bool {
        self.panes
            .get(id)
            .is_some_and(|pane| pane.rect.width > 0.0 && pane.rect.height > 0.0)
    }

    fn block_for_presentation(&self, presentation: u64) -> Result<String, WorkspaceError> {
        self.panes
            .iter()
            .find(|(_, pane)| pane.id == presentation)
            .map(|(id, _)| id.clone())
            .ok_or_else(|| error("The Rex pane closed."))
    }

    /// Whether the newest view no longer holds this block in any window.
    fn pane_ended(&self, block_id: &str) -> bool {
        let Some((view, _)) = &self.last_session_view else {
            return false;
        };
        !view
            .windows
            .iter()
            .flat_map(|window| &window.layers)
            .filter_map(|layer| layer.layout.as_ref())
            .any(|layout| layout.panes().contains(&block_id))
    }

    fn focused_input_pane(&self) -> Option<&Pane> {
        let id = self.focused.as_deref()?;
        if self.error.is_some()
            || !self.pane_visible(id)
            || self
                .requested_focus
                .requested()
                .is_some_and(|target| !self.pane_visible(target))
        {
            return None;
        }
        self.panes.get(id)
    }

    fn apply_session_view(
        &mut self,
        scene: &Scene,
        view: &View,
        terminals: &BTreeMap<String, host::rex::PaneTitle>,
    ) -> Result<(), WorkspaceError> {
        if view.session_id != self.session_id {
            return Err(error(
                "The Rex control channel changed sessions. Choose it again.",
            ));
        }
        if self
            .revision
            .is_some_and(|revision| view.revision < revision)
        {
            return Ok(());
        }
        self.has_view = true;
        self.revision = Some(view.revision);
        self.last_session_view = Some((view.clone(), terminals.clone()));
        view.label
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .clone_into(&mut self.raw_label);
        self.title = host::rex::session_title(&self.raw_label, &view.session_id);
        self.detail = host::rex::window_count_detail(view.windows.len());

        let window_ids: BTreeSet<String> =
            view.windows.iter().map(|w| w.window_id.clone()).collect();
        self.requested_tab.view(view.revision, &window_ids);

        let next_active_window = self
            .requested_tab
            .requested()
            .and_then(|id| view.windows.iter().find(|w| w.window_id == id))
            .or_else(|| {
                view.active_window_id
                    .as_deref()
                    .and_then(|id| view.windows.iter().find(|w| w.window_id == id))
            })
            .or_else(|| view.windows.first())
            .cloned();
        let next_active_id = next_active_window.as_ref().map(|w| w.window_id.clone());

        self.windows = view
            .windows
            .iter()
            .map(|w| {
                let focused_pane = w
                    .focused_block_id
                    .as_ref()
                    .and_then(|id| terminals.get(id))
                    .map_or("", |t| t.name.as_str());
                let raw_label = w
                    .label
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned();
                let title = host::rex::window_title(&raw_label, focused_pane);
                RexWindowTab {
                    id: w.window_id.clone(),
                    title,
                    raw_label,
                    is_active: next_active_id.as_deref() == Some(w.window_id.as_str()),
                }
            })
            .collect();

        let window_changed = next_active_id != self.active_window_id;
        if window_changed {
            self.tab_generation += 1;
            self.requested_focus = focus::Focus::default();
            drop(take_active_worker(scene));
            self.focused = None;
            self.panes.clear();
            self.dividers.clear();
        }
        self.active_window_id = next_active_id;
        self.view = next_active_window;

        if self.view.as_ref().and_then(WindowView::layout).is_none() {
            if !window_changed && (!self.panes.is_empty() || self.focused.is_some()) {
                drop(take_active_worker(scene));
                self.focused = None;
                self.panes.clear();
                self.dividers.clear();
            }
            scene::set_scene_state(
                scene,
                WorkspaceContent::Attaching {
                    host_id: self.selection.host_id().to_owned(),
                    endpoint: self.selection.endpoint().to_owned(),
                    session: self.title.clone(),
                    kind: SessionKind::Rex,
                },
            );
            bump_scene_revision(scene);
            return Ok(());
        }

        self.apply_view(scene, terminals)
    }

    fn handle_focus_window_reply(
        &mut self,
        scene: &Scene,
        id: u64,
        revision: Option<u64>,
        failed: bool,
    ) -> Result<(), WorkspaceError> {
        let was_pending = self.requested_tab.requested().is_some();
        self.requested_tab
            .reply(id, revision, failed, self.revision);
        if was_pending
            && self.requested_tab.requested().is_none()
            && let Some((view, terminals)) = self.last_session_view.clone()
        {
            let server_active_id = view
                .active_window_id
                .as_deref()
                .and_then(|target| view.windows.iter().find(|w| w.window_id == target))
                .or_else(|| view.windows.first())
                .map(|w| w.window_id.as_str());
            if server_active_id != self.active_window_id.as_deref() {
                self.apply_session_view(scene, &view, &terminals)?;
            }
        }
        Ok(())
    }

    fn apply_view(
        &mut self,
        scene: &Scene,
        titles: &BTreeMap<String, host::rex::PaneTitle>,
    ) -> Result<(), WorkspaceError> {
        let view = self
            .view
            .as_ref()
            .ok_or_else(|| error("Rex layout unavailable"))?;
        let ids: BTreeSet<_> = view
            .layout()
            .map(Layout::panes)
            .unwrap_or_default()
            .into_iter()
            .map(str::to_owned)
            .collect();
        if self.focused.as_ref().is_some_and(|id| !ids.contains(id)) {
            drop(take_active_worker(scene));
            self.focused = None;
        }
        self.panes.retain(|id, _| ids.contains(id));
        for id in &ids {
            self.panes
                .entry(id.clone())
                .or_insert_with(|| Pane::new(scene));
            if let Some(title) = titles.get(id) {
                self.panes
                    .get_mut(id)
                    .unwrap()
                    .title
                    .clone_from(&title.name);
            }
        }
        self.requested_focus.view(self.revision.unwrap_or(0), &ids);
        self.resize(scene)?;
        let selected = self
            .requested_focus
            .requested()
            .filter(|id| self.pane_visible(id))
            .map(str::to_owned)
            .or_else(|| {
                self.view
                    .as_ref()?
                    .focused_block_id
                    .clone()
                    .filter(|id| self.pane_visible(id))
            })
            .or_else(|| self.focused.clone().filter(|id| self.pane_visible(id)))
            .or_else(|| ids.iter().find(|id| self.pane_visible(id)).cloned());
        if let Some(id) = selected {
            self.focus(scene, &id)?;
        }
        // The live control channel keeps this scene's attachment reservation.
        // A tmux inventory retry must not replace its SSH connection.
        bump_scene_revision(scene);
        Ok(())
    }

    fn focus(&mut self, scene: &Scene, id: &str) -> Result<(), WorkspaceError> {
        if !self.panes.contains_key(id) {
            return Err(error("The Rex pane closed."));
        }
        if self.focused.as_deref() != Some(id) {
            scene::clear_pending_paste(scene);
            let mut workers = scene
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let previous = workers.invalidate();
            if let Some(worker) = &previous {
                // Revoke pending confirmations and any unsafe paste still in the input queue.
                let _ = worker.cancel_paste();
                scene::retire_clipboard_writes(scene, worker);
            }
            if let Some(pane) = self.focused.as_ref().and_then(|id| self.panes.get_mut(id)) {
                pane.worker = previous;
            }
            let pane = self.panes.get_mut(id).unwrap();
            if let Some(worker) = pane.worker.take() {
                crate::reconcile_worker_terminal_settings(&scene.runtime, &worker);
                worker.set_clipboard_writes_enabled(true);
                workers.publish(worker);
            }
            self.focused = Some(id.to_owned());
        }
        let pane = &self.panes[id];
        scene::set_scene_state(
            scene,
            WorkspaceContent::Terminal {
                host_id: self.selection.host_id().to_owned(),
                endpoint: self.selection.endpoint().to_owned(),
                session: self.title.clone(),
                kind: SessionKind::Rex,
                presentation_id: pane.id,
                surface: pane.surface.clone(),
            },
        );
        Ok(())
    }

    fn request_focus(&mut self, scene: &Scene, target: &str) -> Result<(), WorkspaceError> {
        let generation = self.tab_generation;
        let id = self.request(
            "session.focus_block",
            &json!({"block_id": target}),
            RequestKind::FocusBlock {
                window_generation: generation,
            },
        )?;
        self.requested_focus.request(id, target.to_owned());
        if self.pane_visible(target) {
            self.focus(scene, target)?;
        } else {
            scene::cancel_pending_paste(scene);
        }
        bump_scene_revision(scene);
        Ok(())
    }

    fn request(
        &mut self,
        method: &str,
        params: &serde_json::Value,
        kind: RequestKind,
    ) -> Result<u64, WorkspaceError> {
        if self.error.is_some() {
            return Err(error("Reconnect this Rex session before making changes."));
        }
        if self.requests.len() >= 64 {
            return Err(error("Rex is still handling earlier requests."));
        }
        let id = self.next_request;
        self.control
            .as_ref()
            .ok_or_else(|| error("The Rex connection closed."))?
            .channel
            .send(id, method, params)
            .map_err(error)?;
        self.next_request += 1;
        self.requests.insert(id, kind);
        Ok(id)
    }

    fn resize(&mut self, scene: &Scene) -> Result<(), WorkspaceError> {
        self.dividers.clear();
        let (width, height, _, _) = self.geometry;
        let mut rects = BTreeMap::new();
        if let Some(view) = &self.view {
            let rect = RexRect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            };
            if let Some(id) = view
                .zoomed_block_id
                .as_ref()
                .filter(|id| self.panes.contains_key(*id))
            {
                rects.insert(id.clone(), rect);
            } else if let Some(layout) = view.layout() {
                layout_rects(layout, rect, &mut rects, &mut self.dividers);
            }
        }
        for (id, pane) in &mut self.panes {
            pane.rect = rects.get(id).copied().unwrap_or_default();
        }
        self.resize_panes(scene)?;
        Ok(())
    }

    // Layout is visible immediately. A busy terminal can apply its new
    // grid later, and one pane's queue must never block its neighbors.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn resize_panes(&mut self, scene: &Scene) -> Result<(), WorkspaceError> {
        self.resize_pending = false;
        let (_, _, cell, line) = self.geometry;
        for (id, pane) in &mut self.panes {
            let rect = pane.rect;
            if rect.width <= 0.0 || rect.height <= 0.0 || pane.error.is_some() {
                continue;
            }
            let pixel_width = rect.width.max(1.0).min(f32::from(u16::MAX)) as u16;
            let pixel_height = (rect.height - PANE_HEADER_HEIGHT)
                .max(1.0)
                .min(f32::from(u16::MAX)) as u16;
            let grid = GridSize::new(
                (rect.width / cell).floor().max(1.0) as usize,
                ((rect.height - PANE_HEADER_HEIGHT) / line).floor().max(1.0) as usize,
            )
            .map_err(|e| error(e.to_string()))?;
            let pixels = PixelSize::new(pixel_width, pixel_height);
            if pane.accepted_size == Some((grid, pixels)) {
                continue;
            }
            let focused = self.focused.as_ref() == Some(id);
            let result = {
                let active = scene
                    .worker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let worker = if focused {
                    active.active()
                } else {
                    pane.worker.as_ref()
                };
                worker.map(|worker| {
                    worker.resize_with_metadata(grid, next_presentation_id(&scene.runtime), pixels)
                })
            };
            match result {
                Some(Ok(())) => pane.accepted_size = Some((grid, pixels)),
                // An exited worker may still have its exact exit status and
                // SSH diagnostic waiting for the pump. Let that path retire it.
                Some(Err(_)) => self.resize_pending = true,
                None => {}
            }
        }
        Ok(())
    }
}

#[allow(clippy::cast_possible_truncation)]
pub fn layout_rects(
    layout: &Layout,
    rect: RexRect,
    panes: &mut BTreeMap<String, RexRect>,
    dividers: &mut Vec<RexDivider>,
) {
    match layout {
        Layout::Pane { block_id } => {
            panes.insert(block_id.clone(), rect);
        }
        Layout::Split { split } => {
            let mut first = rect;
            let mut second = rect;
            let mut divider = rect;
            match split.direction {
                Direction::Horizontal => {
                    let available = (rect.width - DIVIDER_WIDTH).max(0.0);
                    first.width = available * split.ratio as f32;
                    second.x += first.width + DIVIDER_WIDTH;
                    second.width = available - first.width;
                    divider.x += first.width;
                    divider.width = DIVIDER_WIDTH;
                }
                Direction::Vertical => {
                    let available = (rect.height - DIVIDER_WIDTH).max(0.0);
                    first.height = available * split.ratio as f32;
                    second.y += first.height + DIVIDER_WIDTH;
                    second.height = available - first.height;
                    divider.y += first.height;
                    divider.height = DIVIDER_WIDTH;
                }
            }
            dividers.push(RexDivider {
                id: split.split_id.clone(),
                before: edge_pane(&split.before, split.direction, true).to_owned(),
                after: edge_pane(&split.after, split.direction, false).to_owned(),
                rect: divider,
                parent: rect,
                direction: split.direction,
                ratio: split.ratio,
            });
            layout_rects(&split.before, first, panes, dividers);
            layout_rects(&split.after, second, panes, dividers);
        }
    }
}

fn edge_pane(layout: &Layout, direction: Direction, trailing: bool) -> &str {
    match layout {
        Layout::Pane { block_id } => block_id,
        Layout::Split { split } => {
            let child = if direction == split.direction && trailing {
                &split.after
            } else {
                &split.before
            };
            edge_pane(child, direction, trailing)
        }
    }
}

impl Workspace {
    /// Move within the shown Rex window, independently of Rex's active window.
    ///
    /// # Errors
    /// Returns a closed-window, stale-connection, or request failure.
    pub fn move_rex_focus(&self, cycle: i8, dx: i8, dy: i8) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return crate::herdr_tab::move_focus(&self.scene, cycle, dx, dy);
        }
        self.with_rex(|w, scene| {
            let Some(layout) = w.view.as_ref().and_then(WindowView::layout) else {
                return Ok(());
            };
            let ids = layout.panes();
            let Some(current) = w.focused.as_deref() else {
                return Ok(());
            };
            let target = if cycle != 0 {
                let index = ids.iter().position(|id| *id == current).unwrap_or(0);
                ids[(index
                    + if cycle > 0 {
                        1
                    } else {
                        ids.len().saturating_sub(1)
                    })
                    % ids.len()]
                .to_owned()
            } else {
                let mut rects = BTreeMap::new();
                layout_rects(
                    layout,
                    RexRect {
                        x: 0.0,
                        y: 0.0,
                        width: w.geometry.0,
                        height: w.geometry.1,
                    },
                    &mut rects,
                    &mut Vec::new(),
                );
                let Some(origin) = rects.get(current) else {
                    return Ok(());
                };
                let candidate = rects
                    .iter()
                    .filter_map(|(id, r)| {
                        let distance = match (dx, dy) {
                            (-1, _) => origin.x - r.x - r.width,
                            (1, _) => r.x - origin.x - origin.width,
                            (_, -1) => origin.y - r.y - r.height,
                            _ => r.y - origin.y - origin.height,
                        };
                        let overlap = if dx != 0 {
                            (origin.y + origin.height).min(r.y + r.height) - origin.y.max(r.y)
                        } else {
                            (origin.x + origin.width).min(r.x + r.width) - origin.x.max(r.x)
                        };
                        (id != current && distance >= 0.0 && overlap > 0.0)
                            .then_some((id, (distance, overlap)))
                    })
                    .min_by(|a, b| {
                        a.1.0
                            .total_cmp(&b.1.0)
                            .then_with(|| b.1.1.total_cmp(&a.1.1))
                    });
                let Some((id, _)) = candidate else {
                    return Ok(());
                };
                id.clone()
            };
            w.request_focus(scene, &target)
        })
    }
    /// Reattach to this existing block without creating a program.
    ///
    /// # Errors
    /// Rejects a stale pane or SSH connection, or returns a client startup error.
    pub fn reconnect_rex_pane(&self, presentation: u64) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return crate::herdr_tab::reconnect_pane(&self.scene, presentation);
        }
        self.with_rex(|w, scene| {
            if w.error.is_some() {
                return Err(error("Reconnect the Rex window first."));
            }
            let pane = w
                .panes
                .values_mut()
                .find(|pane| pane.id == presentation)
                .ok_or_else(|| error("The Rex pane closed."))?;
            if pane.error.take().is_some() {
                pane.queued = true;
            }
            bump_scene_revision(scene);
            Ok(())
        })
    }

    /// # Errors
    /// Rejects a closed pane or a changed SSH connection.
    pub fn focus_rex_pane(&self, presentation: u64) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return crate::herdr_tab::focus_pane(&self.scene, presentation);
        }
        self.with_rex(|w, scene| {
            let id = w
                .block_for_presentation(presentation)
                .map_err(|_| WorkspaceError::stale_input("The Rex pane changed."))?;
            if !w.pane_visible(&id) {
                return Err(WorkspaceError::stale_input("The Rex pane is hidden."));
            }
            if w.focused.as_ref() == Some(&id) {
                return Ok(());
            }
            w.request_focus(scene, &id)
        })
    }

    /// # Errors
    /// Rejects a closed window or a changed SSH connection.
    pub fn split_rex_pane(&self, presentation: u64, down: bool) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return Err(crate::herdr_tab::read_only_error());
        }
        self.with_rex(|w, _| {
            let id = w.block_for_presentation(presentation)?;
            w.request(
                "session.new_split",
                &json!({"anchor_id":id,"direction":if down {"vertical"} else {"horizontal"},
                "side":"after","focus":true,"layout":{"block":{"flavor":"com.superlogical.terminal.shell"}}}),
                RequestKind::Other,
            )?;
            Ok(())
        })
    }

    /// # Errors
    /// Rejects a closed pane or a changed SSH connection.
    pub fn zoom_rex_pane(&self, presentation: u64) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return crate::herdr_tab::zoom_pane(&self.scene, presentation);
        }
        self.with_rex(|w, _| {
            let id = w.block_for_presentation(presentation)?;
            w.request(
                "session.zoom_block",
                &json!({"block_id":id}),
                RequestKind::Other,
            )?;
            Ok(())
        })
    }

    /// Ends the chosen pane's program after UI confirmation of this exact presentation.
    /// Succeeds without a request when the open session no longer holds `block_id`.
    ///
    /// # Errors
    /// Rejects a hidden or replaced pane whose program is still running, or a changed SSH connection.
    pub fn close_rex_pane(&self, presentation: u64, block_id: &str) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return Err(crate::herdr_tab::read_only_error());
        }
        self.with_rex(|w, _| {
            if w.pane_ended(block_id) {
                return Ok(());
            }
            let id = w.block_for_presentation(presentation)?;
            w.request("block.close", &json!({"block_id":id}), RequestKind::Close)?;
            Ok(())
        })
    }

    /// # Errors
    /// Rejects an obsolete divider or a changed SSH connection.
    pub fn resize_rex_split(&self, id: &str, ratio: f64) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return Err(crate::herdr_tab::read_only_error());
        }
        self.with_rex(|w, _| {
            if !ratio.is_finite() || !(0.05..=0.95).contains(&ratio) || !w.dividers.iter().any(|d| d.id == id) {
                return Err(error("The Rex divider changed."));
            }
            let divider = w.dividers.iter().find(|d| d.id == id).ok_or_else(|| error("The Rex divider changed."))?;
            w.request(
                "session.resize_pane",
                &json!({"before_block_id":divider.before,"after_block_id":divider.after,
                "direction":if divider.direction == Direction::Horizontal {"horizontal"} else {"vertical"}, "ratio":ratio}),
                RequestKind::Other,
            )?;
            Ok(())
        })
    }

    /// Focus one window tab in the currently open Rex session.
    ///
    /// # Errors
    /// Rejects an unknown window ID, closed session, or changed SSH connection.
    pub fn focus_rex_window(&self, window_id: &str) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return Err(crate::herdr_tab::read_only_error());
        }
        self.with_rex(|w, _| {
            if !host::rex::valid_id(window_id, "window")
                || !w.windows.iter().any(|tab| tab.id == window_id)
            {
                return Err(error("That Rex window is no longer open."));
            }
            if w.active_window_id.as_deref() == Some(window_id)
                && w.requested_tab.requested().is_none()
            {
                return Ok(());
            }
            let id = w.request(
                "session.focus_window",
                &json!({"window_id": window_id}),
                RequestKind::FocusWindow,
            )?;
            w.requested_tab.request(id, window_id.to_owned());
            Ok(())
        })
    }

    /// Cycle to the next (`delta > 0`) or previous (`delta < 0`) Rex window tab.
    ///
    /// # Errors
    /// Rejects a closed session or changed SSH connection.
    pub fn cycle_rex_window(&self, delta: i8) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return Err(crate::herdr_tab::read_only_error());
        }
        self.with_rex(|w, _| {
            if w.windows.len() <= 1 {
                return Ok(());
            }
            w.requested_tab = focus::Focus::default();
            let method = if delta >= 0 {
                "session.focus_next_window"
            } else {
                "session.focus_previous_window"
            };
            w.request(method, &json!({"wrap": true}), RequestKind::Other)?;
            Ok(())
        })
    }

    /// Open a shell in a new window inside the currently open Rex session.
    /// Works for both populated and windowless Rex sessions.
    ///
    /// # Errors
    /// Rejects a session without a view, closed session, or changed SSH connection.
    pub fn new_rex_window(&self) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return Err(crate::herdr_tab::read_only_error());
        }
        self.with_rex(|w, _| {
            if !w.has_view {
                return Err(error("Rex session is still loading."));
            }
            w.request(
                "session.new_window",
                &json!({
                    "focus": true,
                    "layout": {"block": {"flavor": "com.superlogical.terminal.shell"}}
                }),
                RequestKind::Other,
            )?;
            Ok(())
        })
    }

    /// Rename one window in the currently open Rex session.
    ///
    /// # Errors
    /// Rejects invalid labels, unknown window IDs, or changed SSH connections.
    pub fn rename_rex_window(&self, window_id: &str, label: &str) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return Err(crate::herdr_tab::read_only_error());
        }
        let label = validate_rex_label(label)?;
        self.with_rex(|w, _| {
            if !host::rex::valid_id(window_id, "window")
                || !w.windows.iter().any(|tab| tab.id == window_id)
            {
                return Err(error("That Rex window is no longer open."));
            }
            w.request(
                "session.set_window_label",
                &json!({"window_id": window_id, "label": label}),
                RequestKind::Other,
            )?;
            Ok(())
        })
    }

    /// Close one window in the currently open Rex session after UI confirmation.
    /// Succeeds without a request when the session no longer lists that window.
    ///
    /// # Errors
    /// Rejects changed SSH connections.
    pub fn close_rex_window(&self, window_id: &str) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return Err(crate::herdr_tab::read_only_error());
        }
        self.with_rex(|w, _| {
            if !w.windows.iter().any(|tab| tab.id == window_id) {
                return Ok(());
            }
            w.request(
                "session.close_window",
                &json!({"window_id": window_id}),
                RequestKind::Close,
            )?;
            Ok(())
        })
    }

    /// Rename a Rex session from the sidebar or active view. Uses the open
    /// control channel when this scene is already attached to that session, or
    /// runs `kwt rex rename --json SESSION_ID -- LABEL` in the background.
    ///
    /// # Errors
    /// Rejects invalid labels, disconnected hosts, or missing Rex sessions.
    pub fn rename_rex_session(
        &self,
        selection: &SessionSelection,
        label: &str,
    ) -> Result<(), WorkspaceError> {
        let label = validate_rex_label(label)?;
        if selection.kind() != SessionKind::Rex
            || !host::rex::valid_id(selection.session(), "session")
        {
            return Err(error("Invalid Rex session selection."));
        }
        let background = {
            let _publication = self
                .scene
                .runtime
                .remote_publication
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _navigation = scene::lock_live_navigation(&self.scene)?;
            runtime::require_host_session_actions(&self.scene.runtime, selection)?;
            let (generation, host, snapshot) = {
                let entries = self
                    .scene
                    .runtime
                    .remote_hosts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let entry = entries
                    .get(selection.host_id())
                    .ok_or_else(|| error("SSH host is no longer configured"))?;
                let context = crate::current_remote_context(entry)
                    .ok_or_else(|| error("Connect this SSH host before renaming Rex sessions."))?;
                (
                    entry.generation,
                    context.host.clone(),
                    context.snapshot.clone(),
                )
            };
            if snapshot.endpoint() != selection.endpoint() {
                return Err(error("SSH endpoint changed; refresh and try again."));
            }
            if self
                .scene
                .runtime
                .rex_kills
                .is_killed(selection.host_id(), selection.session())
            {
                return Err(error("Rex session is no longer available."));
            }
            if let Some(w) = lock(&self.scene).as_mut()
                && w.selection == *selection
                && w.error.is_none()
                && w.connection_generation == generation
                && w.snapshot.route_identity() == snapshot.route_identity()
                && w.snapshot.lease_generation() == snapshot.lease_generation()
            {
                w.request(
                    "session.set_label",
                    &json!({"label": label}),
                    RequestKind::Other,
                )?;
                None
            } else {
                Some(reserve_background_session_rename(
                    &self.scene,
                    selection,
                    generation,
                    host,
                    snapshot,
                    label,
                )?)
            }
        };
        let Some(rename) = background else {
            // Guards are released before calling refresh(), which takes remote_publication.
            refresh(&self.scene, selection.host_id());
            return Ok(());
        };
        let operation_id = rename.operation_id;
        let workspace = self.clone();
        let task = move || {
            run_background_session_rename(&workspace, &rename);
        };
        if let Err(e) = self
            .scene
            .runtime
            .refresh_runtime
            .spawn("ghosthub-rex-rename", Box::new(task))
        {
            crate::session_rename::finish(&self.scene.runtime, operation_id);
            return Err(error(format!("Cannot rename Rex session: {e}")));
        }
        Ok(())
    }

    /// Resize every visible pane to its own libghostty grid.
    ///
    /// # Errors
    /// Returns a terminal resize failure.
    pub fn resize_rex_window(
        &self,
        width: f32,
        height: f32,
        cell: f32,
        line: f32,
    ) -> Result<(), WorkspaceError> {
        if crate::herdr_tab::is_open(&self.scene) {
            return crate::herdr_tab::resize_window(&self.scene, width, height, cell, line);
        }
        let _navigation = scene::lock_live_navigation(&self.scene)?;
        if ![width, height, cell, line]
            .into_iter()
            .all(|n| n.is_finite() && n > 0.0)
        {
            return Err(error("Invalid terminal dimensions."));
        }
        if let Some(w) = lock(&self.scene).as_mut() {
            let geometry = (width, height, cell, line);
            if w.geometry != geometry {
                w.geometry = geometry;
                w.resize(&self.scene)?;
                bump_scene_revision(&self.scene);
            }
        }
        Ok(())
    }

    fn with_rex<T>(
        &self,
        body: impl FnOnce(&mut Window, &Scene) -> Result<T, WorkspaceError>,
    ) -> Result<T, WorkspaceError> {
        let _publication = self
            .scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _navigation = scene::lock_live_navigation(&self.scene)?;
        let mut state = lock(&self.scene);
        let w = state
            .as_mut()
            .ok_or_else(|| error("No Rex session is open."))?;
        runtime::recapture_remote_attachment_context(
            &self.scene.runtime,
            w.selection.host_id(),
            w.connection_generation,
            &w.snapshot,
        )?;
        body(w, &self.scene)
    }
}

struct BackgroundSessionRename {
    operation_id: u64,
    cancellation: CancellationToken,
    host: crate::RuntimeRemoteHost,
    snapshot: host::RemoteTmuxSnapshot,
    generation: u64,
    host_id: String,
    session_id: String,
    label: String,
}

fn reserve_background_session_rename(
    scene: &Scene,
    selection: &SessionSelection,
    generation: u64,
    host: crate::RuntimeRemoteHost,
    snapshot: host::RemoteTmuxSnapshot,
    label: String,
) -> Result<BackgroundSessionRename, WorkspaceError> {
    let operation_id = crate::next_operation_id(&scene.runtime);
    let cancellation = CancellationToken::new();
    {
        let mut entries = scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = entries
            .get_mut(selection.host_id())
            .ok_or_else(|| error("SSH host is no longer configured"))?;
        entry.renames.push(crate::session_rename::Reservation {
            scene: scene.id,
            id: operation_id,
            cancellation: cancellation.clone(),
        });
    }
    Ok(BackgroundSessionRename {
        operation_id,
        cancellation,
        host,
        snapshot,
        generation,
        host_id: selection.host_id().to_owned(),
        session_id: selection.session().to_owned(),
        label,
    })
}

enum RenameAbort {
    Silent,
    Error(WorkspaceError),
}

fn precheck_background_session_rename(
    workspace: &Workspace,
    task: &BackgroundSessionRename,
) -> Result<(), RenameAbort> {
    let _publication = workspace
        .scene
        .runtime
        .remote_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _navigation =
        scene::lock_live_navigation(&workspace.scene).map_err(|_| RenameAbort::Silent)?;
    if task.cancellation.is_cancelled() {
        return Err(RenameAbort::Silent);
    }
    runtime::recapture_remote_attachment_context(
        &workspace.scene.runtime,
        &task.host_id,
        task.generation,
        &task.snapshot,
    )
    .map_err(RenameAbort::Error)?;
    if workspace
        .scene
        .runtime
        .rex_kills
        .is_killed(&task.host_id, &task.session_id)
    {
        return Err(RenameAbort::Error(error(
            "Rex session is no longer available.",
        )));
    }
    Ok(())
}

fn run_background_session_rename(workspace: &Workspace, task: &BackgroundSessionRename) {
    struct FinishGuard<'a> {
        runtime: &'a Runtime,
        operation_id: u64,
    }
    impl Drop for FinishGuard<'_> {
        fn drop(&mut self) {
            crate::session_rename::finish(self.runtime, self.operation_id);
        }
    }

    let _finish = FinishGuard {
        runtime: &workspace.scene.runtime,
        operation_id: task.operation_id,
    };
    if let Err(abort) = precheck_background_session_rename(workspace, task) {
        if let RenameAbort::Error(err) = abort {
            refresh(&workspace.scene, &task.host_id);
            workspace.push_operation_error(err.to_string());
        }
        return;
    }

    match task.host.rename_rex_session(
        &task.snapshot,
        &task.session_id,
        &task.label,
        &task.cancellation,
    ) {
        Ok(effective_label) => {
            {
                let _publication = workspace
                    .scene
                    .runtime
                    .remote_publication
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let current = !task.cancellation.is_cancelled()
                    && runtime::recapture_remote_attachment_context(
                        &workspace.scene.runtime,
                        &task.host_id,
                        task.generation,
                        &task.snapshot,
                    )
                    .is_ok();
                if current {
                    let _write = begin_snapshot_write(&workspace.scene.runtime);
                    let mut hosts = workspace
                        .scene
                        .runtime
                        .hosts
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(item) = hosts.iter_mut().find(|h| h.id() == task.host_id)
                        && let Some(row) = item
                            .rex_sessions
                            .iter_mut()
                            .find(|s| s.id == task.session_id)
                    {
                        effective_label.trim().clone_into(&mut row.raw_label);
                        row.title = host::rex::session_title(&row.raw_label, &row.id);
                    }
                    workspace
                        .scene
                        .runtime
                        .revision
                        .fetch_add(1, Ordering::Release);
                }
            }
            if !task.cancellation.is_cancelled() {
                refresh(&workspace.scene, &task.host_id);
            }
        }
        Err(err) => {
            if !task.cancellation.is_cancelled() {
                refresh(&workspace.scene, &task.host_id);
                workspace.push_operation_error(err.to_string());
            }
        }
    }
}

fn validate_rex_label(label: &str) -> Result<String, WorkspaceError> {
    let trimmed = label.trim();
    if trimmed.chars().any(char::is_control) {
        return Err(error("Rex labels cannot contain control characters."));
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::remote_kill_refresh_fixture;

    fn test_window_for(
        host_id: &str,
        host: crate::RuntimeRemoteHost,
        snapshot: host::RemoteTmuxSnapshot,
        connection_generation: u64,
    ) -> Window {
        Window {
            selection: SessionSelection::rex(host_id, snapshot.endpoint(), "session:studio"),
            connection_generation,
            snapshot,
            host,
            helper: "/helper/kwt".to_owned(),
            session_id: "session:studio".to_owned(),
            navigation: 1,
            cancellation: CancellationToken::new(),
            control: None,
            started: Instant::now(),
            title: "Studio".to_owned(),
            raw_label: "Studio".to_owned(),
            detail: "2 windows".to_owned(),
            windows: Vec::new(),
            active_window_id: None,
            tab_generation: 0,
            has_view: false,
            view: None,
            last_session_view: None,
            revision: None,
            panes: BTreeMap::new(),
            focused: None,
            requests: BTreeMap::new(),
            requested_focus: focus::Focus::default(),
            requested_tab: focus::Focus::default(),
            next_request: 1,
            term: host::AttachTerm::Xterm256Color,
            error: None,
            ended: false,
            geometry: (800.0, 600.0, 8.0, 18.0),
            dividers: Vec::new(),
            resize_pending: false,
        }
    }

    fn test_window(_workspace: &Workspace, request: &crate::RemoteTmuxAttachRequest) -> Window {
        test_window_for(
            &request.host_id,
            request.host.clone(),
            request.snapshot.clone(),
            request.connection_generation,
        )
    }

    fn spawn_isolated_worker() -> TerminalWorker {
        #[cfg(unix)]
        let (program, args) = ("/bin/sh", vec!["-c", "sleep 30"]);
        #[cfg(windows)]
        let (program, args) = ("cmd.exe", vec!["/d", "/q", "/k", "prompt", "rex$G"]);
        let plan = session::AttachPlan::attach_only(
            program,
            args.into_iter().map(std::ffi::OsString::from).collect(),
            "rex-test",
            session::SessionIdentity::new(1, "$1", 1),
        );
        TerminalWorker::attach(&plan, GridSize::new(40, 8).expect("valid grid"))
            .expect("attach isolated test worker")
    }

    fn two_window_view(revision: u64, active_window_id: &str) -> View {
        serde_json::from_value(json!({
            "revision": revision,
            "label": "Studio",
            "session_id": "session:studio",
            "active_window_id": active_window_id,
            "windows": [
                {
                    "window_id": "window:one",
                    "label": "Work",
                    "focused_block_id": "block:a",
                    "zoomed_block_id": null,
                    "layers": [{"kind": "tiled", "layout": {"block_id": "block:a"}}]
                },
                {
                    "window_id": "window:two",
                    "label": "Window 0123abcd",
                    "focused_block_id": "block:b",
                    "zoomed_block_id": null,
                    "layers": [{"kind": "tiled", "layout": {"block_id": "block:b"}}]
                }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn switching_windows_drops_leaving_panes_and_handles_windowless_session() {
        let (workspace, request) = remote_kill_refresh_fixture();
        let mut w = test_window(&workspace, &request);
        let terminals = BTreeMap::from([
            (
                "block:a".to_owned(),
                host::rex::PaneTitle {
                    name: "Editor".to_owned(),
                },
            ),
            (
                "block:b".to_owned(),
                host::rex::PaneTitle {
                    name: "Logs".to_owned(),
                },
            ),
        ]);
        w.apply_session_view(
            &workspace.scene,
            &two_window_view(1, "window:one"),
            &terminals,
        )
        .unwrap();
        assert!(w.has_view);
        assert_eq!(w.active_window_id.as_deref(), Some("window:one"));
        assert_eq!(w.windows.len(), 2);
        assert_eq!(w.windows[0].title, "Work");
        assert!(w.windows[0].is_active);
        assert_eq!(w.windows[1].title, "Logs");
        assert!(!w.windows[1].is_active);
        assert!(w.panes.contains_key("block:a"));
        assert!(!w.panes.contains_key("block:b"));
        assert_eq!(w.tab_generation, 1);

        // Publish a real running focused terminal client for window:one.
        workspace
            .scene
            .worker
            .lock()
            .unwrap()
            .publish(spawn_isolated_worker());
        assert!(workspace.scene.worker.lock().unwrap().active().is_some());

        // Switching active window bumps generation, drops the running focused
        // terminal client and leaving panes, and attaches the new window's panes.
        w.apply_session_view(
            &workspace.scene,
            &two_window_view(2, "window:two"),
            &terminals,
        )
        .unwrap();
        assert_eq!(w.active_window_id.as_deref(), Some("window:two"));
        assert_eq!(w.tab_generation, 2);
        assert!(!w.panes.contains_key("block:a"));
        assert!(w.panes.contains_key("block:b"));
        assert!(
            workspace.scene.worker.lock().unwrap().active().is_none(),
            "switching Rex windows must release the leaving focused worker"
        );

        // Publish a real running focused terminal client for window:two before closing it.
        workspace
            .scene
            .worker
            .lock()
            .unwrap()
            .publish(spawn_isolated_worker());
        assert!(workspace.scene.worker.lock().unwrap().active().is_some());

        // Closing the last window releases the focused client and leaves the
        // session open in its windowless empty state.
        let view_empty: View = serde_json::from_str(
            r#"{"revision": 3, "label": "Studio", "session_id": "session:studio"}"#,
        )
        .unwrap();
        w.apply_session_view(&workspace.scene, &view_empty, &BTreeMap::new())
            .unwrap();
        assert!(!w.ended);
        assert!(w.has_view);
        assert!(w.windows.is_empty());
        assert!(w.panes.is_empty());
        assert_eq!(w.active_window_id, None);
        assert_eq!(w.detail, "0 windows");
        assert!(
            workspace.scene.worker.lock().unwrap().active().is_none(),
            "closing the last Rex window must release the focused worker"
        );
    }

    #[derive(Default)]
    struct RecordedCommands {
        total: std::sync::atomic::AtomicUsize,
        rex_renames: std::sync::Mutex<Vec<String>>,
    }

    struct CountingRunner(Arc<RecordedCommands>);

    impl host::CommandRunner for CountingRunner {
        fn run(
            &self,
            _program: &std::ffi::OsStr,
            args: &[std::ffi::OsString],
            _cancellation: &CancellationToken,
            _timeout: Duration,
        ) -> std::io::Result<host::CommandOutput> {
            self.0.total.fetch_add(1, Ordering::AcqRel);
            let command = args.last().and_then(|arg| arg.to_str()).unwrap_or_default();
            let Some(marker) = command
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .find(|word| word.starts_with("GHOSTHUB_KWT_") && word.contains("_BEGIN_"))
            else {
                return Ok(host::CommandOutput {
                    status: 0,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            };
            let end = marker.replace("_BEGIN_", "_END_");
            let stdout: &[u8] = if marker.starts_with("GHOSTHUB_KWT_TARGET_") {
                b"Linux\nx86_64\n/home/fixture\n"
            } else if marker.starts_with("GHOSTHUB_KWT_READY_") {
                b""
            } else if marker.starts_with("GHOSTHUB_KWT_COMMAND_")
                && command.contains("'rex'")
                && command.contains("'rename'")
            {
                self.0.rex_renames.lock().unwrap().push(command.to_owned());
                br#"{"label":"Valid Rename"}"#
            } else {
                b""
            };
            Ok(host::CommandOutput {
                status: 0,
                stdout: [
                    format!("{marker}\n").as_bytes(),
                    stdout,
                    format!("{end}_STATUS_0\n{end}\n").as_bytes(),
                ]
                .concat(),
                stderr: format!("{marker}\n{end}\n").into_bytes(),
            })
        }

        fn run_with_input(
            &self,
            program: &std::ffi::OsStr,
            args: &[std::ffi::OsString],
            _input: &[u8],
            cancellation: &CancellationToken,
            timeout: Duration,
        ) -> std::io::Result<host::CommandOutput> {
            self.run(program, args, cancellation, timeout)
        }
    }

    #[test]
    fn closed_scene_aborts_confirmed_rex_kill_and_releases_reservation() {
        let (workspace, request) = remote_kill_refresh_fixture();
        // A second scene keeps the host connected after the initiating scene closes.
        let survivor = workspace.open_scene();
        let (commands, counting_host, live_snapshot) =
            install_counting_live_host(&workspace, &request.host_id);
        {
            let mut hosts = workspace.scene.runtime.hosts.write().unwrap();
            let host = hosts
                .iter_mut()
                .find(|h| h.id() == request.host_id)
                .unwrap();
            host.rex_sessions = vec![host::rex::Session {
                id: "session:studio".to_owned(),
                title: "Studio".to_owned(),
                raw_label: "Studio".to_owned(),
                detail: "1 window".to_owned(),
                window_ids: vec!["window:one".to_owned()],
            }];
        }
        assert!(
            workspace
                .scene
                .runtime
                .rex_kills
                .begin(&request.host_id, "session:studio")
        );
        let target = RemoteRexKillTarget {
            host_id: request.host_id.clone(),
            endpoint: live_snapshot.endpoint().to_owned(),
            session_id: "session:studio".to_owned(),
            session_title: "Studio".to_owned(),
            connection_generation: request.connection_generation,
            host: counting_host,
            snapshot: live_snapshot,
        };

        workspace.close();
        run_confirmed_kill(&workspace, &target);

        assert_eq!(
            commands.total.load(Ordering::Acquire),
            0,
            "closing the initiating scene must prevent dispatching remote kill commands"
        );
        assert!(
            !survivor
                .scene
                .runtime
                .rex_kills
                .is_in_flight(&request.host_id, "session:studio")
        );
        assert!(
            !survivor
                .scene
                .runtime
                .rex_kills
                .is_killed(&request.host_id, "session:studio")
        );
        let snapshot = survivor.snapshot();
        let host = snapshot
            .hosts()
            .iter()
            .find(|h| h.id() == request.host_id)
            .unwrap();
        assert_eq!(host.rex_sessions().len(), 1);
        assert_eq!(host.rex_sessions()[0].id, "session:studio");
        survivor.close();
    }

    #[cfg(unix)]
    fn attach_fake_rex_control(workspace: &Workspace, script: &str) -> SessionSelection {
        let (host, snapshot, generation) = {
            let entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
            let entry = entries.get("ssh:studio").unwrap();
            let context = entry.context.as_ref().unwrap();
            (
                context.host.clone(),
                context.snapshot.clone(),
                entry.generation,
            )
        };
        let plan = session::RexPlan::attach_only(
            "/bin/sh",
            ["-c", script]
                .into_iter()
                .map(std::ffi::OsString::from)
                .collect(),
        );
        let channel = Channel::start(&plan, &CancellationToken::new()).expect("start fake control");
        let connection = workspace
            .scene
            .runtime
            .rex_connections
            .pool(snapshot.route_identity())
            .test_connection(host::SshLease::test_live_fixture(
                snapshot.route_identity(),
                snapshot.lease_generation(),
            ));
        let mut w = test_window_for("ssh:studio", host, snapshot, generation);
        w.detail = "1 window".to_owned();
        w.control = Some(Control {
            channel,
            connection,
        });
        let selection = w.selection.clone();
        *lock(&workspace.scene) = Some(w);
        selection
    }

    #[cfg(unix)]
    #[test]
    fn closing_missing_rex_pane_only_silences_the_close_reply() {
        let (workspace, _) = remote_kill_refresh_fixture();
        let script = r#"
printf '\nGHOSTHUB_REX_CONTROL\n'
IFS= read -r line || exit 1
IFS= read -r line || exit 1
IFS= read -r line || exit 1
printf '{"type":"reply","id":1,"error":{"code":"not_found","message":"block not found: block:a"}}\n'
printf '{"type":"reply","id":2,"error":{"code":"not_found","message":"zoom failed"}}\n'
printf '{"type":"reply","id":3,"error":{"code":"permission_denied","message":"close denied"}}\n'
printf '{"type":"reply","id":4,"error":{"code":"not_found","message":"window window:one not found"}}\n'
printf '{"type":"reply","id":5,"error":{"code":"permission_denied","message":"window close denied"}}\n'
cat >/dev/null
"#;
        attach_fake_rex_control(&workspace, script);
        let mut pane = Pane::new(&workspace.scene);
        pane.queued = false;
        let id = pane.id;
        lock(&workspace.scene)
            .as_mut()
            .unwrap()
            .panes
            .insert("block:a".into(), pane);
        workspace.close_rex_pane(id, "block:a").unwrap();
        workspace.zoom_rex_pane(id).unwrap();
        workspace.close_rex_pane(id, "block:a").unwrap();
        {
            let mut state = lock(&workspace.scene);
            let window = state.as_mut().unwrap();
            window.windows.push(RexWindowTab {
                id: "window:one".into(),
                title: "Work".into(),
                raw_label: "Work".into(),
                is_active: true,
            });
        }
        workspace.close_rex_window("window:one").unwrap();
        workspace.close_rex_window("window:one").unwrap();

        crate::tests::settle("Rex replies", || {
            tick(&workspace.scene);
            lock(&workspace.scene).as_ref().unwrap().requests.is_empty()
        });
        let errors: Vec<_> = workspace
            .drain_events()
            .0
            .into_iter()
            .filter_map(|event| match event {
                WorkspaceEvent::Error(message) => Some(message),
                _ => None,
            })
            .collect();
        assert_eq!(
            errors,
            ["zoom failed", "close denied", "window close denied"]
        );
        workspace.close();
    }

    #[cfg(unix)]
    #[test]
    fn confirming_a_close_after_its_target_ended_is_silent() {
        let (workspace, _) = remote_kill_refresh_fixture();
        attach_fake_rex_control(
            &workspace,
            "printf '\\nGHOSTHUB_REX_CONTROL\\n'\ncat >/dev/null\n",
        );
        let show = |view: &View| {
            lock(&workspace.scene)
                .as_mut()
                .unwrap()
                .apply_session_view(&workspace.scene, view, &BTreeMap::new())
                .unwrap();
        };
        show(&two_window_view(1, "window:one"));
        // The confirmation holds a number that attaching has since replaced.
        let pane = {
            let mut state = lock(&workspace.scene);
            let shown = state.as_mut().unwrap().panes.get_mut("block:a").unwrap();
            std::mem::replace(
                &mut shown.id,
                next_presentation_id(&workspace.scene.runtime),
            )
        };

        // Another client switched windows, so the program is still running.
        show(&two_window_view(2, "window:two"));
        assert!(workspace.close_rex_pane(pane, "block:a").is_err());

        let mut ended = two_window_view(3, "window:two");
        ended.windows.remove(0);
        show(&ended);
        workspace.close_rex_pane(pane, "block:a").unwrap();
        workspace.close_rex_window("window:one").unwrap();
        assert!(lock(&workspace.scene).as_ref().unwrap().requests.is_empty());
        workspace.close();
    }

    #[cfg(unix)]
    #[test]
    fn rename_attached_rex_session_does_not_deadlock_and_publishes_new_label() {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let bundle = host::KwtBundle::new("a".repeat(40), "b".repeat(64), vec![1_u8])
            .expect("valid test kwt bundle");
        let workspace = crate::tests::remote_cadence_workspace(
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            Arc::clone(&refresh),
            vec![(host::RemoteKwtTarget::LinuxAmd64, bundle)],
        );
        let script = r#"
printf '\nGHOSTHUB_REX_CONTROL\n'
IFS= read -r line || exit 1
printf '{"type":"reply","id":1,"result":{"revision":2}}\n'
printf '{"type":"view","view":{"revision":2,"label":"Renamed Studio","session_id":"session:studio","windows":[]},"terminals":{}}\n'
cat >/dev/null
"#;
        let selection = attach_fake_rex_control(&workspace, script);

        // With non-empty remote_kwt_bundles, refresh() locks remote_publication.
        // rename_rex_session must release its guards before calling refresh().
        workspace
            .rename_rex_session(&selection, "Renamed Studio")
            .expect("rename attached Rex session without deadlocking");
        assert!(
            workspace
                .scene
                .runtime
                .remote_hosts
                .lock()
                .unwrap()
                .get("ssh:studio")
                .unwrap()
                .rex_refresh
                .is_some(),
            "attached rename must queue a Rex inventory refresh"
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while workspace
            .snapshot()
            .rex_window()
            .is_none_or(|w| w.title != "Renamed Studio")
        {
            assert!(
                Instant::now() < deadline,
                "updated Rex session label was not published"
            );
            tick(&workspace.scene);
            std::thread::sleep(Duration::from_millis(10));
        }
        let snapshot = workspace.snapshot();
        assert_eq!(snapshot.rex_window().unwrap().title, "Renamed Studio");
        assert_eq!(snapshot.rex_window().unwrap().raw_label, "Renamed Studio");
        let host = snapshot
            .hosts()
            .iter()
            .find(|h| h.id() == "ssh:studio")
            .unwrap();
        assert!(
            host.rex_sessions()
                .iter()
                .any(|s| s.id == "session:studio" && s.title == "Renamed Studio")
        );
        workspace.close();
    }

    #[test]
    fn detach_session_everywhere_closes_matching_scenes_across_runtime() {
        let (workspace, request) = remote_kill_refresh_fixture();
        let other_scene = workspace.open_scene();
        *lock(&workspace.scene) = Some(test_window(&workspace, &request));
        *lock(&other_scene.scene) = Some(test_window(&other_scene, &request));

        assert!(workspace.snapshot().rex_window().is_some());
        assert!(other_scene.snapshot().rex_window().is_some());

        detach_session_everywhere(&workspace.scene.runtime, &request.host_id, "session:studio");

        assert!(workspace.snapshot().rex_window().is_none());
        assert!(other_scene.snapshot().rex_window().is_none());
    }

    fn install_counting_live_host(
        workspace: &Workspace,
        host_id: &str,
    ) -> (
        Arc<RecordedCommands>,
        crate::RuntimeRemoteHost,
        host::RemoteTmuxSnapshot,
    ) {
        let commands = Arc::new(RecordedCommands::default());
        let bundle = host::KwtBundle::new("a".repeat(40), "b".repeat(64), vec![1_u8])
            .expect("valid test kwt bundle");
        let mut entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
        let entry = entries.get_mut(host_id).unwrap();
        let old = entry.context.as_ref().unwrap();
        let live_snapshot =
            old.snapshot
                .clone()
                .with_test_lease(host::SshLease::test_live_fixture(
                    old.snapshot.route_identity(),
                    old.snapshot.lease_generation(),
                ));
        let controller = host::KwtSshExecutable::from_absolute(
            std::env::current_exe().expect("test executable path"),
        )
        .expect("absolute controller path");
        let ssh = host::SshExecutable::system().expect("system SSH");
        let runner: crate::SharedCommandRunner = Arc::new(CountingRunner(Arc::clone(&commands)));
        let host = host::RemoteTmuxHost::new(
            entry
                .config
                .clone()
                .with_kwt_bundles(vec![(host::RemoteKwtTarget::LinuxAmd64, bundle)]),
            &controller,
            &ssh,
            &std::env::temp_dir().join("ghosthub-test-ssh-kwt"),
            runner,
        );
        entry.native_host = Some(host.clone());
        entry.context = Some(crate::RemoteHostContext {
            generation: entry.generation,
            host: host.clone(),
            snapshot: live_snapshot.clone(),
        });
        (commands, host, live_snapshot)
    }

    #[test]
    fn queued_unopened_rex_rename_cancels_on_scene_close_host_removal_and_spawn_failure() {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let workspace = crate::tests::remote_cadence_workspace(
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            Arc::clone(&refresh),
            Vec::new(),
        );
        let survivor = workspace.open_scene();
        let (commands, _, _) = install_counting_live_host(&workspace, "ssh:studio");
        let selection = SessionSelection::rex("ssh:studio", "studio.example", "session:studio");

        // 1. Spawn failure cleans up its reservation.
        refresh.fail_next_work(|| {});
        assert!(workspace.rename_rex_session(&selection, "Blocked").is_err());
        assert!(
            workspace.scene.runtime.remote_hosts.lock().unwrap()["ssh:studio"]
                .renames
                .is_empty(),
            "spawn failure must release the rename reservation"
        );

        // 2. Closing the initiating scene cancels the queued rename before dispatch.
        workspace
            .rename_rex_session(&selection, "After Close")
            .expect("queue rename");
        assert_eq!(
            workspace.scene.runtime.remote_hosts.lock().unwrap()["ssh:studio"]
                .renames
                .len(),
            1
        );
        workspace.close();
        assert!(
            survivor.scene.runtime.remote_hosts.lock().unwrap()["ssh:studio"]
                .renames
                .is_empty(),
            "closing the initiating scene must cancel and drop its rename reservation"
        );
        refresh.run_next_work();
        assert_eq!(
            commands.total.load(Ordering::Acquire),
            0,
            "closed scene must not dispatch queued Rex rename commands"
        );

        // 3. Removing the host cancels the queued rename before dispatch.
        survivor
            .rename_rex_session(&selection, "After Remove")
            .expect("queue rename on survivor");
        let navigation = scene::lock_live_navigation(&survivor.scene).expect("live survivor");
        let _ = survivor.remove_ssh_host_runtime(&navigation, "ssh:studio", None);
        drop(navigation);
        refresh.run_next_work();
        assert_eq!(
            commands.total.load(Ordering::Acquire),
            0,
            "removed host must not dispatch queued Rex rename commands"
        );
        survivor.close();
    }

    #[test]
    fn queued_unopened_rex_rename_dispatches_and_updates_inventory_after_navigation() {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let workspace = crate::tests::remote_cadence_workspace(
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            Arc::clone(&refresh),
            Vec::new(),
        );
        let (commands, _, _) = install_counting_live_host(&workspace, "ssh:studio");
        workspace.scene.runtime.hosts.write().unwrap()[0].rex_sessions = vec![host::rex::Session {
            id: "session:studio".to_owned(),
            title: "Studio".to_owned(),
            raw_label: "Studio".to_owned(),
            detail: "1 window".to_owned(),
            window_ids: vec!["window:one".to_owned()],
        }];
        let selection = SessionSelection::rex("ssh:studio", "studio.example", "session:studio");
        workspace
            .rename_rex_session(&selection, "Valid Rename")
            .expect("queue valid rename");
        let _ = workspace.begin_navigation();
        assert_eq!(
            workspace.scene.runtime.remote_hosts.lock().unwrap()["ssh:studio"]
                .renames
                .len(),
            1,
            "ordinary navigation must not cancel a submitted Rex rename"
        );
        refresh.run_next_work();
        let renames = commands.rex_renames.lock().unwrap();
        assert_eq!(
            renames.len(),
            1,
            "valid live Rex rename must dispatch the rex rename command after navigation"
        );
        assert!(
            renames[0].contains("'session:studio'") && renames[0].contains("'Valid Rename'"),
            "unexpected rename command: {}",
            renames[0]
        );
        drop(renames);
        let snapshot = workspace.snapshot();
        let host = snapshot
            .hosts()
            .iter()
            .find(|h| h.id() == "ssh:studio")
            .unwrap();
        assert_eq!(host.rex_sessions()[0].title, "Valid Rename");
        assert_eq!(host.rex_sessions()[0].raw_label, "Valid Rename");
        assert!(
            workspace.scene.runtime.remote_hosts.lock().unwrap()["ssh:studio"]
                .renames
                .is_empty(),
            "completed Rex rename must release its reservation"
        );
        workspace.close();
    }

    fn three_window_view(revision: u64, active_window_id: &str) -> View {
        serde_json::from_value(json!({
            "revision": revision,
            "label": "Studio",
            "session_id": "session:studio",
            "active_window_id": active_window_id,
            "windows": [
                {
                    "window_id": "window:a",
                    "label": "Alpha",
                    "focused_block_id": "block:a",
                    "zoomed_block_id": null,
                    "layers": [{"kind": "tiled", "layout": {"block_id": "block:a"}}]
                },
                {
                    "window_id": "window:b",
                    "label": "Beta",
                    "focused_block_id": "block:b",
                    "zoomed_block_id": null,
                    "layers": [{"kind": "tiled", "layout": {"block_id": "block:b"}}]
                },
                {
                    "window_id": "window:c",
                    "label": "Gamma",
                    "focused_block_id": "block:c",
                    "zoomed_block_id": null,
                    "layers": [{"kind": "tiled", "layout": {"block_id": "block:c"}}]
                }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn settling_focus_window_reply_applies_latest_view_and_ignores_stale_replies() {
        let (workspace, request) = remote_kill_refresh_fixture();
        let mut w = test_window(&workspace, &request);
        let terminals = BTreeMap::from([
            (
                "block:a".to_owned(),
                host::rex::PaneTitle {
                    name: "Alpha".to_owned(),
                },
            ),
            (
                "block:b".to_owned(),
                host::rex::PaneTitle {
                    name: "Beta".to_owned(),
                },
            ),
            (
                "block:c".to_owned(),
                host::rex::PaneTitle {
                    name: "Gamma".to_owned(),
                },
            ),
        ]);
        w.apply_session_view(
            &workspace.scene,
            &three_window_view(1, "window:a"),
            &terminals,
        )
        .unwrap();
        assert_eq!(w.active_window_id.as_deref(), Some("window:a"));

        // User switches to B (id 1), then rev 2 (B) and rev 3 (C from another client)
        // both arrive before reply 1.
        w.requested_tab.request(1, "window:b".to_owned());
        w.apply_session_view(
            &workspace.scene,
            &three_window_view(2, "window:b"),
            &terminals,
        )
        .unwrap();
        assert_eq!(w.active_window_id.as_deref(), Some("window:b"));
        workspace
            .scene
            .worker
            .lock()
            .unwrap()
            .publish(spawn_isolated_worker());
        assert!(workspace.scene.worker.lock().unwrap().active().is_some());

        w.apply_session_view(
            &workspace.scene,
            &three_window_view(3, "window:c"),
            &terminals,
        )
        .unwrap();
        assert_eq!(w.active_window_id.as_deref(), Some("window:b"));
        let generation_on_b = w.tab_generation;

        // Settling reply 1 (revision 2 <= view revision 3) must immediately apply
        // window C and close departing pane clients from B.
        w.handle_focus_window_reply(&workspace.scene, 1, Some(2), false)
            .unwrap();
        assert_eq!(w.requested_tab.requested(), None);
        assert_eq!(w.active_window_id.as_deref(), Some("window:c"));
        assert!(w.tab_generation > generation_on_b);
        assert!(!w.panes.contains_key("block:b"));
        assert!(w.panes.contains_key("block:c"));
        assert!(
            w.windows
                .iter()
                .find(|tab| tab.id == "window:c")
                .unwrap()
                .is_active
        );
        assert!(
            workspace.scene.worker.lock().unwrap().active().is_none(),
            "settling to window C must close the departing worker from window B"
        );

        // Stale reply for an earlier tab request must be ignored without reverting
        // the newer pending tab request.
        w.requested_tab.request(2, "window:b".to_owned());
        w.requested_tab.request(3, "window:a".to_owned());
        w.handle_focus_window_reply(&workspace.scene, 2, Some(3), false)
            .unwrap();
        assert_eq!(w.requested_tab.requested(), Some("window:a"));
        assert_eq!(w.active_window_id.as_deref(), Some("window:c"));
    }

    #[test]
    fn nested_layout_keeps_real_divider_neighbors_and_separate_grids() {
        let layout: Layout = serde_json::from_str(r#"{"split":{"split_id":"split:outer","direction":"horizontal","ratio":0.5,
            "before":{"split":{"split_id":"split:left","direction":"vertical","ratio":0.5,"before":{"block_id":"block:a"},"after":{"block_id":"block:b"}}},
            "after":{"block_id":"block:c"}}}"#).unwrap();
        let mut panes = BTreeMap::new();
        let mut dividers = Vec::new();
        layout_rects(
            &layout,
            RexRect {
                x: 0.0,
                y: 0.0,
                width: 1005.0,
                height: 600.0,
            },
            &mut panes,
            &mut dividers,
        );
        assert_eq!(
            panes["block:a"],
            RexRect {
                x: 0.0,
                y: 0.0,
                width: 500.0,
                height: 297.5
            }
        );
        assert_eq!(
            panes["block:b"],
            RexRect {
                x: 0.0,
                y: 302.5,
                width: 500.0,
                height: 297.5
            }
        );
        assert_eq!(
            panes["block:c"],
            RexRect {
                x: 505.0,
                y: 0.0,
                width: 500.0,
                height: 600.0
            }
        );
        assert_eq!(
            (&*dividers[0].before, &*dividers[0].after),
            ("block:a", "block:c")
        );
        assert_eq!(
            (&*dividers[1].before, &*dividers[1].after),
            ("block:a", "block:b")
        );
    }
}
