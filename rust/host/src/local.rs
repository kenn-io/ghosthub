use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use model::DiagnosticKind;
use session::{
    AdmissionPlan, AttachPlan, CreateOnce, DiscoveredSession, ExecutablePlatform, HerdrAttachPlan,
    HerdrCorePlan, HerdrLaunchOnce, HerdrLaunchTarget, HerdrLifecycleAction, HerdrSessionRecord,
    HerdrSessionState, IDENTITY_MISMATCH_MARKER, ProbeObservation, RepairOrOpenPlan,
    SessionIdentity, SessionName, VerifiedTmuxBinary, ZellijAttachPlan, ZellijLaunchOnce,
    ZellijSessionName, ZellijSessionRecord, resolve_tmux_binary,
};

use crate::herdr::{self, ExecutableProbe};
use crate::herdr_core;
use crate::kwt::{
    local_config_trust_command, normalize_posix_path, parse_branches, parse_command_failure,
    parse_directory_listing, parse_directory_registrations, parse_project_mutation,
    parse_pull_request_import, parse_pull_requests, validate_project_removal,
};
use crate::zellij;
use crate::{
    CancellationToken, CommandOutput, CommandPrefix, CommandRunner, KwtBranchCandidate, KwtBundle,
    KwtDirectoryListing, KwtDirectoryWorkspaceOpen, KwtInventory, KwtProject,
    KwtProtectedWorktreeOpen, KwtPullRequest, KwtPullRequestImport, KwtPullRequestImportRequest,
    KwtWorktreeCreate, KwtWorktreeOpen, RemoteTmuxConfig, RemoteTmuxHost,
};

const DEFAULT_TMUX: &str = "/usr/bin/tmux";
const DISCOVERY_ATTEMPTS: usize = 2;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
// Provider discovery may wait on network and credential helpers. It remains
// cancellable but must not inherit the short local inventory budget.
const KWT_PROVIDER_TIMEOUT: Duration = Duration::from_mins(5);
// Worktree creation may fetch a remote branch and both creation and removal
// may run repository hooks. Keep these background mutations cancellable, but
// do not apply the short inventory/probe deadline to them.
const KWT_MUTATION_TIMEOUT: Duration = Duration::from_mins(5);
const ATTACHMENT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const SERVER_STOP_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const CLEANUP_COMMAND_TIMEOUT: Duration = Duration::from_millis(500);
const UNCERTAIN_CLEANUP_DELAY: Duration = Duration::from_millis(50);
const UNCERTAIN_CLEANUP_SETTLE: Duration = Duration::from_secs(2);
// tmux 3.2 already implements `n:` with strlen, and admission exercises this
// same framing before inventory. Delimiters in names therefore stay unambiguous
// without adding another process crossing. Use printable separators because
// tmux replaces tabs with underscores in the C locale.
pub(crate) const INVENTORY_FORMAT: &str =
    "#{pid}|#{session_id}|#{session_created}|#{session_attached}|#{n:session_name}|#{session_name}";
pub(crate) const CLIENT_READINESS_FORMAT: &str = "#{client_pid}|#{pid}|#{session_id}|#{session_created}|#{client_created}|#{client_tty}|#{version}";
const ADMISSION_IDENTITY_FORMAT: &str = "#{pid}|#{session_id}|#{n:session_name}|#{session_name}";
const KILL_IDENTITY_MISMATCH_MARKER: &str = "__ghosthub_kill_identity_mismatch_v1__";
const LINUX_RUNTIME_GUARD_SCRIPT: &str = r#"
expected_boot=$1
expected_start=$2
shift 2
IFS= read -r current_boot < /proc/sys/kernel/random/boot_id || exit 125
current_start=$(
    IFS= read -r process_stat < /proc/1/stat || exit 125
    process_fields=${process_stat##*) }
    set -- $process_fields
    [ "$#" -ge 20 ] || exit 125
    printf '%s' "${20}"
) || exit 125
if [ "$current_boot" != "$expected_boot" ] || [ "$current_start" != "$expected_start" ]; then
    printf '%s\n' 'Local host restarted; reconnect the host' >&2
    exit 125
fi
exec "$@"
"#;
static ADMISSION_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub trait AdmissionAttacher {
    type Client;

    /// Start one ordinary PTY-backed client from the fully resolved plan.
    ///
    /// # Errors
    ///
    /// Returns an error when the client cannot be started.
    fn attach(&self, plan: &AdmissionPlan) -> Result<Self::Client, String>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalConfig {
    distro: Option<String>,
    tmux_binary: String,
    tmux_tmpdir: Option<String>,
    kwt_bundle: Option<KwtBundle>,
    kwt_helper_root: Option<String>,
    kwt_home: Option<String>,
}

impl LocalConfig {
    /// Configure native Linux tmux without a WSL distribution.
    ///
    /// # Errors
    /// Returns an error when a configured path is not absolute.
    pub fn native(
        tmux_binary: impl Into<String>,
        socket_directory: Option<String>,
    ) -> Result<Self, HostError> {
        Self::configured(None, tmux_binary, socket_directory)
    }

    #[must_use]
    pub fn distro(&self) -> Option<&str> {
        self.distro.as_deref()
    }

    #[must_use]
    pub fn socket_directory(&self) -> Option<&str> {
        self.tmux_tmpdir.as_deref()
    }

    #[must_use]
    pub const fn kwt_bundle(&self) -> Option<&KwtBundle> {
        self.kwt_bundle.as_ref()
    }

    #[must_use]
    pub fn with_kwt_bundle(mut self, bundle: KwtBundle) -> Self {
        self.kwt_bundle = Some(bundle);
        self
    }

    /// Set the helper installation root in the host's filesystem.
    ///
    /// # Errors
    /// Returns an error if the root is not an absolute POSIX path.
    pub fn with_kwt_helper_root(mut self, root: impl Into<String>) -> Result<Self, HostError> {
        let root = root.into();
        if !is_posix_absolute(&root) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "KWT helper root must be an absolute path",
            ));
        }
        self.kwt_helper_root = Some(root);
        Ok(self)
    }

    /// Configured local helper root directory when overriding `~/.ghosthub/helpers`.
    #[must_use]
    pub fn kwt_helper_root(&self) -> Option<&str> {
        self.kwt_helper_root.as_deref()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_kwt_home_for_tests(mut self, path: impl Into<String>) -> Self {
        self.kwt_home = Some(path.into());
        self
    }

    /// Select a specific WSL distro with the default tmux path.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty distro name.
    pub fn with_distro(distro: impl Into<String>) -> Result<Self, HostError> {
        Self::configured(Some(distro.into()), DEFAULT_TMUX, None)
    }

    /// Configure the WSL endpoint without consulting shell startup files.
    ///
    /// # Errors
    ///
    /// Returns an error when a configured distro is empty or a POSIX path is
    /// not absolute.
    pub fn configured(
        distro: Option<String>,
        tmux_binary: impl Into<String>,
        tmux_tmpdir: Option<String>,
    ) -> Result<Self, HostError> {
        if distro.as_ref().is_some_and(String::is_empty) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "configured WSL distro is empty",
            ));
        }

        let tmux_binary = tmux_binary.into();
        if !is_posix_absolute(&tmux_binary) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                format!("tmux path is not absolute: {tmux_binary}"),
            ));
        }
        if let Some(path) = &tmux_tmpdir
            && !is_posix_absolute(path)
        {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                format!("tmux socket directory is not absolute: {path}"),
            ));
        }

        Ok(Self {
            distro,
            tmux_binary,
            tmux_tmpdir,
            kwt_bundle: None,
            kwt_helper_root: None,
            kwt_home: None,
        })
    }
}

impl Default for LocalConfig {
    fn default() -> Self {
        Self {
            distro: None,
            tmux_binary: DEFAULT_TMUX.to_owned(),
            tmux_tmpdir: None,
            kwt_bundle: None,
            kwt_helper_root: None,
            kwt_home: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LocalEndpoint {
    Native,
    Wsl { distro: String },
}

impl LocalEndpoint {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Native => "Linux",
            Self::Wsl { distro } => distro,
        }
    }

    #[must_use]
    pub const fn host_id(&self) -> &'static str {
        match self {
            Self::Native => "local",
            Self::Wsl { .. } => "wsl",
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct LinuxRuntimeIdentity {
    kernel_boot_id: String,
    init_start_ticks: u64,
}

/// Opaque authority to read and remove one nonce-scoped creation receipt.
/// Host implementations construct its private, random path.
#[derive(Debug, Eq, PartialEq)]
pub struct CreationReceipt {
    pub(crate) path: String,
    pub(crate) staging_path: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttachTerm {
    Xterm256Color,
    Xterm,
}

impl AttachTerm {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Xterm256Color => "xterm-256color",
            Self::Xterm => "xterm",
        }
    }

    const fn environment(self) -> &'static str {
        match self {
            Self::Xterm256Color => "TERM=xterm-256color",
            Self::Xterm => "TERM=xterm",
        }
    }
}

impl LinuxRuntimeIdentity {
    #[must_use]
    pub fn kernel_boot_id(&self) -> &str {
        &self.kernel_boot_id
    }

