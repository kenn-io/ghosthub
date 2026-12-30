//! KWT-leased SSH transport for remote tmux discovery and attachment.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use model::DiagnosticKind;
use session::{
    AttachPlan, CreateOnce, DiscoveredSession, HerdrAttachPlan, HerdrCorePlan, HerdrLaunchOnce,
    HerdrLaunchTarget, HerdrLifecycleAction, HerdrSessionRecord, SessionIdentity, SessionName,
    ZellijAttachPlan, ZellijLaunchOnce, ZellijSessionName, ZellijSessionRecord,
};

use crate::{
    AttachTerm, CancellationToken, CommandPrefix, CommandRunner, CreationReceipt,
    HerdrCoreInventory, HerdrInventory, HostError, KwtSshExecutable, KwtSshLeaseClient,
    KwtSshResolver, SshLease, SshLeaseEvent, SshLeasePrompt, SshTarget, ZellijInventory, herdr,
    herdr_core, local::INVENTORY_FORMAT, zellij,
};

mod kwt;
pub use kwt::RemoteKwtTarget;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
const TMUX_PATH_MARKER: &str = "GHOSTHUB_TMUX_PATH=";
const TMUX_PROBE_PREFIX: &str = "GHOSTHUB_TMUX_PROBE_";
const HERDR_PROBE_PREFIX: &str = "GHOSTHUB_HERDR_PROBE_";
const HERDR_INVENTORY_PREFIX: &str = "GHOSTHUB_HERDR_INVENTORY_";
const HERDR_CORE_PROBE_PREFIX: &str = "GHOSTHUB_HERDR_CORE_PROBE_";
const HERDR_CORE_INVENTORY_PREFIX: &str = "GHOSTHUB_HERDR_CORE_INVENTORY_";
const HERDR_LIFECYCLE_PREFIX: &str = "GHOSTHUB_HERDR_LIFECYCLE_";
const ZELLIJ_PROBE_PREFIX: &str = "GHOSTHUB_ZELLIJ_PROBE_";
const ZELLIJ_INVENTORY_PREFIX: &str = "GHOSTHUB_ZELLIJ_INVENTORY_";
const TERMINFO_PROBE_PREFIX: &str = "GHOSTHUB_TERMINFO_PROBE_";
const IDENTITY_MISMATCH_PREFIX: &str = "GHOSTHUB_REMOTE_IDENTITY_MISMATCH_";
const TERMINFO_PROBE_SCRIPT: &str = "\
if command -v infocmp >/dev/null 2>&1; then \
  if infocmp xterm-256color >/dev/null 2>&1; then printf 'xterm-256color\\n'; exit 0; fi; \
  if infocmp xterm >/dev/null 2>&1; then printf 'xterm\\n'; exit 0; fi; \
elif command -v tput >/dev/null 2>&1; then \
  if tput -T xterm-256color longname >/dev/null 2>&1; then printf 'xterm-256color\\n'; exit 0; fi; \
  if tput -T xterm longname >/dev/null 2>&1; then printf 'xterm\\n'; exit 0; fi; \
else \
  printf 'neither infocmp nor tput is available\\n' >&2; exit 127; \
fi; \
printf 'neither xterm-256color nor xterm terminfo is available\\n' >&2; exit 1";

/// Absolute system OpenSSH client used only with KWT-issued lease arguments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SshExecutable(OsString);

impl SshExecutable {
    /// Resolve the system-owned OpenSSH executable without consulting `PATH`.
    ///
    /// # Errors
    ///
    /// Returns an error when the authoritative system location cannot be
    /// resolved or does not contain an executable.
    pub fn system() -> Result<Self, RemoteTmuxError> {
        #[cfg(windows)]
        let path = crate::windows_system::ssh_executable()
            .map_err(|error| RemoteTmuxError::local_executable(&error))?;
        #[cfg(not(windows))]
        let path = OsString::from("/usr/bin/ssh");
        Self::from_absolute(path)
    }

