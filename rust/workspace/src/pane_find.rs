//! Serialized per-scene active-pane Find for POSIX tmux 3.4+ sessions.
//!
//! Search queries stay in memory only and never enter logs, diagnostics,
//! persistence, or `WorkspaceEvent` payloads.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use host::{CancellationToken, TmuxFindError, TmuxFindMutation, TmuxFindState};

use super::{
    AttachRequest, AttachTarget, RemoteSessionIdentity, RuntimeHost, RuntimeRemoteHost,
    SessionKind, Workspace, WorkspaceContent, WorkspaceError, WorkspaceEvent, WorkspaceSnapshot,
    lock_live_navigation, scene,
};

/// Step direction within an active tmux Find session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaneFindDirection {
    Next,
    Previous,
}

impl PaneFindDirection {
    const fn mutation(self) -> TmuxFindMutation {
        match self {
            Self::Next => TmuxFindMutation::Next,
            Self::Previous => TmuxFindMutation::Previous,
        }
    }
}

/// Match state reported back to the UI for the active Find query.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PaneFindResult {
    #[default]
    Idle,
    Match {
        total: Option<u64>,
    },
    NoMatch,
}

impl From<TmuxFindState> for PaneFindResult {
    fn from(state: TmuxFindState) -> Self {
        match state {
            TmuxFindState::Match { total } => Self::Match { total },
            TmuxFindState::NoMatch => Self::NoMatch,
        }
    }
}

#[derive(Default)]
pub(crate) struct PaneFindQueue {
    running: bool,
    active_cancel: Option<CancellationToken>,
    pending_ends: VecDeque<FindTarget>,
    pending_search: Option<QueuedFindSearch>,
    pending_navigations: VecDeque<QueuedFindNavigation>,
    active_target: Option<ActiveFindTarget>,
}

struct ActiveFindTarget {
    presentation_id: u64,
    navigation_generation: u64,
    target: FindTarget,
}

struct QueuedFindSearch {
    presentation_id: u64,
    generation: u64,
    navigation_generation: u64,
    target: FindTarget,
    query: String,
}

struct QueuedFindNavigation {
    presentation_id: u64,
    generation: u64,
    navigation_generation: u64,
    target: FindTarget,
    direction: PaneFindDirection,
}

enum NextFindOperation {
    End(FindTarget),
    Search(QueuedFindSearch),
    Navigate(QueuedFindNavigation),
}

#[derive(Clone)]
enum FindTarget {
    LocalTmux {
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
        socket_name: Option<String>,
        session_name: String,
        identity: session::SessionIdentity,
        client: session::TmuxClientIdentity,
    },
    RemoteTmux {
        host: RuntimeRemoteHost,
        snapshot: Box<host::RemoteTmuxSnapshot>,
        socket_name: Option<String>,
        session_name: String,
        identity: session::SessionIdentity,
        client: session::TmuxClientIdentity,
    },
}

struct FindWorkerGuard<'a> {
    scene: &'a scene::Scene,
    armed: bool,
}

impl Drop for FindWorkerGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut queue = self
                .scene
                .pane_finds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.running = false;
            queue.active_cancel = None;
        }
    }
}

impl WorkspaceSnapshot {
    /// Whether the active view supports active-pane Find (POSIX tmux 3.4+).
    #[must_use]
    pub fn supports_pane_find(&self) -> bool {
        self.rex_window().is_none()
            && matches!(
                self.content(),
                WorkspaceContent::Terminal {
                    kind: SessionKind::Tmux,
                    ..
                }
            )
            && self.tmux_client_guard
    }
}