    #[must_use]
    pub const fn init_start_ticks(&self) -> u64 {
        self.init_start_ticks
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostSnapshot {
    endpoint: LocalEndpoint,
    runtime: LinuxRuntimeIdentity,
    creation_term: AttachTerm,
    sessions: Vec<DiscoveredSession>,
    herdr: Box<HerdrInventory>,
    herdr_core: Box<HerdrCoreInventory>,
    zellij: Box<ZellijInventory>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KwtHostSnapshot {
    endpoint: LocalEndpoint,
    runtime: LinuxRuntimeIdentity,
    inventory: Option<KwtInventory>,
}

impl KwtHostSnapshot {
    #[must_use]
    pub const fn endpoint(&self) -> &LocalEndpoint {
        &self.endpoint
    }

    #[must_use]
    pub const fn runtime(&self) -> &LinuxRuntimeIdentity {
        &self.runtime
    }

    #[must_use]
    pub const fn inventory(&self) -> Option<&KwtInventory> {
        self.inventory.as_ref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HerdrInventory {
    Unavailable,
    Available {
        executable: String,
        sessions: Vec<HerdrSessionRecord>,
        /// Herdr 0.8.0 or newer, which can split the focused pane.
        pane_split: bool,
    },
    Failed(HostError),
}

#[derive(Clone, Debug, PartialEq)]
pub enum HerdrCoreInventory {
    Unavailable,
    Available {
        executable: String,
        listing: herdr_core::Listing,
    },
    Failed(HostError),
}

impl HerdrCoreInventory {
    #[must_use]
    pub const fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }

    #[must_use]
    pub fn executable(&self) -> Option<&str> {
        match self {
            Self::Available { executable, .. } => Some(executable),
            Self::Unavailable | Self::Failed(_) => None,
        }
    }

    #[must_use]
    pub fn listing(&self) -> Option<&herdr_core::Listing> {
        match self {
            Self::Available { listing, .. } => Some(listing),
            Self::Unavailable | Self::Failed(_) => None,
        }
    }

    #[must_use]
    pub fn rows(&self) -> &[herdr_core::Row] {
        match self {
            Self::Available { listing, .. } => &listing.rows,
            Self::Unavailable | Self::Failed(_) => &[],
        }
    }

    #[must_use]
    pub const fn diagnostic(&self) -> Option<&HostError> {
        match self {
            Self::Failed(error) => Some(error),
            Self::Unavailable | Self::Available { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ZellijInventory {
    Unavailable,
    Available {
        executable: String,
        sessions: Vec<ZellijSessionRecord>,
    },
    Failed(HostError),
}

impl ZellijInventory {
    #[must_use]
    pub const fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }

    #[must_use]
    pub fn executable(&self) -> Option<&str> {
        match self {
            Self::Available { executable, .. } => Some(executable),
            Self::Unavailable | Self::Failed(_) => None,
        }
    }

    #[must_use]
    pub fn sessions(&self) -> &[ZellijSessionRecord] {
        match self {
            Self::Available { sessions, .. } => sessions,
            Self::Unavailable | Self::Failed(_) => &[],
        }
    }

    #[must_use]
    pub const fn diagnostic(&self) -> Option<&HostError> {
        match self {
            Self::Failed(error) => Some(error),
            Self::Unavailable | Self::Available { .. } => None,
        }
    }
}

impl HerdrInventory {
    #[must_use]
    pub const fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }

    #[must_use]
    pub fn executable(&self) -> Option<&str> {
        match self {
            Self::Available { executable, .. } => Some(executable),
            Self::Unavailable | Self::Failed(_) => None,
        }
    }

    #[must_use]
    pub fn sessions(&self) -> &[HerdrSessionRecord] {
        match self {
            Self::Available { sessions, .. } => sessions,
            Self::Unavailable | Self::Failed(_) => &[],
        }
    }

    /// Whether this host's Herdr can split the focused pane (0.8.0+).
    #[must_use]
    pub const fn supports_pane_split(&self) -> bool {
        matches!(
            self,
            Self::Available {
                pane_split: true,
                ..
            }
        )
    }

    #[must_use]
    pub const fn diagnostic(&self) -> Option<&HostError> {
        match self {
            Self::Failed(error) => Some(error),
            Self::Unavailable | Self::Available { .. } => None,
        }
    }
}

/// Fresh, non-persistable identity for one exact live tmux session.
///
/// The constructor is private so attachment and destructive operations must
/// first confirm the current endpoint. Callers can obtain this value only from
/// a live tmux query.
#[derive(Debug)]
pub struct LiveSessionTarget {
    endpoint: LocalEndpoint,
    runtime: LinuxRuntimeIdentity,
    name: String,
    socket_name: Option<String>,
    identity: SessionIdentity,
}

impl LiveSessionTarget {
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn test_fixture(
        snapshot: &HostSnapshot,
        name: impl Into<String>,
        identity: SessionIdentity,
    ) -> Self {
        Self {
            endpoint: snapshot.endpoint.clone(),
            runtime: snapshot.runtime.clone(),
            name: name.into(),
            socket_name: None,
            identity,
        }
    }

    #[must_use]
    pub fn endpoint(&self) -> &LocalEndpoint {
        &self.endpoint
    }

    #[must_use]
    pub const fn runtime(&self) -> &LinuxRuntimeIdentity {
        &self.runtime
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn socket_name(&self) -> Option<&str> {
        self.socket_name.as_deref()
    }

    #[must_use]
    pub const fn identity(&self) -> &SessionIdentity {
        &self.identity
    }
}

impl HostSnapshot {
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn test_fixture(
        distro: impl Into<String>,
        kernel_boot_id: impl Into<String>,
        init_start_ticks: u64,
        sessions: Vec<DiscoveredSession>,
    ) -> Self {
        Self {
            endpoint: LocalEndpoint::Wsl {
                distro: distro.into(),
            },
            runtime: LinuxRuntimeIdentity {
                kernel_boot_id: kernel_boot_id.into(),
                init_start_ticks,
            },
            creation_term: AttachTerm::Xterm256Color,
            sessions,
            herdr: Box::new(HerdrInventory::Unavailable),
            herdr_core: Box::new(HerdrCoreInventory::Unavailable),
            zellij: Box::new(ZellijInventory::Unavailable),
        }
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn test_fixture_with_herdr_core(
        distro: impl Into<String>,
        kernel_boot_id: impl Into<String>,
        init_start_ticks: u64,
        sessions: Vec<DiscoveredSession>,
        herdr_core: HerdrCoreInventory,
    ) -> Self {
        let mut snapshot = Self::test_fixture(distro, kernel_boot_id, init_start_ticks, sessions);
        snapshot.herdr_core = Box::new(herdr_core);
        snapshot
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn test_fixture_with_herdr(
        distro: impl Into<String>,
        kernel_boot_id: impl Into<String>,
        init_start_ticks: u64,
        sessions: Vec<DiscoveredSession>,
        herdr: HerdrInventory,
    ) -> Self {
        let mut snapshot = Self::test_fixture(distro, kernel_boot_id, init_start_ticks, sessions);
        snapshot.herdr = Box::new(herdr);
        snapshot
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn test_fixture_with_zellij(
        distro: impl Into<String>,
        kernel_boot_id: impl Into<String>,
        init_start_ticks: u64,
        sessions: Vec<DiscoveredSession>,
        zellij: ZellijInventory,
    ) -> Self {
        let mut snapshot = Self::test_fixture(distro, kernel_boot_id, init_start_ticks, sessions);
        snapshot.zellij = Box::new(zellij);
        snapshot
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub const fn test_fixture_with_creation_term(mut self, term: AttachTerm) -> Self {
        self.creation_term = term;
        self
    }

    #[must_use]
    pub const fn endpoint(&self) -> &LocalEndpoint {
        &self.endpoint
    }

    #[must_use]
    pub const fn runtime(&self) -> &LinuxRuntimeIdentity {
        &self.runtime
    }

    #[must_use]
    pub const fn creation_term(&self) -> AttachTerm {
        self.creation_term
    }

    #[must_use]
    pub fn sessions(&self) -> &[DiscoveredSession] {
        &self.sessions
    }

    #[must_use]
    pub fn herdr(&self) -> &HerdrInventory {
        self.herdr.as_ref()
    }

    #[must_use]
    pub fn herdr_core(&self) -> &HerdrCoreInventory {
        self.herdr_core.as_ref()
    }

    #[must_use]
    pub fn zellij(&self) -> &ZellijInventory {
        self.zellij.as_ref()
    }

    /// Remove one killed Zellij session from this snapshot, so the stale
    /// inventory cannot authorize another kill of a same-name replacement
    /// before the next discovery.
    #[must_use]
    pub fn without_zellij_session(mut self, name: &str) -> Self {
        if let ZellijInventory::Available { sessions, .. } = self.zellij.as_mut() {
            sessions.retain(|session| session.name() != name);
        }
        self
    }

    /// Apply one authoritative Herdr lifecycle response to this snapshot.
    ///
    /// Returns `None` when the snapshot does not contain the session inventory
    /// that authorized the operation.
    #[must_use]
    pub fn with_herdr_lifecycle(
        mut self,
        action: HerdrLifecycleAction,
        expected_executable: &str,
        confirmed: &HerdrSessionRecord,
        record: HerdrSessionRecord,
    ) -> Option<Self> {
        let HerdrInventory::Available {
            executable,
            sessions,
            ..
        } = self.herdr.as_mut()
        else {
            return None;
        };
        if executable != expected_executable {
            return None;
        }
        let index = sessions.iter().position(|session| {
            session.name() == confirmed.name()
                && session.state() == confirmed.state()
                && session.is_default() == confirmed.is_default()
                && session.session_directory() == confirmed.session_directory()
                && session.socket_path() == confirmed.socket_path()
        })?;
        match action {
            HerdrLifecycleAction::Stop => sessions[index] = record,
            HerdrLifecycleAction::Delete => {
                sessions.remove(index);
            }
        }
        Some(self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostError {
    kind: DiagnosticKind,
    detail: String,
}

impl HostError {
    pub(crate) fn new(kind: DiagnosticKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    #[must_use]
    pub const fn kind(&self) -> DiagnosticKind {
        self.kind
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for HostError {}

/// Absolute path to the Windows-owned WSL launcher.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WslExecutable(OsString);

pub trait WslPresence: Send + Sync {
    /// Resolve the installed system WSL launcher without executing it.
    ///
    /// # Errors
    ///
    /// Returns an error when the system path cannot be inspected.
    fn resolve(&self) -> Result<Option<WslExecutable>, HostError>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemWslPresence;

impl WslPresence for SystemWslPresence {
    fn resolve(&self) -> Result<Option<WslExecutable>, HostError> {
        #[cfg(windows)]
        {
            let executable = WslExecutable::system()?;
            let exists = std::path::Path::new(executable.as_os_str()).try_exists();
            classify_wsl_presence(executable, exists)
        }
        #[cfg(not(windows))]
        {
            Ok(None)
        }
    }
}

#[cfg(any(windows, test))]
fn classify_wsl_presence(
    executable: WslExecutable,
    exists: std::io::Result<bool>,
) -> Result<Option<WslExecutable>, HostError> {
    match exists {
        Ok(true) => Ok(Some(executable)),
        Ok(false) => Ok(None),
        Err(error) => Err(HostError::new(
            if error.kind() == std::io::ErrorKind::PermissionDenied {
                DiagnosticKind::PermissionDenied
            } else {
                DiagnosticKind::Transport
            },
            format!("inspect system WSL executable: {error}"),
        )),
    }
}

impl WslExecutable {
    /// Resolve `wsl.exe` from the Windows system directory without consulting
    /// the current directory or the launcher `PATH`.
    ///
    /// # Errors
    ///
    /// Returns a classified error when the system directory cannot be read or
    /// on platforms where WSL is unavailable.
    #[cfg(windows)]
    pub fn system() -> Result<Self, HostError> {
        crate::windows_system::wsl_executable()
            .map(Self)
            .map_err(|error| HostError::new(DiagnosticKind::ExecutableNotFound, error.to_string()))
    }

    #[cfg(not(windows))]
    /// Report that the Windows-owned WSL launcher is unavailable.
    ///
    /// # Errors
    ///
    /// Always returns an unsupported-environment error on non-Windows hosts.
    pub fn system() -> Result<Self, HostError> {
        Err(HostError::new(
            DiagnosticKind::UnsupportedEnvironment,
            "WSL is available only on Windows",
        ))
    }

    /// Construct a resolved executable capability for deterministic adapters.
    ///
    /// # Errors
    ///
    /// Returns an error unless `path` is absolute.
    pub fn from_absolute(path: impl Into<OsString>) -> Result<Self, HostError> {
        let path = path.into();
        let text = path.to_string_lossy();
        let bytes = text.as_bytes();
        let is_drive_absolute = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/');
        if !is_drive_absolute {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "WSL executable path is not absolute",
            ));
        }
        Ok(Self(path))
    }

    #[must_use]
    pub fn as_os_str(&self) -> &OsStr {
        &self.0
    }
}

/// The local execution boundary: native Linux or a system-owned WSL launcher.
#[derive(Clone, Debug)]
pub enum LocalExecutable {
    Native,
    Wsl(WslExecutable),
}

impl LocalExecutable {
    #[must_use]
    pub const fn is_native(&self) -> bool {
        matches!(self, Self::Native)
    }

    #[must_use]
    pub fn as_os_str(&self) -> &OsStr {
        match self {
            Self::Native => OsStr::new("/usr/bin/env"),
            Self::Wsl(executable) => executable.as_os_str(),
        }
    }

    /// Resolve the Windows launcher for an explicitly requested WSL host.
    ///
    /// # Errors
    /// Returns an error if WSL cannot run on this platform.
    pub fn system_wsl() -> Result<Self, HostError> {
        WslExecutable::system().map(Self::Wsl)
    }
}

#[derive(Clone, Debug)]
pub struct LocalHost<R> {
    config: LocalConfig,
    runner: R,
    local_executable: LocalExecutable,
    verified_tmux: Arc<Mutex<Option<VerifiedAdmission>>>,
    verified_kwt: Arc<Mutex<Option<VerifiedKwtHelper>>>,
    kwt_activation: Arc<Mutex<()>>,
}

#[derive(Debug)]
struct VerifiedAdmission {
    endpoint: LocalEndpoint,
    runtime: LinuxRuntimeIdentity,
    creation_term: AttachTerm,
    _binary: VerifiedTmuxBinary,
}

#[derive(Clone, Debug)]
struct VerifiedKwtHelper {
    endpoint: LocalEndpoint,
    runtime: LinuxRuntimeIdentity,
    path: String,
}

impl<R: CommandRunner> LocalHost<R> {
    #[must_use]
    pub fn wsl(config: LocalConfig, runner: R, executable: WslExecutable) -> Self {
        Self::with_executable(config, runner, LocalExecutable::Wsl(executable))
    }

    #[must_use]
    pub fn with_executable(
        config: LocalConfig,
        runner: R,
        local_executable: LocalExecutable,
    ) -> Self {
        Self {
            config,
            runner,
            local_executable,
            verified_tmux: Arc::new(Mutex::new(None)),
            verified_kwt: Arc::new(Mutex::new(None)),
            kwt_activation: Arc::new(Mutex::new(())),
        }
    }

    #[must_use]
    pub const fn runner(&self) -> &R {
        &self.runner
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[allow(clippy::missing_panics_doc)]
    pub fn seed_verified_tmux_for_test(
        &self,
        endpoint: LocalEndpoint,
        runtime: LinuxRuntimeIdentity,
    ) {
        let observations = [
            observation("atomic-create-or-attach", true),
            observation("new-session-environment", true),
            observation("attach-preserve-environment", true),
            observation("exact-targets", true),
            observation("stable-session-identity", true),
            observation("server-instance-identity", true),
            observation("isolated-namespace", true),
        ];
        let binary = resolve_tmux_binary(
            ExecutablePlatform::Posix,
            &self.config.tmux_binary,
            "tmux 3.4",
            &observations,
        )
        .expect("valid test tmux binary");
        *self
            .verified_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(VerifiedAdmission {
            endpoint,
            runtime,
            creation_term: AttachTerm::Xterm256Color,
            _binary: binary,
        });
    }

    #[must_use]
    pub fn socket_directory(&self) -> Option<&str> {
        self.config.socket_directory()
    }

    #[must_use]
    pub fn tmux_binary(&self) -> &str {
        &self.config.tmux_binary
    }

    /// Build the Windows remote-host command boundary inside this exact WSL
    /// runtime. Linux OpenSSH owns the persistent master; Windows owns only
    /// the disposable `wsl.exe` relays and terminal client.
    ///
    /// # Errors
    ///
    /// Returns an error when the WSL runtime changed, the revision-pinned KWT
    /// helper is unavailable, or the selected distro lacks `/usr/bin/ssh`.
    pub fn remote_tmux_host(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        config: RemoteTmuxConfig,
        cancellation: &CancellationToken,
    ) -> Result<RemoteTmuxHost<R>, HostError>
    where
        R: Clone,
    {
        let Some(bundle) = self.config.kwt_bundle() else {
            return Err(HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "The revision-pinned KWT helper is unavailable in this build",
            ));
        };
        self.require_runtime(endpoint, runtime, cancellation)?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let mut ssh_probe = pinned_prefix(endpoint);
        ssh_probe.extend(
            ["/usr/bin/test", "-x", "/usr/bin/ssh"]
                .into_iter()
                .map(OsString::from),
        );
        let output = self.run(&ssh_probe, cancellation)?;
        if output.status != 0 {
            return Err(HostError::new(
                DiagnosticKind::ExecutableNotFound,
                format!(
                    "OpenSSH is not installed in the {} WSL distro",
                    endpoint.name()
                ),
            ));
        }
        self.require_runtime(endpoint, runtime, cancellation)?;

        let mut controller_arguments = runtime_pinned_prefix(endpoint, runtime);
        controller_arguments.push(OsString::from(helper));
        let mut ssh_arguments = runtime_pinned_prefix(endpoint, runtime);
        ssh_arguments.push(OsString::from("/usr/bin/ssh"));
        Ok(RemoteTmuxHost::with_commands(
            config,
            CommandPrefix::new(
                self.local_executable.as_os_str().to_os_string(),
                controller_arguments,
            ),
            CommandPrefix::new(
                self.local_executable.as_os_str().to_os_string(),
                ssh_arguments,
            ),
            self.runner.clone(),
        ))
    }

    /// Read KWT project and worktree inventory independently from session
    /// discovery. Callers schedule this on the slower worktree cadence; tmux
    /// and Herdr refreshes never invoke it.
    ///
    /// A missing embedded helper is normal in developer builds and returns
    /// `Ok(None)`. Packaged builds require the bundle during compilation.
    ///
    /// # Errors
    ///
    /// Returns a classified error when helper activation, execution, parsing,
    /// or the WSL runtime boundary fails.
    pub fn discover_kwt(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        cancellation: &CancellationToken,
    ) -> Result<Option<KwtInventory>, HostError> {
        let Some(bundle) = self.config.kwt_bundle() else {
            return Ok(None);
        };
        self.require_runtime(endpoint, runtime, cancellation)?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let projects = self.run_kwt(endpoint, &helper, &["projects", "--json"], cancellation)?;
        let worktrees = self.run_kwt(
            endpoint,
            &helper,
            &["list", "--global", "--json"],
            cancellation,
        )?;
        let directories = self.run_kwt(
            endpoint,
            &helper,
            &["workspace", "list", "--json"],
            cancellation,
        )?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        KwtInventory::parse(&projects.stdout, &worktrees.stdout, &directories.stdout)
            .map(Some)
            .map_err(|error| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    format!("KWT returned invalid project or worktree inventory: {error}"),
                )
            })
    }

    /// Read or explicitly install hooks with the pinned helper on this account.
    ///
    /// # Errors
    /// Returns a runtime, helper, command, or unreadable-status error.
    pub fn agent_hooks(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        action: crate::AgentHookAction,
        cancellation: &CancellationToken,
    ) -> Result<Vec<crate::AgentHookStatus>, HostError> {
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "This build does not include the KWT helper",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let mut command = vec![helper.as_str()];
        command.extend_from_slice(action.arguments());
        let output = self.run_scrubbed(endpoint, &command, cancellation)?;
        let Some(result) = crate::agent_hooks::read(action, output.status, &output.stdout) else {
            return Err(classify_kwt_command_failure(
                &output,
                if action.mutates() {
                    "install agent hooks"
                } else {
                    "read agent hook status"
                },
            ));
        };
        self.require_runtime(endpoint, runtime, cancellation)?;
        result.map_err(|error| HostError::new(DiagnosticKind::MalformedOutput, error))
    }

    /// Save the local host's tmux sessions and list restorable entries via the
    /// pinned KWT helper (`kwt session snapshot --json`).
    ///
    /// # Errors
    /// Returns a classified error if helper activation, command execution,
    /// runtime validation, or JSON decoding fails.
    pub fn discover_saved_tmux_sessions(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        cancellation: &CancellationToken,
    ) -> Result<Option<Vec<crate::SavedTmuxSession>>, HostError> {
        let Some(bundle) = self.config.kwt_bundle() else {
            return Ok(None);
        };
        self.require_runtime(endpoint, runtime, cancellation)?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let output = self.run_scrubbed_with_timeout(
            endpoint,
            &[&helper, "session", "snapshot", "--json"],
            cancellation,
            Duration::from_mins(1),
        )?;
        if output.status != 0 {
            return Err(classify_kwt_command_failure(
                &output,
                "list saved tmux sessions",
            ));
        }
        self.require_runtime(endpoint, runtime, cancellation)?;
        crate::saved_sessions::parse_saved_sessions(&output.stdout)
            .map(Some)
            .map_err(|error| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    format!("KWT returned invalid saved tmux sessions: {error}"),
                )
            })
    }

    /// Restore one or more saved tmux sessions via `kwt session restore --json`.
    /// kwt exits non-zero when an entry fails while still emitting the complete
    /// JSON report on stdout.
    ///
    /// # Errors
    /// Returns a classified error if entry IDs are invalid, the helper is
    /// unavailable, execution fails without a valid report, or the runtime changed.
    pub fn restore_saved_tmux_sessions(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        ids: &[String],
        continuing: bool,
        cancellation: &CancellationToken,
    ) -> Result<crate::TmuxRestoreReport, HostError> {
        if ids.is_empty() {
            return Ok(crate::TmuxRestoreReport::default());
        }
        for id in ids {
            crate::saved_sessions::validate_saved_entry_id(id)
                .map_err(|error| HostError::new(DiagnosticKind::MalformedOutput, error))?;
        }
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "This build does not include the KWT helper",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let mut command: Vec<&str> = Vec::with_capacity(ids.len() + 5);
        command.push(&helper);
        command.extend_from_slice(&["session", "restore", "--json"]);
        if continuing {
            command.push("--continue");
        }
        command.extend(ids.iter().map(String::as_str));
        let output = self.run_scrubbed_with_timeout(
            endpoint,
            &command,
            cancellation,
            Duration::from_mins(1),
        )?;
        match crate::saved_sessions::parse_restore_report(&output.stdout) {
            // kwt exits non-zero when a session fails, with each one in the
            // report. A failure that leaves a session out is in stderr only.
            Ok(report) if output.status == 0 || report.covers(ids) => Ok(report),
            Ok(_) => Err(classify_kwt_command_failure(
                &output,
                "restore saved tmux sessions",
            )),
            Err(parse_error) => {
                if output.status != 0 {
                    Err(classify_kwt_command_failure(
                        &output,
                        "restore saved tmux sessions",
                    ))
                } else {
                    Err(HostError::new(
                        DiagnosticKind::MalformedOutput,
                        format!("KWT returned an invalid restore report: {parse_error}"),
                    ))
                }
            }
        }
    }

    /// Delete one or more saved tmux sessions without restoring them.
    ///
    /// # Errors
    /// Returns a classified error if IDs are invalid, the helper is unavailable,
    /// or `kwt session dismiss` fails.
    pub fn dismiss_saved_tmux_sessions(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        ids: &[String],
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        if ids.is_empty() {
            return Ok(());
        }
        for id in ids {
            crate::saved_sessions::validate_saved_entry_id(id)
                .map_err(|error| HostError::new(DiagnosticKind::MalformedOutput, error))?;
        }
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "This build does not include the KWT helper",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let mut command: Vec<&str> = Vec::with_capacity(ids.len() + 3);
        command.push(&helper);
        command.extend_from_slice(&["session", "dismiss"]);
        command.extend(ids.iter().map(String::as_str));
        let output = self.run_scrubbed_with_timeout(
            endpoint,
            &command,
            cancellation,
            Duration::from_mins(1),
        )?;
        if output.status == 0 {
            Ok(())
        } else {
            Err(classify_kwt_command_failure(
                &output,
                "dismiss saved tmux session",
            ))
        }
    }

    /// Tell kwt to forget an intentionally killed tmux session so it is not
    /// offered for restore later.
    ///
    /// # Errors
    /// Returns a classified error if the socket name is invalid, the helper is
    /// unavailable, or `kwt session forget` fails.
    pub fn forget_saved_tmux_session(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        socket_name: &str,
        identity: &SessionIdentity,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        crate::saved_sessions::validate_forget_socket_name(socket_name)
            .map_err(|error| HostError::new(DiagnosticKind::MalformedOutput, error))?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let Some(bundle) = self.config.kwt_bundle() else {
            return Ok(());
        };
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let server_pid = identity.server_pid().to_string();
        let created = identity.created_at().to_string();
        let output = self.run_scrubbed_with_timeout(
            endpoint,
            &[
                &helper,
                "session",
                "forget",
                "--socket-name",
                socket_name,
                "--session-id",
                identity.session_id(),
                "--server-pid",
                &server_pid,
                "--created",
                &created,
            ],
            cancellation,
            Duration::from_mins(1),
        )?;
        if output.status == 0 {
            Ok(())
        } else {
            Err(classify_kwt_command_failure(
                &output,
                "forget killed tmux session",
            ))
        }
    }

    /// Resolve the current WSL instance and read only KWT inventory.
    ///
    /// This does not perform tmux admission, tmux discovery, or Herdr
    /// discovery, making it suitable for the independent worktree cadence.
    ///
    /// # Errors
    ///
    /// Returns a classified WSL, helper, command, or schema error.
    pub fn discover_kwt_current(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<KwtHostSnapshot, HostError> {
        let endpoint = self.resolve_endpoint(cancellation)?;
        let runtime = self.resolve_runtime(&endpoint, cancellation)?;
        let inventory = self.discover_kwt(&endpoint, &runtime, cancellation)?;
        Ok(KwtHostSnapshot {
            endpoint,
            runtime,
            inventory,
        })
    }

    /// Register one explicit absolute repository path with the pinned KWT helper.
    ///
    /// Ghosthub never scans WSL or edits KWT configuration directly. The
    /// returned project is the helper's authoritative machine-readable record.
    ///
    /// # Errors
    ///
    /// Returns a classified path, helper, command, schema, or runtime error.
    pub fn register_kwt_project(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        project_path: &str,
        cancellation: &CancellationToken,
    ) -> Result<KwtProject, HostError> {
        if endpoint == &LocalEndpoint::Native && !is_posix_absolute(project_path) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "Choose a project folder or enter an absolute Linux path.",
            ));
        }
        if !is_project_path_input_absolute(project_path) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "Choose a project folder or enter an absolute Windows or WSL path.",
            ));
        }
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "The pinned KWT helper is unavailable in this build",
            )
        })?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let project_path = self.resolve_kwt_project_path(endpoint, project_path, cancellation)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let output = self.run_scrubbed(
            endpoint,
            &[&helper, "projects", "add", &project_path, "--json"],
            cancellation,
        )?;
        require_kwt_project_command(&output, "register the KWT project")?;
        let project = parse_project_mutation(&output.stdout, "registered").map_err(|error| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                format!("KWT returned an invalid project registration response: {error}"),
            )
        })?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        Ok(project)
    }

    fn resolve_kwt_project_path(
        &self,
        endpoint: &LocalEndpoint,
        project_path: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, HostError> {
        if endpoint == &LocalEndpoint::Native {
            return Ok(project_path.to_owned());
        }
        if let Some(path) = resolve_wsl_unc_project_path(endpoint, project_path)? {
            return Ok(path);
        }
        if is_posix_absolute(project_path) {
            return Ok(project_path.to_owned());
        }
        let output = self.run_scrubbed(
            endpoint,
            &["/usr/bin/wslpath", "-a", "-u", project_path],
            cancellation,
        )?;
        if output.status != 0 {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                format!(
                    "That Windows folder is not available in {} through WSL.",
                    endpoint.name()
                ),
            ));
        }
        let stdout = decode(&output.stdout, "resolved WSL project path")?;
        let mut lines = stdout.lines();
        let resolved = lines.next().unwrap_or_default();
        if !is_posix_absolute(resolved) || lines.any(|line| !line.trim().is_empty()) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "WSL returned an invalid project path",
            ));
        }
        Ok(resolved.to_owned())
    }

    /// Unregister one freshly revalidated project without deleting its checkout.
    ///
    /// KWT performs the final guarded compare-and-swap using both the exact
    /// persisted path and credential-free repository identity.
    ///
    /// # Errors
    ///
    /// Returns a classified error when identity changed, KWT refuses the
    /// removal, output is malformed, or the WSL runtime boundary moved.
    pub fn remove_kwt_project(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        expected_path: &str,
        expected_repository: &str,
        expected_registration: &str,
        cancellation: &CancellationToken,
    ) -> Result<KwtProject, HostError> {
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "The pinned KWT helper is unavailable in this build",
            )
        })?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let projects = self.run_kwt(endpoint, &helper, &["projects", "--json"], cancellation)?;
        let current: Vec<KwtProject> =
            serde_json::from_slice(&projects.stdout).map_err(|error| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    format!("KWT returned invalid project inventory before removal: {error}"),
                )
            })?;
        let Some(project) = current.into_iter().find(|project| {
            project.path() == expected_path
                && project.repository() == expected_repository
                && project.registration_fingerprint() == expected_registration
        }) else {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "The project registration changed. Refresh and confirm removal again.",
            ));
        };
        self.require_runtime(endpoint, runtime, cancellation)?;
        let output = self.run_scrubbed(
            endpoint,
            &[
                &helper,
                "projects",
                "remove",
                expected_path,
                "--expected-repository",
                expected_repository,
                "--expected-registration",
                expected_registration,
                "--json",
            ],
            cancellation,
        )?;
        require_kwt_project_command(&output, "unregister the KWT project")?;
        validate_project_removal(&output.stdout, &project).map_err(|error| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                format!("KWT returned an invalid project removal response: {error}"),
            )
        })?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        Ok(project)
    }

    /// Build the copyable `kwt config trust` command for this local host.
    #[must_use]
    pub fn kwt_trust_command(&self, path: &str) -> String {
        local_config_trust_command(
            self.config.kwt_helper_root.as_deref(),
            self.config.kwt_bundle(),
            path,
        )
    }

    /// List one level of visible child folders under `path` without registering them.
    ///
    /// # Errors
    /// Returns a classified error for invalid paths, missing helper, or malformed output.
    pub fn browse_kwt_directory(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        path: &str,
        cancellation: &CancellationToken,
    ) -> Result<KwtDirectoryListing, HostError> {
        if !is_posix_absolute(path) || path.contains('\0') {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "Enter an absolute folder path beginning with /.",
            ));
        }
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "The pinned KWT helper is unavailable in this build",
            )
        })?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let output = self.run_scrubbed(
            endpoint,
            &[&helper, "workspace", "browse", "--", path],
            cancellation,
        )?;
        require_kwt_project_command(&output, "browse the folder")?;
        let listing = parse_directory_listing(&output.stdout)
            .map_err(|error| HostError::new(DiagnosticKind::MalformedOutput, error))?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        Ok(listing)
    }

    /// Register one explicit directory workspace through `kwt workspace add`.
    ///
    /// # Errors
    /// Returns a classified error for invalid paths, `$` paths, unavailable helper,
    /// or rejected registration.
    pub fn register_kwt_directory(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        directory_path: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, HostError> {
        if endpoint == &LocalEndpoint::Native && !is_posix_absolute(directory_path) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "Enter an absolute folder path beginning with /.",
            ));
        }
        if !is_project_path_input_absolute(directory_path) || directory_path.contains('\0') {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "Enter an absolute folder path beginning with /.",
            ));
        }
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "The pinned KWT helper is unavailable in this build",
            )
        })?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let resolved = self.resolve_kwt_project_path(endpoint, directory_path, cancellation)?;
        if resolved.contains('$') {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "Folder paths with a dollar sign cannot be registered.",
            ));
        }
        self.require_runtime(endpoint, runtime, cancellation)?;
        let output = self.run_scrubbed(
            endpoint,
            &[&helper, "workspace", "add", "--", &resolved],
            cancellation,
        )?;
        require_kwt_project_command(&output, "register the directory")?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        Ok(resolved)
    }

    /// Unregister one freshly revalidated directory workspace without deleting files or sessions.
    ///
    /// # Errors
    /// Returns a classified error when the registration changed, helper is unavailable,
    /// or removal fails.
    pub fn remove_kwt_directory(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        expected_name: &str,
        expected_path: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        if expected_name.is_empty()
            || expected_name.contains('\0')
            || !is_posix_absolute(expected_path)
            || expected_path.contains('\0')
        {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "The directory registration is invalid.",
            ));
        }
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "The pinned KWT helper is unavailable in this build",
            )
        })?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let listed = self.run_kwt(
            endpoint,
            &helper,
            &["workspace", "list", "--json"],
            cancellation,
        )?;
        let records = parse_directory_registrations(&listed.stdout)
            .map_err(|error| HostError::new(DiagnosticKind::MalformedOutput, error))?;
        let target_key = normalize_posix_path(expected_path);
        if !records.iter().any(|record| {
            record.name == expected_name && normalize_posix_path(&record.path) == target_key
        }) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "The directory registration changed. Choose Remove Directory again.",
            ));
        }
        self.require_runtime(endpoint, runtime, cancellation)?;
        let output = self.run_scrubbed(
            endpoint,
            &[
                &helper,
                "workspace",
                "remove",
                "--if-path",
                expected_path,
                "--",
                expected_name,
            ],
            cancellation,
        )?;
        require_kwt_project_command(&output, "unregister the directory")?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        Ok(())
    }

    fn ensure_kwt_helper(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        bundle: &KwtBundle,
        cancellation: &CancellationToken,
    ) -> Result<String, HostError> {
        let _activation = self
            .kwt_activation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cached = self
            .verified_kwt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|verified| verified.endpoint == *endpoint && verified.runtime == *runtime)
            .cloned();
        if let Some(verified) = cached {
            if self.kwt_helper_matches(endpoint, &verified.path, bundle, cancellation)? {
                self.require_runtime(endpoint, runtime, cancellation)?;
                return Ok(verified.path);
            }
            *self
                .verified_kwt
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }

        let root = match &self.config.kwt_helper_root {
            Some(root) => root.clone(),
            None => format!(
                "{}/.ghosthub/helpers",
                self.resolve_home(endpoint, cancellation)?
            ),
        };
        let directory = format!("{root}/kwt/{}/{}", bundle.revision(), bundle.sha256());
        let path = format!("{directory}/kwt");
        if !self.kwt_helper_matches(endpoint, &path, bundle, cancellation)? {
            self.install_kwt_helper(endpoint, &directory, &path, bundle, cancellation)?;
        }
        self.require_runtime(endpoint, runtime, cancellation)?;
        *self
            .verified_kwt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(VerifiedKwtHelper {
            endpoint: endpoint.clone(),
            runtime: runtime.clone(),
            path: path.clone(),
        });
        Ok(path)
    }

    fn resolve_home(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
    ) -> Result<String, HostError> {
        let mut args = pinned_prefix(endpoint);
        args.push(OsString::from("/usr/bin/env"));
        let output = self.run(&args, cancellation)?;
        if output.status != 0 {
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                "resolve the WSL home directory",
            ));
        }
        let environment = decode(&output.stdout, "WSL environment")?;
        environment
            .lines()
            .find_map(|line| line.strip_prefix("HOME="))
            .filter(|home| is_posix_absolute(home))
            .map(str::to_owned)
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "WSL HOME is missing or is not an absolute path",
                )
            })
    }

    fn install_kwt_helper(
        &self,
        endpoint: &LocalEndpoint,
        directory: &str,
        path: &str,
        bundle: &KwtBundle,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        let output = self.run_scrubbed(
            endpoint,
            &["/usr/bin/install", "-d", "-m", "0700", directory],
            cancellation,
        )?;
        require_kwt_command(&output, "create the managed KWT helper directory")?;

        let temp = format!("{path}.tmp-{}", helper_nonce()?);
        let upload = self.run_scrubbed_with_input(
            endpoint,
            &[
                "/usr/bin/dd",
                &format!("of={temp}"),
                "status=none",
                "conv=fsync",
            ],
            bundle.bytes(),
            cancellation,
        );
        let result = upload.and_then(|output| {
            require_kwt_command(&output, "upload the managed KWT helper")?;
            let chmod =
                self.run_scrubbed(endpoint, &["/usr/bin/chmod", "0755", &temp], cancellation)?;
            require_kwt_command(&chmod, "make the managed KWT helper executable")?;
            if !self.kwt_helper_matches(endpoint, &temp, bundle, cancellation)? {
                return Err(HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "uploaded KWT helper failed revision or digest verification",
                ));
            }
            let activate =
                self.run_scrubbed(endpoint, &["/usr/bin/ln", "--", &temp, path], cancellation)?;
            if activate.status != 0
                && !self.kwt_helper_matches(endpoint, path, bundle, cancellation)?
            {
                require_kwt_command(&activate, "activate the managed KWT helper")?;
            }
            if !self.kwt_helper_matches(endpoint, path, bundle, cancellation)? {
                return Err(HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "activated KWT helper failed revision or digest verification",
                ));
            }
            Ok(())
        });
        let _ignored = self.run_scrubbed(
            endpoint,
            &["/usr/bin/rm", "-f", &temp],
            &CancellationToken::new(),
        );
        result
    }

    fn kwt_helper_matches(
        &self,
        endpoint: &LocalEndpoint,
        path: &str,
        bundle: &KwtBundle,
        cancellation: &CancellationToken,
    ) -> Result<bool, HostError> {
        let digest = self.run_scrubbed(endpoint, &["/usr/bin/sha256sum", path], cancellation)?;
        if digest.status != 0 {
            return Ok(false);
        }
        let digest = decode(&digest.stdout, "KWT helper digest")?;
        if digest.split_whitespace().next() != Some(bundle.sha256()) {
            return Ok(false);
        }
        let mut version = self.run_scrubbed(endpoint, &[path, "version"], cancellation)?;
        if version.status == 126 {
            let chmod =
                self.run_scrubbed(endpoint, &["/usr/bin/chmod", "0755", path], cancellation)?;
            if chmod.status != 0 {
                return Ok(false);
            }
            version = self.run_scrubbed(endpoint, &[path, "version"], cancellation)?;
        }
        if version.status != 0 {
            return Ok(false);
        }
        let version = decode(&version.stdout, "KWT helper version")?;
        Ok(version.lines().next() == Some(&format!("kwt version {}", bundle.revision())))
    }

    fn run_kwt(
        &self,
        endpoint: &LocalEndpoint,
        helper: &str,
        command: &[&str],
        cancellation: &CancellationToken,
    ) -> Result<CommandOutput, HostError> {
        let mut arguments = Vec::with_capacity(command.len() + 1);
        arguments.push(helper);
        arguments.extend_from_slice(command);
        let output = self.run_scrubbed(endpoint, &arguments, cancellation)?;
        if output.status == 0 {
            Ok(output)
        } else {
            Err(classify_kwt_command_failure(&output, "read KWT inventory"))
        }
    }

    /// Resolve the revision-pinned helper and build a re-runnable ordinary
    /// client for one exact KWT worktree.
    ///
    /// # Errors
    ///
    /// Returns an error when the helper cannot be verified for the captured
    /// WSL runtime.
    pub fn kwt_repair_or_open_plan(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        request: &KwtWorktreeOpen,
        term: AttachTerm,
        cancellation: &CancellationToken,
    ) -> Result<RepairOrOpenPlan, HostError> {
        self.kwt_open_plan(
            endpoint,
            runtime,
            request.path(),
            request.session_name(),
            &[
                ("--expected-repository", request.repository()),
                (
                    "--expected-registration",
                    request.registration_fingerprint(),
                ),
                ("--expected-generation", request.generation()),
                ("--expected-session", request.session_name()),
            ],
            term,
            cancellation,
        )
    }

    /// Build a re-runnable KWT client for one exact registered directory.
    ///
    /// # Errors
    ///
    /// Returns an error when the helper cannot be verified for the captured
    /// WSL runtime.
    pub fn kwt_directory_workspace_open_plan(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        request: &KwtDirectoryWorkspaceOpen,
        term: AttachTerm,
        cancellation: &CancellationToken,
    ) -> Result<RepairOrOpenPlan, HostError> {
        self.kwt_open_plan(
            endpoint,
            runtime,
            request.path(),
            request.session_name(),
            &[("--expected-session", request.session_name())],
            term,
            cancellation,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the shared plan builder keeps captured runtime and KWT endpoint authority explicit"
    )]
    fn kwt_open_plan(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        path: &str,
        session_name: &str,
        expected: &[(&str, &str)],
        term: AttachTerm,
        cancellation: &CancellationToken,
    ) -> Result<RepairOrOpenPlan, HostError> {
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "the revision-pinned KWT helper is not bundled",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let readiness_path = kwt_client_readiness_path()?;
        let readiness_staging_path = format!("{readiness_path}.tmp");
        let mut args = pinned_prefix(endpoint);
        let kwt_home = self
            .config
            .kwt_home
            .as_deref()
            .map(|path| format!("KWT_HOME={path}"));
        let mut extra_environment = vec!["KWT_TMUX_CLIENT_FEATURES=hyperlinks"];
        extra_environment.extend(kwt_home.as_deref());
        append_tmux_environment(
            &mut args,
            Some(term.environment()),
            self.config.tmux_tmpdir.as_deref(),
            &extra_environment,
        );
        args.extend(
            [
                "/bin/sh",
                "-c",
                "umask 077; /usr/bin/printf '%s\\n' \"$$\" > \"$1\" && /usr/bin/mv -T -- \"$1\" \"$2\" && shift 2 && exec \"$@\"",
                "ghosthub-worktree-client",
                readiness_staging_path.as_str(),
                readiness_path.as_str(),
                helper.as_str(),
                "open",
                path,
            ]
            .into_iter()
            .map(OsString::from),
        );
        for (flag, value) in expected {
            args.push(OsString::from(flag));
            args.push(OsString::from(value));
        }
        Ok(RepairOrOpenPlan::worktree(
            self.local_executable.as_os_str(),
            args,
            session_name,
            &readiness_path,
        ))
    }

    /// Build a re-runnable protected attach for one imported PR workspace.
    ///
    /// # Errors
    ///
    /// Returns an error when the helper, runtime, or socket cannot be verified.
    pub fn kwt_protected_attach_plan(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        request: &KwtProtectedWorktreeOpen,
        term: AttachTerm,
        cancellation: &CancellationToken,
    ) -> Result<RepairOrOpenPlan, HostError> {
        require_kwt_socket_name(request.tmux_socket_name())?;
        if request.repository().is_empty()
            || request.registration_fingerprint().is_empty()
            || request.generation().is_empty()
        {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "KWT protected worktree authority was incomplete",
            ));
        }
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "the revision-pinned KWT helper is not bundled",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let readiness_path = kwt_client_readiness_path()?;
        let readiness_staging_path = format!("{readiness_path}.tmp");
        let mut args = pinned_prefix(endpoint);
        let kwt_home = self
            .config
            .kwt_home
            .as_deref()
            .map(|path| format!("KWT_HOME={path}"));
        let mut extra_environment = vec!["KWT_TMUX_CLIENT_FEATURES=hyperlinks"];
        extra_environment.extend(kwt_home.as_deref());
        append_tmux_environment(
            &mut args,
            Some(term.environment()),
            self.config.tmux_tmpdir.as_deref(),
            &extra_environment,
        );
        args.extend(
            [
                "/bin/sh",
                "-c",
                "umask 077; /usr/bin/printf '%s\\n' \"$$\" > \"$1\" && /usr/bin/mv -T -- \"$1\" \"$2\" && shift 2 && exec \"$@\"",
                "ghosthub-protected-worktree-client",
                readiness_staging_path.as_str(),
                readiness_path.as_str(),
                helper.as_str(),
                "pr",
                "attach",
                request.path(),
                "--project",
                request.project_path(),
                "--expected-repository",
                request.repository(),
                "--expected-registration",
                request.registration_fingerprint(),
                "--expected-generation",
                request.generation(),
                "--expected-session",
                request.session_name(),
                "--expected-socket",
                request.tmux_socket_name(),
            ]
            .into_iter()
            .map(OsString::from),
        );
        Ok(RepairOrOpenPlan::worktree(
            self.local_executable.as_os_str(),
            args,
            request.session_name(),
            &readiness_path,
        ))
    }

    /// Query whether the exact client process launched by a KWT open plan is
    /// attached to tmux, returning that client's live session identity.
    ///
    /// # Errors
    ///
    /// Returns a classified error when WSL restarts, the readiness receipt is
    /// malformed, or tmux cannot be queried safely.
    pub fn kwt_client_session_identity(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        readiness_path: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<session::AttachedTmuxClient>, HostError> {
        require_kwt_client_readiness_path(readiness_path)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let receipt = self.run_scrubbed(
            endpoint,
            &[
                "/bin/sh",
                "-c",
                "if [ -s \"$1\" ]; then exec /usr/bin/cat -- \"$1\"; fi",
                "ghosthub-read-worktree-client",
                readiness_path,
            ],
            cancellation,
        )?;
        if receipt.status != 0 {
            return Err(classify_command_failure(
                receipt.status,
                &receipt.stderr,
                "read KWT client readiness",
            ));
        }
        if receipt.stdout.is_empty() {
            return Ok(None);
        }
        let client_pid = parse_kwt_client_pid(&receipt.stdout)?;
        let output = self.run_tmux_command(
            endpoint,
            cancellation,
            None,
            &[
                "-f",
                "/dev/null",
                "list-clients",
                "-F",
                CLIENT_READINESS_FORMAT,
            ],
        )?;
        if output.status != 0 {
            let stderr = String::from_utf8_lossy(&output.stderr);
            // KWT's environment probe starts an empty server that can exit
            // while this readiness query is connecting.
            if is_no_server(&stderr)
                || matches!(
                    stderr.trim(),
                    "no current target" | "server exited unexpectedly"
                )
            {
                return Ok(None);
            }
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                "query KWT tmux client readiness",
            ));
        }
        let matched = parse_kwt_client_identity(&output.stdout, client_pid)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        Ok(matched)
    }

    /// Query the exact client on a KWT-owned named tmux socket.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid socket names, runtime changes, malformed
    /// receipts, or unsafe tmux output.
    pub fn kwt_named_client_session_identity(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        readiness_path: &str,
        tmux_socket_name: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<session::AttachedTmuxClient>, HostError> {
        require_kwt_socket_name(tmux_socket_name)?;
        require_kwt_client_readiness_path(readiness_path)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let receipt = self.run_scrubbed(
            endpoint,
            &[
                "/bin/sh",
                "-c",
                "if [ -s \"$1\" ]; then exec /usr/bin/cat -- \"$1\"; fi",
                "ghosthub-read-protected-worktree-client",
                readiness_path,
            ],
            cancellation,
        )?;
        if receipt.status != 0 {
            return Err(classify_command_failure(
                receipt.status,
                &receipt.stderr,
                "read named KWT client readiness",
            ));
        }
        if receipt.stdout.is_empty() {
            return Ok(None);
        }
        let client_pid = parse_kwt_client_pid(&receipt.stdout)?;
        let output = self.run_tmux_command(
            endpoint,
            cancellation,
            Some(tmux_socket_name),
            &[
                "-f",
                "/dev/null",
                "list-clients",
                "-F",
                CLIENT_READINESS_FORMAT,
            ],
        )?;
        if output.status != 0 {
            let stderr = String::from_utf8_lossy(&output.stderr);
            // KWT's environment probe starts an empty server that can exit
            // while this readiness query is connecting.
            if is_no_server(&stderr)
                || matches!(
                    stderr.trim(),
                    "no current target" | "server exited unexpectedly"
                )
            {
                return Ok(None);
            }
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                "query named KWT tmux client readiness",
            ));
        }
        let matched = parse_kwt_client_identity(&output.stdout, client_pid)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        Ok(matched)
    }

    pub fn remove_kwt_client_readiness(
        &self,
        endpoint: &LocalEndpoint,
        readiness_path: &str,
        cancellation: &CancellationToken,
    ) {
        if require_kwt_client_readiness_path(readiness_path).is_err() {
            return;
        }
        let staging = format!("{readiness_path}.tmp");
        let _ignored = self.run_scrubbed(
            endpoint,
            &["/usr/bin/rm", "-f", "--", readiness_path, &staging],
            cancellation,
        );
    }

    /// List existing branch candidates for one freshly identified project.
    ///
    /// # Errors
    ///
    /// Returns an error when the project identity is stale, the managed helper
    /// cannot be verified, or KWT emits malformed machine-readable output.
    pub fn list_kwt_branches(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        project_path: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<KwtBranchCandidate>, HostError> {
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "the revision-pinned KWT helper is not bundled",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let output = self.run_kwt_in_directory(
            endpoint,
            &helper,
            project_path,
            &["branches", "--json"],
            cancellation,
        )?;
        if output.status != 0 {
            return Err(classify_kwt_command_failure(&output, "list KWT branches"));
        }
        self.require_runtime(endpoint, runtime, cancellation)?;
        parse_branches(&output.stdout)
            .map_err(|error| HostError::new(DiagnosticKind::MalformedOutput, error.to_string()))
    }

    /// List open pull requests through the exact managed KWT helper.
    ///
    /// # Errors
    ///
    /// Returns an error when project authority is stale, GitHub discovery
    /// fails, or KWT emits malformed machine-readable output.
    pub fn list_kwt_pull_requests(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        project_path: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<KwtPullRequest>, HostError> {
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "the revision-pinned KWT helper is not bundled",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let output = self.run_kwt_provider_in_directory(
            endpoint,
            &helper,
            project_path,
            &[
                "pr",
                "list",
                "--project",
                project_path,
                "--state",
                "open",
                "--json",
            ],
            cancellation,
        )?;
        if output.status != 0 {
            return Err(classify_kwt_command_failure(
                &output,
                "list KWT pull requests",
            ));
        }
        self.require_runtime(endpoint, runtime, cancellation)?;
        parse_pull_requests(&output.stdout)
            .map_err(|error| HostError::new(DiagnosticKind::MalformedOutput, error.to_string()))
    }

    /// Import one provider-owned pull request without starting its session.
    ///
    /// KWT owns selector parsing, GitHub access, fetch/checkout hardening, and
    /// project lifecycle serialization. The response carries the exact
    /// protected workspace and socket identity used for later attachment.
    ///
    /// # Errors
    ///
    /// Returns a classified error when KWT rejects the selector or project,
    /// the mutation times out, or the response violates the pinned contract.
    pub fn import_kwt_pull_request(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        request: &KwtPullRequestImportRequest,
        cancellation: &CancellationToken,
    ) -> Result<KwtPullRequestImport, HostError> {
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "the revision-pinned KWT helper is not bundled",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let output = self.run_kwt_mutation_in_directory(
            endpoint,
            &helper,
            request.project_path(),
            &[
                "pr",
                "import",
                request.selector(),
                "--project",
                request.project_path(),
                "--expected-repository",
                request.repository(),
                "--expected-registration",
                request.registration_fingerprint(),
                "--json",
            ],
            cancellation,
        )?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        if output.status != 0 {
            return Err(classify_kwt_command_failure(
                &output,
                "import KWT pull request",
            ));
        }
        parse_pull_request_import(&output.stdout)
            .map_err(|error| HostError::new(DiagnosticKind::MalformedOutput, error))
    }

    /// Create one KWT worktree without launching its tmux client.
    ///
    /// # Errors
    ///
    /// Returns an error when the project identity is stale, helper validation
    /// fails, or KWT rejects the requested branch operation.
    pub fn create_kwt_worktree(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        request: &KwtWorktreeCreate,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "the revision-pinned KWT helper is not bundled",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let command = request.arguments();
        self.require_runtime(endpoint, runtime, cancellation)?;
        let output = self.run_kwt_mutation_in_directory(
            endpoint,
            &helper,
            request.project_path(),
            &command,
            cancellation,
        )?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        if output.status == 0 {
            Ok(())
        } else {
            Err(classify_kwt_command_failure(&output, "create KWT worktree"))
        }
    }

    /// Inspect an exact checkout before confirming or removing it.
    ///
    /// # Errors
    /// Returns an error for a changed runtime or checkout, failed helper
    /// execution, or incomplete change inspection.
    #[allow(clippy::too_many_arguments)] // Each identity is captured before confirmation.
    pub fn kwt_worktree_has_changes(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        repository: &str,
        project_path: &str,
        worktree_path: &str,
        generation: &str,
        cancellation: &CancellationToken,
    ) -> Result<bool, HostError> {
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "the revision-pinned KWT helper is not bundled",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        let output = self.run_kwt_in_directory(
            endpoint,
            &helper,
            project_path,
            &[
                "changes",
                worktree_path,
                "--expected-repository",
                repository,
                "--expected-generation",
                generation,
                "--json",
            ],
            cancellation,
        )?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        if output.status != 0 {
            return Err(classify_kwt_command_failure(
                &output,
                "inspect worktree changes",
            ));
        }
        let inspection: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|error| HostError::new(DiagnosticKind::MalformedOutput, error.to_string()))?;
        let identity = &inspection["worktree"];
        if identity["repository"].as_str() != Some(repository)
            || identity["path"].as_str() != Some(worktree_path)
            || identity["generation"].as_str() != Some(generation)
        {
            return Err(HostError::new(
                DiagnosticKind::Transport,
                "The worktree changed. Refresh and review the removal again.",
            ));
        }
        match inspection["changes"]["state"].as_str() {
            Some("clean") => Ok(false),
            Some("modified" | "staged" | "conflicted") => Ok(true),
            _ => Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "KWT could not verify the worktree's changes. Try again.",
            )),
        }
    }

    /// Remove one exact KWT worktree while preserving its Git branch and
    /// requiring its workspace session to remain absent.
    ///
    /// KWT owns the filesystem and registry mutation. The expected generation
    /// prevents a stale inventory row from removing a replacement checkout at
    /// the same path. KWT serializes the absence guard with its session launch
    /// paths, so callers must terminate any freshly confirmed live identity
    /// before invoking this operation.
    ///
    /// # Errors
    ///
    /// Returns an error when the WSL runtime changed, helper verification
    /// fails, or KWT rejects the exact path/generation pair.
    #[allow(
        clippy::too_many_arguments,
        reason = "guarded removal keeps every independently captured authority explicit"
    )]
    pub fn remove_kwt_worktree(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        project_path: &str,
        worktree_path: &str,
        generation: &str,
        session_name: &str,
        socket_name: Option<&str>,
        force: bool,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        self.require_runtime(endpoint, runtime, cancellation)?;
        let bundle = self.config.kwt_bundle().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::ExecutableNotFound,
                "the revision-pinned KWT helper is not bundled",
            )
        })?;
        let helper = self.ensure_kwt_helper(endpoint, runtime, bundle, cancellation)?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        let mut command = vec![
            "remove".to_owned(),
            "--if-generation".to_owned(),
            generation.to_owned(),
            "--if-session-name".to_owned(),
            session_name.to_owned(),
            "--if-session-absent".to_owned(),
        ];
        if force {
            command.push("--force".to_owned());
        }
        if socket_name.is_none()
            && let Some(socket_directory) = self.config.tmux_tmpdir.as_deref()
        {
            command.extend([
                "--if-session-socket-directory".to_owned(),
                socket_directory.to_owned(),
            ]);
        }
        if let Some(socket_name) = socket_name {
            require_kwt_socket_name(socket_name)?;
            command.extend([
                "--if-session-socket-name".to_owned(),
                socket_name.to_owned(),
            ]);
        }
        command.push(worktree_path.to_owned());
        let command = command.iter().map(String::as_str).collect::<Vec<_>>();
        let output = self.run_kwt_mutation_in_directory(
            endpoint,
            &helper,
            project_path,
            &command,
            cancellation,
        )?;
        self.require_runtime(endpoint, runtime, cancellation)?;
        if output.status == 0 {
            Ok(())
        } else {
            Err(classify_kwt_command_failure(&output, "remove KWT worktree"))
        }
    }

    fn run_kwt_in_directory(
        &self,
        endpoint: &LocalEndpoint,
        helper: &str,
        directory: &str,
        command: &[&str],
        cancellation: &CancellationToken,
    ) -> Result<CommandOutput, HostError> {
        self.run_kwt_in_directory_with_timeout(
            endpoint,
            helper,
            directory,
            command,
            cancellation,
            COMMAND_TIMEOUT,
        )
    }

    fn run_kwt_provider_in_directory(
        &self,
        endpoint: &LocalEndpoint,
        helper: &str,
        directory: &str,
        command: &[&str],
        cancellation: &CancellationToken,
    ) -> Result<CommandOutput, HostError> {
        self.run_kwt_in_directory_with_timeout(
            endpoint,
            helper,
            directory,
            command,
            cancellation,
            KWT_PROVIDER_TIMEOUT,
        )
    }

    fn run_kwt_in_directory_with_timeout(
        &self,
        endpoint: &LocalEndpoint,
        helper: &str,
        directory: &str,
        command: &[&str],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> Result<CommandOutput, HostError> {
        let mut args = pinned_prefix(endpoint);
        append_scrubbed_environment(&mut args);
        args.push(OsString::from("--chdir"));
        args.push(OsString::from(directory));
        if let Some(path) = self.config.tmux_tmpdir.as_deref() {
            args.push(OsString::from(format!("TMUX_TMPDIR={path}")));
        }
        if let Some(path) = self.config.kwt_home.as_deref() {
            args.push(OsString::from(format!("KWT_HOME={path}")));
        }
        args.push(OsString::from(helper));
        args.extend(command.iter().map(OsString::from));
        self.run_with_timeout(&args, cancellation, timeout)
    }

    fn run_kwt_mutation_in_directory(
        &self,
        endpoint: &LocalEndpoint,
        helper: &str,
        directory: &str,
        command: &[&str],
        cancellation: &CancellationToken,
    ) -> Result<CommandOutput, HostError> {
        let mut args = pinned_prefix(endpoint);
        append_scrubbed_environment(&mut args);
        args.push(OsString::from("--chdir"));
        args.push(OsString::from(directory));
        if let Some(path) = self.config.tmux_tmpdir.as_deref() {
            args.push(OsString::from(format!("TMUX_TMPDIR={path}")));
        }
        if let Some(path) = self.config.kwt_home.as_deref() {
            args.push(OsString::from(format!("KWT_HOME={path}")));
        }
        args.push(OsString::from(helper));
        args.extend(command.iter().map(OsString::from));
        self.run_with_timeout(&args, cancellation, KWT_MUTATION_TIMEOUT)
    }

    fn run_scrubbed(
        &self,
        endpoint: &LocalEndpoint,
        command: &[&str],
        cancellation: &CancellationToken,
    ) -> Result<CommandOutput, HostError> {
        self.run_scrubbed_with_timeout(endpoint, command, cancellation, COMMAND_TIMEOUT)
    }

    fn run_scrubbed_with_timeout(
        &self,
        endpoint: &LocalEndpoint,
        command: &[&str],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> Result<CommandOutput, HostError> {
        let mut args = pinned_prefix(endpoint);
        let kwt_home = self
            .config
            .kwt_home
            .as_deref()
            .map(|path| format!("KWT_HOME={path}"));
        let extra_environment = kwt_home.as_deref().into_iter().collect::<Vec<_>>();
        append_tmux_environment(
            &mut args,
            None,
            self.config.tmux_tmpdir.as_deref(),
            &extra_environment,
        );
        args.extend(command.iter().map(OsString::from));
        self.runner
            .run(
                self.local_executable.as_os_str(),
                &args,
                cancellation,
                timeout,
            )
            .map_err(|error| classify_runner_error(&error))
    }

    fn run_scrubbed_with_input(
        &self,
        endpoint: &LocalEndpoint,
        command: &[&str],
        input: &[u8],
        cancellation: &CancellationToken,
    ) -> Result<CommandOutput, HostError> {
        self.run_scrubbed_with_input_and_timeout(
            endpoint,
            command,
            input,
            cancellation,
            COMMAND_TIMEOUT,
        )
    }

    fn run_scrubbed_with_input_and_timeout(
        &self,
        endpoint: &LocalEndpoint,
        command: &[&str],
        input: &[u8],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> Result<CommandOutput, HostError> {
        let mut args = pinned_prefix(endpoint);
        let kwt_home = self
            .config
            .kwt_home
            .as_deref()
            .map(|path| format!("KWT_HOME={path}"));
        let extra_environment = kwt_home.as_deref().into_iter().collect::<Vec<_>>();
        append_tmux_environment(
            &mut args,
            None,
            self.config.tmux_tmpdir.as_deref(),
            &extra_environment,
        );
        args.extend(command.iter().map(OsString::from));
        self.runner
            .run_with_input(
                self.local_executable.as_os_str(),
                &args,
                input,
                cancellation,
                timeout,
            )
            .map_err(|error| classify_runner_error(&error))
    }

    /// Resolve the exact local Linux runtime and discover its tmux inventory.
    ///
    /// # Errors
    ///
    /// Returns a classified error for transport, executable, permission,
    /// unsupported runtime, or malformed-output failures.
    pub fn discover<A: AdmissionAttacher>(&self, attacher: &A) -> Result<HostSnapshot, HostError> {
        self.discover_with_cancel(attacher, &CancellationToken::new())
    }

    /// Discover inventory with cooperative cancellation for superseded reads.
    ///
    /// # Errors
    ///
    /// Returns a classified transport error when cancelled or timed out.
    pub fn discover_with_cancel<A: AdmissionAttacher>(
        &self,
        attacher: &A,
        cancellation: &CancellationToken,
    ) -> Result<HostSnapshot, HostError> {
        let endpoint = self.resolve_endpoint(cancellation)?;
        let mut runtime = self.resolve_runtime(&endpoint, cancellation)?;
        for _attempt in 0..DISCOVERY_ATTEMPTS {
            let creation_term = self.verify_tmux(&endpoint, &runtime, attacher, cancellation)?;
            let mut sessions = self.discover_sessions(&endpoint, cancellation)?;
            let herdr = self.discover_herdr(&endpoint, cancellation);
            let herdr_core = self.discover_herdr_core(&endpoint, cancellation);
            let zellij = self.discover_zellij(&endpoint, cancellation);
            let observed_runtime = self.resolve_runtime(&endpoint, cancellation)?;
            if runtime == observed_runtime {
                if !sessions.is_empty()
                    && let Ok(output) = self.run_tmux_command(
                        &endpoint,
                        cancellation,
                        None,
                        &[
                            "-f",
                            "/dev/null",
                            "list-panes",
                            "-a",
                            "-F",
                            session::AGENT_PANE_FORMAT,
                        ],
                    )
                    && output.status == 0
                {
                    session::apply_agent_activity(&mut sessions, &output.stdout);
                }
                return Ok(HostSnapshot {
                    endpoint,
                    runtime,
                    creation_term,
                    sessions,
                    herdr: Box::new(herdr),
                    herdr_core: Box::new(herdr_core),
                    zellij: Box::new(zellij),
                });
            }
            runtime = observed_runtime;
        }
        Err(HostError::new(
            DiagnosticKind::Transport,
            "Local host restarted during tmux discovery",
        ))
    }

    /// Build an attach-only plan for a discovered session.
    pub fn attach_plan(&self, endpoint: &LocalEndpoint, session: &DiscoveredSession) -> AttachPlan {
        self.attach_plan_with_term(endpoint, session, AttachTerm::Xterm256Color)
    }

    /// Build an attach-only plan with an explicit terminal capability level.
    pub fn attach_plan_with_term(
        &self,
        endpoint: &LocalEndpoint,
        session: &DiscoveredSession,
        term: AttachTerm,
    ) -> AttachPlan {
        self.attach_identity_plan_with_term(
            endpoint,
            session.name(),
            session.identity(),
            None,
            term,
            None,
        )
    }

    /// Build an attach-only plan that records the attached client's stable
    /// identity to a receipt file once tmux attaches.
    ///
    /// # Errors
    /// Returns an error if a random receipt path cannot be generated.
    pub fn attach_plan_with_receipt(
        &self,
        endpoint: &LocalEndpoint,
        session: &DiscoveredSession,
        term: AttachTerm,
    ) -> Result<(AttachPlan, CreationReceipt), HostError> {
        let receipt = creation_identity_receipt()?;
        let plan = self.attach_identity_plan_with_term(
            endpoint,
            session.name(),
            session.identity(),
            None,
            term,
            Some(&receipt),
        );
        Ok((plan, receipt))
    }

    /// Build an attach-only plan for a freshly captured tmux endpoint.
    #[must_use]
    pub fn attach_live_session_plan_with_term(
        &self,
        target: &LiveSessionTarget,
        term: AttachTerm,
    ) -> AttachPlan {
        self.attach_identity_plan_with_term(
            target.endpoint(),
            target.name(),
            target.identity(),
            target.socket_name(),
            term,
            None,
        )
    }

    /// Build an attach-only plan for a freshly captured tmux endpoint that also
    /// records the attached client's stable identity to a receipt file.
    ///
    /// # Errors
    /// Returns an error if a random receipt path cannot be generated.
    pub fn attach_live_session_plan_with_receipt(
        &self,
        target: &LiveSessionTarget,
        term: AttachTerm,
    ) -> Result<(AttachPlan, CreationReceipt), HostError> {
        let receipt = creation_identity_receipt()?;
        let plan = self.attach_identity_plan_with_term(
            target.endpoint(),
            target.name(),
            target.identity(),
            target.socket_name(),
            term,
            Some(&receipt),
        );
        Ok((plan, receipt))
    }

    fn attach_identity_plan_with_term(
        &self,
        endpoint: &LocalEndpoint,
        name: &str,
        identity: &SessionIdentity,
        socket_name: Option<&str>,
        term: AttachTerm,
        receipt: Option<&CreationReceipt>,
    ) -> AttachPlan {
        let mut args = pinned_prefix(endpoint);
        append_tmux_environment(
            &mut args,
            Some(term.environment()),
            socket_name
                .is_none()
                .then_some(self.config.tmux_tmpdir.as_deref())
                .flatten(),
            &[],
        );
        args.push(OsString::from(&self.config.tmux_binary));
        args.extend(["-T", "hyperlinks"].into_iter().map(OsString::from));
        if let Some(socket_name) = socket_name {
            args.extend([OsString::from("-L"), OsString::from(socket_name)]);
        }
        let target = format!("={}:", identity.session_id());
        let mut condition = String::from("#{&&:");
        condition.push_str(&tmux_identity_equals(
            "pid",
            &identity.server_pid().to_string(),
        ));
        condition.push_str(",#{&&:");
        condition.push_str(&tmux_identity_equals("session_id", identity.session_id()));
        condition.push(',');
        condition.push_str(&tmux_identity_equals(
            "session_created",
            &identity.created_at().to_string(),
        ));
        condition.push_str("}}");
        let attach = format!("attach-session -E -t ={}", identity.session_id());
        args.extend([
            OsString::from("if-shell"),
            OsString::from("-F"),
            OsString::from("-t"),
            OsString::from(target),
            OsString::from(condition),
            OsString::from(attach),
            OsString::from(format!("display-message -p {IDENTITY_MISMATCH_MARKER}")),
        ]);
        if let Some(receipt) = receipt {
            args.extend([
                OsString::from(";"),
                OsString::from("run-shell"),
                OsString::from("-b"),
                OsString::from(attach_receipt_command(receipt)),
            ]);
        }

        AttachPlan::attach_only(
            self.local_executable.as_os_str(),
            args,
            name,
            identity.clone(),
        )
    }

    /// Build an attach-only plan for one exact running Herdr session.
    #[must_use]
    pub fn herdr_attach_plan(
        &self,
        endpoint: &LocalEndpoint,
        executable: &str,
        session: &HerdrSessionRecord,
        term: AttachTerm,
    ) -> HerdrAttachPlan {
        let mut args = pinned_prefix(endpoint);
        append_herdr_environment(&mut args);
        args.push(OsString::from(term.environment()));
        args.extend(
            [executable, "session", "attach", session.name()]
                .into_iter()
                .map(OsString::from),
        );
        HerdrAttachPlan::attach_only(self.local_executable.as_os_str(), args)
    }

    /// Build an attach-only plan for one live Herdr Core terminal (`herdr-core attach <addr>`).
    ///
    /// # Errors
    ///
    /// Rejects addresses that are not valid local Herdr Core terminal addresses.
    pub fn herdr_core_attach_plan(
        &self,
        endpoint: &LocalEndpoint,
        executable: &str,
        address: &str,
        term: AttachTerm,
    ) -> Result<HerdrCorePlan, HostError> {
        if !herdr_core::is_terminal_address(address) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid Herdr terminal address.",
            ));
        }
        let mut args = pinned_prefix(endpoint);
        append_herdr_environment(&mut args);
        args.push(OsString::from(term.environment()));
        args.extend(
            [executable, "attach", address]
                .into_iter()
                .map(OsString::from),
        );
        Ok(HerdrCorePlan::attach_only(
            self.local_executable.as_os_str(),
            args,
        ))
    }

    /// Build a non-interactive `herdr-core connect` event stream plan for live
    /// desktop tab layout updates.
    #[must_use]
    pub fn herdr_core_control_plan(
        &self,
        endpoint: &LocalEndpoint,
        executable: &str,
    ) -> HerdrCorePlan {
        let mut args = pinned_prefix(endpoint);
        args.extend(
            [
                "/bin/sh".to_owned(),
                "-lc".to_owned(),
                herdr_core::control_script(executable),
            ]
            .into_iter()
            .map(OsString::from),
        );
        HerdrCorePlan::attach_only(self.local_executable.as_os_str(), args)
    }

    /// Confirm that the local Linux or WSL runtime has not restarted since
    /// `expected` was captured.
    ///
    /// # Errors
    ///
    /// Returns a classified transport error if the runtime identity probe fails
    /// or no longer matches `expected`.
    pub fn verify_runtime(
        &self,
        endpoint: &LocalEndpoint,
        expected: &LinuxRuntimeIdentity,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        self.require_runtime(endpoint, expected, cancellation)
    }

    /// Re-list Herdr Core terminals and desktop tabs on the given local
    /// endpoint after confirming the runtime has not restarted since
    /// `expected_runtime`.
    #[must_use]
    pub fn refresh_herdr_core(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        cancellation: &CancellationToken,
    ) -> HerdrCoreInventory {
        if let Err(error) = self.require_runtime(endpoint, expected_runtime, cancellation) {
            return HerdrCoreInventory::Failed(error);
        }
        let inventory = self.discover_herdr_core(endpoint, cancellation);
        if let Err(error) = self.require_runtime(endpoint, expected_runtime, cancellation) {
            return HerdrCoreInventory::Failed(error);
        }
        inventory
    }

    /// Build an attach-only plan for one freshly discovered active Zellij session.
    ///
    /// # Errors
    ///
    /// Rejects a name that Zellij cannot parse as an exact attach target.
    pub fn zellij_attach_plan(
        &self,
        endpoint: &LocalEndpoint,
        executable: &str,
        session: &ZellijSessionRecord,
        term: AttachTerm,
    ) -> Result<ZellijAttachPlan, HostError> {
        let name = session.attach_name().map_err(|error| {
            HostError::new(DiagnosticKind::UnsupportedEnvironment, error.to_string())
        })?;
        let mut args = pinned_prefix(endpoint);
        append_zellij_environment(&mut args);
        args.push(OsString::from(term.environment()));
        args.extend([executable, "attach", name].into_iter().map(OsString::from));
        Ok(ZellijAttachPlan::attach_only(
            self.local_executable.as_os_str(),
            args,
        ))
    }

    /// Build one non-repeatable Zellij session creation client.
    #[must_use]
    pub fn zellij_launch_once(
        &self,
        endpoint: &LocalEndpoint,
        executable: &str,
        name: ZellijSessionName,
        term: AttachTerm,
    ) -> ZellijLaunchOnce {
        let mut args = pinned_prefix(endpoint);
        append_zellij_environment(&mut args);
        args.push(OsString::from(term.environment()));
        args.push(OsString::from(executable));
        args.push(OsString::from(format!("--session={}", name.as_str())));
        ZellijLaunchOnce::create(self.local_executable.as_os_str(), args, name)
    }

    /// Revalidate and kill one exact active Zellij session.
    ///
    /// Zellij does not expose a stable session generation, so an exact
    /// same-name replacement remains a documented backend limitation. The
    /// runtime, executable, and active inventory are checked immediately
    /// before the destructive command.
    ///
    /// # Errors
    ///
    /// Returns a classified error when the local runtime, Zellij executable, or
    /// active session no longer matches confirmation, or when the direct kill
    /// command fails.
    pub fn kill_zellij_session(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        expected_executable: &str,
        name: &str,
        cancellation: &CancellationToken,
        before_mutation: impl FnOnce(),
    ) -> Result<(), HostError> {
        self.validate_current_zellij_target(
            endpoint,
            expected_runtime,
            expected_executable,
            name,
            cancellation,
        )?;
        before_mutation();
        self.validate_current_zellij_target(
            endpoint,
            expected_runtime,
            expected_executable,
            name,
            cancellation,
        )?;

        let mut args = pinned_prefix(endpoint);
        append_zellij_environment(&mut args);
        args.extend(
            [expected_executable, "kill-session", "--", name]
                .into_iter()
                .map(OsString::from),
        );
        let output = self.run(&args, cancellation)?;
        if output.status != 0 {
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                "kill Zellij session",
            ));
        }
        self.require_runtime(endpoint, expected_runtime, cancellation)
    }

    fn validate_current_zellij_target(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        expected_executable: &str,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        let (executable, sessions) = match self.discover_zellij(endpoint, cancellation) {
            ZellijInventory::Available {
                executable,
                sessions,
            } => (executable, sessions),
            ZellijInventory::Unavailable => {
                return Err(HostError::new(
                    DiagnosticKind::ExecutableNotFound,
                    "Zellij is unavailable on this host",
                ));
            }
            ZellijInventory::Failed(error) => return Err(error),
        };
        if executable != expected_executable {
            return Err(HostError::new(
                DiagnosticKind::Transport,
                "the Zellij executable changed after kill confirmation",
            ));
        }
        if !sessions.iter().any(|session| session.name() == name) {
            return Err(HostError::new(
                DiagnosticKind::Transport,
                format!("Zellij session ‘{name}’ is no longer active"),
            ));
        }
        self.require_runtime(endpoint, expected_runtime, cancellation)
    }

    /// Build one Herdr launch-or-attach client. The returned authority is
    /// consumed by the terminal launcher and cannot be retried.
    #[must_use]
    pub fn herdr_launch_once(
        &self,
        endpoint: &LocalEndpoint,
        executable: &str,
        name: HerdrLaunchTarget,
        is_default: bool,
        term: AttachTerm,
    ) -> HerdrLaunchOnce {
        let mut args = pinned_prefix(endpoint);
        append_herdr_environment(&mut args);
        args.push(OsString::from(term.environment()));
        args.push(OsString::from(executable));
        if !is_default {
            args.push(OsString::from("--session"));
            args.push(OsString::from(name.as_str()));
        }
        HerdrLaunchOnce::launch_or_attach(self.local_executable.as_os_str(), args, name)
    }

    /// Revalidate and execute one confirmed destructive Herdr lifecycle action.
    ///
    /// The current runtime, executable, default role, state, and configuration
    /// paths are captured immediately before mutation. Herdr does not expose a
    /// stable generation identity, so replacement that preserves all of those
    /// fields remains an accepted backend limitation.
    ///
    /// # Errors
    ///
    /// Returns a classified error when the endpoint changed, the current
    /// record no longer matches the confirmation, or Herdr rejects the action.
    pub fn mutate_herdr_session(
        &self,
        expected_host: (&LocalEndpoint, &LinuxRuntimeIdentity),
        expected_executable: &str,
        confirmed: &HerdrSessionRecord,
        action: HerdrLifecycleAction,
        cancellation: &CancellationToken,
        before_mutation: impl FnOnce(),
    ) -> Result<HerdrSessionRecord, HostError> {
        let (endpoint, expected_runtime) = expected_host;
        self.validate_current_herdr_lifecycle_target(
            endpoint,
            expected_runtime,
            expected_executable,
            confirmed,
            action,
            cancellation,
        )?;

        before_mutation();

        self.validate_current_herdr_lifecycle_target(
            endpoint,
            expected_runtime,
            expected_executable,
            confirmed,
            action,
            cancellation,
        )?;
        self.require_runtime(endpoint, expected_runtime, cancellation)?;

        let mut args = pinned_prefix(endpoint);
        append_herdr_environment(&mut args);
        args.extend(
            [
                expected_executable,
                "session",
                action.command(),
                confirmed.name(),
                "--json",
            ]
            .into_iter()
            .map(OsString::from),
        );
        let output = self.run(&args, cancellation)?;
        if output.status != 0 {
            return Err(HostError::new(
                if output.status == 127 {
                    DiagnosticKind::ExecutableNotFound
                } else {
                    DiagnosticKind::Transport
                },
                herdr::lifecycle_error(&output.stdout, &output.stderr),
            ));
        }
        let record = herdr::parse_lifecycle(action, &output.stdout)
            .map_err(|detail| HostError::new(DiagnosticKind::MalformedOutput, detail))?;
        validate_herdr_lifecycle_response(confirmed, &record, action)?;
        let observed_runtime = self.resolve_runtime(endpoint, cancellation)?;
        if &observed_runtime != expected_runtime {
            return Err(HostError::new(
                DiagnosticKind::Transport,
                "WSL changed during the Herdr lifecycle action",
            ));
        }
        Ok(record)
    }

    fn validate_current_herdr_lifecycle_target(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        expected_executable: &str,
        confirmed: &HerdrSessionRecord,
        action: HerdrLifecycleAction,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        let (executable, sessions) = match self.discover_herdr(endpoint, cancellation) {
            HerdrInventory::Available {
                executable,
                sessions,
                ..
            } => (executable, sessions),
            HerdrInventory::Unavailable => {
                return Err(HostError::new(
                    DiagnosticKind::ExecutableNotFound,
                    "Herdr is unavailable on this host",
                ));
            }
            HerdrInventory::Failed(error) => return Err(error),
        };
        if executable != expected_executable {
            return Err(HostError::new(
                DiagnosticKind::Transport,
                "the Herdr executable changed after lifecycle confirmation",
            ));
        }
        let current = sessions
            .iter()
            .find(|session| session.name() == confirmed.name())
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::Transport,
                    format!("Herdr session {} no longer exists", confirmed.name()),
                )
            })?;
        validate_herdr_lifecycle_target(confirmed, current, action)
    }

    /// Build one atomic local create-or-attach client for an already verified
    /// local endpoint. The returned authority cannot be cloned and must be
    /// consumed by the terminal launcher.
    ///
    /// # Errors
    ///
    /// Returns an error when this endpoint and runtime lack fresh admission,
    /// or when a collision-resistant identity marker cannot be generated for
    /// the ordinary client's tmux-side identity report.
    pub fn create_once(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        name: SessionName,
    ) -> Result<(CreateOnce, CreationReceipt, AttachTerm), HostError> {
        let term = self
            .verified_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|verified| {
                admission_matches(&verified.endpoint, &verified.runtime, endpoint, runtime)
            })
            .map(|verified| verified.creation_term)
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::UnsupportedEnvironment,
                    "tmux creation requires fresh admission for this local runtime",
                )
            })?;
        let (authority, receipt) = self.create_once_with_term(endpoint, name, term)?;
        Ok((authority, receipt, term))
    }

    fn create_once_with_term(
        &self,
        endpoint: &LocalEndpoint,
        name: SessionName,
        term: AttachTerm,
    ) -> Result<(CreateOnce, CreationReceipt), HostError> {
        let receipt = creation_identity_receipt()?;
        let mut args = pinned_prefix(endpoint);
        append_tmux_environment(
            &mut args,
            Some(term.environment()),
            self.config.tmux_tmpdir.as_deref(),
            &[],
        );
        args.push(OsString::from(&self.config.tmux_binary));
        args.extend(["-T", "hyperlinks"].into_iter().map(OsString::from));
        args.extend(
            ["new-session", "-A", "-E", "-s"]
                .into_iter()
                .map(OsString::from),
        );
        args.push(OsString::from(name.as_str()));
        args.extend([";", "run-shell", "-b"].into_iter().map(OsString::from));
        args.push(OsString::from(creation_receipt_command(&receipt)));
        Ok((
            CreateOnce::atomic(self.local_executable.as_os_str(), args, name),
            receipt,
        ))
    }

    /// Read the exact identity written by the consumed create-or-attach
    /// command queue without sending internal framing through `ConPTY`.
    ///
    /// # Errors
    ///
    /// Returns an error when the receipt is absent, malformed, or cannot be
    /// read before the bounded creation deadline.
    pub fn wait_for_creation_identity(
        &self,
        endpoint: &LocalEndpoint,
        receipt: &CreationReceipt,
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> Result<session::AttachedTmuxClient, HostError> {
        let deadline = Instant::now() + timeout;
        loop {
            if cancellation.is_cancelled() {
                self.remove_creation_receipt(endpoint, receipt);
                return Err(HostError::new(
                    DiagnosticKind::Transport,
                    "tmux creation identity wait was cancelled",
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.remove_creation_receipt(endpoint, receipt);
                return Err(HostError::new(
                    DiagnosticKind::Timeout,
                    "timed out waiting for the ordinary tmux client identity",
                ));
            }
            if let Some(client) = self.try_read_creation_receipt(
                endpoint,
                receipt,
                cancellation,
                remaining.min(COMMAND_TIMEOUT),
            )? {
                return Ok(client);
            }
            if cancellation.wait_cancelled(Duration::from_millis(20)) {
                self.remove_creation_receipt(endpoint, receipt);
                return Err(HostError::new(
                    DiagnosticKind::Transport,
                    "tmux creation identity wait was cancelled",
                ));
            }
        }
    }

    /// Perform one non-looping read of a tmux client identity receipt, removing
    /// the receipt file if present or unreadable.
    ///
    /// # Errors
    /// Returns an error when the read command fails for a reason other than
    /// the receipt not existing yet, or when the receipt is malformed.
    pub fn try_read_creation_receipt(
        &self,
        endpoint: &LocalEndpoint,
        receipt: &CreationReceipt,
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> Result<Option<session::AttachedTmuxClient>, HostError> {
        let mut args = pinned_prefix(endpoint);
        args.extend(
            [
                "/usr/bin/env",
                "LC_ALL=C",
                "/usr/bin/cat",
                "--",
                receipt.path.as_str(),
            ]
            .into_iter()
            .map(OsString::from),
        );
        let output = self
            .runner
            .run(
                self.local_executable.as_os_str(),
                &args,
                cancellation,
                timeout,
            )
            .map_err(|error| {
                HostError::new(
                    if error.kind() == std::io::ErrorKind::TimedOut {
                        DiagnosticKind::Timeout
                    } else {
                        DiagnosticKind::Transport
                    },
                    error.to_string(),
                )
            })?;
        if output.status == 0 {
            self.remove_creation_receipt(endpoint, receipt);
            return parse_creation_receipt(&output.stdout).map(Some);
        }
        if !is_missing_creation_receipt(&output.stderr) {
            self.remove_creation_receipt(endpoint, receipt);
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                "read tmux creation identity",
            ));
        }
        Ok(None)
    }

    pub fn remove_creation_receipt(&self, endpoint: &LocalEndpoint, receipt: &CreationReceipt) {
        let mut args = pinned_prefix(endpoint);
        args.extend(
            [
                "/usr/bin/rm",
                "-f",
                "--",
                receipt.path.as_str(),
                receipt.staging_path.as_str(),
            ]
            .into_iter()
            .map(OsString::from),
        );
        let _ignored = self.runner.run(
            self.local_executable.as_os_str(),
            &args,
            &CancellationToken::new(),
            CLEANUP_COMMAND_TIMEOUT,
        );
    }

    /// Capture the exact inventory after a one-shot create client has started,
    /// without rerunning admission or creation.
    ///
    /// # Errors
    ///
    /// Returns a classified error when inventory cannot be read or the WSL
    /// runtime changed across the creation boundary.
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserves each non-tmux backend inventory snapshot across tmux creation."
    )]
    pub fn discover_after_create(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        creation_term: AttachTerm,
        herdr: &HerdrInventory,
        herdr_core: &HerdrCoreInventory,
        zellij: &ZellijInventory,
        cancellation: &CancellationToken,
    ) -> Result<HostSnapshot, HostError> {
        let sessions = self.discover_sessions(endpoint, cancellation)?;
        let observed_runtime = self.resolve_runtime(endpoint, cancellation)?;
        if &observed_runtime != runtime {
            return Err(HostError::new(
                DiagnosticKind::Transport,
                "Local host restarted while creating the tmux session",
            ));
        }
        Ok(HostSnapshot {
            endpoint: endpoint.clone(),
            runtime: observed_runtime,
            creation_term,
            sessions,
            herdr: Box::new(herdr.clone()),
            herdr_core: Box::new(herdr_core.clone()),
            zellij: Box::new(zellij.clone()),
        })
    }

    /// Capture fresh destructive authority for one exact session.
    ///
    /// This deliberately does not accept a cached `SessionIdentity`. The WSL
    /// runtime is checked on both sides of the tmux query so a distro restart
    /// cannot launder an old inventory row into a confirmation.
    ///
    /// # Errors
    ///
    /// Returns a classified error when the runtime changed, the session is no
    /// longer running, or tmux returned an invalid identity.
    pub fn capture_live_session(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<LiveSessionTarget, HostError> {
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        let sessions = self.discover_sessions(endpoint, cancellation)?;
        let session = sessions
            .into_iter()
            .find(|session| session.name() == name)
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::Transport,
                    format!("Session ‘{name}’ is no longer running. Refresh before trying again."),
                )
            })?;
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        Ok(LiveSessionTarget {
            endpoint: endpoint.clone(),
            runtime: expected_runtime.clone(),
            name: session.name().to_owned(),
            socket_name: None,
            identity: session.identity().clone(),
        })
    }

    /// Capture fresh destructive authority on one exact named tmux socket.
    ///
    /// # Errors
    ///
    /// Returns a classified error when the protected socket, session, or WSL
    /// runtime changed while authority was being captured.
    pub fn capture_live_session_on_socket(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        socket_name: &str,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<LiveSessionTarget, HostError> {
        require_kwt_socket_name(socket_name)?;
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        let sessions = self.discover_sessions_on_socket(endpoint, socket_name, cancellation)?;
        let session = sessions
            .into_iter()
            .find(|session| session.name() == name)
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::Transport,
                    format!("Session ‘{name}’ is no longer running. Refresh before trying again."),
                )
            })?;
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        Ok(LiveSessionTarget {
            endpoint: endpoint.clone(),
            runtime: expected_runtime.clone(),
            name: session.name().to_owned(),
            socket_name: Some(socket_name.to_owned()),
            identity: session.identity().clone(),
        })
    }

    /// Check whether one exact tmux session name is currently present.
    ///
    /// The WSL runtime is checked on both sides so a restart cannot turn an
    /// absence observation into authority over a replacement environment.
    ///
    /// # Errors
    ///
    /// Returns a classified discovery or runtime error.
    pub fn session_is_running(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<bool, HostError> {
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        let running = self
            .discover_sessions(endpoint, cancellation)?
            .iter()
            .any(|session| session.name() == name);
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        Ok(running)
    }

    /// Find one exact running session on a protected named tmux socket.
    ///
    /// Returns `Ok(None)` when the socket server or session is not running.
    ///
    /// # Errors
    ///
    /// Returns a classified discovery or runtime error.
    pub fn find_live_session_on_socket(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        socket_name: &str,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<DiscoveredSession>, HostError> {
        require_kwt_socket_name(socket_name)?;
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        let session = self
            .discover_sessions_on_socket(endpoint, socket_name, cancellation)?
            .into_iter()
            .find(|session| session.name() == name);
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        Ok(session)
    }

    /// Check one exact session on a protected named tmux socket.
    ///
    /// # Errors
    ///
    /// Returns a classified discovery or runtime error.
    pub fn session_is_running_on_socket(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        socket_name: &str,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<bool, HostError> {
        self.find_live_session_on_socket(
            endpoint,
            expected_runtime,
            socket_name,
            name,
            cancellation,
        )
        .map(|session| session.is_some())
    }

    /// Kill the exact session identity captured immediately before user
    /// confirmation.
    ///
    /// Tmux evaluates all three identity fields and performs the kill in one
    /// server-side command. A replaced session is never destroyed.
    ///
    /// # Errors
    ///
    /// Returns an error when the WSL runtime changed, the session disappeared,
    /// its identity no longer matches, or tmux could not execute the command.
    pub fn kill_live_session(
        &self,
        target: &LiveSessionTarget,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        self.require_runtime(&target.endpoint, &target.runtime, cancellation)?;
        let identity = &target.identity;
        let tmux_target = format!("={}:", identity.session_id());
        let condition = tmux_identity_condition(identity);
        let kill = format!("kill-session -t ={}", identity.session_id());
        let mismatch = format!("display-message -p {KILL_IDENTITY_MISMATCH_MARKER}");
        let mut tmux_args = vec!["-f", "/dev/null"];
        tmux_args.extend([
            "if-shell",
            "-F",
            "-t",
            tmux_target.as_str(),
            condition.as_str(),
            kill.as_str(),
            mismatch.as_str(),
        ]);
        let output = self.run_tmux_command(
            &target.endpoint,
            cancellation,
            target.socket_name(),
            &tmux_args,
        )?;
        if output.status != 0 {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if is_no_server(&stderr) || is_missing_session(&stderr) {
                let sessions = if let Some(socket_name) = target.socket_name() {
                    self.discover_sessions_on_socket(&target.endpoint, socket_name, cancellation)?
                } else {
                    self.discover_sessions(&target.endpoint, cancellation)?
                };
                self.require_runtime(&target.endpoint, &target.runtime, cancellation)?;
                if sessions.iter().any(|session| {
                    session.name() == target.name && session.identity() != &target.identity
                }) {
                    return Err(session_replaced_after_confirmation(&target.name));
                }
            }
            return Err(classify_session_command_failure(
                output.status,
                &output.stderr,
                &target.name,
                "kill",
            ));
        }
        if String::from_utf8_lossy(&output.stdout).contains(KILL_IDENTITY_MISMATCH_MARKER) {
            return Err(session_replaced_after_confirmation(&target.name));
        }
        Ok(())
    }

    /// Rename the reviewed default-server session without detaching its clients.
    ///
    /// # Errors
    /// Returns an error if the runtime or session changed, or the name is in use.
    pub fn rename_live_session(
        &self,
        snapshot: &HostSnapshot,
        session: &DiscoveredSession,
        name: &SessionName,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        self.require_runtime(snapshot.endpoint(), snapshot.runtime(), cancellation)?;
        let arguments = crate::rename::arguments(session, name, KILL_IDENTITY_MISMATCH_MARKER);
        let args: Vec<_> = arguments.iter().map(String::as_str).collect();
        let output = self.run_tmux_command(snapshot.endpoint(), cancellation, None, &args)?;
        if output.status != 0 {
            return Err(classify_session_command_failure(
                output.status,
                &output.stderr,
                session.name(),
                "rename",
            ));
        }
        if String::from_utf8_lossy(&output.stdout).contains(KILL_IDENTITY_MISMATCH_MARKER) {
            return Err(HostError::new(
                DiagnosticKind::Transport,
                "The session changed. Refresh the host and try again.",
            ));
        }
        Ok(())
    }

    /// Split the active pane of one live tmux session in `direction`,
    /// verifying the attached client's stable identity, displayed session, and
    /// active pane atomically before mutating tmux.
    ///
    /// # Errors
    /// Returns an error if the runtime, socket, client, session, or pane
    /// changed, or if tmux refuses the split.
    #[allow(clippy::too_many_arguments)]
    pub fn split_tmux_pane(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        socket_name: Option<&str>,
        session_name: &str,
        expected_session: &SessionIdentity,
        expected_client: &session::TmuxClientIdentity,
        direction: crate::PaneSplitDirection,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        if session_name.is_empty() || session_name.chars().any(char::is_control) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid tmux session name for pane split",
            ));
        }
        crate::split::validate_split_identities(expected_session, expected_client)?;
        if let Some(socket) = socket_name {
            require_kwt_socket_name(socket)?;
        }
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        let probe = self.run_tmux_command(
            endpoint,
            cancellation,
            socket_name,
            &[
                "-f",
                "/dev/null",
                "list-clients",
                "-F",
                crate::split::CLIENT_PROBE_FORMAT,
            ],
        )?;
        if probe.status != 0 {
            return Err(classify_session_command_failure(
                probe.status,
                &probe.stderr,
                session_name,
                "split",
            ));
        }
        let pane_id = crate::split::parse_attached_client_pane(
            &probe.stdout,
            expected_session,
            expected_client,
        )?;
        let hook_index = crate::split::random_hook_index()?;
        let marker = crate::split::random_mismatch_marker()?;
        let arguments = crate::split::guarded_split_arguments(
            expected_session,
            expected_client,
            &pane_id,
            direction,
            &marker,
            hook_index,
        );
        let args: Vec<_> = arguments.iter().map(String::as_str).collect();
        let output = self.run_tmux_command(endpoint, cancellation, socket_name, &args);
        let needs_cleanup = match &output {
            Ok(out) => out.status != 0,
            Err(_) => true,
        };
        if needs_cleanup {
            let cleanup = crate::split::cleanup_hook_arguments(hook_index);
            let cleanup_args: Vec<_> = cleanup.iter().map(String::as_str).collect();
            let _ignored = self.run_tmux_command(
                endpoint,
                &CancellationToken::new(),
                socket_name,
                &cleanup_args,
            );
        }
        let output = output?;
        if crate::split::output_indicates_client_mismatch(&output.stdout, &output.stderr, &marker) {
            return Err(HostError::new(
                DiagnosticKind::Transport,
                "The attached tmux session changed.",
            ));
        }
        if output.status != 0 {
            return Err(classify_session_command_failure(
                output.status,
                &output.stderr,
                session_name,
                "split",
            ));
        }
        Ok(())
    }

    /// Read the live tmux session identity currently shown by one exact
    /// attached client, returning `Ok(None)` when the client or server is no
    /// longer present.
    ///
    /// # Errors
    /// Returns a classified transport, runtime, or malformed-output error when
    /// the client probe cannot be trusted.
    pub fn attached_client_session(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        socket_name: Option<&str>,
        expected_client: &session::TmuxClientIdentity,
        cancellation: &CancellationToken,
    ) -> Result<Option<SessionIdentity>, HostError> {
        Ok(self
            .attached_client_pane(
                endpoint,
                expected_runtime,
                socket_name,
                expected_client,
                cancellation,
            )?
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
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        socket_name: Option<&str>,
        expected_client: &session::TmuxClientIdentity,
        cancellation: &CancellationToken,
    ) -> Result<Option<(SessionIdentity, String)>, HostError> {
        crate::split::validate_client_identity(expected_client)?;
        if let Some(socket) = socket_name {
            require_kwt_socket_name(socket)?;
        }
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        let probe = self.run_tmux_command(
            endpoint,
            cancellation,
            socket_name,
            &[
                "-f",
                "/dev/null",
                "list-clients",
                "-F",
                crate::split::CLIENT_PROBE_FORMAT,
            ],
        )?;
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        if probe.status != 0 {
            return Ok(None);
        }
        crate::split::parse_attached_client_record(&probe.stdout, expected_client)
    }

    /// Stage PNG clipboard bytes into `~/.ghosthub/paste-images/` on the local
    /// Linux or WSL host, pruning staged images older than 7 days, and return
    /// the confirmed absolute path on that host.
    ///
    /// # Errors
    /// Returns a classified host error when the PNG payload is empty, the
    /// local runtime changed, staging fails, or the host does not confirm the
    /// staged image path.
    pub fn stage_pasted_image(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        png_bytes: &[u8],
        cancellation: &CancellationToken,
    ) -> Result<String, HostError> {
        let file_name = crate::image_paste::generate_file_name()?;
        self.stage_pasted_image_named(
            endpoint,
            expected_runtime,
            &file_name,
            None,
            png_bytes,
            cancellation,
        )
    }

    fn stage_pasted_image_named(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        file_name: &str,
        image_directory: Option<&str>,
        png_bytes: &[u8],
        cancellation: &CancellationToken,
    ) -> Result<String, HostError> {
        if png_bytes.is_empty() {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                crate::image_paste::format_paste_failure("Clipboard image is empty."),
            ));
        }
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        let script = crate::image_paste::stage_command(file_name, image_directory)?;
        let timeout = crate::image_paste::upload_timeout(png_bytes.len());
        let output = self.run_scrubbed_with_input_and_timeout(
            endpoint,
            &["/bin/sh", "-c", &script],
            png_bytes,
            cancellation,
            timeout,
        )?;
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        if output.status != 0 {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let diagnostic = if stderr.trim().is_empty() {
                stdout.as_ref()
            } else {
                stderr.as_ref()
            };
            return Err(HostError::new(
                DiagnosticKind::Transport,
                crate::image_paste::format_paste_failure(diagnostic),
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        crate::image_paste::staged_path(&stdout, file_name).ok_or_else(|| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                crate::image_paste::format_paste_failure(
                    "The session host did not confirm the saved image path.",
                ),
            )
        })
    }

    /// Read one regular file from the local Linux or WSL host into
    /// `destination` without writing anything on the target host.
    ///
    /// # Errors
    /// Returns a classified [`crate::FilePreviewFailure`] when the file is
    /// missing, unreadable, oversized, a folder, fails authority or tmux
    /// identity checks, or cannot be transferred.
    #[allow(clippy::too_many_arguments)]
    pub fn fetch_preview_file<W: std::io::Write>(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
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
        self.require_runtime(endpoint, expected_runtime, cancellation)
            .map_err(|error| {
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
        let mut args = pinned_prefix(endpoint);
        let kwt_home = self
            .config
            .kwt_home
            .as_deref()
            .map(|path| format!("KWT_HOME={path}"));
        let extra_environment = kwt_home.as_deref().into_iter().collect::<Vec<_>>();
        append_tmux_environment(
            &mut args,
            None,
            self.config.tmux_tmpdir.as_deref(),
            &extra_environment,
        );
        args.extend([
            OsString::from("/bin/sh"),
            OsString::from("-c"),
            OsString::from(&script),
        ]);
        let mut receiver = crate::PreviewPayloadReceiver::new(
            &marker,
            destination,
            maximum_file_bytes,
            crate::MAXIMUM_PREAMBLE_BYTES,
        );
        let output = self
            .runner
            .run_streaming_stdout(
                self.local_executable.as_os_str(),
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
                        classify_runner_error(&error).to_string(),
                    ))
                }
            })?;
        self.require_runtime(endpoint, expected_runtime, cancellation)
            .map_err(|error| {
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

    /// Search the active pane of one live local or WSL tmux 3.4+ session, or
    /// step to another match. A search reads the attached client's active
    /// pane into `pane`; a step addresses the pane already there. tmux runs
    /// the change only for that exact client, still showing that session
    /// with that pane active.
    ///
    /// # Errors
    /// Returns a fixed-text `TmuxFindError`, never the query, if the runtime,
    /// client, session, or active pane changed, or tmux could not search.
    #[allow(clippy::too_many_arguments)]
    pub fn find_in_tmux_pane(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        socket_name: Option<&str>,
        expected_session: &SessionIdentity,
        expected_client: &session::TmuxClientIdentity,
        pane: &mut Option<crate::TmuxFindPane>,
        mutation: &crate::TmuxFindMutation,
        cancellation: &CancellationToken,
    ) -> Result<crate::TmuxFindState, crate::TmuxFindError> {
        use crate::TmuxFindError;
        let host_error = |error: HostError| TmuxFindError::from_host(error.kind());
        if let Some(socket) = socket_name {
            require_kwt_socket_name(socket).map_err(|_| TmuxFindError::COMMAND)?;
        }
        self.require_runtime(endpoint, expected_runtime, cancellation)
            .map_err(|_| TmuxFindError::TARGET_CHANGED)?;
        if matches!(mutation, crate::TmuxFindMutation::Search(_)) {
            let probe = self
                .run_tmux_command(
                    endpoint,
                    cancellation,
                    socket_name,
                    &[
                        "-f",
                        "/dev/null",
                        "list-clients",
                        "-F",
                        crate::find::FIND_CLIENT_PROBE_FORMAT,
                    ],
                )
                .map_err(host_error)?;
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
        let output = self.run_tmux_command(endpoint, cancellation, socket_name, &args);
        if !output.as_ref().is_ok_and(|output| output.status == 0) {
            let cleanup: Vec<_> = command
                .cleanup_arguments
                .iter()
                .map(String::as_str)
                .collect();
            let _ignored =
                self.run_tmux_command(endpoint, &CancellationToken::new(), socket_name, &cleanup);
        }
        command.decode(&output.map_err(host_error)?, false)
    }

    /// Take a searched pane out of copy mode, if it is still in copy mode
    /// in the session that was searched. Best effort: nothing waits on it.
    pub fn end_tmux_pane_find(
        &self,
        endpoint: &LocalEndpoint,
        socket_name: Option<&str>,
        expected_session: &SessionIdentity,
        pane: &crate::TmuxFindPane,
    ) {
        let arguments = crate::find::end_find_arguments(expected_session, pane);
        let args: Vec<_> = arguments.iter().map(String::as_str).collect();
        let _ignored =
            self.run_tmux_command(endpoint, &CancellationToken::new(), socket_name, &args);
    }

    /// Split the active pane of one running local Herdr TUI session.
    ///
    /// # Errors
    /// Returns an error if the executable/socket path is invalid, the local
    /// runtime changed, or Herdr rejects the split.
    pub fn split_herdr_pane(
        &self,
        endpoint: &LocalEndpoint,
        expected_runtime: &LinuxRuntimeIdentity,
        executable: &str,
        socket_path: &str,
        direction: crate::PaneSplitDirection,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        if !executable.starts_with('/') || executable.chars().any(char::is_control) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "Herdr executable path must be absolute",
            ));
        }
        if !socket_path.starts_with('/') || socket_path.chars().any(char::is_control) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "Herdr socket path must be absolute",
            ));
        }
        self.require_runtime(endpoint, expected_runtime, cancellation)?;
        let mut args = pinned_prefix(endpoint);
        append_herdr_environment(&mut args);
        args.push(OsString::from("LC_ALL=C"));
        args.push(OsString::from(format!("HERDR_SOCKET_PATH={socket_path}")));
        args.push(OsString::from(executable));
        args.extend(
            crate::split::herdr_arguments(direction)
                .into_iter()
                .map(OsString::from),
        );
        let output = self.run(&args, cancellation)?;
        if output.status != 0 {
            return Err(HostError::new(
                if output.status == 127 {
                    DiagnosticKind::ExecutableNotFound
                } else {
                    DiagnosticKind::Transport
                },
                herdr::lifecycle_error(&output.stdout, &output.stderr),
            ));
        }
        Ok(())
    }

    fn require_runtime(
        &self,
        endpoint: &LocalEndpoint,
        expected: &LinuxRuntimeIdentity,
        cancellation: &CancellationToken,
    ) -> Result<(), HostError> {
        if self.resolve_runtime(endpoint, cancellation)? == *expected {
            Ok(())
        } else {
            Err(HostError::new(
                DiagnosticKind::Transport,
                "Local host restarted; refresh before changing the session",
            ))
        }
    }

    fn resolve_endpoint(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<LocalEndpoint, HostError> {
        if self.local_executable.is_native() {
            return Ok(LocalEndpoint::Native);
        }
        if let Some(distro) = &self.config.distro {
            return Ok(LocalEndpoint::Wsl {
                distro: distro.clone(),
            });
        }

        let output = self.run(
            &[OsString::from("--exec"), OsString::from("/usr/bin/env")],
            cancellation,
        )?;
        if output.status != 0 {
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                "resolve default WSL distro",
            ));
        }
        let stdout = decode(&output.stdout, "default distro environment")?;
        let distro = stdout
            .lines()
            .find_map(|line| line.strip_prefix("WSL_DISTRO_NAME="))
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "WSL_DISTRO_NAME missing from default distro environment",
                )
            })?;
        Ok(LocalEndpoint::Wsl {
            distro: distro.to_owned(),
        })
    }

    fn resolve_runtime(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
    ) -> Result<LinuxRuntimeIdentity, HostError> {
        let mut args = pinned_prefix(endpoint);
        args.extend(
            [
                "/usr/bin/cat",
                "/proc/version",
                "/proc/sys/kernel/random/boot_id",
                "/proc/1/stat",
            ]
            .into_iter()
            .map(OsString::from),
        );
        let output = self.run(&args, cancellation)?;
        if output.status != 0 {
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                "read Linux runtime identity",
            ));
        }
        parse_runtime(
            &output.stdout,
            matches!(endpoint, LocalEndpoint::Wsl { .. }),
        )
    }

    fn discover_sessions(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DiscoveredSession>, HostError> {
        let mut args = pinned_prefix(endpoint);
        append_tmux_environment(
            &mut args,
            Some("TERM=xterm-256color"),
            self.config.tmux_tmpdir.as_deref(),
            &[],
        );
        args.extend(
            [
                self.config.tmux_binary.as_str(),
                "-f",
                "/dev/null",
                "list-sessions",
                "-F",
                INVENTORY_FORMAT,
            ]
            .into_iter()
            .map(OsString::from),
        );
        let output = self.run(&args, cancellation)?;
        if output.status != 0 {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if is_no_server(&stderr) {
                return Ok(Vec::new());
            }
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                &self.config.tmux_binary,
            ));
        }
        parse_inventory(&output.stdout)
    }

    fn discover_sessions_on_socket(
        &self,
        endpoint: &LocalEndpoint,
        socket_name: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<DiscoveredSession>, HostError> {
        let output = self.run_tmux_command(
            endpoint,
            cancellation,
            Some(socket_name),
            &["-f", "/dev/null", "list-sessions", "-F", INVENTORY_FORMAT],
        )?;
        if output.status != 0 {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if is_no_server(&stderr) {
                return Ok(Vec::new());
            }
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                &self.config.tmux_binary,
            ));
        }
        parse_inventory(&output.stdout)
    }

    fn discover_herdr(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
    ) -> HerdrInventory {
        match self.resolve_herdr_executable(endpoint, cancellation) {
            Ok(ExecutableProbe::Available { path, pane_split }) => {
                self.list_herdr_sessions(endpoint, cancellation, path, pane_split)
            }
            Ok(ExecutableProbe::Unavailable) => HerdrInventory::Unavailable,
            Err(error) => HerdrInventory::Failed(error),
        }
    }

    fn discover_herdr_core(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
    ) -> HerdrCoreInventory {
        match self.resolve_herdr_core_executable(endpoint, cancellation) {
            Ok(herdr_core::ExecutableProbe::Available(executable)) => {
                self.list_herdr_core(endpoint, cancellation, executable)
            }
            Ok(herdr_core::ExecutableProbe::Unavailable) => HerdrCoreInventory::Unavailable,
            Err(error) => HerdrCoreInventory::Failed(error),
        }
    }

    fn resolve_herdr_core_executable(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
    ) -> Result<herdr_core::ExecutableProbe, HostError> {
        let mut args = pinned_prefix(endpoint);
        append_herdr_environment(&mut args);
        args.extend(
            [
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                local_login_shell_command(herdr_core::RESOLVE_SCRIPT),
            ]
            .into_iter()
            .map(OsString::from),
        );
        let output = self.run(&args, cancellation)?;
        if output.status != 0 && output.status != 127 {
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                "resolve Herdr Core executable",
            ));
        }
        herdr_core::parse_executable(output.status, &output.stdout)
            .map_err(|detail| HostError::new(DiagnosticKind::MalformedOutput, detail))
    }

    fn list_herdr_core(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        executable: String,
    ) -> HerdrCoreInventory {
        let script = herdr_core::list_script(&executable);
        let mut args = pinned_prefix(endpoint);
        args.extend(["/bin/sh", "-lc", &script].into_iter().map(OsString::from));
        let output = match self.run(&args, cancellation) {
            Ok(output) => output,
            Err(error) => return HerdrCoreInventory::Failed(error),
        };
        if output.status == 127 {
            return HerdrCoreInventory::Unavailable;
        }
        if output.status != 0 {
            return HerdrCoreInventory::Failed(classify_command_failure(
                output.status,
                &output.stderr,
                "list Herdr Core terminals",
            ));
        }
        match herdr_core::parse_listing(&output.stdout) {
            Ok(listing) => HerdrCoreInventory::Available {
                executable,
                listing,
            },
            Err(detail) => {
                HerdrCoreInventory::Failed(HostError::new(DiagnosticKind::MalformedOutput, detail))
            }
        }
    }

    fn discover_zellij(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
    ) -> ZellijInventory {
        match self.resolve_zellij_executable(endpoint, cancellation) {
            Ok(zellij::ExecutableProbe::Available(executable)) => {
                self.list_zellij_sessions(endpoint, cancellation, executable)
            }
            Ok(zellij::ExecutableProbe::Unavailable) => ZellijInventory::Unavailable,
            Err(error) => ZellijInventory::Failed(error),
        }
    }

    fn resolve_zellij_executable(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
    ) -> Result<zellij::ExecutableProbe, HostError> {
        let mut args = pinned_prefix(endpoint);
        args.extend(
            ["/bin/sh", "-lc", zellij::RESOLVE_SCRIPT]
                .into_iter()
                .map(OsString::from),
        );
        let output = self.run(&args, cancellation)?;
        if output.status != 0 && output.status != 127 {
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                "resolve Zellij executable",
            ));
        }
        zellij::parse_executable(output.status, &output.stdout)
            .map_err(|detail| HostError::new(DiagnosticKind::MalformedOutput, detail))
    }

    fn list_zellij_sessions(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        executable: String,
    ) -> ZellijInventory {
        let mut args = pinned_prefix(endpoint);
        append_zellij_environment(&mut args);
        args.extend(
            [executable.as_str(), "list-sessions", "--no-formatting"]
                .into_iter()
                .map(OsString::from),
        );
        let output = match self.run(&args, cancellation) {
            Ok(output) => output,
            Err(error) => return ZellijInventory::Failed(error),
        };
        if output.status == 127 {
            return ZellijInventory::Unavailable;
        }
        match zellij::parse_inventory(output.status, &output.stdout, &output.stderr) {
            Ok(sessions) => ZellijInventory::Available {
                executable,
                sessions,
            },
            Err(detail) => ZellijInventory::Failed(HostError::new(
                if output.status == 0 {
                    DiagnosticKind::MalformedOutput
                } else {
                    DiagnosticKind::Transport
                },
                detail,
            )),
        }
    }

    fn resolve_herdr_executable(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
    ) -> Result<ExecutableProbe, HostError> {
        let mut args = pinned_prefix(endpoint);
        args.extend(
            ["/bin/sh", "-lc", herdr::RESOLVE_SCRIPT]
                .into_iter()
                .map(OsString::from),
        );
        let output = self.run(&args, cancellation)?;
        if output.status != 0 && output.status != 127 {
            return Err(classify_command_failure(
                output.status,
                &output.stderr,
                "resolve Herdr executable",
            ));
        }
        herdr::parse_executable(output.status, &output.stdout)
            .map_err(|detail| HostError::new(DiagnosticKind::MalformedOutput, detail))
    }

    fn list_herdr_sessions(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        executable: String,
        pane_split: bool,
    ) -> HerdrInventory {
        let mut args = pinned_prefix(endpoint);
        append_herdr_environment(&mut args);
        args.extend(
            [executable.as_str(), "session", "list", "--json"]
                .into_iter()
                .map(OsString::from),
        );
        let output = match self.run(&args, cancellation) {
            Ok(output) => output,
            Err(error) => return HerdrInventory::Failed(error),
        };
        if output.status == 127 {
            return HerdrInventory::Unavailable;
        }
        if output.status != 0 {
            return HerdrInventory::Failed(classify_command_failure(
                output.status,
                &output.stderr,
                "list Herdr sessions",
            ));
        }
        match herdr::parse_inventory(&output.stdout) {
            Ok(sessions) => HerdrInventory::Available {
                executable,
                sessions,
                pane_split,
            },
            Err(detail) => {
                HerdrInventory::Failed(HostError::new(DiagnosticKind::MalformedOutput, detail))
            }
        }
    }

    fn run_tmux_command(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        socket_name: Option<&str>,
        tmux_args: &[&str],
    ) -> Result<CommandOutput, HostError> {
        let mut args = pinned_prefix(endpoint);
        append_tmux_environment(
            &mut args,
            Some("TERM=xterm"),
            // KWT's named servers deliberately ignore the default-server directory.
            socket_name
                .is_none()
                .then_some(self.config.tmux_tmpdir.as_deref())
                .flatten(),
            &[],
        );
        args.push(OsString::from(&self.config.tmux_binary));
        if let Some(socket) = socket_name {
            args.extend([OsString::from("-L"), OsString::from(socket)]);
        }
        args.extend(tmux_args.iter().map(OsString::from));
        self.run(&args, cancellation)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the ordered isolated admission transcript stays together for safety auditing"
    )]
    fn verify_tmux<A: AdmissionAttacher>(
        &self,
        endpoint: &LocalEndpoint,
        runtime: &LinuxRuntimeIdentity,
        attacher: &A,
        cancellation: &CancellationToken,
    ) -> Result<AttachTerm, HostError> {
        if let Some(term) = self
            .verified_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|verified| {
                admission_matches(&verified.endpoint, &verified.runtime, endpoint, runtime)
            })
            .map(|verified| verified.creation_term)
        {
            return Ok(term);
        }

        let sequence = ADMISSION_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let scope = admission_scope(sequence)?;
        let namespace = format!("ghv-{}", scope.name_nonce);
        let session = format!("ghc-{}", scope.name_nonce);
        let target = format!("={session}");
        let prefix_miss = format!("={session}-o");
        let collision = format!("{session}-old");
        let collision_target = format!("={collision}");
        let renamed = format!("{session}-renamed");
        let renamed_target = format!("={renamed}");
        let peer_namespace = format!("{namespace}-peer");
        let peer_session = format!("ghp-{}", scope.name_nonce);
        let peer_target = format!("={peer_session}");
        let mut cleanup = AdmissionCleanup::new(self, endpoint, scope.tmpdir);
        self.create_admission_tmpdir(endpoint, cancellation, cleanup.tmpdir())?;
        cleanup.mark_creation_settled();
        let admission_tmpdir = cleanup.tmpdir().to_owned();

        let version = self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &["-V"],
            "tmux version",
        )?;
        self.require_admission_session_absent(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &target,
        )?;
        cleanup.begin_server_creation(&namespace, &session);
        let creation = self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "new-session",
                "-d",
                "-s",
                &session,
                "-e",
                "GHOSTHUB_PROBE=present",
                "exec /usr/bin/sleep 60",
            ],
            "create primary isolated session",
        );
        cleanup.finish_server_creation(&namespace, &session, &creation);
        creation?;
        self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "has-session",
                "-t",
                &target,
            ],
            "find primary isolated session",
        )?;
        let new_session_environment = self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "show-environment",
                "-t",
                &target,
                "GHOSTHUB_PROBE",
            ],
            "read new-session environment",
        )?;
        self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "set-option",
                "-g",
                "update-environment",
                "GHOSTHUB_PROBE",
            ],
            "configure client environment updates",
        )?;
        self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "set-environment",
                "-t",
                &target,
                "GHOSTHUB_PROBE",
                "session",
            ],
            "set session environment control value",
        )?;
        let (repeat_create_client, creation_term) = self.start_admission_create_client(
            endpoint,
            &admission_tmpdir,
            &namespace,
            &session,
            &target,
            attacher,
            cancellation,
        )?;
        drop(repeat_create_client);
        self.wait_for_admission_attachment(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &target,
            false,
        )?;
        let create_preserved_value = self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "show-environment",
                "-t",
                &target,
                "GHOSTHUB_PROBE",
            ],
            "read atomic create-or-attach environment",
        )?;
        self.require_admission_session_absent(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &collision_target,
        )?;
        cleanup.begin_server_creation(&namespace, &collision);
        let creation = self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "new-session",
                "-d",
                "-s",
                &collision,
                "exec /usr/bin/sleep 60",
            ],
            "create exact-target collision",
        );
        cleanup.finish_server_creation(&namespace, &collision, &creation);
        creation?;
        let initial_identity = self.read_admission_identity(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &session,
        )?;
        let exact_miss = self.run_tmux_missing_session(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "has-session",
                "-t",
                &prefix_miss,
            ],
            "probe exact target miss",
        )?;
        self.require_admission_session_absent(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &peer_namespace,
            &peer_target,
        )?;
        cleanup.begin_server_creation(&peer_namespace, &peer_session);
        let creation = self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &peer_namespace,
                "new-session",
                "-d",
                "-s",
                &peer_session,
                "exec /usr/bin/sleep 60",
            ],
            "create peer isolated session",
        );
        cleanup.finish_server_creation(&peer_namespace, &peer_session, &creation);
        creation?;
        self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &peer_namespace,
                "has-session",
                "-t",
                &peer_target,
            ],
            "find peer isolated session",
        )?;
        let peer_absent_from_primary = self.run_tmux_missing_session(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "has-session",
                "-t",
                &peer_target,
            ],
            "check peer absence from primary namespace",
        )?;
        let primary_absent_from_peer = self.run_tmux_missing_session(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &peer_namespace,
                "has-session",
                "-t",
                &target,
            ],
            "check primary absence from peer namespace",
        )?;
        let isolated = peer_absent_from_primary && primary_absent_from_peer;
        if !isolated {
            return Err(HostError::new(
                DiagnosticKind::UnsupportedEnvironment,
                "tmux admission failed: isolated namespaces are required",
            ));
        }
        cleanup.mark_isolated([&namespace, &peer_namespace]);
        let control_plan = self.admission_attach_plan(
            endpoint,
            &admission_tmpdir,
            &namespace,
            &target,
            false,
            "GHOSTHUB_PROBE=client",
        );
        let control_client = attacher.attach(&control_plan).map_err(|error| {
            HostError::new(
                DiagnosticKind::Transport,
                format!("start tmux admission control client: {error}"),
            )
        })?;
        self.wait_for_admission_attachment(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &target,
            true,
        )?;
        let positive_value = self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "show-environment",
                "-t",
                &target,
                "GHOSTHUB_PROBE",
            ],
            "read updated session environment",
        )?;
        drop(control_client);
        self.wait_for_admission_attachment(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &target,
            false,
        )?;
        self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "set-environment",
                "-t",
                &target,
                "GHOSTHUB_PROBE",
                "session",
            ],
            "reset session environment control value",
        )?;
        let preserve_plan = self.admission_attach_plan(
            endpoint,
            &admission_tmpdir,
            &namespace,
            &target,
            true,
            "GHOSTHUB_PROBE=ignored",
        );
        let preserve_client = attacher.attach(&preserve_plan).map_err(|error| {
            HostError::new(
                DiagnosticKind::Transport,
                format!("start tmux admission preserve client: {error}"),
            )
        })?;
        self.wait_for_admission_attachment(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &target,
            true,
        )?;
        let preserved_value = self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "show-environment",
                "-t",
                &target,
                "GHOSTHUB_PROBE",
            ],
            "read preserved session environment",
        )?;
        drop(preserve_client);
        self.wait_for_admission_attachment(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &target,
            false,
        )?;
        self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "rename-session",
                "-t",
                &target,
                &renamed,
            ],
            "rename exact session",
        )?;
        let renamed_identity = self.read_admission_identity(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &renamed,
        )?;
        self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "kill-session",
                "-t",
                &renamed_target,
            ],
            "kill exact renamed session",
        )?;
        let killed_absent = self.run_tmux_missing_session(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "has-session",
                "-t",
                &renamed_target,
            ],
            "confirm exact session removal",
        )?;
        self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "has-session",
                "-t",
                &collision_target,
            ],
            "confirm colliding session survived exact kill",
        )?;
        self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &["-f", "/dev/null", "-L", &namespace, "kill-server"],
            "stop isolated tmux server",
        )?;
        self.wait_for_admission_server_stopped(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
        )?;
        self.require_admission_session_absent(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &target,
        )?;
        cleanup.begin_server_creation(&namespace, &session);
        let creation = self.run_tmux_required(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                &namespace,
                "new-session",
                "-d",
                "-s",
                &session,
                "exec /usr/bin/sleep 60",
            ],
            "restart isolated tmux server",
        );
        cleanup.finish_server_creation(&namespace, &session, &creation);
        creation?;
        let restarted_identity = self.read_admission_identity(
            endpoint,
            cancellation,
            &admission_tmpdir,
            &namespace,
            &session,
        )?;
        let version_output = decode(&version.stdout, "tmux version")?;
        let stable_identity = initial_identity.session_id == renamed_identity.session_id;
        let server_identity = initial_identity.server_pid != restarted_identity.server_pid;
        let attach_preserves_environment =
            decode(&positive_value.stdout, "updated session environment")?.trim()
                == "GHOSTHUB_PROBE=client"
                && decode(&preserved_value.stdout, "preserved session environment")?.trim()
                    == "GHOSTHUB_PROBE=session"
                && decode(
                    &create_preserved_value.stdout,
                    "atomic create-or-attach environment",
                )?
                .trim()
                    == "GHOSTHUB_PROBE=session";
        let observations = [
            observation("atomic-create-or-attach", true),
            observation(
                "new-session-environment",
                String::from_utf8_lossy(&new_session_environment.stdout)
                    .lines()
                    .any(|line| line == "GHOSTHUB_PROBE=present"),
            ),
            observation("attach-preserve-environment", attach_preserves_environment),
            observation("exact-targets", exact_miss && killed_absent),
            observation("stable-session-identity", stable_identity),
            observation("server-instance-identity", server_identity),
            observation("isolated-namespace", isolated),
        ];
        let verified = resolve_tmux_binary(
            ExecutablePlatform::Posix,
            &self.config.tmux_binary,
            version_output,
            &observations,
        )
        .map_err(|error| {
            HostError::new(
                DiagnosticKind::UnsupportedEnvironment,
                format!(
                    "tmux admission failed: {error}; identity probe returned {:?}",
                    initial_identity.session_id
                ),
            )
        })?;
        *self
            .verified_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(VerifiedAdmission {
            endpoint: endpoint.clone(),
            runtime: runtime.clone(),
            creation_term,
            _binary: verified,
        });
        Ok(creation_term)
    }

    fn create_admission_tmpdir(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        tmux_tmpdir: &str,
    ) -> Result<(), HostError> {
        let mut args = pinned_prefix(endpoint);
        append_scrubbed_environment(&mut args);
        args.extend(
            ["/usr/bin/mkdir", "--mode=700", "--", tmux_tmpdir]
                .into_iter()
                .map(OsString::from),
        );
        let output = self.run(&args, cancellation)?;
        if output.status != 0 {
            return Err(classify_admission_failure(
                output.status,
                &output.stderr,
                "create private tmux admission directory",
            ));
        }
        Ok(())
    }

    fn remove_admission_tmpdir(
        &self,
        endpoint: &LocalEndpoint,
        tmux_tmpdir: &str,
        creation_settled: bool,
    ) {
        if creation_settled {
            self.remove_admission_tmpdir_once(endpoint, tmux_tmpdir);
        } else {
            let start = Instant::now();
            settle_uncertain_cleanup(
                || start.elapsed(),
                thread::sleep,
                |_remaining| self.remove_admission_tmpdir_once(endpoint, tmux_tmpdir),
            );
        }
        if !self.admission_tmpdir_is_absent(endpoint, tmux_tmpdir) {
            self.remove_admission_tmpdir_once(endpoint, tmux_tmpdir);
        }
    }

    fn remove_admission_tmpdir_once(&self, endpoint: &LocalEndpoint, tmux_tmpdir: &str) {
        let mut args = pinned_prefix(endpoint);
        append_scrubbed_environment(&mut args);
        args.extend(
            ["/usr/bin/rm", "-rf", "--", tmux_tmpdir]
                .into_iter()
                .map(OsString::from),
        );
        let _ignored = self.runner.run(
            self.local_executable.as_os_str(),
            &args,
            &CancellationToken::new(),
            CLEANUP_COMMAND_TIMEOUT,
        );
    }

    fn admission_tmpdir_is_absent(&self, endpoint: &LocalEndpoint, tmux_tmpdir: &str) -> bool {
        let mut args = pinned_prefix(endpoint);
        append_scrubbed_environment(&mut args);
        args.extend(
            ["/usr/bin/test", "!", "-e", tmux_tmpdir]
                .into_iter()
                .map(OsString::from),
        );
        self.runner
            .run(
                self.local_executable.as_os_str(),
                &args,
                &CancellationToken::new(),
                CLEANUP_COMMAND_TIMEOUT,
            )
            .is_ok_and(|output| output.status == 0)
    }

    fn run_tmux(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        tmux_tmpdir: &str,
        tmux_args: &[&str],
    ) -> Result<CommandOutput, HostError> {
        self.run_tmux_with_env(endpoint, cancellation, tmux_tmpdir, &[], tmux_args)
    }

    fn run_tmux_cleanup(
        &self,
        endpoint: &LocalEndpoint,
        tmux_tmpdir: &str,
        tmux_args: &[&str],
        timeout: Duration,
    ) -> Option<CommandOutput> {
        if timeout.is_zero() {
            return None;
        }
        let mut args = pinned_prefix(endpoint);
        append_tmux_environment(&mut args, None, Some(tmux_tmpdir), &[]);
        args.push(OsString::from(&self.config.tmux_binary));
        args.extend(tmux_args.iter().map(OsString::from));
        self.runner
            .run(
                self.local_executable.as_os_str(),
                &args,
                &CancellationToken::new(),
                timeout.min(CLEANUP_COMMAND_TIMEOUT),
            )
            .ok()
    }

    fn read_admission_identity(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        tmux_tmpdir: &str,
        namespace: &str,
        expected_name: &str,
    ) -> Result<AdmissionIdentity, HostError> {
        let output = self.run_tmux_required(
            endpoint,
            cancellation,
            tmux_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                namespace,
                "list-sessions",
                "-F",
                ADMISSION_IDENTITY_FORMAT,
            ],
            "read isolated tmux identity",
        )?;
        for record in parse_tmux_name_records(&output.stdout, 2, "isolated tmux identity")? {
            if record.name != expected_name {
                continue;
            }
            let server_pid = record.fields[0].parse::<u32>().map_err(|_| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "isolated tmux identity has an invalid server PID",
                )
            })?;
            if server_pid == 0 || !is_tmux_session_id(record.fields[1]) {
                return Err(HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "isolated tmux identity is invalid",
                ));
            }
            return Ok(AdmissionIdentity {
                server_pid,
                session_id: record.fields[1].to_owned(),
            });
        }
        Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            format!("isolated tmux session {expected_name:?} is absent from identity output"),
        ))
    }

    fn admission_new_session_plan(
        &self,
        endpoint: &LocalEndpoint,
        tmux_tmpdir: &str,
        namespace: &str,
        session_name: &str,
        term: AttachTerm,
    ) -> AdmissionPlan {
        let mut args = pinned_prefix(endpoint);
        append_tmux_environment(
            &mut args,
            Some(term.environment()),
            Some(tmux_tmpdir),
            &["GHOSTHUB_PROBE=ignored"],
        );
        args.push(OsString::from(&self.config.tmux_binary));
        args.extend(
            [
                "-f",
                "/dev/null",
                "-L",
                namespace,
                "new-session",
                "-A",
                "-E",
                "-s",
                session_name,
                "exec /usr/bin/sleep 60",
            ]
            .into_iter()
            .map(OsString::from),
        );
        AdmissionPlan::isolated(self.local_executable.as_os_str(), args)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the admission client is bound to one private tmux target"
    )]
    fn start_admission_create_client<A: AdmissionAttacher>(
        &self,
        endpoint: &LocalEndpoint,
        tmux_tmpdir: &str,
        namespace: &str,
        session_name: &str,
        target: &str,
        attacher: &A,
        cancellation: &CancellationToken,
    ) -> Result<(A::Client, AttachTerm), HostError> {
        let preferred_plan = self.admission_new_session_plan(
            endpoint,
            tmux_tmpdir,
            namespace,
            session_name,
            AttachTerm::Xterm256Color,
        );
        let preferred_failure = match attacher.attach(&preferred_plan) {
            Ok(client) => match self.wait_for_admission_attachment(
                endpoint,
                cancellation,
                tmux_tmpdir,
                namespace,
                target,
                true,
            ) {
                Ok(()) => return Ok((client, AttachTerm::Xterm256Color)),
                Err(error) => {
                    drop(client);
                    if cancellation.is_cancelled() {
                        return Err(error);
                    }
                    self.wait_for_admission_attachment(
                        endpoint,
                        cancellation,
                        tmux_tmpdir,
                        namespace,
                        target,
                        false,
                    )?;
                    error.to_string()
                }
            },
            Err(error) => error,
        };

        let baseline_plan = self.admission_new_session_plan(
            endpoint,
            tmux_tmpdir,
            namespace,
            session_name,
            AttachTerm::Xterm,
        );
        let client = attacher.attach(&baseline_plan).map_err(|error| {
            HostError::new(
                DiagnosticKind::Transport,
                format!(
                    "start atomic create-or-attach admission client: {error}; xterm-256color probe failed: {preferred_failure}"
                ),
            )
        })?;
        self.wait_for_admission_attachment(
            endpoint,
            cancellation,
            tmux_tmpdir,
            namespace,
            target,
            true,
        )?;
        Ok((client, AttachTerm::Xterm))
    }

    fn admission_attach_plan(
        &self,
        endpoint: &LocalEndpoint,
        tmux_tmpdir: &str,
        namespace: &str,
        target: &str,
        preserve_environment: bool,
        probe_environment: &str,
    ) -> AdmissionPlan {
        let mut args = pinned_prefix(endpoint);
        append_tmux_environment(
            &mut args,
            Some("TERM=xterm"),
            Some(tmux_tmpdir),
            &[probe_environment],
        );
        args.push(OsString::from(&self.config.tmux_binary));
        args.extend(
            ["-f", "/dev/null", "-L", namespace, "attach-session"]
                .into_iter()
                .map(OsString::from),
        );
        if preserve_environment {
            args.push(OsString::from("-E"));
        }
        args.extend(["-t", target].into_iter().map(OsString::from));
        AdmissionPlan::isolated(self.local_executable.as_os_str(), args)
    }

    fn wait_for_admission_attachment(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        tmux_tmpdir: &str,
        namespace: &str,
        target: &str,
        attached: bool,
    ) -> Result<(), HostError> {
        let deadline = Instant::now() + ATTACHMENT_PROBE_TIMEOUT;
        loop {
            let output = self.run_tmux_required(
                endpoint,
                cancellation,
                tmux_tmpdir,
                &[
                    "-f",
                    "/dev/null",
                    "-L",
                    namespace,
                    "list-clients",
                    "-t",
                    target,
                    "-F",
                    "#{client_session}",
                ],
                "observe tmux admission client",
            )?;
            let count = decode(&output.stdout, "tmux attached-client inventory")?
                .lines()
                .filter(|line| !line.is_empty())
                .count();
            if (count > 0) == attached {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(HostError::new(
                    DiagnosticKind::UnsupportedEnvironment,
                    if attached {
                        "ordinary ConPTY tmux admission client did not attach"
                    } else {
                        "ordinary ConPTY tmux admission client did not detach"
                    },
                ));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_admission_server_stopped(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        tmux_tmpdir: &str,
        namespace: &str,
    ) -> Result<(), HostError> {
        // `tmux kill-server` can return before the server unlinks its socket
        // and exits; wait until the private namespace reports no server.
        let deadline = Instant::now() + SERVER_STOP_PROBE_TIMEOUT;
        loop {
            let output = self.run_tmux(
                endpoint,
                cancellation,
                tmux_tmpdir,
                &["-f", "/dev/null", "-L", namespace, "list-sessions"],
            )?;
            let stderr = String::from_utf8_lossy(&output.stderr);
            if output.status != 0 && is_no_server(&stderr) {
                return Ok(());
            }
            if output.status != 0 && !is_server_stopping(&stderr) {
                return Err(classify_admission_failure(
                    output.status,
                    &output.stderr,
                    "wait for isolated tmux server to stop",
                ));
            }
            if Instant::now() >= deadline {
                let detail = stderr.trim();
                let message = if detail.is_empty() {
                    "isolated tmux admission server did not stop after kill-server".to_owned()
                } else {
                    format!(
                        "isolated tmux admission server did not stop after kill-server: {detail}"
                    )
                };
                return Err(HostError::new(
                    DiagnosticKind::UnsupportedEnvironment,
                    message,
                ));
            }
            if cancellation.wait_cancelled(Duration::from_millis(20)) {
                return Err(HostError::new(
                    DiagnosticKind::Transport,
                    "command cancelled",
                ));
            }
        }
    }

    fn run_tmux_required(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        tmux_tmpdir: &str,
        tmux_args: &[&str],
        subject: &str,
    ) -> Result<CommandOutput, HostError> {
        self.run_tmux_with_env_required(
            endpoint,
            cancellation,
            tmux_tmpdir,
            &[],
            tmux_args,
            subject,
        )
    }

    fn run_tmux_with_env_required(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        tmux_tmpdir: &str,
        environment: &[&str],
        tmux_args: &[&str],
        subject: &str,
    ) -> Result<CommandOutput, HostError> {
        let output =
            self.run_tmux_with_env(endpoint, cancellation, tmux_tmpdir, environment, tmux_args)?;
        if output.status == 0 {
            Ok(output)
        } else {
            Err(classify_admission_failure(
                output.status,
                &output.stderr,
                subject,
            ))
        }
    }

    fn run_tmux_missing_session(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        tmux_tmpdir: &str,
        tmux_args: &[&str],
        subject: &str,
    ) -> Result<bool, HostError> {
        let output = self.run_tmux(endpoint, cancellation, tmux_tmpdir, tmux_args)?;
        if output.status == 0 {
            return Ok(false);
        }
        if is_missing_session(&String::from_utf8_lossy(&output.stderr)) {
            return Ok(true);
        }
        Err(classify_admission_failure(
            output.status,
            &output.stderr,
            subject,
        ))
    }

    fn require_admission_session_absent(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        tmux_tmpdir: &str,
        namespace: &str,
        target: &str,
    ) -> Result<(), HostError> {
        let output = self.run_tmux(
            endpoint,
            cancellation,
            tmux_tmpdir,
            &[
                "-f",
                "/dev/null",
                "-L",
                namespace,
                "has-session",
                "-t",
                target,
            ],
        )?;
        if output.status == 0 {
            return Err(HostError::new(
                DiagnosticKind::UnsupportedEnvironment,
                format!("private tmux admission target {target:?} already exists"),
            ));
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if is_missing_session(&stderr) || is_no_server(&stderr) {
            Ok(())
        } else {
            Err(classify_admission_failure(
                output.status,
                &output.stderr,
                "prove private tmux admission target is absent",
            ))
        }
    }

    fn run_tmux_with_env(
        &self,
        endpoint: &LocalEndpoint,
        cancellation: &CancellationToken,
        tmux_tmpdir: &str,
        environment: &[&str],
        tmux_args: &[&str],
    ) -> Result<CommandOutput, HostError> {
        let mut args = pinned_prefix(endpoint);
        append_tmux_environment(&mut args, None, Some(tmux_tmpdir), environment);
        args.push(OsString::from(&self.config.tmux_binary));
        args.extend(tmux_args.iter().map(OsString::from));
        self.run(&args, cancellation)
    }

    fn run(
        &self,
        args: &[OsString],
        cancellation: &CancellationToken,
    ) -> Result<CommandOutput, HostError> {
        self.run_with_timeout(args, cancellation, COMMAND_TIMEOUT)
    }

    fn run_with_timeout(
        &self,
        args: &[OsString],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> Result<CommandOutput, HostError> {
        self.runner
            .run(
                self.local_executable.as_os_str(),
                args,
                cancellation,
                timeout,
            )
            .map_err(|error| {
                HostError::new(
                    if error.kind() == std::io::ErrorKind::TimedOut {
                        DiagnosticKind::Timeout
                    } else {
                        DiagnosticKind::Transport
                    },
                    error.to_string(),
                )
            })
    }
}

pub(crate) fn validate_herdr_lifecycle_target(
    confirmed: &HerdrSessionRecord,
    current: &HerdrSessionRecord,
    action: HerdrLifecycleAction,
) -> Result<(), HostError> {
    if action == HerdrLifecycleAction::Delete && current.is_default() {
        return Err(HostError::new(
            DiagnosticKind::UnsupportedEnvironment,
            "Herdr's current default session cannot be deleted",
        ));
    }
    if current.is_default() != confirmed.is_default() {
        return Err(HostError::new(
            DiagnosticKind::Transport,
            format!(
                "Herdr session {} changed its default role",
                confirmed.name()
            ),
        ));
    }
    if current.state() != action.expected_state() {
        let expected = match action.expected_state() {
            HerdrSessionState::Running => "running",
            HerdrSessionState::Stopped => "stopped",
        };
        return Err(HostError::new(
            DiagnosticKind::Transport,
            format!("Herdr session {} is no longer {expected}", confirmed.name()),
        ));
    }
    if current.session_directory() != confirmed.session_directory()
        || current.socket_path() != confirmed.socket_path()
    {
        return Err(HostError::new(
            DiagnosticKind::Transport,
            format!(
                "Herdr session {} moved to a different configuration",
                confirmed.name()
            ),
        ));
    }
    Ok(())
}

pub(crate) fn validate_herdr_lifecycle_response(
    confirmed: &HerdrSessionRecord,
    response: &HerdrSessionRecord,
    action: HerdrLifecycleAction,
) -> Result<(), HostError> {
    let same_identity = response.name() == confirmed.name()
        && response.is_default() == confirmed.is_default()
        && response.session_directory() == confirmed.session_directory()
        && response.socket_path() == confirmed.socket_path();
    if !same_identity || response.state() != HerdrSessionState::Stopped {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            format!(
                "Herdr returned an inconsistent session record after {}",
                action.command()
            ),
        ));
    }
    Ok(())
}

fn admission_matches(
    verified_endpoint: &LocalEndpoint,
    verified_runtime: &LinuxRuntimeIdentity,
    endpoint: &LocalEndpoint,
    runtime: &LinuxRuntimeIdentity,
) -> bool {
    verified_endpoint == endpoint && verified_runtime == runtime
}

struct AdmissionCleanup<'a, R: CommandRunner> {
    host: &'a LocalHost<R>,
    endpoint: &'a LocalEndpoint,
    tmux_tmpdir: String,
    creation_settled: bool,
    exact_sessions: Vec<(String, String)>,
    isolated_namespaces: Option<Vec<String>>,
    server_creation_uncertain: bool,
}

struct AdmissionIdentity {
    server_pid: u32,
    session_id: String,
}

impl<'a, R: CommandRunner> AdmissionCleanup<'a, R> {
    fn new(host: &'a LocalHost<R>, endpoint: &'a LocalEndpoint, tmux_tmpdir: String) -> Self {
        Self {
            host,
            endpoint,
            tmux_tmpdir,
            creation_settled: false,
            exact_sessions: Vec::new(),
            isolated_namespaces: None,
            server_creation_uncertain: false,
        }
    }

    fn tmpdir(&self) -> &str {
        &self.tmux_tmpdir
    }

    fn mark_creation_settled(&mut self) {
        self.creation_settled = true;
    }

    fn begin_server_creation(&mut self, namespace: &str, session: &str) {
        let session = (namespace.to_owned(), session.to_owned());
        if !self.exact_sessions.contains(&session) {
            self.exact_sessions.push(session);
        }
        self.server_creation_uncertain = true;
    }

    fn finish_server_creation<T>(
        &mut self,
        namespace: &str,
        session: &str,
        result: &Result<T, HostError>,
    ) {
        if result.is_ok() {
            self.server_creation_uncertain = false;
        } else if result
            .as_ref()
            .err()
            .is_some_and(|error| is_duplicate_session(&error.to_string()))
        {
            self.server_creation_uncertain = false;
            self.exact_sessions
                .retain(|candidate| candidate != &(namespace.to_owned(), session.to_owned()));
        }
    }

    fn mark_isolated<'b>(&mut self, namespaces: impl IntoIterator<Item = &'b String>) {
        self.isolated_namespaces = Some(namespaces.into_iter().cloned().collect());
    }

    fn terminate_mux_once(&self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        let mut namespaces = BTreeSet::new();
        if let Some(isolated_namespaces) = &self.isolated_namespaces {
            for namespace in isolated_namespaces {
                let _inserted = namespaces.insert(namespace.clone());
                let remaining = deadline.saturating_duration_since(Instant::now());
                let _output = self.host.run_tmux_cleanup(
                    self.endpoint,
                    &self.tmux_tmpdir,
                    &["-f", "/dev/null", "-L", namespace, "kill-server"],
                    remaining,
                );
            }
        } else {
            for (namespace, session) in &self.exact_sessions {
                let _inserted = namespaces.insert(namespace.clone());
                let target = format!("={session}");
                let remaining = deadline.saturating_duration_since(Instant::now());
                let _output = self.host.run_tmux_cleanup(
                    self.endpoint,
                    &self.tmux_tmpdir,
                    &[
                        "-f",
                        "/dev/null",
                        "-L",
                        namespace,
                        "kill-session",
                        "-t",
                        &target,
                    ],
                    remaining,
                );
            }
        }
        namespaces.into_iter().all(|namespace| {
            let remaining = deadline.saturating_duration_since(Instant::now());
            self.host
                .run_tmux_cleanup(
                    self.endpoint,
                    &self.tmux_tmpdir,
                    &["-f", "/dev/null", "-L", &namespace, "list-sessions"],
                    remaining,
                )
                .is_some_and(|output| {
                    output.status != 0 && is_no_server(&String::from_utf8_lossy(&output.stderr))
                })
        })
    }
}

