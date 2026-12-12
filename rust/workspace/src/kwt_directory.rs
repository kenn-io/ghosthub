use std::sync::Arc;

use crate::{
    CancellationToken, Ordering, Runtime, Scene, SceneId, Workspace, WorkspaceError,
    WorkspaceEvent, current_remote_context, is_local_host_id, lock_live_navigation,
    next_operation_id, runtime, scene,
};

pub(crate) struct BrowseReservation {
    id: u64,
    scene_id: SceneId,
    host_id: String,
    cancellation: CancellationToken,
}

pub(crate) fn cancel_scene(runtime: &Runtime, scene_id: SceneId) {
    runtime
        .kwt_directory_browses
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|entry| {
            if entry.scene_id == scene_id {
                entry.cancellation.cancel();
                false
            } else {
                true
            }
        });
}

pub(crate) fn cancel_host(runtime: &Runtime, host_id: &str) {
    runtime
        .kwt_directory_browses
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|entry| {
            if entry.host_id == host_id {
                entry.cancellation.cancel();
                false
            } else {
                true
            }
        });
}

fn finish(runtime: &Runtime, id: u64) {
    runtime
        .kwt_directory_browses
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|entry| entry.id != id);
}

enum BrowseTarget {
    Local {
        host: crate::RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
    },
    Remote {
        generation: u64,
        host: crate::RuntimeRemoteHost,
        snapshot: Box<host::RemoteTmuxSnapshot>,
    },
}

struct BrowseTask {
    operation_id: u64,
    host_id: String,
    endpoint: String,
    path: String,
    route_identity: Option<String>,
    cancellation: CancellationToken,
    target: BrowseTarget,
}

impl Workspace {
    /// Browse one level of visible child folders under `path` on a local or connected SSH host.
    ///
    /// Runs on the background refresh runtime without mutating KWT registrations.
    /// The result arrives on the initiating scene as [`WorkspaceEvent::KwtDirectoryBrowsed`].
    ///
    /// # Errors
    /// Returns an error for invalid paths, disconnected hosts, or scheduling failure.
    pub fn browse_kwt_directory(
        &self,
        host_id: &str,
        endpoint: &str,
        path: &str,
    ) -> Result<u64, WorkspaceError> {
        if !path.starts_with('/') || path.contains('\0') {
            return Err(WorkspaceError::new(
                "Enter an absolute folder path beginning with /.",
            ));
        }
        let operation_id = next_operation_id(&self.scene.runtime);
        let cancellation = CancellationToken::new();
        let (target, route_identity) = capture_browse_target(&self.scene, host_id, endpoint)?;
        self.scene
            .runtime
            .kwt_directory_browses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(BrowseReservation {
                id: operation_id,
                scene_id: self.scene.id,
                host_id: host_id.to_owned(),
                cancellation: cancellation.clone(),
            });
        if self.scene.closed.load(Ordering::Acquire) {
            finish(&self.scene.runtime, operation_id);
            return Err(WorkspaceError::new("window is closing"));
        }
        let task = BrowseTask {
            operation_id,
            host_id: host_id.to_owned(),
            endpoint: endpoint.to_owned(),
            path: path.to_owned(),
            route_identity,
            cancellation,
            target,
        };
        let task_scene = Arc::clone(&self.scene);
        if let Err(error) = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-kwt-directory-browse",
            Box::new(move || run_browse(&task_scene, &task)),
        ) {
            finish(&self.scene.runtime, operation_id);
            return Err(WorkspaceError::new(format!(
                "Cannot browse folder: {error}"
            )));
        }
        Ok(operation_id)
    }
}

