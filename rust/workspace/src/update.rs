use std::path::{Path, PathBuf};
use std::sync::Arc;

use host::update::{
    UpdateCheckResult, UpdateError, UpdatePackage, UpdatePackageFormat, check_for_updates,
    download_verified_package, launch_windows_msi, manual_upgrade_command,
};
use model::BuildInfo;

use crate::{Runtime, Workspace, bump_scene_revision, live_scenes};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateOffer {
    package: UpdatePackage,
}

impl UpdateOffer {
    #[must_use]
    pub const fn new(package: UpdatePackage) -> Self {
        Self { package }
    }

    #[must_use]
    pub fn version(&self) -> &str {
        &self.package.version
    }

    #[must_use]
    pub fn channel(&self) -> &str {
        &self.package.channel
    }

    #[must_use]
    pub const fn format(&self) -> UpdatePackageFormat {
        self.package.format
    }

    #[must_use]
    pub const fn size_bytes(&self) -> u64 {
        self.package.size
    }

    #[must_use]
    pub fn sha256(&self) -> &str {
        &self.package.sha256
    }

    #[must_use]
    pub fn url(&self) -> &str {
        &self.package.url
    }

    #[must_use]
    pub const fn supports_msi_install(&self) -> bool {
        self.package.supports_msi_install()
    }

    #[must_use]
    pub const fn package(&self) -> &UpdatePackage {
        &self.package
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum AppUpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        channel: String,
    },
    Available(UpdateOffer),
    Downloading(UpdateOffer),
    Downloaded {
        offer: UpdateOffer,
        path: String,
        command: String,
    },
    InstallerLaunched {
        offer: UpdateOffer,
        path: String,
    },
    Failed {
        message: String,
        offer: Option<UpdateOffer>,
    },
}

impl AppUpdateState {
    #[must_use]
    pub const fn is_busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading(_))
    }

    #[must_use]
    pub const fn has_actionable_update(&self) -> bool {
        matches!(self, Self::Available(_) | Self::Downloaded { .. })
    }

    #[must_use]
    pub const fn offer(&self) -> Option<&UpdateOffer> {
        match self {
            Self::Available(offer)
            | Self::Downloading(offer)
            | Self::Downloaded { offer, .. }
            | Self::InstallerLaunched { offer, .. } => Some(offer),
            Self::Failed { offer, .. } => offer.as_ref(),
            Self::Idle | Self::Checking | Self::UpToDate { .. } => None,
        }
    }
}

pub(crate) trait UpdateBackend: Send + Sync {
    fn check(&self, build: &BuildInfo) -> Result<UpdateCheckResult, UpdateError>;
    fn download(&self, package: &UpdatePackage, updates_dir: &Path)
    -> Result<PathBuf, UpdateError>;
    fn launch_msi(&self, msi_path: &Path) -> Result<(), UpdateError>;
}

struct SystemUpdateBackend;

impl UpdateBackend for SystemUpdateBackend {
    fn check(&self, build: &BuildInfo) -> Result<UpdateCheckResult, UpdateError> {
        check_for_updates(build)
    }

    fn download(
        &self,
        package: &UpdatePackage,
        updates_dir: &Path,
    ) -> Result<PathBuf, UpdateError> {
        download_verified_package(package, updates_dir)
    }

    fn launch_msi(&self, msi_path: &Path) -> Result<(), UpdateError> {
        launch_windows_msi(msi_path)
    }
}

pub(crate) struct State {
    build: BuildInfo,
    status: AppUpdateState,
    startup_checked: bool,
    backend: Arc<dyn UpdateBackend>,
}

impl Default for State {
    fn default() -> Self {
        let platform = if cfg!(windows) { "Windows" } else { "Linux" };
        Self {
            build: BuildInfo::development_default(platform),
            status: AppUpdateState::Idle,
            startup_checked: false,
            backend: Arc::new(SystemUpdateBackend),
        }
    }
}

fn publish_state(runtime: &Runtime, next: AppUpdateState) {
    {
        let mut guard = runtime
            .app_update
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.status = next;
    }
    for scene in live_scenes(runtime) {
        bump_scene_revision(&scene);
    }
}

fn updates_directory(runtime: &Runtime) -> PathBuf {
    let settings = runtime
        .settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(state) = settings.as_ref() {
        Path::new(&state.roots.state).join("updates")
    } else {
        std::env::temp_dir().join("ghosthub-updates")
    }
}

impl Workspace {
    /// Attach the embedded build identity to this workspace runtime.
    pub fn set_build_info(&self, build: BuildInfo) {
        let mut guard = self
            .scene
            .runtime
            .app_update
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.build = build;
    }

    #[must_use]
    pub fn build_info(&self) -> BuildInfo {
        self.scene
            .runtime
            .app_update
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .build
            .clone()
    }

