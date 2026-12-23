//! Live local Linux (`[local]`) and Windows WSL2 (`[wsl]`) settings
//! validation, persistence, and runtime reconfiguration.

use std::sync::atomic::Ordering;

use config::{LocalSettings, WslSettings};
use host::LocalConfig;

use crate::{
    HostConnectionState, KwtState, Workspace, WorkspaceError, begin_snapshot_write,
    invalidate_kwt_inventory, is_local_host_id, lock_live_navigation,
    reserve_constructive_inventory,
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
        let _navigation = lock_live_navigation(&self.scene)?;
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
        let _navigation = lock_live_navigation(&self.scene)?;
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
            self.reconfigure_local_runtime(next_config, None, validated.socket_directory())?;
        } else {
            self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        }

        Ok(LocalSettingsDraft::from(&validated))
    }

    fn reconfigure_local_runtime(
        &self,
        next_config: LocalConfig,
        wsl_endpoint_label: Option<&str>,
        socket_directory: Option<&str>,
    ) -> Result<(), WorkspaceError> {
        // Fence any in-flight local discovery and KWT inventory reads before
        // clearing the cached host handle so stale projects or sessions from
        // the previous distro or socket cannot linger or publish after the switch.
        let _generation = reserve_constructive_inventory(&self.scene.runtime);
        invalidate_kwt_inventory(&self.scene.runtime);
        {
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
            // directory always runs fresh capability admission.
            let old_host_id = self
                .scene
                .runtime
                .host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .map(|published| published.value.snapshot.endpoint().host_id().to_owned());
            if let Some(host_id) = old_host_id {
                crate::agent_hooks::cancel_host(&self.scene.runtime, &host_id);
            }
            if let Some(local_host) = self
                .scene
                .runtime
                .hosts
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter_mut()
                .find(|host| is_local_host_id(&host.id))
            {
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
        }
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
                snapshot: host::HostSnapshot::test_fixture(endpoint_label, "boot-new", 99, vec![]),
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

        let reloaded = config::ApplicationConfig::load(&roots).unwrap();
        assert_eq!(reloaded.local().tmux_binary(), "/usr/local/bin/tmux");
        assert_eq!(reloaded.local().socket_directory(), Some("/tmp/local-tmux"));
        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }
}