impl<R: CommandRunner> Drop for AdmissionCleanup<'_, R> {
    fn drop(&mut self) {
        let confirmed_absent = if self.server_creation_uncertain {
            let start = Instant::now();
            let mut confirmed_absent = false;
            settle_uncertain_cleanup(
                || start.elapsed(),
                thread::sleep,
                |remaining| confirmed_absent = self.terminate_mux_once(remaining),
            );
            confirmed_absent
        } else {
            let start = Instant::now();
            retry_cleanup_until_absent(
                || start.elapsed(),
                thread::sleep,
                |remaining| self.terminate_mux_once(remaining),
            )
        };
        // The socket root is the only route to a private server. Preserve it
        // whenever termination cannot be proved so a later cleanup can still
        // reach the process rather than stranding it behind an unlinked path.
        if confirmed_absent {
            self.host.remove_admission_tmpdir(
                self.endpoint,
                &self.tmux_tmpdir,
                self.creation_settled,
            );
        }
    }
}

fn pinned_prefix(endpoint: &LocalEndpoint) -> Vec<OsString> {
    match endpoint {
        LocalEndpoint::Native => Vec::new(),
        LocalEndpoint::Wsl { distro } => ["--distribution", distro, "--exec"]
            .into_iter()
            .map(OsString::from)
            .collect(),
    }
}