    /// Construct an injected absolute OpenSSH path.
    ///
    /// # Errors
    ///
    /// Returns an error for a relative or missing path.
    pub fn from_absolute(path: impl Into<OsString>) -> Result<Self, RemoteTmuxError> {
        let path = path.into();
        if !Path::new(&path).is_absolute() {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::ExecutableNotFound,
                "OpenSSH executable path is not absolute",
            ));
        }
        if !Path::new(&path).is_file() {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::ExecutableNotFound,
                format!("OpenSSH is not installed at {}", Path::new(&path).display()),
            ));
        }
        Ok(Self(path))
    }

    #[must_use]
    pub fn as_os_str(&self) -> &OsStr {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteTmuxConfig {
    id: String,
    name: String,
    target: SshTarget,
    route_options: crate::SshRouteOptions,
    tmux_binary: String,
    socket_directory: Option<String>,
    kwt_bundles: Vec<(RemoteKwtTarget, crate::KwtBundle)>,
}

impl RemoteTmuxConfig {
    /// Construct one configured SSH endpoint.
    ///
    /// # Errors
    ///
    /// Returns an error for unsafe labels or non-absolute remote paths.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        target: SshTarget,
        tmux_binary: impl Into<String>,
        socket_directory: Option<String>,
    ) -> Result<Self, RemoteTmuxError> {
        let config = Self {
            id: id.into(),
            name: name.into(),
            target,
            route_options: crate::SshRouteOptions::default(),
            tmux_binary: tmux_binary.into(),
            socket_directory,
            kwt_bundles: Vec::new(),
        };
        require_safe("remote host ID", &config.id)?;
        require_safe("remote host name", &config.name)?;
        if !config.tmux_binary.is_empty() {
            require_absolute("remote tmux binary", &config.tmux_binary)?;
        }
        if let Some(path) = &config.socket_directory {
            require_absolute("remote tmux socket directory", path)?;
        }
        Ok(config)
    }

    #[must_use]
    pub const fn with_route_options(mut self, options: crate::SshRouteOptions) -> Self {
        self.route_options = options;
        self
    }

    #[must_use]
    pub const fn route_options(&self) -> crate::SshRouteOptions {
        self.route_options
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub const fn target(&self) -> &SshTarget {
        &self.target
    }

    #[must_use]
    pub fn endpoint(&self) -> String {
        let mut endpoint = self
            .target
            .user()
            .map_or_else(String::new, |user| format!("{user}@"));
        endpoint.push_str(self.target.hostname());
        if let Some(port) = self.target.port() {
            endpoint.push(':');
            endpoint.push_str(&port.to_string());
        }
        endpoint
    }

    #[must_use]
    pub fn tmux_binary(&self) -> &str {
        &self.tmux_binary
    }

    #[must_use]
    pub fn socket_directory(&self) -> Option<&str> {
        self.socket_directory.as_deref()
    }

    #[must_use]
    pub fn with_kwt_bundles(mut self, bundles: Vec<(RemoteKwtTarget, crate::KwtBundle)>) -> Self {
        self.kwt_bundles = bundles;
        self
    }
}

impl Default for RemoteTmuxConfig {
    fn default() -> Self {
        Self {
            id: "ssh:example".to_owned(),
            name: "Remote host".to_owned(),
            target: SshTarget::new("example.invalid", None, None).expect("static SSH target"),
            route_options: crate::SshRouteOptions::default(),
            tmux_binary: String::new(),
            socket_directory: None,
            kwt_bundles: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct RemoteTmuxSnapshot {
    endpoint: String,
    route_identity: String,
    lease_generation: u64,
    inventory_generation: u64,
    tmux_binary: Option<String>,
    tmux_diagnostic: Option<HostError>,
    sessions: Vec<DiscoveredSession>,
    kwt_sessions: Vec<DiscoveredSession>,
    kwt_tmux_diagnostic: Option<HostError>,
    herdr: HerdrInventory,
    herdr_core: HerdrCoreInventory,
    zellij: ZellijInventory,
    lease: SshLease,
}

/// The host's ordinary server or KWT's canonical isolated server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteTmuxServer {
    Default,
    Kwt,
}

/// Multiplexer inventory captured through one reviewed SSH lease.
#[derive(Clone, Debug)]
pub struct RemoteSessionInventory {
    tmux_binary: Option<String>,
    tmux_diagnostic: Option<HostError>,
    sessions: Vec<DiscoveredSession>,
    kwt_sessions: Vec<DiscoveredSession>,
    kwt_tmux_diagnostic: Option<HostError>,
    herdr: HerdrInventory,
    herdr_core: HerdrCoreInventory,
    zellij: ZellijInventory,
}

impl RemoteSessionInventory {
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn test_fixture(
        tmux_binary: Option<String>,
        sessions: Vec<DiscoveredSession>,
        herdr: HerdrInventory,
        zellij: ZellijInventory,
    ) -> Self {
        Self {
            tmux_binary,
            tmux_diagnostic: None,
            sessions,
            kwt_sessions: Vec::new(),
            kwt_tmux_diagnostic: None,
            herdr,
            herdr_core: HerdrCoreInventory::Unavailable,
            zellij,
        }
    }

    #[must_use]
    pub fn tmux_binary(&self) -> Option<&str> {
        self.tmux_binary.as_deref()
    }

    #[must_use]
    pub const fn tmux_diagnostic(&self) -> Option<&HostError> {
        self.tmux_diagnostic.as_ref()
    }

    #[must_use]
    pub fn sessions(&self) -> &[DiscoveredSession] {
        &self.sessions
    }

    #[must_use]
    pub const fn herdr(&self) -> &HerdrInventory {
        &self.herdr
    }

    #[must_use]
    pub const fn herdr_core(&self) -> &HerdrCoreInventory {
        &self.herdr_core
    }

    #[must_use]
    pub const fn zellij(&self) -> &ZellijInventory {
        &self.zellij
    }
}

impl RemoteTmuxSnapshot {
    /// Supply a controller lease for command-boundary tests.
    ///
    /// # Panics
    /// Panics if the lease belongs to a different route or generation.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_test_lease(mut self, lease: SshLease) -> Self {
        assert_eq!(self.route_identity, lease.result().route_identity());
        assert_eq!(self.lease_generation, lease.result().generation());
        self.lease = lease;
        self
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn test_fixture(
        endpoint: &str,
        route_identity: &str,
        lease_generation: u64,
        sessions: Vec<DiscoveredSession>,
        herdr: HerdrInventory,
        zellij: ZellijInventory,
    ) -> Self {
        Self {
            endpoint: endpoint.to_owned(),
            route_identity: route_identity.to_owned(),
            lease_generation,
            inventory_generation: 0,
            tmux_binary: Some("/usr/bin/tmux".to_owned()),
            tmux_diagnostic: None,
            sessions,
            kwt_sessions: Vec::new(),
            kwt_tmux_diagnostic: None,
            herdr,
            herdr_core: HerdrCoreInventory::Unavailable,
            zellij,
            lease: SshLease::test_fixture(route_identity, lease_generation),
        }
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn with_live_lease(mut self) -> Self {
        self.lease = SshLease::test_live_fixture(&self.route_identity, self.lease_generation);
        self
    }

    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    #[must_use]
    pub fn route_identity(&self) -> &str {
        &self.route_identity
    }

    #[must_use]
    pub const fn lease_generation(&self) -> u64 {
        self.lease_generation
    }

    #[must_use]
    pub const fn inventory_generation(&self) -> u64 {
        self.inventory_generation
    }

    #[must_use]
    pub fn tmux_binary(&self) -> Option<&str> {
        self.tmux_binary.as_deref()
    }

    #[must_use]
    pub const fn tmux_diagnostic(&self) -> Option<&HostError> {
        self.tmux_diagnostic.as_ref()
    }

    #[must_use]
    pub fn sessions(&self) -> &[DiscoveredSession] {
        &self.sessions
    }

    #[must_use]
    pub fn sessions_on(&self, server: RemoteTmuxServer) -> &[DiscoveredSession] {
        match server {
            RemoteTmuxServer::Default => &self.sessions,
            RemoteTmuxServer::Kwt => &self.kwt_sessions,
        }
    }

    #[must_use]
    pub const fn kwt_tmux_diagnostic(&self) -> Option<&HostError> {
        self.kwt_tmux_diagnostic.as_ref()
    }

    #[must_use]
    pub const fn herdr(&self) -> &HerdrInventory {
        &self.herdr
    }

    #[must_use]
    pub const fn herdr_core(&self) -> &HerdrCoreInventory {
        &self.herdr_core
    }

    #[must_use]
    pub const fn zellij(&self) -> &ZellijInventory {
        &self.zellij
    }

    #[must_use]
    pub const fn lease(&self) -> &SshLease {
        &self.lease
    }

    /// Remove a confirmed kill and invalidate inventory reads begun before it.
    #[must_use]
    pub fn without_zellij_session(mut self, name: &str) -> Self {
        if let ZellijInventory::Available { sessions, .. } = &mut self.zellij {
            sessions.retain(|session| session.name() != name);
        }
        self.inventory_generation += 1;
        self
    }

    /// Replace only the multiplexer inventory while preserving the reviewed
    /// route and lease identity that authorized the refresh.
    ///
    /// # Panics
    ///
    /// Panics if one SSH lease produces more than `u64::MAX` accepted
    /// inventory publications.
    #[must_use]
    pub fn with_inventory(&self, inventory: RemoteSessionInventory) -> Self {
        Self {
            endpoint: self.endpoint.clone(),
            route_identity: self.route_identity.clone(),
            lease_generation: self.lease_generation,
            inventory_generation: self
                .inventory_generation
                .checked_add(1)
                .expect("remote inventory generation overflow"),
            tmux_binary: inventory.tmux_binary,
            tmux_diagnostic: inventory.tmux_diagnostic,
            sessions: inventory.sessions,
            kwt_sessions: inventory.kwt_sessions,
            kwt_tmux_diagnostic: inventory.kwt_tmux_diagnostic,
            herdr: inventory.herdr,
            herdr_core: inventory.herdr_core,
            zellij: inventory.zellij,
            lease: self.lease.clone(),
        }
    }
}

#[derive(Clone)]
pub struct RemoteTmuxHost<R> {
    config: RemoteTmuxConfig,
    controller: CommandPrefix,
    ssh: CommandPrefix,
    runner: R,
    kwt_provisioning: Arc<kwt::ProvisioningGate>,
}

impl<R> RemoteTmuxHost<R> {
    /// Construct a native transport with an explicit SSH controller home.
    #[must_use]
    pub fn new(
        config: RemoteTmuxConfig,
        controller: &KwtSshExecutable,
        ssh: &SshExecutable,
        kwt_home: &Path,
        runner: R,
    ) -> Self {
        let mut controller = CommandPrefix::native(controller.as_os_str().to_os_string())
            .with_env("KWT_HOME", kwt_home.as_os_str().to_os_string());
        if let Some(path) = path_with_executable_dir_first(
            Path::new(ssh.as_os_str()),
            std::env::var_os("PATH").as_deref(),
        ) {
            controller = controller.with_env("PATH", path);
        }
        Self {
            config,
            controller,
            ssh: CommandPrefix::native(ssh.as_os_str().to_os_string()),
            runner,
            kwt_provisioning: Arc::new(kwt::ProvisioningGate::default()),
        }
    }

    pub(crate) fn with_commands(
        config: RemoteTmuxConfig,
        controller: CommandPrefix,
        ssh: CommandPrefix,
        runner: R,
    ) -> Self {
        Self {
            config,
            controller,
            ssh,
            runner,
            kwt_provisioning: Arc::new(kwt::ProvisioningGate::default()),
        }
    }

    #[must_use]
    pub const fn config(&self) -> &RemoteTmuxConfig {
        &self.config
    }

    #[cfg(test)]
    pub(crate) const fn commands(&self) -> (&CommandPrefix, &CommandPrefix) {
        (&self.controller, &self.ssh)
    }
}

impl<R: CommandRunner + Clone> RemoteTmuxHost<R> {
    /// Resolve the reviewed OpenSSH route for this host without opening a lease.
    ///
    /// # Errors
    ///
    /// Returns a classified KWT or OpenSSH route-resolution failure.
    pub fn resolve_route(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<crate::SshRouteSnapshot, RemoteTmuxError> {
        KwtSshResolver::with_command(self.controller.clone(), self.runner.clone())
            .resolve_with_options(
                self.config.target(),
                self.config.route_options(),
                cancellation,
            )
            .map_err(|error| RemoteTmuxError::ssh(&error))
    }

    /// Acquire one reviewed SSH lease for a previously resolved route.
    ///
    /// # Errors
    ///
    /// Returns a classified KWT, prompt, or OpenSSH failure.
    pub fn acquire_lease(
        &self,
        route: &crate::SshRouteSnapshot,
        cancellation: &CancellationToken,
        prompt: impl FnMut(&SshLeasePrompt) -> Result<String, crate::SshError>,
        status: impl FnMut(&SshLeaseEvent),
    ) -> Result<SshLease, RemoteTmuxError> {
        KwtSshLeaseClient::with_command(self.controller.clone())
            .acquire(route, cancellation, prompt, status)
            .map_err(|error| RemoteTmuxError::ssh(&error))
    }

    #[must_use]
    pub fn socket_directory(&self) -> Option<&str> {
        self.config.socket_directory()
    }

    #[must_use]
    pub fn config_tmux_binary(&self) -> &str {
        self.config.tmux_binary()
    }

    /// Resolve, acquire, and verify one remote tmux inventory.
    ///
    /// # Errors
    ///
    /// Returns a classified KWT, OpenSSH, or strict-inventory failure.
    pub fn connect(
        &self,
        cancellation: &CancellationToken,
        prompt: impl FnMut(&SshLeasePrompt) -> Result<String, crate::SshError>,
        status: impl FnMut(&SshLeaseEvent),
    ) -> Result<RemoteTmuxSnapshot, RemoteTmuxError> {
        let route = self.resolve_route(cancellation)?;
        let lease = self.acquire_lease(&route, cancellation, prompt, status)?;
        let inventory = self.refresh(&lease, cancellation)?;
        Ok(RemoteTmuxSnapshot {
            endpoint: self.config.endpoint(),
            route_identity: route.route_identity().to_owned(),
            lease_generation: lease.result().generation(),
            inventory_generation: 0,
            tmux_binary: inventory.tmux_binary,
            tmux_diagnostic: inventory.tmux_diagnostic,
            sessions: inventory.sessions,
            kwt_sessions: inventory.kwt_sessions,
            kwt_tmux_diagnostic: inventory.kwt_tmux_diagnostic,
            herdr: inventory.herdr,
            herdr_core: inventory.herdr_core,
            zellij: inventory.zellij,
            lease,
        })
    }

    /// Refresh inventory through an already-reviewed live lease.
    ///
    /// # Errors
    ///
    /// Returns a classified OpenSSH, remote tmux, or strict-inventory failure.
    pub fn refresh(
        &self,
        lease: &SshLease,
        cancellation: &CancellationToken,
    ) -> Result<RemoteSessionInventory, RemoteTmuxError> {
        let (tmux_binary, resolution_diagnostic) =
            match self.resolve_tmux_binary(lease, cancellation) {
                Ok(binary) => (Some(binary), None),
                Err(error) => (None, Some(scope_backend_failure(error)?)),
            };
        let inventory = |server| match &tmux_binary {
            Some(binary) => {
                scope_tmux_inventory(self.discover_sessions(lease, binary, server, cancellation))
            }
            // Without an executable neither server has authoritative inventory.
            None => Ok((Vec::new(), resolution_diagnostic.clone())),
        };
        let (mut sessions, tmux_diagnostic) = inventory(RemoteTmuxServer::Default)?;
        let (mut kwt_sessions, kwt_tmux_diagnostic) = inventory(RemoteTmuxServer::Kwt)?;
        let herdr = self.discover_herdr(lease, cancellation)?;
        let herdr_core = self.discover_herdr_core(lease, cancellation)?;
        let zellij = self.discover_zellij(lease, cancellation)?;
        if let Some(binary) = &tmux_binary {
            self.enrich_agent_activity(
                lease,
                binary,
                &mut sessions,
                &mut kwt_sessions,
                cancellation,
            );
        }
        Ok(RemoteSessionInventory {
            tmux_binary,
            tmux_diagnostic,
            sessions,
            kwt_sessions,
            kwt_tmux_diagnostic,
            herdr,
            herdr_core,
            zellij,
        })
    }

    /// Read only live hook state through the existing lease. This does not
    /// reconnect, change session inventory, or advance its generation.
    #[must_use]
    pub fn refresh_agent_activity(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        cancellation: &CancellationToken,
    ) -> RemoteTmuxSnapshot {
        let mut updated = snapshot.clone();
        if let Some(binary) = &snapshot.tmux_binary {
            self.enrich_agent_activity(
                snapshot.lease(),
                binary,
                &mut updated.sessions,
                &mut updated.kwt_sessions,
                cancellation,
            );
        }
        updated
    }

    fn enrich_agent_activity(
        &self,
        lease: &SshLease,
        binary: &str,
        sessions: &mut [DiscoveredSession],
        kwt_sessions: &mut [DiscoveredSession],
        cancellation: &CancellationToken,
    ) {
        for (server, sessions) in [
            (RemoteTmuxServer::Default, sessions),
            (RemoteTmuxServer::Kwt, kwt_sessions),
        ] {
            if sessions.is_empty() {
                continue;
            }
            let command = posix_command(&tmux_server_command(
                &self.config,
                server,
                binary,
                RemoteCommandLocale::StableOutput,
                [
                    "-f",
                    "/dev/null",
                    "list-panes",
                    "-a",
                    "-F",
                    session::AGENT_PANE_FORMAT,
                ],
            ));
            let output = self
                .run_framed_remote_shell(lease, &command, "GHOSTHUB_AGENT_PANES", cancellation)
                .ok()
                .filter(|output| output.status == 0);
            session::apply_agent_activity(
                sessions,
                output.as_ref().map_or(&[], |output| &output.stdout),
            );
        }
    }

    /// Select a terminal type proven usable by the remote terminfo database.
    ///
    /// # Errors
    ///
    /// Returns a classified remote-command failure when neither required
    /// terminal entry can be verified.
    pub fn probe_terminal_term(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        cancellation: &CancellationToken,
    ) -> Result<AttachTerm, RemoteTmuxError> {
        self.probe_term_on_lease(snapshot.lease(), cancellation)
    }

    /// Verify terminfo on an already reviewed SSH connection.
    ///
    /// # Errors
    /// Returns the classified SSH or terminfo probe failure.
    pub fn probe_term_on_lease(
        &self,
        lease: &SshLease,
        cancellation: &CancellationToken,
    ) -> Result<AttachTerm, RemoteTmuxError> {
        let output = self.run_framed_remote_shell(
            lease,
            TERMINFO_PROBE_SCRIPT,
            TERMINFO_PROBE_PREFIX,
            cancellation,
        )?;
        if output.status != 0 {
            return Err(command_failure(
                &output,
                "remote terminal capability probe failed",
            ));
        }
        parse_terminal_term(&output.stdout)
    }

    fn discover_herdr(
        &self,
        lease: &SshLease,
        cancellation: &CancellationToken,
    ) -> Result<HerdrInventory, RemoteTmuxError> {
        let result: Result<Option<(String, Vec<HerdrSessionRecord>, bool)>, RemoteTmuxError> =
            (|| {
                let probe = self.run_framed_remote_shell(
                    lease,
                    herdr::RESOLVE_SCRIPT,
                    HERDR_PROBE_PREFIX,
                    cancellation,
                )?;
                if probe.status != 0 && probe.status != 127 {
                    return Err(command_failure(&probe, "remote Herdr probe failed"));
                }
                let (executable, pane_split) = match herdr::parse_executable(
                    probe.status,
                    &probe.stdout,
                )
                .map_err(|detail| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, detail))?
                {
                    herdr::ExecutableProbe::Available { path, pane_split } => (path, pane_split),
                    herdr::ExecutableProbe::Unavailable => return Ok(None),
                };
                let command = multiplexer_command(
                    &herdr::CONTROL_VARIABLES,
                    RemoteCommandLocale::StableOutput,
                    None,
                    &executable,
                    ["session", "list", "--json"],
                );
                let output = self.run_framed_remote_shell(
                    lease,
                    &posix_command(&command),
                    HERDR_INVENTORY_PREFIX,
                    cancellation,
                )?;
                if output.status != 0 {
                    return Err(command_failure(&output, "remote Herdr inventory failed"));
                }
                let sessions = herdr::parse_inventory(&output.stdout).map_err(|detail| {
                    RemoteTmuxError::new(DiagnosticKind::MalformedOutput, detail)
                })?;
                Ok(Some((executable, sessions, pane_split)))
            })();
        Ok(match result {
            Ok(Some((executable, sessions, pane_split))) => HerdrInventory::Available {
                executable,
                sessions,
                pane_split,
            },
            Ok(None) => HerdrInventory::Unavailable,
            Err(error) => HerdrInventory::Failed(scope_backend_failure(error)?),
        })
    }

    fn discover_herdr_core(
        &self,
        lease: &SshLease,
        cancellation: &CancellationToken,
    ) -> Result<HerdrCoreInventory, RemoteTmuxError> {
        let result: Result<Option<(String, herdr_core::Listing)>, RemoteTmuxError> = (|| {
            let probe = self.run_framed_remote_shell(
                lease,
                herdr_core::RESOLVE_SCRIPT,
                HERDR_CORE_PROBE_PREFIX,
                cancellation,
            )?;
            if probe.status != 0 && probe.status != 127 {
                return Err(command_failure(&probe, "remote Herdr Core probe failed"));
            }
            let executable = match herdr_core::parse_executable(probe.status, &probe.stdout)
                .map_err(|detail| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, detail))?
            {
                herdr_core::ExecutableProbe::Available(path) => path,
                herdr_core::ExecutableProbe::Unavailable => return Ok(None),
            };
            let listing = self.list_herdr_core(lease, &executable, cancellation)?;
            Ok(Some((executable, listing)))
        })();
        Ok(match result {
            Ok(Some((executable, listing))) => HerdrCoreInventory::Available {
                executable,
                listing,
            },
            Ok(None) => HerdrCoreInventory::Unavailable,
            Err(error) => HerdrCoreInventory::Failed(scope_backend_failure(error)?),
        })
    }

    /// List Herdr Core terminals and desktop tabs over an existing live lease.
    ///
    /// # Errors
    ///
    /// Returns a transport, command, or malformed-output error.
    pub fn list_herdr_core(
        &self,
        lease: &SshLease,
        executable: &str,
        cancellation: &CancellationToken,
    ) -> Result<herdr_core::Listing, RemoteTmuxError> {
        lease
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let script = herdr_core::list_script(executable);
        let output = self.run_framed_remote_shell(
            lease,
            &script,
            HERDR_CORE_INVENTORY_PREFIX,
            cancellation,
        )?;
        if output.status != 0 {
            return Err(command_failure(
                &output,
                "remote Herdr Core inventory failed",
            ));
        }
        herdr_core::parse_listing(&output.stdout)
            .map_err(|detail| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, detail))
    }

    fn discover_zellij(
        &self,
        lease: &SshLease,
        cancellation: &CancellationToken,
    ) -> Result<ZellijInventory, RemoteTmuxError> {
        let result: Result<Option<(String, Vec<ZellijSessionRecord>)>, RemoteTmuxError> = (|| {
            let probe = self.run_framed_remote_shell(
                lease,
                zellij::RESOLVE_SCRIPT,
                ZELLIJ_PROBE_PREFIX,
                cancellation,
            )?;
            if probe.status != 0 && probe.status != 127 {
                return Err(command_failure(&probe, "remote Zellij probe failed"));
            }
            let executable = match zellij::parse_executable(probe.status, &probe.stdout)
                .map_err(|detail| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, detail))?
            {
                zellij::ExecutableProbe::Available(executable) => executable,
                zellij::ExecutableProbe::Unavailable => return Ok(None),
            };
            let command = zellij_inventory_command(&executable);
            let output = self.run_framed_remote_shell(
                lease,
                &posix_command(&command),
                ZELLIJ_INVENTORY_PREFIX,
                cancellation,
            )?;
            let sessions = zellij::parse_inventory(output.status, &output.stdout, &output.stderr)
                .map_err(|detail| {
                RemoteTmuxError::new(DiagnosticKind::MalformedOutput, detail)
            })?;
            Ok(Some((executable, sessions)))
        })(
        );
        Ok(match result {
            Ok(Some((executable, sessions))) => ZellijInventory::Available {
                executable,
                sessions,
            },
            Ok(None) => ZellijInventory::Unavailable,
            Err(error) => ZellijInventory::Failed(scope_backend_failure(error)?),
        })
    }

    fn resolve_tmux_binary(
        &self,
        lease: &SshLease,
        cancellation: &CancellationToken,
    ) -> Result<String, RemoteTmuxError> {
        let probe = tmux_probe_command(self.config.tmux_binary());
        let output =
            self.run_framed_remote_shell(lease, &probe, TMUX_PROBE_PREFIX, cancellation)?;
        if output.status != 0 {
            return Err(RemoteTmuxError::new(
                if output.status == 127 {
                    DiagnosticKind::ExecutableNotFound
                } else {
                    DiagnosticKind::UnsupportedEnvironment
                },
                nonempty_diagnostic(&output.stderr, "tmux is unavailable on the remote host"),
            ));
        }
        parse_tmux_probe(&output.stdout)
    }

    fn discover_sessions(
        &self,
        lease: &SshLease,
        tmux_binary: &str,
        server: RemoteTmuxServer,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DiscoveredSession>, RemoteTmuxError> {
        let (begin_marker, end_marker) = inventory_markers()?;
        let command = posix_command(&tmux_server_command(
            &self.config,
            server,
            tmux_binary,
            RemoteCommandLocale::StableOutput,
            ["-f", "/dev/null", "list-sessions", "-F", INVENTORY_FORMAT],
        ));
        let framed = framed_remote_shell_command(&command, &begin_marker, &end_marker);
        let output = self.run_remote_shell(lease, &framed, cancellation)?;
        let output = extract_framed_command_output(output, &begin_marker, &end_marker)?;
        if output.status != 0 {
            let diagnostic = String::from_utf8_lossy(&output.stderr);
            if is_missing_tmux_server(&diagnostic) {
                return Ok(Vec::new());
            }
            return Err(RemoteTmuxError::new(
                if output.status == 127 {
                    DiagnosticKind::ExecutableNotFound
                } else {
                    DiagnosticKind::UnsupportedEnvironment
                },
                nonempty_diagnostic(&output.stderr, "remote tmux inventory failed"),
            ));
        }
        parse_inventory_payload(&output.stdout)
    }

    /// Read a fresh identity before showing destructive confirmation.
    ///
    /// # Errors
    ///
    /// Returns an error if the reviewed lease, tmux, or exact session is unavailable.
    pub fn capture_live_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        server: RemoteTmuxServer,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<DiscoveredSession, RemoteTmuxError> {
        let binary = snapshot.tmux_binary().ok_or_else(|| {
            RemoteTmuxError::new(DiagnosticKind::ExecutableNotFound, "tmux is unavailable")
        })?;
        self.discover_sessions(snapshot.lease(), binary, server, cancellation)?
            .into_iter()
            .find(|session| session.name() == name)
            .ok_or_else(|| {
                RemoteTmuxError::new(
                    DiagnosticKind::Transport,
                    format!("Session ‘{name}’ is no longer running. Refresh before trying again."),
                )
            })
    }

    /// Kill only the identity captured before confirmation, in one tmux command.
    ///
    /// # Errors
    ///
    /// Returns an error if the lease is stale, the identity changed, or tmux fails.
    pub fn kill_live_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        server: RemoteTmuxServer,
        session: &DiscoveredSession,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        self.kill_tmux_session(
            snapshot,
            match server {
                RemoteTmuxServer::Default => None,
                RemoteTmuxServer::Kwt => Some("kwt"),
            },
            session,
            cancellation,
        )
    }

    fn kill_tmux_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket: Option<&str>,
        session: &DiscoveredSession,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        let marker = identity_mismatch_marker()?;
        let identity = session.identity();
        let command = self.kwt_tmux_probe(
            snapshot,
            socket,
            &[
                "if-shell",
                "-F",
                "-t",
                &format!("={}:", identity.session_id()),
                &tmux_identity_condition(identity),
                &format!("kill-session -t ={}", identity.session_id()),
                &format!("display-message -p {marker}"),
            ],
        )?;
        let output = self.run_framed_remote_shell(
            snapshot.lease(),
            &command,
            "GHOSTHUB_TMUX_KILL_",
            cancellation,
        )?;
        if output.status != 0 {
            return Err(command_failure(&output, "remote tmux kill failed"));
        }
        if String::from_utf8_lossy(&output.stdout).contains(&marker) {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "The tmux session no longer matches the confirmation. Refresh before trying again.",
            ));
        }
        Ok(())
    }

    /// Rename the reviewed default-server session while keeping clients attached.
    ///
    /// # Errors
    /// Returns an error if the connection or session changed, or tmux refuses the name.
    pub fn rename_live_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        session: &DiscoveredSession,
        name: &SessionName,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        let marker = identity_mismatch_marker()?;
        let arguments = crate::rename::arguments(session, name, &marker);
        let args: Vec<_> = arguments.iter().map(String::as_str).collect();
        let command = self.kwt_tmux_probe(snapshot, None, &args)?;
        let output = self.run_framed_remote_shell(
            snapshot.lease(),
            &command,
            "GHOSTHUB_TMUX_RENAME_",
            cancellation,
        )?;
        if output.status != 0 {
            return Err(command_failure(&output, "Remote session rename failed"));
        }
        if String::from_utf8_lossy(&output.stdout).contains(&marker) {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "The session changed. Refresh the host and try again.",
            ));
        }
        Ok(())
    }

    /// Split the active pane of one live remote tmux session, atomically
    /// verifying the attached client's stable identity, displayed session, and
    /// active pane before mutating tmux.
    ///
    /// # Errors
    /// Returns an error if the connection, client, session, or pane changed,
    /// or if tmux refuses the split.
    #[allow(clippy::too_many_arguments)]
    pub fn split_tmux_pane(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket_name: Option<&str>,
        session_name: &str,
        expected_session: &SessionIdentity,
        expected_client: &session::TmuxClientIdentity,
        direction: crate::PaneSplitDirection,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        if session_name.is_empty() || session_name.chars().any(char::is_control) {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid tmux session name for pane split",
            ));
        }
        crate::split::validate_split_identities(expected_session, expected_client)
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        let probe_command = self.kwt_tmux_probe(
            snapshot,
            socket_name,
            &[
                "-f",
                "/dev/null",
                "list-clients",
                "-F",
                crate::split::CLIENT_PROBE_FORMAT,
            ],
        )?;
        let probe = self.run_framed_remote_shell(
            snapshot.lease(),
            &probe_command,
            "GHOSTHUB_TMUX_SPLIT_PROBE_",
            cancellation,
        )?;
        if probe.status != 0 {
            return Err(command_failure(&probe, "Remote pane split probe failed"));
        }
        let pane_id = crate::split::parse_attached_client_pane(
            &probe.stdout,
            expected_session,
            expected_client,
        )
        .map_err(|error| RemoteTmuxError::from_host(&error))?;
        let hook_index = crate::split::random_hook_index()
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        let marker = crate::split::random_mismatch_marker()
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        let arguments = crate::split::guarded_split_arguments(
            expected_session,
            expected_client,
            &pane_id,
            direction,
            &marker,
            hook_index,
        );
        let args: Vec<_> = arguments.iter().map(String::as_str).collect();
        let split_command = self.kwt_tmux_probe(snapshot, socket_name, &args)?;
        let cleanup = crate::split::cleanup_hook_arguments(hook_index);
        let cleanup_args: Vec<_> = cleanup.iter().map(String::as_str).collect();
        let cleanup_command = self.kwt_tmux_probe(snapshot, socket_name, &cleanup_args)?;
        let command = format!(
            "{split_command}; ghosthub_status=$?; {cleanup_command} >/dev/null 2>&1; exit \"$ghosthub_status\""
        );
        let output = self.run_framed_remote_shell(
            snapshot.lease(),
            &command,
            "GHOSTHUB_TMUX_SPLIT_",
            cancellation,
        )?;
        if crate::split::output_indicates_client_mismatch(&output.stdout, &output.stderr, &marker) {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "The attached tmux session changed.",
            ));
        }
        if output.status != 0 {
            return Err(command_failure(&output, "Remote pane split failed"));
        }
        Ok(())
    }

    /// Read the live tmux session identity currently shown by one exact
    /// attached remote client, returning `Ok(None)` when the client or server
    /// is no longer present.
    ///
    /// # Errors
    /// Returns a classified transport or malformed-output error when the
    /// remote client probe cannot be trusted.
    pub fn attached_client_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket_name: Option<&str>,
        expected_client: &session::TmuxClientIdentity,
        cancellation: &CancellationToken,
    ) -> Result<Option<SessionIdentity>, RemoteTmuxError> {
        Ok(self
            .attached_client_pane(snapshot, socket_name, expected_client, cancellation)?
            .map(|(session, _)| session))
    }

    /// Read the live tmux session identity and active pane ID currently shown
    /// by one exact attached client, returning `Ok(None)` when the client or
    /// server is no longer present.
    ///
    /// # Errors
    /// Returns a classified error when the client probe cannot be trusted.
    pub fn attached_client_pane(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket_name: Option<&str>,
        expected_client: &session::TmuxClientIdentity,
        cancellation: &CancellationToken,
    ) -> Result<Option<(SessionIdentity, String)>, RemoteTmuxError> {
        crate::split::validate_client_identity(expected_client)
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        let probe_command = self.kwt_tmux_probe(
            snapshot,
            socket_name,
            &[
                "-f",
                "/dev/null",
                "list-clients",
                "-F",
                crate::split::CLIENT_PROBE_FORMAT,
            ],
        )?;
        let probe = self.run_framed_remote_shell(
            snapshot.lease(),
            &probe_command,
            "GHOSTHUB_TMUX_CLIENT_SESSION_",
            cancellation,
        )?;
        if probe.status == 255 {
            return Err(command_failure(&probe, "Remote tmux client probe failed"));
        }
        if probe.status != 0 {
            return Ok(None);
        }
        crate::split::parse_attached_client_record(&probe.stdout, expected_client)
            .map_err(|error| RemoteTmuxError::from_host(&error))
    }

    /// Stage PNG clipboard bytes into `~/.ghosthub/paste-images/` on the remote
    /// POSIX SSH host over the active terminal's retained SSH lease, pruning
    /// staged images older than 7 days, and return the confirmed remote path.
    ///
    /// # Errors
    /// Returns a classified transport, command, or malformed-output error when
    /// the PNG payload is empty, the lease is dead, staging fails, or the
    /// remote host does not confirm the staged image path.
    pub fn stage_pasted_image(
        &self,
        lease: &SshLease,
        png_bytes: &[u8],
        cancellation: &CancellationToken,
    ) -> Result<String, RemoteTmuxError> {
        let file_name = crate::image_paste::generate_file_name()
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        self.stage_pasted_image_named(lease, &file_name, None, png_bytes, cancellation)
    }

    fn stage_pasted_image_named(
        &self,
        lease: &SshLease,
        file_name: &str,
        image_directory: Option<&str>,
        png_bytes: &[u8],
        cancellation: &CancellationToken,
    ) -> Result<String, RemoteTmuxError> {
        if png_bytes.is_empty() {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                crate::image_paste::format_paste_failure("Clipboard image is empty."),
            ));
        }
        lease
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let script = crate::image_paste::stage_command(file_name, image_directory)
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        let (begin, end) = payload_markers("GHOSTHUB_IMAGE_PASTE_")?;
        let framed = framed_remote_shell_command(&script, &begin, &end);
        let timeout = crate::image_paste::upload_timeout(png_bytes.len());
        let output = self
            .runner
            .run_with_input(
                self.ssh.program(),
                &self.ssh.with_arguments(ssh_arguments(
                    lease,
                    self.config.target(),
                    false,
                    &account_login_shell_command(&framed),
                )),
                png_bytes,
                cancellation,
                timeout,
            )
            .map_err(|error| RemoteTmuxError::command_execution(&error))?;
        lease
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let output = extract_framed_command_output(output, &begin, &end)?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if output.status != 0 {
            let diagnostic = if stderr.trim().is_empty() {
                stdout.as_ref()
            } else {
                stderr.as_ref()
            };
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                crate::image_paste::format_paste_failure(diagnostic),
            ));
        }
        crate::image_paste::staged_path(&stdout, file_name).ok_or_else(|| {
            RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                crate::image_paste::format_paste_failure(
                    "The session host did not confirm the saved image path.",
                ),
            )
        })
    }

    /// Read one regular file from the remote POSIX SSH host over the existing
    /// KWT SSH lease into `destination`, writing nothing on the remote host.
    ///
    /// # Errors
    /// Returns a classified [`crate::FilePreviewFailure`] when the lease is no
    /// longer live, the file cannot be read, exceeds the limit, fails
    /// authority or tmux identity checks, or is truncated.
    #[allow(clippy::too_many_arguments)]
    pub fn fetch_preview_file<W: std::io::Write>(
        &self,
        lease: &SshLease,
        target: &model::link_policy::FileTarget,
        working_directory: &crate::PreviewWorkingDirectory,
        clicked_cell: Option<crate::TerminalGridPoint>,
        host_name: &str,
        destination: W,
        maximum_file_bytes: u64,
        cancellation: &CancellationToken,
    ) -> Result<crate::FetchedPreviewFile, crate::FilePreviewFailure> {
        let fail = |reason: crate::FilePreviewFailureReason| {
            crate::FilePreviewFailure::new(reason, target.display_path(), host_name)
        };
        if cancellation.is_cancelled() {
            return Err(fail(crate::FilePreviewFailureReason::Cancelled));
        }
        lease.ensure_live().map_err(|error| {
            fail(crate::FilePreviewFailureReason::Connection(
                error.to_string(),
            ))
        })?;
        let (marker, script) = crate::file_preview::prepare_fetch(
            target,
            working_directory,
            clicked_cell,
            host_name,
            maximum_file_bytes,
        )?;
        let mut receiver = crate::PreviewPayloadReceiver::new(
            &marker,
            destination,
            maximum_file_bytes,
            crate::MAXIMUM_PREAMBLE_BYTES,
        );
        let args = self.ssh.with_arguments(ssh_arguments(
            lease,
            self.config.target(),
            false,
            &account_login_shell_command(&script),
        ));
        let output = self
            .runner
            .run_streaming_stdout(
                self.ssh.program(),
                &args,
                cancellation,
                crate::FETCH_TIMEOUT,
                &mut |chunk| receiver.receive(chunk),
            )
            .map_err(|error| {
                if cancellation.is_cancelled() || error.kind() == std::io::ErrorKind::Interrupted {
                    fail(crate::FilePreviewFailureReason::Cancelled)
                } else {
                    fail(crate::FilePreviewFailureReason::Connection(
                        RemoteTmuxError::command_execution(&error).to_string(),
                    ))
                }
            })?;
        lease.ensure_live().map_err(|error| {
            fail(crate::FilePreviewFailureReason::Connection(
                error.to_string(),
            ))
        })?;
        crate::file_preview::finalize_fetch(
            target,
            host_name,
            maximum_file_bytes,
            &output,
            &mut receiver,
        )
    }

    /// Search the active pane of one live remote POSIX tmux 3.4+ session, or
    /// step to another match. A search reads the attached client's active
    /// pane into `pane`; a step addresses the pane already there. tmux runs
    /// the change only for that exact client, still showing that session
    /// with that pane active.
    ///
    /// # Errors
    /// Returns a fixed-text `TmuxFindError`, never the query, if the
    /// connection, client, session, or active pane changed, or tmux could
    /// not search.
    #[allow(clippy::too_many_arguments)]
    pub fn find_in_tmux_pane(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket_name: Option<&str>,
        expected_session: &SessionIdentity,
        expected_client: &session::TmuxClientIdentity,
        pane: &mut Option<crate::TmuxFindPane>,
        mutation: &crate::TmuxFindMutation,
        cancellation: &CancellationToken,
    ) -> Result<crate::TmuxFindState, crate::TmuxFindError> {
        use crate::TmuxFindError;
        let remote_error = |error: RemoteTmuxError| TmuxFindError::from_host(error.kind());
        if matches!(mutation, crate::TmuxFindMutation::Search(_)) {
            let probe_command = self
                .kwt_tmux_probe(
                    snapshot,
                    socket_name,
                    &[
                        "-f",
                        "/dev/null",
                        "list-clients",
                        "-F",
                        crate::find::FIND_CLIENT_PROBE_FORMAT,
                    ],
                )
                .map_err(remote_error)?;
            let probe = self
                .run_framed_remote_shell(
                    snapshot.lease(),
                    &probe_command,
                    "GHOSTHUB_TMUX_FIND_PROBE_",
                    cancellation,
                )
                .map_err(remote_error)?;
            if probe.status == 255 {
                return Err(TmuxFindError::TRANSPORT);
            }
            if probe.status != 0 {
                return Err(TmuxFindError::COMMAND);
            }
            *pane = Some(crate::find::parse_find_pane(
                &probe.stdout,
                expected_session,
                expected_client,
            )?);
        }
        let searched = pane.as_ref().ok_or(TmuxFindError::TARGET_CHANGED)?;
        let command = crate::find::GuardedFindCommand::new(
            expected_session,
            expected_client,
            searched,
            mutation,
        )?;
        let args: Vec<_> = command.arguments.iter().map(String::as_str).collect();
        let find_command = self
            .kwt_tmux_probe(snapshot, socket_name, &args)
            .map_err(remote_error)?;
        let cleanup: Vec<_> = command
            .cleanup_arguments
            .iter()
            .map(String::as_str)
            .collect();
        let cleanup_command = self
            .kwt_tmux_probe(snapshot, socket_name, &cleanup)
            .map_err(remote_error)?;
        let script = format!(
            "{find_command}; ghosthub_status=$?; {cleanup_command} >/dev/null 2>&1; exit \"$ghosthub_status\""
        );
        let output = self.run_framed_remote_shell(
            snapshot.lease(),
            &script,
            "GHOSTHUB_TMUX_FIND_",
            cancellation,
        );
        if cancellation.is_cancelled() {
            // The script may have stopped before it removed the guard's hook.
            let _ignored = self.run_framed_remote_shell(
                snapshot.lease(),
                &cleanup_command,
                "GHOSTHUB_TMUX_FIND_CLEANUP_",
                &CancellationToken::new(),
            );
        }
        command.decode(&output.map_err(remote_error)?, true)
    }

    /// Take a searched pane out of copy mode, if it is still in copy mode
    /// in the session that was searched. Best effort: nothing waits on it.
    pub fn end_tmux_pane_find(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket_name: Option<&str>,
        expected_session: &SessionIdentity,
        pane: &crate::TmuxFindPane,
    ) {
        let arguments = crate::find::end_find_arguments(expected_session, pane);
        let args: Vec<_> = arguments.iter().map(String::as_str).collect();
        if let Ok(command) = self.kwt_tmux_probe(snapshot, socket_name, &args) {
            let _ignored = self.run_framed_remote_shell(
                snapshot.lease(),
                &command,
                "GHOSTHUB_TMUX_FIND_END_",
                &CancellationToken::new(),
            );
        }
    }

    /// Split the active pane of one live remote Herdr TUI session.
    ///
    /// # Errors
    /// Returns an error if the executable/socket path is invalid, the SSH
    /// lease expired, or Herdr rejects the split.
    pub fn split_herdr_pane(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        executable: &str,
        socket_path: &str,
        direction: crate::PaneSplitDirection,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        require_absolute("remote Herdr executable", executable)?;
        require_absolute("remote Herdr socket path", socket_path)?;
        let mut command = vec!["/usr/bin/env".to_owned()];
        for variable in herdr::CONTROL_VARIABLES {
            command.extend(["-u".to_owned(), variable.to_owned()]);
        }
        command.push("LC_ALL=C".to_owned());
        command.push(format!("HERDR_SOCKET_PATH={socket_path}"));
        command.push(executable.to_owned());
        command.extend(
            crate::split::herdr_arguments(direction)
                .into_iter()
                .map(str::to_owned),
        );
        let output = self.run_framed_remote_shell(
            snapshot.lease(),
            &posix_command(&command),
            "GHOSTHUB_HERDR_SPLIT_",
            cancellation,
        )?;
        if output.status != 0 {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                herdr::lifecycle_error(&output.stdout, &output.stderr),
            ));
        }
        Ok(())
    }

    /// Build an ordinary PTY client plan over the existing KWT lease.
    ///
    /// The returned marker is unique to this attachment and is the only
    /// authoritative identity-mismatch signal in the client's output.
    /// The receipt acknowledges attachment independently of terminal screen modes.
    ///
    /// # Errors
    ///
    /// Returns an error when a cryptographically random marker cannot be
    /// generated.
    pub fn attach_plan(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        server: RemoteTmuxServer,
        session: &DiscoveredSession,
        term: &str,
    ) -> Result<(AttachPlan, String, CreationReceipt), RemoteTmuxError> {
        snapshot
            .lease()
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let identity_mismatch_marker = identity_mismatch_marker()?;
        let receipt = crate::local::creation_identity_receipt()
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        // Only an attached client can acknowledge startup; screen modes are optional.
        // Cancellation can remove the staging file mid-write. A failed receipt
        // must not make run-shell cover a shared pane with its error output.
        let report = format!(
            "/bin/sh -c 'test \"$9\" = 1 || exit; umask 077; set -C; printf \"%s|%s|%s|%s|%s|%s|%s|!\" \"$1\" \"$2\" \"$3\" \"$4\" \"$5\" \"$6\" \"${{10}}\" > \"$7\" && mv -f \"$7\" \"$8\"' ghosthub-receipt '#{{pid}}' '#{{session_id}}' '#{{session_created}}' '#{{client_pid}}' '#{{client_created}}' '#{{client_tty}}' '{}' '{}' '#{{!=:#{{client_session}},}}' '#{{version}}' || :",
            receipt.staging_path, receipt.path
        );
        let identity = session.identity();
        let condition = tmux_identity_condition(identity);
        let attach = format!("attach-session -E -t ={}", identity.session_id());
        let command = tmux_server_command(
            &self.config,
            server,
            snapshot.tmux_binary().ok_or_else(|| {
                RemoteTmuxError::new(
                    DiagnosticKind::ExecutableNotFound,
                    "tmux is unavailable on the remote host",
                )
            })?,
            RemoteCommandLocale::Login,
            [
                "-T",
                "hyperlinks",
                "if-shell",
                "-F",
                "-t",
                &format!("={}:", identity.session_id()),
                &condition,
                &attach,
                &format!("display-message -p {identity_mismatch_marker}"),
                ";",
                "run-shell",
                "-b",
                &report,
            ],
        );
        let mut command = command;
        if let Some(value) = command.iter_mut().find(|value| value.starts_with("TERM=")) {
            *value = format!("TERM={term}");
        }
        let plan = AttachPlan::attach_only(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                snapshot.lease(),
                self.config.target(),
                true,
                &account_login_shell_command(&posix_command(&command)),
            )),
            session.name(),
            session.identity().clone(),
        );
        Ok((plan, identity_mismatch_marker, receipt))
    }

    /// Revalidate a confirmed Herdr Stop/Delete and execute it on the reviewed lease.
    /// Herdr exposes configuration identity but no session generation, as on local hosts.
    /// Preparation runs before and after the final read: detach clients once, then
    /// recheck the connection without repeating any destructive action.
    ///
    /// # Errors
    ///
    /// Rejects changed records, executables, expired authority, and failed or inconsistent replies.
    pub fn mutate_herdr_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        executable: &str,
        confirmed: &HerdrSessionRecord,
        action: HerdrLifecycleAction,
        cancellation: &CancellationToken,
        mut prepare_mutation: impl FnMut() -> bool,
    ) -> Result<HerdrSessionRecord, RemoteTmuxError> {
        self.validate_herdr_lifecycle(snapshot, executable, confirmed, action, cancellation)?;
        if !prepare_mutation() {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "the SSH connection or Herdr confirmation is no longer current",
            ));
        }
        self.validate_herdr_lifecycle(snapshot, executable, confirmed, action, cancellation)?;
        if !prepare_mutation() {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "the SSH connection or Herdr confirmation is no longer current",
            ));
        }
        let command = multiplexer_command(
            &herdr::CONTROL_VARIABLES,
            RemoteCommandLocale::StableOutput,
            None,
            executable,
            ["session", action.command(), confirmed.name(), "--json"],
        );
        let output = self.run_framed_remote_shell(
            snapshot.lease(),
            &posix_command(&command),
            HERDR_LIFECYCLE_PREFIX,
            cancellation,
        )?;
        if output.status != 0 {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                herdr::lifecycle_error(&output.stdout, &output.stderr),
            ));
        }
        let record = herdr::parse_lifecycle(action, &output.stdout)
            .map_err(|error| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error))?;
        crate::local::validate_herdr_lifecycle_response(confirmed, &record, action)
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        Ok(record)
    }

    fn validate_herdr_lifecycle(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        executable: &str,
        confirmed: &HerdrSessionRecord,
        action: HerdrLifecycleAction,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        let inventory = self.discover_herdr(snapshot.lease(), cancellation)?;
        let (current_executable, sessions) = match &inventory {
            HerdrInventory::Available {
                executable,
                sessions,
                ..
            } => (executable, sessions),
            HerdrInventory::Unavailable => {
                return Err(RemoteTmuxError::new(
                    DiagnosticKind::ExecutableNotFound,
                    "Herdr is unavailable on this host",
                ));
            }
            HerdrInventory::Failed(error) => return Err(RemoteTmuxError::from_host(error)),
        };
        if current_executable != executable {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "the Herdr executable changed after lifecycle confirmation",
            ));
        }
        let current = sessions
            .iter()
            .find(|record| record.name() == confirmed.name())
            .ok_or_else(|| {
                RemoteTmuxError::new(DiagnosticKind::Transport, "Herdr session no longer exists")
            })?;
        crate::local::validate_herdr_lifecycle_target(confirmed, current, action)
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        Ok(())
    }

    /// Build an ordinary remote Herdr client over the reviewed SSH lease.
    ///
    /// # Errors
    ///
    /// Returns an error when the reviewed lease is no longer live.
    pub fn herdr_attach_plan(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        executable: &str,
        session: &HerdrSessionRecord,
        term: &str,
    ) -> Result<HerdrAttachPlan, RemoteTmuxError> {
        snapshot
            .lease()
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let command = multiplexer_command(
            &herdr::CONTROL_VARIABLES,
            RemoteCommandLocale::Login,
            Some(term),
            executable,
            ["session", "attach", session.name()],
        );
        Ok(HerdrAttachPlan::attach_only(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                snapshot.lease(),
                self.config.target(),
                true,
                &account_login_shell_command(&posix_command(&command)),
            )),
        ))
    }

    /// Build an attach-only remote Herdr Core terminal client over an active SSH lease.
    ///
    /// # Errors
    ///
    /// Rejects expired leases or invalid local terminal addresses.
    pub fn herdr_core_attach_plan(
        &self,
        lease: &SshLease,
        executable: &str,
        address: &str,
        term: &str,
    ) -> Result<HerdrCorePlan, RemoteTmuxError> {
        lease
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        if !herdr_core::is_terminal_address(address) {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid Herdr terminal address.",
            ));
        }
        let command = multiplexer_command(
            &herdr::CONTROL_VARIABLES,
            RemoteCommandLocale::Login,
            Some(term),
            executable,
            ["attach", address],
        );
        Ok(HerdrCorePlan::attach_only(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                lease,
                self.config.target(),
                true,
                &account_login_shell_command(&posix_command(&command)),
            )),
        ))
    }

    /// Build a non-interactive remote `herdr-core connect` event stream over an active SSH lease.
    ///
    /// # Errors
    ///
    /// Rejects expired leases.
    pub fn herdr_core_control_plan(
        &self,
        lease: &SshLease,
        executable: &str,
    ) -> Result<HerdrCorePlan, RemoteTmuxError> {
        lease
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let script = herdr_core::control_script(executable);
        Ok(HerdrCorePlan::attach_only(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                lease,
                self.config.target(),
                false,
                &account_login_shell_command(&script),
            )),
        ))
    }

    /// Build one atomic create-or-attach client over the reviewed SSH lease.
    /// The receipt records the identity from that client's command queue.
    ///
    /// # Errors
    ///
    /// Returns an error if the lease expired, tmux is unavailable, or a random
    /// receipt path cannot be generated.
    pub fn create_once(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        name: SessionName,
        term: &str,
    ) -> Result<(CreateOnce, CreationReceipt), RemoteTmuxError> {
        snapshot
            .lease()
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let executable = snapshot.tmux_binary().ok_or_else(|| {
            RemoteTmuxError::new(
                DiagnosticKind::ExecutableNotFound,
                "tmux is unavailable on the remote host",
            )
        })?;
        let receipt = crate::local::creation_identity_receipt()
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        // Use POSIX tools on both Linux and macOS; these paths contain only a
        // fixed prefix and a random hexadecimal nonce.
        let report = format!(
            "/bin/sh -c 'umask 077; set -C; printf \"%s|%s|%s|%s|%s|%s|%s|!\" \"$1\" \"$2\" \"$3\" \"$4\" \"$5\" \"$6\" \"$9\" > \"$7\" && mv -f \"$7\" \"$8\"' ghosthub-receipt '#{{pid}}' '#{{session_id}}' '#{{session_created}}' '#{{client_pid}}' '#{{client_created}}' '#{{client_tty}}' '{}' '{}' '#{{version}}'",
            receipt.staging_path, receipt.path
        );
        let mut command = tmux_command(
            &self.config,
            executable,
            RemoteCommandLocale::Login,
            [
                "-T",
                "hyperlinks",
                "new-session",
                "-A",
                "-E",
                "-s",
                name.as_str(),
                ";",
                "run-shell",
                "-b",
                &report,
            ],
        );
        if let Some(value) = command.iter_mut().find(|value| value.starts_with("TERM=")) {
            *value = format!("TERM={term}");
        }
        let plan = CreateOnce::atomic(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                snapshot.lease(),
                self.config.target(),
                true,
                &account_login_shell_command(&posix_command(&command)),
            )),
            name,
        );
        Ok((plan, receipt))
    }

    /// Read the exact identity acknowledged by the remote tmux client.
    ///
    /// # Errors
    ///
    /// Returns an error for cancellation, an expired lease, a malformed
    /// receipt, or a missing receipt after the deadline.
    pub fn wait_for_creation_identity(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        receipt: &CreationReceipt,
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> Result<session::AttachedTmuxClient, RemoteTmuxError> {
        let deadline = Instant::now() + timeout;
        let command = format!(
            "if test -f {path}; then cat {path}; else exit 3; fi",
            path = shell_quoted_argument(&receipt.path)
        );
        let result = (|| loop {
            if cancellation.is_cancelled() {
                return Err(RemoteTmuxError::transport(
                    "tmux creation identity wait was cancelled",
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(RemoteTmuxError::new(
                    DiagnosticKind::Timeout,
                    "timed out waiting for the remote tmux client identity",
                ));
            }
            let (begin, end) = payload_markers("GHOSTHUB_TMUX_CREATE_")?;
            let framed = framed_remote_shell_command(&command, &begin, &end);
            let output = self.run_remote_shell_with_timeout(
                snapshot.lease(),
                &framed,
                cancellation,
                remaining.min(COMMAND_TIMEOUT),
            )?;
            let output = extract_framed_command_output(output, &begin, &end)?;
            match output.status {
                0 => {
                    return crate::local::parse_creation_receipt(&output.stdout)
                        .map_err(|error| RemoteTmuxError::from_host(&error));
                }
                3 => {
                    let _cancelled = cancellation.wait_cancelled(Duration::from_millis(20));
                }
                _ => {
                    return Err(RemoteTmuxError::transport(nonempty_diagnostic(
                        &output.stderr,
                        "read remote tmux creation identity failed",
                    )));
                }
            }
        })();
        let cleanup = posix_command(&[
            "rm".to_owned(),
            "-f".to_owned(),
            receipt.path.clone(),
            receipt.staging_path.clone(),
        ]);
        let _ignored = self.run_remote_shell_with_timeout(
            snapshot.lease(),
            &cleanup,
            &CancellationToken::new(),
            Duration::from_secs(2),
        );
        result
    }

    /// Build one remote Herdr launch through the reviewed SSH lease.
    ///
    /// # Errors
    ///
    /// Returns an error when the reviewed lease is no longer live.
    pub fn herdr_launch_once(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        executable: &str,
        target: HerdrLaunchTarget,
        is_default: bool,
        term: &str,
    ) -> Result<HerdrLaunchOnce, RemoteTmuxError> {
        snapshot
            .lease()
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let command = herdr_launch_command(executable, &target, is_default, term);
        Ok(HerdrLaunchOnce::launch_or_attach(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                snapshot.lease(),
                self.config.target(),
                true,
                &account_login_shell_command(&posix_command(&command)),
            )),
            target,
        ))
    }

    /// Validate one active Zellij name and executable on the reviewed connection.
    ///
    /// # Errors
    /// Rejects missing sessions, changed executables, and expired SSH leases.
    pub fn validate_zellij_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        executable: &str,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        match self.discover_zellij(snapshot.lease(), cancellation)? {
            ZellijInventory::Available {
                executable: current,
                sessions,
            } if current == executable && sessions.iter().any(|session| session.name() == name) => {
                Ok(())
            }
            ZellijInventory::Failed(error) => Err(RemoteTmuxError::from_host(&error)),
            _ => Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "Zellij session or executable changed; refresh before trying again",
            )),
        }
    }

    /// Kill an active Zellij session after suppressing its clients and rechecking authority.
    /// Zellij has no stable generation for an otherwise identical same-name replacement.
    ///
    /// # Errors
    /// Rejects changed targets, expired confirmation authority, and command failures.
    pub fn kill_zellij_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        executable: &str,
        name: &str,
        cancellation: &CancellationToken,
        mut prepare_mutation: impl FnMut() -> bool,
    ) -> Result<(), RemoteTmuxError> {
        for _ in 0..2 {
            self.validate_zellij_session(snapshot, executable, name, cancellation)?;
            if !prepare_mutation() {
                return Err(RemoteTmuxError::new(
                    DiagnosticKind::Transport,
                    "the SSH connection or Zellij confirmation is no longer current",
                ));
            }
        }
        let command = multiplexer_command(
            &zellij::CONTROL_VARIABLES,
            RemoteCommandLocale::StableOutput,
            None,
            executable,
            ["kill-session", "--", name],
        );
        let output = self.run_framed_remote_shell(
            snapshot.lease(),
            &posix_command(&command),
            "GHOSTHUB_ZELLIJ_KILL_",
            cancellation,
        )?;
        if output.status != 0 {
            return Err(command_failure(&output, "remote Zellij kill failed"));
        }
        Ok(())
    }

    /// Build an ordinary remote Zellij client over the reviewed SSH lease.
    ///
    /// # Errors
    ///
    /// Returns an error when the reviewed lease is no longer live or Zellij
    /// cannot parse the name as an exact attach target.
    pub fn zellij_attach_plan(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        executable: &str,
        session: &ZellijSessionRecord,
        term: &str,
    ) -> Result<ZellijAttachPlan, RemoteTmuxError> {
        snapshot
            .lease()
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let command = zellij_attach_command(executable, session, term)?;
        Ok(ZellijAttachPlan::attach_only(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                snapshot.lease(),
                self.config.target(),
                true,
                &account_login_shell_command(&posix_command(&command)),
            )),
        ))
    }

    /// Build one remote Zellij creation through the reviewed SSH lease.
    ///
    /// # Errors
    ///
    /// Returns an error when the reviewed lease is no longer live.
    pub fn zellij_launch_once(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        executable: &str,
        name: ZellijSessionName,
        term: &str,
    ) -> Result<ZellijLaunchOnce, RemoteTmuxError> {
        snapshot
            .lease()
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let command = zellij_launch_command(executable, &name, term);
        Ok(ZellijLaunchOnce::create(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                snapshot.lease(),
                self.config.target(),
                true,
                &account_login_shell_command(&posix_command(&command)),
            )),
            name,
        ))
    }

    fn run_framed_remote_shell(
        &self,
        lease: &SshLease,
        command: &str,
        prefix: &str,
        cancellation: &CancellationToken,
    ) -> Result<crate::CommandOutput, RemoteTmuxError> {
        self.run_framed_remote_shell_with_timeout(
            lease,
            command,
            prefix,
            cancellation,
            COMMAND_TIMEOUT,
        )
    }

    fn run_framed_remote_shell_with_timeout(
        &self,
        lease: &SshLease,
        command: &str,
        prefix: &str,
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> Result<crate::CommandOutput, RemoteTmuxError> {
        let (begin, end) = payload_markers(prefix)?;
        let framed = framed_remote_shell_command(command, &begin, &end);
        let output = self.run_remote_shell_with_timeout(lease, &framed, cancellation, timeout)?;
        extract_framed_command_output(output, &begin, &end)
    }

    fn run_remote_shell(
        &self,
        lease: &SshLease,
        command: &str,
        cancellation: &CancellationToken,
    ) -> Result<crate::CommandOutput, RemoteTmuxError> {
        self.run_remote_shell_with_timeout(lease, command, cancellation, COMMAND_TIMEOUT)
    }

    fn run_remote_shell_with_timeout(
        &self,
        lease: &SshLease,
        command: &str,
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> Result<crate::CommandOutput, RemoteTmuxError> {
        lease
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let output = self
            .runner
            .run(
                self.ssh.program(),
                &self.ssh.with_arguments(ssh_arguments(
                    lease,
                    self.config.target(),
                    false,
                    &account_login_shell_command(command),
                )),
                cancellation,
                timeout,
            )
            .map_err(|error| RemoteTmuxError::command_execution(&error))?;
        lease
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        Ok(output)
    }
}

fn framed_remote_shell_command(command: &str, begin_marker: &str, end_marker: &str) -> String {
    let begin = shell_quoted_argument(begin_marker);
    let end = shell_quoted_argument(end_marker);
    let status = shell_quoted_argument(&framed_status_marker(end_marker));
    format!(
        "printf '%s\\n' {begin}; printf '%s\\n' {begin} >&2; ( {command} ); ghosthub_status=$?; printf '%s%d\\n' {status} \"$ghosthub_status\"; printf '%s\\n' {end}; printf '%s\\n' {end} >&2; exit 0"
    )
}

fn tmux_identity_condition(identity: &SessionIdentity) -> String {
    format!(
        "#{{&&:{},#{{&&:{},{}}}}}",
        tmux_identity_equals("pid", &identity.server_pid().to_string()),
        tmux_identity_equals("session_id", identity.session_id()),
        tmux_identity_equals("session_created", &identity.created_at().to_string()),
    )
}

fn framed_status_marker(end_marker: &str) -> String {
    format!("{end_marker}_STATUS_")
}

fn tmux_server_command<'a>(
    config: &RemoteTmuxConfig,
    server: RemoteTmuxServer,
    binary: &str,
    locale: RemoteCommandLocale,
    args: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let mut command = tmux_command(config, binary, locale, []);
    if server == RemoteTmuxServer::Kwt {
        // Canonical KWT always uses /tmp, irrespective of account or host overrides.
        command.retain(|arg| !arg.starts_with("TMUX_TMPDIR="));
        command.extend(["-L".to_owned(), "kwt".to_owned()]);
    }
    command.extend(args.into_iter().map(str::to_owned));
    command
}

