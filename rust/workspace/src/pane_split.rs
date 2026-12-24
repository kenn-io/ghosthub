use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use host::{CancellationToken, PaneSplitDirection};

use super::{
    AttachRequest, AttachTarget, RemoteSessionIdentity, RuntimeHost, RuntimeRemoteHost,
    SessionKind, Workspace, WorkspaceContent, WorkspaceError, WorkspaceEvent, WorkspaceSnapshot,
    lock_live_navigation, scene,
};

#[derive(Default)]
pub(crate) struct PaneSplitQueue {
    running: bool,
    pending: VecDeque<QueuedPaneSplit>,
}

struct QueuedPaneSplit {
    navigation_generation: u64,
    presentation_id: u64,
    target: SplitTarget,
    direction: PaneSplitDirection,
}

#[derive(Clone)]
pub(crate) enum SplitTarget {
    LocalTmux {
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
        socket_name: Option<String>,
        session_name: String,
        identity: session::SessionIdentity,
        client: session::TmuxClientIdentity,
    },
    LocalHerdr {
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
        executable: String,
        socket_path: String,
    },
    RemoteTmux {
        host: RuntimeRemoteHost,
        snapshot: host::RemoteTmuxSnapshot,
        socket_name: Option<String>,
        session_name: String,
        identity: session::SessionIdentity,
        client: session::TmuxClientIdentity,
    },
    RemoteHerdr {
        host: RuntimeRemoteHost,
        snapshot: host::RemoteTmuxSnapshot,
        executable: String,
        socket_path: String,
    },
}

struct QueueWorkerGuard<'a> {
    scene: &'a scene::Scene,
    armed: bool,
}

impl Drop for QueueWorkerGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.scene
                .pane_splits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .running = false;
        }
    }
}

impl WorkspaceSnapshot {
    /// Whether the active content supports Split Right / Split Down actions.
    #[must_use]
    pub fn supports_pane_split(&self) -> bool {
        if let Some(rex) = self.rex_window() {
            return !rex.read_only
                && rex.error.is_none()
                && rex.panes.iter().any(|pane| pane.focused);
        }
        match self.content() {
            WorkspaceContent::Terminal {
                kind: SessionKind::Herdr,
                host_id,
                ..
            } => self
                .hosts()
                .iter()
                .any(|host| host.id() == host_id && host.herdr_pane_split()),
            WorkspaceContent::Terminal {
                kind: SessionKind::Tmux,
                ..
            } => self.tmux_client_guard,
            _ => false,
        }
    }
}