impl Workspace {
    /// Start or replace an active-pane Find search on `presentation_id`.
    ///
    /// Cancels any in-flight search, discards stale pending navigations, and
    /// coalesces rapid query changes to the latest query.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, the presentation is no longer
    /// an eligible tmux 3.4+ session, or the Find worker cannot be scheduled.
    pub fn search_active_pane(
        &self,
        presentation_id: u64,
        generation: u64,
        query: String,
    ) -> Result<(), WorkspaceError> {
        let _navigation = lock_live_navigation(&self.scene)?;
        if query.is_empty() || query.chars().any(char::is_control) {
            return Err(WorkspaceError::new("tmux could not search this pane."));
        }
        let (navigation_generation, target) = self.capture_find_target(presentation_id)?;
        let should_spawn = {
            let mut queue = self
                .scene
                .pane_finds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(cancel) = queue.active_cancel.as_ref() {
                cancel.cancel();
            }
            queue.pending_navigations.clear();
            if let Some(previous) = queue.active_target.take()
                && (previous.presentation_id != presentation_id
                    || previous.navigation_generation != navigation_generation)
            {
                queue.pending_ends.push_back(previous.target);
            }
            queue.active_target = Some(ActiveFindTarget {
                presentation_id,
                navigation_generation,
                target: target.clone(),
            });
            queue.pending_search = Some(QueuedFindSearch {
                presentation_id,
                generation,
                navigation_generation,
                target,
                query,
            });
            if queue.running {
                false
            } else {
                queue.running = true;
                true
            }
        };
        if should_spawn {
            spawn_pane_find_worker(&self.scene, Arc::new(execute_find))?;
        }
        Ok(())
    }

    /// Step to the next or previous match in the active tmux Find session.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, the presentation is no longer
    /// an eligible tmux 3.4+ session, or the Find worker cannot be scheduled.
    pub fn navigate_pane_find(
        &self,
        presentation_id: u64,
        generation: u64,
        direction: PaneFindDirection,
    ) -> Result<(), WorkspaceError> {
        let _navigation = lock_live_navigation(&self.scene)?;
        let (navigation_generation, target) = self.capture_find_target(presentation_id)?;
        let should_spawn = {
            let mut queue = self
                .scene
                .pane_finds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if queue.active_target.is_none() {
                queue.active_target = Some(ActiveFindTarget {
                    presentation_id,
                    navigation_generation,
                    target: target.clone(),
                });
            }
            queue.pending_navigations.push_back(QueuedFindNavigation {
                presentation_id,
                generation,
                navigation_generation,
                target,
                direction,
            });
            if queue.running {
                false
            } else {
                queue.running = true;
                true
            }
        };
        if should_spawn {
            spawn_pane_find_worker(&self.scene, Arc::new(execute_find))?;
        }
        Ok(())
    }

    /// End the active tmux Find session for this scene, cancelling any
    /// in-flight search and exiting copy mode on the latched pane.
    pub fn end_pane_find(&self) {
        let should_spawn = {
            let mut queue = self
                .scene
                .pane_finds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(cancel) = queue.active_cancel.as_ref() {
                cancel.cancel();
            }
            queue.pending_search = None;
            queue.pending_navigations.clear();
            if let Some(active) = queue.active_target.take() {
                queue.pending_ends.push_back(active.target);
            }
            if queue.running || queue.pending_ends.is_empty() {
                false
            } else {
                queue.running = true;
                true
            }
        };
        if should_spawn {
            let _ = spawn_pane_find_worker(&self.scene, Arc::new(execute_find));
        }
    }

    fn capture_find_target(
        &self,
        expected_presentation_id: u64,
    ) -> Result<(u64, FindTarget), WorkspaceError> {
        let WorkspaceContent::Terminal {
            session: session_name,
            kind,
            presentation_id,
            ..
        } = self
            .scene
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        else {
            return Err(WorkspaceError::new(
                "Find is available only in active tmux 3.4+ sessions.",
            ));
        };
        if kind != SessionKind::Tmux || presentation_id != expected_presentation_id {
            return Err(WorkspaceError::new("The attached tmux session changed."));
        }
        let navigation_generation = self.scene.navigation_generation.load(Ordering::Acquire);
        let target = self
            .capture_remote_find_target(presentation_id, &session_name)?
            .map_or_else(|| self.capture_local_find_target(), Ok)?;
        Ok((navigation_generation, target))
    }