fn runtime_pinned_prefix(
    endpoint: &LocalEndpoint,
    runtime: &LinuxRuntimeIdentity,
) -> Vec<OsString> {
    let mut prefix = pinned_prefix(endpoint);
    prefix.extend([
        OsString::from("/bin/sh"),
        OsString::from("-c"),
        OsString::from(LINUX_RUNTIME_GUARD_SCRIPT),
        OsString::from("ghosthub-linux-runtime-guard"),
        OsString::from(runtime.kernel_boot_id()),
        OsString::from(runtime.init_start_ticks().to_string()),
    ]);
    prefix
}

fn append_scrubbed_environment(args: &mut Vec<OsString>) {
    args.extend(
        [
            "/usr/bin/env",
            "-u",
            "TMUX",
            "-u",
            "TMUX_PANE",
            "-u",
            "TMUX_TMPDIR",
        ]
        .into_iter()
        .map(OsString::from),
    );
}

fn append_tmux_environment(
    args: &mut Vec<OsString>,
    term: Option<&str>,
    tmux_tmpdir: Option<&str>,
    environment: &[&str],
) {
    append_scrubbed_environment(args);
    if let Some(term) = term {
        args.push(OsString::from(term));
    }
    if let Some(path) = tmux_tmpdir {
        args.push(OsString::from(format!("TMUX_TMPDIR={path}")));
    }
    args.extend(environment.iter().map(OsString::from));
}