    #[must_use]
    pub fn update_state(&self) -> AppUpdateState {
        self.scene
            .runtime
            .app_update
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .status
            .clone()
    }

    /// Run one silent, non-blocking startup update check on packaged release
    /// channels (`Stable` or `Preview`). Local `Development` builds skip
    /// automatic startup checks.
    pub fn maybe_start_startup_update_check(&self) {
        let should_start = {
            let mut guard = self
                .scene
                .runtime
                .app_update
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.startup_checked || !guard.build.channel().auto_checks_updates() {
                false
            } else {
                guard.startup_checked = true;
                true
            }
        };
        if should_start {
            self.start_update_check(true);
        }
    }

    /// Start a non-blocking update check against the public channel metadata.
    pub fn check_for_updates(&self) {
        self.start_update_check(false);
    }

    fn start_update_check(&self, silent_on_error: bool) {
        let (build, backend) = {
            let mut guard = self
                .scene
                .runtime
                .app_update
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.status.is_busy() {
                return;
            }
            guard.status = AppUpdateState::Checking;
            (guard.build.clone(), Arc::clone(&guard.backend))
        };
        for scene in live_scenes(&self.scene.runtime) {
            bump_scene_revision(&scene);
        }

        let runtime = Arc::clone(&self.scene.runtime);
        if let Err(error) = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-update-check",
            Box::new(move || {
                let next = match backend.check(&build) {
                    Ok(UpdateCheckResult::Available(package)) => {
                        AppUpdateState::Available(UpdateOffer::new(package))
                    }
                    Ok(UpdateCheckResult::UpToDate { channel, .. }) => {
                        AppUpdateState::UpToDate { channel }
                    }
                    Err(error) if silent_on_error => {
                        let _ = error;
                        AppUpdateState::Idle
                    }
                    Err(error) => AppUpdateState::Failed {
                        message: error.to_string(),
                        offer: None,
                    },
                };
                publish_state(&runtime, next);
            }),
        ) {
            publish_state(
                &self.scene.runtime,
                if silent_on_error {
                    AppUpdateState::Idle
                } else {
                    AppUpdateState::Failed {
                        message: error.to_string(),
                        offer: None,
                    }
                },
            );
        }
    }

    /// Download and verify the currently offered update package. On Windows MSI
    /// packages, launches the verified installer via `msiexec /i`. On Linux and
    /// portable ZIP archives, leaves the verified file on disk with an extract
    /// command.
    pub fn download_and_apply_update(&self) {
        let (offer, backend) = {
            let mut guard = self
                .scene
                .runtime
                .app_update
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.status.is_busy() {
                return;
            }
            let Some(offer) = guard.status.offer().cloned() else {
                return;
            };
            guard.status = AppUpdateState::Downloading(offer.clone());
            (offer, Arc::clone(&guard.backend))
        };
        for scene in live_scenes(&self.scene.runtime) {
            bump_scene_revision(&scene);
        }

        let updates_dir = updates_directory(&self.scene.runtime);
        let runtime = Arc::clone(&self.scene.runtime);
        let fallback_offer = offer.clone();
        if let Err(error) = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-update-download",
            Box::new(move || {
                let next = match backend.download(offer.package(), &updates_dir) {
                    Ok(path) => {
                        let display_path = path.display().to_string();
                        if offer.supports_msi_install() {
                            match backend.launch_msi(&path) {
                                Ok(()) => AppUpdateState::InstallerLaunched {
                                    offer,
                                    path: display_path,
                                },
                                Err(error) => AppUpdateState::Failed {
                                    message: error.to_string(),
                                    offer: Some(offer),
                                },
                            }
                        } else {
                            let command = manual_upgrade_command(offer.package(), &path);
                            AppUpdateState::Downloaded {
                                offer,
                                path: display_path,
                                command,
                            }
                        }
                    }
                    Err(error) => AppUpdateState::Failed {
                        message: error.to_string(),
                        offer: Some(offer),
                    },
                };
                publish_state(&runtime, next);
            }),
        ) {
            publish_state(
                &self.scene.runtime,
                AppUpdateState::Failed {
                    message: error.to_string(),
                    offer: Some(fallback_offer),
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use host::update::{UpdateCheckResult, UpdateError, UpdatePackage, UpdatePackageFormat};
    use model::{BuildInfo, UpdateChannel};

    use super::*;
    use crate::Workspace;

    struct FakeUpdateBackend {
        checks: AtomicUsize,
        check_result: Result<UpdateCheckResult, UpdateError>,
        download_result: Result<PathBuf, UpdateError>,
        msi_launches: AtomicUsize,
    }

    impl UpdateBackend for FakeUpdateBackend {
        fn check(&self, _build: &BuildInfo) -> Result<UpdateCheckResult, UpdateError> {
            self.checks.fetch_add(1, Ordering::AcqRel);
            self.check_result.clone()
        }

        fn download(
            &self,
            _package: &UpdatePackage,
            _updates_dir: &Path,
        ) -> Result<PathBuf, UpdateError> {
            self.download_result.clone()
        }

        fn launch_msi(&self, _msi_path: &Path) -> Result<(), UpdateError> {
            self.msi_launches.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
    }

    fn wait_until_idle(workspace: &Workspace) -> AppUpdateState {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let state = workspace.update_state();
            if !state.is_busy() {
                return state;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for update state to settle");
    }

    fn linux_offer() -> UpdatePackage {
        UpdatePackage {
            version: "v0.0.0-20261201190000-6b5140c12345".to_owned(),
            os: "linux".to_owned(),
            arch: "amd64".to_owned(),
            format: UpdatePackageFormat::TarGz,
            size: 1234,
            sha256: "a".repeat(64),
            url: "https://dl.kenn.sh/objects/sha256/aaa/ghosthub.tar.gz".to_owned(),
            channel: "unstable".to_owned(),
            generation: 624,
        }
    }

    #[test]
    fn startup_check_skips_dev_builds_and_runs_once_for_preview_builds() {
        let workspace = Workspace::startup_error(config::TerminalAppearance::default(), "idle");
        let backend = Arc::new(FakeUpdateBackend {
            checks: AtomicUsize::new(0),
            check_result: Ok(UpdateCheckResult::Available(linux_offer())),
            download_result: Ok(PathBuf::from("/tmp/ghosthub.tar.gz")),
            msi_launches: AtomicUsize::new(0),
        });
        workspace.scene.runtime.app_update.lock().unwrap().backend =
            Arc::clone(&backend) as Arc<dyn UpdateBackend>;

        workspace.set_build_info(BuildInfo::new(
            "0.14.0-dev",
            None,
            UpdateChannel::Development,
            "linux",
            "amd64",
            None,
            None,
        ));
        workspace.maybe_start_startup_update_check();
        assert_eq!(backend.checks.load(Ordering::Acquire), 0);
        assert_eq!(workspace.update_state(), AppUpdateState::Idle);

        workspace.set_build_info(BuildInfo::new(
            "v0.0.0-20261124031047-ae8cf34d0d84",
            Some("ae8cf34d0d84".to_owned()),
            UpdateChannel::Preview,
            "linux",
            "amd64",
            None,
            None,
        ));
        workspace.maybe_start_startup_update_check();
        let state = wait_until_idle(&workspace);
        assert!(matches!(state, AppUpdateState::Available(_)));
        assert_eq!(backend.checks.load(Ordering::Acquire), 1);

        // Second startup call is a no-op.
        workspace.maybe_start_startup_update_check();
        assert_eq!(backend.checks.load(Ordering::Acquire), 1);
    }

    #[test]
    fn check_download_and_retry_after_failure_preserve_offer() {
        let workspace = Workspace::startup_error(config::TerminalAppearance::default(), "idle");
        let backend = Arc::new(FakeUpdateBackend {
            checks: AtomicUsize::new(0),
            check_result: Ok(UpdateCheckResult::Available(linux_offer())),
            download_result: Err(UpdateError::new("SHA-256 verification failed")),
            msi_launches: AtomicUsize::new(0),
        });
        workspace.scene.runtime.app_update.lock().unwrap().backend =
            Arc::clone(&backend) as Arc<dyn UpdateBackend>;

        workspace.check_for_updates();
        let state = wait_until_idle(&workspace);
        assert!(matches!(state, AppUpdateState::Available(_)));

        workspace.download_and_apply_update();
        let failed = wait_until_idle(&workspace);
        assert!(matches!(
            failed,
            AppUpdateState::Failed { offer: Some(_), .. }
        ));

        // Swap in a succeeding download and retry directly from Failed state.
        let ok_backend = Arc::new(FakeUpdateBackend {
            checks: AtomicUsize::new(0),
            check_result: Ok(UpdateCheckResult::Available(linux_offer())),
            download_result: Ok(PathBuf::from("/tmp/updates/ghosthub.tar.gz")),
            msi_launches: AtomicUsize::new(0),
        });
        workspace.scene.runtime.app_update.lock().unwrap().backend = ok_backend;

        workspace.download_and_apply_update();
        let downloaded = wait_until_idle(&workspace);
        match downloaded {
            AppUpdateState::Downloaded { path, command, .. } => {
                assert_eq!(path, "/tmp/updates/ghosthub.tar.gz");
                assert!(command.contains("tar -xzf"));
            }
            other => panic!("expected Downloaded state, got {other:?}"),
        }
    }
}
