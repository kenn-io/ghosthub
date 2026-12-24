use crate::{
    Arc, CancellationToken, DiagnosticKind, HostDiagnostic, HostItem, KwtProjectMutationRequest,
    KwtState, Ordering, RemoteEntry, RemoteTmuxSnapshot, RuntimeRemoteHost, Scene, WorkspaceError,
    WorkspaceEvent, begin_snapshot_write, current_remote_context, next_operation_id, scene,
};

pub(crate) mod removal;
mod worktree;
pub(crate) use worktree::{cancel_listing, start_worktree};

#[derive(Default)]
pub(crate) struct State {
    inventory: Option<host::KwtInventory>,
    operation: Option<Operation>,
    /// An action interrupted a refresh and no fresh list has replaced it yet.
    refresh_owed: bool,
}

impl State {
    pub(crate) fn blocks_reconnect(&self) -> bool {
        self.operation
            .as_ref()
            .is_some_and(|operation| operation.kind == Kind::Mutation)
    }

    fn publish_inventory(&mut self, inventory: host::KwtInventory) {
        self.inventory = Some(inventory);
        self.refresh_owed = false;
    }

    /// Cancels the refresh a `kind` operation is about to replace. Reserving a
    /// refresh pays the debt, so a failing one is not restarted forever.
    fn displace_refresh(&mut self, kind: Kind) {
        if let Some(refresh) = &self.operation {
            refresh.cancellation.cancel();
        }
        self.refresh_owed =
            kind != Kind::Refresh && (self.refresh_owed || self.operation.is_some());
    }

    #[cfg(test)]
    pub(crate) fn set_inventory_for_test(&mut self, inventory: host::KwtInventory) {
        self.inventory = Some(inventory);
    }

    #[cfg(test)]
    pub(crate) fn has_operation(&self) -> bool {
        self.operation.is_some()
    }
}

struct Operation {
    id: u64,
    cancellation: CancellationToken,
    kind: Kind,
    scene_id: crate::SceneId,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Refresh,
    Listing,
    RemovalCheck,
    Removal,
    Mutation,
}

#[derive(Clone)]
enum Mutation {
    Add(String),
    Remove(host::KwtProject),
    AddDirectory(String),
    RemoveDirectory { name: String, path: String },
}

#[derive(Clone)]
struct Task {
    host_id: String,
    generation: u64,
    id: u64,
    host: RuntimeRemoteHost,
    snapshot: RemoteTmuxSnapshot,
    cancellation: CancellationToken,
    mutation: Option<Mutation>,
    worktree: Option<worktree::Request>,
}

pub(crate) struct WorkspaceInventory<'a> {
    scene: &'a Arc<Scene>,
    task: Task,
}

impl WorkspaceInventory<'_> {
    pub(crate) fn publish(&self, inventory: host::KwtInventory) -> Result<(), WorkspaceError> {
        if publish(self.scene, &self.task, |state, host| {
            scene::apply_kwt_inventory(host, &inventory);
            host.kwt_state = KwtState::Mutating;
            state.publish_inventory(inventory);
        }) {
            Ok(())
        } else {
            Err(WorkspaceError::new(
                "SSH connection changed while opening the workspace",
            ))
        }
    }
}

impl Drop for WorkspaceInventory<'_> {
    fn drop(&mut self) {
        finish(self.scene, &self.task);
    }
}

pub(crate) fn reserve_workspace<'a>(
    scene: &'a Arc<Scene>,
    fence: &crate::RemotePublicationFence<'_>,
) -> Result<WorkspaceInventory<'a>, WorkspaceError> {
    let publication = scene
        .runtime
        .remote_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    {
        let mut entries = scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = entries
            .get_mut(fence.host_id)
            .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
        crate::validate_remote_publication_fence(entry, fence)?;
        // An older read must not restore the socket captured before this open.
        if let Some(read) = entry
            .kwt
            .operation
            .take_if(|op| matches!(op.kind, Kind::Listing | Kind::RemovalCheck))
        {
            read.cancellation.cancel();
        }
    }
    let mut task = reserve(scene, &publication, fence.host_id, Kind::Mutation, None)?;
    task.cancellation = fence.cancellation.clone();
    {
        let mut entries = scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let operation = entries
            .get_mut(fence.host_id)
            .unwrap()
            .kwt
            .operation
            .as_mut()
            .unwrap();
        operation.cancellation = task.cancellation.clone();
    }
    Ok(WorkspaceInventory { scene, task })
}

pub(crate) fn cancel(entry: &RemoteEntry) {
    if let Some(operation) = &entry.kwt.operation {
        operation.cancellation.cancel();
    }
}