fn tmux_command<'a>(
    config: &RemoteTmuxConfig,
    tmux_binary: &str,
    locale: RemoteCommandLocale,
    args: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let mut command = vec![
        "/usr/bin/env".to_owned(),
        "-u".to_owned(),
        "TMUX".to_owned(),
        "-u".to_owned(),
        "TMUX_PANE".to_owned(),
        "-u".to_owned(),
        "TMUX_TMPDIR".to_owned(),
    ];
    if matches!(locale, RemoteCommandLocale::StableOutput) {
        command.push("LC_ALL=C".to_owned());
    }
    command.push("TERM=xterm-256color".to_owned());
    if let Some(path) = config.socket_directory() {
        command.push(format!("TMUX_TMPDIR={path}"));
    }
    command.push(tmux_binary.to_owned());
    command.extend(args.into_iter().map(str::to_owned));
    command
}

#[derive(Clone, Copy)]
enum RemoteCommandLocale {
    Login,
    StableOutput,
}

fn multiplexer_command<'a>(
    scrubbed: &[&str],
    locale: RemoteCommandLocale,
    term: Option<&str>,
    executable: &str,
    args: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let mut command = vec!["/usr/bin/env".to_owned()];
    for variable in scrubbed {
        command.extend(["-u".to_owned(), (*variable).to_owned()]);
    }
    if matches!(locale, RemoteCommandLocale::StableOutput) {
        command.push("LC_ALL=C".to_owned());
    }
    if let Some(term) = term {
        command.push(format!("TERM={term}"));
    }
    command.push(executable.to_owned());
    command.extend(args.into_iter().map(str::to_owned));
    command
}

