//! Live local Linux (`[local]`) and Windows WSL2 (`[wsl]`) settings
//! validation, persistence, and runtime reconfiguration.

use std::sync::atomic::Ordering;

use config::{LocalSettings, WslSettings};
use host::LocalConfig;

use crate::{
    Workspace, WorkspaceError, begin_snapshot_write, cancel_refresh, is_local_host_id,
    lock_live_navigation,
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
        cancel_refresh(&self.scene.runtime);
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
            *self
                .scene
                .runtime
                .host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            if let Some(local_host) = self
                .scene
                .runtime
                .hosts
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter_mut()
                .find(|host| is_local_host_id(&host.id))
            {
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
    use std::sync::Arc;

    use super::*;
    use crate::tests::ManualRefreshRuntime;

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
        let wsl_exec = host::WslExecutable::from_absolute(std::ffi::OsString::from(
            r"C:\Windows\System32\wsl.exe",
        ))
        .unwrap();
        let spec = crate::LocalHostSpec::available(LocalConfig::default(), wsl_exec);
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            Some(spec),
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots: roots.clone(),
            config: config::ApplicationConfig::default(),
        });

        assert!(workspace.has_wsl_host());
        // Saving unchanged defaults must not schedule a refresh.
        let unchanged = workspace.configured_wsl_settings();
        workspace.save_wsl_settings(&unchanged).unwrap();
        assert!(refresh.work.lock().unwrap().is_empty());

        // Changing distro updates runtime config, host endpoint label, and schedules refresh.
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
        assert_eq!(workspace.snapshot().hosts()[0].endpoint(), "Ubuntu-24.04");
        assert_eq!(
            workspace.snapshot().hosts()[0].socket_directory(),
            Some("/run/user/1000/tmux")
        );
        assert!(!refresh.work.lock().unwrap().is_empty());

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
        let spec = crate::LocalHostSpec::native(LocalConfig::default());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            Some(spec),
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        *workspace.scene.runtime.settings.lock().unwrap() = Some(crate::SettingsState {
            roots: roots.clone(),
            config: config::ApplicationConfig::default(),
        });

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
            workspace.snapshot().hosts()[0].socket_directory(),
            Some("/tmp/local-tmux")
        );
        assert!(!refresh.work.lock().unwrap().is_empty());

        let reloaded = config::ApplicationConfig::load(&roots).unwrap();
        assert_eq!(reloaded.local().tmux_binary(), "/usr/local/bin/tmux");
        assert_eq!(reloaded.local().socket_directory(), Some("/tmp/local-tmux"));
        let tasks = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        drop(tasks);
    }
}
