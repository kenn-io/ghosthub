//! Read-only multi-pane presentation for one Herdr desktop app tab (`tab:…`).
//!
//! The Herdr desktop app owns the tab's layout in `herdr-core`'s `herdr-app`
//! document. Ghosthub subscribes to `herdr-core connect` change events, re-lists
//! the host on relevant changes, attaches each live pane with
//! `herdr-core attach <t…>`, and keeps focus and zoom strictly local.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

use host::herdr_core::{self, Event, EventStream, Listing, Tab};
use host::rex::Layout;
use surface::{GridSize, PixelSize, SurfaceStore};

use crate::rex::{
    PANE_HEADER_HEIGHT, RexDivider, RexPaneSnapshot, RexRect, RexWindowSnapshot, layout_rects,
    session_refused, ssh,
};
use crate::{
    CancellationToken, Ordering, RuntimeHost, RuntimeRemoteHost, Scene, SessionKind,
    SessionSelection, TerminalWorker, Workspace, WorkspaceContent, WorkspaceError, WorkspaceEvent,
    bump_scene_revision, current_default_colors, current_default_cursor_shape,
    current_remote_clipboard_policy, next_presentation_id, runtime, scene,
};

const READ_ONLY_MESSAGE: &str = "Change this tab's layout in Herdr.";