fn herdr_launch_command(
    executable: &str,
    target: &HerdrLaunchTarget,
    is_default: bool,
    term: &str,
) -> Vec<String> {
    let mut args = Vec::new();
    if !is_default {
        args.extend(["--session", target.as_str()]);
    }
    multiplexer_command(
        &herdr::CONTROL_VARIABLES,
        RemoteCommandLocale::Login,
        Some(term),
        executable,
        args,
    )
}

fn zellij_attach_command(
    executable: &str,
    session: &ZellijSessionRecord,
    term: &str,
) -> Result<Vec<String>, RemoteTmuxError> {
    let name = session.attach_name().map_err(|error| {
        RemoteTmuxError::new(DiagnosticKind::UnsupportedEnvironment, error.to_string())
    })?;
    Ok(multiplexer_command(
        &zellij::CONTROL_VARIABLES,
        RemoteCommandLocale::Login,
        Some(term),
        executable,
        ["attach", name],
    ))
}

fn zellij_launch_command(executable: &str, name: &ZellijSessionName, term: &str) -> Vec<String> {
    let argument = format!("--session={}", name.as_str());
    multiplexer_command(
        &zellij::CONTROL_VARIABLES,
        RemoteCommandLocale::Login,
        Some(term),
        executable,
        [argument.as_str()],
    )
}