    fn capture_remote_find_target(
        &self,
        presentation_id: u64,
        session_name: &str,
    ) -> Result<Option<FindTarget>, WorkspaceError> {
        let remote_active = self
            .scene
            .remote_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(active) = remote_active
            .as_ref()
            .filter(|active| active.presentation_id == presentation_id)
        else {
            return Ok(None);
        };
        let host_id = active.key.host_id.clone();
        let route_identity = active.key.route_identity.clone();
        let session_identity = active.key.session_identity.clone();
        let attached_tmux_client = active.attached_tmux_client.clone();
        drop(remote_active);

        let entries = self
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let context = entries
            .get(&host_id)
            .and_then(|entry| entry.context.as_ref())
            .filter(|context| context.snapshot.route_identity() == route_identity)
            .ok_or_else(|| WorkspaceError::new("Find lost its connection to tmux."))?;
        let unsupported = || WorkspaceError::new("Find requires tmux 3.4 or newer on this host.");
        let target = match session_identity {
            RemoteSessionIdentity::Tmux(identity) => FindTarget::RemoteTmux {
                host: context.host.clone(),
                snapshot: Box::new(context.snapshot.clone()),
                socket_name: None,
                session_name: session_name.to_owned(),
                identity,
                client: attached_tmux_client.ok_or_else(unsupported)?,
            },
            RemoteSessionIdentity::KwtTmux(identity) => FindTarget::RemoteTmux {
                host: context.host.clone(),
                snapshot: Box::new(context.snapshot.clone()),
                socket_name: Some("kwt".to_owned()),
                session_name: session_name.to_owned(),
                identity,
                client: attached_tmux_client.ok_or_else(unsupported)?,
            },
            RemoteSessionIdentity::ProtectedWorktree {
                selection,
                identity,
            } => FindTarget::RemoteTmux {
                host: context.host.clone(),
                snapshot: Box::new(context.snapshot.clone()),
                socket_name: selection.tmux_socket_name().map(str::to_owned),
                session_name: selection.session().to_owned(),
                identity,
                client: attached_tmux_client.ok_or_else(unsupported)?,
            },
            RemoteSessionIdentity::Herdr { .. } | RemoteSessionIdentity::Zellij(_) => {
                return Err(WorkspaceError::new(
                    "Find is available only in active tmux 3.4+ sessions.",
                ));
            }
        };
        Ok(Some(target))
    }

    fn capture_local_find_target(&self) -> Result<FindTarget, WorkspaceError> {
        let attachment = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = attachment.active().ok_or_else(|| {
            WorkspaceError::new("Find is available only in active tmux 3.4+ sessions.")
        })?;
        let request = active.request.clone();
        drop(attachment);

        local_find_target_from_request(request)
    }
}

/// Cancel any active Find state for `scene` when navigating away, detaching,
/// reconnecting, or closing the scene.
pub(crate) fn end_scene_find(scene: &scene::Scene) {
    let detached_cancel = {
        let mut queue = scene
            .pane_finds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cancel) = queue.active_cancel.as_ref() {
            cancel.cancel();
        }
        queue.pending_search = None;
        queue.pending_navigations.clear();
        if let Some(active) = queue.active_target.take() {
            if queue.running {
                queue.pending_ends.push_back(active.target);
                None
            } else {
                Some(active.target)
            }
        } else {
            None
        }
    };
    if let Some(target) = detached_cancel {
        let _ = scene.runtime.refresh_runtime.spawn(
            "ghosthub-pane-find-cancel",
            Box::new(move || {
                let _ = execute_find(
                    &target,
                    &TmuxFindMutation::Cancel,
                    &CancellationToken::new(),
                );
            }),
        );
    }
}

fn unsupported_tmux() -> WorkspaceError {
    WorkspaceError::new("Find requires tmux 3.4 or newer on this host.")
}