pub(crate) fn cancel_for_reconnect(entry: &RemoteEntry) {
    if let Some(operation) = &entry.kwt.operation
        && operation.kind != Kind::Mutation
    {
        operation.cancellation.cancel();
    }
}

pub(crate) fn cancel_scene(scene: &Scene) {
    let entries = scene
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for entry in entries.values() {
        if let Some(operation) = &entry.kwt.operation
            && operation.scene_id == scene.id
        {
            operation.cancellation.cancel();
        }
    }
    drop(entries);
    // Teardown has closed the scene, fencing new removal requests. It can run
    // inside inventory publication, so it must not reacquire that fence.
    removal::cancel_pending(scene);
}

pub(crate) fn refresh_all(scene: &Arc<Scene>) {
    let ids: Vec<_> = scene
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .keys()
        .cloned()
        .collect();
    for id in ids {
        start(scene, &id);
    }
}

pub(crate) fn start(scene: &Arc<Scene>, host_id: &str) {
    if scene.closed.load(Ordering::Acquire) || scene.runtime.remote_kwt_bundles.is_empty() {
        return;
    }
    let task = {
        let publication = scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reserve(scene, &publication, host_id, Kind::Refresh, None)
    };
    if let Ok(task) = task {
        schedule(scene, &task);
    }
}

pub(crate) fn mutate(
    scene: &Arc<Scene>,
    host_id: &str,
    endpoint: &str,
    request: KwtProjectMutationRequest,
) -> Result<u64, WorkspaceError> {
    let task = {
        // Publication reconciles scenes under their navigation locks. Keep
        // that order when reserving a project mutation as well.
        let publication = scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _navigation = scene::lock_live_navigation(scene)?;
        reserve(
            scene,
            &publication,
            host_id,
            Kind::Mutation,
            Some((endpoint, request)),
        )?
    };
    let operation_id = task.id;
    // Close or host removal can now cancel the registered task. Scheduling
    // outside the fences also lets spawn-failure cleanup publish its result.
    schedule(scene, &task);
    Ok(operation_id)
}

fn resolve_remote_mutation(
    entry: &RemoteEntry,
    snapshot: &host::RemoteTmuxSnapshot,
    endpoint: &str,
    request: KwtProjectMutationRequest,
) -> Result<Mutation, WorkspaceError> {
    if snapshot.endpoint() != endpoint {
        return Err(WorkspaceError::new(
            "SSH endpoint changed; refresh and try again",
        ));
    }
    match request {
        KwtProjectMutationRequest::Add {
            path,
            expected_route_identity,
        } => {
            if let Some(expected) = expected_route_identity
                && snapshot.route_identity() != expected
            {
                return Err(WorkspaceError::new(
                    "The host connection changed. Refresh the parent folder.",
                ));
            }
            if !path.starts_with('/') || path.chars().any(char::is_control) {
                return Err(WorkspaceError::new(
                    "Enter an absolute path on the SSH host.",
                ));
            }
            Ok(Mutation::Add(path))
        }
        KwtProjectMutationRequest::Remove {
            repository,
            path,
            registration_fingerprint,
        } => {
            let project = entry
                .kwt
                .inventory
                .as_ref()
                .and_then(|inventory| {
                    inventory
                        .projects()
                        .iter()
                        .map(host::KwtProjectInventory::project)
                        .find(|project| {
                            project.repository() == repository
                                && project.path() == path
                                && project.registration_fingerprint() == registration_fingerprint
                        })
                })
                .ok_or_else(|| {
                    WorkspaceError::new("The project registration changed; refresh and try again")
                })?;
            Ok(Mutation::Remove(project.clone()))
        }
        KwtProjectMutationRequest::AddDirectory {
            path,
            expected_route_identity,
        } => {
            if let Some(expected) = expected_route_identity
                && snapshot.route_identity() != expected
            {
                return Err(WorkspaceError::new(
                    "The host connection changed. Refresh the parent folder.",
                ));
            }
            if !path.starts_with('/') || path.contains('\0') {
                return Err(WorkspaceError::new(
                    "Enter an absolute folder path beginning with /.",
                ));
            }
            if path.contains('$') {
                return Err(WorkspaceError::new(
                    "Folder paths with a dollar sign cannot be registered.",
                ));
            }
            Ok(Mutation::AddDirectory(path))
        }
        KwtProjectMutationRequest::RemoveDirectory {
            name,
            path,
            expected_route_identity,
        } => {
            if expected_route_identity.as_deref() != Some(snapshot.route_identity()) {
                return Err(WorkspaceError::new(
                    "The host connection changed. Choose Remove Directory again.",
                ));
            }
            let expected = host::normalize_posix_path(&path);
            let matched = entry.kwt.inventory.as_ref().is_some_and(|inventory| {
                inventory.directory_workspaces().iter().any(|directory| {
                    directory.name() == name
                        && host::normalize_posix_path(directory.path()) == expected
                })
            });
            if !matched {
                return Err(WorkspaceError::new(
                    "The directory registration changed. Choose Remove Directory again.",
                ));
            }
            Ok(Mutation::RemoveDirectory { name, path })
        }
    }
}