fn zellij_inventory_command(executable: &str) -> Vec<String> {
    multiplexer_command(
        &zellij::CONTROL_VARIABLES,
        RemoteCommandLocale::StableOutput,
        None,
        executable,
        ["list-sessions", "--no-formatting"],
    )
}

fn ssh_arguments(
    lease: &SshLease,
    target: &SshTarget,
    allocate_tty: bool,
    remote_command: &str,
) -> Vec<OsString> {
    complete_ssh_arguments(
        lease.result().arguments(),
        target.hostname(),
        allocate_tty,
        remote_command,
    )
}

fn complete_ssh_arguments(
    lease_arguments: &[String],
    destination: &str,
    allocate_tty: bool,
    remote_command: &str,
) -> Vec<OsString> {
    let mut args = lease_arguments
        .iter()
        .map(OsString::from)
        .collect::<Vec<_>>();
    // KWT validates and emits an option-only lease prefix. The destination is
    // deliberately supplied exactly once here, after terminal-mode options.
    args.push(OsString::from(if allocate_tty { "-tt" } else { "-T" }));
    args.extend([OsString::from("--"), OsString::from(destination)]);
    args.push(OsString::from(remote_command));
    args
}

fn posix_command(command: &[String]) -> String {
    command
        .iter()
        .map(|value| format!("'{}'", value.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn shell_quoted_argument(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn account_shell_command_argument(value: &str) -> String {
    value
        .split('`')
        .map(|segment| {
            format!(
                "\"{}\"",
                segment
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('$', "\\$")
            )
        })
        .collect::<Vec<_>>()
        .join("'`'")
}

pub(crate) fn account_shell_command(command: &str) -> String {
    format!(
        "exec /bin/sh -c {}",
        account_shell_command_argument(command)
    )
}

pub(crate) fn account_login_shell_command(command: &str) -> String {
    let command = format!(
        "exec \"${{SHELL:-/bin/sh}}\" -lc {}",
        shell_quoted_argument(&account_shell_command(command))
    );
    account_shell_command(&command)
}

fn tmux_probe_command(configured: &str) -> String {
    let selection = if configured.is_empty() {
        "ghosthub_tmux_path=$(command -v tmux) || exit 127".to_owned()
    } else {
        format!("ghosthub_tmux_path={}", shell_quoted_argument(configured))
    };
    format!(
        "{selection}; test -x \"$ghosthub_tmux_path\" || exit 127; \
         printf '{TMUX_PATH_MARKER}%s\\n' \"$ghosthub_tmux_path\"; \
         \"$ghosthub_tmux_path\" -V"
    )
}

fn identity_mismatch_marker() -> Result<String, RemoteTmuxError> {
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).map_err(|error| {
        RemoteTmuxError::new(
            DiagnosticKind::Transport,
            format!("generate remote attachment marker: {error}"),
        )
    })?;
    Ok(format!("{IDENTITY_MISMATCH_PREFIX}{}", hex::encode(nonce)))
}

fn inventory_markers() -> Result<(String, String), RemoteTmuxError> {
    payload_markers("GHOSTHUB_TMUX_INVENTORY_")
}

fn payload_markers(prefix: &str) -> Result<(String, String), RemoteTmuxError> {
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).map_err(|error| {
        RemoteTmuxError::new(
            DiagnosticKind::Transport,
            format!("generate remote inventory marker: {error}"),
        )
    })?;
    let nonce = hex::encode(nonce);
    Ok((
        format!("{prefix}BEGIN_{nonce}"),
        format!("{prefix}END_{nonce}"),
    ))
}

fn extract_framed_payload(
    bytes: &[u8],
    begin_marker: &str,
    end_marker: &str,
) -> Result<Vec<u8>, RemoteTmuxError> {
    let begin = format!("{begin_marker}\n");
    let end = format!("{end_marker}\n");
    let start = find_bytes(bytes, begin.as_bytes()).ok_or_else(|| {
        RemoteTmuxError::new(
            DiagnosticKind::MalformedOutput,
            "remote output framing is invalid",
        )
    })? + begin.len();
    let finish = find_bytes(&bytes[start..], end.as_bytes())
        .map(|offset| start + offset)
        .ok_or_else(|| {
            RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "remote output framing is invalid",
            )
        })?;
    if find_bytes(&bytes[start..finish], begin.as_bytes()).is_some()
        || find_bytes(&bytes[finish + end.len()..], end.as_bytes()).is_some()
    {
        return Err(RemoteTmuxError::new(
            DiagnosticKind::MalformedOutput,
            "remote output framing is invalid",
        ));
    }
    Ok(bytes[start..finish].to_vec())
}

fn find_bytes(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes
        .windows(needle.len())
        .position(|window| window == needle)
}

fn extract_framed_command_output(
    mut output: crate::CommandOutput,
    begin_marker: &str,
    end_marker: &str,
) -> Result<crate::CommandOutput, RemoteTmuxError> {
    if output.status != 0 {
        return Err(RemoteTmuxError::ssh_exit(
            Some(output.status),
            nonempty_diagnostic(&output.stderr, "SSH command transport failed"),
        ));
    }
    let stdout_framed = extract_framed_stdout(&output.stdout, begin_marker, end_marker);
    let stderr_framed = has_complete_frame(&output.stderr, begin_marker, end_marker);
    if stdout_framed.is_err() || !stderr_framed {
        let diagnostic = stderr_framed
            .then(|| extract_framed_payload(&output.stderr, begin_marker, end_marker).ok())
            .flatten()
            .unwrap_or_else(|| output.stderr.clone());
        return Err(RemoteTmuxError::new(
            DiagnosticKind::Transport,
            nonempty_diagnostic(
                &diagnostic,
                "remote command wrapper failed before starting the requested command",
            ),
        ));
    }
    let (stdout, command_status) = stdout_framed.expect("the framed status was checked above");
    let stderr = extract_framed_payload(&output.stderr, begin_marker, end_marker)?;
    output.status = command_status;
    output.stdout = stdout;
    output.stderr = stderr;
    Ok(output)
}

fn extract_framed_stdout(
    bytes: &[u8],
    begin_marker: &str,
    end_marker: &str,
) -> Result<(Vec<u8>, i32), RemoteTmuxError> {
    let begin = format!("{begin_marker}\n");
    let status_marker = framed_status_marker(end_marker);
    let start = find_bytes(bytes, begin.as_bytes()).ok_or_else(|| {
        RemoteTmuxError::new(DiagnosticKind::Transport, "remote stdout frame is missing")
    })? + begin.len();
    let status_offset = find_bytes(&bytes[start..], status_marker.as_bytes()).ok_or_else(|| {
        RemoteTmuxError::new(
            DiagnosticKind::Transport,
            "remote command status frame is missing",
        )
    })?;
    let status_start = start + status_offset + status_marker.len();
    let status_end = bytes[status_start..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map(|offset| status_start + offset)
        .ok_or_else(|| {
            RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "remote command status frame is incomplete",
            )
        })?;
    let status_text = std::str::from_utf8(&bytes[status_start..status_end]).map_err(|_| {
        RemoteTmuxError::new(
            DiagnosticKind::Transport,
            "remote command status is not UTF-8",
        )
    })?;
    let status = status_text.parse::<u8>().map_err(|_| {
        RemoteTmuxError::new(
            DiagnosticKind::Transport,
            "remote command status is invalid",
        )
    })?;
    let end = format!("{end_marker}\n");
    if !bytes[status_end + 1..].starts_with(end.as_bytes()) {
        return Err(RemoteTmuxError::new(
            DiagnosticKind::Transport,
            "remote stdout end frame is missing",
        ));
    }
    Ok((
        bytes[start..start + status_offset].to_vec(),
        i32::from(status),
    ))
}

fn has_complete_frame(bytes: &[u8], begin_marker: &str, end_marker: &str) -> bool {
    let begin = format!("{begin_marker}\n");
    let end = format!("{end_marker}\n");
    bytes
        .windows(begin.len())
        .position(|window| window == begin.as_bytes())
        .is_some_and(|start| {
            bytes[start + begin.len()..]
                .windows(end.len())
                .any(|window| window == end.as_bytes())
        })
}

fn command_failure(output: &crate::CommandOutput, fallback: &str) -> RemoteTmuxError {
    RemoteTmuxError::new(
        if output.status == 127 {
            DiagnosticKind::ExecutableNotFound
        } else {
            DiagnosticKind::UnsupportedEnvironment
        },
        nonempty_diagnostic(&output.stderr, fallback),
    )
}

fn scope_tmux_inventory(
    result: Result<Vec<DiscoveredSession>, RemoteTmuxError>,
) -> Result<(Vec<DiscoveredSession>, Option<HostError>), RemoteTmuxError> {
    match result {
        Ok(sessions) => Ok((sessions, None)),
        Err(error) => Ok((Vec::new(), Some(scope_backend_failure(error)?))),
    }
}

fn scope_backend_failure(error: RemoteTmuxError) -> Result<HostError, RemoteTmuxError> {
    if error.kind() == DiagnosticKind::Transport {
        Err(error)
    } else {
        Ok(HostError::new(error.kind(), error.to_string()))
    }
}

fn parse_tmux_probe(bytes: &[u8]) -> Result<String, RemoteTmuxError> {
    let output = std::str::from_utf8(bytes).map_err(|_| {
        RemoteTmuxError::new(
            DiagnosticKind::MalformedOutput,
            "remote tmux probe is not UTF-8",
        )
    })?;
    let paths = output
        .lines()
        .filter_map(|line| line.strip_prefix(TMUX_PATH_MARKER))
        .collect::<Vec<_>>();
    if paths.len() != 1 || !paths[0].starts_with('/') || paths[0].chars().any(char::is_control) {
        return Err(RemoteTmuxError::new(
            DiagnosticKind::MalformedOutput,
            "remote tmux probe returned an invalid executable path",
        ));
    }
    let version = output
        .lines()
        .find_map(|line| line.strip_prefix("tmux "))
        .and_then(|value| value.trim().split_once('.'))
        .and_then(|(major, remainder)| {
            let minor = remainder
                .split(|character: char| !character.is_ascii_digit())
                .next()?;
            Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?))
        })
        .ok_or_else(|| {
            RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "remote tmux probe returned an invalid version",
            )
        })?;
    if version < (3, 2) {
        return Err(RemoteTmuxError::new(
            DiagnosticKind::UnsupportedEnvironment,
            format!("remote tmux {}.{} is older than 3.2", version.0, version.1),
        ));
    }
    Ok(paths[0].to_owned())
}

fn parse_terminal_term(bytes: &[u8]) -> Result<AttachTerm, RemoteTmuxError> {
    match std::str::from_utf8(bytes).map(str::trim) {
        Ok("xterm-256color") => Ok(AttachTerm::Xterm256Color),
        Ok("xterm") => Ok(AttachTerm::Xterm),
        _ => Err(RemoteTmuxError::new(
            DiagnosticKind::MalformedOutput,
            "remote terminal capability probe returned an invalid terminal type",
        )),
    }
}

fn is_missing_tmux_server(diagnostic: &str) -> bool {
    diagnostic.contains("no server running on ")
        || diagnostic.contains("failed to connect to server: No such file or directory")
        || (diagnostic.contains("error connecting to ")
            && diagnostic.contains(" (No such file or directory)"))
}

#[cfg(test)]
fn parse_inventory(
    bytes: &[u8],
    begin_marker: &str,
    end_marker: &str,
) -> Result<Vec<DiscoveredSession>, RemoteTmuxError> {
    let payload = extract_framed_payload(bytes, begin_marker, end_marker)
        .map_err(|_| malformed_inventory())?;
    parse_inventory_payload(&payload)
}

