//! exe.dev integration account persistence, explicit VM discovery, and
//! discovered-host reconciliation.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use config::{ExeAccountIdentity, ExeAccountSettings, ExeTagFilter};
use host::exe_dev::{ExeVmRecord, discover_exe_vms, parse_ssh_destination};
use host::{RemoteTmuxConfig, RemoteTmuxHost, SshRouteOptions};
use model::DiagnosticKind;

use crate::{
    CancellationToken, HostConnectionState, HostDiagnostic, HostItem, NavigationFence, RemoteEntry,
    Runtime, Scene, Workspace, WorkspaceError, begin_snapshot_write, lock_live_navigation,
    next_operation_id,
};

#[cfg(test)]
type DiscoverFn = dyn Fn(&ExeAccountSettings, &CancellationToken) -> Result<Vec<ExeVmRecord>, String>
    + Send
    + Sync;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExeAccountDraft {
    pub config_key: String,
    pub name: String,
    pub ssh_destination: String,
    pub tag_filter: String,
    pub enabled: bool,
}

impl From<&ExeAccountSettings> for ExeAccountDraft {
    fn from(account: &ExeAccountSettings) -> Self {
        Self {
            config_key: account.config_key().to_owned(),
            name: account.name().to_owned(),
            ssh_destination: account.ssh_destination().to_owned(),
            tag_filter: account.tag_filter().to_owned(),
            enabled: account.enabled(),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ExeAccountStatus {
    #[default]
    Idle,
    Loading,
    Loaded {
        total_vms: usize,
        running_vms: usize,
        identity: ExeAccountIdentity,
    },
    Failed(String),
}

#[derive(Default)]
pub(crate) struct State {
    statuses: HashMap<String, ExeAccountStatus>,
    active_discovery: Option<ActiveDiscovery>,
    discovered_hosts: HashMap<String, DiscoveredAccountHosts>,
    #[cfg(test)]
    test_discoverer: Option<Arc<DiscoverFn>>,
}

struct ActiveDiscovery {
    generation: u64,
    scene_id: crate::SceneId,
    cancellation: CancellationToken,
    accounts: BTreeMap<String, ExeAccountIdentity>,
}

fn clear_active_loading(state: &mut State, active: &ActiveDiscovery) -> bool {
    let mut cleared = false;
    for key in active.accounts.keys() {
        if matches!(state.statuses.get(key), Some(ExeAccountStatus::Loading)) {
            state.statuses.remove(key);
            cleared = true;
        }
    }
    cleared
}

#[derive(Clone)]
struct DiscoveredAccountHosts {
    identity: ExeAccountIdentity,
    host_ids: Vec<String>,
}

pub(crate) fn exe_vm_host_id(config_key: &str, vm_name: &str) -> String {
    format!("ssh:exe-dev/{config_key}/{vm_name}")
}

pub(crate) fn prompt_is_current(runtime: &Runtime, host_id: &str, generation: u64) -> bool {
    let Some(account_key) = host_id.strip_prefix("exe-control:") else {
        return false;
    };
    runtime
        .integrations
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .active_discovery
        .as_ref()
        .is_some_and(|active| {
            active.generation == generation
                && !active.cancellation.is_cancelled()
                && active.accounts.contains_key(account_key)
        })
}

pub(crate) fn cancel_scene(scene: &Scene) {
    let (cancelled, cleared) = {
        let mut state = scene
            .runtime
            .integrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owned = state
            .active_discovery
            .as_ref()
            .is_some_and(|active| active.scene_id == scene.id);
        if owned {
            let active = state.active_discovery.take();
            let cleared = active
                .as_ref()
                .is_some_and(|active| clear_active_loading(&mut state, active));
            (active, cleared)
        } else {
            (None, false)
        }
    };
    if let Some(active) = cancelled {
        active.cancellation.cancel();
    }
    if cleared {
        scene.runtime.revision.fetch_add(1, Ordering::Release);
    }
}

pub(crate) fn cancel_all(runtime: &Runtime) {
    let (cancelled, cleared) = {
        let mut state = runtime
            .integrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = state.active_discovery.take();
        let cleared = active
            .as_ref()
            .is_some_and(|active| clear_active_loading(&mut state, active));
        (active, cleared)
    };
    if let Some(active) = cancelled {
        active.cancellation.cancel();
    }
    if cleared {
        runtime.revision.fetch_add(1, Ordering::Release);
    }
}

impl Workspace {
    /// Current saved exe.dev integration accounts (`[[exe-account]]` in `config.toml`).
    #[must_use]
    pub fn configured_exe_accounts(&self) -> Vec<ExeAccountDraft> {
        self.scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|settings| {
                settings
                    .config
                    .exe_accounts()
                    .iter()
                    .map(ExeAccountDraft::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Live discovery status keyed by each account's `config_key`.
    #[must_use]
    pub fn exe_account_statuses(&self) -> HashMap<String, ExeAccountStatus> {
        self.scene
            .runtime
            .integrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .statuses
            .clone()
    }

    /// Validate and atomically save exe.dev accounts. Display-only edits (such
    /// as renaming an account while keeping its SSH destination and canonical
    /// tag filter unchanged) preserve discovered VM runtime state. Disabling,
    /// removing, or changing an account's destination/tags removes stale VMs
    /// discovered for that account without disturbing manually configured SSH
    /// hosts.
    ///
    /// # Errors
    /// Returns an error for invalid fields, duplicate keys or enabled
    /// destinations, closed scene, or configuration I/O failures.
    #[allow(clippy::too_many_lines)]
    pub fn save_exe_accounts(
        &self,
        drafts: &[ExeAccountDraft],
    ) -> Result<Vec<ExeAccountDraft>, WorkspaceError> {
        let mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation = lock_live_navigation(&self.scene)?;
        let validated = drafts
            .iter()
            .map(|draft| {
                let account = ExeAccountSettings::new(
                    &draft.config_key,
                    &draft.name,
                    &draft.ssh_destination,
                    &draft.tag_filter,
                    draft.enabled,
                )
                .map_err(|error| WorkspaceError::new(error.to_string()))?;
                // Also verify the SSH destination parses cleanly before persisting.
                parse_ssh_destination(account.ssh_destination())
                    .map_err(|error| WorkspaceError::new(error.to_string()))?;
                Ok(account)
            })
            .collect::<Result<Vec<_>, WorkspaceError>>()?;

        {
            let mut settings = self
                .scene
                .runtime
                .settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let settings = settings
                .as_mut()
                .ok_or_else(|| WorkspaceError::new("Integrations storage is unavailable"))?;
            let roots = settings.roots.clone();
            settings
                .config
                .replace_exe_accounts(&roots, validated.clone())
                .map_err(|error| WorkspaceError::new(error.to_string()))?;
        }

        let enabled_identities: HashMap<String, ExeAccountIdentity> = validated
            .iter()
            .filter(|account| account.enabled())
            .map(|account| (account.config_key().to_owned(), account.identity()))
            .collect();
        let all_keys: BTreeSet<String> = validated
            .iter()
            .map(|account| account.config_key().to_owned())
            .collect();

        let (stale_host_ids, cancelled) = {
            let mut state = self
                .scene
                .runtime
                .integrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut stale_ids = Vec::new();
            state.discovered_hosts.retain(|key, entry| {
                let keep = enabled_identities
                    .get(key)
                    .is_some_and(|identity| *identity == entry.identity);
                if !keep {
                    stale_ids.extend(entry.host_ids.iter().cloned());
                }
                keep
            });
            state.statuses.retain(|key, status| {
                if !all_keys.contains(key) {
                    return false;
                }
                if !enabled_identities.contains_key(key) {
                    return false;
                }
                // Preserve loaded status when identity matches (display-only edit).
                if let ExeAccountStatus::Loaded { identity, .. } = status {
                    return enabled_identities.get(key) == Some(identity);
                }
                true
            });
            let cancelled = state
                .active_discovery
                .as_ref()
                .is_some_and(|active| {
                    active
                        .accounts
                        .iter()
                        .any(|(key, identity)| enabled_identities.get(key) != Some(identity))
                })
                .then(|| state.active_discovery.take())
                .flatten();
            if let Some(active) = &cancelled {
                clear_active_loading(&mut state, active);
            }
            (stale_ids, cancelled)
        };

        if let Some(active) = cancelled {
            active.cancellation.cancel();
        }
        let mut retired = Vec::new();
        for host_id in stale_host_ids {
            if let Some(retired_t3) = self.remove_ssh_host_runtime(&navigation, &host_id, None) {
                retired.push(retired_t3);
            }
        }
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        drop(navigation);
        drop(mutation);
        for host in retired {
            host.finish(true);
        }
        Ok(validated.iter().map(ExeAccountDraft::from).collect())
    }

    /// Explicitly connect to every enabled exe.dev account off the UI thread
    /// and reconcile running VMs matching each account's tag filter into the
    /// sidebar host list.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, no enabled accounts exist, or
    /// the background task cannot be scheduled.
    #[allow(clippy::too_many_lines)]
    pub fn discover_exe_accounts(&self) -> Result<(), WorkspaceError> {
        let _mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _navigation = lock_live_navigation(&self.scene)?;
        let (accounts, kwt_home) = {
            let settings = self
                .scene
                .runtime
                .settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let settings = settings
                .as_ref()
                .ok_or_else(|| WorkspaceError::new("Integrations storage is unavailable"))?;
            let enabled: Vec<ExeAccountSettings> = settings
                .config
                .exe_accounts()
                .iter()
                .filter(|account| account.enabled())
                .cloned()
                .collect();
            (
                enabled,
                PathBuf::from(&settings.roots.state).join("ssh/kwt"),
            )
        };
        if accounts.is_empty() {
            return Err(WorkspaceError::new(
                "Add and enable an exe.dev account before discovering VMs",
            ));
        }
        let generation = next_operation_id(&self.scene.runtime);
        let cancellation = CancellationToken::new();
        let identities: BTreeMap<String, ExeAccountIdentity> = accounts
            .iter()
            .map(|account| (account.config_key().to_owned(), account.identity()))
            .collect();
        let previous = {
            let mut state = self
                .scene
                .runtime
                .integrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let previous = state.active_discovery.replace(ActiveDiscovery {
                generation,
                scene_id: self.scene.id,
                cancellation: cancellation.clone(),
                accounts: identities,
            });
            if let Some(previous) = &previous {
                clear_active_loading(&mut state, previous);
            }
            for account in &accounts {
                state
                    .statuses
                    .insert(account.config_key().to_owned(), ExeAccountStatus::Loading);
            }
            previous
        };
        if let Some(previous) = previous {
            previous.cancellation.cancel();
        }
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);

        let workspace = self.clone();
        let scene = Arc::downgrade(&self.scene);
        if let Err(error) = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-exe-discovery",
            Box::new(move || {
                for account in accounts {
                    if cancellation.is_cancelled() {
                        break;
                    }
                    let outcome = workspace.query_exe_account(
                        &account,
                        &kwt_home,
                        generation,
                        &cancellation,
                        &scene,
                    );
                    if cancellation.is_cancelled() {
                        break;
                    }
                    workspace.apply_exe_account_discovery(generation, &account, &kwt_home, outcome);
                }
                let cleared = {
                    let mut state = workspace
                        .scene
                        .runtime
                        .integrations
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if state
                        .active_discovery
                        .as_ref()
                        .is_some_and(|active| active.generation == generation)
                    {
                        let active = state.active_discovery.take();
                        active
                            .as_ref()
                            .is_some_and(|active| clear_active_loading(&mut state, active))
                    } else {
                        false
                    }
                };
                if cleared {
                    workspace
                        .scene
                        .runtime
                        .revision
                        .fetch_add(1, Ordering::Release);
                }
            }),
        ) {
            let mut state = self
                .scene
                .runtime
                .integrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state
                .active_discovery
                .as_ref()
                .is_some_and(|active| active.generation == generation)
            {
                state.active_discovery = None;
                for status in state.statuses.values_mut() {
                    if matches!(status, ExeAccountStatus::Loading) {
                        *status = ExeAccountStatus::Failed(format!(
                            "Could not start VM discovery: {error}"
                        ));
                    }
                }
            }
            self.scene.runtime.revision.fetch_add(1, Ordering::Release);
            return Err(WorkspaceError::new(format!(
                "Could not start VM discovery: {error}"
            )));
        }
        Ok(())
    }

    fn query_exe_account(
        &self,
        account: &ExeAccountSettings,
        kwt_home: &std::path::Path,
        generation: u64,
        cancellation: &CancellationToken,
        scene: &std::sync::Weak<crate::Scene>,
    ) -> Result<Vec<ExeVmRecord>, String> {
        #[cfg(test)]
        {
            let custom = self
                .scene
                .runtime
                .integrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .test_discoverer
                .clone();
            if let Some(discoverer) = custom {
                return discoverer(account, cancellation);
            }
        }
        let Some(controller) = self.scene.runtime.remote_controller.as_ref() else {
            return Err("This build does not contain the pinned KWT SSH controller.".to_owned());
        };
        let Some(ssh) = self.scene.runtime.ssh_executable.as_ref() else {
            return Err(if cfg!(windows) {
                "OpenSSH Client is unavailable. Install the Windows OpenSSH Client optional feature."
            } else {
                "OpenSSH is unavailable on this host."
            }
            .to_owned());
        };
        let control_host_id = format!("exe-control:{}", account.config_key());
        let prompt_scene = scene.clone();
        let prompt_cancel = cancellation.clone();
        discover_exe_vms(
            account.ssh_destination(),
            controller,
            ssh,
            kwt_home,
            &self.scene.runtime.remote_runner,
            cancellation,
            move |prompt| {
                let Some(scene) = prompt_scene.upgrade() else {
                    return Err(host::SshError::prompt_cancelled());
                };
                crate::scene::request_ssh_prompt(
                    &scene,
                    &control_host_id,
                    generation,
                    prompt,
                    &prompt_cancel,
                    false,
                )
            },
            |_status| {},
        )
        .map_err(|error| error.to_string())
    }

    #[allow(clippy::too_many_lines)]
    fn apply_exe_account_discovery(
        &self,
        generation: u64,
        account: &ExeAccountSettings,
        kwt_home: &std::path::Path,
        outcome: Result<Vec<ExeVmRecord>, String>,
    ) {
        let mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(navigation) = lock_live_navigation(&self.scene) else {
            return;
        };
        let still_current = self
            .scene
            .runtime
            .integrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active_discovery
            .as_ref()
            .is_some_and(|active| {
                active.generation == generation
                    && !active.cancellation.is_cancelled()
                    && active.accounts.get(account.config_key()) == Some(&account.identity())
            });
        if !still_current {
            return;
        }
        let manual_targets: Vec<host::SshTarget> = self
            .scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|settings| {
                settings
                    .config
                    .ssh_hosts()
                    .iter()
                    .filter_map(|saved| {
                        host::SshTarget::new(
                            saved.hostname(),
                            saved.user().map(str::to_owned),
                            saved.port(),
                        )
                        .ok()
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut retired = Vec::new();
        let mut published_hosts = false;
        match outcome {
            Ok(vms) => {
                let matching: Vec<&ExeVmRecord> = vms
                    .iter()
                    .filter(|vm| ExeTagFilter::matches(&vm.tags, account.tag_filter()))
                    .collect();
                let running: Vec<&ExeVmRecord> = matching
                    .iter()
                    .copied()
                    .filter(|vm| vm.is_running())
                    .collect();
                let mut new_host_ids = Vec::with_capacity(running.len());
                let mut valid_configs = Vec::new();
                for vm in &running {
                    let Ok(target) = parse_ssh_destination(&vm.ssh_destination) else {
                        continue;
                    };
                    // Match macOS ConfiguredHostOverlay: skip discovered VMs whose
                    // SSH destination already belongs to a saved manual SSH host.
                    if manual_targets.iter().any(|saved| {
                        saved.hostname().eq_ignore_ascii_case(target.hostname())
                            && saved.user() == target.user()
                            && saved.port().unwrap_or(22) == target.port().unwrap_or(22)
                    }) {
                        continue;
                    }
                    let id = exe_vm_host_id(account.config_key(), &vm.vm_name);
                    let Ok(config) =
                        RemoteTmuxConfig::new(id.clone(), vm.vm_name.clone(), target, "", None)
                    else {
                        continue;
                    };
                    let config = config
                        .with_route_options(SshRouteOptions::new(Some(false), None))
                        .with_kwt_bundles(self.scene.runtime.remote_kwt_bundles.clone());
                    new_host_ids.push(id);
                    valid_configs.push(config);
                }

                let previous_ids = self
                    .scene
                    .runtime
                    .integrations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .discovered_hosts
                    .get(account.config_key())
                    .map(|entry| entry.host_ids.clone())
                    .unwrap_or_default();
                let keep_set: BTreeSet<&str> = new_host_ids.iter().map(String::as_str).collect();
                for old_id in previous_ids {
                    if !keep_set.contains(old_id.as_str())
                        && let Some(retired_t3) =
                            self.remove_ssh_host_runtime(&navigation, &old_id, None)
                    {
                        retired.push(retired_t3);
                    }
                }
                published_hosts = !valid_configs.is_empty();
                for config in valid_configs {
                    if let Some(retired_t3) =
                        self.upsert_discovered_exe_host(&navigation, config, kwt_home)
                    {
                        retired.push(retired_t3);
                    }
                }

                let mut state = self
                    .scene
                    .runtime
                    .integrations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.discovered_hosts.insert(
                    account.config_key().to_owned(),
                    DiscoveredAccountHosts {
                        identity: account.identity(),
                        host_ids: new_host_ids,
                    },
                );
                state.statuses.insert(
                    account.config_key().to_owned(),
                    ExeAccountStatus::Loaded {
                        total_vms: matching.len(),
                        running_vms: running.len(),
                        identity: account.identity(),
                    },
                );
            }
            Err(error) => {
                self.scene
                    .runtime
                    .integrations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .statuses
                    .insert(
                        account.config_key().to_owned(),
                        ExeAccountStatus::Failed(error),
                    );
            }
        }
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        drop(navigation);
        drop(mutation);
        for host in retired {
            host.finish(true);
        }
        if published_hosts {
            let _ = self.start_inventory_cadence();
        }
    }

    fn upsert_discovered_exe_host(
        &self,
        navigation: &NavigationFence<'_>,
        config: RemoteTmuxConfig,
        kwt_home: &std::path::Path,
    ) -> Option<host::t3::RetiredT3Host> {
        let id = config.id().to_owned();
        // If an unchanged VM host is already published, preserve its live
        // runtime state and connection completely.
        if self.update_ssh_host_metadata(Some(&id), &config) {
            return None;
        }
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let retired = self.remove_ssh_host_runtime(navigation, &id, Some(&id));
        let missing_dependency_message = if self.scene.runtime.remote_controller.is_none() {
            Some("This build does not contain the pinned KWT SSH controller")
        } else if self.scene.runtime.ssh_executable.is_none() {
            Some(if cfg!(windows) {
                "OpenSSH Client is unavailable. Install the Windows OpenSSH Client optional feature."
            } else {
                "OpenSSH is unavailable on this host"
            })
        } else {
            None
        };
        let dependencies_available = missing_dependency_message.is_none();
        let item = HostItem::ssh(
            config.id(),
            config.name(),
            config.endpoint(),
            if dependencies_available {
                HostConnectionState::Disconnected
            } else {
                HostConnectionState::Unavailable
            },
            Vec::new(),
            missing_dependency_message
                .map(|message| HostDiagnostic::new(DiagnosticKind::ExecutableNotFound, message)),
        );
        let runtime = self
            .scene
            .runtime
            .remote_controller
            .as_ref()
            .zip(self.scene.runtime.ssh_executable.as_ref())
            .map(|(controller, ssh)| {
                RemoteTmuxHost::new(
                    config.clone(),
                    controller,
                    ssh,
                    kwt_home,
                    Arc::clone(&self.scene.runtime.remote_runner),
                )
            });
        if dependencies_available {
            self.scene
                .runtime
                .remote_hosts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    id,
                    RemoteEntry {
                        reconnect: crate::remote_recovery::retry::Retry::default(),
                        kwt: crate::remote_kwt::State::default(),
                        rex_refresh: None,
                        config,
                        native_host: runtime,
                        context: None,
                        cancellation: None,
                        constructive_cancellation: None,
                        attachment_attempts: Vec::new(),
                        renames: Vec::new(),
                        session_recoveries: Vec::new(),
                        generation: 0,
                    },
                );
        }
        self.scene
            .runtime
            .hosts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(item);
        retired
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::ManualRefreshRuntime;

    fn workspace_with_temp_config() -> (Workspace, Arc<ManualRefreshRuntime>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots,
            config: config::ApplicationConfig::default(),
        });
        (workspace, refresh, root)
    }

    #[test]
    fn exe_account_discovery_publishes_running_matching_vms_and_preserves_state_on_rename() {
        let (workspace, refresh, _root) = workspace_with_temp_config();
        workspace
            .scene
            .runtime
            .integrations
            .lock()
            .unwrap()
            .test_discoverer = Some(Arc::new(|_account, _cancel| {
            Ok(vec![
                ExeVmRecord {
                    vm_name: "api-box".to_owned(),
                    ssh_destination: "api-box.exe.xyz".to_owned(),
                    status: "running".to_owned(),
                    region: Some("iad".to_owned()),
                    region_display_name: None,
                    https_url: None,
                    tags: vec!["prod".to_owned()],
                },
                ExeVmRecord {
                    vm_name: "stopped-box".to_owned(),
                    ssh_destination: "stopped-box.exe.xyz".to_owned(),
                    status: "stopped".to_owned(),
                    region: None,
                    region_display_name: None,
                    https_url: None,
                    tags: vec!["prod".to_owned()],
                },
                ExeVmRecord {
                    vm_name: "qa-box".to_owned(),
                    ssh_destination: "qa-box.exe.xyz".to_owned(),
                    status: "running".to_owned(),
                    region: None,
                    region_display_name: None,
                    https_url: None,
                    tags: vec!["qa".to_owned()],
                },
            ])
        }));

        let saved = workspace
            .save_exe_accounts(&[ExeAccountDraft {
                config_key: "exe-dev".to_owned(),
                name: "Personal".to_owned(),
                ssh_destination: "exe.dev".to_owned(),
                tag_filter: "prod".to_owned(),
                enabled: true,
            }])
            .unwrap();
        assert_eq!(saved.len(), 1);
        assert!(workspace.snapshot().hosts().is_empty());

        workspace.discover_exe_accounts().unwrap();
        assert_eq!(
            workspace.exe_account_statuses().get("exe-dev"),
            Some(&ExeAccountStatus::Loading)
        );
        refresh.run_next_work();

        let hosts = workspace.snapshot().hosts().to_vec();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].id(), "ssh:exe-dev/exe-dev/api-box");
        assert_eq!(hosts[0].name(), "api-box");
        assert!(hosts[0].is_ssh());
        assert_eq!(
            workspace.exe_account_statuses().get("exe-dev"),
            Some(&ExeAccountStatus::Loaded {
                total_vms: 2,
                running_vms: 1,
                identity: ExeAccountIdentity::new("exe.dev", "prod"),
            })
        );

        // Display-only rename (and tag reordering) preserves discovered VMs and loaded status.
        workspace
            .save_exe_accounts(&[ExeAccountDraft {
                config_key: "exe-dev".to_owned(),
                name: "Primary".to_owned(),
                ssh_destination: "exe.dev".to_owned(),
                tag_filter: "PROD".to_owned(),
                enabled: true,
            }])
            .unwrap();
        assert_eq!(workspace.snapshot().hosts().len(), 1);
        assert!(matches!(
            workspace.exe_account_statuses().get("exe-dev"),
            Some(ExeAccountStatus::Loaded { .. })
        ));

        // Disabling the account removes its discovered VMs and clears status.
        workspace
            .save_exe_accounts(&[ExeAccountDraft {
                config_key: "exe-dev".to_owned(),
                name: "Primary".to_owned(),
                ssh_destination: "exe.dev".to_owned(),
                tag_filter: "PROD".to_owned(),
                enabled: false,
            }])
            .unwrap();
        assert!(workspace.snapshot().hosts().is_empty());
        assert!(workspace.exe_account_statuses().is_empty());
    }

    #[test]
    fn saving_or_removing_an_account_mid_discovery_clears_loading_and_drops_late_results() {
        let (workspace, refresh, _root) = workspace_with_temp_config();
        workspace
            .scene
            .runtime
            .integrations
            .lock()
            .unwrap()
            .test_discoverer = Some(Arc::new(|_account, _cancel| {
            Ok(vec![ExeVmRecord {
                vm_name: "late-box".to_owned(),
                ssh_destination: "late-box.exe.xyz".to_owned(),
                status: "running".to_owned(),
                region: None,
                region_display_name: None,
                https_url: None,
                tags: Vec::new(),
            }])
        }));

        workspace
            .save_exe_accounts(&[
                ExeAccountDraft {
                    config_key: "personal".to_owned(),
                    name: "Personal".to_owned(),
                    ssh_destination: "personal.exe.dev".to_owned(),
                    tag_filter: String::new(),
                    enabled: true,
                },
                ExeAccountDraft {
                    config_key: "work".to_owned(),
                    name: "Work".to_owned(),
                    ssh_destination: "work.exe.dev".to_owned(),
                    tag_filter: String::new(),
                    enabled: true,
                },
            ])
            .unwrap();
        workspace.discover_exe_accounts().unwrap();
        assert_eq!(
            workspace.exe_account_statuses().get("personal"),
            Some(&ExeAccountStatus::Loading)
        );
        assert_eq!(
            workspace.exe_account_statuses().get("work"),
            Some(&ExeAccountStatus::Loading)
        );

        // Removing one account mid-discovery cancels the run and clears Loading
        // for the surviving account too so it does not stay stuck.
        workspace
            .save_exe_accounts(&[ExeAccountDraft {
                config_key: "personal".to_owned(),
                name: "Personal".to_owned(),
                ssh_destination: "personal.exe.dev".to_owned(),
                tag_filter: String::new(),
                enabled: true,
            }])
            .unwrap();
        assert!(
            !workspace.exe_account_statuses().contains_key("personal"),
            "cancelled discovery must clear Loading on surviving accounts"
        );
        assert!(!workspace.exe_account_statuses().contains_key("work"));

        // Running the stale queued worker must not publish VMs or restore Loading.
        refresh.run_next_work();
        assert!(workspace.snapshot().hosts().is_empty());
        assert!(workspace.exe_account_statuses().is_empty());
    }

    #[test]
    fn closing_owning_window_mid_discovery_cancels_and_clears_loading_for_other_windows() {
        let (workspace, refresh, _root) = workspace_with_temp_config();
        let other = workspace.open_scene();
        workspace
            .scene
            .runtime
            .integrations
            .lock()
            .unwrap()
            .test_discoverer = Some(Arc::new(|_account, _cancel| {
            Ok(vec![ExeVmRecord {
                vm_name: "orphan-box".to_owned(),
                ssh_destination: "orphan-box.exe.xyz".to_owned(),
                status: "running".to_owned(),
                region: None,
                region_display_name: None,
                https_url: None,
                tags: Vec::new(),
            }])
        }));

        workspace
            .save_exe_accounts(&[ExeAccountDraft {
                config_key: "exe-dev".to_owned(),
                name: "Personal".to_owned(),
                ssh_destination: "exe.dev".to_owned(),
                tag_filter: String::new(),
                enabled: true,
            }])
            .unwrap();
        workspace.discover_exe_accounts().unwrap();
        assert_eq!(
            other.exe_account_statuses().get("exe-dev"),
            Some(&ExeAccountStatus::Loading)
        );

        workspace.close();
        assert!(
            !other.exe_account_statuses().contains_key("exe-dev"),
            "closing the owning window must immediately clear Loading for surviving windows"
        );
        refresh.run_next_work();
        assert!(other.snapshot().hosts().is_empty());
        assert!(other.exe_account_statuses().is_empty());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn discovery_skips_vms_matching_saved_ssh_hosts_and_starts_inventory_cadence() {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let (mut runtime, selected_host) = Workspace::application_runtime(
            config::TerminalAppearance::default(),
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        runtime.remote_controller =
            Some(host::KwtSshExecutable::from_absolute(std::env::current_exe().unwrap()).unwrap());
        runtime.ssh_executable =
            Some(host::SshExecutable::from_absolute(std::env::current_exe().unwrap()).unwrap());
        let workspace = Workspace {
            scene: crate::attach_scene(
                Arc::new(runtime),
                crate::WorkspaceContent::Shell,
                selected_host,
                None,
            ),
        };
        let mut app_config = config::ApplicationConfig::default();
        app_config
            .replace_ssh_hosts(
                &roots,
                vec![
                    config::SshHostSettings::new(
                        "Saved API",
                        "api-box.exe.xyz",
                        None,
                        None,
                        "",
                        None,
                    )
                    .unwrap(),
                ],
            )
            .unwrap();
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots,
            config: app_config,
        });
        assert!(
            !workspace
                .scene
                .runtime
                .inventory_cadence_started
                .load(Ordering::Acquire)
        );

        workspace
            .scene
            .runtime
            .integrations
            .lock()
            .unwrap()
            .test_discoverer = Some(Arc::new(|_account, _cancel| {
            Ok(vec![
                ExeVmRecord {
                    vm_name: "api-box".to_owned(),
                    ssh_destination: "API-BOX.exe.xyz".to_owned(),
                    status: "running".to_owned(),
                    region: None,
                    region_display_name: None,
                    https_url: None,
                    tags: Vec::new(),
                },
                ExeVmRecord {
                    vm_name: "worker-box".to_owned(),
                    ssh_destination: "worker-box.exe.xyz".to_owned(),
                    status: "running".to_owned(),
                    region: None,
                    region_display_name: None,
                    https_url: None,
                    tags: Vec::new(),
                },
            ])
        }));

        workspace
            .save_exe_accounts(&[ExeAccountDraft {
                config_key: "exe-dev".to_owned(),
                name: "Personal".to_owned(),
                ssh_destination: "exe.dev".to_owned(),
                tag_filter: String::new(),
                enabled: true,
            }])
            .unwrap();
        workspace.discover_exe_accounts().unwrap();
        refresh.run_next_work();

        let hosts = workspace.snapshot().hosts().to_vec();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].id(), "ssh:exe-dev/exe-dev/worker-box");
        assert!(
            workspace
                .scene
                .runtime
                .inventory_cadence_started
                .load(Ordering::Acquire),
            "publishing discovered hosts must start the inventory cadence"
        );
        assert_eq!(
            workspace.exe_account_statuses().get("exe-dev"),
            Some(&ExeAccountStatus::Loaded {
                total_vms: 2,
                running_vms: 2,
                identity: ExeAccountIdentity::new("exe.dev", ""),
            })
        );
        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }
}