impl Workspace {
    /// Split the active pane in the currently displayed tmux, Herdr TUI, or
    /// Rex session. Queues tmux and Herdr split requests in FIFO order per
    /// scene attachment so rapid requests never reorder off the UI thread,
    /// and reports asynchronous failures through `WorkspaceEvent::Error`.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, no split-capable session is
    /// active, the attached tmux session identity is unavailable, or the split
    /// worker cannot be scheduled.
    pub fn split_active_pane(&self, direction: PaneSplitDirection) -> Result<(), WorkspaceError> {
        if let Some(rex) = self.snapshot().rex_window()
            && rex.error.is_none()
            && let Some(pane) = rex.panes.iter().find(|pane| pane.focused)
        {
            if rex.read_only {
                return Err(crate::herdr_tab::read_only_error());
            }
            return self
                .split_rex_pane(pane.presentation_id, direction == PaneSplitDirection::Down);
        }

        let _navigation = lock_live_navigation(&self.scene)?;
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
                "Open a tmux, Herdr, or Rex session to split a pane.",
            ));
        };
        if kind == SessionKind::Zellij {
            return Err(WorkspaceError::new(
                "Zellij sessions manage pane splits inside Zellij.",
            ));
        }
        if kind == SessionKind::HerdrCore {
            return Err(crate::herdr_tab::read_only_error());
        }

        let navigation_generation = self.scene.navigation_generation.load(Ordering::Acquire);
        let target = self
            .capture_remote_split_target(presentation_id, &session_name)?
            .map_or_else(|| self.capture_local_split_target(), Ok)?;

        enqueue_pane_split(
            &self.scene,
            QueuedPaneSplit {
                navigation_generation,
                presentation_id,
                target,
                direction,
            },
        )
    }

    pub(crate) fn capture_remote_split_target(
        &self,
        presentation_id: u64,
        session_name: &str,
    ) -> Result<Option<SplitTarget>, WorkspaceError> {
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
        let attached_tmux_client = active
            .attached_tmux_client
            .as_ref()
            .and_then(|attached| attached.client().cloned());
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
            .ok_or_else(|| {
                WorkspaceError::new("Remote host connection changed. Reconnect and try again.")
            })?;
        let missing_client = || {
            WorkspaceError::new(
                "The attached tmux client identity is unavailable. Reconnect and try again.",
            )
        };
        let target = match session_identity {
            RemoteSessionIdentity::Tmux(identity) => SplitTarget::RemoteTmux {
                host: context.host.clone(),
                snapshot: context.snapshot.clone(),
                socket_name: None,
                session_name: session_name.to_owned(),
                identity,
                client: attached_tmux_client.ok_or_else(missing_client)?,
            },
            RemoteSessionIdentity::KwtTmux(identity) => SplitTarget::RemoteTmux {
                host: context.host.clone(),
                snapshot: context.snapshot.clone(),
                socket_name: Some("kwt".to_owned()),
                session_name: session_name.to_owned(),
                identity,
                client: attached_tmux_client.ok_or_else(missing_client)?,
            },
            RemoteSessionIdentity::ProtectedWorktree {
                selection,
                identity,
            } => SplitTarget::RemoteTmux {
                host: context.host.clone(),
                snapshot: context.snapshot.clone(),
                socket_name: selection.tmux_socket_name().map(str::to_owned),
                session_name: selection.session().to_owned(),
                identity,
                client: attached_tmux_client.ok_or_else(missing_client)?,
            },
            RemoteSessionIdentity::Herdr { socket_path, .. } => {
                let executable = context
                    .snapshot
                    .herdr()
                    .executable()
                    .ok_or_else(|| WorkspaceError::new("Herdr is unavailable on this remote host"))?
                    .to_owned();
                SplitTarget::RemoteHerdr {
                    host: context.host.clone(),
                    snapshot: context.snapshot.clone(),
                    executable,
                    socket_path,
                }
            }
            RemoteSessionIdentity::HerdrCore(_) => {
                return Err(crate::herdr_tab::read_only_error());
            }
            RemoteSessionIdentity::Zellij(_) => {
                return Err(WorkspaceError::new(
                    "Zellij sessions manage pane splits inside Zellij.",
                ));
            }
        };
        Ok(Some(target))
    }

    pub(crate) fn capture_local_split_target(&self) -> Result<SplitTarget, WorkspaceError> {
        let attachment = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = attachment.active().ok_or_else(|| {
            WorkspaceError::new("Open a tmux, Herdr, or Rex session to split a pane.")
        })?;
        let request = active.request.clone();
        drop(attachment);

        local_split_target_from_request(request)
    }
}

fn unsupported_tmux() -> WorkspaceError {
    WorkspaceError::new("Split Right and Split Down need tmux 3.4 or newer on this host.")
}

