use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::{
    AgentHookAction, AgentHookStatus, CancellationToken, Runtime, Scene, Workspace, WorkspaceError,
    WorkspaceEvent, current_remote_context, is_local_host_id, lock_live_navigation,
    next_operation_id,
};

/// Shared per-host status for the Agents overview and Hosts hook panels.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AgentHookOverviewPhase {
    Checking,
    Installing,
    Ready(Vec<AgentHookStatus>),
    Failed(String),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum HostHookEpoch {
    Local {
        endpoint: String,
        runtime: host::LinuxRuntimeIdentity,
    },
    Remote {
        route_identity: String,
        lease_generation: u64,
    },
}

#[derive(Clone, Debug)]
struct CachedHookEntry {
    epoch: HostHookEpoch,
    phase: AgentHookOverviewPhase,
    mutation_gen: u64,
}

#[cfg(test)]
type HookRunnerFn =
    dyn Fn(&str, AgentHookAction) -> Result<Vec<AgentHookStatus>, String> + Send + Sync;

#[derive(Default)]
pub(crate) struct State {
    operations: HashMap<u64, Operation>,
    cache: HashMap<String, CachedHookEntry>,
    maintained: HashSet<(String, HostHookEpoch)>,
    #[cfg(test)]
    test_runner: Option<Arc<HookRunnerFn>>,
}

struct Operation {
    host_id: String,
    scene: Option<crate::SceneId>,
    action: AgentHookAction,
    cancellation: CancellationToken,
}

enum Target {
    Local(crate::RuntimeHost, host::HostSnapshot),
    Remote(crate::RuntimeRemoteHost, Box<host::RemoteTmuxSnapshot>, u64),
}

impl Target {
    fn epoch(&self) -> HostHookEpoch {
        match self {
            Self::Local(_, snapshot) => HostHookEpoch::Local {
                endpoint: snapshot.endpoint().host_id().to_owned(),
                runtime: snapshot.runtime().clone(),
            },
            Self::Remote(_, snapshot, _) => HostHookEpoch::Remote {
                route_identity: snapshot.route_identity().to_owned(),
                lease_generation: snapshot.lease_generation(),
            },
        }
    }

    fn current(&self, runtime: &Runtime, id: &str) -> bool {
        match self {
            Self::Local(_, snapshot) => runtime
                .host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .is_some_and(|current| {
                    current.value.snapshot.endpoint() == snapshot.endpoint()
                        && current.value.snapshot.runtime() == snapshot.runtime()
                }),
            Self::Remote(_, snapshot, generation) => runtime
                .remote_hosts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(id)
                .filter(|entry| entry.generation == *generation)
                .and_then(current_remote_context)
                .is_some_and(|context| {
                    context.snapshot.route_identity() == snapshot.route_identity()
                        && context.snapshot.lease_generation() == snapshot.lease_generation()
                }),
        }
    }

    fn run(
        &self,
        runtime: &Runtime,
        host_id: &str,
        action: AgentHookAction,
        cancellation: &CancellationToken,
    ) -> Result<Vec<AgentHookStatus>, String> {
        #[cfg(test)]
        {
            let custom = runtime
                .agent_hooks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .test_runner
                .clone();
            if let Some(runner) = custom {
                return runner(host_id, action);
            }
        }
        let _ = (runtime, host_id);
        match self {
            Self::Local(host, snapshot) => host
                .agent_hooks(
                    snapshot.endpoint(),
                    snapshot.runtime(),
                    action,
                    cancellation,
                )
                .map_err(|error| error.to_string()),
            Self::Remote(host, snapshot, _) => host
                .agent_hooks(snapshot, action, cancellation)
                .map_err(|error| error.to_string()),
        }
    }
}

fn capture(runtime: &Runtime, host_id: &str) -> Result<Target, WorkspaceError> {
    Ok(if is_local_host_id(host_id) {
        let current = runtime
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let context = &current
            .as_ref()
            .ok_or_else(|| WorkspaceError::new("Connect this host to set up agent hooks"))?
            .value;
        if context.snapshot.endpoint().host_id() != host_id {
            return Err(WorkspaceError::new(
                "The local host changed; reload its settings",
            ));
        }
        Target::Local(context.host.clone(), context.snapshot.clone())
    } else {
        let entries = runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let context = entries
            .get(host_id)
            .and_then(current_remote_context)
            .ok_or_else(|| WorkspaceError::new("Connect this host to set up agent hooks"))?;
        Target::Remote(
            context.host.clone(),
            Box::new(context.snapshot.clone()),
            context.generation,
        )
    })
}

/// Whether `statuses` contain any available agent whose hooks are missing or
/// outdated and not owned by another tool.
#[must_use]
pub fn needs_install(statuses: &[AgentHookStatus]) -> bool {
    statuses
        .iter()
        .any(|status| status.available && !status.current && status.foreign.is_empty())
}