fn capture_browse_target(
    scene: &Scene,
    host_id: &str,
    endpoint: &str,
) -> Result<(BrowseTarget, Option<String>), WorkspaceError> {
    if is_local_host_id(host_id) {
        let _navigation = lock_live_navigation(scene)?;
        let published = scene
            .runtime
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
            .ok_or_else(|| WorkspaceError::new("Refresh the host before browsing folders."))?;
        return Ok((
            BrowseTarget::Local {
                host: published.0,
                endpoint: published.1,
                runtime: published.2,
            },
            None,
        ));
    }
    let _publication = scene
        .runtime
        .remote_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _navigation = lock_live_navigation(scene)?;
    let entries = scene
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get(host_id)
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before browsing folders."))?;
    if context.snapshot.endpoint() != endpoint {
        return Err(WorkspaceError::new(
            "SSH endpoint changed; refresh and try again.",
        ));
    }
    let route = context.snapshot.route_identity().to_owned();
    Ok((
        BrowseTarget::Remote {
            generation: entry.generation,
            host: context.host.clone(),
            snapshot: Box::new(context.snapshot.clone()),
        },
        Some(route),
    ))
}

fn push_browse_event(
    scene: &Arc<Scene>,
    task: &BrowseTask,
    route_identity: Option<String>,
    result: Option<Result<host::KwtDirectoryListing, String>>,
) {
    if scene.closed.load(Ordering::Acquire) {
        return;
    }
    scene::push_lossless_event(
        scene,
        WorkspaceEvent::KwtDirectoryBrowsed {
            operation_id: task.operation_id,
            host_id: task.host_id.clone(),
            endpoint: task.endpoint.clone(),
            path: task.path.clone(),
            route_identity,
            result,
        },
    );
}

