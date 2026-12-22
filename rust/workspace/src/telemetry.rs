//! Workspace-level privacy preference and non-blocking daily usage reporting.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use config::PrivacyPreferences;
use host::telemetry::{TelemetryConfiguration, TelemetryReporter, utc_day_string};

use crate::{Workspace, WorkspaceError, lock_live_navigation};

#[derive(Default)]
pub(crate) struct State {
    last_attempted_utc_day: Option<String>,
}

impl Workspace {
    /// Current saved privacy preferences (`[privacy]` in `config.toml`).
    #[must_use]
    pub fn configured_privacy(&self) -> PrivacyPreferences {
        self.scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or_else(PrivacyPreferences::default, |settings| {
                settings.config.privacy()
            })
    }

    /// Persist privacy preferences (`[privacy]` in `config.toml`) without
    /// modifying host runtime state.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, settings storage is
    /// unavailable, or the configuration cannot be written.
    pub fn update_privacy(
        &self,
        update: impl FnOnce(&mut PrivacyPreferences),
    ) -> Result<(), WorkspaceError> {
        let mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation = lock_live_navigation(&self.scene)?;
        let updated = {
            let mut settings = self
                .scene
                .runtime
                .settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let settings = settings
                .as_mut()
                .ok_or_else(|| WorkspaceError::new("Privacy settings storage is unavailable"))?;
            let mut preferences = settings.config.privacy();
            update(&mut preferences);
            let roots = settings.roots.clone();
            settings
                .config
                .replace_privacy(&roots, preferences)
                .map_err(|error| WorkspaceError::new(error.to_string()))?;
            preferences
        };
        if !updated.share_anonymous_usage_data {
            self.scene
                .runtime
                .telemetry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .last_attempted_utc_day = None;
        }
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        drop(navigation);
        drop(mutation);
        if updated.share_anonymous_usage_data {
            self.record_application_active();
        }
        Ok(())
    }

    /// Trigger at most one background anonymous `"application active"` event
    /// per UTC day when usage reporting is enabled and the build is eligible.
    ///
    /// Never performs disk or network I/O on the calling (UI) thread.
    pub fn record_application_active(&self) {
        if !self.configured_privacy().share_anonymous_usage_data {
            return;
        }
        let build = self.build_info();
        let Some(configuration) = TelemetryConfiguration::live_from_env(&build) else {
            return;
        };
        let state_root = self
            .scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|settings| PathBuf::from(&settings.roots.state));
        let Some(state_root) = state_root else {
            return;
        };
        let now = SystemTime::now();
        let today = utc_day_string(now);
        {
            let mut state = self
                .scene
                .runtime
                .telemetry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.last_attempted_utc_day.as_deref() == Some(today.as_str()) {
                return;
            }
            state.last_attempted_utc_day = Some(today);
        }
        let runtime = Arc::clone(&self.scene.runtime);
        let _ignored = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-telemetry",
            Box::new(move || {
                let enabled = runtime
                    .settings
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .map_or_else(
                        || PrivacyPreferences::default().share_anonymous_usage_data,
                        |settings| settings.config.privacy().share_anonymous_usage_data,
                    );
                if !enabled {
                    return;
                }
                let reporter = TelemetryReporter::live(configuration, &state_root);
                let _ignored = reporter.record_application_active(true, now);
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::ManualRefreshRuntime;

    #[test]
    fn privacy_update_persists_without_disturbing_host_state_or_spawning_when_disabled() {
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
            roots: roots.clone(),
            config: config::ApplicationConfig::default(),
        });

        assert!(workspace.configured_privacy().share_anonymous_usage_data);
        workspace
            .update_privacy(|privacy| privacy.share_anonymous_usage_data = false)
            .unwrap();
        assert!(!workspace.configured_privacy().share_anonymous_usage_data);
        assert!(
            !config::ApplicationConfig::load(&roots)
                .unwrap()
                .privacy()
                .share_anonymous_usage_data
        );

        // With reporting disabled, activation must not enqueue any background work.
        workspace.record_application_active();
        assert!(refresh.work.lock().unwrap().is_empty());
    }
}