fn record_phase(
    runtime: &Runtime,
    host_id: &str,
    epoch: &HostHookEpoch,
    action: AgentHookAction,
    read_token: u64,
    result: &Result<Vec<AgentHookStatus>, String>,
) {
    let mut state = runtime
        .agent_hooks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let current_gen = state
        .cache
        .get(host_id)
        .filter(|entry| entry.epoch == *epoch)
        .map_or(0, |entry| entry.mutation_gen);
    if !action.mutates() && current_gen != read_token {
        return;
    }
    let next_gen = if action.mutates() && result.is_ok() {
        current_gen.saturating_add(1)
    } else {
        current_gen
    };
    let phase = match result {
        Ok(statuses) => {
            if needs_install(statuses) {
                // A newly installed agent or outdated script invalidates any
                // previous auto-maintenance marker for this host epoch so the
                // next maintenance pass installs missing non-foreign hooks.
                state
                    .maintained
                    .remove(&(host_id.to_owned(), epoch.clone()));
            }
            AgentHookOverviewPhase::Ready(statuses.clone())
        }
        Err(error) => AgentHookOverviewPhase::Failed(error.clone()),
    };
    state.cache.insert(
        host_id.to_owned(),
        CachedHookEntry {
            epoch: epoch.clone(),
            phase,
            mutation_gen: next_gen,
        },
    );
    drop(state);
    runtime.revision.fetch_add(1, Ordering::Release);
}

impl Workspace {
    /// Cached per-host agent hook status for currently connected hosts.
    #[must_use]
    pub fn agent_hook_overview(&self) -> HashMap<String, AgentHookOverviewPhase> {
        let runtime = &self.scene.runtime;
        // Clone cached entries and release `agent_hooks` before calling
        // `capture` (which locks `host` / `remote_hosts`) so we never invert
        // the `remote_hosts -> agent_hooks` lock order.
        let cached: Vec<(String, HostHookEpoch, AgentHookOverviewPhase)> = {
            let state = runtime
                .agent_hooks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state
                .cache
                .iter()
                .map(|(host_id, entry)| (host_id.clone(), entry.epoch.clone(), entry.phase.clone()))
                .collect()
        };
        let mut overview = HashMap::new();
        for (host_id, epoch, phase) in cached {
            let matches_current = capture(runtime, &host_id)
                .ok()
                .is_some_and(|target| target.epoch() == epoch);
            if matches_current {
                overview.insert(host_id, phase);
            }
        }
        overview
    }