#[derive(Clone)]
enum TabTarget {
    Local {
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime_identity: host::LinuxRuntimeIdentity,
        executable: String,
    },
    Remote {
        host: RuntimeRemoteHost,
        connection_generation: u64,
        snapshot: Box<host::RemoteTmuxSnapshot>,
        executable: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TabLifecycle {
    Live,
    /// One listing omitted the tab; one more confirms it closed.
    MissingOnce,
    Ended,
}

struct TabStream {
    stream: EventStream,
    connection: Option<ssh::Connection>,
}

struct PendingPane {
    id: u64,
    cancellation: CancellationToken,
    result: Receiver<Result<PaneAttachment, WorkspaceError>>,
}

struct PaneAttachment {
    worker: TerminalWorker,
    slot: Option<Arc<ssh::Slot>>,
}

impl Drop for PendingPane {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

struct TabPane {
    id: u64,
    title: String,
    surface: Arc<SurfaceStore>,
    worker: Option<TerminalWorker>,
    slot: Option<Arc<ssh::Slot>>,
    pending: Option<PendingPane>,
    queued: bool,
    generation: u64,
    rect: RexRect,
    accepted_size: Option<(GridSize, PixelSize)>,
    error: Option<String>,
}

impl TabPane {
    fn new(scene: &Scene) -> Self {
        Self {
            id: next_presentation_id(&scene.runtime),
            title: String::new(),
            surface: Arc::new(SurfaceStore::new(surface::SurfaceFrame::blank(
                0,
                initial_grid(),
            ))),
            worker: None,
            slot: None,
            pending: None,
            queued: true,
            generation: 0,
            rect: RexRect::default(),
            accepted_size: None,
            error: None,
        }
    }

    fn fail(&mut self, message: String, refused: bool) {
        if let Some(slot) = self.slot.take()
            && refused
        {
            slot.refused();
            self.queued = true;
        } else {
            self.error = Some(message);
        }
        self.worker.take();
    }
}

pub(crate) struct TabWindow {
    selection: SessionSelection,
    target: TabTarget,
    tab_address: String,
    navigation: u64,
    cancellation: CancellationToken,
    stream: Option<TabStream>,
    refresh_in_flight: Option<Receiver<Result<Listing, WorkspaceError>>>,
    refresh_again: bool,
    lifecycle: TabLifecycle,
    started: Instant,
    title: String,
    space_name: String,
    has_view: bool,
    layout: Option<Layout>,
    panes: BTreeMap<String, TabPane>,
    focused: Option<String>,
    /// The last listing lacked the focused pane. One more listing confirms
    /// that it closed: a restarting terminal can miss one.
    focus_missing: bool,
    zoomed: Option<String>,
    term: host::AttachTerm,
    error: Option<String>,
    geometry: (f32, f32, f32, f32),
    dividers: Vec<RexDivider>,
    resize_pending: bool,
}

fn lock(scene: &Scene) -> MutexGuard<'_, Option<TabWindow>> {
    scene
        .herdr_tab
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn initial_grid() -> GridSize {
    GridSize::new(80, 24).expect("fixed initial Herdr tab grid")
}

fn error(message: impl Into<String>) -> WorkspaceError {
    WorkspaceError::new(message)
}

fn local_runtime_matches(
    scene: &Scene,
    endpoint: &host::LocalEndpoint,
    runtime_identity: &host::LinuxRuntimeIdentity,
) -> bool {
    let local = scene
        .runtime
        .host
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    local.as_ref().is_some_and(|published| {
        published.value.snapshot.endpoint() == endpoint
            && published.value.snapshot.runtime() == runtime_identity
    })
}

pub(crate) fn is_open(scene: &Scene) -> bool {
    lock(scene).is_some()
}

pub(crate) fn read_only_error() -> WorkspaceError {
    error(READ_ONLY_MESSAGE)
}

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

pub(crate) fn prompt_connection_generation(scene: &Scene, host_id: &str, id: u64) -> Option<u64> {
    let state = lock(scene);
    let window = state.as_ref()?;
    let TabTarget::Remote {
        connection_generation,
        ..
    } = &window.target
    else {
        return None;
    };
    (!window.cancellation.is_cancelled()
        && window.selection.host_id() == host_id
        && window.panes.values().any(|pane| {
            pane.pending
                .as_ref()
                .is_some_and(|p| p.id == id && !p.cancellation.is_cancelled())
        }))
    .then_some(*connection_generation)
}

pub(crate) fn snapshot(scene: &Scene) -> Option<RexWindowSnapshot> {
    lock(scene).as_ref().map(|w| RexWindowSnapshot {
        selection: w.selection.clone(),
        session_id: w.tab_address.clone(),
        title: w.title.clone(),
        raw_label: w.space_name.clone(),
        windows: Vec::new(),
        active_window_id: None,
        has_view: w.has_view,
        read_only: true,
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

pub(crate) enum PreviewTarget {
    Local {
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
    },
    Remote {
        host_id: String,
        endpoint: String,
        host: RuntimeRemoteHost,
        lease: host::SshLease,
    },
}

pub(crate) fn preview_source(scene: &Scene, presentation_id: u64) -> Option<PreviewTarget> {
    let state = lock(scene);
    let w = state.as_ref()?;
    if !w.panes.values().any(|pane| pane.id == presentation_id) {
        return None;
    }
    Some(match &w.target {
        TabTarget::Local {
            host,
            endpoint,
            runtime_identity,
            ..
        } => PreviewTarget::Local {
            host: host.clone(),
            endpoint: endpoint.clone(),
            runtime: runtime_identity.clone(),
        },
        TabTarget::Remote { host, snapshot, .. } => PreviewTarget::Remote {
            host_id: w.selection.host_id().to_owned(),
            endpoint: w.selection.endpoint().to_owned(),
            host: host.clone(),
            lease: snapshot.lease().clone(),
        },
    })
}

pub(crate) fn is_on_host(scene: &Scene, host_id: &str) -> bool {
    lock(scene)
        .as_ref()
        .is_some_and(|w| w.selection.host_id() == host_id)
        || pending_on_host(scene, Some(host_id))
}

fn pending_on_host(scene: &Scene, host: Option<&str>) -> bool {
    matches!(
        &*scene.state.read().unwrap_or_else(std::sync::PoisonError::into_inner),
        WorkspaceContent::Attaching { kind: SessionKind::HerdrCore, host_id, .. }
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

pub(crate) fn detach(scene: &Scene) {
    let previous = lock(scene).take();
    if let Some(window) = &previous {
        window.cancellation.cancel();
        drop(take_active_worker(scene));
        if matches!(window.target, TabTarget::Remote { .. }) {
            runtime::clear_remote_attachment_registration(
                &scene.runtime,
                window.selection.host_id(),
                window.navigation,
            );
        }
    }
    if previous.is_some() || pending_on_host(scene, None) {
        scene::restore_scene_inventory_state(scene);
    }
    drop(previous);
}

pub(crate) fn pane_failed(
    scene: &Scene,
    surface: &Arc<SurfaceStore>,
    message: String,
    refused: bool,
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
    pane.fail(message, refused);
    bump_scene_revision(scene);
    true
}

#[allow(
    clippy::too_many_lines,
    reason = "Keep fenced local/remote tab open and background stream startup together."
)]
pub(crate) fn open(
    workspace: &Workspace,
    selection: &SessionSelection,
) -> Result<(), WorkspaceError> {
    if !herdr_core::is_tab_address(selection.session()) {
        return Err(error("Invalid Herdr desktop tab address."));
    }
    let scene = &workspace.scene;
    let is_remote = workspace.is_remote_host(selection.host_id());
    let _publication = is_remote.then(|| {
        scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    });
    let _navigation = scene::lock_live_navigation(scene)?;

    // Already open and healthy on the same selection?
    if lock(scene).as_ref().is_some_and(|w| {
        &w.selection == selection
            && w.error.is_none()
            && match &w.target {
                TabTarget::Local {
                    endpoint,
                    runtime_identity,
                    ..
                } => local_runtime_matches(scene, endpoint, runtime_identity),
                TabTarget::Remote {
                    connection_generation,
                    snapshot,
                    ..
                } => runtime::recapture_remote_attachment_context(
                    &scene.runtime,
                    selection.host_id(),
                    *connection_generation,
                    snapshot,
                )
                .is_ok(),
            }
    }) {
        return Ok(());
    }

    runtime::require_host_session_actions(&scene.runtime, selection)?;

    let (target, initial_tab, initial_listing, row_title) = if is_remote {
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
                .ok_or_else(|| error("Connect this SSH host before opening a Herdr tab."))?;
            (
                entry.generation,
                context.host.clone(),
                context.snapshot.clone(),
            )
        };
        if snapshot.endpoint() != selection.endpoint() {
            return Err(error("SSH endpoint changed; choose the Herdr tab again."));
        }
        let (executable, listing) = match snapshot.herdr_core() {
            host::HerdrCoreInventory::Available {
                executable,
                listing,
            } => (executable.clone(), listing.clone()),
            host::HerdrCoreInventory::Failed(err) => return Err(error(err.to_string())),
            host::HerdrCoreInventory::Unavailable => {
                return Err(error("Herdr Core is unavailable on this host."));
            }
        };
        let tab = listing
            .tabs
            .iter()
            .find(|t| t.address == selection.session())
            .cloned()
            .ok_or_else(|| error("Herdr desktop tab is no longer available."))?;
        let title = listing
            .rows
            .iter()
            .find(|r| r.address == selection.session())
            .map_or_else(|| selection.session().to_owned(), |r| r.title.clone());
        (
            TabTarget::Remote {
                host,
                connection_generation: generation,
                snapshot: Box::new(snapshot),
                executable,
            },
            tab,
            listing,
            title,
        )
    } else {
        let (host, snapshot) = {
            let local = scene
                .runtime
                .host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let published = local
                .as_ref()
                .ok_or_else(|| error("Local host is unavailable."))?;
            (
                published.value.host.clone(),
                published.value.snapshot.clone(),
            )
        };
        if snapshot.endpoint().name() != selection.endpoint() {
            return Err(error("Local endpoint changed; choose the Herdr tab again."));
        }
        let (executable, listing) = match snapshot.herdr_core() {
            host::HerdrCoreInventory::Available {
                executable,
                listing,
            } => (executable.clone(), listing.clone()),
            host::HerdrCoreInventory::Failed(err) => return Err(error(err.to_string())),
            host::HerdrCoreInventory::Unavailable => {
                return Err(error("Herdr Core is unavailable on this host."));
            }
        };
        let tab = listing
            .tabs
            .iter()
            .find(|t| t.address == selection.session())
            .cloned()
            .ok_or_else(|| error("Herdr desktop tab is no longer available."))?;
        let title = listing
            .rows
            .iter()
            .find(|r| r.address == selection.session())
            .map_or_else(|| selection.session().to_owned(), |r| r.title.clone());
        (
            TabTarget::Local {
                host,
                endpoint: snapshot.endpoint().clone(),
                runtime_identity: snapshot.runtime().clone(),
                executable,
            },
            tab,
            listing,
            title,
        )
    };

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
    if let TabTarget::Remote {
        connection_generation,
        snapshot,
        ..
    } = &target
    {
        runtime::register_remote_attachment(
            &scene.runtime,
            scene.id,
            selection.host_id(),
            *connection_generation,
            snapshot,
            navigation,
            &cancellation,
        )?;
    }

    scene::set_scene_state(
        scene,
        WorkspaceContent::Attaching {
            host_id: selection.host_id().to_owned(),
            endpoint: selection.endpoint().to_owned(),
            session: row_title.clone(),
            kind: SessionKind::HerdrCore,
        },
    );

    let registered_host = selection.host_id().to_owned();
    let is_remote_target = matches!(target, TabTarget::Remote { .. });
    let task_scene = Arc::clone(scene);
    let selection = selection.clone();
    let task_target = target.clone();
    let tab_address = selection.session().to_owned();
    let task = move || {
        let result: Result<bool, WorkspaceError> = (|| {
            let (term, tab_stream) = match &task_target {
                TabTarget::Local {
                    host,
                    endpoint,
                    runtime_identity,
                    executable,
                } => {
                    host.verify_runtime(endpoint, runtime_identity, &cancellation)
                        .map_err(|e| error(e.to_string()))?;
                    let plan = host.herdr_core_control_plan(endpoint, executable);
                    let stream = EventStream::start(&plan, &cancellation)
                        .map_err(|e| error(e.to_string()))?;
                    (
                        host::AttachTerm::Xterm256Color,
                        TabStream {
                            stream,
                            connection: None,
                        },
                    )
                }
                TabTarget::Remote {
                    host,
                    snapshot,
                    executable,
                    ..
                } => {
                    let pool = task_scene
                        .runtime
                        .rex_connections
                        .pool(snapshot.route_identity());
                    loop {
                        let connection = pool.acquire(
                            &task_scene,
                            host,
                            snapshot,
                            selection.host_id(),
                            navigation,
                            &cancellation,
                        )?;
                        let started = (|| {
                            let term =
                                host.probe_term_on_lease(&connection.lease, &cancellation)?;
                            let plan =
                                host.herdr_core_control_plan(&connection.lease, executable)?;
                            let stream = EventStream::start(&plan, &cancellation)?;
                            Ok::<_, host::RemoteTmuxError>((term, stream))
                        })();
                        match started {
                            Ok((term, stream)) => {
                                break (
                                    term,
                                    TabStream {
                                        stream,
                                        connection: Some(connection),
                                    },
                                );
                            }
                            Err(e) if e.session_refused() && !cancellation.is_cancelled() => {
                                connection.slot.refused();
                            }
                            Err(e) => return Err(error(e.to_string())),
                        }
                    }
                }
            };

            let _publication = matches!(task_target, TabTarget::Remote { .. }).then(|| {
                task_scene
                    .runtime
                    .remote_publication
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            });
            let _navigation = scene::lock_live_navigation(&task_scene)?;
            if cancellation.is_cancelled()
                || task_scene.navigation_generation.load(Ordering::Acquire) != navigation
            {
                return Ok(false);
            }
            if let TabTarget::Local {
                endpoint,
                runtime_identity,
                ..
            } = &task_target
                && !local_runtime_matches(&task_scene, endpoint, runtime_identity)
            {
                return Err(error(
                    "Local host restarted; refresh before opening the Herdr tab again.",
                ));
            }
            if let TabTarget::Remote {
                connection_generation,
                snapshot,
                ..
            } = &task_target
            {
                if !scene::remote_attachment_is_current(
                    &task_scene,
                    selection.host_id(),
                    navigation,
                    &cancellation,
                ) {
                    return Ok(false);
                }
                runtime::recapture_remote_attachment_context(
                    &task_scene.runtime,
                    selection.host_id(),
                    *connection_generation,
                    snapshot,
                )?;
            }

            let mut window = TabWindow {
                selection: selection.clone(),
                target: task_target,
                tab_address: tab_address.clone(),
                navigation,
                cancellation: cancellation.clone(),
                stream: Some(tab_stream),
                refresh_in_flight: None,
                refresh_again: false,
                lifecycle: TabLifecycle::Live,
                started: Instant::now(),
                title: row_title,
                space_name: initial_tab.space_name.clone(),
                has_view: false,
                layout: None,
                panes: BTreeMap::new(),
                focused: None,
                focus_missing: false,
                zoomed: None,
                term,
                error: None,
                geometry: (800.0, 600.0, 8.0, 18.0),
                dividers: Vec::new(),
                resize_pending: false,
            };
            window.apply_tab(&task_scene, &initial_tab, &initial_listing)?;
            window.start_refresh(&task_scene);
            *lock(&task_scene) = Some(window);
            bump_scene_revision(&task_scene);
            Ok(true)
        })();
        if !matches!(result, Ok(true))
            && let Ok(_navigation) = scene::lock_live_navigation(&task_scene)
        {
            if matches!(target, TabTarget::Remote { .. }) {
                runtime::clear_remote_attachment_registration(
                    &task_scene.runtime,
                    selection.host_id(),
                    navigation,
                );
            }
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
        .spawn("ghosthub-herdr-tab", Box::new(task))
        .map_err(|e| {
            if is_remote_target {
                runtime::clear_remote_attachment_registration(
                    &scene.runtime,
                    &registered_host,
                    navigation,
                );
            }
            scene::restore_scene_inventory_state(scene);
            error(format!("Cannot open Herdr tab: {e}"))
        })
}

#[allow(
    clippy::too_many_lines,
    reason = "Stream events, layout refreshes, and pane exits settle under one fence."
)]
pub(crate) fn tick(scene: &Arc<Scene>) {
    let is_remote = lock(scene)
        .as_ref()
        .is_some_and(|w| matches!(w.target, TabTarget::Remote { .. }));
    let _publication = is_remote.then(|| {
        scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    });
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
            return Err(error("The Herdr Core connection changed."));
        }
        if let TabTarget::Local {
            endpoint,
            runtime_identity,
            ..
        } = &window.target
            && !local_runtime_matches(scene, endpoint, runtime_identity)
        {
            return Err(error(
                "Local host restarted; refresh before opening the Herdr tab again.",
            ));
        }
        if let TabTarget::Remote {
            connection_generation,
            snapshot,
            ..
        } = &window.target
        {
            runtime::recapture_remote_attachment_context(
                &scene.runtime,
                window.selection.host_id(),
                *connection_generation,
                snapshot,
            )?;
        }
        if !window.has_view && window.started.elapsed() > Duration::from_secs(20) {
            return Err(error(
                "Herdr Core did not send a tab layout. Try reconnecting.",
            ));
        }

        if let Some(stream) = window.stream.as_ref() {
            if let Some(conn) = &stream.connection {
                conn.lease.ensure_live().map_err(|e| error(e.to_string()))?;
            }
            let mut saw_change = false;
            for _ in 0..16 {
                let Some(event) = stream.stream.next() else {
                    break;
                };
                match event.map_err(error)? {
                    Event::Changed => saw_change = true,
                }
            }
            if saw_change {
                window.request_refresh(scene);
            }
        }

        let mut changed = false;
        if let Some(rx) = &window.refresh_in_flight {
            match rx.try_recv() {
                Ok(Ok(listing)) => {
                    window.refresh_in_flight = None;
                    if let Some(tab) = listing
                        .tabs
                        .iter()
                        .find(|t| t.address == window.tab_address)
                        .cloned()
                    {
                        window.lifecycle = TabLifecycle::Live;
                        if window.focus_needs_confirmation(&tab) {
                            window.refresh_again = true;
                        } else {
                            window.apply_tab(scene, &tab, &listing)?;
                            changed = true;
                        }
                        if window.refresh_again {
                            window.refresh_again = false;
                            window.start_refresh(scene);
                        }
                    } else if window.lifecycle == TabLifecycle::MissingOnce {
                        window.lifecycle = TabLifecycle::Ended;
                        return Ok(());
                    } else {
                        window.lifecycle = TabLifecycle::MissingOnce;
                        window.refresh_again = false;
                        window.start_refresh(scene);
                    }
                }
                Ok(Err(err)) => {
                    window.refresh_in_flight = None;
                    return Err(err);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    window.refresh_in_flight = None;
                }
            }
        }

        changed |= window.poll_pane_launch(scene);
        for (id, pane) in &mut window.panes {
            let mut stopped = None;
            let mut refused = false;
            if let Some(worker) = &pane.worker {
                for _ in 0..8 {
                    match worker.try_event() {
                        Ok(Some(terminal::TerminalEvent::ConfirmPaste(paste_id))) => {
                            let _ = worker.resolve_paste(paste_id, false);
                        }
                        Ok(Some(
                            terminal::TerminalEvent::ClipboardRead(_)
                            | terminal::TerminalEvent::ClipboardWrite { .. },
                        )) => {}
                        Ok(Some(terminal::TerminalEvent::Exited { code, output_tail })) => {
                            refused = session_refused(code, &output_tail);
                            stopped = Some(if code == 0 {
                                "Terminal ended.".to_owned()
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
            }
            if let Some(message) = stopped {
                if window.focused.as_ref() == Some(id) {
                    drop(take_active_worker(scene));
                }
                pane.fail(message, refused);
                changed = true;
            }
            let generation = pane.surface.load().generation();
            if generation != pane.generation {
                pane.generation = generation;
                changed = true;
            }
        }
        if window.resize_pending {
            window.resize_panes(scene);
        }
        if changed {
            bump_scene_revision(scene);
        }
        Ok(())
    })();

    if window.lifecycle == TabLifecycle::Ended {
        let ended_title = window.title.clone();
        drop(state);
        detach(scene);
        scene::push_lossless_event(
            scene,
            WorkspaceEvent::Error(format!("Herdr tab “{ended_title}” closed.")),
        );
        bump_scene_revision(scene);
        return;
    }

    if let Err(err) = result {
        window.error = Some(err.to_string());
        window.stream.take();
        drop(take_active_worker(scene));
        for pane in window.panes.values_mut() {
            pane.worker.take();
            pane.pending.take();
            pane.queued = false;
        }
        bump_scene_revision(scene);
    }
}

impl TabWindow {
    fn focused_input_pane(&self) -> Option<&TabPane> {
        self.focused
            .as_ref()
            .and_then(|id| self.panes.get(id))
            .filter(|pane| pane.rect.width > 0.0 && pane.rect.height > 0.0)
    }

    fn request_refresh(&mut self, scene: &Arc<Scene>) {
        if self.refresh_in_flight.is_some() {
            self.refresh_again = true;
        } else {
            self.start_refresh(scene);
        }
    }

    fn start_refresh(&mut self, scene: &Arc<Scene>) {
        let (sender, receiver) = sync_channel(1);
        self.refresh_in_flight = Some(receiver);
        let target = self.target.clone();
        let cancellation = self.cancellation.clone();
        let spawn = scene.runtime.refresh_runtime.spawn(
            "ghosthub-herdr-tab-refresh",
            Box::new(move || {
                let result = match target {
                    TabTarget::Local {
                        host,
                        endpoint,
                        runtime_identity,
                        ..
                    } => {
                        match host.refresh_herdr_core(&endpoint, &runtime_identity, &cancellation) {
                            host::HerdrCoreInventory::Available { listing, .. } => Ok(listing),
                            host::HerdrCoreInventory::Unavailable => {
                                Err(error("Herdr Core is no longer available."))
                            }
                            host::HerdrCoreInventory::Failed(err) => Err(error(err.to_string())),
                        }
                    }
                    TabTarget::Remote {
                        host,
                        snapshot,
                        executable,
                        ..
                    } => host
                        .list_herdr_core(snapshot.lease(), &executable, &cancellation)
                        .map_err(|e| error(e.to_string())),
                };
                let _ = sender.send(result);
            }),
        );
        if let Err(err) = spawn {
            self.refresh_in_flight = None;
            self.error = Some(format!("Cannot refresh Herdr tab: {err}"));
        }
    }

    /// Whether to list again before showing `tab`, because it lacks the
    /// focused pane for the first time.
    fn focus_needs_confirmation(&mut self, tab: &Tab) -> bool {
        let missing = self
            .focused
            .as_deref()
            .is_some_and(|id| !tab.layout.panes().contains(&id));
        self.focus_missing = missing && !self.focus_missing;
        self.focus_missing
    }

    /// Shows the tab. The first view focuses its first pane. Later, when the
    /// focused pane has closed, no pane takes its place, because the user may
    /// be typing.
    fn apply_tab(
        &mut self,
        scene: &Scene,
        tab: &Tab,
        listing: &Listing,
    ) -> Result<(), WorkspaceError> {
        let row = herdr_core::tab_row(
            &tab.address,
            &tab.name,
            &tab.space_name,
            tab.layout.panes().len(),
        );
        self.title = row.title;
        self.space_name.clone_from(&tab.space_name);
        let first_view = !self.has_view;
        self.has_view = true;
        self.layout = Some(tab.layout.clone());

        let ids: BTreeSet<String> = tab.layout.panes().into_iter().map(str::to_owned).collect();
        if self.focused.as_ref().is_some_and(|id| !ids.contains(id)) {
            drop(take_active_worker(scene));
            self.focused = None;
        }
        if self.zoomed.as_ref().is_some_and(|id| !ids.contains(id)) {
            self.zoomed = None;
        }
        self.panes.retain(|id, _| ids.contains(id));
        for id in &ids {
            let pane = self
                .panes
                .entry(id.clone())
                .or_insert_with(|| TabPane::new(scene));
            pane.title = listing
                .pane_names
                .get(id)
                .cloned()
                .unwrap_or_else(|| id.clone());
        }
        self.recompute_layout(scene);
        let selected = self
            .focused
            .clone()
            .or_else(|| {
                tab.layout
                    .panes()
                    .into_iter()
                    .filter(|_| first_view)
                    .map(str::to_owned)
                    .next()
            })
            .filter(|id| self.pane_visible(id));
        if let Some(id) = selected {
            self.focus(scene, &id)?;
        }
        Ok(())
    }

    fn pane_visible(&self, id: &str) -> bool {
        self.panes
            .get(id)
            .is_some_and(|p| p.rect.width > 0.0 && p.rect.height > 0.0)
    }

    fn focus(&mut self, scene: &Scene, id: &str) -> Result<(), WorkspaceError> {
        if !self.panes.contains_key(id) {
            return Err(error("The Herdr pane closed."));
        }
        if self.focused.as_deref() != Some(id) {
            scene::clear_pending_paste(scene);
            let mut workers = scene
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let previous = workers.invalidate();
            if let Some(worker) = &previous {
                let _ = worker.cancel_paste();
                scene::retire_clipboard_writes(scene, worker);
            }
            if let Some(pane) = self
                .focused
                .as_ref()
                .and_then(|prev| self.panes.get_mut(prev))
            {
                pane.worker = previous;
            }
            let pane = self.panes.get_mut(id).expect("pane exists");
            if let Some(worker) = pane.worker.take() {
                crate::reconcile_worker_terminal_settings(&scene.runtime, &worker);
                worker.set_clipboard_writes_enabled(true);
                workers.publish(worker);
            }
            self.focused = Some(id.to_owned());
        }
        if self.zoomed.is_some() {
            self.zoomed = Some(id.to_owned());
            self.recompute_layout(scene);
        }
        let pane = &self.panes[id];
        scene::set_scene_state(
            scene,
            WorkspaceContent::Terminal {
                host_id: self.selection.host_id().to_owned(),
                endpoint: self.selection.endpoint().to_owned(),
                session: self.title.clone(),
                kind: SessionKind::HerdrCore,
                presentation_id: pane.id,
                surface: pane.surface.clone(),
            },
        );
        Ok(())
    }

    fn recompute_layout(&mut self, scene: &Scene) {
        let Some(layout) = &self.layout else {
            return;
        };
        let (width, height, _, _) = self.geometry;
        let full = RexRect {
            x: 0.0,
            y: 0.0,
            width: width.max(1.0),
            height: height.max(1.0),
        };
        let mut rects = BTreeMap::new();
        let mut dividers = Vec::new();
        if let Some(zoomed) = self
            .zoomed
            .as_ref()
            .filter(|id| self.panes.contains_key(*id))
        {
            rects.insert(zoomed.clone(), full);
        } else {
            layout_rects(layout, full, &mut rects, &mut dividers);
        }
        self.dividers = dividers;
        for (id, pane) in &mut self.panes {
            pane.rect = rects.get(id).copied().unwrap_or_default();
        }
        self.resize_panes(scene);
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn resize_panes(&mut self, scene: &Scene) {
        self.resize_pending = false;
        let (_, _, cell_w, cell_h) = self.geometry;
        let cell_w = cell_w.max(1.0);
        let cell_h = cell_h.max(1.0);
        let active_worker = scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (id, pane) in &mut self.panes {
            if pane.rect.width <= 0.0 || pane.rect.height <= 0.0 || pane.error.is_some() {
                continue;
            }
            let body_h = (pane.rect.height - PANE_HEADER_HEIGHT).max(cell_h);
            let cols = (pane.rect.width / cell_w).floor().clamp(2.0, 1000.0) as u16;
            let rows = (body_h / cell_h).floor().clamp(2.0, 500.0) as u16;
            let grid =
                GridSize::new(cols as usize, rows as usize).unwrap_or_else(|_| initial_grid());
            let pixels = PixelSize::new(
                pane.rect.width.round().clamp(1.0, f32::from(u16::MAX)) as u16,
                body_h.round().clamp(1.0, f32::from(u16::MAX)) as u16,
            );
            if pane.accepted_size == Some((grid, pixels)) {
                continue;
            }
            let worker = if self.focused.as_ref() == Some(id) {
                active_worker.active()
            } else {
                pane.worker.as_ref()
            };
            match worker.map(|worker| {
                worker.resize_with_metadata(grid, next_presentation_id(&scene.runtime), pixels)
            }) {
                Some(Ok(())) => pane.accepted_size = Some((grid, pixels)),
                // Keep retrying until the worker accepts the updated geometry.
                Some(Err(_)) => self.resize_pending = true,
                None => {}
            }
        }
    }

    fn poll_pane_launch(&mut self, scene: &Arc<Scene>) -> bool {
        let mut changed = false;
        if let Some((id, pane)) = self.panes.iter_mut().find(|(_, p)| p.pending.is_some()) {
            let pending = pane.pending.as_ref().expect("pending pane");
            let result = match pending.result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => Err(error("Cannot open the Herdr pane.")),
            };
            pane.pending.take();
            match result {
                Ok(PaneAttachment { worker, slot }) => {
                    pane.id = next_presentation_id(&scene.runtime);
                    pane.surface = worker.surface_handle();
                    pane.slot = slot;
                    pane.accepted_size = None;
                    if self.focused.as_ref() == Some(id) {
                        worker.set_clipboard_writes_enabled(true);
                        crate::reconcile_worker_terminal_settings(&scene.runtime, &worker);
                        scene
                            .worker
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .publish(worker);
                        scene::set_scene_state(
                            scene,
                            WorkspaceContent::Terminal {
                                host_id: self.selection.host_id().to_owned(),
                                endpoint: self.selection.endpoint().to_owned(),
                                session: self.title.clone(),
                                kind: SessionKind::HerdrCore,
                                presentation_id: pane.id,
                                surface: pane.surface.clone(),
                            },
                        );
                    } else {
                        pane.worker = Some(worker);
                    }
                    self.resize_panes(scene);
                }
                Err(err) => pane.error = Some(err.to_string()),
            }
            changed = true;
        }
        let next = self
            .focused
            .as_ref()
            .filter(|id| self.panes.get(*id).is_some_and(|p| p.queued))
            .or_else(|| {
                self.panes
                    .iter()
                    .find_map(|(id, pane)| pane.queued.then_some(id))
            })
            .cloned();
        if let Some(id) = next {
            self.start_pane(scene, id);
            changed = true;
        }
        changed
    }

    fn start_pane(&mut self, scene: &Arc<Scene>, address: String) {
        let pane = self.panes.get_mut(&address).expect("queued Herdr pane");
        pane.queued = false;
        let id = crate::next_operation_id(&scene.runtime);
        let cancellation = CancellationToken::new();
        let (sender, result) = sync_channel(1);
        pane.pending = Some(PendingPane {
            id,
            cancellation: cancellation.clone(),
            result,
        });
        let owner = Arc::clone(scene);
        let target = self.target.clone();
        let host_id = self.selection.host_id().to_owned();
        let term = self.term;
        let spawn = scene.runtime.refresh_runtime.spawn(
            "ghosthub-herdr-tab-pane",
            Box::new(move || {
                let result = match target {
                    TabTarget::Local {
                        host,
                        endpoint,
                        runtime_identity,
                        executable,
                    } => (|| {
                        host.verify_runtime(&endpoint, &runtime_identity, &cancellation)
                            .map_err(|e| error(e.to_string()))?;
                        let plan = host
                            .herdr_core_attach_plan(&endpoint, &executable, &address, term)
                            .map_err(|e| error(e.to_string()))?;
                        if cancellation.is_cancelled() {
                            return Err(error("Herdr pane connection cancelled."));
                        }
                        let worker = TerminalWorker::attach_herdr_core_with_metadata(
                            &plan,
                            terminal::PtyInput::Default,
                            None,
                            initial_grid(),
                            0,
                            PixelSize::new(640, 432),
                            current_remote_clipboard_policy(&owner.runtime),
                            current_default_colors(&owner.runtime),
                            current_default_cursor_shape(&owner.runtime),
                        )
                        .map_err(|e| error(e.to_string()))?;
                        worker.set_clipboard_writes_enabled(false);
                        Ok(PaneAttachment { worker, slot: None })
                    })(),
                    TabTarget::Remote {
                        host,
                        snapshot,
                        executable,
                        ..
                    } => (|| {
                        let pool = owner
                            .runtime
                            .rex_connections
                            .pool(snapshot.route_identity());
                        let connection =
                            pool.acquire(&owner, &host, &snapshot, &host_id, id, &cancellation)?;
                        let plan = host
                            .herdr_core_attach_plan(
                                &connection.lease,
                                &executable,
                                &address,
                                term.as_str(),
                            )
                            .map_err(|e| error(e.to_string()))?;
                        if cancellation.is_cancelled() {
                            return Err(error("Herdr pane connection cancelled."));
                        }
                        let slot = Arc::clone(&connection.slot);
                        let worker = TerminalWorker::attach_herdr_core_with_metadata(
                            &plan,
                            terminal::PtyInput::NoSignals,
                            Some(Box::new(connection)),
                            initial_grid(),
                            0,
                            PixelSize::new(640, 432),
                            current_remote_clipboard_policy(&owner.runtime),
                            current_default_colors(&owner.runtime),
                            current_default_cursor_shape(&owner.runtime),
                        )
                        .map_err(|e| error(e.to_string()))?;
                        worker.set_clipboard_writes_enabled(false);
                        Ok(PaneAttachment {
                            worker,
                            slot: Some(slot),
                        })
                    })(),
                };
                let _ = sender.send(result);
            }),
        );
        if let Err(err) = spawn {
            pane.pending.take();
            pane.error = Some(err.to_string());
        }
    }

    fn pane_for_presentation(&self, presentation: u64) -> Result<String, WorkspaceError> {
        self.panes
            .iter()
            .find_map(|(id, pane)| (pane.id == presentation).then(|| id.clone()))
            .ok_or_else(|| error("The Herdr pane closed."))
    }
}

pub(crate) fn move_focus(scene: &Scene, cycle: i8, dx: i8, dy: i8) -> Result<(), WorkspaceError> {
    let _navigation = scene::lock_live_navigation(scene)?;
    let mut state = lock(scene);
    let Some(w) = state.as_mut() else {
        return Ok(());
    };
    let Some(layout) = w.layout.as_ref() else {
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
    w.focus(scene, &target)?;
    bump_scene_revision(scene);
    Ok(())
}

pub(crate) fn focus_pane(scene: &Scene, presentation: u64) -> Result<(), WorkspaceError> {
    let _navigation = scene::lock_live_navigation(scene)?;
    let mut state = lock(scene);
    let Some(w) = state.as_mut() else {
        return Err(error("No Herdr tab is open."));
    };
    let id = w
        .pane_for_presentation(presentation)
        .map_err(|_| WorkspaceError::stale_input("The Herdr pane changed."))?;
    if !w.pane_visible(&id) {
        return Err(WorkspaceError::stale_input("The Herdr pane is hidden."));
    }
    if w.focused.as_ref() == Some(&id) {
        return Ok(());
    }
    w.focus(scene, &id)?;
    bump_scene_revision(scene);
    Ok(())
}

pub(crate) fn zoom_pane(scene: &Scene, presentation: u64) -> Result<(), WorkspaceError> {
    let _navigation = scene::lock_live_navigation(scene)?;
    let mut state = lock(scene);
    let Some(w) = state.as_mut() else {
        return Err(error("No Herdr tab is open."));
    };
    let id = w.pane_for_presentation(presentation)?;
    if w.zoomed.as_ref() == Some(&id) {
        w.zoomed = None;
    } else {
        w.zoomed = Some(id.clone());
    }
    w.recompute_layout(scene);
    w.focus(scene, &id)?;
    bump_scene_revision(scene);
    Ok(())
}

pub(crate) fn reconnect_pane(scene: &Scene, presentation: u64) -> Result<(), WorkspaceError> {
    let _navigation = scene::lock_live_navigation(scene)?;
    let mut state = lock(scene);
    let Some(w) = state.as_mut() else {
        return Err(error("No Herdr tab is open."));
    };
    if w.error.is_some() {
        return Err(error("Reconnect the Herdr tab first."));
    }
    let pane = w
        .panes
        .values_mut()
        .find(|pane| pane.id == presentation)
        .ok_or_else(|| error("The Herdr pane closed."))?;
    if pane.error.take().is_some() {
        pane.queued = true;
    }
    bump_scene_revision(scene);
    Ok(())
}

pub(crate) fn resize_window(
    scene: &Scene,
    width: f32,
    height: f32,
    cell_width: f32,
    cell_height: f32,
) -> Result<(), WorkspaceError> {
    let _navigation = scene::lock_live_navigation(scene)?;
    let mut state = lock(scene);
    let Some(w) = state.as_mut() else {
        return Ok(());
    };
    let next = (
        width.max(1.0),
        height.max(1.0),
        cell_width.max(1.0),
        cell_height.max(1.0),
    );
    if w.geometry == next {
        return Ok(());
    }
    w.geometry = next;
    w.recompute_layout(scene);
    bump_scene_revision(scene);
    Ok(())
}

#[cfg(test)]
pub(crate) fn seed_remote_tab_for_test(
    scene: &Scene,
    host_id: &str,
    endpoint: &str,
    host: RuntimeRemoteHost,
    snapshot: host::RemoteTmuxSnapshot,
    presentation_id: u64,
) {
    let mut panes = BTreeMap::new();
    let mut pane = TabPane::new(scene);
    pane.id = presentation_id;
    pane.queued = false;
    panes.insert("t1".to_owned(), pane);
    *lock(scene) = Some(TabWindow {
        selection: SessionSelection::herdr_core(host_id, endpoint, "tab:1"),
        target: TabTarget::Remote {
            host,
            connection_generation: 1,
            snapshot: Box::new(snapshot),
            executable: "/usr/local/bin/herdr-core".to_owned(),
        },
        tab_address: "tab:1".to_owned(),
        navigation: 1,
        cancellation: CancellationToken::new(),
        stream: None,
        refresh_in_flight: None,
        refresh_again: false,
        lifecycle: TabLifecycle::Live,
        started: Instant::now(),
        title: "Work / Dev".to_owned(),
        space_name: "Work".to_owned(),
        has_view: true,
        layout: Some(Layout::Pane {
            block_id: "t1".to_owned(),
        }),
        panes,
        focused: Some("t1".to_owned()),
        focus_missing: false,
        zoomed: None,
        term: host::AttachTerm::Xterm256Color,
        error: None,
        geometry: (800.0, 600.0, 8.0, 18.0),
        dividers: Vec::new(),
        resize_pending: false,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_runtime_host() -> RuntimeHost {
        RuntimeHost::with_executable(
            host::LocalConfig::default(),
            Arc::new(host::StdCommandRunner),
            host::LocalExecutable::Native,
        )
    }

    fn test_workspace() -> Workspace {
        Workspace::application(
            config::TerminalAppearance::default(),
            Some(crate::LocalHostSpec::native(host::LocalConfig::default())),
        )
    }

    fn test_local_window(
        scene: &Scene,
        endpoint: host::LocalEndpoint,
        runtime_identity: host::LinuxRuntimeIdentity,
        pane_worker: Option<TerminalWorker>,
    ) -> TabWindow {
        let mut pane = TabPane::new(scene);
        pane.queued = false;
        pane.worker = pane_worker;
        pane.rect = RexRect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        };
        let mut panes = BTreeMap::new();
        panes.insert("t1".to_owned(), pane);
        TabWindow {
            selection: SessionSelection::herdr_core("local", endpoint.name(), "tab:dev"),
            target: TabTarget::Local {
                host: test_runtime_host(),
                endpoint,
                runtime_identity,
                executable: "/usr/bin/herdr-core".to_owned(),
            },
            tab_address: "tab:dev".to_owned(),
            navigation: 1,
            cancellation: CancellationToken::new(),
            stream: None,
            refresh_in_flight: None,
            refresh_again: false,
            lifecycle: TabLifecycle::Live,
            started: Instant::now(),
            title: "Work / Dev".to_owned(),
            space_name: "Work".to_owned(),
            has_view: true,
            layout: Some(Layout::Pane {
                block_id: "t1".to_owned(),
            }),
            panes,
            focused: None,
            focus_missing: false,
            zoomed: None,
            term: host::AttachTerm::Xterm256Color,
            error: None,
            geometry: (800.0, 600.0, 8.0, 18.0),
            dividers: Vec::new(),
            resize_pending: false,
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejected_resize_stays_pending_until_worker_accepts() {
        let workspace = test_workspace();
        let scene = &workspace.scene;

        let snapshot = host::HostSnapshot::test_fixture_with_herdr_core(
            "Ubuntu",
            "boot-1",
            42,
            Vec::new(),
            host::HerdrCoreInventory::Unavailable,
        );
        let endpoint = snapshot.endpoint().clone();
        let runtime_id = snapshot.runtime().clone();
        *scene
            .runtime
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(crate::Published::new(
            crate::HostContext {
                host: test_runtime_host(),
                snapshot,
            },
            1,
        ));

        // Start a worker that exits immediately so its resize channel disconnects.
        let exiting_plan = session::HerdrCorePlan::attach_only(
            std::ffi::OsStr::new("/bin/sh"),
            vec![
                std::ffi::OsString::from("-c"),
                std::ffi::OsString::from("exit 0"),
            ],
        );
        let dead_worker = TerminalWorker::attach_herdr_core_with_metadata(
            &exiting_plan,
            terminal::PtyInput::Default,
            None,
            initial_grid(),
            0,
            PixelSize::new(640, 432),
            current_remote_clipboard_policy(&scene.runtime),
            current_default_colors(&scene.runtime),
            current_default_cursor_shape(&scene.runtime),
        )
        .expect("spawn short-lived worker");
        let deadline = Instant::now() + Duration::from_secs(5);
        while dead_worker
            .resize_with_metadata(initial_grid(), 1, PixelSize::new(640, 432))
            .is_ok()
        {
            assert!(
                Instant::now() < deadline,
                "expected exited worker to reject resize"
            );
            std::thread::yield_now();
        }

        let mut window = test_local_window(scene, endpoint, runtime_id, Some(dead_worker));
        window.resize_panes(scene);
        assert!(
            window.resize_pending,
            "rejected resize must schedule a retry"
        );
        assert!(
            window.panes["t1"].accepted_size.is_none(),
            "rejected resize must not record accepted_size"
        );

        // Replace with a live worker and run tick(); pending resize must now succeed.
        let live_plan = session::HerdrCorePlan::attach_only(
            std::ffi::OsStr::new("/bin/sh"),
            vec![
                std::ffi::OsString::from("-c"),
                std::ffi::OsString::from("sleep 10"),
            ],
        );
        let live_worker = TerminalWorker::attach_herdr_core_with_metadata(
            &live_plan,
            terminal::PtyInput::Default,
            None,
            initial_grid(),
            0,
            PixelSize::new(640, 432),
            current_remote_clipboard_policy(&scene.runtime),
            current_default_colors(&scene.runtime),
            current_default_cursor_shape(&scene.runtime),
        )
        .expect("spawn live worker");
        window.panes.get_mut("t1").expect("pane").worker = Some(live_worker);
        *lock(scene) = Some(window);

        tick(scene);

        let state = lock(scene);
        let window = state.as_ref().expect("window stays open");
        assert!(
            !window.resize_pending,
            "tick must clear resize_pending once resize succeeds"
        );
        assert!(
            window.panes["t1"].accepted_size.is_some(),
            "accepted_size must be recorded after resize succeeds"
        );
        drop(state);
        detach(scene);
    }

    #[test]
    fn a_closed_focused_pane_leaves_no_pane_focused_after_a_second_listing() {
        fn tab(panes: &[&str]) -> Tab {
            let pane = |id: &str| Layout::Pane {
                block_id: id.to_owned(),
            };
            Tab {
                address: "tab:dev".to_owned(),
                name: "Dev".to_owned(),
                space_name: "Work".to_owned(),
                layout: match panes {
                    [only] => pane(only),
                    [first, second] => Layout::Split {
                        split: Box::new(host::rex::Split {
                            split_id: "s1".to_owned(),
                            direction: host::rex::Direction::Horizontal,
                            ratio: 0.5,
                            before: pane(first),
                            after: pane(second),
                        }),
                    },
                    _ => unreachable!("one or two panes"),
                },
            }
        }

        let workspace = test_workspace();
        let scene = &workspace.scene;
        let snapshot = host::HostSnapshot::test_fixture_with_herdr_core(
            "Ubuntu",
            "boot-1",
            42,
            Vec::new(),
            host::HerdrCoreInventory::Unavailable,
        );
        let mut window = test_local_window(
            scene,
            snapshot.endpoint().clone(),
            snapshot.runtime().clone(),
            None,
        );
        window.has_view = false;
        let listing = Listing::default();
        let both = tab(&["t1", "t2"]);
        let without_t2 = tab(&["t1"]);

        window
            .apply_tab(scene, &both, &listing)
            .expect("first view");
        assert_eq!(window.focused.as_deref(), Some("t1"));
        window.focus(scene, "t2").expect("focus t2");

        // Missing once, then back: focus stays.
        assert!(window.focus_needs_confirmation(&without_t2));
        assert!(!window.focus_needs_confirmation(&both));
        window
            .apply_tab(scene, &both, &listing)
            .expect("t2 is back");
        assert_eq!(window.focused.as_deref(), Some("t2"));

        // Missing twice: it closed, and t1 must not take its keys.
        assert!(window.focus_needs_confirmation(&without_t2));
        assert!(!window.focus_needs_confirmation(&without_t2));
        for _ in 0..2 {
            window
                .apply_tab(scene, &without_t2, &listing)
                .expect("t2 closed");
            assert_eq!(window.focused, None);
            assert!(window.focused_input_pane().is_none());
        }

        window.focus(scene, "t1").expect("the user picks t1");
        assert!(window.focused_input_pane().is_some());
    }

    #[test]
    fn tick_rejects_local_tab_when_published_runtime_changes() {
        let workspace = test_workspace();
        let scene = &workspace.scene;

        let initial_snapshot = host::HostSnapshot::test_fixture_with_herdr_core(
            "Ubuntu",
            "boot-1",
            42,
            Vec::new(),
            host::HerdrCoreInventory::Unavailable,
        );
        let restarted_snapshot = host::HostSnapshot::test_fixture_with_herdr_core(
            "Ubuntu",
            "boot-2",
            42,
            Vec::new(),
            host::HerdrCoreInventory::Unavailable,
        );
        let endpoint = initial_snapshot.endpoint().clone();
        let stale_runtime = initial_snapshot.runtime().clone();

        // Tab targets boot-1 while the published local host already moved to boot-2.
        *scene
            .runtime
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(crate::Published::new(
            crate::HostContext {
                host: test_runtime_host(),
                snapshot: restarted_snapshot,
            },
            2,
        ));
        *lock(scene) = Some(test_local_window(scene, endpoint, stale_runtime, None));

        tick(scene);

        let state = lock(scene);
        let window = state.as_ref().expect("window reports restart error");
        assert!(
            window
                .error
                .as_deref()
                .is_some_and(|msg| msg.contains("restarted")),
            "expected restart error, got {:?}",
            window.error
        );
        drop(state);
        detach(scene);
    }
}