fn append_herdr_environment(args: &mut Vec<OsString>) {
    args.push(OsString::from("/usr/bin/env"));
    for variable in herdr::CONTROL_VARIABLES {
        args.push(OsString::from("-u"));
        args.push(OsString::from(variable));
    }
}

fn local_login_shell_command(script: &str) -> String {
    let inner = crate::remote::account_shell_command(script);
    let quoted = crate::remote::shell_quoted_argument(&inner);
    format!(
        "ghosthub_shell=\"${{SHELL:-}}\"; \
         if [ -z \"$ghosthub_shell\" ] && command -v getent >/dev/null 2>&1; then \
           ghosthub_shell=$(getent passwd \"$(id -un)\" 2>/dev/null | cut -d: -f7); \
         fi; \
         [ -x \"$ghosthub_shell\" ] || ghosthub_shell=/bin/sh; \
         exec \"$ghosthub_shell\" -lc {quoted}"
    )
}

fn append_zellij_environment(args: &mut Vec<OsString>) {
    args.push(OsString::from("/usr/bin/env"));
    for variable in zellij::CONTROL_VARIABLES {
        args.push(OsString::from("-u"));
        args.push(OsString::from(variable));
    }
}

fn settle_uncertain_cleanup(
    mut elapsed: impl FnMut() -> Duration,
    mut wait: impl FnMut(Duration),
    mut remove: impl FnMut(Duration),
) {
    loop {
        let remaining = UNCERTAIN_CLEANUP_SETTLE.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        remove(remaining);
        let remaining = UNCERTAIN_CLEANUP_SETTLE.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        wait(UNCERTAIN_CLEANUP_DELAY.min(remaining));
    }
}