    /// Check (and optionally install missing non-foreign hooks) across every
    /// currently connected host off the UI thread.
    ///
    /// # Errors
    /// Returns an error if the scene is closed.
    pub fn refresh_all_agent_hooks(&self, installing: bool) -> Result<(), WorkspaceError> {
        let navigation = lock_live_navigation(&self.scene)?;
        let host_ids: Vec<String> = self
            .scene
            .runtime
            .hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|host| host.accepts_session_actions())
            .map(|host| host.id().to_owned())
            .collect();
        drop(navigation);
        for host_id in host_ids {
            let _started = spawn_host_check(
                &self.scene.runtime,
                &host_id,
                installing,
                Some(self.scene.id),
                false,
            );
        }
        Ok(())
    }

    /// Check agent hook status on each ready host in `host_ids` that does not
    /// yet have a cached overview entry for its current connection epoch.
    ///
    /// Returns `(started_any, failed_host_ids)` so callers can avoid
    /// re-polling hosts whose background worker failed to start.
    ///
    /// # Errors
    /// Returns an error if the scene is closed.
    pub fn poll_unloaded_agent_hooks(
        &self,
        host_ids: &[String],
    ) -> Result<(bool, Vec<String>), WorkspaceError> {
        let navigation = lock_live_navigation(&self.scene)?;
        let ready_ids: HashSet<String> = self
            .scene
            .runtime
            .hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|host| host.accepts_session_actions())
            .map(|host| host.id().to_owned())
            .collect();
        drop(navigation);
        let overview = self.agent_hook_overview();
        let mut started = false;
        let mut failed = Vec::new();
        for host_id in host_ids {
            if !ready_ids.contains(host_id) || overview.contains_key(host_id) {
                continue;
            }
            match spawn_host_check(
                &self.scene.runtime,
                host_id,
                false,
                Some(self.scene.id),
                false,
            ) {
                SpawnOutcome::Started => started = true,
                SpawnOutcome::Skipped => {}
                SpawnOutcome::Failed => failed.push(host_id.clone()),
            }
        }
        Ok((started, failed))
    }

    /// Read setup status or explicitly install agent hooks on one connected host.
    /// Results return only to this scene as `AgentHooksFinished` and update
    /// the shared overview cache.
    ///
    /// # Errors
    /// Returns an error for a missing host, pending request, or unavailable worker.
    #[allow(clippy::too_many_lines)]
    pub fn agent_hooks(
        &self,
        host_id: &str,
        action: AgentHookAction,
    ) -> Result<u64, WorkspaceError> {
        let publication = self
            .scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation = lock_live_navigation(&self.scene)?;
        let target = capture(&self.scene.runtime, host_id)?;
        let epoch = target.epoch();
        let id = next_operation_id(&self.scene.runtime);
        let cancellation = CancellationToken::new();
        let read_token = {
            let mut state = self
                .scene
                .runtime
                .agent_hooks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if action.mutates()
                && state
                    .operations
                    .values()
                    .any(|operation| operation.host_id == host_id && operation.action.mutates())
            {
                return Err(WorkspaceError::new(
                    "Agent hook setup is already running on this host",
                ));
            }
            let read_token = state
                .cache
                .get(host_id)
                .filter(|entry| entry.epoch == epoch)
                .map_or(0, |entry| entry.mutation_gen);
            state.cache.insert(
                host_id.to_owned(),
                CachedHookEntry {
                    epoch: epoch.clone(),
                    phase: if action.mutates() {
                        AgentHookOverviewPhase::Installing
                    } else {
                        AgentHookOverviewPhase::Checking
                    },
                    mutation_gen: read_token,
                },
            );
            state.operations.insert(
                id,
                Operation {
                    host_id: host_id.to_owned(),
                    scene: Some(self.scene.id),
                    action,
                    cancellation: cancellation.clone(),
                },
            );
            read_token
        };
        drop(navigation);
        drop(publication);
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        let runtime = Arc::clone(&self.scene.runtime);
        let scene = Arc::downgrade(&self.scene);
        let pending_host = host_id.to_owned();
        if let Err(error) = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-agent-hooks",
            Box::new(move || {
                let result =
                    if cancellation.is_cancelled() || !target.current(&runtime, &pending_host) {
                        Err("Agent hook request cancelled; reload the host's settings".to_owned())
                    } else {
                        target.run(&runtime, &pending_host, action, &cancellation)
                    };
                let (result, current) = {
                    let _publication = runtime
                        .remote_publication
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if cancellation.is_cancelled() || !target.current(&runtime, &pending_host) {
                        (
                            Err("The host changed; reload agent hook status".to_owned()),
                            false,
                        )
                    } else {
                        (result, true)
                    }
                };
                if current {
                    record_phase(&runtime, &pending_host, &epoch, action, read_token, &result);
                }
                finish(&runtime, id, !current);
                if let Some(scene) = scene
                    .upgrade()
                    .filter(|scene| !scene.closed.load(Ordering::Acquire))
                {
                    crate::scene::push_lossless_event(
                        &scene,
                        WorkspaceEvent::AgentHooksFinished {
                            host_id: pending_host,
                            operation_id: id,
                            action,
                            result,
                        },
                    );
                }
            }),
        ) {
            finish(&self.scene.runtime, id, true);
            return Err(WorkspaceError::new(format!(
                "Could not start agent hook setup: {error}"
            )));
        }
        Ok(id)
    }
}

enum SpawnOutcome {
    Started,
    Skipped,
    Failed,
}

/// Automatically check and install missing non-foreign agent hooks on
/// `host_id` when `[agents] auto-install-agent-hooks` is enabled and this host
/// connection epoch has not already been brought up to date.
pub(crate) fn maybe_maintain_host(runtime: &Arc<Runtime>, host_id: &str) {
    let enabled = runtime
        .settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|settings| settings.config.agents().auto_install_agent_hooks);
    if !enabled {
        return;
    }
    let _outcome = spawn_host_check(runtime, host_id, true, None, true);
}

/// Trigger auto-maintenance for every currently connected host (used when
/// `auto-install-agent-hooks` is toggled on). Clears cached maintenance
/// markers so re-enabling automatic installation always re-checks connected
/// hosts for newly installed agents or outdated scripts.
pub(crate) fn maybe_maintain_ready_hosts(runtime: &Arc<Runtime>) {
    runtime
        .agent_hooks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .maintained
        .clear();
    let host_ids: Vec<String> = runtime
        .hosts
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|host| host.accepts_session_actions())
        .map(|host| host.id().to_owned())
        .collect();
    for host_id in host_ids {
        maybe_maintain_host(runtime, &host_id);
    }
}