fn local_find_target_from_request(request: AttachRequest) -> Result<FindTarget, WorkspaceError> {
    let missing_identity = || WorkspaceError::new("The attached tmux session changed.");
    match request.target {
        AttachTarget::Tmux(identity) => {
            let attached = request.attached_tmux_client.ok_or_else(missing_identity)?;
            if attached.session() != &identity {
                return Err(WorkspaceError::new("The attached tmux session changed."));
            }
            let (session, client) = attached.into_parts();
            Ok(FindTarget::LocalTmux {
                host: request.host,
                endpoint: request.endpoint,
                runtime: request.runtime,
                socket_name: None,
                session_name: request.name,
                identity: session,
                client: client.ok_or_else(unsupported_tmux)?,
            })
        }
        AttachTarget::DiscoveredWorktree {
            session_name,
            identity,
            ..
        } => {
            let attached = request.attached_tmux_client.ok_or_else(missing_identity)?;
            if attached.session() != &identity {
                return Err(WorkspaceError::new("The attached tmux session changed."));
            }
            let (session, client) = attached.into_parts();
            Ok(FindTarget::LocalTmux {
                host: request.host,
                endpoint: request.endpoint,
                runtime: request.runtime,
                socket_name: None,
                session_name,
                identity: session,
                client: client.ok_or_else(unsupported_tmux)?,
            })
        }
        AttachTarget::Worktree {
            session_name,
            tmux_socket_name,
            ..
        }
        | AttachTarget::DirectoryWorkspace {
            session_name,
            tmux_socket_name,
            ..
        } => {
            let (identity, client) = request
                .attached_tmux_client
                .ok_or_else(missing_identity)?
                .into_parts();
            Ok(FindTarget::LocalTmux {
                host: request.host,
                endpoint: request.endpoint,
                runtime: request.runtime,
                socket_name: tmux_socket_name,
                session_name,
                identity,
                client: client.ok_or_else(unsupported_tmux)?,
            })
        }
        AttachTarget::ProtectedWorktree {
            session_name,
            tmux_socket_name,
            ..
        } => {
            let (identity, client) = request
                .attached_tmux_client
                .ok_or_else(missing_identity)?
                .into_parts();
            Ok(FindTarget::LocalTmux {
                host: request.host,
                endpoint: request.endpoint,
                runtime: request.runtime,
                socket_name: Some(tmux_socket_name),
                session_name,
                identity,
                client: client.ok_or_else(unsupported_tmux)?,
            })
        }
        AttachTarget::Herdr { .. } | AttachTarget::Zellij { .. } => Err(WorkspaceError::new(
            "Find is available only in active tmux 3.4+ sessions.",
        )),
    }
}

fn spawn_pane_find_worker<F>(scene: &Arc<scene::Scene>, run: Arc<F>) -> Result<(), WorkspaceError>
where
    F: Fn(
            &FindTarget,
            &TmuxFindMutation,
            &CancellationToken,
        ) -> Result<Option<TmuxFindState>, TmuxFindError>
        + Send
        + Sync
        + 'static,
{
    let task_scene = Arc::clone(scene);
    if let Err(error) = scene.runtime.refresh_runtime.spawn(
        "ghosthub-pane-find",
        Box::new(move || {
            drain_pane_find_queue(&task_scene, |target, mutation, cancellation| {
                run(target, mutation, cancellation)
            });
        }),
    ) {
        let mut queue = scene
            .pane_finds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue.running = false;
        queue.active_cancel = None;
        queue.pending_search = None;
        queue.pending_navigations.clear();
        queue.pending_ends.clear();
        return Err(WorkspaceError::new(format!(
            "Could not start Find: {error}"
        )));
    }
    Ok(())
}