fn retry_cleanup_until_absent(
    mut elapsed: impl FnMut() -> Duration,
    mut wait: impl FnMut(Duration),
    mut cleanup: impl FnMut(Duration) -> bool,
) -> bool {
    loop {
        let remaining = UNCERTAIN_CLEANUP_SETTLE.saturating_sub(elapsed());
        if remaining.is_zero() {
            return false;
        }
        if cleanup(remaining) {
            return true;
        }
        let remaining = UNCERTAIN_CLEANUP_SETTLE.saturating_sub(elapsed());
        if remaining.is_zero() {
            return false;
        }
        wait(UNCERTAIN_CLEANUP_DELAY.min(remaining));
    }
}

struct AdmissionScope {
    tmpdir: String,
    name_nonce: String,
}

pub(crate) fn creation_identity_receipt() -> Result<CreationReceipt, HostError> {
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).map_err(|error| {
        HostError::new(
            DiagnosticKind::Transport,
            format!("generate tmux creation identity receipt: {error}"),
        )
    })?;
    let path = format!("/tmp/.ghosthub-create-{:032x}", u128::from_ne_bytes(nonce));
    Ok(CreationReceipt {
        staging_path: format!("{path}.tmp"),
        path,
    })
}

fn creation_receipt_command(receipt: &CreationReceipt) -> String {
    format!(
        "/bin/sh -c 'umask 077; set -C; /usr/bin/printf \"%s|%s|%s|%s|%s|%s|%s|!\" \"$1\" \"$2\" \"$3\" \"$4\" \"$5\" \"$6\" \"$9\" > \"$7\" && /usr/bin/mv -T -- \"$7\" \"$8\"' ghosthub-receipt '#{{pid}}' '#{{session_id}}' '#{{session_created}}' '#{{client_pid}}' '#{{client_created}}' '#{{client_tty}}' '{}' '{}' '#{{version}}'",
        receipt.staging_path, receipt.path
    )
}

fn attach_receipt_command(receipt: &CreationReceipt) -> String {
    format!(
        "/bin/sh -c 'test \"$9\" = 1 || exit; umask 077; set -C; /usr/bin/printf \"%s|%s|%s|%s|%s|%s|%s|!\" \"$1\" \"$2\" \"$3\" \"$4\" \"$5\" \"$6\" \"${{10}}\" > \"$7\" && /usr/bin/mv -T -- \"$7\" \"$8\"' ghosthub-receipt '#{{pid}}' '#{{session_id}}' '#{{session_created}}' '#{{client_pid}}' '#{{client_created}}' '#{{client_tty}}' '{}' '{}' '#{{!=:#{{client_session}},}}' '#{{version}}' || :",
        receipt.staging_path, receipt.path
    )
}

pub(crate) fn parse_creation_receipt(
    bytes: &[u8],
) -> Result<session::AttachedTmuxClient, HostError> {
    let value = decode(bytes, "tmux creation identity")?
        .strip_suffix("|!")
        .ok_or_else(|| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux creation identity had invalid framing",
            )
        })?;
    let mut fields = value.split('|');
    let server_pid = fields
        .next()
        .and_then(|field| field.parse::<u32>().ok())
        .ok_or_else(|| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux creation identity had an invalid server PID",
            )
        })?;
    let session_id = fields
        .next()
        .filter(|field| !field.is_empty())
        .ok_or_else(|| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux creation identity had an empty session ID",
            )
        })?;
    let created_at = fields
        .next()
        .and_then(|field| field.parse::<u64>().ok())
        .ok_or_else(|| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux creation identity had an invalid creation time",
            )
        })?;
    let client_pid = fields
        .next()
        .and_then(|field| field.parse::<u32>().ok())
        .filter(|pid| *pid > 0)
        .ok_or_else(|| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux creation identity had an invalid client PID",
            )
        })?;
    let client_created_at = fields
        .next()
        .and_then(|field| field.parse::<u64>().ok())
        .ok_or_else(|| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux creation identity had an invalid client creation time",
            )
        })?;
    let client_tty = fields
        .next()
        .filter(|tty| crate::split::is_valid_tmux_client_tty(tty))
        .ok_or_else(|| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux creation identity had an invalid client TTY",
            )
        })?;
    let version = fields.next().ok_or_else(|| {
        HostError::new(
            DiagnosticKind::MalformedOutput,
            "tmux creation identity had no tmux version",
        )
    })?;
    if fields.next().is_some() {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            "tmux creation identity had extra fields",
        ));
    }
    Ok(attached_tmux_client(
        SessionIdentity::new(server_pid, session_id, created_at),
        session::TmuxClientIdentity::new(client_pid, client_created_at, client_tty),
        version,
    ))
}

/// Keep the observed client identity for read-only probes on tmux 3.2+, while
/// gating atomic client-guarded mutations to servers that support them (3.4+).
fn attached_tmux_client(
    session: SessionIdentity,
    client: session::TmuxClientIdentity,
    version: &str,
) -> session::AttachedTmuxClient {
    if session::tmux_supports_exact_client_guard(version) {
        session::AttachedTmuxClient::new(session, client)
    } else {
        session::AttachedTmuxClient::with_observed_client_only(session, client)
    }
}

fn is_missing_creation_receipt(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr)
        .to_ascii_lowercase()
        .contains("no such file")
}

fn helper_nonce() -> Result<String, HostError> {
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).map_err(|error| {
        HostError::new(
            DiagnosticKind::Transport,
            format!("generate managed KWT helper name: {error}"),
        )
    })?;
    Ok(format!("{:032x}", u128::from_ne_bytes(nonce)))
}

pub(crate) fn kwt_client_readiness_path() -> Result<String, HostError> {
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).map_err(|error| {
        HostError::new(
            DiagnosticKind::Transport,
            format!("generate KWT client readiness name: {error}"),
        )
    })?;
    Ok(format!(
        "/tmp/.ghosthub-kwt-client-{:032x}",
        u128::from_ne_bytes(nonce)
    ))
}

pub(crate) fn require_kwt_client_readiness_path(path: &str) -> Result<(), HostError> {
    let Some(nonce) = path.strip_prefix("/tmp/.ghosthub-kwt-client-") else {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            "KWT client readiness path was outside Ghosthub's private namespace",
        ));
    };
    if nonce.len() != 32
        || !nonce
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            "KWT client readiness path had an invalid nonce",
        ));
    }
    Ok(())
}

pub(crate) fn require_kwt_socket_name(name: &str) -> Result<(), HostError> {
    if name.is_empty()
        || name.len() > 128
        || name == "."
        || name == ".."
        || name
            .bytes()
            .any(|byte| byte.is_ascii_control() || matches!(byte, b'/' | b'\\'))
    {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            "KWT protected tmux socket name was invalid",
        ));
    }
    Ok(())
}

pub(crate) fn parse_kwt_client_pid(bytes: &[u8]) -> Result<u32, HostError> {
    let text = decode(bytes, "KWT client readiness")?.trim();
    let pid = text.parse::<u32>().map_err(|_| {
        HostError::new(
            DiagnosticKind::MalformedOutput,
            "KWT client readiness contained an invalid process ID",
        )
    })?;
    if pid == 0 || pid.to_string() != text {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            "KWT client readiness contained a noncanonical process ID",
        ));
    }
    Ok(pid)
}

pub(crate) fn parse_kwt_client_identity(
    bytes: &[u8],
    client_pid: u32,
) -> Result<Option<session::AttachedTmuxClient>, HostError> {
    let mut matched = None;
    let client_pid_text = client_pid.to_string();
    for line in decode(bytes, "KWT tmux client readiness")?.lines() {
        let mut fields = line.split('|');
        if fields.next() != Some(client_pid_text.as_str()) {
            continue;
        }
        let server_pid = fields
            .next()
            .and_then(|field| field.parse::<u32>().ok())
            .filter(|pid| *pid > 0)
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "KWT tmux client readiness had an invalid server PID",
                )
            })?;
        let session_id = fields
            .next()
            .filter(|field| is_tmux_session_id(field))
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "KWT tmux client readiness had an invalid session ID",
                )
            })?;
        let created_at = fields
            .next()
            .and_then(|field| field.parse::<u64>().ok())
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "KWT tmux client readiness had an invalid creation time",
                )
            })?;
        let client_created_at = fields
            .next()
            .and_then(|field| field.parse::<u64>().ok())
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "KWT tmux client readiness had an invalid client creation time",
                )
            })?;
        let client_tty = fields
            .next()
            .filter(|tty| crate::split::is_valid_tmux_client_tty(tty))
            .ok_or_else(|| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "KWT tmux client readiness had an invalid client TTY",
                )
            })?;
        let version = fields.next().ok_or_else(|| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                "KWT tmux client readiness had no tmux version",
            )
        })?;
        if fields.next().is_some() || matched.is_some() {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "KWT tmux client readiness was ambiguous",
            ));
        }
        matched = Some(attached_tmux_client(
            SessionIdentity::new(server_pid, session_id, created_at),
            session::TmuxClientIdentity::new(client_pid, client_created_at, client_tty),
            version,
        ));
    }
    Ok(matched)
}

fn require_kwt_command(output: &CommandOutput, subject: &str) -> Result<(), HostError> {
    if output.status == 0 {
        Ok(())
    } else {
        Err(classify_command_failure(
            output.status,
            &output.stderr,
            subject,
        ))
    }
}

fn require_kwt_project_command(output: &CommandOutput, subject: &str) -> Result<(), HostError> {
    if output.status == 0 {
        return Ok(());
    }
    if parse_command_failure(&output.stdout).is_some() {
        return Err(classify_kwt_command_failure(output, subject));
    }
    Err(classify_command_failure(
        output.status,
        &output.stderr,
        subject,
    ))
}

fn classify_kwt_command_failure(output: &CommandOutput, subject: &str) -> HostError {
    if output.status == 127 {
        return classify_command_failure(output.status, &output.stderr, subject);
    }
    let Some(failure) = parse_command_failure(&output.stdout) else {
        return classify_kwt_cli_failure(output.status, &output.stderr, subject);
    };
    HostError::new(
        if failure.code() == "inventory_timeout" {
            DiagnosticKind::Timeout
        } else {
            DiagnosticKind::Transport
        },
        friendly_kwt_failure(&failure),
    )
}

fn classify_kwt_cli_failure(status: i32, stderr: &[u8], subject: &str) -> HostError {
    let stderr = String::from_utf8_lossy(stderr);
    let detail = stderr
        .lines()
        .take_while(|line| line.trim() != "Usage:")
        .collect::<Vec<_>>()
        .join("\n");
    let detail = detail
        .trim()
        .strip_prefix("Error: ")
        .unwrap_or(detail.trim());
    let lower = detail.to_ascii_lowercase();
    let kind = if status == 127 || lower.contains("no such file") {
        DiagnosticKind::ExecutableNotFound
    } else if lower.contains("permission denied") {
        DiagnosticKind::PermissionDenied
    } else {
        DiagnosticKind::Transport
    };
    let detail = if detail.is_empty() {
        format!("command exited with status {status}")
    } else {
        detail.to_owned()
    };
    HostError::new(kind, format!("{subject}: {detail}"))
}

fn friendly_kwt_failure(failure: &crate::kwt::KwtCommandFailure) -> String {
    match failure.code() {
        "daemon_start_failed" => {
            "KWT's background service did not start. Ghosthub will retry automatically.".to_owned()
        }
        "daemon_draining" => {
            "KWT is finishing an update. Ghosthub will retry automatically.".to_owned()
        }
        _ => {
            let retry = if failure.retryable() {
                " Try again."
            } else {
                ""
            };
            format!("{}{retry}", failure.message())
        }
    }
}

fn classify_runner_error(error: &std::io::Error) -> HostError {
    HostError::new(
        if error.kind() == std::io::ErrorKind::TimedOut {
            DiagnosticKind::Timeout
        } else {
            DiagnosticKind::Transport
        },
        error.to_string(),
    )
}

fn admission_scope(sequence: u64) -> Result<AdmissionScope, HostError> {
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).map_err(|error| {
        HostError::new(
            DiagnosticKind::Transport,
            format!("generate private tmux admission directory: {error}"),
        )
    })?;
    let nonce = format!("{:032x}", u128::from_ne_bytes(nonce));
    Ok(AdmissionScope {
        tmpdir: format!(
            "/tmp/ghosthub-tmux-probe.{:x}-{sequence:x}-{nonce}",
            std::process::id()
        ),
        name_nonce: nonce[..16].to_owned(),
    })
}

fn parse_runtime(bytes: &[u8], require_wsl: bool) -> Result<LinuxRuntimeIdentity, HostError> {
    let output = decode(bytes, "Linux runtime identity")?;
    let mut lines = output.lines();
    let version = lines.next().unwrap_or_default();
    let kernel_boot_id = lines.next().unwrap_or_default();
    let init_stat = lines.next().unwrap_or_default();

    if require_wsl && !version.to_ascii_lowercase().contains("wsl2") {
        return Err(HostError::new(
            DiagnosticKind::UnsupportedEnvironment,
            format!("WSL2 required; kernel reported: {version}"),
        ));
    }
    if !is_boot_id(kernel_boot_id) {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            "kernel boot ID is not a UUID",
        ));
    }
    if !init_stat.starts_with("1 (") {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            "PID 1 stat does not identify process 1",
        ));
    }
    let close_paren = init_stat.rfind(')').ok_or_else(|| {
        HostError::new(
            DiagnosticKind::MalformedOutput,
            "PID 1 stat has no command terminator",
        )
    })?;
    let fields = init_stat[close_paren + 1..]
        .split_whitespace()
        .collect::<Vec<_>>();
    let init_start_ticks = fields
        .get(19)
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| {
            HostError::new(
                DiagnosticKind::MalformedOutput,
                "PID 1 stat has no valid start time",
            )
        })?;

    Ok(LinuxRuntimeIdentity {
        kernel_boot_id: kernel_boot_id.to_owned(),
        init_start_ticks,
    })
}

fn parse_inventory(bytes: &[u8]) -> Result<Vec<DiscoveredSession>, HostError> {
    parse_tmux_name_records(bytes, 4, "tmux inventory")?
        .into_iter()
        .map(|record| {
            let server_pid = record.fields[0].parse::<u32>().map_err(|_| {
                HostError::new(DiagnosticKind::MalformedOutput, "invalid tmux server PID")
            })?;
            if server_pid == 0 {
                return Err(HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "invalid tmux server PID",
                ));
            }
            if !is_tmux_session_id(record.fields[1]) {
                return Err(HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "invalid tmux session ID",
                ));
            }
            let created_at = record.fields[2].parse::<u64>().map_err(|_| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "invalid tmux creation time",
                )
            })?;
            let attached_clients = record.fields[3].parse::<u32>().map_err(|_| {
                HostError::new(
                    DiagnosticKind::MalformedOutput,
                    "invalid tmux attached-client count",
                )
            })?;
            Ok(DiscoveredSession::new(
                record.name,
                SessionIdentity::new(server_pid, record.fields[1], created_at),
                attached_clients,
            ))
        })
        .collect()
}

struct TmuxNameRecord<'a> {
    fields: Vec<&'a str>,
    name: &'a str,
}

fn parse_tmux_name_records<'a>(
    bytes: &'a [u8],
    field_count: usize,
    subject: &str,
) -> Result<Vec<TmuxNameRecord<'a>>, HostError> {
    let mut remaining = decode(bytes, subject)?;
    let mut records = Vec::new();
    while !remaining.is_empty() {
        let mut fields = Vec::with_capacity(field_count);
        for _ in 0..field_count {
            fields.push(take_tmux_field(&mut remaining, subject)?);
        }
        let name_length = take_tmux_field(&mut remaining, subject)?
            .parse::<usize>()
            .map_err(|_| malformed_name_record(subject))?;
        let name = remaining
            .get(..name_length)
            .ok_or_else(|| malformed_name_record(subject))?;
        remaining = remaining
            .get(name_length..)
            .and_then(|suffix| suffix.strip_prefix('\n'))
            .ok_or_else(|| malformed_name_record(subject))?;
        records.push(TmuxNameRecord { fields, name });
    }
    Ok(records)
}

fn take_tmux_field<'a>(remaining: &mut &'a str, subject: &str) -> Result<&'a str, HostError> {
    let delimiter = remaining
        .find('|')
        .ok_or_else(|| malformed_name_record(subject))?;
    let (field, suffix) = remaining.split_at(delimiter);
    *remaining = &suffix[1..];
    Ok(field)
}

fn malformed_name_record(subject: &str) -> HostError {
    HostError::new(
        DiagnosticKind::MalformedOutput,
        format!("{subject} has an invalid length-prefixed session name"),
    )
}

fn observation(name: &str, supported: bool) -> ProbeObservation {
    ProbeObservation {
        name: name.to_owned(),
        exit_code: i32::from(!supported),
        stdout: if supported {
            "supported"
        } else {
            "unsupported"
        }
        .to_owned(),
        stderr: String::new(),
    }
}

fn decode<'a>(bytes: &'a [u8], subject: &str) -> Result<&'a str, HostError> {
    std::str::from_utf8(bytes).map_err(|_| {
        HostError::new(
            DiagnosticKind::MalformedOutput,
            format!("{subject} is not UTF-8"),
        )
    })
}

fn classify_command_failure(status: i32, stderr: &[u8], subject: &str) -> HostError {
    let stderr = String::from_utf8_lossy(stderr);
    let lower = stderr.to_ascii_lowercase();
    let kind = if status == 127 || lower.contains("no such file") {
        DiagnosticKind::ExecutableNotFound
    } else if lower.contains("permission denied") {
        DiagnosticKind::PermissionDenied
    } else {
        DiagnosticKind::Transport
    };
    HostError::new(kind, format!("{subject}: {}", stderr.trim()))
}

fn classify_session_command_failure(
    status: i32,
    stderr: &[u8],
    session: &str,
    operation: &str,
) -> HostError {
    let text = String::from_utf8_lossy(stderr);
    if is_no_server(&text) || is_missing_session(&text) {
        return HostError::new(
            DiagnosticKind::Transport,
            format!("Session ‘{session}’ is no longer running."),
        );
    }
    classify_command_failure(
        status,
        stderr,
        &format!("{operation} tmux session ‘{session}’"),
    )
}

fn session_replaced_after_confirmation(session: &str) -> HostError {
    HostError::new(
        DiagnosticKind::Transport,
        format!(
            "Session ‘{session}’ was replaced after confirmation. Review the new session before trying again."
        ),
    )
}

fn classify_admission_failure(status: i32, stderr: &[u8], subject: &str) -> HostError {
    let error = classify_command_failure(status, stderr, subject);
    if error.kind() == DiagnosticKind::Transport {
        HostError::new(
            DiagnosticKind::UnsupportedEnvironment,
            format!("tmux admission failed: {error}"),
        )
    } else {
        error
    }
}

fn is_no_server(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("no server running")
        || (lower.contains("error connecting") && lower.contains("no such file"))
}

fn is_server_stopping(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("server exited")
        || lower.contains("lost server")
        || (lower.contains("error connecting")
            && (lower.contains("connection refused") || lower.contains("connection reset")))
}

fn is_missing_session(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("can't find session") || lower.contains("no such session")
}

fn is_duplicate_session(stderr: &str) -> bool {
    stderr.to_ascii_lowercase().contains("duplicate session")
}

fn is_posix_absolute(path: &str) -> bool {
    path.starts_with('/')
}

fn is_project_path_input_absolute(path: &str) -> bool {
    if is_posix_absolute(path) || path.starts_with(r"\\") || path.starts_with("//") {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn resolve_wsl_unc_project_path(
    endpoint: &LocalEndpoint,
    path: &str,
) -> Result<Option<String>, HostError> {
    if !path.starts_with(r"\\") && !path.starts_with("//") {
        return Ok(None);
    }
    let normalized = path.replace('\\', "/");
    let mut components = normalized.trim_start_matches('/').split('/');
    let server = components.next().unwrap_or_default();
    if !server.eq_ignore_ascii_case("wsl.localhost") && !server.eq_ignore_ascii_case("wsl$") {
        return Ok(None);
    }
    let distro = components.next().unwrap_or_default();
    if distro.is_empty() || !distro.eq_ignore_ascii_case(endpoint.name()) {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            format!(
                "That folder belongs to WSL distro {distro:?}, but this host uses {}.",
                endpoint.name()
            ),
        ));
    }
    let suffix = components.collect::<Vec<_>>().join("/");
    Ok(Some(if suffix.is_empty() {
        "/".to_owned()
    } else {
        format!("/{suffix}")
    }))
}

