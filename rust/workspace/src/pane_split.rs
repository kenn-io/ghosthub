use std::sync::Arc;
use std::sync::atomic::Ordering;

use host::{CancellationToken, PaneSplitDirection};

use super::{
    AttachTarget, RemoteSessionIdentity, RuntimeHost, RuntimeRemoteHost, SessionKind, Workspace,
    WorkspaceContent, WorkspaceError, WorkspaceEvent, WorkspaceSnapshot, lock_live_navigation,
    scene,
};

enum SplitTarget {
    LocalTmux {
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
        socket_name: Option<String>,
        session_name: String,
        identity: Option<session::SessionIdentity>,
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
        identity: Option<session::SessionIdentity>,
    },
    RemoteHerdr {
        host: RuntimeRemoteHost,
        snapshot: host::RemoteTmuxSnapshot,
        executable: String,
        socket_path: String,
    },
}

impl WorkspaceSnapshot {
    /// Whether the active content supports Split Right / Split Down actions.
    #[must_use]
    pub fn supports_pane_split(&self) -> bool {
        if let Some(rex) = self.rex_window() {
            return rex.error.is_none() && rex.panes.iter().any(|pane| pane.focused);
        }
        matches!(
            self.content(),
            WorkspaceContent::Terminal {
                kind: SessionKind::Tmux | SessionKind::Herdr,
                ..
            }
        )
    }
}

impl Workspace {
    /// Split the active pane in the currently displayed tmux, Herdr TUI, or
    /// Rex session. Runs tmux/Herdr subprocesses off the UI thread and reports
    /// asynchronous failures through `WorkspaceEvent::Error`.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, no split-capable session is
    /// active, or the split task cannot be scheduled.
    pub fn split_active_pane(&self, direction: PaneSplitDirection) -> Result<(), WorkspaceError> {
        if let Some(rex) = self.snapshot().rex_window()
            && rex.error.is_none()
            && let Some(pane) = rex.panes.iter().find(|pane| pane.focused)
        {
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

        let navigation_generation = self.scene.navigation_generation.load(Ordering::Acquire);
        let target = self
            .capture_remote_split_target(presentation_id, &session_name)?
            .map_or_else(|| self.capture_local_split_target(), Ok)?;

        let task_scene = Arc::clone(&self.scene);
        self.scene
            .runtime
            .refresh_runtime
            .spawn(
                "ghosthub-pane-split",
                Box::new(move || {
                    let cancellation = CancellationToken::new();
                    let result = execute_split(target, direction, &cancellation);
                    if let Err(message) = result
                        && !task_scene.closed.load(Ordering::Acquire)
                        && task_scene.navigation_generation.load(Ordering::Acquire)
                            == navigation_generation
                    {
                        scene::push_operation_event(&task_scene, WorkspaceEvent::Error(message));
                    }
                }),
            )
            .map_err(|error| WorkspaceError::new(format!("Could not start pane split: {error}")))
    }

    fn capture_remote_split_target(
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
        let target = match session_identity {
            RemoteSessionIdentity::Tmux(identity) => SplitTarget::RemoteTmux {
                host: context.host.clone(),
                snapshot: context.snapshot.clone(),
                socket_name: None,
                session_name: session_name.to_owned(),
                identity: Some(identity),
            },
            RemoteSessionIdentity::KwtTmux(identity) => SplitTarget::RemoteTmux {
                host: context.host.clone(),
                snapshot: context.snapshot.clone(),
                socket_name: Some("kwt".to_owned()),
                session_name: session_name.to_owned(),
                identity: Some(identity),
            },
            RemoteSessionIdentity::ProtectedWorktree {
                selection,
                identity,
            } => SplitTarget::RemoteTmux {
                host: context.host.clone(),
                snapshot: context.snapshot.clone(),
                socket_name: selection.tmux_socket_name().map(str::to_owned),
                session_name: selection.session().to_owned(),
                identity: Some(identity),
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
            RemoteSessionIdentity::Zellij(_) => {
                return Err(WorkspaceError::new(
                    "Zellij sessions manage pane splits inside Zellij.",
                ));
            }
        };
        Ok(Some(target))
    }

    fn capture_local_split_target(&self) -> Result<SplitTarget, WorkspaceError> {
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

        match request.target {
            AttachTarget::Tmux(identity) => Ok(SplitTarget::LocalTmux {
                host: request.host,
                endpoint: request.endpoint,
                runtime: request.runtime,
                socket_name: None,
                session_name: request.name,
                identity: Some(identity),
            }),
            AttachTarget::DiscoveredWorktree {
                session_name,
                identity,
                ..
            } => Ok(SplitTarget::LocalTmux {
                host: request.host,
                endpoint: request.endpoint,
                runtime: request.runtime,
                socket_name: None,
                session_name,
                identity: Some(identity),
            }),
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
                let identity = if tmux_socket_name.is_none() {
                    self.scene
                        .runtime
                        .host
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .as_ref()
                        .and_then(|cached| {
                            cached
                                .value
                                .snapshot
                                .sessions()
                                .iter()
                                .find(|candidate| candidate.name() == session_name)
                                .map(|candidate| candidate.identity().clone())
                        })
                } else {
                    None
                };
                Ok(SplitTarget::LocalTmux {
                    host: request.host,
                    endpoint: request.endpoint,
                    runtime: request.runtime,
                    socket_name: tmux_socket_name,
                    session_name,
                    identity,
                })
            }
            AttachTarget::ProtectedWorktree {
                session_name,
                tmux_socket_name,
                ..
            } => Ok(SplitTarget::LocalTmux {
                host: request.host,
                endpoint: request.endpoint,
                runtime: request.runtime,
                socket_name: Some(tmux_socket_name),
                session_name,
                identity: None,
            }),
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
        } => host
            .split_tmux_pane(
                &endpoint,
                &runtime,
                socket_name.as_deref(),
                &session_name,
                identity.as_ref(),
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
        } => host
            .split_tmux_pane(
                &snapshot,
                socket_name.as_deref(),
                &session_name,
                identity.as_ref(),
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
    use super::*;
    use crate::{Appearance, HostItem, WorkspaceSnapshot};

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
}