#[allow(clippy::too_many_lines)]
fn spawn_host_check(
    runtime: &Arc<Runtime>,
    host_id: &str,
    installing: bool,
    scene_id: Option<crate::SceneId>,
    auto_maintain: bool,
) -> SpawnOutcome {
    let publication = runtime
        .remote_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Ok(target) = capture(runtime, host_id) else {
        return SpawnOutcome::Skipped;
    };
    let epoch = target.epoch();
    let id = next_operation_id(runtime);
    let cancellation = CancellationToken::new();
    let action = if installing {
        AgentHookAction::Install
    } else {
        AgentHookAction::Status
    };
    let read_token = {
        let mut state = runtime
            .agent_hooks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if auto_maintain
            && state
                .maintained
                .contains(&(host_id.to_owned(), epoch.clone()))
        {
            return SpawnOutcome::Skipped;
        }
        if installing
            && state
                .operations
                .values()
                .any(|operation| operation.host_id == host_id && operation.action.mutates())
        {
            return SpawnOutcome::Skipped;
        }
        let read_token = state
            .cache
            .get(host_id)
            .filter(|entry| entry.epoch == epoch)
            .map_or(0, |entry| entry.mutation_gen);
        state.cache.insert(
            host_id.to_owned(),
            CachedHookEntry {
                epoch: epoch.clone(),
                phase: AgentHookOverviewPhase::Checking,
                mutation_gen: read_token,
            },
        );
        state.operations.insert(
            id,
            Operation {
                host_id: host_id.to_owned(),
                scene: scene_id,
                action,
                cancellation: cancellation.clone(),
            },
        );
        read_token
    };
    drop(publication);
    runtime.revision.fetch_add(1, Ordering::Release);

    let bg_runtime = Arc::clone(runtime);
    let pending_host = host_id.to_owned();
    let spawn_epoch = epoch;
    if runtime
        .refresh_runtime
        .spawn(
            "ghosthub-agent-hooks-overview",
            Box::new(move || {
                let mut did_install = false;
                let mut install_skipped = false;
                let mut result =
                    if cancellation.is_cancelled() || !target.current(&bg_runtime, &pending_host) {
                        Err("Agent hook check cancelled".to_owned())
                    } else {
                        target.run(
                            &bg_runtime,
                            &pending_host,
                            AgentHookAction::Status,
                            &cancellation,
                        )
                    };

                if installing
                    && !cancellation.is_cancelled()
                    && target.current(&bg_runtime, &pending_host)
                    && let Ok(statuses) = &result
                    && needs_install(statuses)
                {
                    let still_ok = if auto_maintain {
                        bg_runtime
                            .settings
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .as_ref()
                            .is_some_and(|settings| {
                                settings.config.agents().auto_install_agent_hooks
                            })
                    } else {
                        true
                    };
                    if still_ok {
                        {
                            let mut state = bg_runtime
                                .agent_hooks
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if state.cache.get(&pending_host).is_some_and(|entry| {
                                entry.epoch == spawn_epoch && entry.mutation_gen == read_token
                            }) {
                                state.cache.insert(
                                    pending_host.clone(),
                                    CachedHookEntry {
                                        epoch: spawn_epoch.clone(),
                                        phase: AgentHookOverviewPhase::Installing,
                                        mutation_gen: read_token,
                                    },
                                );
                            }
                        }
                        bg_runtime.revision.fetch_add(1, Ordering::Release);
                        did_install = true;
                        result = target.run(
                            &bg_runtime,
                            &pending_host,
                            AgentHookAction::Install,
                            &cancellation,
                        );
                    } else {
                        install_skipped = true;
                    }
                }

                let current = {
                    let _publication = bg_runtime
                        .remote_publication
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    !cancellation.is_cancelled() && target.current(&bg_runtime, &pending_host)
                };
                if current {
                    let effective_action = if did_install {
                        AgentHookAction::Install
                    } else {
                        AgentHookAction::Status
                    };
                    record_phase(
                        &bg_runtime,
                        &pending_host,
                        &spawn_epoch,
                        effective_action,
                        read_token,
                        &result,
                    );
                    // Mark the epoch maintained only after verifying no
                    // installable non-foreign hooks remain and automatic
                    // installation was not turned off mid-flight.
                    if auto_maintain
                        && !install_skipped
                        && result
                            .as_ref()
                            .is_ok_and(|statuses| !needs_install(statuses))
                    {
                        bg_runtime
                            .agent_hooks
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .maintained
                            .insert((pending_host, spawn_epoch));
                    }
                }
                finish(&bg_runtime, id, !current);
            }),
        )
        .is_err()
    {
        finish(runtime, id, true);
        return SpawnOutcome::Failed;
    }
    SpawnOutcome::Started
}

fn clear_unfinished_cache_entry(state: &mut State, host_id: &str) -> bool {
    let has_live_operation = state
        .operations
        .values()
        .any(|operation| operation.host_id == host_id && !operation.cancellation.is_cancelled());
    if has_live_operation {
        return false;
    }
    let is_unfinished = state.cache.get(host_id).is_some_and(|entry| {
        matches!(
            entry.phase,
            AgentHookOverviewPhase::Checking | AgentHookOverviewPhase::Installing
        )
    });
    if is_unfinished {
        state.cache.remove(host_id);
        true
    } else {
        false
    }
}

