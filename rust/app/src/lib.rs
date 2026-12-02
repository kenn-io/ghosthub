//! Composition root for the Rust Ghosthub application.

use host::{RemoteTmuxConfig, SshExecutable, SshTarget};
use model::{BuildInfo, DiagnosticKind, PortStatus, UpdateChannel};
use workspace::{LocalHostSpec, RemoteHostSpec, Workspace};

#[cfg(all(test, target_os = "linux"))]
mod native_ssh;

const KWT_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/kwt"));
include!(concat!(env!("OUT_DIR"), "/remote_kwt.rs"));
#[cfg(not(target_os = "linux"))]
const KWT_CONTROLLER_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/kwt-controller.exe"));

#[cfg(target_os = "linux")]
const PLATFORM_NAME: &str = "Linux";
#[cfg(target_os = "windows")]
const PLATFORM_NAME: &str = "Windows";

fn optional_build_field(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[must_use]
pub fn build_info() -> BuildInfo {
    let channel =
        UpdateChannel::parse(env!("GHOSTHUB_BUILD_CHANNEL")).unwrap_or(UpdateChannel::Development);
    BuildInfo::new(
        env!("GHOSTHUB_BUILD_VERSION"),
        optional_build_field(env!("GHOSTHUB_BUILD_COMMIT")),
        channel,
        env!("GHOSTHUB_BUILD_OS"),
        env!("GHOSTHUB_BUILD_ARCH"),
        optional_build_field(env!("GHOSTHUB_KWT_REVISION")),
        optional_build_field(env!("GHOSTHUB_UPDATE_INDEX_URL")),
    )
}

#[must_use]
pub fn bootstrap_status() -> PortStatus {
    PortStatus::with_build(PLATFORM_NAME, build_info())
}

pub fn run() {
    let build = build_info();
    let workspace = match config::ApplicationConfig::current_roots() {
        Ok(roots) => match config::ApplicationConfig::load(&roots) {
            Ok(settings) => match workspace_for(&settings, roots, &host::SystemWslPresence) {
                Ok(workspace) => workspace,
                Err(error) => Workspace::startup_error(
                    config::TerminalAppearance::default(),
                    format!("Configuration error: {error}"),
                ),
            },
            Err(error) => Workspace::startup_error(
                config::TerminalAppearance::default(),
                format!("Configuration error: {error}"),
            ),
        },
        Err(error) => Workspace::startup_error(
            config::TerminalAppearance::default(),
            format!("Configuration error: {error}"),
        ),
    };
    workspace.set_build_info(build.clone());
    ui::run(PortStatus::with_build(PLATFORM_NAME, build), workspace);
}

fn workspace_for(
    settings: &config::ApplicationConfig,
    roots: config::Roots,
    presence: &dyn host::WslPresence,
) -> Result<Workspace, String> {
    #[cfg(windows)]
    let (wsl, terminal) = runtime_settings(settings).map_err(|error| error.to_string())?;
    #[cfg(windows)]
    let spec = match presence.resolve() {
        Ok(Some(executable)) => Some(LocalHostSpec::available(wsl, executable)),
        Ok(None) => None,
        Err(error) => Some(LocalHostSpec::unavailable(wsl, &error)),
    };
    #[cfg(target_os = "linux")]
    let (spec, terminal) = {
        let _ = presence;
        let local = settings.local();
        let mut config = host::LocalConfig::native(
            local.tmux_binary(),
            local.socket_directory().map(str::to_owned),
        )
        .and_then(|config| config.with_kwt_helper_root(&roots.helpers))
        .map_err(|error| error.to_string())?;
        if let Some(bundle) = bundled_kwt() {
            config = config.with_kwt_bundle(bundle);
        }
        (
            Some(LocalHostSpec::native(config)),
            settings.terminal().clone(),
        )
    };
    let controller = activate_bundled_kwt_controller(std::path::Path::new(&roots.helpers));
    let ssh = SshExecutable::system();
    let remote_specs = settings
        .ssh_hosts()
        .iter()
        .map(|configured| {
            let target = SshTarget::new(
                configured.hostname(),
                configured.user().map(str::to_owned),
                configured.port(),
            )
            .map_err(|error| error.to_string())?;
            let remote = RemoteTmuxConfig::new(
                configured.id(),
                configured.name(),
                target,
                configured.tmux_binary(),
                configured.socket_directory().map(str::to_owned),
            )
            .map_err(|error| error.to_string())?
            .with_route_options(host::SshRouteOptions::new(
                Some(configured.compression()),
                configured.forward_agent(),
            ));
            let spec = match (&controller, &ssh) {
                (Ok(Some(controller)), Ok(ssh)) => {
                    RemoteHostSpec::available(remote, controller.clone(), ssh.clone())
                }
                (Err(error), _) => RemoteHostSpec::unavailable(
                    remote,
                    error.kind(),
                    format!("SSH controller unavailable: {error}"),
                ),
                (Ok(None), _) => RemoteHostSpec::unavailable(
                    remote,
                    DiagnosticKind::ExecutableNotFound,
                    "This build does not contain the pinned KWT SSH controller",
                ),
                (_, Err(error)) => RemoteHostSpec::unavailable(
                    remote,
                    error.kind(),
                    missing_openssh_diagnostic(error),
                ),
            };
            Ok(spec)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let (controller, ssh) = (controller.ok().flatten(), ssh.ok());
    Ok(Workspace::application_with_remote_hosts(
        terminal,
        spec,
        remote_specs,
        settings.clone(),
        roots,
        controller,
        ssh,
        bundled_remote_kwt(),
    ))
}

fn missing_openssh_diagnostic(error: &host::RemoteTmuxError) -> String {
    if cfg!(windows) {
        format!(
            "OpenSSH Client unavailable: {error}. Install the Windows OpenSSH Client optional feature."
        )
    } else {
        format!("OpenSSH unavailable: {error}")
    }
}

#[cfg(any(windows, test))]
fn runtime_settings(
    settings: &config::ApplicationConfig,
) -> Result<(host::LocalConfig, config::TerminalAppearance), host::HostError> {
    let wsl = settings.wsl();
    let mut wsl = host::LocalConfig::configured(
        wsl.distro().map(str::to_owned),
        wsl.tmux_binary(),
        wsl.socket_directory().map(str::to_owned),
    )?;
    if let Some(bundle) = bundled_kwt() {
        wsl = wsl.with_kwt_bundle(bundle);
    }
    Ok((wsl, settings.terminal().clone()))
}

fn bundled_kwt() -> Option<host::KwtBundle> {
    if env!("GHOSTHUB_KWT_AVAILABLE") != "true" {
        return None;
    }
    host::KwtBundle::new(
        env!("GHOSTHUB_KWT_REVISION"),
        env!("GHOSTHUB_KWT_SHA256"),
        KWT_BYTES,
    )
    .map(Some)
    .expect("build script emitted valid KWT bundle metadata")
}

/// Return the revision-pinned native KWT controller bundle used to resolve
/// SSH routes and own connection leases.
///
/// # Panics
///
/// Panics only when build-script-provided bundle metadata is internally
/// inconsistent. The build script validates the same values before compiling
/// this crate.
#[must_use]
pub fn bundled_kwt_controller() -> Option<host::KwtBundle> {
    #[cfg(target_os = "linux")]
    {
        bundled_kwt()
    }
    #[cfg(not(target_os = "linux"))]
    {
        if env!("GHOSTHUB_KWT_CONTROLLER_AVAILABLE") != "true" {
            return None;
        }
        host::KwtBundle::new(
            env!("GHOSTHUB_KWT_REVISION"),
            env!("GHOSTHUB_KWT_CONTROLLER_SHA256"),
            KWT_CONTROLLER_BYTES,
        )
        .map(Some)
        .expect("build script emitted valid native KWT controller metadata")
    }
}

/// Activate the bundled controller under an explicit, already-resolved local
/// helper root.
///
/// # Errors
///
/// Returns an error when the content-addressed helper cannot be installed or
/// does not match the packaged digest.
pub fn activate_bundled_kwt_controller(
    helper_root: &std::path::Path,
) -> Result<Option<host::KwtSshExecutable>, host::SshError> {
    bundled_kwt_controller()
        .as_ref()
        .map(|bundle| host::KwtSshExecutable::activate(bundle, helper_root))
        .transpose()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use config::ApplicationConfig;
    use host::{HostError, LocalConfig, WslExecutable, WslPresence};
    use workspace::{HostConnectionState, WorkspaceContent};

    use super::runtime_settings;

    struct PresentWsl;
    struct NoWsl;

    impl WslPresence for NoWsl {
        fn resolve(&self) -> Result<Option<WslExecutable>, HostError> {
            Ok(None)
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_starts_with_a_disconnected_native_host_without_wsl() {
        let root =
            std::env::temp_dir().join(format!("ghosthub-app-native-roots-{}", std::process::id()));
        let roots = config::Roots {
            ghosthub_home: root.display().to_string(),
            config: root.join("config").display().to_string(),
            state: root.join("state").display().to_string(),
            helpers: root.join("helpers").display().to_string(),
        };
        let settings = ApplicationConfig::from_toml(
            r#"
                [[ssh-host]]
                name = "Studio"
                hostname = "studio.example"
            "#,
        )
        .expect("valid SSH host configuration");
        let workspace =
            super::workspace_for(&settings, roots, &NoWsl).expect("native Linux workspace");
        let snapshot = workspace.snapshot();
        let local = snapshot
            .hosts()
            .iter()
            .find(|host| host.id() == "local")
            .expect("native local host must exist without WSL");
        assert_eq!(local.name(), "Local");
        assert_eq!(local.connection(), HostConnectionState::Disconnected);
        let remote = snapshot.hosts().iter().find(|host| host.is_ssh()).unwrap();
        if super::bundled_kwt().is_some() {
            assert_eq!(remote.connection(), HostConnectionState::Disconnected);
            assert!(remote.diagnostic().is_none());
        } else {
            assert_eq!(remote.connection(), HostConnectionState::Unavailable);
        }
        assert!(matches!(snapshot.content(), WorkspaceContent::Shell));
        workspace.close();
        if root.exists() {
            std::fs::remove_dir_all(root).expect("remove app test roots");
        }
    }

    impl WslPresence for PresentWsl {
        fn resolve(&self) -> Result<Option<WslExecutable>, HostError> {
            WslExecutable::from_absolute(OsString::from(r"C:\Windows\System32\wsl.exe")).map(Some)
        }
    }

    #[test]
    fn workspace_is_built_before_the_local_host_is_connected() {
        let settings = ApplicationConfig::default();
        let root =
            std::env::temp_dir().join(format!("ghosthub-app-test-roots-{}", std::process::id()));
        let roots = config::Roots {
            ghosthub_home: root.display().to_string(),
            config: root.join("config").display().to_string(),
            state: root.join("state").display().to_string(),
            helpers: root.join("helpers").display().to_string(),
        };

        let workspace =
            super::workspace_for(&settings, roots, &PresentWsl).expect("valid workspace");

        let snapshot = workspace.snapshot();
        assert!(matches!(snapshot.content(), WorkspaceContent::Shell));
        assert_eq!(snapshot.hosts().len(), 1);
        assert_eq!(
            snapshot.hosts()[0].connection(),
            HostConnectionState::Disconnected
        );
        if root.exists() {
            std::fs::remove_dir_all(root).expect("remove app test roots");
        }
    }

    #[cfg(windows)]
    #[test]
    fn configured_and_saved_ssh_hosts_use_native_ssh_without_wsl() {
        let settings = ApplicationConfig::from_toml(
            r#"
                [[ssh-host]]
                name = "Studio"
                hostname = "studio.example"
            "#,
        )
        .expect("valid SSH host configuration");
        let root = std::env::temp_dir().join(format!(
            "ghosthub-app-ssh-test-roots-{}",
            std::process::id()
        ));
        let roots = config::Roots {
            ghosthub_home: root.display().to_string(),
            config: root.join("config").display().to_string(),
            state: root.join("state").display().to_string(),
            helpers: root.join("helpers").display().to_string(),
        };

        let workspace = super::workspace_for(&settings, roots, &NoWsl).expect("valid workspace");
        let snapshot = workspace.snapshot();
        assert!(
            snapshot.hosts().iter().all(workspace::HostItem::is_ssh),
            "WSL host must stay omitted when WSL is absent"
        );
        let remote = snapshot
            .hosts()
            .iter()
            .find(|host| host.is_ssh() && host.name() == "Studio")
            .expect("configured SSH host");

        let native_ssh_ready =
            super::bundled_kwt_controller().is_some() && host::SshExecutable::system().is_ok();
        if native_ssh_ready {
            assert_eq!(remote.connection(), HostConnectionState::Disconnected);
            assert!(remote.diagnostic().is_none());
        } else {
            assert_eq!(remote.connection(), HostConnectionState::Unavailable);
            assert!(remote.diagnostic().is_some());
        }

        let added = workspace
            .save_ssh_host(
                None,
                &workspace::SshHostDraft {
                    name: "Build".to_owned(),
                    hostname: "build.example".to_owned(),
                    user: "deploy".to_owned(),
                    port: "2222".to_owned(),
                    tmux_binary: String::new(),
                    socket_directory: String::new(),
                    ..workspace::SshHostDraft::default()
                },
            )
            .expect("save SSH host without WSL");
        let updated = workspace.snapshot();
        let saved = updated
            .hosts()
            .iter()
            .find(|host| host.id() == added)
            .expect("saved SSH host");
        if native_ssh_ready {
            assert_eq!(saved.connection(), HostConnectionState::Disconnected);
            assert!(saved.diagnostic().is_none());
        } else {
            assert_eq!(saved.connection(), HostConnectionState::Unavailable);
            assert!(saved.diagnostic().is_some());
        }

        workspace.close();
        if root.exists() {
            std::fs::remove_dir_all(root).expect("remove app SSH test roots");
        }
    }

    #[test]
    fn build_info_embeds_nonempty_version_target_and_kwt_revision() {
        let info = super::build_info();
        assert!(!info.version().is_empty());
        assert!(matches!(info.target_os(), "linux" | "windows"));
        assert!(matches!(info.target_arch(), "amd64" | "arm64"));
        assert_eq!(info.kwt_revision().map(str::len), Some(40));
    }

    #[test]
    fn runtime_settings_preserve_explicit_startup_configuration() {
        let parsed = ApplicationConfig::from_toml(
            r##"
                [wsl]
                distro = "Ubuntu Dev"
                tmux-binary = "/opt/tmux"
                socket-directory = "/run/user/1000/tmux"

                [terminal]
                font-family = "Iosevka Term"
                font-size = 17
                background = "#010203"
                foreground = "#fefdfc"
                clipboard-write = false
            "##,
        )
        .expect("valid startup configuration");

        let (wsl, terminal) = runtime_settings(&parsed).expect("project runtime settings");

        let mut expected = LocalConfig::configured(
            Some("Ubuntu Dev".to_owned()),
            "/opt/tmux",
            Some("/run/user/1000/tmux".to_owned()),
        )
        .expect("valid WSL settings");
        if let Some(bundle) = super::bundled_kwt() {
            expected = expected.with_kwt_bundle(bundle);
        }
        assert_eq!(wsl, expected);
        assert_eq!(terminal.font_family(), "Iosevka Term");
        assert_eq!(terminal.font_size(), 17);
        assert_eq!(terminal.background(), 0x01_02_03);
        assert_eq!(terminal.foreground(), 0xfe_fd_fc);
        assert!(!terminal.allow_remote_clipboard_write());
    }
}