fn parse_inventory_payload(bytes: &[u8]) -> Result<Vec<DiscoveredSession>, RemoteTmuxError> {
    let mut remaining = std::str::from_utf8(bytes).map_err(|_| {
        RemoteTmuxError::new(
            DiagnosticKind::MalformedOutput,
            "remote tmux inventory is not UTF-8",
        )
    })?;
    let mut sessions = Vec::new();
    while !remaining.is_empty() {
        let mut fields = Vec::with_capacity(4);
        for _ in 0..4 {
            fields.push(take_field(&mut remaining)?);
        }
        let name_length = take_field(&mut remaining)?.parse::<usize>().map_err(|_| {
            RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "remote tmux name length is invalid",
            )
        })?;
        let name = remaining
            .get(..name_length)
            .ok_or_else(malformed_inventory)?;
        remaining = remaining
            .get(name_length..)
            .and_then(|suffix| suffix.strip_prefix('\n'))
            .ok_or_else(malformed_inventory)?;
        let server_pid = fields[0]
            .parse::<u32>()
            .map_err(|_| malformed_inventory())?;
        let created = fields[2]
            .parse::<u64>()
            .map_err(|_| malformed_inventory())?;
        let attached = fields[3]
            .parse::<u32>()
            .map_err(|_| malformed_inventory())?;
        if server_pid == 0 || !valid_session_id(fields[1]) {
            return Err(malformed_inventory());
        }
        sessions.push(DiscoveredSession::new(
            name,
            SessionIdentity::new(server_pid, fields[1], created),
            attached,
        ));
    }
    Ok(sessions)
}

fn take_field<'a>(remaining: &mut &'a str) -> Result<&'a str, RemoteTmuxError> {
    let index = remaining.find('|').ok_or_else(malformed_inventory)?;
    let value = &remaining[..index];
    *remaining = &remaining[index + 1..];
    Ok(value)
}