fn finish(runtime: &Runtime, id: u64, clear_unfinished: bool) {
    let cleared = {
        let mut state = runtime
            .agent_hooks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = state.operations.remove(&id);
        if clear_unfinished && let Some(operation) = removed {
            clear_unfinished_cache_entry(&mut state, &operation.host_id)
        } else {
            false
        }
    };
    if cleared {
        runtime.revision.fetch_add(1, Ordering::Release);
    }
}

pub(crate) fn install_active(runtime: &Runtime, host_id: &str) -> bool {
    runtime
        .agent_hooks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .operations
        .values()
        .any(|operation| {
            operation.host_id == host_id
                && operation.action.mutates()
                && !operation.cancellation.is_cancelled()
        })
}

pub(crate) fn cancel_host(runtime: &Runtime, host_id: &str) {
    let mut state = runtime
        .agent_hooks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for operation in state.operations.values() {
        if operation.host_id == host_id {
            operation.cancellation.cancel();
        }
    }
    state.cache.remove(host_id);
    state.maintained.retain(|(id, _)| id != host_id);
}

pub(crate) fn cancel_scene(scene: &Scene) {
    let cleared = {
        let mut state = scene
            .runtime
            .agent_hooks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut affected_hosts = Vec::new();
        for operation in state.operations.values() {
            if operation.scene == Some(scene.id) {
                operation.cancellation.cancel();
                affected_hosts.push(operation.host_id.clone());
            }
        }
        let mut any_cleared = false;
        for host_id in affected_hosts {
            if clear_unfinished_cache_entry(&mut state, &host_id) {
                any_cleared = true;
            }
        }
        any_cleared
    };
    if cleared {
        scene.runtime.revision.fetch_add(1, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{ManualRefreshRuntime, remote_kill_refresh_fixture};

    fn fixture() -> (Workspace, Arc<ManualRefreshRuntime>) {
        let (source, _) = remote_kill_refresh_fixture();
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        *workspace.scene.runtime.hosts.write().unwrap() = source.snapshot().hosts().to_vec();
        *workspace.scene.runtime.remote_hosts.lock().unwrap() =
            std::mem::take(&mut *source.scene.runtime.remote_hosts.lock().unwrap());
        (workspace, refresh)
    }

    #[test]
    fn setup_errors_settle_the_request_without_poisoning_host_inventory() {
        let (workspace, refresh) = fixture();
        let id = workspace
            .agent_hooks("ssh:studio", AgentHookAction::Status)
            .unwrap();
        assert_eq!(
            workspace.agent_hook_overview().get("ssh:studio"),
            Some(&AgentHookOverviewPhase::Checking)
        );
        refresh.run_next_work();
        let events = workspace.drain_events().0;
        assert!(events.iter().any(|event| matches!(event,
            WorkspaceEvent::AgentHooksFinished { operation_id, result: Err(_), .. } if *operation_id == id)));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, WorkspaceEvent::Error(_)))
        );
        assert!(matches!(
            workspace.agent_hook_overview().get("ssh:studio"),
            Some(AgentHookOverviewPhase::Failed(_))
        ));
        let snapshot = workspace.snapshot();
        assert_eq!(
            snapshot.hosts()[0].connection(),
            crate::HostConnectionState::Ready
        );
        assert!(snapshot.hosts()[0].kwt_diagnostic().is_none());
        assert!(
            workspace
                .scene
                .runtime
                .agent_hooks
                .lock()
                .unwrap()
                .operations
                .is_empty()
        );
    }

    #[test]
    fn a_failed_worker_start_does_not_keep_installation_reserved() {
        let (workspace, refresh) = fixture();
        refresh.fail_next_work(|| {});
        assert!(
            workspace
                .agent_hooks("ssh:studio", AgentHookAction::Install)
                .is_err()
        );
        assert!(!install_active(&workspace.scene.runtime, "ssh:studio"));
        workspace
            .agent_hooks("ssh:studio", AgentHookAction::Install)
            .unwrap();
        refresh.run_next_work();
    }

    #[test]
    fn closing_one_scene_leaves_other_scenes_requests_running() {
        let (workspace, refresh) = fixture();
        let other = workspace.open_scene();
        let first = workspace
            .agent_hooks("ssh:studio", AgentHookAction::Status)
            .unwrap();
        let second = other
            .agent_hooks("ssh:studio", AgentHookAction::Status)
            .unwrap();
        let install = other
            .agent_hooks("ssh:studio", AgentHookAction::Install)
            .unwrap();
        let tokens = {
            let state = workspace.scene.runtime.agent_hooks.lock().unwrap();
            [first, second, install].map(|id| state.operations[&id].cancellation.clone())
        };
        workspace.close();
        assert!(tokens[0].is_cancelled());
        assert!(!tokens[1].is_cancelled());
        assert!(!tokens[2].is_cancelled());
        for _ in 0..3 {
            refresh.run_next_work();
        }
        assert_eq!(
            other
                .drain_events()
                .0
                .iter()
                .filter(|event| matches!(event, WorkspaceEvent::AgentHooksFinished { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn disposing_the_owner_cancels_hooks_before_the_worker_runs() {
        let (workspace, refresh) = fixture();
        let other = workspace.open_scene();
        let runtime = Arc::clone(&workspace.scene.runtime);
        let scene = Arc::downgrade(&workspace.scene);
        let install = workspace
            .agent_hooks("ssh:studio", AgentHookAction::Install)
            .unwrap();
        let status = other
            .agent_hooks("ssh:studio", AgentHookAction::Status)
            .unwrap();
        let tokens = {
            let state = runtime.agent_hooks.lock().unwrap();
            [install, status].map(|id| state.operations[&id].cancellation.clone())
        };
        drop(workspace);
        assert!(
            tokens[0].is_cancelled(),
            "disposal cancels without resuming the worker"
        );
        assert!(
            scene.upgrade().is_none(),
            "pending hooks must not own the window's scene"
        );
        assert!(
            !tokens[1].is_cancelled(),
            "another window's request stays live"
        );
        refresh.run_next_work();
        refresh.run_next_work();
        assert!(runtime.agent_hooks.lock().unwrap().operations.is_empty());
        assert!(other.drain_events().0.iter().any(|event| matches!(event,
            WorkspaceEvent::AgentHooksFinished { operation_id, .. } if *operation_id == status)));
    }

    #[test]
    fn host_removal_and_scene_close_cancel_registered_requests_before_execution() {
        for close in [false, true] {
            let (workspace, refresh) = fixture();
            let id = workspace
                .agent_hooks("ssh:studio", AgentHookAction::Install)
                .unwrap();
            let cancellation = workspace
                .scene
                .runtime
                .agent_hooks
                .lock()
                .unwrap()
                .operations[&id]
                .cancellation
                .clone();
            if close {
                workspace.close();
            } else {
                let navigation = lock_live_navigation(&workspace.scene).unwrap();
                workspace.remove_ssh_host_runtime(&navigation, "ssh:studio", None);
            }
            assert!(
                cancellation.is_cancelled(),
                "registered request must cancel before work resumes"
            );
            refresh.run_next_work();
            assert!(
                workspace
                    .scene
                    .runtime
                    .agent_hooks
                    .lock()
                    .unwrap()
                    .operations
                    .is_empty()
            );
        }
    }

    #[test]
    fn replacing_hooks_excludes_installing_them_and_holds_off_reconnect() {
        for (first, second) in [
            (AgentHookAction::Replace, AgentHookAction::Install),
            (AgentHookAction::Install, AgentHookAction::Replace),
            (AgentHookAction::Replace, AgentHookAction::Replace),
        ] {
            let (workspace, refresh) = fixture();
            workspace.agent_hooks("ssh:studio", first).unwrap();
            assert!(
                workspace.agent_hooks("ssh:studio", second).is_err(),
                "{second:?} must wait for {first:?}"
            );
            assert!(install_active(&workspace.scene.runtime, "ssh:studio"));
            workspace
                .agent_hooks("ssh:studio", AgentHookAction::Status)
                .unwrap();
            let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
            drop(tasks);
        }
    }

    #[test]
    fn installations_hold_off_automatic_reconnect_and_allow_independent_status_reads() {
        let (workspace, refresh) = fixture();
        workspace
            .agent_hooks("ssh:studio", AgentHookAction::Install)
            .unwrap();
        workspace
            .agent_hooks("ssh:studio", AgentHookAction::Status)
            .unwrap();
        assert!(
            workspace
                .agent_hooks("ssh:studio", AgentHookAction::Install)
                .is_err()
        );
        let now = std::time::Instant::now();
        {
            let mut entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
            let entry = entries.get_mut("ssh:studio").unwrap();
            entry.reconnect.enable();
            entry.reconnect.schedule(now);
        }
        {
            let _publication = workspace.scene.runtime.remote_publication.lock().unwrap();
            let _navigation = lock_live_navigation(&workspace.scene).unwrap();
            workspace
                .start_remote_connection(
                    "ssh:studio",
                    Some(now + std::time::Duration::from_secs(1)),
                )
                .unwrap();
        }
        assert_eq!(
            workspace.scene.runtime.remote_hosts.lock().unwrap()["ssh:studio"].generation,
            7
        );
        refresh.run_next_work();
        refresh.run_next_work();
        {
            let _publication = workspace.scene.runtime.remote_publication.lock().unwrap();
            let _navigation = lock_live_navigation(&workspace.scene).unwrap();
            workspace
                .start_remote_connection(
                    "ssh:studio",
                    Some(now + std::time::Duration::from_secs(1)),
                )
                .unwrap();
        }
        assert_ne!(
            workspace.scene.runtime.remote_hosts.lock().unwrap()["ssh:studio"].generation,
            7
        );
        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }

    #[test]
    fn stale_status_read_cannot_overwrite_a_newer_install_result() {
        let (workspace, _) = fixture();
        let target = capture(&workspace.scene.runtime, "ssh:studio").unwrap();
        let epoch = target.epoch();

        let installed = vec![AgentHookStatus {
            agent: "codex".to_owned(),
            display_name: "Codex".to_owned(),
            available: true,
            installed: true,
            current: true,
            foreign: Vec::new(),
        }];
        let outdated = vec![AgentHookStatus {
            agent: "codex".to_owned(),
            display_name: "Codex".to_owned(),
            available: true,
            installed: false,
            current: false,
            foreign: Vec::new(),
        }];

        record_phase(
            &workspace.scene.runtime,
            "ssh:studio",
            &epoch,
            AgentHookAction::Install,
            0,
            &Ok(installed.clone()),
        );
        // Late read captured at mutation_gen 0 must not overwrite the install at gen 1.
        record_phase(
            &workspace.scene.runtime,
            "ssh:studio",
            &epoch,
            AgentHookAction::Status,
            0,
            &Ok(outdated),
        );
        assert_eq!(
            workspace.agent_hook_overview().get("ssh:studio"),
            Some(&AgentHookOverviewPhase::Ready(installed))
        );
    }

    #[test]
    fn closing_scene_or_spawn_failure_clears_unfinished_overview_phase() {
        let (workspace, refresh) = fixture();
        let other = workspace.open_scene();

        // Spawn failure clears the unfinished Checking/Installing entry immediately.
        refresh.fail_next_work(|| {});
        assert!(
            workspace
                .agent_hooks("ssh:studio", AgentHookAction::Install)
                .is_err()
        );
        assert!(
            !other.agent_hook_overview().contains_key("ssh:studio"),
            "failed spawn must not leave overview stuck in Installing"
        );

        // Closing the initiating scene cancels the request and clears Checking/Installing
        // so other windows do not keep buttons disabled.
        workspace
            .agent_hooks("ssh:studio", AgentHookAction::Install)
            .unwrap();
        assert_eq!(
            other.agent_hook_overview().get("ssh:studio"),
            Some(&AgentHookOverviewPhase::Installing)
        );
        workspace.close();
        assert!(
            !other.agent_hook_overview().contains_key("ssh:studio"),
            "closing the owning window must clear unfinished Installing cache state"
        );
        refresh.run_next_work();
        assert!(!other.agent_hook_overview().contains_key("ssh:studio"));
    }

    #[test]
    fn local_connect_and_refresh_do_not_deadlock_with_auto_install_enabled() {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let mut app_config = config::ApplicationConfig::default();
        app_config
            .replace_agents(
                &roots,
                config::AgentPreferences {
                    auto_install_agent_hooks: true,
                    continue_interrupted_agents: false,
                },
            )
            .unwrap();

        let refresh = Arc::new(ManualRefreshRuntime::default());
        let spec = crate::LocalHostSpec::native(host::LocalConfig::default());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            Some(spec),
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots,
            config: app_config,
        });

        let snapshot = host::HostSnapshot::test_fixture("Local", "boot-1", 42, Vec::new());
        let local_host_id = snapshot.endpoint().host_id().to_owned();
        let runner: Arc<dyn host::CommandRunner> = Arc::new(host::StdCommandRunner);
        let local_host = host::LocalHost::with_executable(
            host::LocalConfig::default(),
            runner,
            host::LocalExecutable::Native,
        );
        *workspace.scene.runtime.host.lock().unwrap() = Some(crate::Published::new(
            crate::HostContext {
                host: local_host,
                snapshot,
            },
            1,
        ));
        {
            let mut hosts = workspace.scene.runtime.hosts.write().unwrap();
            hosts[0].id = local_host_id.clone();
            hosts[0].connection = crate::HostConnectionState::Ready;
        }

        // Neither connect_host(local) (holds remote_publication -> navigation)
        // nor refresh() (holds navigation) may acquire remote_publication again
        // via start_kwt_refresh.
        workspace.connect_host(&local_host_id).unwrap();
        workspace.refresh().unwrap();
        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn maintained_marker_clears_when_re_enabled_or_outdated_hooks_appear_and_ignores_foreign() {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let (workspace, refresh) = fixture();
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots,
            config: config::ApplicationConfig::default(),
        });
        let target = capture(&workspace.scene.runtime, "ssh:studio").unwrap();
        let epoch = target.epoch();

        // Simulate a previously maintained host epoch.
        workspace
            .scene
            .runtime
            .agent_hooks
            .lock()
            .unwrap()
            .maintained
            .insert(("ssh:studio".to_owned(), epoch.clone()));

        // Foreign hooks owned by another tool must not be treated as needing install
        // and must leave the maintained marker intact.
        let foreign_only = vec![AgentHookStatus {
            agent: "claude".to_owned(),
            display_name: "Claude Code".to_owned(),
            available: true,
            installed: false,
            current: false,
            foreign: vec![host::ForeignAgentHook {
                event: "Stop".to_owned(),
                matcher: None,
                command: "/opt/other/kwt agent-hook run".to_owned(),
                managed_by: Some("other-tool".to_owned()),
            }],
        }];
        record_phase(
            &workspace.scene.runtime,
            "ssh:studio",
            &epoch,
            AgentHookAction::Status,
            0,
            &Ok(foreign_only),
        );
        assert!(
            workspace
                .scene
                .runtime
                .agent_hooks
                .lock()
                .unwrap()
                .maintained
                .contains(&("ssh:studio".to_owned(), epoch.clone()))
        );

        // Discovering a newly installed or outdated non-foreign agent clears
        // the maintained marker so the next auto-maintenance pass runs.
        let outdated = vec![AgentHookStatus {
            agent: "codex".to_owned(),
            display_name: "Codex".to_owned(),
            available: true,
            installed: false,
            current: false,
            foreign: Vec::new(),
        }];
        record_phase(
            &workspace.scene.runtime,
            "ssh:studio",
            &epoch,
            AgentHookAction::Status,
            0,
            &Ok(outdated),
        );
        assert!(
            !workspace
                .scene
                .runtime
                .agent_hooks
                .lock()
                .unwrap()
                .maintained
                .contains(&("ssh:studio".to_owned(), epoch.clone()))
        );

        // Re-mark maintained, then toggle automatic hook installation on:
        // `maybe_maintain_ready_hosts` must clear `maintained` and queue a check
        // without pre-marking the epoch maintained before it settles.
        workspace
            .scene
            .runtime
            .agent_hooks
            .lock()
            .unwrap()
            .maintained
            .insert(("ssh:studio".to_owned(), epoch.clone()));
        workspace
            .update_agents(|agents| agents.auto_install_agent_hooks = true)
            .unwrap();
        assert_eq!(refresh.work.lock().unwrap().len(), 1);
        assert!(
            !workspace
                .scene
                .runtime
                .agent_hooks
                .lock()
                .unwrap()
                .maintained
                .contains(&("ssh:studio".to_owned(), epoch))
        );
        // Overlapping maintenance while an install op is in flight is skipped.
        maybe_maintain_host(&workspace.scene.runtime, "ssh:studio");
        assert_eq!(refresh.work.lock().unwrap().len(), 1);
        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }

    #[test]
    fn skipped_auto_install_does_not_mark_maintained_and_re_enabling_installs_then_caches() {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let (workspace, refresh) = fixture();
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots,
            config: config::ApplicationConfig::default(),
        });

        let calls = Arc::new(std::sync::Mutex::new(Vec::<AgentHookAction>::new()));
        let installed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let calls_cb = Arc::clone(&calls);
        let installed_cb = Arc::clone(&installed);
        workspace
            .scene
            .runtime
            .agent_hooks
            .lock()
            .unwrap()
            .test_runner = Some(Arc::new(move |_host_id, action| {
            calls_cb.lock().unwrap().push(action);
            if action == AgentHookAction::Install {
                installed_cb.store(true, Ordering::Release);
            }
            let current = installed_cb.load(Ordering::Acquire);
            Ok(vec![AgentHookStatus {
                agent: "codex".to_owned(),
                display_name: "Codex".to_owned(),
                available: true,
                installed: current,
                current,
                foreign: Vec::new(),
            }])
        }));

        // Enable auto-install (queues maintenance), then disable it before the
        // worker runs so Status sees missing hooks and skips Install.
        workspace
            .update_agents(|agents| agents.auto_install_agent_hooks = true)
            .unwrap();
        workspace
            .update_agents(|agents| agents.auto_install_agent_hooks = false)
            .unwrap();
        refresh.run_next_work();
        assert_eq!(*calls.lock().unwrap(), vec![AgentHookAction::Status]);
        assert!(!installed.load(Ordering::Acquire));
        assert!(
            workspace
                .scene
                .runtime
                .agent_hooks
                .lock()
                .unwrap()
                .maintained
                .is_empty(),
            "skipped installation must not mark the epoch maintained"
        );

        // Re-enabling auto-install runs Status + Install and then caches the
        // maintained marker so another cadence pass skips redundant work.
        workspace
            .update_agents(|agents| agents.auto_install_agent_hooks = true)
            .unwrap();
        refresh.run_next_work();
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                AgentHookAction::Status,
                AgentHookAction::Status,
                AgentHookAction::Install,
            ]
        );
        assert!(installed.load(Ordering::Acquire));
        assert_eq!(
            workspace
                .scene
                .runtime
                .agent_hooks
                .lock()
                .unwrap()
                .maintained
                .len(),
            1
        );

        // A subsequent cadence pass on the same up-to-date epoch is cached.
        maybe_maintain_host(&workspace.scene.runtime, "ssh:studio");
        assert!(refresh.work.lock().unwrap().is_empty());
    }
}