fn is_boot_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn is_tmux_session_id(value: &str) -> bool {
    value.strip_prefix('$').is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn tmux_identity_equals(field: &str, value: &str) -> String {
    let mut condition = String::from("#{==:#{");
    condition.push_str(field);
    condition.push_str("},");
    condition.push_str(value);
    condition.push('}');
    condition
}

pub(crate) fn tmux_identity_condition(identity: &SessionIdentity) -> String {
    format!(
        "#{{&&:{},#{{&&:{},{}}}}}",
        tmux_identity_equals("pid", &identity.server_pid().to_string()),
        tmux_identity_equals("session_id", identity.session_id()),
        tmux_identity_equals("session_created", &identity.created_at().to_string()),
    )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::sync::{Arc, Mutex, atomic::AtomicBool};

    use super::*;

    const TEST_RUNTIME_OUTPUT: &[u8] = b"Linux 6.6.0-WSL2\n12345678-1234-1234-1234-123456789abc\n1 (init) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 42\n";

    #[derive(Clone)]
    struct KwtMutationRunner {
        calls: Arc<Mutex<Vec<Vec<String>>>>,
        mutation_timeouts: Arc<Mutex<Vec<Duration>>>,
        provider_timeouts: Arc<Mutex<Vec<Duration>>>,
        mutation_failure: Arc<Mutex<Option<String>>>,
        change_output: Arc<Mutex<Option<CommandOutput>>>,
        branch_failure: Arc<AtomicBool>,
        helper_exists: Arc<AtomicBool>,
        helper_matches: Arc<AtomicBool>,
        helper_executable: Arc<AtomicBool>,
    }

    impl Default for KwtMutationRunner {
        fn default() -> Self {
            Self {
                calls: Arc::default(),
                mutation_timeouts: Arc::default(),
                provider_timeouts: Arc::default(),
                mutation_failure: Arc::default(),
                change_output: Arc::default(),
                branch_failure: Arc::new(AtomicBool::new(false)),
                helper_exists: Arc::new(AtomicBool::new(true)),
                helper_matches: Arc::new(AtomicBool::new(true)),
                helper_executable: Arc::new(AtomicBool::new(true)),
            }
        }
    }

    impl KwtMutationRunner {
        fn branch_failure_output(&self, args: &[String]) -> Option<CommandOutput> {
            (self.branch_failure.load(Ordering::Acquire)
                && args.windows(2).any(|pair| pair == ["branches", "--json"]))
            .then(|| CommandOutput {
                status: 1,
                stdout: br#"{"error":{"code":"inventory_timeout","message":"branch inventory did not settle","retryable":true}}"#.to_vec(),
                stderr: Vec::new(),
            })
        }
    }

    impl CommandRunner for KwtMutationRunner {
        #[allow(
            clippy::too_many_lines,
            reason = "the fake runner keeps its complete argv-to-contract transcript together"
        )]
        fn run(
            &self,
            _program: &OsStr,
            args: &[OsString],
            _cancellation: &CancellationToken,
            timeout: Duration,
        ) -> io::Result<CommandOutput> {
            let args = args
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            let is_worktree_mutation = (args.iter().any(|argument| argument == "add")
                && args.iter().any(|argument| argument == "--no-launch"))
                || (args.iter().any(|argument| argument == "remove")
                    && args.iter().any(|argument| argument == "--if-generation"));
            if args.iter().any(|arg| arg == "changes") {
                self.calls.lock().unwrap().push(args.clone());
                return Ok(self
                    .change_output
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("change response"));
            }
            if is_worktree_mutation {
                self.mutation_timeouts
                    .lock()
                    .expect("mutation timeouts")
                    .push(timeout);
            }
            if args.windows(2).any(|pair| pair == ["pr", "list"]) {
                self.provider_timeouts
                    .lock()
                    .expect("provider timeouts")
                    .push(timeout);
            }
            self.calls.lock().expect("calls").push(args.clone());
            if args
                .windows(2)
                .any(|pair| pair == ["--expected-registration", "replacement-registration"])
            {
                return Ok(CommandOutput {
                    status: 1,
                    stdout: br#"{"error":{"code":"registration_changed","message":"the project registration changed before the operation began","retryable":true}}"#.to_vec(),
                    stderr: Vec::new(),
                });
            }
            if is_worktree_mutation
                && let Some(code) = self
                    .mutation_failure
                    .lock()
                    .expect("mutation failure")
                    .clone()
            {
                return Ok(CommandOutput {
                    status: 1,
                    stdout: format!(
                        r#"{{"error":{{"code":"{code}","message":"KWT inventory did not settle","retryable":true}}}}"#
                    )
                    .into_bytes(),
                    stderr: Vec::new(),
                });
            }
            if let Some(output) = self.branch_failure_output(&args) {
                return Ok(output);
            }
            if args.iter().any(|argument| argument == "/usr/bin/ln") {
                if self.helper_exists.swap(true, Ordering::AcqRel) {
                    return Ok(CommandOutput {
                        status: 1,
                        stdout: Vec::new(),
                        stderr: b"File exists".to_vec(),
                    });
                }
                self.helper_matches.store(true, Ordering::Release);
            }
            if args
                .windows(2)
                .any(|pair| pair == ["0755", test_kwt_helper_path().as_str()])
            {
                self.helper_executable.store(true, Ordering::Release);
            }
            if args
                .windows(2)
                .any(|pair| pair == [test_kwt_helper_path().as_str(), "version"])
                && !self.helper_executable.load(Ordering::Acquire)
            {
                return Ok(CommandOutput {
                    status: 126,
                    stdout: Vec::new(),
                    stderr: b"Permission denied".to_vec(),
                });
            }
            let stdout = if args.iter().any(|argument| argument == "/usr/bin/cat") {
                TEST_RUNTIME_OUTPUT.to_vec()
            } else if args.iter().any(|argument| argument == "/usr/bin/sha256sum") {
                let path = args.last().expect("helper digest path");
                if !path.contains(".tmp-") && !self.helper_exists.load(Ordering::Acquire) {
                    return Ok(CommandOutput {
                        status: 1,
                        stdout: Vec::new(),
                        stderr: b"No such file".to_vec(),
                    });
                }
                let digest =
                    if path.contains(".tmp-") || self.helper_matches.load(Ordering::Acquire) {
                        "b".repeat(64)
                    } else {
                        "c".repeat(64)
                    };
                format!("{digest}  helper\n").into_bytes()
            } else if args.last().is_some_and(|argument| argument == "version") {
                format!("kwt version {}\n", "a".repeat(40)).into_bytes()
            } else if args
                .last()
                .is_some_and(|argument| argument == "/usr/bin/env")
            {
                b"HOME=/home/test\n".to_vec()
            } else if args.iter().any(|argument| argument == "/usr/bin/wslpath") {
                b"/mnt/c/Users/test/code/widget\n".to_vec()
            } else if args.windows(2).any(|pair| pair == ["projects", "add"]) {
                br#"{"status":"registered","project":{"repository":"github.com/acme/widget","name":"widget","path":"/code/widget","last_touched":null,"registration_fingerprint":"opaque-registration"}}"#.to_vec()
            } else if args.windows(2).any(|pair| pair == ["projects", "remove"]) {
                br#"{"status":"unregistered","project":{"repository":"github.com/acme/widget","name":"widget","path":"/code/widget","last_touched":null}}"#.to_vec()
            } else if args.windows(2).any(|pair| pair == ["branches", "--json"]) {
                br#"[{"name":"feature/ready","label":"feature/ready","source":"origin/feature/ready","is_current":false,"is_remote":true,"last_commit":{"hash":"abc","message":"ready","author":"A","date":"2026-01-01T00:00:00Z"}}]"#.to_vec()
            } else if args.windows(2).any(|pair| pair == ["pr", "list"]) {
                br#"{"pull_requests":[{"id":"github:github.com/acme/widget#17","provider":"github","repository":{"provider":"github","identity":"github.com/acme/widget","host":"github.com","owner":"acme","name":"widget"},"number":17,"url":"https://github.com/acme/widget/pull/17","title":"Improve rendering","author":"octocat","source":{"branch":"feature/rendering","repository":{"provider":"github","identity":"github.com/octocat/widget","host":"github.com","owner":"octocat","name":"widget"},"is_fork":true},"target":{"branch":"main","repository":{"provider":"github","identity":"github.com/acme/widget","host":"github.com","owner":"acme","name":"widget"},"is_fork":false},"draft":false,"state":"open","head_sha":"0123456789abcdef0123456789abcdef01234567","imported":false}]}"#.to_vec()
            } else if args.windows(2).any(|pair| pair == ["pr", "import"]) {
                br#"{"status":"created","pull_request":{"id":"github:github.com/acme/widget#17","provider":"github","repository":{"provider":"github","identity":"github.com/acme/widget","host":"github.com","owner":"acme","name":"widget"},"number":17,"url":"https://github.com/acme/widget/pull/17","title":"Improve rendering","author":"octocat","source":{"branch":"feature/rendering","repository":{"provider":"github","identity":"github.com/octocat/widget","host":"github.com","owner":"octocat","name":"widget"},"is_fork":true},"target":{"branch":"main","repository":{"provider":"github","identity":"github.com/acme/widget","host":"github.com","owner":"acme","name":"widget"},"is_fork":false},"draft":false,"state":"open","head_sha":"0123456789abcdef0123456789abcdef01234567","imported":true},"project":{"identity":"github.com/acme/widget","name":"widget","path":"/code/widget"},"workspace":{"id":"workspace","repository":"github.com/acme/widget","branch":"pr-17-feature-rendering","path":"/worktrees/pr-17","generation":"11111111111111111111111111111111","state":"ready","session_name":"widget-pr-17","tmux_socket_name":"kwt-pr-a1b2","tmux_attach_mode":"protected"}}"#.to_vec()
            } else if (args.iter().any(|argument| argument == "add")
                && args.iter().any(|argument| argument == "--no-launch"))
                || (args.iter().any(|argument| argument == "remove")
                    && args.iter().any(|argument| argument == "--if-generation"))
            {
                Vec::new()
            } else if args.iter().any(|argument| argument == "projects") {
                br#"[{"repository":"github.com/acme/widget","name":"widget","path":"/code/widget","last_touched":null,"registration_fingerprint":"opaque-registration"}]"#.to_vec()
            } else if args.iter().any(|argument| {
                matches!(
                    argument.as_str(),
                    "workspace"
                        | "/usr/bin/install"
                        | "/usr/bin/test"
                        | "/usr/bin/dd"
                        | "/usr/bin/chmod"
                        | "/usr/bin/ln"
                        | "/usr/bin/rm"
                )
            }) {
                Vec::new()
            } else {
                return Err(io::Error::other(format!(
                    "unexpected KWT mutation command: {args:?}"
                )));
            };
            Ok(CommandOutput {
                status: 0,
                stdout,
                stderr: Vec::new(),
            })
        }

        fn run_with_input(
            &self,
            program: &OsStr,
            args: &[OsString],
            _input: &[u8],
            cancellation: &CancellationToken,
            timeout: Duration,
        ) -> io::Result<CommandOutput> {
            self.run(program, args, cancellation, timeout)
        }
    }

    fn kwt_mutation_host() -> (
        LocalHost<KwtMutationRunner>,
        KwtMutationRunner,
        LocalEndpoint,
        LinuxRuntimeIdentity,
    ) {
        kwt_mutation_host_with_config(LocalConfig::with_distro("Ubuntu").expect("config"))
    }

    fn test_kwt_helper_path() -> String {
        format!(
            "/home/test/.ghosthub/helpers/kwt/{}/{}/kwt",
            "a".repeat(40),
            "b".repeat(64)
        )
    }

    fn kwt_mutation_host_with_config(
        config: LocalConfig,
    ) -> (
        LocalHost<KwtMutationRunner>,
        KwtMutationRunner,
        LocalEndpoint,
        LinuxRuntimeIdentity,
    ) {
        let runner = KwtMutationRunner::default();
        let endpoint = LocalEndpoint::Wsl {
            distro: "Ubuntu".to_owned(),
        };
        let runtime = LinuxRuntimeIdentity {
            kernel_boot_id: "12345678-1234-1234-1234-123456789abc".to_owned(),
            init_start_ticks: 42,
        };
        let bundle =
            KwtBundle::new("a".repeat(40), "b".repeat(64), vec![1_u8]).expect("valid bundle");
        let host = LocalHost::wsl(
            config.with_kwt_bundle(bundle),
            runner.clone(),
            WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe").expect("WSL path"),
        );
        *host.verified_kwt.lock().expect("verified KWT") = Some(VerifiedKwtHelper {
            endpoint: endpoint.clone(),
            runtime: runtime.clone(),
            path: test_kwt_helper_path(),
        });
        (host, runner, endpoint, runtime)
    }

    #[test]
    fn remote_ssh_commands_are_pinned_inside_the_selected_wsl_distro() {
        let (host, _runner, endpoint, runtime) = kwt_mutation_host();
        let remote = host
            .remote_tmux_host(
                &endpoint,
                &runtime,
                RemoteTmuxConfig::default(),
                &CancellationToken::new(),
            )
            .expect("prepare WSL-backed SSH host");
        let (controller, ssh) = remote.commands();

        assert_eq!(
            controller.program(),
            OsStr::new(r"C:\Windows\System32\wsl.exe")
        );
        assert_eq!(
            controller.arguments(),
            [
                "--distribution",
                "Ubuntu",
                "--exec",
                "/bin/sh",
                "-c",
                LINUX_RUNTIME_GUARD_SCRIPT,
                "ghosthub-linux-runtime-guard",
                runtime.kernel_boot_id(),
                &runtime.init_start_ticks().to_string(),
                &test_kwt_helper_path(),
            ]
            .map(OsString::from)
        );
        assert_eq!(ssh.program(), OsStr::new(r"C:\Windows\System32\wsl.exe"));
        assert_eq!(
            ssh.arguments(),
            [
                "--distribution",
                "Ubuntu",
                "--exec",
                "/bin/sh",
                "-c",
                LINUX_RUNTIME_GUARD_SCRIPT,
                "ghosthub-linux-runtime-guard",
                runtime.kernel_boot_id(),
                &runtime.init_start_ticks().to_string(),
                "/usr/bin/ssh",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn matching_managed_kwt_helper_recovers_executable_permission() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        runner.helper_executable.store(false, Ordering::Release);
        let bundle = KwtBundle::new("a".repeat(40), "b".repeat(64), vec![1_u8]).expect("bundle");

        let helper = host
            .ensure_kwt_helper(&endpoint, &runtime, &bundle, &CancellationToken::new())
            .expect("repair matching managed helper");

        assert_eq!(helper, test_kwt_helper_path());
        assert!(runner.helper_executable.load(Ordering::Acquire));
        assert!(runner.calls.lock().expect("calls").iter().any(|args| {
            args.windows(3)
                .any(|window| window == ["/usr/bin/chmod", "0755", test_kwt_helper_path().as_str()])
        }));
    }

    #[test]
    fn kwt_project_mutations_use_exact_machine_readable_arguments() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        let cancellation = CancellationToken::new();
        let registered = host
            .register_kwt_project(&endpoint, &runtime, "/code/widget", &cancellation)
            .expect("register project");
        assert_eq!(registered.repository(), "github.com/acme/widget");
        let removed = host
            .remove_kwt_project(
                &endpoint,
                &runtime,
                "/code/widget",
                "github.com/acme/widget",
                "opaque-registration",
                &cancellation,
            )
            .expect("remove project");
        assert_eq!(removed.path(), "/code/widget");

        let calls = runner.calls.lock().expect("calls");
        assert!(calls.iter().any(|args| {
            args.ends_with(&[
                "projects".to_owned(),
                "add".to_owned(),
                "/code/widget".to_owned(),
                "--json".to_owned(),
            ])
        }));
        assert!(calls.iter().any(|args| {
            args.ends_with(&[
                "projects".to_owned(),
                "remove".to_owned(),
                "/code/widget".to_owned(),
                "--expected-repository".to_owned(),
                "github.com/acme/widget".to_owned(),
                "--expected-registration".to_owned(),
                "opaque-registration".to_owned(),
                "--json".to_owned(),
            ])
        }));
    }

    #[test]
    fn kwt_registration_preserves_literal_trailing_spaces() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        let cancellation = CancellationToken::new();
        let _ = host
            .register_kwt_project(&endpoint, &runtime, "/code/widget ", &cancellation)
            .expect("register project with trailing space");
        let resolved = host
            .register_kwt_directory(&endpoint, &runtime, "/srv/notes ", &cancellation)
            .expect("register directory with trailing space");
        assert_eq!(resolved, "/srv/notes ");

        let calls = runner.calls.lock().expect("calls");
        assert!(calls.iter().any(|args| {
            args.ends_with(&[
                "projects".to_owned(),
                "add".to_owned(),
                "/code/widget ".to_owned(),
                "--json".to_owned(),
            ])
        }));
        assert!(calls.iter().any(|args| {
            args.ends_with(&[
                "workspace".to_owned(),
                "add".to_owned(),
                "--".to_owned(),
                "/srv/notes ".to_owned(),
            ])
        }));
    }

    #[test]
    fn kwt_commands_use_the_configured_tmux_socket_directory() {
        let config = LocalConfig::configured(
            Some("Ubuntu".to_owned()),
            "/usr/bin/tmux",
            Some("/run/user/1000/ghosthub".to_owned()),
        )
        .expect("configured socket directory");
        let (host, runner, endpoint, runtime) = kwt_mutation_host_with_config(config);

        host.register_kwt_project(
            &endpoint,
            &runtime,
            "/code/widget",
            &CancellationToken::new(),
        )
        .expect("register project through configured tmux namespace");

        let calls = runner.calls.lock().expect("calls");
        assert!(calls.iter().any(|args| {
            args.windows(2).any(|pair| pair == ["projects", "add"])
                && args
                    .iter()
                    .any(|argument| argument == "TMUX_TMPDIR=/run/user/1000/ghosthub")
        }));
    }

    #[test]
    fn kwt_worktree_commands_use_exact_project_directory_and_no_launch() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        let cancellation = CancellationToken::new();

        let branches = host
            .list_kwt_branches(&endpoint, &runtime, "/code/widget", &cancellation)
            .expect("list branch candidates");
        assert_eq!(branches[0].name(), "feature/ready");
        assert_eq!(branches[0].source(), "origin/feature/ready");
        host.create_kwt_worktree(
            &endpoint,
            &runtime,
            &KwtWorktreeCreate::new(
                "/code/widget",
                "github.com/acme/widget",
                "opaque-registration",
                "feature/ready",
                Some("origin/feature/ready".to_owned()),
                false,
            ),
            &cancellation,
        )
        .expect("create existing remote branch worktree");
        host.remove_kwt_worktree(
            &endpoint,
            &runtime,
            "/code/widget",
            "/work/widget/feature-ready",
            "0123456789abcdef0123456789abcdef",
            "kwt-workspace-widget-feature-ready",
            None,
            false,
            &cancellation,
        )
        .expect("remove exact worktree while preserving its branch");
        let calls = runner.calls.lock().expect("calls");
        assert!(calls.iter().any(|args| {
            args.windows(2).any(|pair| pair == ["branches", "--json"])
                && args
                    .windows(2)
                    .any(|pair| pair == ["--chdir", "/code/widget"])
        }));
        assert!(calls.iter().any(|args| {
            args.ends_with(&[
                "add".to_owned(),
                "--from".to_owned(),
                "origin/feature/ready".to_owned(),
                "feature/ready".to_owned(),
                "--no-launch".to_owned(),
                "--expected-repository".to_owned(),
                "github.com/acme/widget".to_owned(),
                "--expected-registration".to_owned(),
                "opaque-registration".to_owned(),
            ]) && args
                .windows(2)
                .any(|pair| pair == ["--chdir", "/code/widget"])
        }));
        assert!(calls.iter().any(|args| {
            args.ends_with(&[
                "remove".to_owned(),
                "--if-generation".to_owned(),
                "0123456789abcdef0123456789abcdef".to_owned(),
                "--if-session-name".to_owned(),
                "kwt-workspace-widget-feature-ready".to_owned(),
                "--if-session-absent".to_owned(),
                "/work/widget/feature-ready".to_owned(),
            ]) && args
                .windows(2)
                .any(|pair| pair == ["--chdir", "/code/widget"])
        }));
        assert_eq!(
            *runner.mutation_timeouts.lock().expect("mutation timeouts"),
            vec![KWT_MUTATION_TIMEOUT, KWT_MUTATION_TIMEOUT]
        );
    }

    #[test]
    fn kwt_change_inspection_rejects_replaced_or_incomplete_results() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        let inspect = || {
            host.kwt_worktree_has_changes(
                &endpoint,
                &runtime,
                "github.com/acme/widget",
                "/code/widget",
                "/work/widget/topic",
                "0123456789abcdef0123456789abcdef",
                &CancellationToken::new(),
            )
        };
        let clean = serde_json::json!({
            "worktree": {
                "repository": "github.com/acme/widget",
                "path": "/work/widget/topic",
                "generation": "0123456789abcdef0123456789abcdef"
            },
            "changes": { "state": "clean" }
        });
        for field in ["repository", "path", "generation"] {
            let mut response = clean.clone();
            response["worktree"][field] = serde_json::Value::String("replacement".to_owned());
            *runner.change_output.lock().unwrap() = Some(CommandOutput {
                status: 0,
                stdout: serde_json::to_vec(&response).unwrap(),
                stderr: Vec::new(),
            });
            assert_eq!(inspect().unwrap_err().kind(), DiagnosticKind::Transport);
        }
        for state in [serde_json::Value::Null, serde_json::json!("unknown")] {
            let mut response = clean.clone();
            response["changes"]["state"] = state;
            *runner.change_output.lock().unwrap() = Some(CommandOutput {
                status: 0,
                stdout: serde_json::to_vec(&response).unwrap(),
                stderr: Vec::new(),
            });
            assert_eq!(
                inspect().unwrap_err().kind(),
                DiagnosticKind::MalformedOutput
            );
        }
        *runner.change_output.lock().unwrap() = Some(CommandOutput {
            status: 1,
            stdout: br#"{"error":{"code":"response_too_large","message":"Inspection is incomplete","retryable":false}}"#.to_vec(),
            stderr: Vec::new(),
        });
        assert!(inspect().is_err());
        *runner.change_output.lock().unwrap() = Some(CommandOutput {
            status: 0,
            stdout: serde_json::to_vec(&clean).unwrap(),
            stderr: Vec::new(),
        });
        assert!(!inspect().unwrap());
        assert!(
            runner
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|args| args.ends_with(&[
                    "changes".to_owned(),
                    "/work/widget/topic".to_owned(),
                    "--expected-repository".to_owned(),
                    "github.com/acme/widget".to_owned(),
                    "--expected-generation".to_owned(),
                    "0123456789abcdef0123456789abcdef".to_owned(),
                    "--json".to_owned(),
                ]))
        );
    }

    #[test]
    fn protected_kwt_removal_uses_the_exact_named_socket() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        let cancellation = CancellationToken::new();

        host.remove_kwt_worktree(
            &endpoint,
            &runtime,
            "/code/widget",
            "/work/widget/pr-17",
            "fedcba9876543210fedcba9876543210",
            "kwt-pr-widget-17",
            Some("kwt-pr-fedcba9876543210"),
            false,
            &cancellation,
        )
        .expect("remove an absent protected worktree session on its exact socket");

        let calls = runner.calls.lock().expect("calls");
        assert!(calls.iter().any(|args| {
            args.ends_with(&[
                "remove".to_owned(),
                "--if-generation".to_owned(),
                "fedcba9876543210fedcba9876543210".to_owned(),
                "--if-session-name".to_owned(),
                "kwt-pr-widget-17".to_owned(),
                "--if-session-absent".to_owned(),
                "--if-session-socket-name".to_owned(),
                "kwt-pr-fedcba9876543210".to_owned(),
                "/work/widget/pr-17".to_owned(),
            ]) && !args
                .iter()
                .any(|arg| arg == "--if-session-socket-directory")
                && args
                    .windows(2)
                    .any(|pair| pair == ["--chdir", "/code/widget"])
        }));
        assert_eq!(
            *runner.mutation_timeouts.lock().expect("mutation timeouts"),
            vec![KWT_MUTATION_TIMEOUT]
        );
    }

    #[test]
    fn kwt_pull_request_commands_keep_provider_logic_inside_the_pinned_helper() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        let cancellation = CancellationToken::new();
        let pull_requests = host
            .list_kwt_pull_requests(&endpoint, &runtime, "/code/widget", &cancellation)
            .expect("list pull requests");
        assert_eq!(pull_requests[0].id(), "github:github.com/acme/widget#17");
        let imported = host
            .import_kwt_pull_request(
                &endpoint,
                &runtime,
                &KwtPullRequestImportRequest::new(
                    "/code/widget",
                    "github.com/acme/widget",
                    "opaque-registration",
                    pull_requests[0].id(),
                ),
                &cancellation,
            )
            .expect("import pull request");
        assert_eq!(imported.workspace().tmux_socket_name(), Some("kwt-pr-a1b2"));

        let calls = runner.calls.lock().expect("calls");
        assert!(calls.iter().any(|args| {
            args.windows(2).any(|pair| pair == ["pr", "list"])
                && args
                    .windows(2)
                    .any(|pair| pair == ["--project", "/code/widget"])
                && args.windows(2).any(|pair| pair == ["--state", "open"])
                && args
                    .windows(2)
                    .any(|pair| pair == ["--chdir", "/code/widget"])
        }));
        assert!(calls.iter().any(|args| {
            args.windows(2).any(|pair| pair == ["pr", "import"])
                && args
                    .iter()
                    .any(|argument| argument == "github:github.com/acme/widget#17")
                && args
                    .windows(2)
                    .any(|pair| pair == ["--project", "/code/widget"])
                && args
                    .windows(2)
                    .any(|pair| pair == ["--expected-repository", "github.com/acme/widget"])
                && args
                    .windows(2)
                    .any(|pair| pair == ["--expected-registration", "opaque-registration"])
        }));
        assert_eq!(
            *runner.provider_timeouts.lock().expect("provider timeouts"),
            vec![KWT_PROVIDER_TIMEOUT]
        );
    }

    #[test]
    fn kwt_branch_list_preserves_structured_command_failures() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        runner.branch_failure.store(true, Ordering::Release);

        let error = host
            .list_kwt_branches(
                &endpoint,
                &runtime,
                "/code/widget",
                &CancellationToken::new(),
            )
            .expect_err("structured branch failure");

        assert_eq!(error.kind(), DiagnosticKind::Timeout);
        assert_eq!(
            error.to_string(),
            "branch inventory did not settle Try again."
        );
    }

    #[test]
    fn kwt_worktree_mutations_preserve_structured_inventory_timeouts() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        *runner.mutation_failure.lock().expect("mutation failure") =
            Some("inventory_timeout".to_owned());
        let cancellation = CancellationToken::new();

        let create_error = host
            .create_kwt_worktree(
                &endpoint,
                &runtime,
                &KwtWorktreeCreate::new(
                    "/code/widget",
                    "github.com/acme/widget",
                    "opaque-registration",
                    "feature/ready",
                    Some("origin/feature/ready".to_owned()),
                    false,
                ),
                &cancellation,
            )
            .expect_err("uncertain create must remain a timeout");
        let remove_error = host
            .remove_kwt_worktree(
                &endpoint,
                &runtime,
                "/code/widget",
                "/work/widget/feature-ready",
                "0123456789abcdef0123456789abcdef",
                "kwt-workspace-widget-feature-ready",
                None,
                false,
                &cancellation,
            )
            .expect_err("uncertain removal must remain a timeout");

        assert_eq!(create_error.kind(), DiagnosticKind::Timeout);
        assert_eq!(remove_error.kind(), DiagnosticKind::Timeout);
    }

    #[test]
    fn kwt_worktree_creation_rejects_a_changed_project_registration_before_add() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        let error = host
            .create_kwt_worktree(
                &endpoint,
                &runtime,
                &KwtWorktreeCreate::new(
                    "/code/widget",
                    "github.com/acme/widget",
                    "replacement-registration",
                    "feature/ready",
                    Some("origin/feature/ready".to_owned()),
                    false,
                ),
                &CancellationToken::new(),
            )
            .expect_err("a stale project registration must not grant mutation authority");

        assert!(error.to_string().contains("registration changed"));
        assert!(runner.calls.lock().expect("calls").iter().any(|args| {
            args.windows(2)
                .any(|pair| pair == ["--expected-registration", "replacement-registration"])
        }));
    }

    #[test]
    fn kwt_open_plan_is_re_runnable_and_uses_the_pinned_helper() {
        let (host, _runner, endpoint, runtime) = kwt_mutation_host();
        let plan = host
            .kwt_repair_or_open_plan(
                &endpoint,
                &runtime,
                &KwtWorktreeOpen::new(
                    "/work/widget/topic",
                    "github.com/acme/widget",
                    "registration-fingerprint",
                    "0123456789abcdef0123456789abcdef",
                    "widget-topic",
                ),
                AttachTerm::Xterm256Color,
                &CancellationToken::new(),
            )
            .expect("build worktree open plan");
        let args = plan
            .args()
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>();
        assert!(
            args.iter()
                .any(|argument| argument == "KWT_TMUX_CLIENT_FEATURES=hyperlinks")
        );
        assert!(
            args.windows(3)
                .any(|args| { args == [&test_kwt_helper_path(), "open", "/work/widget/topic",] })
        );
        assert!(
            args.windows(2)
                .any(|args| { args == ["--expected-repository", "github.com/acme/widget"] })
        );
        assert!(
            args.windows(2)
                .any(|args| { args == ["--expected-registration", "registration-fingerprint"] })
        );
        assert!(
            args.windows(2).any(|args| {
                args == ["--expected-generation", "0123456789abcdef0123456789abcdef"]
            })
        );
        assert!(
            args.windows(2)
                .any(|args| args == ["--expected-session", "widget-topic"])
        );
        assert!(
            args.iter()
                .any(|argument| argument == "TERM=xterm-256color")
        );
        assert!(args.windows(2).any(|args| args == ["/bin/sh", "-c"]));
        assert!(args.iter().any(|argument| argument.contains("exec \"$@\"")));
        assert!(
            plan.readiness_path()
                .starts_with("/tmp/.ghosthub-kwt-client-")
        );
        require_kwt_client_readiness_path(plan.readiness_path())
            .expect("plan uses a private canonical readiness path");
        assert_eq!(plan.target_name(), "widget-topic");
        assert_eq!(plan.clone(), plan);
    }

    #[test]
    fn captured_named_session_attach_plan_uses_the_exact_socket_and_identity() {
        let config = LocalConfig::configured(
            None,
            "/usr/bin/tmux",
            Some("/tmp/default-server".to_owned()),
        )
        .unwrap();
        let (host, _runner, endpoint, runtime) = kwt_mutation_host_with_config(config);
        let identity = SessionIdentity::new(42, "$7", 99);
        let target = LiveSessionTarget {
            endpoint,
            runtime,
            name: "widget-topic".to_owned(),
            socket_name: Some("kwt".to_owned()),
            identity: identity.clone(),
        };

        let plan = host.attach_live_session_plan_with_term(&target, AttachTerm::Xterm256Color);
        let args = plan
            .args()
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>();

        assert!(args.windows(2).any(|args| args == ["-L", "kwt"]));
        assert!(args.windows(2).any(|args| args == ["-u", "TMUX_TMPDIR"]));
        assert!(
            !args
                .iter()
                .any(|argument| argument.starts_with("TMUX_TMPDIR="))
        );
        assert!(args.iter().any(|argument| argument == "=$7:"));
        assert!(
            args.iter()
                .any(|argument| argument == "attach-session -E -t =$7")
        );
        assert_eq!(plan.target_name(), "widget-topic");
        assert_eq!(plan.identity(), &identity);
    }

    #[test]
    fn kwt_directory_workspace_open_plan_uses_exact_path_and_session() {
        let (host, _runner, endpoint, runtime) = kwt_mutation_host();
        let plan = host
            .kwt_directory_workspace_open_plan(
                &endpoint,
                &runtime,
                &KwtDirectoryWorkspaceOpen::new("/work/scratch", "scratch"),
                AttachTerm::Xterm256Color,
                &CancellationToken::new(),
            )
            .expect("build directory workspace open plan");
        let args = plan
            .args()
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>();

        assert!(
            args.windows(3)
                .any(|args| { args == [&test_kwt_helper_path(), "open", "/work/scratch"] })
        );
        assert!(
            args.windows(2)
                .any(|args| args == ["--expected-session", "scratch"])
        );
        assert_eq!(plan.target_name(), "scratch");
    }

    #[test]
    fn protected_kwt_attach_plan_uses_pr_attach_and_exact_socket_authority() {
        let (host, _runner, endpoint, runtime) = kwt_mutation_host();
        let plan = host
            .kwt_protected_attach_plan(
                &endpoint,
                &runtime,
                &KwtProtectedWorktreeOpen::new(
                    "/work/widget/pr-17",
                    "/code/widget",
                    "github.com/acme/widget",
                    "registration-fingerprint",
                    "0123456789abcdef0123456789abcdef",
                    "widget-pr-17",
                    "kwt-pr-a1b2",
                ),
                AttachTerm::Xterm256Color,
                &CancellationToken::new(),
            )
            .expect("build protected attach plan");
        let args = plan
            .args()
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>();
        assert!(
            args.iter()
                .any(|argument| argument == "KWT_TMUX_CLIENT_FEATURES=hyperlinks")
        );
        assert!(args.windows(4).any(|args| {
            args == [
                &test_kwt_helper_path(),
                "pr",
                "attach",
                "/work/widget/pr-17",
            ]
        }));
        assert!(
            args.windows(2)
                .any(|args| args == ["--project", "/code/widget"])
        );
        assert!(
            args.windows(2)
                .any(|args| { args == ["--expected-repository", "github.com/acme/widget"] })
        );
        assert!(
            args.windows(2)
                .any(|args| { args == ["--expected-registration", "registration-fingerprint"] })
        );
        assert!(
            args.windows(2).any(|args| {
                args == ["--expected-generation", "0123456789abcdef0123456789abcdef"]
            })
        );
        assert!(
            args.windows(2)
                .any(|args| args == ["--expected-session", "widget-pr-17"])
        );
        assert!(
            args.windows(2)
                .any(|args| args == ["--expected-socket", "kwt-pr-a1b2"])
        );
        assert_eq!(plan.target_name(), "widget-pr-17");
        assert!(require_kwt_socket_name("kwt-pr-a1b2").is_ok());
        assert!(require_kwt_socket_name("../default").is_err());
    }

    #[test]
    fn kwt_client_readiness_paths_are_strictly_scoped() {
        assert!(
            require_kwt_client_readiness_path(
                "/tmp/.ghosthub-kwt-client-0123456789abcdef0123456789abcdef"
            )
            .is_ok()
        );
        for path in [
            "/tmp/unrelated",
            "/tmp/.ghosthub-kwt-client-0123",
            "/tmp/.ghosthub-kwt-client-0123456789ABCDEF0123456789ABCDEF",
        ] {
            assert!(require_kwt_client_readiness_path(path).is_err());
        }
    }

    #[test]
    fn kwt_client_readiness_matches_only_the_recorded_process() {
        let attached = parse_kwt_client_identity(
            b"8|40|$1|90|95|/dev/pts/1|3.6\n7|42|$3|99|101|/dev/pts/2|3.6\n",
            7,
        )
        .expect("valid readiness inventory")
        .expect("recorded client is attached");

        assert_eq!(attached.session(), &SessionIdentity::new(42, "$3", 99));
        assert_eq!(
            attached.client(),
            Some(&session::TmuxClientIdentity::new(7, 101, "/dev/pts/2"))
        );
        let pre_guard = parse_kwt_client_identity(b"7|42|$3|99|101|/dev/pts/2|3.3a\n", 7)
            .expect("valid readiness inventory")
            .expect("recorded client is attached");
        assert_eq!(pre_guard.session(), &SessionIdentity::new(42, "$3", 99));
        assert_eq!(pre_guard.client(), None);
        assert_eq!(
            pre_guard.observed_client(),
            Some(&session::TmuxClientIdentity::new(7, 101, "/dev/pts/2"))
        );
        assert!(
            parse_kwt_client_identity(b"8|40|$1|90|95|/dev/pts/1|3.6\n", 7)
                .expect("unrelated clients are valid")
                .is_none()
        );
        assert!(parse_kwt_client_pid(b"007\n").is_err());
    }

    #[test]
    fn kwt_client_readiness_waits_through_an_empty_server_exit() {
        struct ReadinessRunner {
            response: Mutex<Option<CommandOutput>>,
            socket: Option<&'static str>,
        }
        impl CommandRunner for ReadinessRunner {
            fn run(
                &self,
                program: &OsStr,
                args: &[OsString],
                cancellation: &CancellationToken,
                timeout: Duration,
            ) -> io::Result<CommandOutput> {
                if args.iter().any(|arg| {
                    arg == "ghosthub-read-worktree-client"
                        || arg == "ghosthub-read-protected-worktree-client"
                }) {
                    return Ok(CommandOutput {
                        status: 0,
                        stdout: b"7\n".to_vec(),
                        stderr: Vec::new(),
                    });
                }
                if args.iter().any(|arg| arg == "list-clients") {
                    assert!(args.iter().any(|arg| arg == CLIENT_READINESS_FORMAT));
                    let socket = args.windows(2).find(|pair| pair[0] == "-L");
                    assert_eq!(socket.map(|pair| pair[1].to_str().unwrap()), self.socket);
                    return Ok(self
                        .response
                        .lock()
                        .unwrap()
                        .take()
                        .unwrap_or(CommandOutput {
                            status: 0,
                            stdout:
                                b"8|40|$1|90|95|/dev/pts/1|3.6\n7|42|$3|99|101|/dev/pts/2|3.6\n"
                                    .to_vec(),
                            stderr: Vec::new(),
                        }));
                }
                KwtMutationRunner::default().run(program, args, cancellation, timeout)
            }
        }
        let (_, _, endpoint, runtime) = kwt_mutation_host();
        for socket in [None, Some("kwt")] {
            for diagnostic in [
                "server exited unexpectedly",
                "no current target",
                "Permission denied",
            ] {
                let host = LocalHost::wsl(
                    LocalConfig::with_distro("Ubuntu").unwrap(),
                    ReadinessRunner {
                        response: Mutex::new(Some(CommandOutput {
                            status: 1,
                            stdout: Vec::new(),
                            stderr: diagnostic.as_bytes().to_vec(),
                        })),
                        socket,
                    },
                    WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe").unwrap(),
                );
                let cancellation = CancellationToken::new();
                let readiness = "/tmp/.ghosthub-kwt-client-0123456789abcdef0123456789abcdef";
                let query = || match socket {
                    Some(socket) => host.kwt_named_client_session_identity(
                        &endpoint,
                        &runtime,
                        readiness,
                        socket,
                        &cancellation,
                    ),
                    None => host.kwt_client_session_identity(
                        &endpoint,
                        &runtime,
                        readiness,
                        &cancellation,
                    ),
                };
                let first = query();
                if diagnostic == "Permission denied" {
                    assert_eq!(first.unwrap_err().kind(), DiagnosticKind::PermissionDenied);
                } else {
                    assert_eq!(first.unwrap(), None, "{socket:?}: {diagnostic}");
                    assert_eq!(
                        query().unwrap(),
                        Some(session::AttachedTmuxClient::new(
                            SessionIdentity::new(42, "$3", 99),
                            session::TmuxClientIdentity::new(7, 101, "/dev/pts/2"),
                        ))
                    );
                }
            }
        }
    }

    #[test]
    fn conflicting_kwt_helper_is_rejected_without_overwrite() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        runner.helper_matches.store(false, Ordering::Release);

        let error = host
            .register_kwt_project(
                &endpoint,
                &runtime,
                "/code/widget",
                &CancellationToken::new(),
            )
            .expect_err("a conflicting immutable helper must fail closed");

        let calls = runner.calls.lock().expect("calls");
        assert!(
            error
                .to_string()
                .contains("activate the managed KWT helper")
        );
        assert!(
            calls
                .iter()
                .any(|args| args.iter().any(|argument| argument == "/usr/bin/ln"))
        );
        assert!(!calls.iter().any(|args| {
            args.iter().any(|argument| argument == "/usr/bin/mv")
                || args.windows(2).any(|pair| pair == ["projects", "add"])
        }));
    }

    #[test]
    fn missing_kwt_helper_is_published_at_a_digest_qualified_path() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        *host.verified_kwt.lock().expect("verified KWT") = None;
        runner.helper_exists.store(false, Ordering::Release);

        host.register_kwt_project(
            &endpoint,
            &runtime,
            "/code/widget",
            &CancellationToken::new(),
        )
        .expect("publish and execute the pinned helper");

        let expected = test_kwt_helper_path();
        let calls = runner.calls.lock().expect("calls");
        assert!(calls.iter().any(|args| {
            args.iter().any(|argument| argument == "/usr/bin/ln") && args.last() == Some(&expected)
        }));
        assert!(calls.iter().any(|args| {
            args.windows(2).any(|pair| pair == ["projects", "add"])
                && args.iter().any(|argument| argument == &expected)
        }));
    }

    #[test]
    fn kwt_project_registration_resolves_windows_paths_inside_the_distro() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        let cancellation = CancellationToken::new();

        host.register_kwt_project(
            &endpoint,
            &runtime,
            r"C:\Users\test\code\widget",
            &cancellation,
        )
        .expect("register Windows project path");

        let calls = runner.calls.lock().expect("calls");
        assert!(calls.iter().any(|args| {
            args.ends_with(&[
                "/usr/bin/wslpath".to_owned(),
                "-a".to_owned(),
                "-u".to_owned(),
                r"C:\Users\test\code\widget".to_owned(),
            ])
        }));
        assert!(calls.iter().any(|args| {
            args.ends_with(&[
                "projects".to_owned(),
                "add".to_owned(),
                "/mnt/c/Users/test/code/widget".to_owned(),
                "--json".to_owned(),
            ])
        }));
    }

    #[test]
    fn kwt_project_registration_maps_the_selected_distros_unc_path_directly() {
        let (host, runner, endpoint, runtime) = kwt_mutation_host();
        let cancellation = CancellationToken::new();

        for path in [
            r"\\wsl.localhost\Ubuntu\home\test\code\widget",
            "//wsl.localhost/Ubuntu/home/test/code/widget",
        ] {
            host.register_kwt_project(&endpoint, &runtime, path, &cancellation)
                .expect("register WSL UNC project path");
        }

        let calls = runner.calls.lock().expect("calls");
        assert!(
            !calls
                .iter()
                .any(|args| { args.iter().any(|argument| argument == "/usr/bin/wslpath") })
        );
        assert_eq!(
            calls
                .iter()
                .filter(|args| {
                    args.ends_with(&[
                        "projects".to_owned(),
                        "add".to_owned(),
                        "/home/test/code/widget".to_owned(),
                        "--json".to_owned(),
                    ])
                })
                .count(),
            2
        );
    }

    #[test]
    fn kwt_project_registration_rejects_a_different_distros_unc_path() {
        let (host, _runner, endpoint, runtime) = kwt_mutation_host();
        let cancellation = CancellationToken::new();

        for path in [
            r"\\wsl.localhost\Debian\home\test\code\widget",
            "//wsl.localhost/Debian/home/test/code/widget",
        ] {
            let error = host
                .register_kwt_project(&endpoint, &runtime, path, &cancellation)
                .expect_err("a WSL UNC path cannot cross distro identity");

            assert_eq!(error.kind(), DiagnosticKind::MalformedOutput);
            assert!(error.to_string().contains("this host uses Ubuntu"));
        }
    }

    #[test]
    fn kwt_daemon_start_failures_are_actionable_and_hide_internal_cli_context() {
        let output = CommandOutput {
            status: 1,
            stdout: br#"{"error":{"code":"daemon_start_failed","message":"kwt daemon did not become ready","retryable":true}}"#.to_vec(),
            stderr: b"kwt projects: daemon_start_failed: kwt daemon did not become ready\n"
                .to_vec(),
        };

        let error = classify_kwt_command_failure(&output, "read KWT inventory");

        assert_eq!(error.kind(), DiagnosticKind::Transport);
        assert_eq!(
            error.to_string(),
            "KWT's background service did not start. Ghosthub will retry automatically."
        );
        assert!(!error.to_string().contains("daemon_start_failed"));
        assert!(!error.to_string().contains("kwt projects"));
    }

    #[test]
    fn kwt_cli_failures_do_not_expose_cobra_usage() {
        let output = CommandOutput {
            status: 1,
            stdout: Vec::new(),
            stderr: b"Error: stop the session before guarded worktree removal\nUsage:\n  kwt remove [pattern] [flags]\n\nFlags:\n  -h, --help\n"
                .to_vec(),
        };

        let error = classify_kwt_command_failure(&output, "remove KWT worktree");

        assert_eq!(error.kind(), DiagnosticKind::Transport);
        assert_eq!(
            error.to_string(),
            "remove KWT worktree: stop the session before guarded worktree removal"
        );
        assert!(!error.to_string().contains("Usage:"));
    }

    #[test]
    fn authoritative_herdr_lifecycle_updates_only_the_target_session() {
        let running = HerdrSessionRecord::new(
            "work",
            false,
            HerdrSessionState::Running,
            "/tmp/work",
            "/tmp/work.sock",
        );
        let other = HerdrSessionRecord::new(
            "other",
            false,
            HerdrSessionState::Running,
            "/tmp/other",
            "/tmp/other.sock",
        );
        let snapshot = HostSnapshot {
            endpoint: LocalEndpoint::Wsl {
                distro: "Ubuntu".to_owned(),
            },
            runtime: LinuxRuntimeIdentity {
                kernel_boot_id: "boot".to_owned(),
                init_start_ticks: 1,
            },
            creation_term: AttachTerm::Xterm256Color,
            sessions: Vec::new(),
            herdr: Box::new(HerdrInventory::Available {
                executable: "/usr/bin/herdr".to_owned(),
                sessions: vec![running.clone(), other.clone()],
                pane_split: true,
            }),
            herdr_core: Box::new(HerdrCoreInventory::Unavailable),
            zellij: Box::new(ZellijInventory::Unavailable),
        };
        let stopped = HerdrSessionRecord::new(
            "work",
            false,
            HerdrSessionState::Stopped,
            "/tmp/work",
            "/tmp/work.sock",
        );

        let stopped_snapshot = snapshot
            .with_herdr_lifecycle(
                HerdrLifecycleAction::Stop,
                "/usr/bin/herdr",
                &running,
                stopped.clone(),
            )
            .expect("stop response applies");
        assert_eq!(
            stopped_snapshot.herdr().sessions(),
            &[stopped, other.clone()]
        );

        let deleted_snapshot = stopped_snapshot
            .with_herdr_lifecycle(
                HerdrLifecycleAction::Delete,
                "/usr/bin/herdr",
                &other,
                other.clone(),
            )
            .expect("delete response applies");
        assert_eq!(deleted_snapshot.herdr().sessions().len(), 1);
        assert_eq!(deleted_snapshot.herdr().sessions()[0].name(), "work");
    }

    #[test]
    fn lifecycle_publication_rejects_changed_inventory_identity() {
        let confirmed = HerdrSessionRecord::new(
            "work",
            false,
            HerdrSessionState::Running,
            "/tmp/work",
            "/tmp/work.sock",
        );
        let stopped = HerdrSessionRecord::new(
            "work",
            false,
            HerdrSessionState::Stopped,
            "/tmp/work",
            "/tmp/work.sock",
        );
        let snapshot = |executable: &str, session: HerdrSessionRecord| HostSnapshot {
            endpoint: LocalEndpoint::Wsl {
                distro: "Ubuntu".to_owned(),
            },
            runtime: LinuxRuntimeIdentity {
                kernel_boot_id: "boot".to_owned(),
                init_start_ticks: 1,
            },
            creation_term: AttachTerm::Xterm256Color,
            sessions: Vec::new(),
            herdr: Box::new(HerdrInventory::Available {
                executable: executable.to_owned(),
                sessions: vec![session],
                pane_split: true,
            }),
            herdr_core: Box::new(HerdrCoreInventory::Unavailable),
            zellij: Box::new(ZellijInventory::Unavailable),
        };
        let replacement = HerdrSessionRecord::new(
            "work",
            false,
            HerdrSessionState::Running,
            "/tmp/replacement",
            "/tmp/replacement.sock",
        );

        assert!(
            snapshot("/opt/herdr-v2", confirmed.clone())
                .with_herdr_lifecycle(
                    HerdrLifecycleAction::Stop,
                    "/usr/bin/herdr",
                    &confirmed,
                    stopped.clone(),
                )
                .is_none()
        );
        assert!(
            snapshot("/usr/bin/herdr", replacement)
                .with_herdr_lifecycle(
                    HerdrLifecycleAction::Stop,
                    "/usr/bin/herdr",
                    &confirmed,
                    stopped.clone(),
                )
                .is_none()
        );
        assert!(
            snapshot("/usr/bin/herdr", stopped.clone())
                .with_herdr_lifecycle(
                    HerdrLifecycleAction::Stop,
                    "/usr/bin/herdr",
                    &confirmed,
                    stopped,
                )
                .is_none()
        );
    }

    #[test]
    fn missing_system_wsl_is_not_an_error() {
        let result = classify_wsl_presence(
            WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe").expect("absolute path"),
            Ok(false),
        )
        .expect("absence is supported");

        assert!(result.is_none());
    }

    #[test]
    fn unreadable_system_wsl_is_not_treated_as_absent() {
        let error = classify_wsl_presence(
            WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe").expect("absolute path"),
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied")),
        )
        .expect_err("presence failure is visible");

        assert_eq!(error.kind(), DiagnosticKind::PermissionDenied);
    }

    #[test]
    fn cached_admission_requires_the_same_endpoint_and_runtime() {
        let ubuntu = LocalEndpoint::Wsl {
            distro: "Ubuntu".to_owned(),
        };
        let debian = LocalEndpoint::Wsl {
            distro: "Debian".to_owned(),
        };
        let runtime = LinuxRuntimeIdentity {
            kernel_boot_id: "shared-wsl-kernel".to_owned(),
            init_start_ticks: 42,
        };
        let restarted = LinuxRuntimeIdentity {
            kernel_boot_id: "shared-wsl-kernel".to_owned(),
            init_start_ticks: 43,
        };

        assert!(admission_matches(&ubuntu, &runtime, &ubuntu, &runtime));
        assert!(!admission_matches(&ubuntu, &runtime, &debian, &runtime));
        assert!(!admission_matches(
            &ubuntu,
            &runtime,
            &LocalEndpoint::Native,
            &runtime
        ));
        assert!(!admission_matches(&ubuntu, &runtime, &ubuntu, &restarted));
    }

    #[test]
    fn uncertain_cleanup_removes_creation_at_the_settle_deadline() {
        let elapsed = Cell::new(Duration::ZERO);
        let exists = Cell::new(false);
        let late_creation_ran = Cell::new(false);

        settle_uncertain_cleanup(
            || elapsed.get(),
            |delay| {
                let next = elapsed.get() + delay;
                elapsed.set(next);
                if next >= UNCERTAIN_CLEANUP_SETTLE.saturating_sub(UNCERTAIN_CLEANUP_DELAY)
                    && !late_creation_ran.replace(true)
                {
                    exists.set(true);
                }
            },
            |_remaining| exists.set(false),
        );

        assert!(late_creation_ran.get());
        assert!(elapsed.get() >= UNCERTAIN_CLEANUP_SETTLE);
        assert!(!exists.get(), "the final removal must follow late creation");
    }

    #[test]
    fn local_creation_is_one_atomic_scrubbed_client_command() {
        let host = LocalHost::wsl(
            LocalConfig::configured(
                Some("Ubuntu Work".to_owned()),
                "/opt/tmux/bin/tmux",
                Some("/run/user/1000/ghosthub".to_owned()),
            )
            .expect("valid config"),
            crate::StdCommandRunner,
            WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe")
                .expect("absolute WSL path"),
        );
        let endpoint = LocalEndpoint::Wsl {
            distro: "Ubuntu Work".to_owned(),
        };
        let (plan, receipt) = host
            .create_once_with_term(
                &endpoint,
                SessionName::parse("release work").expect("valid name"),
                AttachTerm::Xterm256Color,
            )
            .expect("creation plan");
        let (program, args, target) = plan.into_parts();

        assert_eq!(program, r"C:\Windows\System32\wsl.exe");
        assert_eq!(target.as_str(), "release work");
        assert_eq!(
            args,
            [
                "--distribution",
                "Ubuntu Work",
                "--exec",
                "/usr/bin/env",
                "-u",
                "TMUX",
                "-u",
                "TMUX_PANE",
                "-u",
                "TMUX_TMPDIR",
                "TERM=xterm-256color",
                "TMUX_TMPDIR=/run/user/1000/ghosthub",
                "/opt/tmux/bin/tmux",
                "-T",
                "hyperlinks",
                "new-session",
                "-A",
                "-E",
                "-s",
                "release work",
                ";",
                "run-shell",
                "-b",
            ]
            .into_iter()
            .map(OsString::from)
            .chain([OsString::from(format!(
                "/bin/sh -c 'umask 077; set -C; /usr/bin/printf \"%s|%s|%s|%s|%s|%s|%s|!\" \"$1\" \"$2\" \"$3\" \"$4\" \"$5\" \"$6\" \"$9\" > \"$7\" && /usr/bin/mv -T -- \"$7\" \"$8\"' ghosthub-receipt '#{{pid}}' '#{{session_id}}' '#{{session_created}}' '#{{client_pid}}' '#{{client_created}}' '#{{client_tty}}' '{}' '{}' '#{{version}}'",
                receipt.staging_path, receipt.path
            ))])
            .collect::<Vec<_>>()
        );
        assert!(receipt.path.starts_with("/tmp/.ghosthub-create-"));
        assert_eq!(receipt.staging_path, format!("{}.tmp", receipt.path));
    }

    #[test]
    fn herdr_launch_is_one_scrubbed_argv_only_client_command() {
        let host = LocalHost::wsl(
            LocalConfig::with_distro("Ubuntu Work").expect("valid config"),
            crate::StdCommandRunner,
            WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe")
                .expect("absolute WSL path"),
        );
        let endpoint = LocalEndpoint::Wsl {
            distro: "Ubuntu Work".to_owned(),
        };
        let plan = host.herdr_launch_once(
            &endpoint,
            "/home/test/.local/bin/herdr",
            HerdrLaunchTarget::created(
                session::HerdrSessionName::parse("review.fix_1").expect("valid name"),
            ),
            false,
            AttachTerm::Xterm256Color,
        );
        let (program, args, target) = plan.into_parts();

        assert_eq!(program, r"C:\Windows\System32\wsl.exe");
        assert_eq!(target.as_str(), "review.fix_1");
        assert_eq!(
            args.first().and_then(|value| value.to_str()),
            Some("--distribution")
        );
        assert!(args.windows(2).any(|pair| pair == ["-u", "HERDR_ENV"]));
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-u", "HERDR_ACTIVE_PANE_CWD"])
        );
        assert!(args.iter().any(|arg| arg == "TERM=xterm-256color"));
        assert_eq!(
            args.iter()
                .rev()
                .take(3)
                .rev()
                .map(OsString::as_os_str)
                .collect::<Vec<_>>(),
            [
                OsStr::new("/home/test/.local/bin/herdr"),
                OsStr::new("--session"),
                OsStr::new("review.fix_1"),
            ]
        );

        let baseline = host.herdr_launch_once(
            &endpoint,
            "/home/test/.local/bin/herdr",
            HerdrLaunchTarget::created(
                session::HerdrSessionName::parse("baseline").expect("valid name"),
            ),
            false,
            AttachTerm::Xterm,
        );
        let (_, baseline_args, _) = baseline.into_parts();
        assert!(baseline_args.iter().any(|arg| arg == "TERM=xterm"));
        assert!(!baseline_args.iter().any(|arg| arg == "TERM=xterm-256color"));
    }

    #[derive(Clone, Default)]
    struct ImageStageRunner {
        recorded_input: Arc<std::sync::Mutex<Option<Vec<u8>>>>,
        recorded_timeout: Arc<std::sync::Mutex<Option<Duration>>>,
        recorded_args: Arc<std::sync::Mutex<Option<Vec<OsString>>>>,
        stage_stdout: Arc<std::sync::Mutex<String>>,
        stage_status: Arc<std::sync::Mutex<i32>>,
    }

    impl CommandRunner for ImageStageRunner {
        fn run(
            &self,
            _program: &OsStr,
            args: &[OsString],
            _cancellation: &CancellationToken,
            _timeout: Duration,
        ) -> std::io::Result<CommandOutput> {
            let text = args
                .iter()
                .map(|arg| arg.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ");
            if text.contains("/proc/sys/kernel/random/boot_id") {
                return Ok(CommandOutput {
                    status: 0,
                    stdout: b"Linux version 6.6.0-microsoft-standard-WSL2\n11111111-2222-3333-4444-555555555555\n1 (systemd) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 42\n"
                        .to_vec(),
                    stderr: Vec::new(),
                });
            }
            Err(std::io::Error::other(format!(
                "unexpected run call: {text}"
            )))
        }

        fn run_with_input(
            &self,
            _program: &OsStr,
            args: &[OsString],
            input: &[u8],
            _cancellation: &CancellationToken,
            timeout: Duration,
        ) -> std::io::Result<CommandOutput> {
            *self.recorded_input.lock().expect("input") = Some(input.to_vec());
            *self.recorded_timeout.lock().expect("timeout") = Some(timeout);
            *self.recorded_args.lock().expect("args") = Some(args.to_vec());
            Ok(CommandOutput {
                status: *self.stage_status.lock().expect("status"),
                stdout: self
                    .stage_stdout
                    .lock()
                    .expect("stdout")
                    .as_bytes()
                    .to_vec(),
                stderr: Vec::new(),
            })
        }
    }

    #[test]
    fn stage_pasted_image_pipes_bytes_checks_runtime_and_validates_path() {
        let runner = ImageStageRunner::default();
        *runner.stage_stdout.lock().expect("stdout") =
            "banner\nGHOSTHUB_IMAGE_PASTE\t/home/dev/.ghosthub/paste-images/paste-local.png\n"
                .to_owned();
        let host = LocalHost::wsl(
            LocalConfig::with_distro("Ubuntu").expect("config"),
            runner.clone(),
            WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe").expect("wsl path"),
        );
        let endpoint = LocalEndpoint::Wsl {
            distro: "Ubuntu".to_owned(),
        };
        let runtime = LinuxRuntimeIdentity {
            kernel_boot_id: "11111111-2222-3333-4444-555555555555".to_owned(),
            init_start_ticks: 42,
        };
        let payload = b"\x89PNG\r\n\x1a\npng-bytes";

        let staged = host
            .stage_pasted_image_named(
                &endpoint,
                &runtime,
                "paste-local.png",
                None,
                payload,
                &CancellationToken::new(),
            )
            .expect("stage local image");

        assert_eq!(staged, "/home/dev/.ghosthub/paste-images/paste-local.png");
        assert_eq!(
            runner.recorded_input.lock().expect("input").as_deref(),
            Some(payload.as_slice())
        );
        assert_eq!(
            *runner.recorded_timeout.lock().expect("timeout"),
            Some(crate::image_paste::upload_timeout(payload.len()))
        );
        let args = runner.recorded_args.lock().expect("args").clone().unwrap();
        assert_eq!(args[0], "--distribution");
        assert_eq!(args[1], "Ubuntu");

        *runner.stage_stdout.lock().expect("stdout") =
            "GHOSTHUB_IMAGE_PASTE\t/home/dev/.ghosthub/paste-images/paste-wrong.png\n".to_owned();
        let mismatch = host
            .stage_pasted_image_named(
                &endpoint,
                &runtime,
                "paste-local.png",
                None,
                payload,
                &CancellationToken::new(),
            )
            .expect_err("mismatched filename must fail");
        assert_eq!(mismatch.kind(), DiagnosticKind::MalformedOutput);
        assert!(mismatch.to_string().contains("did not confirm"));

        let empty = host
            .stage_pasted_image(&endpoint, &runtime, &[], &CancellationToken::new())
            .expect_err("empty image must fail");
        assert_eq!(empty.kind(), DiagnosticKind::MalformedOutput);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_herdr_core_uses_account_login_shell_and_scrubs_control_vars() {
        use std::os::unix::fs::PermissionsExt;
        use std::path::{Path, PathBuf};

        struct ScopedEnvRunner {
            home: PathBuf,
            shell: String,
        }

        impl CommandRunner for ScopedEnvRunner {
            fn run(
                &self,
                program: &OsStr,
                args: &[OsString],
                _cancellation: &CancellationToken,
                _timeout: Duration,
            ) -> io::Result<CommandOutput> {
                let output = std::process::Command::new(program)
                    .args(args)
                    .env("HOME", &self.home)
                    .env("SHELL", &self.shell)
                    .env("PATH", "/usr/bin:/bin")
                    .env("HC_SESSION", "leaked")
                    .env("HERDR_SESSION", "leaked")
                    .output()?;
                Ok(CommandOutput {
                    status: output.status.code().unwrap_or(1),
                    stdout: output.stdout,
                    stderr: output.stderr,
                })
            }
        }

        let (shell_path, profile_name) = if Path::new("/bin/bash").is_file() {
            ("/bin/bash", ".bash_profile")
        } else if Path::new("/bin/zsh").is_file() {
            ("/bin/zsh", ".zprofile")
        } else {
            panic!("expected /bin/bash or /bin/zsh for login-shell discovery test");
        };

        let root = std::env::temp_dir().join(format!(
            "ghosthub-herdr-core-login-shell-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let bin_dir = root.join("login-only-bin");
        std::fs::create_dir_all(&bin_dir).expect("create login-only bin dir");
        let fake_hc = bin_dir.join("herdr-core");
        std::fs::write(&fake_hc, "#!/bin/sh\nexit 0\n").expect("write fake herdr-core");
        let mut perms = std::fs::metadata(&fake_hc)
            .expect("stat fake herdr-core")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_hc, perms).expect("chmod fake herdr-core");

        // Place PATH update ONLY in the shell-specific login profile (not .profile),
        // and fail if inherited HC_SESSION/HERDR_SESSION leak into the login shell.
        std::fs::write(
            root.join(profile_name),
            format!(
                "if [ -n \"${{HC_SESSION:-}}\" ] || [ -n \"${{HERDR_SESSION:-}}\" ]; then exit 99; fi\n\
                 export PATH=\"{}:$PATH\"\n",
                bin_dir.display()
            ),
        )
        .expect("write login profile");

        let host = LocalHost::with_executable(
            LocalConfig::default(),
            ScopedEnvRunner {
                home: root.clone(),
                shell: shell_path.to_owned(),
            },
            LocalExecutable::Native,
        );
        let resolved = host
            .resolve_herdr_core_executable(&LocalEndpoint::Native, &CancellationToken::new())
            .expect("login shell probe succeeds");

        let _ = std::fs::remove_dir_all(&root);

        match resolved {
            herdr_core::ExecutableProbe::Available(path) => {
                assert_eq!(path, fake_hc.to_string_lossy());
            }
            herdr_core::ExecutableProbe::Unavailable => {
                panic!("expected account login shell to discover herdr-core");
            }
        }
    }
}