fn reserve(
    scene: &Scene,
    _publication: &std::sync::MutexGuard<'_, ()>,
    host_id: &str,
    kind: Kind,
    mutation: Option<(&str, KwtProjectMutationRequest)>,
) -> Result<Task, WorkspaceError> {
    let mut entries = scene
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries
        .get_mut(host_id)
        .ok_or_else(|| WorkspaceError::new("SSH host is no longer configured"))?;
    if let Some(active) = &entry.kwt.operation
        && (kind == Kind::Refresh || active.kind != Kind::Refresh)
    {
        return Err(WorkspaceError::new(
            "another KWT project operation is already running",
        ));
    }
    let context = current_remote_context(entry)
        .ok_or_else(|| WorkspaceError::new("Connect this SSH host before changing projects"))?;
    let mutation = mutation
        .map(|(endpoint, request)| {
            resolve_remote_mutation(entry, &context.snapshot, endpoint, request)
        })
        .transpose()?;
    let task = Task {
        host_id: host_id.to_owned(),
        generation: entry.generation,
        id: next_operation_id(&scene.runtime),
        host: context.host.clone(),
        snapshot: context.snapshot.clone(),
        cancellation: CancellationToken::new(),
        mutation,
        worktree: None,
    };
    entry.kwt.displace_refresh(kind);
    entry.kwt.operation = Some(Operation {
        id: task.id,
        cancellation: task.cancellation.clone(),
        kind,
        scene_id: scene.id,
    });
    update_host(scene, host_id, |host| {
        host.kwt_state = if matches!(kind, Kind::Refresh | Kind::RemovalCheck) {
            KwtState::Refreshing {
                available: host.kwt_available(),
            }
        } else {
            KwtState::Mutating
        };
    });
    Ok(task)
}

fn schedule(scene: &Arc<Scene>, task: &Task) {
    let task_scene = Arc::clone(scene);
    let background = task.clone();
    if let Err(error) = scene.runtime.refresh_runtime.spawn(
        "ghosthub-remote-kwt",
        Box::new(move || run(&task_scene, &background)),
    ) {
        if task.worktree.is_none() {
            fail(scene, task, &error);
        }
        finish(scene, task);
        mutation_event(scene, task, Err(WorkspaceError::new(error.to_string())));
        if let Some(request) = &task.worktree {
            scene::push_lossless_event(scene, request.failure(task, error.to_string()));
        }
    }
}

fn run(scene: &Arc<Scene>, task: &Task) {
    if let Some(request) = &task.worktree {
        worktree::run(scene, task, request);
        return;
    }
    let mut committed = false;
    let result = (|| {
        if scene.closed.load(Ordering::Acquire) || !publish(scene, task, |_, _| {}) {
            return Err(WorkspaceError::new(
                "SSH connection changed before the project operation",
            ));
        }
        if let Some(mutation) = &task.mutation {
            match mutation {
                Mutation::Add(path) => {
                    let project = task
                        .host
                        .register_kwt_project(&task.snapshot, path, &task.cancellation)
                        .map_err(|error| WorkspaceError::new(error.to_string()))?;
                    committed = true;
                    // Publish the mutation receipt before reconciliation, so a failed read
                    // cannot hide a successful add or restore a removed registration.
                    publish(scene, task, |state, host| {
                        state.inventory = None;
                        scene::apply_kwt_project_mutation(
                            host,
                            crate::KwtProjectAction::Add,
                            &project,
                        );
                        host.kwt_state = KwtState::Mutating;
                    });
                }
                Mutation::Remove(project) => {
                    let project = task
                        .host
                        .remove_kwt_project(&task.snapshot, project, &task.cancellation)
                        .map_err(|error| WorkspaceError::new(error.to_string()))?;
                    committed = true;
                    publish(scene, task, |state, host| {
                        state.inventory = None;
                        scene::apply_kwt_project_mutation(
                            host,
                            crate::KwtProjectAction::Remove,
                            &project,
                        );
                        host.kwt_state = KwtState::Mutating;
                    });
                }
                Mutation::AddDirectory(path) => {
                    task.host
                        .register_kwt_directory(&task.snapshot, path, &task.cancellation)
                        .map_err(|error| WorkspaceError::new(error.to_string()))?;
                    committed = true;
                    publish(scene, task, |state, host| {
                        state.inventory = None;
                        host.kwt_state = KwtState::Mutating;
                    });
                }
                Mutation::RemoveDirectory { name, path } => {
                    task.host
                        .remove_kwt_directory(&task.snapshot, name, path, &task.cancellation)
                        .map_err(|error| WorkspaceError::new(error.to_string()))?;
                    committed = true;
                    let expected = host::normalize_posix_path(path);
                    publish(scene, task, |state, host| {
                        state.inventory = None;
                        host.directory_workspaces.retain(|item| {
                            item.name() != name
                                || host::normalize_posix_path(item.path()) != expected
                        });
                        host.kwt_state = KwtState::Mutating;
                    });
                }
            }
        }
        let inventory = task
            .host
            .discover_kwt(&task.snapshot, &task.cancellation)
            .map_err(|error| WorkspaceError::new(error.to_string()))?;
        publish(scene, task, |state, host| {
            scene::apply_kwt_inventory(host, &inventory);
            if task.mutation.is_some() {
                host.kwt_state = KwtState::Mutating;
            }
            state.publish_inventory(inventory);
        });
        Ok(())
    })();
    if let Err(error) = &result {
        fail(scene, task, error);
    }
    finish(scene, task);
    mutation_event(scene, task, if committed { Ok(()) } else { result });
}