fn drain_pane_find_queue<F>(scene: &Arc<scene::Scene>, mut run: F)
where
    F: FnMut(
        &FindTarget,
        &TmuxFindMutation,
        &CancellationToken,
    ) -> Result<Option<TmuxFindState>, TmuxFindError>,
{
    let mut guard = FindWorkerGuard { scene, armed: true };
    loop {
        let (operation, cancel) = {
            let mut queue = scene
                .pane_finds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = if let Some(target) = queue.pending_ends.pop_front() {
                Some(NextFindOperation::End(target))
            } else if let Some(search) = queue.pending_search.take() {
                Some(NextFindOperation::Search(search))
            } else {
                queue
                    .pending_navigations
                    .pop_front()
                    .map(NextFindOperation::Navigate)
            };
            let Some(operation) = next else {
                queue.running = false;
                queue.active_cancel = None;
                guard.armed = false;
                break;
            };
            let cancel = CancellationToken::new();
            queue.active_cancel = match &operation {
                NextFindOperation::End(_) => None,
                NextFindOperation::Search(_) | NextFindOperation::Navigate(_) => {
                    Some(cancel.clone())
                }
            };
            (operation, cancel)
        };

        match operation {
            NextFindOperation::End(target) => {
                let _ = run(
                    &target,
                    &TmuxFindMutation::Cancel,
                    &CancellationToken::new(),
                );
            }
            NextFindOperation::Search(item) => {
                if scene.closed.load(Ordering::Acquire)
                    || scene.navigation_generation.load(Ordering::Acquire)
                        != item.navigation_generation
                {
                    continue;
                }
                let mutation = TmuxFindMutation::Search(item.query);
                let result = run(&item.target, &mutation, &cancel);
                publish_find_result(
                    scene,
                    item.presentation_id,
                    item.generation,
                    item.navigation_generation,
                    &cancel,
                    result,
                );
            }
            NextFindOperation::Navigate(item) => {
                if scene.closed.load(Ordering::Acquire)
                    || scene.navigation_generation.load(Ordering::Acquire)
                        != item.navigation_generation
                {
                    continue;
                }
                let mutation = item.direction.mutation();
                let result = run(&item.target, &mutation, &cancel);
                publish_find_result(
                    scene,
                    item.presentation_id,
                    item.generation,
                    item.navigation_generation,
                    &cancel,
                    result,
                );
            }
        }
    }
}

fn publish_find_result(
    scene: &Arc<scene::Scene>,
    presentation_id: u64,
    generation: u64,
    navigation_generation: u64,
    cancel: &CancellationToken,
    result: Result<Option<TmuxFindState>, TmuxFindError>,
) {
    if cancel.is_cancelled()
        || scene.closed.load(Ordering::Acquire)
        || scene.navigation_generation.load(Ordering::Acquire) != navigation_generation
    {
        return;
    }
    let event_result = match result {
        Ok(Some(state)) => Ok(PaneFindResult::from(state)),
        Ok(None) => return,
        Err(error) => {
            let mut queue = scene
                .pane_finds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if queue
                .active_target
                .as_ref()
                .is_some_and(|active| active.presentation_id == presentation_id)
            {
                let target = queue.active_target.take().map(|active| active.target);
                if let Some(target) = target
                    && matches!(
                        error.kind(),
                        host::TmuxFindFailureKind::Command
                            | host::TmuxFindFailureKind::MalformedState
                    )
                {
                    queue.pending_ends.push_back(target);
                }
            }
            Err(error.message().to_owned())
        }
    };
    scene::push_operation_event(
        scene,
        WorkspaceEvent::PaneFindFinished {
            presentation_id,
            generation,
            result: event_result,
        },
    );
}