fn valid_session_id(value: &str) -> bool {
    value.strip_prefix('$').is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn malformed_inventory() -> RemoteTmuxError {
    RemoteTmuxError::new(
        DiagnosticKind::MalformedOutput,
        "remote tmux inventory framing is invalid",
    )
}

fn tmux_identity_equals(field: &str, value: &str) -> String {
    format!("#{{==:#{{{field}}},{value}}}")
}

fn require_safe(subject: &str, value: &str) -> Result<(), RemoteTmuxError> {
    if value.is_empty() || value.chars().any(char::is_control) {
        Err(RemoteTmuxError::new(
            DiagnosticKind::MalformedOutput,
            format!("{subject} is empty or contains control characters"),
        ))
    } else {
        Ok(())
    }
}

fn require_absolute(subject: &str, value: &str) -> Result<(), RemoteTmuxError> {
    require_safe(subject, value)?;
    if value.starts_with('/') {
        Ok(())
    } else {
        Err(RemoteTmuxError::new(
            DiagnosticKind::MalformedOutput,
            format!("{subject} must be an absolute POSIX path"),
        ))
    }
}

fn nonempty_diagnostic(bytes: &[u8], fallback: &str) -> String {
    let message = String::from_utf8_lossy(bytes).trim().to_owned();
    if message.is_empty() {
        fallback.to_owned()
    } else {
        message
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteTmuxError {
    kind: DiagnosticKind,
    detail: String,
    retryable_transport: bool,
    session_refused: bool,
}

fn ssh_needs_review(message: &str) -> bool {
    let detail = message.to_ascii_lowercase();
    [
        "permission denied",
        "authentication failed",
        "no supported authentication methods",
        "too many authentication failures",
        "host key verification failed",
        "remote host identification has changed",
    ]
    .iter()
    .any(|message| detail.contains(message))
}

impl RemoteTmuxError {
    pub(crate) fn new(kind: DiagnosticKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
            retryable_transport: false,
            session_refused: false,
        }
    }

    pub(crate) fn ssh_exit(status: Option<i32>, detail: String) -> Self {
        let mut error = Self::transport(detail);
        if status == Some(255) {
            error.retryable_transport = !ssh_needs_review(&error.detail);
            error.session_refused = crate::mux_session_refused(&error.detail);
        }
        error
    }

    /// The SSH master refused to open another session channel.
    #[must_use]
    pub const fn session_refused(&self) -> bool {
        self.session_refused
    }

    #[cfg(windows)]
    fn local_executable(error: &std::io::Error) -> Self {
        Self::new(
            if error.kind() == std::io::ErrorKind::NotFound {
                DiagnosticKind::ExecutableNotFound
            } else {
                DiagnosticKind::Transport
            },
            error.to_string(),
        )
    }

    fn command_execution(error: &std::io::Error) -> Self {
        Self::new(
            if error.kind() == std::io::ErrorKind::TimedOut {
                DiagnosticKind::Timeout
            } else {
                DiagnosticKind::Transport
            },
            error.to_string(),
        )
    }

    pub(crate) fn ssh(error: &crate::SshError) -> Self {
        let mut failure = Self::new(error.kind(), error.to_string());
        // Some controller failures advertise retryability after user action. Background
        // recovery must not retry authentication or route/trust review on its own.
        let needs_review = matches!(
            error.code(),
            Some(
                "ssh_interaction_required"
                    | "ssh_prompt_rejected"
                    | "ssh_prompt_timed_out"
                    | "ssh_configuration_changed"
                    | "ssh_invalid_target"
                    | "ssh_route_unreviewable"
                    | "ssh_unsupported_version"
                    | "ssh_persistent_unsupported"
            )
        );
        failure.retryable_transport = !needs_review
            && !ssh_needs_review(&failure.detail)
            && (error.retryable()
                || error.code() == Some("ssh_acquisition_timed_out")
                || (error.code().is_none() && error.kind() == DiagnosticKind::Timeout));
        failure
    }

    /// A bounded connection attempt expired; a later transport retry is allowed.
    #[must_use]
    pub fn timeout(detail: impl Into<String>) -> Self {
        let mut error = Self::new(DiagnosticKind::Timeout, detail);
        error.retryable_transport = true;
        error
    }

    #[must_use]
    pub const fn retryable_transport(&self) -> bool {
        self.retryable_transport
    }

    /// Construct a host-scoped transport failure before SSH admission begins.
    #[must_use]
    pub fn transport(detail: impl Into<String>) -> Self {
        Self::new(DiagnosticKind::Transport, detail)
    }

    /// Preserve a WSL substrate failure while preparing a remote SSH host.
    #[must_use]
    pub fn from_host(error: &crate::HostError) -> Self {
        Self::new(error.kind(), error.to_string())
    }

    #[must_use]
    pub const fn kind(&self) -> DiagnosticKind {
        self.kind
    }
}

impl fmt::Display for RemoteTmuxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for RemoteTmuxError {}

/// Builds a `PATH` value with `executable`'s parent directory first so `kwt`'s
/// `ssh -G` probe resolves the exact same OpenSSH client binary that Ghosthub
/// invokes (for example, `System32\OpenSSH\ssh.exe` when a newer OpenSSH 10
/// installation appears earlier on the user's `PATH`).
fn path_with_executable_dir_first(
    executable: &Path,
    current_path: Option<&OsStr>,
) -> Option<OsString> {
    let dir = executable.parent().filter(|p| !p.as_os_str().is_empty())?;
    let mut entries = vec![dir.to_path_buf()];
    if let Some(existing) = current_path {
        for entry in std::env::split_paths(existing) {
            if entry.as_os_str().is_empty() {
                continue;
            }
            let same = if cfg!(windows) {
                entry
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&dir.to_string_lossy())
            } else {
                entry == dir
            };
            if !same {
                entries.push(entry);
            }
        }
    }
    std::env::join_paths(entries).ok()
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Instant;

    use super::*;

    #[test]
    fn connection_failures_separate_transport_retry_from_user_review() {
        #[derive(Clone)]
        struct Failure(&'static str, &'static str, bool);
        impl CommandRunner for Failure {
            fn run(
                &self,
                _program: &OsStr,
                args: &[OsString],
                _: &CancellationToken,
                _: Duration,
            ) -> std::io::Result<crate::CommandOutput> {
                let expected: Vec<OsString> = ["ssh", "resolve", "--json", "--", "studio.example"]
                    .into_iter()
                    .map(Into::into)
                    .collect();
                assert!(args.ends_with(&expected));
                Ok(crate::CommandOutput {
                    status: 1,
                    stdout: serde_json::to_vec(&serde_json::json!({
                        "error": {"code": self.0, "message": self.1, "retryable": self.2}
                    }))
                    .unwrap(),
                    stderr: Vec::new(),
                })
            }
        }
        for (code, message, retryable, expected) in [
            ("ssh_connection_failed", "Connection refused", true, true),
            ("ssh_connection_failed", "Connection refused", false, false),
            (
                "ssh_acquisition_timed_out",
                "Acquisition timed out",
                false,
                true,
            ),
            ("ssh_configuration_changed", "Route changed", true, false),
            ("ssh_prompt_timed_out", "Prompt expired", true, false),
            ("ssh_interaction_required", "Review needed", true, false),
            (
                "ssh_connection_failed",
                "Permission denied (publickey)",
                true,
                false,
            ),
            (
                "ssh_connection_failed",
                "Host key verification failed",
                true,
                false,
            ),
        ] {
            let config = RemoteTmuxConfig::new(
                "ssh:studio",
                "Studio",
                SshTarget::new("studio.example", None, None).unwrap(),
                "/usr/bin/tmux",
                None,
            )
            .unwrap();
            let controller =
                KwtSshExecutable::from_absolute(std::env::current_exe().unwrap()).unwrap();
            let host = RemoteTmuxHost::new(
                config,
                &controller,
                &SshExecutable::system().unwrap(),
                &std::env::temp_dir().join("ghosthub-ssh-fixture"),
                Failure(code, message, retryable),
            );
            let failure = host
                .connect(
                    &CancellationToken::new(),
                    |_| panic!("resolution failed"),
                    |_| {},
                )
                .expect_err("failed resolver reply");
            assert_eq!(failure.retryable_transport(), expected, "{code}: {message}");
        }
    }

    fn framed_stdout(payload: &[u8], status: u8) -> Vec<u8> {
        let mut framed = b"BEGIN\n".to_vec();
        framed.extend_from_slice(payload);
        framed.extend_from_slice(format!("END_STATUS_{status}\nEND\n").as_bytes());
        framed
    }

    pub(super) fn controller_lease(exits: bool) -> SshLease {
        let target = SshTarget::new("host-alias", None, None).expect("target");
        let route = crate::SshRouteSnapshot::parse(
            br#"{
              "logical_target":{"hostname":"host-alias","user":null,"port":null},
              "targets":[{
                "logical_target":{"hostname":"host-alias","user":null,"port":null},
                "effective_target":{"hostname":"host-alias","user":null,"port":null},
                "display_target":"host-alias","host_key_alias":null,
                "strict_host_key_checking":"ask",
                "projection":{"arguments":["-F","/dev/null"],"private_config":[]}
              }],
              "route_identity":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
              "projection_policy":"kwt.openssh.projection.v2",
              "observed_at":"2026-08-15T12:00:00Z"
            }"#,
            &target,
        )
        .expect("route");
        let complete = r#"{"operation_id":"op-1","sequence":1,"kind":"complete","result":{"lease_id":"lease-1","route_identity":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","generation":7,"mode":"multiplexed","arguments":["-S","control-path","-o","ProxyCommand=/usr/bin/false"]}}"#;
        #[cfg(windows)]
        let finish = if exits {
            "exit 23"
        } else {
            "$null = [Console]::ReadLine()"
        };
        #[cfg(windows)]
        let command = CommandPrefix::new(
            "powershell.exe",
            [
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!("[Console]::Out.WriteLine('{complete}'); {finish}; #"),
            ]
            .map(OsString::from)
            .to_vec(),
        );
        #[cfg(not(windows))]
        let finish = if exits { "exit 23" } else { "read -r reply" };
        #[cfg(not(windows))]
        let command = CommandPrefix::new(
            "/bin/sh",
            vec![
                "-c".into(),
                format!("printf '%s\\n' '{complete}'; {finish}").into(),
            ],
        );
        KwtSshLeaseClient::with_command(command)
            .acquire(
                &route,
                &CancellationToken::new(),
                |_| Err(crate::SshError::prompt_cancelled()),
                |_| {},
            )
            .expect("acquire fixture lease")
    }

    fn exited_lease() -> SshLease {
        let lease = controller_lease(true);
        // A loaded Windows runner can take several seconds to finish a
        // PowerShell process that has already written its reply.
        let deadline = Instant::now() + Duration::from_secs(30);
        while lease.ensure_live().is_ok() {
            assert!(
                Instant::now() < deadline,
                "the test controller did not exit"
            );
            thread::sleep(Duration::from_millis(10));
        }
        lease
    }

    #[test]
    fn remote_command_quotes_every_argument() {
        assert_eq!(
            posix_command(&["printf".to_owned(), "a b'c".to_owned()]),
            "'printf' 'a b'\\''c'"
        );
    }

    #[test]
    fn terminal_probe_accepts_only_verified_supported_terms() {
        assert_eq!(
            parse_terminal_term(b"xterm-256color\n").expect("preferred term"),
            AttachTerm::Xterm256Color
        );
        assert_eq!(
            parse_terminal_term(b"xterm\n").expect("fallback term"),
            AttachTerm::Xterm
        );
        assert!(parse_terminal_term(b"screen-256color\n").is_err());
        assert!(parse_terminal_term(b"xterm\nxterm-256color\n").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn terminal_probe_selects_the_verified_fallback() {
        use std::os::unix::fs::PermissionsExt;

        let directory = std::env::temp_dir().join(format!(
            "ghosthub-terminfo-probe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time")
                .as_nanos()
        ));
        std::fs::create_dir(&directory).expect("create probe fixture");
        let infocmp = directory.join("infocmp");
        std::fs::write(&infocmp, "#!/bin/sh\n[ \"$1\" = xterm ]\n").expect("write probe fixture");
        let mut permissions = std::fs::metadata(&infocmp)
            .expect("probe fixture metadata")
            .permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&infocmp, permissions).expect("make probe fixture executable");
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", TERMINFO_PROBE_SCRIPT])
            .env_clear()
            .env("PATH", &directory)
            .output()
            .expect("run terminal capability probe");
        std::fs::remove_dir_all(&directory).expect("remove probe fixture");
        assert!(output.status.success());
        assert_eq!(
            parse_terminal_term(&output.stdout).expect("verified fallback"),
            AttachTerm::Xterm
        );
    }

    #[test]
    fn tmux_environment_options_precede_assignments() {
        let config = RemoteTmuxConfig::new(
            "ssh:test",
            "Test",
            SshTarget::new("example.test", None, None).expect("target"),
            "/usr/bin/tmux",
            Some("/tmp/ghosthub-tmux".to_owned()),
        )
        .expect("config");

        assert_eq!(
            tmux_command(
                &config,
                "/usr/bin/tmux",
                RemoteCommandLocale::StableOutput,
                ["list-sessions"],
            ),
            [
                "/usr/bin/env",
                "-u",
                "TMUX",
                "-u",
                "TMUX_PANE",
                "-u",
                "TMUX_TMPDIR",
                "LC_ALL=C",
                "TERM=xterm-256color",
                "TMUX_TMPDIR=/tmp/ghosthub-tmux",
                "/usr/bin/tmux",
                "list-sessions",
            ]
            .map(str::to_owned)
        );
    }

    #[test]
    fn remote_interactive_commands_scrub_backend_state_and_preserve_login_locale() {
        assert_eq!(
            multiplexer_command(
                &["HERDR_SESSION", "HERDR_SOCKET_PATH"],
                RemoteCommandLocale::Login,
                Some("xterm-256color"),
                "/usr/bin/herdr",
                ["session", "attach", "review"],
            ),
            [
                "/usr/bin/env",
                "-u",
                "HERDR_SESSION",
                "-u",
                "HERDR_SOCKET_PATH",
                "TERM=xterm-256color",
                "/usr/bin/herdr",
                "session",
                "attach",
                "review",
            ]
            .map(str::to_owned)
        );
    }

    #[test]
    fn remote_inventory_commands_use_a_stable_locale() {
        let command = zellij_inventory_command("/usr/bin/zellij");

        assert!(command.iter().any(|argument| argument == "LC_ALL=C"));
        assert!(!command.iter().any(|argument| argument.starts_with("TERM=")));
    }

    #[test]
    fn remote_herdr_launch_uses_exact_nondefault_target_and_scrubbed_environment() {
        let name = session::HerdrSessionName::parse("review").expect("name");
        let command = herdr_launch_command(
            "/usr/local/bin/herdr",
            &HerdrLaunchTarget::created(name),
            false,
            "xterm",
        );

        assert_eq!(command[0], "/usr/bin/env");
        assert!(
            command
                .windows(2)
                .any(|pair| pair == ["-u", "HERDR_SESSION"])
        );
        assert!(!command.iter().any(|value| value.starts_with("LC_ALL=")));
        assert!(command.iter().any(|value| value == "TERM=xterm"));
        assert_eq!(
            &command[command.len() - 3..],
            ["/usr/local/bin/herdr", "--session", "review"]
        );
    }

    #[test]
    fn remote_herdr_default_launch_does_not_invent_a_session_selector() {
        let record = HerdrSessionRecord::new(
            "default",
            true,
            session::HerdrSessionState::Stopped,
            "/home/test/.local/share/herdr/default",
            "/tmp/herdr.sock",
        );
        let command = herdr_launch_command(
            "/usr/local/bin/herdr",
            &HerdrLaunchTarget::discovered(&record),
            true,
            "xterm",
        );

        assert_eq!(
            command.last().map(String::as_str),
            Some("/usr/local/bin/herdr")
        );
        assert!(!command.iter().any(|value| value == "--session"));
    }

    #[cfg(unix)]
    #[test]
    fn remote_zellij_attach_delivers_the_exact_positional_name() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("gh-zellij-argv-{}-{nonce}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let executable = root.join("zellij");
        std::fs::write(&executable, "#!/bin/sh\nprintf '%s\\0' \"$@\"\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let command = zellij_attach_command(
            executable.to_str().unwrap(),
            &ZellijSessionRecord::discovered("review 'one'"),
            "xterm",
        )
        .unwrap();
        // Execute the command delivered to SSH's remote shell against an argv recorder.
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &account_login_shell_command(&posix_command(&command))])
            .env_clear()
            .env("HOME", &root)
            .env("SHELL", "/bin/sh")
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&root)
            .output()
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"attach\0review 'one'\0");
        for name in ["--review", "help", "options"] {
            let error = zellij_attach_command(
                "/usr/bin/zellij",
                &ZellijSessionRecord::discovered(name),
                "xterm",
            )
            .expect_err("unrepresentable attach name");
            assert_eq!(error.kind(), DiagnosticKind::UnsupportedEnvironment);
        }
    }

    #[test]
    fn remote_zellij_creation_uses_one_exact_session_argument() {
        let name = ZellijSessionName::parse("review").expect("name");
        let command = zellij_launch_command("/usr/bin/zellij", &name, "xterm");

        assert_eq!(command[0], "/usr/bin/env");
        assert!(command.windows(2).any(|pair| pair == ["-u", "ZELLIJ"]));
        assert!(!command.iter().any(|value| value.starts_with("LC_ALL=")));
        assert!(command.iter().any(|value| value == "TERM=xterm"));
        assert_eq!(
            &command[command.len() - 2..],
            ["/usr/bin/zellij", "--session=review"]
        );
    }

    #[test]
    fn remote_zellij_inventory_keeps_status_metadata_for_active_filtering() {
        let command = zellij_inventory_command("/usr/bin/zellij");

        assert_eq!(
            &command[command.len() - 3..],
            ["/usr/bin/zellij", "list-sessions", "--no-formatting"]
        );
        assert!(!command.iter().any(|argument| argument == "--short"));
        let sessions = zellij::parse_inventory(
            0,
            b"work [Created 2m ago]\nold [Created 3h ago] (EXITED - attach to resurrect)\n",
            b"",
        )
        .expect("metadata-rich remote inventory");
        assert_eq!(
            sessions
                .iter()
                .map(ZellijSessionRecord::name)
                .collect::<Vec<_>>(),
            ["work"]
        );
    }

    #[test]
    fn optional_inventory_framing_ignores_login_shell_noise() {
        assert_eq!(
            extract_framed_payload(
                b"startup banner\nBEGIN\n{\"sessions\":[]}\nEND\nlogout noise\n",
                "BEGIN",
                "END",
            )
            .expect("framed payload"),
            b"{\"sessions\":[]}\n"
        );
        assert!(extract_framed_payload(b"BEGIN\npayload\n", "BEGIN", "END").is_err());
    }

    #[test]
    fn framing_ignores_non_utf8_login_shell_noise() {
        let output = extract_framed_command_output(
            crate::CommandOutput {
                status: 0,
                stdout: [
                    b"\xffstartup\n".as_slice(),
                    framed_stdout(b"backend output\n", 0).as_slice(),
                    b"\xfelogout\n".as_slice(),
                ]
                .concat(),
                stderr: b"\x80warning\nBEGIN\nEND\n\x81logout\n".to_vec(),
            },
            "BEGIN",
            "END",
        )
        .expect("only framed payload bytes belong to the backend command");

        assert_eq!(output.stdout, b"backend output\n");
        assert!(output.stderr.is_empty());
    }

    #[test]
    fn framed_transport_failure_is_not_misclassified_as_malformed_output() {
        let error = extract_framed_command_output(
            crate::CommandOutput {
                status: 255,
                stdout: Vec::new(),
                stderr: b"connection closed".to_vec(),
            },
            "BEGIN",
            "END",
        )
        .expect_err("SSH status bypasses payload framing");

        assert_eq!(error.kind(), DiagnosticKind::Transport);
        assert_eq!(error.to_string(), "connection closed");
        assert!(error.retryable_transport());
        let auth = extract_framed_command_output(
            crate::CommandOutput {
                status: 255,
                stdout: Vec::new(),
                stderr: b"Permission denied (publickey)".to_vec(),
            },
            "BEGIN",
            "END",
        )
        .unwrap_err();
        assert!(!auth.retryable_transport());
    }

    #[test]
    fn local_ssh_failure_overrides_complete_remote_frames() {
        let error = extract_framed_command_output(
            crate::CommandOutput {
                status: 255,
                stdout: framed_stdout(b"backend output\n", 0),
                stderr: b"BEGIN\nremote stderr\nEND\nconnection closed\n".to_vec(),
            },
            "BEGIN",
            "END",
        )
        .expect_err("the local SSH status owns transport success");

        assert_eq!(error.kind(), DiagnosticKind::Transport);
    }

    #[test]
    fn command_wrapper_failure_is_host_transport_even_when_status_looks_optional() {
        let error = extract_framed_command_output(
            crate::CommandOutput {
                status: 127,
                stdout: Vec::new(),
                stderr: b"wsl runtime guard did not start SSH".to_vec(),
            },
            "BEGIN",
            "END",
        )
        .expect_err("missing framing proves the backend command never started");

        assert_eq!(error.kind(), DiagnosticKind::Transport);
        assert_eq!(error.to_string(), "wsl runtime guard did not start SSH");
    }

    #[test]
    fn successful_unframed_shell_exit_is_a_transport_failure() {
        for (stdout, stderr) in [
            (Vec::new(), b"login shell exited early".to_vec()),
            (b"BEGIN\nbackend output\nEND\n".to_vec(), Vec::new()),
        ] {
            let error = extract_framed_command_output(
                crate::CommandOutput {
                    status: 0,
                    stdout,
                    stderr,
                },
                "BEGIN",
                "END",
            )
            .expect_err("both streams must prove the wrapper ran");

            assert_eq!(error.kind(), DiagnosticKind::Transport);
        }
    }

    #[test]
    fn framed_missing_backend_remains_backend_scoped() {
        let output = extract_framed_command_output(
            crate::CommandOutput {
                status: 0,
                stdout: [
                    b"noise\n".as_slice(),
                    framed_stdout(b"GHOSTHUB_ZELLIJ_UNAVAILABLE\n", 127).as_slice(),
                ]
                .concat(),
                stderr: b"login warning\nBEGIN\nbackend missing\nEND\nlogout noise\n".to_vec(),
            },
            "BEGIN",
            "END",
        )
        .expect("the remote command started and reported backend absence");

        assert_eq!(output.status, 127);
        assert_eq!(output.stdout, b"GHOSTHUB_ZELLIJ_UNAVAILABLE\n");
        assert_eq!(output.stderr, b"backend missing\n");
        assert_eq!(
            command_failure(&output, "missing backend").kind(),
            DiagnosticKind::ExecutableNotFound
        );
    }

    #[test]
    fn local_ssh_launch_failure_is_transport_not_backend_absence() {
        let error = RemoteTmuxError::command_execution(&std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "local SSH executable could not be launched",
        ));

        assert_eq!(error.kind(), DiagnosticKind::Transport);
        assert!(scope_backend_failure(error).is_err());
    }

    #[test]
    fn post_launch_timeout_remains_scoped_to_the_backend() {
        let backend_timeout = RemoteTmuxError::command_execution(&std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "remote backend command timed out",
        ));
        let diagnostic =
            scope_backend_failure(backend_timeout).expect("timeout remains backend-scoped");
        assert_eq!(diagnostic.kind(), DiagnosticKind::Timeout);

        let tmux_timeout = RemoteTmuxError::command_execution(&std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "remote tmux command timed out",
        ));
        let (sessions, diagnostic) =
            scope_tmux_inventory(Err(tmux_timeout)).expect("timeout remains tmux-scoped");
        assert!(sessions.is_empty());
        assert_eq!(
            diagnostic.expect("tmux timeout diagnostic").kind(),
            DiagnosticKind::Timeout
        );
    }

    #[test]
    fn framed_zellij_stderr_ignores_login_shell_noise() {
        let output = extract_framed_command_output(
            crate::CommandOutput {
                status: 0,
                stdout: [
                    b"profile output\n".as_slice(),
                    framed_stdout(b"", 1).as_slice(),
                ]
                .concat(),
                stderr:
                    b"startup warning\nBEGIN\nNo active zellij sessions found.\nEND\nlogout noise\n"
                        .to_vec(),
            },
            "BEGIN",
            "END",
        )
        .expect("both command streams are framed");

        assert_eq!(
            zellij::parse_inventory(output.status, &output.stdout, &output.stderr)
                .expect("empty Zellij inventory"),
            Vec::<ZellijSessionRecord>::new()
        );
    }

    #[cfg(unix)]
    #[test]
    fn framed_shell_emits_both_markers_after_probe_exits_127() {
        let command = framed_remote_shell_command(
            "printf 'backend missing\\n' >&2; exit 127",
            "BEGIN",
            "END",
        );
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &command])
            .output()
            .expect("run framed shell boundary");
        assert!(
            output.status.success(),
            "the wrapper owns transport success"
        );
        let output = extract_framed_command_output(
            crate::CommandOutput {
                status: output.status.code().expect("shell exit status"),
                stdout: output.stdout,
                stderr: output.stderr,
            },
            "BEGIN",
            "END",
        )
        .expect("subshell exit preserves the parent framing shell");

        assert_eq!(output.status, 127);
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr, b"backend missing\n");
    }

    #[test]
    fn wsl_runtime_guard_status_is_transport() {
        let error = extract_framed_command_output(
            crate::CommandOutput {
                status: 125,
                stdout: Vec::new(),
                stderr: b"WSL runtime changed".to_vec(),
            },
            "BEGIN",
            "END",
        )
        .expect_err("an unframed wrapper failure is transport-level");

        assert_eq!(error.kind(), DiagnosticKind::Transport);
    }

    #[test]
    fn framed_backend_statuses_do_not_invalidate_the_transport() {
        for status in [125, 255] {
            let output = extract_framed_command_output(
                crate::CommandOutput {
                    status: 0,
                    stdout: framed_stdout(b"backend output\n", status),
                    stderr: b"BEGIN\nbackend failure\nEND\n".to_vec(),
                },
                "BEGIN",
                "END",
            )
            .expect("valid framing proves the backend command ran");

            assert_eq!(
                command_failure(&output, "backend failed").kind(),
                DiagnosticKind::UnsupportedEnvironment
            );
        }
    }

    #[test]
    fn optional_backend_failures_scope_only_non_transport_diagnostics() {
        let diagnostic = scope_backend_failure(RemoteTmuxError::new(
            DiagnosticKind::ExecutableNotFound,
            "Zellij is missing",
        ))
        .expect("backend absence remains scoped");
        assert_eq!(diagnostic.kind(), DiagnosticKind::ExecutableNotFound);

        let error = scope_backend_failure(RemoteTmuxError::new(
            DiagnosticKind::Transport,
            "SSH connection failed",
        ))
        .expect_err("transport failure invalidates the host");
        assert_eq!(error.kind(), DiagnosticKind::Transport);
    }

    #[test]
    fn missing_tmux_is_backend_scoped_but_transport_failure_is_not() {
        let (sessions, diagnostic) = scope_tmux_inventory(Err(RemoteTmuxError::new(
            DiagnosticKind::ExecutableNotFound,
            "tmux is unavailable on the remote host",
        )))
        .expect("missing optional tmux remains host-usable");
        assert!(sessions.is_empty());
        assert_eq!(
            diagnostic.expect("tmux diagnostic").kind(),
            DiagnosticKind::ExecutableNotFound
        );

        assert_eq!(
            scope_tmux_inventory(Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "SSH connection failed",
            )))
            .expect_err("transport failure invalidates the host")
            .kind(),
            DiagnosticKind::Transport
        );
    }

    #[test]
    fn leased_ssh_arguments_keep_destination_separate_from_remote_command() {
        let arguments = complete_ssh_arguments(
            &["-S".to_owned(), "/tmp/control".to_owned()],
            "host-alias",
            false,
            "'printf' 'a b'",
        );

        assert_eq!(
            arguments,
            [
                "-S",
                "/tmp/control",
                "-T",
                "--",
                "host-alias",
                "'printf' 'a b'",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn kwt_lease_fixture_produces_one_destination_before_the_remote_command() {
        let lease_arguments = serde_json::from_str::<serde_json::Value>(
            r#"{"arguments":["-F","/dev/null","-o","BatchMode=yes","-S","/tmp/control","-o","ProxyCommand=/usr/bin/false"]}"#,
        )
        .expect("KWT lease fixture");
        let lease_arguments = lease_arguments["arguments"]
            .as_array()
            .expect("arguments")
            .iter()
            .map(|value| value.as_str().expect("argument").to_owned())
            .collect::<Vec<_>>();

        let arguments = complete_ssh_arguments(
            &lease_arguments,
            "host-alias",
            false,
            "'tmux' 'list-sessions'",
        );

        assert_eq!(
            arguments,
            [
                "-F",
                "/dev/null",
                "-o",
                "BatchMode=yes",
                "-S",
                "/tmp/control",
                "-o",
                "ProxyCommand=/usr/bin/false",
                "-T",
                "--",
                "host-alias",
                "'tmux' 'list-sessions'",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn masterless_lease_arguments_place_destination_before_the_remote_command() {
        let lease_arguments = [
            "-F",
            "NUL",
            "-o",
            "HostName=192.0.2.10",
            "-o",
            "User=deploy",
            "-p",
            "2222",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPersist=no",
            "-S",
            "none",
            "-o",
            "BatchMode=yes",
        ]
        .map(str::to_owned);

        let arguments = complete_ssh_arguments(
            &lease_arguments,
            "host-alias",
            true,
            "'tmux' 'attach-session'",
        );

        assert_eq!(
            arguments,
            [
                "-F",
                "NUL",
                "-o",
                "HostName=192.0.2.10",
                "-o",
                "User=deploy",
                "-p",
                "2222",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPersist=no",
                "-S",
                "none",
                "-o",
                "BatchMode=yes",
                "-tt",
                "--",
                "host-alias",
                "'tmux' 'attach-session'",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn interactive_ssh_arguments_force_remote_tty_allocation() {
        let arguments = complete_ssh_arguments(
            &["-S".to_owned(), "/tmp/control".to_owned()],
            "host-alias",
            true,
            "'tmux' 'attach-session'",
        );

        assert_eq!(
            arguments,
            [
                "-S",
                "/tmp/control",
                "-tt",
                "--",
                "host-alias",
                "'tmux' 'attach-session'",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn exited_lease_cannot_authorize_a_new_attachment() {
        let config = RemoteTmuxConfig::new(
            "ssh:test",
            "Test",
            SshTarget::new("host-alias", None, None).expect("target"),
            "/usr/bin/tmux",
            None,
        )
        .expect("config");
        let host = RemoteTmuxHost::with_commands(
            config,
            CommandPrefix::native("controller"),
            CommandPrefix::native("ssh"),
            crate::StdCommandRunner,
        );
        let session = DiscoveredSession::new("work", SessionIdentity::new(42, "$1", 100), 0);
        let snapshot = RemoteTmuxSnapshot {
            endpoint: "host-alias".to_owned(),
            route_identity: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .to_owned(),
            lease_generation: 7,
            inventory_generation: 0,
            tmux_binary: Some("/usr/bin/tmux".to_owned()),
            tmux_diagnostic: None,
            sessions: vec![session.clone()],
            kwt_sessions: Vec::new(),
            kwt_tmux_diagnostic: None,
            herdr: HerdrInventory::Unavailable,
            herdr_core: HerdrCoreInventory::Unavailable,
            zellij: ZellijInventory::Unavailable,
            lease: exited_lease(),
        };

        let error = host
            .attach_plan(
                &snapshot,
                RemoteTmuxServer::Default,
                &session,
                "xterm-256color",
            )
            .expect_err("exited controller cannot issue stale SSH arguments");

        assert_eq!(error.kind(), DiagnosticKind::Transport);
    }

    #[test]
    fn inventory_refresh_advances_snapshot_authority() {
        let snapshot = RemoteTmuxSnapshot {
            endpoint: "host-alias".to_owned(),
            route_identity: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .to_owned(),
            lease_generation: 7,
            inventory_generation: 11,
            tmux_binary: Some("/usr/bin/tmux".to_owned()),
            tmux_diagnostic: None,
            sessions: Vec::new(),
            kwt_sessions: Vec::new(),
            kwt_tmux_diagnostic: None,
            herdr: HerdrInventory::Unavailable,
            herdr_core: HerdrCoreInventory::Unavailable,
            zellij: ZellijInventory::Unavailable,
            lease: exited_lease(),
        };
        let refreshed = snapshot.with_inventory(RemoteSessionInventory {
            tmux_binary: Some("/usr/bin/tmux".to_owned()),
            tmux_diagnostic: None,
            sessions: Vec::new(),
            kwt_sessions: Vec::new(),
            kwt_tmux_diagnostic: None,
            herdr: HerdrInventory::Unavailable,
            herdr_core: HerdrCoreInventory::Unavailable,
            zellij: ZellijInventory::Unavailable,
        });

        assert_eq!(snapshot.inventory_generation(), 11);
        assert_eq!(refreshed.inventory_generation(), 12);
        assert_eq!(refreshed.lease_generation(), snapshot.lease_generation());
    }

    #[test]
    fn account_login_shell_preserves_the_fixed_remote_command() {
        let command = account_login_shell_command("'printf' 'a b'");

        assert!(command.starts_with("exec /bin/sh -c "));
        assert!(command.contains("SHELL:-/bin/sh"));
        assert!(command.contains("-lc"));
        assert!(command.contains("printf"));
    }

    #[test]
    fn system_tmux_probe_honors_the_explicit_path() {
        let probe = tmux_probe_command("/usr/bin/tmux");

        assert!(!probe.contains("command -v tmux"));
        assert!(probe.contains("ghosthub_tmux_path='/usr/bin/tmux'"));
        assert!(probe.contains(TMUX_PATH_MARKER));
    }

    #[test]
    fn automatic_tmux_probe_uses_the_remote_login_path() {
        let probe = tmux_probe_command("");

        assert!(probe.contains("command -v tmux"));
        assert!(probe.contains("test -x \"$ghosthub_tmux_path\""));
        assert!(probe.contains(TMUX_PATH_MARKER));
    }

    #[test]
    fn configured_tmux_probe_keeps_the_explicit_path() {
        let probe = tmux_probe_command("/custom/bin/tmux");

        assert!(!probe.contains("command -v tmux"));
        assert!(probe.contains("ghosthub_tmux_path='/custom/bin/tmux'"));
    }

    #[test]
    fn tmux_probe_accepts_homebrew_tmux_after_login_shell_noise() {
        let path = parse_tmux_probe(
            b"login banner\nGHOSTHUB_TMUX_PATH=/opt/homebrew/bin/tmux\ntmux 3.5a\n",
        )
        .expect("probe");

        assert_eq!(path, "/opt/homebrew/bin/tmux");
    }

    #[test]
    fn tmux_probe_rejects_an_old_version() {
        let error = parse_tmux_probe(b"GHOSTHUB_TMUX_PATH=/usr/bin/tmux\ntmux 3.1c\n")
            .expect_err("old tmux");

        assert_eq!(error.kind(), DiagnosticKind::UnsupportedEnvironment);
    }

    #[test]
    fn missing_executable_is_not_an_empty_tmux_server() {
        assert!(!is_missing_tmux_server(
            "env: /usr/bin/tmux: No such file or directory"
        ));
        assert!(is_missing_tmux_server(
            "no server running on /private/tmp/tmux-501/default"
        ));
        assert!(is_missing_tmux_server(
            "error connecting to /private/tmp/tmux-501/default (No such file or directory)"
        ));
    }

    #[test]
    fn inventory_preserves_control_characters_in_names() {
        let sessions = parse_inventory(
            b"login banner\nBEGIN\n42|$1|100|0|6|a|\tb\nc\nEND\nshell footer\n",
            "BEGIN",
            "END",
        )
        .expect("inventory");
        assert_eq!(sessions[0].name(), "a|\tb\nc");
        assert_eq!(sessions[0].identity(), &SessionIdentity::new(42, "$1", 100));
    }

    #[test]
    fn inventory_ignores_login_shell_output_outside_validated_markers() {
        let sessions = parse_inventory(
            b"welcome\nBEGIN\n42|$1|100|0|4|work\nEND\nlogout noise\n",
            "BEGIN",
            "END",
        )
        .expect("inventory");

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].name(), "work");
    }

    #[test]
    fn inventory_requires_both_payload_markers() {
        let error = parse_inventory(b"42|$1|100|0|4|work\n", "BEGIN", "END")
            .expect_err("unframed inventory");

        assert_eq!(error.kind(), DiagnosticKind::MalformedOutput);
    }

    #[test]
    fn config_requires_absolute_remote_paths() {
        let error = RemoteTmuxConfig::new(
            "ssh:test",
            "Test",
            SshTarget::new("example.test", None, None).expect("target"),
            "tmux",
            None,
        )
        .expect_err("relative path");
        assert_eq!(error.kind(), DiagnosticKind::MalformedOutput);
    }

    #[test]
    fn native_remote_host_invokes_controller_directly_with_isolated_kwt_home() {
        struct RecordedCall {
            program: OsString,
            args: Vec<OsString>,
            environment: Vec<(OsString, OsString)>,
        }

        #[derive(Clone, Default)]
        struct CapturingRunner {
            calls: std::sync::Arc<std::sync::Mutex<Vec<RecordedCall>>>,
        }

        impl CommandRunner for CapturingRunner {
            fn run(
                &self,
                program: &OsStr,
                args: &[OsString],
                cancellation: &CancellationToken,
                timeout: Duration,
            ) -> std::io::Result<crate::CommandOutput> {
                self.run_with_env(program, args, &[], cancellation, timeout)
            }

            fn run_with_env(
                &self,
                program: &OsStr,
                args: &[OsString],
                environment: &[(OsString, OsString)],
                _cancellation: &CancellationToken,
                _timeout: Duration,
            ) -> std::io::Result<crate::CommandOutput> {
                self.calls.lock().expect("record call").push(RecordedCall {
                    program: program.to_owned(),
                    args: args.to_vec(),
                    environment: environment.to_vec(),
                });
                let stdout = concat!(
                    r#"{"logical_target":{"hostname":"studio.example","user":null,"port":null},"#,
                    r#""targets":[{"logical_target":{"hostname":"studio.example","user":null,"port":null},"#,
                    r#""effective_target":{"hostname":"studio.example","user":null,"port":null},"#,
                    r#""display_target":"studio.example","host_key_alias":null,"#,
                    r#""strict_host_key_checking":"ask","projection":{"arguments":["-F","/dev/null"],"private_config":[]}}],"#,
                    r#""route_identity":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","#,
                    r#""projection_policy":"kwt.openssh.projection.v2","observed_at":"2026-08-15T12:00:00Z"}"#,
                )
                .as_bytes()
                .to_vec();
                Ok(crate::CommandOutput {
                    status: 0,
                    stdout,
                    stderr: Vec::new(),
                })
            }
        }

        let config = RemoteTmuxConfig::new(
            "ssh:studio",
            "Studio",
            SshTarget::new("studio.example", None, None).expect("target"),
            "/usr/bin/tmux",
            None,
        )
        .expect("config");
        let controller_dir = std::env::temp_dir().join("ghosthub-synthetic-controller-dir");
        let controller =
            KwtSshExecutable::from_absolute(controller_dir.join("kwt")).expect("controller");
        let ssh = SshExecutable::from_absolute(std::env::current_exe().expect("test executable"))
            .expect("ssh");
        let expected_ssh_dir = Path::new(ssh.as_os_str())
            .parent()
            .expect("ssh executable has parent directory");
        assert_ne!(
            controller_dir.as_path(),
            expected_ssh_dir,
            "controller and ssh fixtures must live in distinct directories"
        );
        let kwt_home = std::env::temp_dir().join("ghosthub-native-kwt-home");
        let runner = CapturingRunner::default();
        let host = RemoteTmuxHost::new(config, &controller, &ssh, &kwt_home, runner.clone());

        let route = host
            .resolve_route(&CancellationToken::new())
            .expect("resolve route directly");

        assert_eq!(route.logical_target().hostname(), "studio.example");
        let calls = runner.calls.lock().expect("recorded calls");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, controller.as_os_str());
        assert_eq!(
            calls[0].args,
            ["ssh", "resolve", "--json", "--", "studio.example"].map(OsString::from)
        );
        assert!(
            calls[0]
                .environment
                .iter()
                .any(|(key, value)| key == "KWT_HOME" && value == kwt_home.as_os_str())
        );
        let path_value = calls[0]
            .environment
            .iter()
            .find_map(|(key, value)| (key == "PATH").then_some(value))
            .expect("PATH must prepend ssh parent dir for kwt");
        assert_eq!(
            std::env::split_paths(path_value).next().as_deref(),
            Some(expected_ssh_dir)
        );
    }

    #[test]
    fn path_with_executable_dir_first_places_ssh_dir_ahead_of_competing_openssh() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let ssh_exe = if cfg!(windows) {
            Path::new(r"C:\Windows\System32\OpenSSH\ssh.exe")
        } else {
            Path::new("/usr/bin/ssh")
        };
        let competing = if cfg!(windows) {
            r"C:\Program Files\OpenSSH"
        } else {
            "/opt/openssh-10/bin"
        };
        let system_dir = ssh_exe.parent().expect("parent dir");
        let existing = OsString::from(format!("{competing}{sep}{}", system_dir.display()));
        let updated =
            path_with_executable_dir_first(ssh_exe, Some(&existing)).expect("updated PATH");
        let entries: Vec<std::path::PathBuf> = std::env::split_paths(&updated).collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], system_dir);
        assert_eq!(entries[1], Path::new(competing));
    }

    #[derive(Clone)]
    struct ImageUploadRunner {
        recorded_input: Arc<std::sync::Mutex<Option<Vec<u8>>>>,
        recorded_timeout: Arc<std::sync::Mutex<Option<Duration>>>,
        recorded_args: Arc<std::sync::Mutex<Option<Vec<OsString>>>>,
        response_path: Arc<std::sync::Mutex<String>>,
        inner_status: Arc<std::sync::Mutex<i32>>,
        inner_stderr: Arc<std::sync::Mutex<String>>,
    }

    impl Default for ImageUploadRunner {
        fn default() -> Self {
            Self {
                recorded_input: Arc::new(std::sync::Mutex::new(None)),
                recorded_timeout: Arc::new(std::sync::Mutex::new(None)),
                recorded_args: Arc::new(std::sync::Mutex::new(None)),
                response_path: Arc::new(std::sync::Mutex::new(
                    "/home/dev/.ghosthub/paste-images/paste-remote.png".to_owned(),
                )),
                inner_status: Arc::new(std::sync::Mutex::new(0)),
                inner_stderr: Arc::new(std::sync::Mutex::new(String::new())),
            }
        }
    }

    impl CommandRunner for ImageUploadRunner {
        fn run(
            &self,
            _program: &OsStr,
            _args: &[OsString],
            _cancellation: &CancellationToken,
            _timeout: Duration,
        ) -> std::io::Result<crate::CommandOutput> {
            Err(std::io::Error::other("unexpected non-input run"))
        }

        fn run_with_input(
            &self,
            _program: &OsStr,
            args: &[OsString],
            input: &[u8],
            _cancellation: &CancellationToken,
            timeout: Duration,
        ) -> std::io::Result<crate::CommandOutput> {
            *self.recorded_input.lock().expect("input") = Some(input.to_vec());
            *self.recorded_timeout.lock().expect("timeout") = Some(timeout);
            *self.recorded_args.lock().expect("args") = Some(args.to_vec());
            let command = args
                .last()
                .expect("remote command")
                .to_string_lossy()
                .into_owned();
            let begin_start = command
                .find("GHOSTHUB_IMAGE_PASTE_BEGIN_")
                .expect("begin marker");
            let begin = command[begin_start..]
                .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                .next()
                .expect("begin token");
            let end_start = command
                .find("GHOSTHUB_IMAGE_PASTE_END_")
                .expect("end marker");
            let end_raw = command[end_start..]
                .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                .next()
                .expect("end token");
            let end = end_raw.strip_suffix("_STATUS_").unwrap_or(end_raw);
            let status = *self.inner_status.lock().expect("status");
            let path = self.response_path.lock().expect("path").clone();
            let stderr_body = self.inner_stderr.lock().expect("stderr").clone();
            let status_marker = framed_status_marker(end);
            let stdout = format!(
                "login banner\n{begin}\nGHOSTHUB_IMAGE_PASTE\t{path}\n{status_marker}{status}\n{end}\n"
            );
            let stderr = format!("{begin}\n{stderr_body}\n{end}\n");
            Ok(crate::CommandOutput {
                status: 0,
                stdout: stdout.into_bytes(),
                stderr: stderr.into_bytes(),
            })
        }
    }

    #[test]
    fn stage_pasted_image_uploads_over_frozen_lease_and_validates_framed_path() {
        let runner = ImageUploadRunner::default();
        let config = RemoteTmuxConfig::new(
            "ssh:builder",
            "Builder",
            SshTarget::new("builder.example.test", Some("dev".to_owned()), Some(2222))
                .expect("target"),
            "/usr/bin/tmux",
            None,
        )
        .expect("config");
        let host = RemoteTmuxHost::with_commands(
            config,
            CommandPrefix::native("kwt"),
            CommandPrefix::native("ssh"),
            runner.clone(),
        );
        let live_lease = controller_lease(false);
        let payload = b"\x89PNG\r\n\x1a\nremote-png";

        let path = host
            .stage_pasted_image_named(
                &live_lease,
                "paste-remote.png",
                None,
                payload,
                &CancellationToken::new(),
            )
            .expect("upload remote image");

        assert_eq!(path, "/home/dev/.ghosthub/paste-images/paste-remote.png");
        assert_eq!(
            runner.recorded_input.lock().expect("input").as_deref(),
            Some(payload.as_slice())
        );
        assert_eq!(
            *runner.recorded_timeout.lock().expect("timeout"),
            Some(crate::image_paste::upload_timeout(payload.len()))
        );
        let args = runner.recorded_args.lock().expect("args").clone().unwrap();
        assert!(args.iter().any(|arg| arg == "-T"));
        assert!(args.iter().any(|arg| arg == "builder.example.test"));

        *runner.response_path.lock().expect("path") = "/tmp/wrong-name.png".to_owned();
        let mismatched = host
            .stage_pasted_image_named(
                &live_lease,
                "paste-remote.png",
                None,
                payload,
                &CancellationToken::new(),
            )
            .expect_err("mismatched remote path must fail");
        assert_eq!(mismatched.kind(), DiagnosticKind::MalformedOutput);

        *runner.inner_status.lock().expect("status") = 1;
        *runner.inner_stderr.lock().expect("stderr") = "disk full".to_owned();
        let failed = host
            .stage_pasted_image_named(
                &live_lease,
                "paste-remote.png",
                None,
                payload,
                &CancellationToken::new(),
            )
            .expect_err("non-zero remote status must fail");
        assert_eq!(failed.kind(), DiagnosticKind::Transport);
        assert!(failed.to_string().contains("disk full"));

        let dead_lease = exited_lease();
        let dead = host
            .stage_pasted_image(&dead_lease, payload, &CancellationToken::new())
            .expect_err("dead lease must fail");
        assert_eq!(dead.kind(), DiagnosticKind::Transport);
    }
}