fn mutation_event(scene: &Scene, task: &Task, result: Result<(), WorkspaceError>) {
    if let Some(mutation) = &task.mutation {
        let action = match mutation {
            Mutation::Add(_) => crate::KwtProjectAction::Add,
            Mutation::Remove(_) => crate::KwtProjectAction::Remove,
            Mutation::AddDirectory(_) => crate::KwtProjectAction::AddDirectory,
            Mutation::RemoveDirectory { .. } => crate::KwtProjectAction::RemoveDirectory,
        };
        scene::push_lossless_event(
            scene,
            match result {
                Ok(()) => WorkspaceEvent::KwtProjectMutationFinished {
                    operation_id: task.id,
                    host_id: task.host_id.clone(),
                    action,
                },
                Err(error) => WorkspaceEvent::KwtProjectMutationFailed {
                    operation_id: task.id,
                    host_id: task.host_id.clone(),
                    action,
                    message: error.to_string(),
                },
            },
        );
    }
}

fn fail(scene: &Scene, task: &Task, error: &dyn std::fmt::Display) {
    publish(scene, task, |_, host| {
        host.kwt_diagnostic = Some(HostDiagnostic::new(
            DiagnosticKind::Transport,
            error.to_string(),
        ));
        host.kwt_inventory_reads += 1;
    });
}

fn finish(scene: &Arc<Scene>, task: &Task) {
    let restart = {
        let _publication = scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut entries = scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = entries.get_mut(&task.host_id) else {
            return;
        };
        if entry
            .kwt
            .operation
            .as_ref()
            .is_none_or(|operation| operation.id != task.id)
        {
            return;
        }
        entry.kwt.operation = None;
        update_host(scene, &task.host_id, |host| {
            host.kwt_state = if entry.kwt.inventory.is_some() || !host.projects.is_empty() {
                KwtState::Ready
            } else {
                KwtState::Unavailable
            };
        });
        entry.generation != task.generation || entry.kwt.refresh_owed
    };
    if restart {
        start(scene, &task.host_id);
    }
}

fn publish(scene: &Scene, task: &Task, publish: impl FnOnce(&mut State, &mut HostItem)) -> bool {
    let _publication = scene
        .runtime
        .remote_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut entries = scene
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(entry) = entries.get_mut(&task.host_id) else {
        return false;
    };
    if task.cancellation.is_cancelled()
        || entry.generation != task.generation
        || current_remote_context(entry).is_none()
        || entry
            .kwt
            .operation
            .as_ref()
            .is_none_or(|operation| operation.id != task.id)
    {
        return false;
    }
    update_host(scene, &task.host_id, |host| publish(&mut entry.kwt, host));
    true
}