fn execute_find(
    target: &FindTarget,
    mutation: &TmuxFindMutation,
    cancellation: &CancellationToken,
) -> Result<Option<TmuxFindState>, TmuxFindError> {
    match target {
        FindTarget::LocalTmux {
            host,
            endpoint,
            runtime,
            socket_name,
            session_name,
            identity,
            client,
        } => host.find_in_tmux_pane(
            endpoint,
            runtime,
            socket_name.as_deref(),
            session_name,
            identity,
            client,
            mutation,
            cancellation,
        ),
        FindTarget::RemoteTmux {
            host,
            snapshot,
            socket_name,
            session_name,
            identity,
            client,
        } => host.find_in_tmux_pane(
            snapshot,
            socket_name.as_deref(),
            session_name,
            identity,
            client,
            mutation,
            cancellation,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Appearance, HostItem, WorkspaceSnapshot};

    #[test]
    fn supports_pane_find_only_for_guarded_tmux_sessions() {
        let make = |kind: SessionKind, guard: bool| {
            let mut snapshot = WorkspaceSnapshot::shell(Appearance::default(), Vec::new());
            snapshot.content = WorkspaceContent::Terminal {
                host_id: "local".into(),
                endpoint: "Linux".into(),
                session: "work".into(),
                kind,
                presentation_id: 1,
                surface: Arc::new(crate::SurfaceStore::new(surface::SurfaceFrame::blank(
                    1,
                    crate::GridSize::new(80, 24).expect("valid grid"),
                ))),
            };
            snapshot.tmux_client_guard = guard;
            snapshot
        };
        assert!(make(SessionKind::Tmux, true).supports_pane_find());
        assert!(!make(SessionKind::Tmux, false).supports_pane_find());
        assert!(!make(SessionKind::Herdr, true).supports_pane_find());
        assert!(!make(SessionKind::Zellij, true).supports_pane_find());
        assert!(!make(SessionKind::Rex, true).supports_pane_find());

        let shell = WorkspaceSnapshot::shell(Appearance::default(), Vec::<HostItem>::new());
        assert!(!shell.supports_pane_find());
    }

    #[test]
    fn search_rejects_shell_without_active_tmux_session() {
        let workspace =
            Workspace::preview(WorkspaceSnapshot::shell(Appearance::default(), Vec::new()));
        assert!(!workspace.snapshot().supports_pane_find());
        let error = workspace
            .search_active_pane(1, 1, "needle".into())
            .unwrap_err();
        assert!(error.to_string().contains("tmux 3.4+"));
    }

    #[test]
    fn find_queue_runs_pending_end_before_search_and_coalesces_navigations_in_order() {
        let workspace =
            Workspace::preview(WorkspaceSnapshot::shell(Appearance::default(), Vec::new()));
        let snapshot = host::HostSnapshot::test_fixture("Ubuntu", "boot-id", 42, Vec::new());
        let dummy_target = FindTarget::LocalTmux {
            host: host::LocalHost::wsl(
                host::LocalConfig::with_distro("Ubuntu").expect("valid WSL config"),
                Arc::new(host::StdCommandRunner) as crate::SharedCommandRunner,
                host::WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe")
                    .expect("absolute WSL path"),
            ),
            endpoint: snapshot.endpoint().clone(),
            runtime: snapshot.runtime().clone(),
            socket_name: None,
            session_name: "work".into(),
            identity: session::SessionIdentity::new(42, "$1", 100),
            client: session::TmuxClientIdentity::new(99, 101, "/dev/pts/1"),
        };
        let nav = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);
        {
            let mut queue = workspace
                .scene
                .pane_finds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.running = true;
            queue.pending_ends.push_back(dummy_target.clone());
            queue.pending_search = Some(QueuedFindSearch {
                presentation_id: 7,
                generation: 2,
                navigation_generation: nav,
                target: dummy_target.clone(),
                query: "latest".into(),
            });
            queue.pending_navigations.push_back(QueuedFindNavigation {
                presentation_id: 7,
                generation: 2,
                navigation_generation: nav,
                target: dummy_target.clone(),
                direction: PaneFindDirection::Next,
            });
            queue.pending_navigations.push_back(QueuedFindNavigation {
                presentation_id: 7,
                generation: 2,
                navigation_generation: nav,
                target: dummy_target,
                direction: PaneFindDirection::Previous,
            });
        }

        let mut seen = Vec::new();
        drain_pane_find_queue(&workspace.scene, |_, mutation, _| {
            seen.push(mutation.clone());
            match mutation {
                TmuxFindMutation::Cancel => Ok(None),
                _ => Ok(Some(TmuxFindState::Match { total: Some(2) })),
            }
        });

        assert_eq!(
            seen,
            vec![
                TmuxFindMutation::Cancel,
                TmuxFindMutation::Search("latest".into()),
                TmuxFindMutation::Next,
                TmuxFindMutation::Previous,
            ]
        );
        let (events, _) = workspace.drain_events();
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|event| matches!(
            event,
            WorkspaceEvent::PaneFindFinished {
                presentation_id: 7,
                generation: 2,
                result: Ok(PaneFindResult::Match { total: Some(2) }),
            }
        )));
    }
}