#[allow(
    clippy::too_many_lines,
    reason = "Maps every local AttachTarget variant to its split capability or refusal."
)]
fn local_split_target_from_request(request: AttachRequest) -> Result<SplitTarget, WorkspaceError> {
    let missing_identity = || {
        WorkspaceError::new(
            "The attached tmux client identity is unavailable. Reconnect and try again.",
        )
    };
    match request.target {
        AttachTarget::Tmux(identity) => {
            let attached = request.attached_tmux_client.ok_or_else(missing_identity)?;
            if attached.session() != &identity {
                return Err(WorkspaceError::new("The attached tmux session changed."));
            }
            let (session, client) = attached.into_parts();
            Ok(SplitTarget::LocalTmux {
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
            Ok(SplitTarget::LocalTmux {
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
            Ok(SplitTarget::LocalTmux {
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
            Ok(SplitTarget::LocalTmux {
                host: request.host,
                endpoint: request.endpoint,
                runtime: request.runtime,
                socket_name: Some(tmux_socket_name),
                session_name,
                identity,
                client: client.ok_or_else(unsupported_tmux)?,
            })
        }
        AttachTarget::Herdr {
            executable,
            socket_path,
            ..
        } => Ok(SplitTarget::LocalHerdr {
            host: request.host,
            endpoint: request.endpoint,
            runtime: request.runtime,
            executable,
            socket_path,
        }),
        AttachTarget::Zellij { .. } => Err(WorkspaceError::new(
            "Zellij sessions manage pane splits inside Zellij.",
        )),
        AttachTarget::HerdrCore { .. } => Err(crate::herdr_tab::read_only_error()),
    }
}

fn enqueue_pane_split(
    scene: &Arc<scene::Scene>,
    item: QueuedPaneSplit,
) -> Result<(), WorkspaceError> {
    enqueue_pane_split_with_runner(scene, item, Arc::new(execute_split))
}

fn enqueue_pane_split_with_runner<F>(
    scene: &Arc<scene::Scene>,
    item: QueuedPaneSplit,
    run: Arc<F>,
) -> Result<(), WorkspaceError>
where
    F: Fn(SplitTarget, PaneSplitDirection, &CancellationToken) -> Result<(), String>
        + Send
        + Sync
        + 'static,
{
    let should_spawn = {
        let mut queue = scene
            .pane_splits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue.pending.retain(|queued| {
            queued.navigation_generation == item.navigation_generation
                && queued.presentation_id == item.presentation_id
        });
        queue.pending.push_back(item);
        if queue.running {
            false
        } else {
            queue.running = true;
            true
        }
    };
    if !should_spawn {
        return Ok(());
    }
    let task_scene = Arc::clone(scene);
    if let Err(error) = scene.runtime.refresh_runtime.spawn(
        "ghosthub-pane-split",
        Box::new(move || {
            drain_pane_split_queue(&task_scene, |target, direction, cancellation| {
                run(target, direction, cancellation)
            });
        }),
    ) {
        let mut queue = scene
            .pane_splits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue.running = false;
        queue.pending.clear();
        return Err(WorkspaceError::new(format!(
            "Could not start pane split: {error}"
        )));
    }
    Ok(())
}

fn drain_pane_split_queue<F>(scene: &Arc<scene::Scene>, mut run: F)
where
    F: FnMut(SplitTarget, PaneSplitDirection, &CancellationToken) -> Result<(), String>,
{
    let mut guard = QueueWorkerGuard { scene, armed: true };
    loop {
        let next = {
            let mut queue = scene
                .pane_splits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(item) = queue.pending.pop_front() else {
                queue.running = false;
                guard.armed = false;
                break;
            };
            item
        };
        if scene.closed.load(Ordering::Acquire)
            || scene.navigation_generation.load(Ordering::Acquire) != next.navigation_generation
        {
            continue;
        }
        let cancellation = CancellationToken::new();
        let result = run(next.target, next.direction, &cancellation);
        if let Err(message) = result
            && !scene.closed.load(Ordering::Acquire)
            && scene.navigation_generation.load(Ordering::Acquire) == next.navigation_generation
        {
            scene::push_operation_event(scene, WorkspaceEvent::Error(message));
        }
    }
}

fn execute_split(
    target: SplitTarget,
    direction: PaneSplitDirection,
    cancellation: &CancellationToken,
) -> Result<(), String> {
    match target {
        SplitTarget::LocalTmux {
            host,
            endpoint,
            runtime,
            socket_name,
            session_name,
            identity,
            client,
        } => host
            .split_tmux_pane(
                &endpoint,
                &runtime,
                socket_name.as_deref(),
                &session_name,
                &identity,
                &client,
                direction,
                cancellation,
            )
            .map_err(|error| error.to_string()),
        SplitTarget::LocalHerdr {
            host,
            endpoint,
            runtime,
            executable,
            socket_path,
        } => host
            .split_herdr_pane(
                &endpoint,
                &runtime,
                &executable,
                &socket_path,
                direction,
                cancellation,
            )
            .map_err(|error| error.to_string()),
        SplitTarget::RemoteTmux {
            host,
            snapshot,
            socket_name,
            session_name,
            identity,
            client,
        } => host
            .split_tmux_pane(
                &snapshot,
                socket_name.as_deref(),
                &session_name,
                &identity,
                &client,
                direction,
                cancellation,
            )
            .map_err(|error| error.to_string()),
        SplitTarget::RemoteHerdr {
            host,
            snapshot,
            executable,
            socket_path,
        } => host
            .split_herdr_pane(
                &snapshot,
                &executable,
                &socket_path,
                direction,
                cancellation,
            )
            .map_err(|error| error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use super::*;
    use crate::{
        ActiveAttachment, Appearance, AttachTerm, HostItem, PumpTask, RefreshRuntime, RefreshTask,
        RetainedPresentation, RetainedPresentations, SystemLocalDiscovery, WorkspaceSnapshot,
    };

    struct CountingThreadRefreshRuntime {
        spawns: AtomicUsize,
        handles: Mutex<Vec<std::thread::JoinHandle<()>>>,
    }

    impl CountingThreadRefreshRuntime {
        fn new() -> Self {
            Self {
                spawns: AtomicUsize::new(0),
                handles: Mutex::new(Vec::new()),
            }
        }

        fn join_all(&self) {
            let handles = std::mem::take(&mut *self.handles.lock().unwrap());
            for handle in handles {
                handle.join().unwrap();
            }
        }
    }

    impl RefreshRuntime for CountingThreadRefreshRuntime {
        fn spawn(&self, name: &str, task: RefreshTask) -> std::io::Result<()> {
            self.spawns.fetch_add(1, Ordering::AcqRel);
            let handle = std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(task)?;
            self.handles.lock().unwrap().push(handle);
            Ok(())
        }

        fn spawn_after(
            &self,
            _name: &str,
            _delay: Duration,
            _cancellation: CancellationToken,
            _task: RefreshTask,
        ) -> std::io::Result<()> {
            Ok(())
        }

        fn start_pump(
            &self,
            _name: &str,
            _interval: Duration,
            _tick: PumpTask,
        ) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn local_request(
        target: AttachTarget,
        attached_tmux_client: Option<session::AttachedTmuxClient>,
    ) -> AttachRequest {
        let snapshot = host::HostSnapshot::test_fixture("Ubuntu", "boot-id", 42, Vec::new());
        AttachRequest {
            host_id: "wsl".to_owned(),
            host: host::LocalHost::wsl(
                host::LocalConfig::with_distro("Ubuntu").expect("valid WSL config"),
                Arc::new(host::StdCommandRunner) as crate::SharedCommandRunner,
                host::WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe")
                    .expect("absolute WSL path"),
            ),
            endpoint: snapshot.endpoint().clone(),
            runtime: snapshot.runtime().clone(),
            target,
            attached_tmux_client,
            exact_worktree_attach: false,
            attach_only: false,
            name: "work".to_owned(),
            inventory_generation: 1,
        }
    }

    fn test_attached_client(
        identity: session::SessionIdentity,
        client_pid: u32,
        tty: &str,
    ) -> session::AttachedTmuxClient {
        session::AttachedTmuxClient::new(
            identity,
            session::TmuxClientIdentity::new(client_pid, 1_700_000_500, tty),
        )
    }

    #[test]
    fn herdr_splits_require_a_host_herdr_that_can_split() {
        let snapshot_with = |pane_split: bool| {
            let mut host = HostItem::ssh(
                "ssh:studio",
                "Studio",
                "studio.example",
                crate::HostConnectionState::Ready,
                Vec::new(),
                None,
            );
            crate::apply_herdr_inventory(
                &mut host,
                &host::HerdrInventory::Available {
                    executable: "/usr/bin/herdr".to_owned(),
                    sessions: vec![session::HerdrSessionRecord::new(
                        "notes",
                        false,
                        session::HerdrSessionState::Running,
                        "/tmp/notes",
                        "/tmp/notes/herdr.sock",
                    )],
                    pane_split,
                },
            );
            WorkspaceSnapshot {
                revision: 0,
                appearance: Appearance::default(),
                content: WorkspaceContent::Terminal {
                    host_id: "ssh:studio".to_owned(),
                    endpoint: "studio.example".to_owned(),
                    session: "notes".to_owned(),
                    kind: SessionKind::Herdr,
                    presentation_id: 1,
                    surface: Arc::new(crate::SurfaceStore::new(surface::SurfaceFrame::blank(
                        1,
                        crate::GridSize::new(80, 24).expect("valid grid"),
                    ))),
                },
                hosts: vec![host],
                selected_host: None,
                notice: None,
                active_selection: Some(crate::SessionSelection::herdr(
                    "ssh:studio",
                    "studio.example",
                    "notes",
                )),
                retained_selections: Vec::new(),
                rex_window: None,
                tmux_client_guard: false,
                local_t3: None,
                t3_watched_threads: Vec::new(),
                unwatched_t3_attention_count: 0,
            }
        };
        assert!(snapshot_with(true).supports_pane_split());
        // Herdr before 0.8.0 attaches normally but keeps the split keys.
        assert!(!snapshot_with(false).supports_pane_split());
    }

    #[test]
    fn split_active_pane_rejects_shell_without_active_session() {
        let workspace = Workspace::preview(WorkspaceSnapshot::shell(
            Appearance::default(),
            vec![HostItem::ssh(
                "ssh:studio",
                "Studio",
                "studio.example",
                crate::HostConnectionState::Disconnected,
                Vec::new(),
                None,
            )],
        ));
        assert!(!workspace.snapshot().supports_pane_split());
        let err = workspace
            .split_active_pane(PaneSplitDirection::Right)
            .expect_err("split without active session must fail");
        assert!(err.to_string().contains("Open a tmux, Herdr, or Rex"));
    }

    #[test]
    fn local_kwt_named_and_protected_worktrees_require_and_preserve_session_identity() {
        let identity = session::SessionIdentity::new(777, "$9", 1_700_000_123);
        let attached = test_attached_client(identity.clone(), 4242, "/dev/pts/4");
        let named_worktree = AttachTarget::Worktree {
            repository: "example.com/team/repo".to_owned(),
            registration_fingerprint: "fp".to_owned(),
            path: "/work/repo/topic".to_owned(),
            generation: "gen-1".to_owned(),
            session_name: "repo-topic".to_owned(),
            tmux_socket_name: Some("kwt".to_owned()),
        };
        let protected_worktree = AttachTarget::ProtectedWorktree {
            repository: "example.com/team/repo".to_owned(),
            project_path: "/work/repo".to_owned(),
            registration_fingerprint: "fp".to_owned(),
            path: "/work/repo/pr-1".to_owned(),
            generation: "gen-2".to_owned(),
            session_name: "repo-pr-1".to_owned(),
            tmux_socket_name: "kwt-protected-pr-1".to_owned(),
        };
        let directory = AttachTarget::DirectoryWorkspace {
            path: "/work/logs".to_owned(),
            session_name: "logs".to_owned(),
            tmux_socket_name: Some("kwt".to_owned()),
        };

        for (target, expected_socket) in [
            (named_worktree, "kwt"),
            (protected_worktree, "kwt-protected-pr-1"),
            (directory, "kwt"),
        ] {
            let err = local_split_target_from_request(local_request(target.clone(), None))
                .err()
                .expect("unknown client identity must fail closed");
            assert!(err.to_string().contains("identity is unavailable"));

            let pre_guard = session::AttachedTmuxClient::without_client_guard(identity.clone());
            let err =
                local_split_target_from_request(local_request(target.clone(), Some(pre_guard)))
                    .err()
                    .expect("tmux without exact client guards must fail closed");
            assert!(err.to_string().contains("tmux 3.4 or newer"));

            let resolved =
                local_split_target_from_request(local_request(target, Some(attached.clone())))
                    .expect("captured identity resolves split target");
            match resolved {
                SplitTarget::LocalTmux {
                    socket_name,
                    identity: resolved_identity,
                    client: resolved_client,
                    ..
                } => {
                    assert_eq!(socket_name.as_deref(), Some(expected_socket));
                    assert_eq!(resolved_identity, identity);
                    assert_eq!(resolved_client, *attached.client().expect("exact client"));
                }
                _ => panic!("expected LocalTmux split target"),
            }
        }

        let standalone_err = local_split_target_from_request(local_request(
            AttachTarget::Tmux(identity.clone()),
            None,
        ))
        .err()
        .expect("standalone tmux without client identity must fail closed");
        assert!(
            standalone_err
                .to_string()
                .contains("identity is unavailable")
        );

        let wrong_session = session::SessionIdentity::new(777, "$99", 1_700_000_999);
        let mismatched_err = local_split_target_from_request(local_request(
            AttachTarget::Tmux(identity),
            Some(test_attached_client(wrong_session, 4242, "/dev/pts/4")),
        ))
        .err()
        .expect("mismatched session identity must fail closed");
        assert!(mismatched_err.to_string().contains("session changed"));
    }

    #[test]
    fn pane_split_queue_runs_overlapping_requests_in_fifo_order_and_skips_stale_navigation() {
        let refresh = Arc::new(CountingThreadRefreshRuntime::new());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            Arc::clone(&refresh) as Arc<dyn RefreshRuntime>,
        );
        let scene = Arc::clone(&workspace.scene);
        scene.navigation_generation.store(5, Ordering::Release);

        let make_item = |generation: u64, direction: PaneSplitDirection| {
            let identity = session::SessionIdentity::new(500, "$1", 1_700_000_000);
            let target = local_split_target_from_request(local_request(
                AttachTarget::Tmux(identity.clone()),
                Some(test_attached_client(identity, 5001, "/dev/pts/1")),
            ))
            .expect("valid target");
            QueuedPaneSplit {
                navigation_generation: generation,
                presentation_id: 1,
                target,
                direction,
            }
        };

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let observed = Arc::new(Mutex::new(Vec::new()));
        let observed_worker = Arc::clone(&observed);
        let runner = Arc::new(
            move |_target: SplitTarget,
                  direction: PaneSplitDirection,
                  _cancel: &CancellationToken| {
                started_tx.send(direction).unwrap();
                if direction == PaneSplitDirection::Right {
                    release_rx.lock().unwrap().recv().unwrap();
                }
                observed_worker.lock().unwrap().push(direction);
                Ok(())
            },
        );

        // First request spawns the single worker and blocks on the barrier.
        enqueue_pane_split_with_runner(
            &scene,
            make_item(5, PaneSplitDirection::Right),
            Arc::clone(&runner),
        )
        .expect("enqueue first split");
        assert_eq!(started_rx.recv().unwrap(), PaneSplitDirection::Right);
        assert_eq!(refresh.spawns.load(Ordering::Acquire), 1);

        // Overlapping requests go through enqueue_pane_split_with_runner without spawning extra workers.
        enqueue_pane_split_with_runner(
            &scene,
            make_item(5, PaneSplitDirection::Down),
            Arc::clone(&runner),
        )
        .expect("enqueue second split");
        enqueue_pane_split_with_runner(
            &scene,
            make_item(5, PaneSplitDirection::Right),
            Arc::clone(&runner),
        )
        .expect("enqueue third split");
        assert_eq!(
            refresh.spawns.load(Ordering::Acquire),
            1,
            "overlapping splits must reuse the single running worker"
        );
        assert!(started_rx.recv_timeout(Duration::from_millis(40)).is_err());

        release_tx.send(()).unwrap();
        assert_eq!(started_rx.recv().unwrap(), PaneSplitDirection::Down);
        assert_eq!(started_rx.recv().unwrap(), PaneSplitDirection::Right);
        release_tx.send(()).unwrap();
        refresh.join_all();

        assert_eq!(
            *observed.lock().unwrap(),
            vec![
                PaneSplitDirection::Right,
                PaneSplitDirection::Down,
                PaneSplitDirection::Right,
            ]
        );
        assert!(!scene.pane_splits.lock().unwrap().running);

        // Navigation invalidates queued splits from the previous generation without running them.
        observed.lock().unwrap().clear();
        enqueue_pane_split_with_runner(
            &scene,
            make_item(5, PaneSplitDirection::Right),
            Arc::clone(&runner),
        )
        .expect("enqueue gen 5 split");
        assert_eq!(started_rx.recv().unwrap(), PaneSplitDirection::Right);
        enqueue_pane_split_with_runner(
            &scene,
            make_item(5, PaneSplitDirection::Down),
            Arc::clone(&runner),
        )
        .expect("enqueue second gen 5 split");
        scene.navigation_generation.store(6, Ordering::Release);
        release_tx.send(()).unwrap();
        refresh.join_all();

        assert_eq!(*observed.lock().unwrap(), vec![PaneSplitDirection::Right]);
        assert!(!scene.pane_splits.lock().unwrap().running);
    }

    #[test]
    fn finish_restart_updates_retained_attached_tmux_identity_and_preserves_concurrent_renames() {
        let old_identity = session::SessionIdentity::new(100, "$1", 1_700_000_000);
        let new_identity = session::SessionIdentity::new(100, "$7", 1_700_000_999);
        let old_attached = test_attached_client(old_identity, 1001, "/dev/pts/1");
        let new_attached = test_attached_client(new_identity.clone(), 2002, "/dev/pts/2");
        let target = AttachTarget::Worktree {
            repository: "example.com/team/repo".to_owned(),
            registration_fingerprint: "fp".to_owned(),
            path: "/work/repo/topic".to_owned(),
            generation: "gen-1".to_owned(),
            session_name: "repo-topic".to_owned(),
            tmux_socket_name: Some("kwt".to_owned()),
        };

        let mut initial = local_request(target.clone(), Some(old_attached));
        initial.name = "repo-topic".to_owned();
        let key = initial.presentation_key();
        let mut retained = RetainedPresentations::new();
        retained.insert(RetainedPresentation {
            key: key.clone(),
            selection: initial.selection(),
            attachment: ActiveAttachment {
                request: initial,
                term: AttachTerm::Xterm256Color,
                generation: 1,
                fallback: None,
            },
            worker: (),
            presentation_id: 1,
        });

        let terminfo_error = "open terminal failed: missing or unsuitable terminal: xterm-256color";
        let mut emitted = Vec::new();
        let mut retries = Vec::new();
        retained.handle_exit(0, 1, terminfo_error, false, &mut emitted, &mut retries);
        assert_eq!(retries.len(), 1);

        // Simulate a concurrent rename while the fallback restart was in flight.
        let mut renamed_restart = retained.fail_restart(&key).expect("restarting entry");
        renamed_restart.attachment.request.name = "repo-topic-renamed".to_owned();
        renamed_restart.attachment.term = AttachTerm::Xterm256Color;
        let mut retained_renamed = RetainedPresentations::new();
        retained_renamed.insert(RetainedPresentation {
            key: key.clone(),
            selection: renamed_restart.selection,
            attachment: renamed_restart.attachment,
            worker: (),
            presentation_id: 1,
        });
        let mut retries_two = Vec::new();
        retained_renamed.handle_exit(0, 1, terminfo_error, false, &mut emitted, &mut retries_two);
        assert_eq!(retries_two.len(), 1);

        let mut resolved = local_request(target, Some(new_attached.clone()));
        resolved.name = "repo-topic".to_owned();
        assert!(retained_renamed.finish_restart(&key, (), "repo-topic", &resolved));

        let restored = retained_renamed.take(&key).expect("restored presentation");
        assert_eq!(
            restored.attachment.request.name, "repo-topic-renamed",
            "concurrent rename stays intact"
        );
        assert_eq!(
            restored.attachment.request.attached_tmux_client,
            Some(new_attached.clone()),
            "newly captured client identity replaces stale pre-recovery identity"
        );
        let split_target = local_split_target_from_request(restored.attachment.request)
            .expect("recovered worktree resolves split target");
        match split_target {
            SplitTarget::LocalTmux {
                socket_name,
                identity,
                client,
                ..
            } => {
                assert_eq!(socket_name.as_deref(), Some("kwt"));
                assert_eq!(identity, new_identity);
                assert_eq!(client, *new_attached.client().expect("exact client"));
            }
            _ => panic!("expected LocalTmux split target"),
        }
    }
}