fn update_host(scene: &Scene, host_id: &str, update: impl FnOnce(&mut HostItem)) {
    let _snapshot_write = begin_snapshot_write(&scene.runtime);
    let mut hosts = scene
        .runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = hosts.iter_mut().find(|host| host.id == host_id) {
        update(host);
        scene.runtime.revision.fetch_add(1, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_action_supersedes_background_refresh() {
        let (workspace, _) = crate::tests::remote_kill_refresh_fixture();
        let scene = &workspace.scene;
        let publication = scene.runtime.remote_publication.lock().unwrap();
        let read = reserve(scene, &publication, "ssh:studio", Kind::Refresh, None).unwrap();
        drop(publication);
        workspace
            .add_kwt_project("ssh:studio", "studio.example", "/projects/orbit")
            .unwrap();
        assert!(read.cancellation.is_cancelled());
        assert!(!publish(scene, &read, |_, host| host.sessions.clear()));
        workspace.close();
    }

    #[test]
    fn worktree_open_supersedes_reads_and_excludes_project_mutations() {
        for kind in [Kind::Refresh, Kind::Listing, Kind::RemovalCheck] {
            assert_open_supersedes(kind);
        }
    }

    fn assert_open_supersedes(kind: Kind) {
        let (workspace, _) = crate::tests::remote_kill_refresh_fixture();
        let scene = &workspace.scene;
        let publication = scene.runtime.remote_publication.lock().unwrap();
        let read = reserve(scene, &publication, "ssh:studio", kind, None).unwrap();
        drop(publication);
        let cancellation = CancellationToken::new();
        let operation = reserve_workspace(
            scene,
            &crate::RemotePublicationFence {
                host_id: "ssh:studio",
                connection_generation: read.generation,
                snapshot: &read.snapshot,
                cancellation: &cancellation,
            },
        )
        .unwrap();
        assert!(read.cancellation.is_cancelled());
        assert!(!publish(scene, &read, |_, host| host.sessions.clear()));
        finish(scene, &read);
        assert!(
            workspace
                .add_kwt_project("ssh:studio", "studio.example", "/projects/orbit")
                .is_err()
        );
        operation
            .publish(host::KwtInventory::parse(b"[]", b"[]", b"[]").unwrap())
            .unwrap();
        assert!(workspace.snapshot().hosts()[0].kwt_mutating());
        drop(operation);
        assert!(!workspace.snapshot().hosts()[0].kwt_mutating());
        workspace
            .add_kwt_project("ssh:studio", "studio.example", "/projects/orbit")
            .unwrap();
        workspace.close();
    }

    #[test]
    fn project_mutation_holds_publication_before_navigation() {
        let (workspace, _) = crate::tests::remote_kill_refresh_fixture();
        let runtime = Arc::clone(&workspace.scene.runtime);
        *workspace.scene.before_navigation_lock.lock().unwrap() = Some(Box::new(move || {
            assert!(matches!(
                runtime.remote_publication.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
        }));
        workspace
            .add_kwt_project("ssh:studio", "studio.example", "/projects/orbit")
            .unwrap();
        workspace.close();
    }

    #[test]
    fn close_cancels_queued_project_mutation_before_execution() {
        let (workspace, _) = crate::tests::remote_kill_refresh_fixture();
        let publication = workspace.scene.runtime.remote_publication.lock().unwrap();
        let task = reserve(
            &workspace.scene,
            &publication,
            "ssh:studio",
            Kind::Mutation,
            Some((
                "studio.example",
                KwtProjectMutationRequest::Add {
                    path: "/projects/orbit".to_owned(),
                    expected_route_identity: None,
                },
            )),
        )
        .unwrap();
        drop(publication);
        assert!(!task.cancellation.is_cancelled());
        workspace.close();
        assert!(task.cancellation.is_cancelled());
        run(&workspace.scene, &task);
        assert!(
            workspace.scene.runtime.remote_hosts.lock().unwrap()["ssh:studio"]
                .kwt
                .operation
                .is_none()
        );
    }

    #[test]
    fn superseded_inventory_cannot_replace_the_new_connection() {
        let (workspace, _) = crate::tests::remote_kill_refresh_fixture();
        let publication = workspace.scene.runtime.remote_publication.lock().unwrap();
        let task = reserve(
            &workspace.scene,
            &publication,
            "ssh:studio",
            Kind::Refresh,
            None,
        )
        .unwrap();
        drop(publication);
        {
            let mut entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
            let entry = entries.get_mut("ssh:studio").unwrap();
            entry.generation += 1;
            entry.context = None;
        }
        assert!(!publish(&workspace.scene, &task, |_, host| host
            .sessions
            .clear()));
        let snapshot = workspace.snapshot();
        assert_eq!(snapshot.hosts()[0].sessions()[0].name(), "review");
        finish(&workspace.scene, &task);
        assert!(!workspace.snapshot().hosts()[0].kwt_refreshing());
    }
}
