//! Live local Linux (`[local]`) and Windows WSL2 (`[wsl]`) settings
//! validation, persistence, and runtime reconfiguration.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use config::{LocalSettings, WslSettings};
use host::LocalConfig;

use crate::{
    HostConnectionState, KwtState, NavigationFence, RetainedPresentations, Workspace,
    WorkspaceContent, WorkspaceError, begin_snapshot_write, bump_scene_revision,
    detach_scene_locked, drop_matching_kill_confirmations, finish_pending_creation,
    invalidate_pending_herdr_lifecycle, is_local_host_id, live_scenes, lock_live_navigation,
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WslSettingsDraft {
    pub distro: String,
    pub tmux_binary: String,
    pub socket_directory: String,
}

impl From<&WslSettings> for WslSettingsDraft {
    fn from(settings: &WslSettings) -> Self {
        Self {
            distro: settings.distro().unwrap_or_default().to_owned(),
            tmux_binary: settings.tmux_binary().to_owned(),
            socket_directory: settings.socket_directory().unwrap_or_default().to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LocalSettingsDraft {
    pub tmux_binary: String,
    pub socket_directory: String,
}

impl From<&LocalSettings> for LocalSettingsDraft {
    fn from(settings: &LocalSettings) -> Self {
        Self {
            tmux_binary: settings.tmux_binary().to_owned(),
            socket_directory: settings.socket_directory().unwrap_or_default().to_owned(),
        }
    }
}

fn preserve_kwt_metadata(mut next: LocalConfig, existing: Option<&LocalConfig>) -> LocalConfig {
    if let Some(existing) = existing {
        if let Some(bundle) = existing.kwt_bundle() {
            next = next.with_kwt_bundle(bundle.clone());
        }
        if let Some(root) = existing.kwt_helper_root()
            && let Ok(with_root) = next.clone().with_kwt_helper_root(root)
        {
            next = with_root;
        }
    }
    next
}

impl Workspace {
    /// Current saved Windows WSL2 settings (`[wsl]` in `config.toml`).
    #[must_use]
    pub fn configured_wsl_settings(&self) -> WslSettingsDraft {
        self.scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or_else(
                || WslSettingsDraft::from(&WslSettings::default()),
                |settings| WslSettingsDraft::from(settings.config.wsl()),
            )
    }

    /// Current saved local Linux tmux settings (`[local]` in `config.toml`).
    #[must_use]
    pub fn configured_local_settings(&self) -> LocalSettingsDraft {
        self.scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or_else(
                || LocalSettingsDraft::from(&LocalSettings::default()),
                |settings| LocalSettingsDraft::from(settings.config.local()),
            )
    }

    /// Whether this runtime currently has a Windows WSL2 executable available.
    #[must_use]
    pub fn has_wsl_host(&self) -> bool {
        self.scene
            .runtime
            .local_executable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|executable| !executable.is_native())
    }

    /// Validate and atomically save `[wsl]` settings. Preserves WSL runtime
    /// state when values are unchanged; when changed on a WSL runtime, clears
    /// stale distro admission and triggers a fresh background refresh off the
    /// UI thread.
    ///
    /// # Errors
    /// Returns an error for invalid fields, a closed scene, or config I/O
    /// failures.
    pub fn save_wsl_settings(
        &self,
        draft: &WslSettingsDraft,
    ) -> Result<WslSettingsDraft, WorkspaceError> {
        let _mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation = lock_live_navigation(&self.scene)?;
        let validated = WslSettings::new(
            Some(draft.distro.clone()),
            &draft.tmux_binary,
            Some(draft.socket_directory.clone()),
        )
        .map_err(|error| WorkspaceError::new(error.to_string()))?;

        let changed = {
            let mut settings = self
                .scene
                .runtime
                .settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let settings = settings
                .as_mut()
                .ok_or_else(|| WorkspaceError::new("WSL settings storage is unavailable"))?;
            let changed = settings.config.wsl() != &validated;
            let roots = settings.roots.clone();
            settings
                .config
                .replace_wsl(&roots, validated.clone())
                .map_err(|error| WorkspaceError::new(error.to_string()))?;
            changed
        };

        if changed && self.has_wsl_host() {
            let next_config = LocalConfig::configured(
                validated.distro().map(str::to_owned),
                validated.tmux_binary(),
                validated.socket_directory().map(str::to_owned),
            )
            .map_err(|error| WorkspaceError::new(error.to_string()))?;
            self.reconfigure_local_runtime(
                &navigation,
                next_config,
                Some(validated.distro().unwrap_or("Default distro")),
                validated.socket_directory(),
            )?;
        } else {
            self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        }

        Ok(WslSettingsDraft::from(&validated))
    }

    /// Validate and atomically save `[local]` Linux tmux settings. Preserves
    /// local runtime state when values are unchanged; when changed on a native
    /// Linux runtime, clears stale admission and refreshes discovery off the UI
    /// thread.
    ///
    /// # Errors
    /// Returns an error for invalid fields, a closed scene, or config I/O
    /// failures.
    pub fn save_local_settings(
        &self,
        draft: &LocalSettingsDraft,
    ) -> Result<LocalSettingsDraft, WorkspaceError> {
        let _mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation = lock_live_navigation(&self.scene)?;
        let validated =
            LocalSettings::new(&draft.tmux_binary, Some(draft.socket_directory.clone()))
                .map_err(|error| WorkspaceError::new(error.to_string()))?;

        let changed = {
            let mut settings = self
                .scene
                .runtime
                .settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let settings = settings
                .as_mut()
                .ok_or_else(|| WorkspaceError::new("Local host settings storage is unavailable"))?;
            let changed = settings.config.local() != &validated;
            let roots = settings.roots.clone();
            settings
                .config
                .replace_local(&roots, validated.clone())
                .map_err(|error| WorkspaceError::new(error.to_string()))?;
            changed
        };

        let is_native = self
            .scene
            .runtime
            .local_executable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(host::LocalExecutable::is_native);

        if changed && is_native {
            let next_config = LocalConfig::native(
                validated.tmux_binary(),
                validated.socket_directory().map(str::to_owned),
            )
            .map_err(|error| WorkspaceError::new(error.to_string()))?;
            self.reconfigure_local_runtime(
                &navigation,
                next_config,
                None,
                validated.socket_directory(),
            )?;
        } else {
            self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        }

        Ok(LocalSettingsDraft::from(&validated))
    }

    #[allow(clippy::too_many_lines)]
    fn reconfigure_local_runtime(
        &self,
        navigation: &NavigationFence<'_>,
        next_config: LocalConfig,
        wsl_endpoint_label: Option<&str>,
        socket_directory: Option<&str>,
    ) -> Result<(), WorkspaceError> {
        debug_assert!(
            navigation.fences(&self.scene),
            "the fence must belong to the initiating scene"
        );
        // Hold both publication fences across the configuration update,
        // `local_reconfigure_generation` bump, cached-host reset, in-flight
        // discovery/KWT cancellation, and host-row reset so no overlapping
        // refresh or KWT poll can reserve with the previous configuration or
        // publish stale state across the transition. Release both fences before
        // cancelling auxiliary tasks or locking other scenes' navigation locks.
        let local_host_id = {
            let _refresh_publication = self
                .scene
                .runtime
                .refresh_publication
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _kwt_publication = self
                .scene
                .runtime
                .kwt_publication
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
            {
                let mut guard = self
                    .scene
                    .runtime
                    .local_config
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let updated = preserve_kwt_metadata(next_config, guard.as_ref());
                *guard = Some(updated);
            }
            // Clear cached admission so a changed distro, binary, or socket
            // directory always runs fresh capability admission, and bump
            // `local_reconfigure_generation` under the host lock so in-flight
            // local refreshes, KWT reservations, saved-session listings, and
            // restore-open intents from the prior configuration are fenced out
            // atomically.
            let old_host_id = {
                let mut host_guard = self
                    .scene
                    .runtime
                    .host
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                self.scene
                    .runtime
                    .local_reconfigure_generation
                    .fetch_add(1, Ordering::AcqRel);
                host_guard
                    .take()
                    .map(|published| published.value.snapshot.endpoint().host_id().to_owned())
            };
            self.scene
                .runtime
                .refresh_generation
                .fetch_add(1, Ordering::AcqRel);
            if let Some(previous) = self
                .scene
                .runtime
                .discovery_cancel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                previous.cancel();
            }
            self.scene
                .runtime
                .kwt_refresh_generation
                .fetch_add(1, Ordering::AcqRel);
            if let Some(previous) = self
                .scene
                .runtime
                .kwt_discovery_cancel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                previous.cancel();
            }
            let mut local_host_id = old_host_id;
            if let Some(local_host) = self
                .scene
                .runtime
                .hosts
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter_mut()
                .find(|host| is_local_host_id(&host.id))
            {
                if local_host_id.is_none() {
                    local_host_id = Some(local_host.id.clone());
                }
                local_host.connection = HostConnectionState::Disconnected;
                local_host.diagnostic = None;
                local_host.sessions.clear();
                local_host.tmux_available = false;
                local_host.tmux_diagnostic = None;
                local_host.herdr_available = false;
                local_host.herdr_pane_split = false;
                local_host.herdr_sessions.clear();
                local_host.herdr_diagnostic = None;
                local_host.herdr_core_available = false;
                local_host.herdr_core_rows.clear();
                local_host.herdr_core_diagnostic = None;
                local_host.zellij_available = false;
                local_host.zellij_sessions.clear();
                local_host.zellij_diagnostic = None;
                local_host.projects.clear();
                local_host.directory_workspaces.clear();
                local_host.kwt_state = KwtState::Uninitialized;
                local_host.kwt_diagnostic = None;
                local_host.kwt_tmux_diagnostic = None;
                local_host.kwt_sessions.clear();
                local_host.rex_sessions.clear();
                local_host.rex_helper = None;
                local_host.rex_diagnostic = None;
                local_host.saved_tmux_sessions.clear();
                if let Some(label) = wsl_endpoint_label {
                    label.clone_into(&mut local_host.endpoint);
                }
                local_host.socket_directory = socket_directory.map(str::to_owned);
            }
            self.scene.runtime.revision.fetch_add(1, Ordering::Release);
            local_host_id
        };
        let mut retired_retained = Vec::new();
        {
            let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
            if let Some(host_id) = local_host_id.as_deref() {
                crate::agent_attention::clear_host(&self.scene.runtime, host_id);
                crate::agent_hooks::cancel_host(&self.scene.runtime, host_id);
                crate::kwt_directory::cancel_host(&self.scene.runtime, host_id);
                self.scene
                    .runtime
                    .saved_tmux_restores
                    .cancel_listing(host_id);
            }
            // Tear down active and retained local terminals, pending local
            // attachments, and local confirmation dialogs across every window
            // (without killing backend sessions or disturbing active SSH views).
            for scene in live_scenes(&self.scene.runtime) {
                let _scene_nav = if Arc::ptr_eq(&scene, &self.scene) {
                    None
                } else {
                    Some(
                        scene
                            .navigation
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                    )
                };
                let active_is_local = matches!(
                    &*scene
                        .state
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                    WorkspaceContent::Terminal { host_id, .. }
                        | WorkspaceContent::Attaching { host_id, .. }
                        | WorkspaceContent::SessionEnded { host_id, .. }
                        if is_local_host_id(host_id)
                ) || local_host_id.as_deref().is_some_and(|host_id| {
                    crate::rex::is_on_host(&scene, host_id)
                        || crate::herdr_tab::is_on_host(&scene, host_id)
                });
                if active_is_local {
                    detach_scene_locked(&scene);
                } else {
                    if let Some(pending) = scene
                        .pending_creation
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take()
                    {
                        pending.cancellation.cancel();
                        finish_pending_creation(&scene.runtime, &pending);
                    }
                    scene
                        .attachment
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .invalidate();
                    invalidate_pending_herdr_lifecycle(&scene);
                }
                crate::scene::invalidate_pending_kwt_removal(&scene);
                let retained = std::mem::replace(
                    &mut *scene
                        .retained_presentations
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                    RetainedPresentations::new(),
                );
                retired_retained.push(retained);
                if let Some(host_id) = local_host_id.as_deref() {
                    crate::ended_session::forget_host(&scene, host_id);
                }
                bump_scene_revision(&scene);
            }
            self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        }
        drop(retired_retained);
        drop_matching_kill_confirmations(
            &self.scene.runtime,
            |pending| is_local_host_id(pending.selection.host_id()),
            |selection| is_local_host_id(selection.host_id()),
        );
        self.refresh_locked()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::tests::ManualRefreshRuntime;

    struct RecordingDiscovery {
        calls: Mutex<Vec<(LocalConfig, bool)>>,
        snapshot: host::HostSnapshot,
    }

    impl RecordingDiscovery {
        fn new(endpoint_label: &str) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                snapshot: host::HostSnapshot::test_fixture(
                    endpoint_label,
                    "boot-new",
                    99,
                    vec![session::DiscoveredSession::new(
                        "work",
                        session::SessionIdentity::new(42, "$1", 100),
                        0,
                    )],
                ),
            }
        }
    }

    impl crate::LocalDiscovery for RecordingDiscovery {
        fn discover(
            &self,
            config: LocalConfig,
            executable: host::LocalExecutable,
            existing_host: Option<crate::RuntimeHost>,
            _cancellation: &host::CancellationToken,
        ) -> Result<crate::HostContext, host::HostError> {
            self.calls
                .lock()
                .unwrap()
                .push((config.clone(), existing_host.is_some()));
            let host = existing_host.unwrap_or_else(|| {
                host::LocalHost::with_executable(
                    config,
                    Arc::new(host::StdCommandRunner),
                    executable,
                )
            });
            Ok(crate::HostContext {
                host,
                snapshot: self.snapshot.clone(),
            })
        }
    }

    fn seed_ready_local_host_with_project(
        workspace: &Workspace,
        endpoint_label: &str,
        executable: host::LocalExecutable,
    ) {
        let snapshot = host::HostSnapshot::test_fixture(endpoint_label, "boot-old", 10, vec![]);
        let runner: Arc<dyn host::CommandRunner> = Arc::new(host::StdCommandRunner);
        let host = host::LocalHost::with_executable(LocalConfig::default(), runner, executable);
        *workspace.scene.runtime.host.lock().unwrap() = Some(crate::Published::new(
            crate::HostContext { host, snapshot },
            1,
        ));
        let mut hosts = workspace.scene.runtime.hosts.write().unwrap();
        let local = hosts
            .iter_mut()
            .find(|host| is_local_host_id(&host.id))
            .unwrap();
        local.connection = HostConnectionState::Ready;
        local.kwt_state = KwtState::Ready;
        local.projects.push(crate::ProjectItem::new(
            "widget",
            "widget",
            "/work/widget",
            "fp-1",
            Vec::new(),
        ));
    }

    #[test]
    fn wsl_settings_save_reconfigures_only_when_values_change() {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let discovery = Arc::new(RecordingDiscovery::new("Ubuntu-24.04"));
        let wsl_exec = host::WslExecutable::from_absolute(std::ffi::OsString::from(
            r"C:\Windows\System32\wsl.exe",
        ))
        .unwrap();
        let spec = crate::LocalHostSpec::available(LocalConfig::default(), wsl_exec.clone());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            Some(spec),
            discovery.clone(),
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots: roots.clone(),
            config: config::ApplicationConfig::default(),
        });
        seed_ready_local_host_with_project(
            &workspace,
            "Default distro",
            host::LocalExecutable::Wsl(wsl_exec),
        );
        assert_eq!(workspace.snapshot().hosts()[0].projects().len(), 1);

        assert!(workspace.has_wsl_host());
        // Saving unchanged defaults must not schedule a refresh or clear live state.
        let unchanged = workspace.configured_wsl_settings();
        workspace.save_wsl_settings(&unchanged).unwrap();
        assert!(refresh.work.lock().unwrap().is_empty());
        assert_eq!(
            workspace.snapshot().hosts()[0].connection(),
            HostConnectionState::Ready
        );
        assert_eq!(workspace.snapshot().hosts()[0].projects().len(), 1);

        // Changing distro clears old projects and cached host, marks host Connecting,
        // and runs discovery with the updated LocalConfig and no cached host.
        let saved = workspace
            .save_wsl_settings(&WslSettingsDraft {
                distro: "Ubuntu-24.04".to_owned(),
                tmux_binary: "/opt/tmux/bin/tmux".to_owned(),
                socket_directory: "/run/user/1000/tmux".to_owned(),
            })
            .unwrap();
        assert_eq!(saved.distro, "Ubuntu-24.04");
        assert_eq!(saved.tmux_binary, "/opt/tmux/bin/tmux");
        assert_eq!(saved.socket_directory, "/run/user/1000/tmux");
        assert_eq!(
            workspace.snapshot().hosts()[0].connection(),
            HostConnectionState::Connecting
        );
        assert!(workspace.snapshot().hosts()[0].projects().is_empty());
        assert_eq!(workspace.snapshot().hosts()[0].endpoint(), "Ubuntu-24.04");
        assert_eq!(
            workspace.snapshot().hosts()[0].socket_directory(),
            Some("/run/user/1000/tmux")
        );

        refresh.run_next_work();
        let expected_config = LocalConfig::configured(
            Some("Ubuntu-24.04".to_owned()),
            "/opt/tmux/bin/tmux",
            Some("/run/user/1000/tmux".to_owned()),
        )
        .unwrap();
        let calls = discovery.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, expected_config);
        assert!(
            !calls[0].1,
            "reconfigured distro must not reuse cached host"
        );
        drop(calls);

        // Successful discovery must restore tmux creation and session rename
        // availability after reconfiguration cleared them.
        {
            let mut hosts = workspace.scene.runtime.hosts.write().unwrap();
            hosts[0].kwt_state = KwtState::Ready;
            hosts[0].kwt_diagnostic = None;
        }
        let snapshot = workspace.snapshot();
        let host = &snapshot.hosts()[0];
        assert!(host.tmux_available());
        assert!(host.tmux_diagnostic().is_none());
        let selection = crate::SessionSelection::new(host.id(), host.endpoint(), "work");
        assert!(crate::can_rename_session(host, &selection));

        let reloaded = config::ApplicationConfig::load(&roots).unwrap();
        assert_eq!(reloaded.wsl().distro(), Some("Ubuntu-24.04"));
        assert_eq!(reloaded.wsl().tmux_binary(), "/opt/tmux/bin/tmux");
        assert_eq!(
            reloaded.wsl().socket_directory(),
            Some("/run/user/1000/tmux")
        );
        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }

    #[test]
    fn local_settings_save_validates_and_reconfigures_native_linux_runtime() {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let discovery = Arc::new(RecordingDiscovery::new("Local"));
        let spec = crate::LocalHostSpec::native(LocalConfig::default());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            Some(spec),
            discovery.clone(),
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots: roots.clone(),
            config: config::ApplicationConfig::default(),
        });
        seed_ready_local_host_with_project(&workspace, "Local", host::LocalExecutable::Native);
        assert_eq!(workspace.snapshot().hosts()[0].projects().len(), 1);

        assert!(!workspace.has_wsl_host());
        assert!(
            workspace
                .save_local_settings(&LocalSettingsDraft {
                    tmux_binary: "relative/tmux".to_owned(),
                    socket_directory: String::new(),
                })
                .is_err()
        );

        let saved = workspace
            .save_local_settings(&LocalSettingsDraft {
                tmux_binary: "/usr/local/bin/tmux".to_owned(),
                socket_directory: "/tmp/local-tmux".to_owned(),
            })
            .unwrap();
        assert_eq!(saved.tmux_binary, "/usr/local/bin/tmux");
        assert_eq!(saved.socket_directory, "/tmp/local-tmux");
        assert_eq!(
            workspace.snapshot().hosts()[0].connection(),
            HostConnectionState::Connecting
        );
        assert!(workspace.snapshot().hosts()[0].projects().is_empty());
        assert_eq!(
            workspace.snapshot().hosts()[0].socket_directory(),
            Some("/tmp/local-tmux")
        );

        refresh.run_next_work();
        let expected_config =
            LocalConfig::native("/usr/local/bin/tmux", Some("/tmp/local-tmux".to_owned())).unwrap();
        let calls = discovery.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, expected_config);
        assert!(
            !calls[0].1,
            "reconfigured local host must not reuse cached host"
        );
        drop(calls);

        // Successful discovery must restore tmux creation and session rename
        // availability after reconfiguration cleared them.
        {
            let mut hosts = workspace.scene.runtime.hosts.write().unwrap();
            hosts[0].kwt_state = KwtState::Ready;
            hosts[0].kwt_diagnostic = None;
        }
        let snapshot = workspace.snapshot();
        let host = &snapshot.hosts()[0];
        assert!(host.tmux_available());
        assert!(host.tmux_diagnostic().is_none());
        let selection = crate::SessionSelection::new(host.id(), host.endpoint(), "work");
        assert!(crate::can_rename_session(host, &selection));

        let reloaded = config::ApplicationConfig::load(&roots).unwrap();
        assert_eq!(reloaded.local().tmux_binary(), "/usr/local/bin/tmux");
        assert_eq!(reloaded.local().socket_directory(), Some("/tmp/local-tmux"));
        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn reconfigure_local_runtime_detaches_local_terminals_clears_retained_and_cancels_local_kills_across_windows()
     {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let discovery = Arc::new(RecordingDiscovery::new("Local"));
        let spec = crate::LocalHostSpec::native(LocalConfig::default());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            Some(spec),
            discovery,
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots,
            config: config::ApplicationConfig::default(),
        });
        seed_ready_local_host_with_project(&workspace, "Local", host::LocalExecutable::Native);

        let other = workspace.open_scene();
        let remote_window = workspace.open_scene();

        let local_snapshot = workspace
            .scene
            .runtime
            .host
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .value
            .snapshot
            .clone();
        let local_host = workspace
            .scene
            .runtime
            .host
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .value
            .host
            .clone();
        let local_id = local_snapshot.endpoint().host_id().to_owned();
        let local_selection = crate::SessionSelection::new(&local_id, "Local", "work");
        let attach_request = crate::AttachRequest {
            host_id: local_id.clone(),
            host: local_host.clone(),
            endpoint: local_snapshot.endpoint().clone(),
            runtime: local_snapshot.runtime().clone(),
            target: crate::AttachTarget::Tmux(session::SessionIdentity::new(42, "$1", 100)),
            attached_tmux_client: None,
            exact_worktree_attach: false,
            attach_only: false,
            name: "work".to_owned(),
            inventory_generation: 1,
        };

        let blank_surface = || {
            Arc::new(surface::SurfaceStore::new(surface::SurfaceFrame::blank(
                1,
                surface::GridSize::new(80, 24).unwrap(),
            )))
        };
        let local_target = |name: &str, id: &str| crate::KillTarget::Tmux {
            host: local_host.clone(),
            target: Arc::new(host::LiveSessionTarget::test_fixture(
                &local_snapshot,
                name,
                session::SessionIdentity::new(42, id, 100),
            )),
        };

        // Window 1 (`workspace`): active local terminal + pending local attachment + local kill confirmation.
        *workspace.scene.state.write().unwrap() = WorkspaceContent::Terminal {
            host_id: local_id.clone(),
            endpoint: "Local".to_owned(),
            session: "work".to_owned(),
            kind: crate::SessionKind::Tmux,
            presentation_id: 7,
            surface: blank_surface(),
        };
        workspace
            .scene
            .attachment
            .lock()
            .unwrap()
            .reserve(attach_request.clone(), host::AttachTerm::Xterm256Color);
        let kill_gen = crate::invalidate_pending_kill(&workspace.scene);
        assert!(crate::publish_pending_kill(
            &workspace.scene,
            crate::PendingKill {
                generation: kill_gen,
                selection: local_selection.clone(),
                target: local_target("work", "$1"),
            },
        ));

        // Window 2 (`other`): Shell view with retained local restart, local kill
        // confirmation, and a pending local saved-session opening intent.
        *other.scene.selected_host.write().unwrap() = Some(local_id.clone());
        let local_restore_intent =
            crate::saved_sessions::begin_restore_intent(&other.scene, &local_id);
        assert!(other.saved_restore_intent_is_current(&local_restore_intent));
        other
            .scene
            .retained_presentations
            .lock()
            .unwrap()
            .restarting
            .push(crate::RetainedRestart {
                key: attach_request.presentation_key(),
                selection: local_selection.clone(),
                attachment: crate::ActiveAttachment {
                    request: attach_request,
                    term: host::AttachTerm::Xterm256Color,
                    generation: 1,
                    fallback: None,
                },
                presentation_id: 9,
            });
        let other_kill_gen = crate::invalidate_pending_kill(&other.scene);
        assert!(crate::publish_pending_kill(
            &other.scene,
            crate::PendingKill {
                generation: other_kill_gen,
                selection: local_selection,
                target: local_target("work", "$1"),
            },
        ));

        // Window 3 (`remote_window`): unrelated SSH session view, SSH kill
        // confirmation, and SSH saved-session opening intent must survive.
        *remote_window.scene.selected_host.write().unwrap() = Some("ssh:studio".to_owned());
        let remote_restore_intent =
            crate::saved_sessions::begin_restore_intent(&remote_window.scene, "ssh:studio");
        assert!(remote_window.saved_restore_intent_is_current(&remote_restore_intent));
        *remote_window.scene.state.write().unwrap() = WorkspaceContent::Terminal {
            host_id: "ssh:studio".to_owned(),
            endpoint: "studio.example".to_owned(),
            session: "build".to_owned(),
            kind: crate::SessionKind::Tmux,
            presentation_id: 11,
            surface: blank_surface(),
        };
        let remote_kill_gen = crate::invalidate_pending_kill(&remote_window.scene);
        assert!(crate::publish_pending_kill(
            &remote_window.scene,
            crate::PendingKill {
                generation: remote_kill_gen,
                selection: crate::SessionSelection::new("ssh:studio", "studio.example", "build"),
                target: local_target("build", "$2"),
            },
        ));

        workspace
            .save_local_settings(&LocalSettingsDraft {
                tmux_binary: "/usr/local/bin/tmux".to_owned(),
                socket_directory: "/tmp/reconfigured-tmux".to_owned(),
            })
            .unwrap();

        // Local active terminal is detached, pending attachment cleared, retained
        // presentations cleared across all windows, local saved-session opening
        // intent invalidated even on Shell views, and local kill confirmations
        // dropped.
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::Shell
        ));
        assert!(
            workspace
                .scene
                .attachment
                .lock()
                .unwrap()
                .active()
                .is_none()
        );
        assert!(workspace.session_kill_confirmation().is_none());
        assert!(other.session_kill_confirmation().is_none());
        assert!(
            !other.saved_restore_intent_is_current(&local_restore_intent),
            "pending local saved-session opening intent must invalidate on reconfiguration"
        );
        assert!(
            !other
                .scene
                .retained_presentations
                .lock()
                .unwrap()
                .has_workers()
        );

        // Unrelated SSH terminal view, SSH kill confirmation, and SSH restore
        // intent remain intact.
        assert!(matches!(
            remote_window.snapshot().content(),
            WorkspaceContent::Terminal { host_id, .. } if host_id == "ssh:studio"
        ));
        assert!(remote_window.session_kill_confirmation().is_some());
        assert!(remote_window.saved_restore_intent_is_current(&remote_restore_intent));

        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn reconfigure_local_runtime_cancels_and_rejects_stale_saved_session_listings() {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let discovery = Arc::new(RecordingDiscovery::new("Ubuntu"));
        let kwt_bundle = host::KwtBundle::new(
            "0123456789abcdef0123456789abcdef01234567",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            b"kwt-stub".as_slice(),
        )
        .unwrap();
        let wsl_exec = host::WslExecutable::from_absolute(std::ffi::OsString::from(
            r"C:\Windows\System32\wsl.exe",
        ))
        .unwrap();
        let spec = crate::LocalHostSpec::available(
            LocalConfig::default().with_kwt_bundle(kwt_bundle),
            wsl_exec.clone(),
        );
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            Some(spec),
            discovery,
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots,
            config: config::ApplicationConfig::default(),
        });
        seed_ready_local_host_with_project(
            &workspace,
            "Ubuntu",
            host::LocalExecutable::Wsl(wsl_exec.clone()),
        );

        let local_snapshot = workspace
            .scene
            .runtime
            .host
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .value
            .snapshot
            .clone();
        let local_id = local_snapshot.endpoint().host_id().to_owned();
        assert_eq!(
            workspace.snapshot().hosts()[0].id(),
            local_id,
            "test must target the actual registered local host row"
        );
        let make_saved = |id: &str, session: &str, socket_path: &str| host::SavedTmuxSession {
            id: id.to_owned(),
            session: session.to_owned(),
            socket: host::SavedTmuxSocket {
                name: Some("default".to_owned()),
                path: socket_path.to_owned(),
            },
            windows: 1,
            panes: 1,
            agents: Vec::new(),
            interrupted: Vec::new(),
            worktree: false,
            name_taken: false,
            saved_at: 1_766_448_000_000,
            is_restoring: false,
        };

        // 1. Prove a current listing populates the registered host row.
        let initial_reconfigure_gen = workspace
            .scene
            .runtime
            .local_reconfigure_generation
            .load(Ordering::Acquire);
        crate::saved_sessions::publish_local_saved_sessions(
            &workspace.scene,
            &local_id,
            initial_reconfigure_gen,
            local_snapshot.endpoint(),
            local_snapshot.runtime(),
            None,
            vec![make_saved("saved-1", "current", "/tmp/tmux-1000/default")],
        );
        assert_eq!(
            workspace.snapshot().hosts()[0]
                .saved_tmux_sessions()
                .iter()
                .map(|entry| entry.session.as_str())
                .collect::<Vec<_>>(),
            vec!["current"]
        );

        // 2. Prove a routine same-host refresh (which advances `published.generation`
        // without changing local configuration) still allows an overlapping
        // saved-session listing to publish.
        let runner: Arc<dyn host::CommandRunner> = Arc::new(host::StdCommandRunner);
        let refreshed_host = host::LocalHost::with_executable(
            LocalConfig::default(),
            runner,
            host::LocalExecutable::Wsl(wsl_exec),
        );
        let _ = crate::publish_discovered_host(
            &workspace.scene,
            crate::HostContext {
                host: refreshed_host,
                snapshot: local_snapshot.clone(),
            },
            42,
        );
        crate::saved_sessions::publish_local_saved_sessions(
            &workspace.scene,
            &local_id,
            initial_reconfigure_gen,
            local_snapshot.endpoint(),
            local_snapshot.runtime(),
            None,
            vec![make_saved(
                "saved-2",
                "after-refresh",
                "/tmp/tmux-1000/default",
            )],
        );
        assert_eq!(
            workspace.snapshot().hosts()[0]
                .saved_tmux_sessions()
                .iter()
                .map(|entry| entry.session.as_str())
                .collect::<Vec<_>>(),
            vec!["after-refresh"],
            "listings overlapping a routine same-host refresh must still publish"
        );

        // 3. Queue an in-flight saved-session refresh, then reconfigure local
        // settings (bumping `local_reconfigure_generation` and clearing saved
        // sessions).
        crate::saved_sessions::refresh_local(&workspace.scene);
        assert_eq!(refresh.work.lock().unwrap().len(), 1);
        workspace
            .save_wsl_settings(&WslSettingsDraft {
                distro: "Ubuntu".to_owned(),
                tmux_binary: "/usr/local/bin/tmux".to_owned(),
                socket_directory: "/tmp/new-tmux".to_owned(),
            })
            .unwrap();
        let mut queued = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        assert!(queued.len() >= 2);
        queued.remove(0)();
        for task in queued {
            task();
        }
        assert!(
            workspace.snapshot().hosts()[0]
                .saved_tmux_sessions()
                .is_empty()
        );

        // 4. Prove a stale listing carrying the old `local_reconfigure_generation`
        // is rejected even when its endpoint, runtime, and socket directory match
        // the newly published ready host.
        let new_snapshot = workspace
            .scene
            .runtime
            .host
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .value
            .snapshot
            .clone();
        crate::saved_sessions::publish_local_saved_sessions(
            &workspace.scene,
            &local_id,
            initial_reconfigure_gen,
            new_snapshot.endpoint(),
            new_snapshot.runtime(),
            Some("/tmp/new-tmux"),
            vec![make_saved(
                "saved-old",
                "stale-entry",
                "/tmp/new-tmux/tmux-1000/default",
            )],
        );
        assert!(
            workspace.snapshot().hosts()[0]
                .saved_tmux_sessions()
                .is_empty(),
            "stale saved-session listing from prior local reconfiguration must be rejected"
        );
    }

    #[test]
    fn stale_local_refresh_capture_cannot_cancel_reconfigured_refresh_or_change_host_state() {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let discovery = Arc::new(RecordingDiscovery::new("Ubuntu-24.04"));
        let wsl_exec = host::WslExecutable::from_absolute(std::ffi::OsString::from(
            r"C:\Windows\System32\wsl.exe",
        ))
        .unwrap();
        let spec = crate::LocalHostSpec::available(LocalConfig::default(), wsl_exec.clone());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            Some(spec),
            discovery,
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots,
            config: config::ApplicationConfig::default(),
        });
        seed_ready_local_host_with_project(
            &workspace,
            "Default distro",
            host::LocalExecutable::Wsl(wsl_exec),
        );

        // Capture refresh inputs (reconfigure_generation + old LocalConfig) before
        // another window saves new WSL settings.
        let stale_input = workspace
            .capture_local_refresh_input()
            .expect("capture pre-reconfigure local refresh input");

        workspace
            .save_wsl_settings(&WslSettingsDraft {
                distro: "Ubuntu-24.04".to_owned(),
                tmux_binary: "/opt/tmux/bin/tmux".to_owned(),
                socket_directory: "/run/user/1000/tmux".to_owned(),
            })
            .unwrap();

        let replacement_token = workspace
            .scene
            .runtime
            .discovery_cancel
            .lock()
            .unwrap()
            .clone()
            .expect("reconfigure must reserve a replacement discovery token");
        let replacement_generation = workspace
            .scene
            .runtime
            .refresh_generation
            .load(Ordering::Acquire);
        let queued_before = refresh.work.lock().unwrap().len();
        let host_before = workspace.snapshot().hosts()[0].clone();
        assert!(!replacement_token.is_cancelled());

        // Attempting to reserve with the stale capture must abort without
        // cancelling the replacement token, bumping refresh_generation, queuing
        // work, or modifying host state.
        assert!(
            !workspace.start_refresh(stale_input, crate::RefreshPresentation::Connecting),
            "stale local refresh capture must not reserve after reconfiguration"
        );
        assert!(
            !replacement_token.is_cancelled(),
            "stale local refresh must not cancel the replacement refresh"
        );
        assert_eq!(
            workspace
                .scene
                .runtime
                .refresh_generation
                .load(Ordering::Acquire),
            replacement_generation
        );
        assert_eq!(refresh.work.lock().unwrap().len(), queued_before);
        assert_eq!(workspace.snapshot().hosts()[0], host_before);

        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn stale_kwt_refresh_capture_cannot_cancel_reconfigured_kwt_or_set_refreshing() {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let discovery = Arc::new(RecordingDiscovery::new("Ubuntu-24.04"));
        let kwt_bundle = host::KwtBundle::new(
            "0123456789abcdef0123456789abcdef01234567",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            b"kwt-stub".as_slice(),
        )
        .unwrap();
        let wsl_exec = host::WslExecutable::from_absolute(std::ffi::OsString::from(
            r"C:\Windows\System32\wsl.exe",
        ))
        .unwrap();
        let spec = crate::LocalHostSpec::available(
            LocalConfig::default().with_kwt_bundle(kwt_bundle),
            wsl_exec.clone(),
        );
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            Some(spec),
            discovery,
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots,
            config: config::ApplicationConfig::default(),
        });
        seed_ready_local_host_with_project(
            &workspace,
            "Ubuntu-24.04",
            host::LocalExecutable::Wsl(wsl_exec),
        );

        // Capture KWT refresh context before reconfiguring socket directory on
        // the same distro endpoint name so endpoint matching alone cannot reject it.
        let stale_capture = crate::scene::capture_kwt_refresh(&workspace.scene)
            .expect("capture pre-reconfigure kwt refresh");
        let late_stale_capture = crate::scene::capture_kwt_refresh(&workspace.scene)
            .expect("capture pre-reconfigure kwt refresh again");

        workspace
            .save_wsl_settings(&WslSettingsDraft {
                distro: "Ubuntu-24.04".to_owned(),
                tmux_binary: "/opt/tmux/bin/tmux".to_owned(),
                socket_directory: "/run/user/1000/tmux".to_owned(),
            })
            .unwrap();

        // While the replacement local host is still Connecting (kwt_state ==
        // Uninitialized), reserving with the stale capture must be rejected and
        // leave kwt_state Uninitialized rather than setting Refreshing.
        let gen_while_connecting = workspace
            .scene
            .runtime
            .kwt_refresh_generation
            .load(Ordering::Acquire);
        assert!(
            crate::scene::reserve_kwt_refresh_from_capture(&workspace.scene, stale_capture, true)
                .is_none(),
            "stale KWT capture must not reserve after reconfiguration"
        );
        assert_eq!(
            workspace
                .scene
                .runtime
                .kwt_refresh_generation
                .load(Ordering::Acquire),
            gen_while_connecting
        );
        assert!(!workspace.snapshot().hosts()[0].kwt_refreshing());

        // Complete the replacement discovery, which reserves its own KWT
        // refresh, and prove the other stale capture cannot cancel that one.
        refresh.run_next_work();
        let replacement_token = workspace
            .scene
            .runtime
            .kwt_discovery_cancel
            .lock()
            .unwrap()
            .clone()
            .expect("replacement discovery must reserve a KWT refresh token");
        let replacement_kwt_gen = workspace
            .scene
            .runtime
            .kwt_refresh_generation
            .load(Ordering::Acquire);
        assert!(!replacement_token.is_cancelled());

        let host_before = workspace.snapshot().hosts()[0].clone();
        assert!(
            crate::scene::reserve_kwt_refresh_from_capture(
                &workspace.scene,
                late_stale_capture,
                true
            )
            .is_none(),
            "stale KWT capture must not cancel the replacement KWT refresh"
        );
        assert!(!replacement_token.is_cancelled());
        assert_eq!(
            workspace
                .scene
                .runtime
                .kwt_refresh_generation
                .load(Ordering::Acquire),
            replacement_kwt_gen
        );
        assert_eq!(workspace.snapshot().hosts()[0], host_before);

        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn overlapping_refresh_and_kwt_reservations_block_until_reconfiguration_commits() {
        let root = tempfile::tempdir().unwrap();
        let roots = config::Roots {
            ghosthub_home: root.path().display().to_string(),
            config: root.path().join("config").display().to_string(),
            state: root.path().join("state").display().to_string(),
            helpers: root.path().join("helpers").display().to_string(),
        };
        let refresh = Arc::new(ManualRefreshRuntime::default());
        let discovery = Arc::new(RecordingDiscovery::new("Ubuntu-24.04"));
        let kwt_bundle = host::KwtBundle::new(
            "0123456789abcdef0123456789abcdef01234567",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            b"kwt-stub".as_slice(),
        )
        .unwrap();
        let wsl_exec = host::WslExecutable::from_absolute(std::ffi::OsString::from(
            r"C:\Windows\System32\wsl.exe",
        ))
        .unwrap();
        let spec = crate::LocalHostSpec::available(
            LocalConfig::configured(
                Some("Ubuntu-24.04".to_owned()),
                "/usr/bin/tmux",
                Some("/tmp/old-tmux".to_owned()),
            )
            .unwrap()
            .with_kwt_bundle(kwt_bundle.clone()),
            wsl_exec.clone(),
        );
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            Some(spec),
            discovery.clone(),
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots,
            config: config::ApplicationConfig::default(),
        });
        seed_ready_local_host_with_project(
            &workspace,
            "Ubuntu-24.04",
            host::LocalExecutable::Wsl(wsl_exec),
        );

        // Capture both a local refresh input and a KWT refresh context before
        // reconfiguration starts.
        let stale_refresh = workspace
            .capture_local_refresh_input()
            .expect("capture pre-reconfigure local refresh input");
        let stale_kwt = crate::scene::capture_kwt_refresh(&workspace.scene)
            .expect("capture pre-reconfigure KWT refresh");

        // Hold `runtime.host` so `reconfigure_local_runtime` pauses right after
        // writing the new `local_config` and before bumping
        // `local_reconfigure_generation` / clearing `runtime.host`.
        let host_guard = workspace.scene.runtime.host.lock().unwrap();
        let save_workspace = Workspace {
            scene: Arc::clone(&workspace.scene),
        };
        let save_thread = std::thread::spawn(move || {
            save_workspace.save_wsl_settings(&WslSettingsDraft {
                distro: "Ubuntu-24.04".to_owned(),
                tmux_binary: "/opt/tmux/bin/tmux".to_owned(),
                socket_directory: "/run/user/1000/tmux".to_owned(),
            })
        });

        // Deterministically wait until `reconfigure_local_runtime` has updated
        // `local_config` and is now blocked on `runtime.host`.
        while workspace
            .scene
            .runtime
            .local_config
            .read()
            .unwrap()
            .as_ref()
            .and_then(LocalConfig::socket_directory)
            != Some("/run/user/1000/tmux")
        {
            std::thread::yield_now();
        }

        // Both publication fences must already be held across the config write,
        // host reset, and generation bump so overlapping polls cannot slip into
        // the transition window.
        assert!(
            workspace
                .scene
                .runtime
                .refresh_publication
                .try_lock()
                .is_err(),
            "refresh_publication must stay locked across local reconfiguration"
        );
        assert!(
            workspace.scene.runtime.kwt_publication.try_lock().is_err(),
            "kwt_publication must stay locked across local reconfiguration"
        );

        let (refresh_ready_tx, refresh_ready_rx) = std::sync::mpsc::channel();
        let refresh_runtime = Arc::clone(&workspace.scene.runtime);
        let stale_refresh_gen = stale_refresh.reconfigure_generation;
        let refresh_reserver = std::thread::spawn(move || {
            refresh_ready_tx.send(()).unwrap();
            crate::runtime::reserve_refresh_if_current(
                &refresh_runtime,
                stale_refresh_gen,
                &crate::CancellationToken::new(),
            )
        });

        let (kwt_ready_tx, kwt_ready_rx) = std::sync::mpsc::channel();
        let kwt_scene = Arc::clone(&workspace.scene);
        let kwt_reserver = std::thread::spawn(move || {
            kwt_ready_tx.send(()).unwrap();
            crate::scene::reserve_kwt_refresh_from_capture(&kwt_scene, stale_kwt, true)
        });

        refresh_ready_rx.recv().unwrap();
        kwt_ready_rx.recv().unwrap();

        // Release `runtime.host` so reconfiguration finishes atomically before
        // either overlapping reservation can acquire its publication fence.
        drop(host_guard);

        save_thread.join().unwrap().unwrap();
        assert!(
            refresh_reserver.join().unwrap().is_none(),
            "overlapping pre-reconfigure refresh reservation must be rejected"
        );
        assert!(
            kwt_reserver.join().unwrap().is_none(),
            "overlapping pre-reconfigure KWT reservation must be rejected"
        );

        // The replacement discovery must run with the new settings and no
        // cached host from before reconfiguration, and KWT must not be stuck
        // refreshing while discovery is still in flight.
        assert!(!workspace.snapshot().hosts()[0].kwt_refreshing());
        refresh.run_next_work();
        let expected_config = LocalConfig::configured(
            Some("Ubuntu-24.04".to_owned()),
            "/opt/tmux/bin/tmux",
            Some("/run/user/1000/tmux".to_owned()),
        )
        .unwrap()
        .with_kwt_bundle(kwt_bundle);
        let calls = discovery.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, expected_config);
        assert!(
            !calls[0].1,
            "replacement discovery must not reuse old cached host"
        );
        drop(calls);

        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }
}