fn run_browse(scene: &Arc<Scene>, task: &BrowseTask) {
    struct FinishGuard<'a> {
        runtime: &'a Runtime,
        id: u64,
    }
    impl Drop for FinishGuard<'_> {
        fn drop(&mut self) {
            finish(self.runtime, self.id);
        }
    }
    let _finish = FinishGuard {
        runtime: &scene.runtime,
        id: task.operation_id,
    };
    if scene.closed.load(Ordering::Acquire) {
        return;
    }
    if task.cancellation.is_cancelled() {
        push_browse_event(scene, task, None, None);
        return;
    }
    let result = match &task.target {
        BrowseTarget::Local {
            host,
            endpoint,
            runtime,
        } => host
            .browse_kwt_directory(endpoint, runtime, &task.path, &task.cancellation)
            .map_err(|error| error.to_string()),
        BrowseTarget::Remote {
            generation,
            host,
            snapshot,
        } => {
            if runtime::recapture_remote_attachment_context(
                &scene.runtime,
                &task.host_id,
                *generation,
                snapshot,
            )
            .is_err()
            {
                push_browse_event(scene, task, None, None);
                return;
            }
            host.browse_kwt_directory(snapshot, &task.path, &task.cancellation)
                .map_err(|error| error.to_string())
        }
    };
    if scene.closed.load(Ordering::Acquire) {
        return;
    }
    if task.cancellation.is_cancelled() {
        push_browse_event(scene, task, None, None);
        return;
    }
    if let BrowseTarget::Remote {
        generation,
        snapshot,
        ..
    } = &task.target
        && runtime::recapture_remote_attachment_context(
            &scene.runtime,
            &task.host_id,
            *generation,
            snapshot,
        )
        .is_err()
    {
        push_browse_event(scene, task, None, None);
        return;
    }
    push_browse_event(scene, task, task.route_identity.clone(), Some(result));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HostItem, KwtConfigTrust, KwtInventory};

    #[test]
    fn browse_directory_cancels_on_scene_close_and_rejects_relative_paths() {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let workspace = crate::tests::remote_cadence_workspace(
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            Arc::clone(&refresh),
            Vec::new(),
        );
        assert!(
            workspace
                .browse_kwt_directory("ssh:studio", "studio.example", "relative")
                .is_err()
        );
        let op = workspace
            .browse_kwt_directory("ssh:studio", "studio.example", "/srv/code")
            .expect("queue remote directory browse");
        assert!(op > 0);
        assert_eq!(
            workspace
                .scene
                .runtime
                .kwt_directory_browses
                .lock()
                .unwrap()
                .len(),
            1
        );
        workspace.close();
        assert!(
            workspace
                .scene
                .runtime
                .kwt_directory_browses
                .lock()
                .unwrap()
                .is_empty(),
            "closing the scene must cancel and drop its pending directory browse"
        );
        refresh.run_next_work();
        let (events, _) = workspace.drain_events();
        assert!(
            events.is_empty(),
            "closed scene must not receive a directory browse result"
        );
    }

    struct RecordingRemoteKwtRunner {
        commands: std::sync::Mutex<Vec<String>>,
    }

    impl host::CommandRunner for RecordingRemoteKwtRunner {
        fn run(
            &self,
            _program: &std::ffi::OsStr,
            args: &[std::ffi::OsString],
            _cancellation: &CancellationToken,
            _timeout: std::time::Duration,
        ) -> std::io::Result<host::CommandOutput> {
            let command = args
                .last()
                .and_then(|value| value.to_str())
                .unwrap_or_default();
            let marker = command
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .find(|word| word.starts_with("GHOSTHUB_KWT_") && word.contains("_BEGIN_"))
                .expect("framed KWT command");
            let end = marker.replace("_BEGIN_", "_END_");
            let decoded = command.replace("'\\\\''", "'");
            let (status, stdout) = if marker.starts_with("GHOSTHUB_KWT_TARGET_") {
                (0, b"Linux\nx86_64\n/home/fixture\n".as_slice())
            } else if marker.starts_with("GHOSTHUB_KWT_READY_") {
                (0, b"".as_slice())
            } else {
                self.commands.lock().unwrap().push(decoded.clone());
                if decoded.contains("'projects' 'add'") {
                    (
                        0,
                        br#"{"status":"registered","project":{"repository":"github.com/acme/app","name":"app","path":"/srv/app ","last_touched":null,"registration_fingerprint":"fp-1"}}"#.as_slice(),
                    )
                } else if decoded.contains("'projects' 'list'")
                    || decoded.contains("'worktrees' 'list'")
                    || decoded.contains("'workspace' 'list'")
                {
                    (0, b"[]\n".as_slice())
                } else {
                    (0, b"".as_slice())
                }
            };
            Ok(host::CommandOutput {
                status: 0,
                stdout: [
                    format!("{marker}\n").as_bytes(),
                    stdout,
                    format!("{end}_STATUS_{status}\n{end}\n").as_bytes(),
                ]
                .concat(),
                stderr: [
                    format!("{marker}\n").as_bytes(),
                    format!("{end}\n").as_bytes(),
                ]
                .concat(),
            })
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn remote_directory_add_rejects_dollar_sign_and_route_mismatch() {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let bundle =
            host::KwtBundle::new("a".repeat(40), "b".repeat(64), vec![1_u8]).expect("bundle");
        let workspace = crate::tests::remote_cadence_workspace(
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            Arc::clone(&refresh),
            vec![(host::RemoteKwtTarget::LinuxAmd64, bundle.clone())],
        );
        let runner = Arc::new(RecordingRemoteKwtRunner {
            commands: std::sync::Mutex::default(),
        });
        let matching_route = {
            let mut entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
            let entry = entries.get_mut("ssh:studio").expect("studio host");
            let controller = host::KwtSshExecutable::from_absolute(
                std::env::current_exe().expect("test executable path"),
            )
            .expect("controller");
            let ssh = host::SshExecutable::system().expect("system ssh");
            let recording_host = host::RemoteTmuxHost::new(
                entry
                    .config
                    .clone()
                    .with_kwt_bundles(vec![(host::RemoteKwtTarget::LinuxAmd64, bundle)]),
                &controller,
                &ssh,
                &std::env::temp_dir().join("ghosthub-test-ssh-kwt"),
                Arc::clone(&runner) as Arc<dyn host::CommandRunner>,
            );
            let context = entry.context.as_mut().expect("connected remote context");
            context.host = recording_host;
            context.snapshot = context.snapshot.clone().with_live_lease();
            context.snapshot.route_identity().to_owned()
        };

        assert!(
            workspace
                .add_kwt_directory("ssh:studio", "studio.example", "/srv/$HOME", None)
                .is_err()
        );
        assert!(
            workspace
                .add_kwt_directory(
                    "ssh:studio",
                    "studio.example",
                    "/srv/notes",
                    Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
                )
                .is_err()
        );
        assert!(
            workspace
                .add_kwt_project_for_route(
                    "ssh:studio",
                    "studio.example",
                    "/srv/app",
                    Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
                )
                .is_err()
        );
        assert!(
            runner.commands.lock().unwrap().is_empty(),
            "rejected validations must not dispatch remote commands"
        );

        // Literal paths with meaningful trailing spaces must survive workspace validation
        // and reach the remote kwt helper verbatim without being trimmed.
        workspace
            .add_kwt_directory(
                "ssh:studio",
                "studio.example",
                "/srv/notes ",
                Some(&matching_route),
            )
            .expect("trailing space directory path must be accepted verbatim");
        refresh.run_next_work();
        assert!(
            runner
                .commands
                .lock()
                .unwrap()
                .iter()
                .any(|command| command.contains("'workspace' 'add' '--' '/srv/notes '")),
            "dispatched directory add must keep literal trailing space: {:?}",
            runner.commands.lock().unwrap()
        );

        workspace
            .add_kwt_project_for_route(
                "ssh:studio",
                "studio.example",
                "/srv/app ",
                Some(&matching_route),
            )
            .expect("trailing space project path must be accepted verbatim");
        refresh.run_next_work();
        assert!(
            runner
                .commands
                .lock()
                .unwrap()
                .iter()
                .any(|command| command.contains("'projects' 'add' '/srv/app ' '--json'")),
            "dispatched project add must keep literal trailing space: {:?}",
            runner.commands.lock().unwrap()
        );
        workspace.close();
    }

    #[test]
    fn dollar_sign_validation_allows_local_wsl_unc_prefix_only() {
        assert!(!crate::directory_path_has_unsupported_dollar(
            r"\\wsl$\Ubuntu\home\user\notes",
            false
        ));
        assert!(!crate::directory_path_has_unsupported_dollar(
            "//WSL$/Ubuntu/home/user/notes",
            false
        ));
        assert!(crate::directory_path_has_unsupported_dollar(
            r"\\wsl$\Ubuntu\home\$USER\notes",
            false
        ));
        assert!(crate::directory_path_has_unsupported_dollar(
            r"\\wsl$\Ubuntu\home\user\notes",
            true
        ));
        assert!(crate::directory_path_has_unsupported_dollar(
            "/srv/$HOME",
            false
        ));
    }

    #[test]
    fn cancelled_browse_notifies_open_scene_to_clear_loading_state() {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let workspace = crate::tests::remote_cadence_workspace(
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            Arc::clone(&refresh),
            Vec::new(),
        );
        let op = workspace
            .browse_kwt_directory("ssh:studio", "studio.example", "/srv/code")
            .expect("queue remote directory browse");
        cancel_host(&workspace.scene.runtime, "ssh:studio");
        refresh.run_next_work();
        let (events, _) = workspace.drain_events();
        assert!(
            events.iter().any(|event| matches!(
                event,
                WorkspaceEvent::KwtDirectoryBrowsed {
                    operation_id,
                    result: None,
                    ..
                } if *operation_id == op
            )),
            "open scene must receive cancellation settlement to clear loading state"
        );
        workspace.close();
    }

    #[test]
    fn remote_directory_removal_rejects_route_change_leaving_replacement_intact() {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let workspace = crate::tests::remote_cadence_workspace(
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            Arc::clone(&refresh),
            Vec::new(),
        );
        let inventory = KwtInventory::parse(
            b"[]",
            b"[]",
            br#"[{"name":"notes","path":"/srv/notes","session_name":"notes","session_live":false,"tmux_socket_name":null,"tmux_attach_mode":"direct"}]"#,
        )
        .expect("parse directory inventory");
        {
            let mut entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
            let entry = entries.get_mut("ssh:studio").expect("studio host");
            entry.kwt.set_inventory_for_test(inventory.clone());
        }
        {
            let mut hosts = workspace.scene.runtime.hosts.write().unwrap();
            let host = hosts
                .iter_mut()
                .find(|host| host.id() == "ssh:studio")
                .expect("studio host item");
            scene::apply_kwt_inventory(host, &inventory);
        }

        // Confirmations without a recorded SSH route identity must also be rejected.
        let missing_route = workspace
            .remove_kwt_directory("ssh:studio", "studio.example", "notes", "/srv/notes", None)
            .expect_err("missing SSH route identity must reject directory removal");
        assert!(missing_route.to_string().contains("connection changed"));

        // Simulate confirmation captured on an older SSH route identity before the alias
        // switched to another machine/account with the same directory name and path.
        let error = workspace
            .remove_kwt_directory(
                "ssh:studio",
                "studio.example",
                "notes",
                "/srv/notes",
                Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            )
            .expect_err("route change during confirmation must reject directory removal");
        assert!(error.to_string().contains("connection changed"));
        assert!(
            workspace
                .scene
                .runtime
                .remote_hosts
                .lock()
                .unwrap()
                .get("ssh:studio")
                .is_some_and(|entry| !entry.kwt.has_operation()),
            "rejected removal must not start a remote KWT operation"
        );
        let host = workspace
            .snapshot()
            .hosts()
            .iter()
            .find(|host| host.id() == "ssh:studio")
            .cloned()
            .expect("studio host");
        assert_eq!(
            host.directory_workspaces().len(),
            1,
            "replacement host registration must remain intact"
        );
        workspace.close();
    }

    #[test]
    fn config_trust_projects_onto_projects_and_directories_with_host_command() {
        let inventory = KwtInventory::parse(
            br#"[{"repository":"github.com/acme/app","name":"app","path":"/srv/app","last_touched":null,"registration_fingerprint":"fp-1","config_trust":"untrusted"}]"#,
            b"[]",
            br#"[{"name":"notes","path":"/srv/notes","session_name":"notes","session_live":false,"tmux_socket_name":null,"tmux_attach_mode":"direct","config_trust":"unsafe"}]"#,
        )
        .expect("parse kwt inventory with config_trust");
        let mut host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            crate::HostConnectionState::Ready,
            Vec::new(),
            None,
        );
        scene::apply_kwt_inventory(&mut host, &inventory);
        assert_eq!(
            host.projects()[0].config_trust(),
            Some(KwtConfigTrust::Untrusted)
        );
        assert_eq!(
            host.directory_workspaces()[0].config_trust(),
            Some(KwtConfigTrust::Unsafe)
        );

        let rev = "a".repeat(40);
        let bundle = host::KwtBundle::new(&rev, "b".repeat(64), vec![1_u8]).expect("bundle");
        let workspace = crate::tests::remote_cadence_workspace(
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            Arc::new(crate::tests::ManualRefreshRuntime::default()),
            vec![(host::RemoteKwtTarget::LinuxAmd64, bundle)],
        );
        assert_eq!(
            workspace.kwt_config_trust_command("ssh:studio", "/srv/app"),
            format!("~/.ghosthub/helpers/kwt/{rev}/kwt config trust '/srv/app'")
        );
        workspace.close();
    }
}
