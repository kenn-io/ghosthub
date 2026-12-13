//! Per-host T3 Code coordinator (`T3HostEndpoint`) and process-wide registry
//! (`T3HostEndpointManager`) with route/generation fencing, single-flight
//! pairing and project registration, and shared discovery.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use model::t3::{
    T3ModelSelection, T3ProjectSummary, T3ServerSearchHit, T3ServerSearchResult, T3ThreadSummary,
    normalize_host_key,
};
use url::Url;

use crate::t3::client::{
    ExchangeCookieError, SessionValidationResult, ShellFetchError, WsRpcError,
    exchange_pairing_token, fetch_environment_descriptor, fetch_shell_snapshot, send_websocket_rpc,
    validate_session,
};
use crate::t3::local_process::{
    OsLocalProcessVerifier, T3LocalProcessVerifier, T3LoopbackAddressFamily, is_local_process_alive,
};
#[cfg(windows)]
use crate::t3::protocol::sanitized_version;
use crate::t3::protocol::{
    DecodedCommandResponse, DecodedSearchResponse, ParsedShellSnapshot, SUPPORTED_PROTOCOL_VERSION,
    T3CommandRpc, T3EnvironmentDescriptor, T3LoopbackHost, T3RuntimeParseOutcome, T3RuntimeProbe,
    T3RuntimeState, T3SearchRpc, T3ShellParser, format_utc_rfc3339, host_data_store_identifier,
    random_uuid_v4,
};
use crate::t3::proxy::T3ViewLease;
use crate::t3::storage::{T3SessionCookie, T3SessionCookieStore};
use crate::t3::tunnel::{
    T3LocalServerProxy, T3SshTunnel, T3SshTunnelCommand, T3Tunnel, T3TunnelViewLeaseResult,
};
use crate::{CancellationToken, CommandOutput, CommandRunner, SshExecutable, SshLease, SshTarget};

const DEFAULT_UNAVAILABLE_PROBE_COOLDOWN: Duration = Duration::from_mins(5);

/// Result of polling a host's T3 Code server for threads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum T3DiscoveryResult {
    Available {
        threads: Vec<T3ThreadSummary>,
        server_origin: Option<String>,
        environment_id: Option<String>,
        projects: Vec<T3ProjectSummary>,
    },
    Unavailable,
    Failure(String),
}

/// Prepared loopback origin and host-isolated profile identifier ready for a view.
#[derive(Debug)]
pub struct T3PreparedEndpoint {
    pub origin: Url,
    pub data_store_identifier: String,
    pub environment_id: String,
    pub used_fast_path: bool,
    pub listener_lease: Option<T3ViewLease>,
    /// The host's T3 Code session, for an embedded view to install in its own
    /// isolated profile before loading `origin`. Never hand it to a system
    /// browser.
    pub session_cookie: T3SessionCookie,
}

/// Errors returned while preparing or pairing a T3 Code endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum T3EndpointError {
    UnsupportedHost,
    UnsupportedProtocolVersion(u32),
    ServerUnavailable,
    CliUnavailable,
    PairingFailed(String),
    TokenMissing,
    SessionExchangeFailed(u16),
    MissingSessionCookie,
    TunnelFailed(String),
    Cancelled,
}

impl fmt::Display for T3EndpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedHost => {
                f.write_str("T3 Code hosting is supported on local and connected POSIX SSH hosts.")
            }
            Self::UnsupportedProtocolVersion(version) => {
                write!(f, "Unsupported T3 Code protocol version {version}.")
            }
            Self::ServerUnavailable => {
                f.write_str("No running T3 Code server was found on this host.")
            }
            Self::CliUnavailable => f.write_str("The `t3` CLI is unavailable on this host."),
            Self::PairingFailed(detail) => write!(f, "T3 Code pairing failed: {detail}"),
            Self::TokenMissing => f.write_str("T3 Code pairing did not return a token."),
            Self::SessionExchangeFailed(status) => {
                write!(f, "T3 Code rejected the pairing token (HTTP {status}).")
            }
            Self::MissingSessionCookie => f.write_str("T3 Code did not issue a session cookie."),
            Self::TunnelFailed(detail) => f.write_str(detail),
            Self::Cancelled => f.write_str("Cancelled."),
        }
    }
}

impl std::error::Error for T3EndpointError {}

/// Failure modes for settling a T3 Code thread over its WebSocket RPC.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum T3SettleError {
    InvalidThread,
    Disconnected,
    EnvironmentMismatch,
    Cancelled,
    TimedOut,
    ServerRejected(Option<String>),
    RequestFailed(String),
}

impl T3SettleError {
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::InvalidThread => "That T3 Code thread could not be identified.".to_owned(),
            Self::Disconnected => "T3 Code is not connected on this host.".to_owned(),
            Self::EnvironmentMismatch => {
                "That T3 Code thread belongs to a different server environment.".to_owned()
            }
            Self::Cancelled => "Settling the T3 Code thread was cancelled.".to_owned(),
            Self::TimedOut => "Timed out waiting for T3 Code to settle that thread.".to_owned(),
            Self::ServerRejected(Some(reason)) if !reason.is_empty() => {
                format!("T3 Code could not settle that thread: {reason}")
            }
            Self::ServerRejected(_) => "T3 Code could not settle that thread.".to_owned(),
            Self::RequestFailed(reason) => {
                format!("Could not reach T3 Code to settle that thread: {reason}")
            }
        }
    }
}

impl fmt::Display for T3SettleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for T3SettleError {}

/// Failure modes for creating a T3 Code thread over its WebSocket RPC.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum T3CreateThreadError {
    InvalidProject,
    Disconnected,
    HostRouteChanged,
    NoModelAvailable,
    Cancelled,
    TimedOut,
    ServerRejected(Option<String>),
    RequestFailed(String),
}

impl T3CreateThreadError {
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::InvalidProject => {
                "Choose a project or enter a valid folder path.".to_owned()
            }
            Self::Disconnected => {
                "This host's T3 Code server is not currently connected.".to_owned()
            }
            Self::HostRouteChanged => {
                "This host's SSH connection changed. Refreshing projects—please try again."
                    .to_owned()
            }
            Self::NoModelAvailable => "No enabled T3 Code provider or model is available on this host yet. Configure a provider in T3 Code first.".to_owned(),
            Self::Cancelled => "Cancelled.".to_owned(),
            Self::TimedOut => "Timed out waiting for T3 Code to create that thread.".to_owned(),
            Self::ServerRejected(Some(reason)) if !reason.is_empty() => {
                format!("T3 Code could not create that thread: {reason}")
            }
            Self::ServerRejected(_) => "T3 Code could not create that thread.".to_owned(),
            Self::RequestFailed(reason) => {
                format!("Could not reach T3 Code to create that thread: {reason}")
            }
        }
    }
}

impl fmt::Display for T3CreateThreadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for T3CreateThreadError {}

/// SSH execution context borrowed from a connected remote host snapshot.
#[derive(Clone)]
pub struct T3SshHostContext {
    pub target: SshTarget,
    pub ssh_executable: SshExecutable,
    pub lease: SshLease,
    pub runner: Arc<dyn CommandRunner>,
}

impl fmt::Debug for T3SshHostContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("T3SshHostContext")
            .field("target", &self.target)
            .field("route_identity", &self.lease.result().route_identity())
            .finish_non_exhaustive()
    }
}

/// Target host for a T3 Code operation.
#[derive(Clone, Debug)]
pub enum T3CommandHost {
    Local,
    Ssh(T3SshHostContext),
}

impl T3CommandHost {
    #[must_use]
    pub fn destination_key(&self) -> String {
        match self {
            Self::Local => "local".to_owned(),
            Self::Ssh(ctx) => T3SshTunnelCommand::destination_key(&ctx.target),
        }
    }

    #[must_use]
    pub fn route_identity(&self) -> &str {
        match self {
            Self::Local => "local",
            Self::Ssh(ctx) => ctx.lease.result().route_identity(),
        }
    }

    #[must_use]
    pub const fn is_ssh(&self) -> bool {
        matches!(self, Self::Ssh(_))
    }
}

pub type LocalRuntimeProbeFn = Arc<dyn Fn() -> T3RuntimeParseOutcome + Send + Sync>;
pub type TunnelOpenerFn = Arc<
    dyn Fn(
            &T3SshHostContext,
            T3LoopbackHost,
            u16,
            &str,
            &CancellationToken,
        ) -> Result<Arc<dyn T3Tunnel>, String>
        + Send
        + Sync,
>;
pub type ClockFn = Arc<dyn Fn() -> SystemTime + Send + Sync>;
pub type LocalPairRunnerFn =
    Arc<dyn Fn(&T3RuntimeState, &CancellationToken) -> Result<CommandOutput, String> + Send + Sync>;

/// Construction overrides for `T3HostEndpoint` (used by production defaults and
/// deterministic unit/integration tests).
pub struct T3EndpointConfig {
    pub cookie_store: Arc<T3SessionCookieStore>,
    pub local_process_verifier: Arc<dyn T3LocalProcessVerifier>,
    pub local_runtime_probe: LocalRuntimeProbeFn,
    pub local_pair_runner: LocalPairRunnerFn,
    pub tunnel_opener: TunnelOpenerFn,
    pub now: ClockFn,
    pub unavailable_probe_cooldown: Duration,
}

impl T3EndpointConfig {
    #[must_use]
    pub fn production(cookie_store: Arc<T3SessionCookieStore>) -> Self {
        Self {
            cookie_store,
            local_process_verifier: Arc::new(OsLocalProcessVerifier),
            local_runtime_probe: Arc::new(default_local_runtime_probe),
            local_pair_runner: Arc::new(default_local_pair_runner),
            tunnel_opener: Arc::new(|ssh, remote_host, remote_port, expected_route, cancel| {
                T3SshTunnel::open(
                    &ssh.target,
                    &ssh.ssh_executable,
                    ssh.lease.clone(),
                    Arc::clone(&ssh.runner),
                    remote_host,
                    remote_port,
                    expected_route,
                    cancel,
                )
            }),
            now: Arc::new(SystemTime::now),
            unavailable_probe_cooldown: DEFAULT_UNAVAILABLE_PROBE_COOLDOWN,
        }
    }
}

#[derive(Clone)]
struct CachedEndpointSession {
    destination_key: String,
    route_identity: String,
    environment_id: String,
    local_origin: Url,
    cookie: T3SessionCookie,
    project_names_by_id: HashMap<String, String>,
    projects: Vec<T3ProjectSummary>,
    default_model_selection_by_project_id: HashMap<String, T3ModelSelection>,
    fallback_model_selection: Option<T3ModelSelection>,
    fallback_runtime_mode: Option<String>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct RegisteredProjectKey {
    route_identity: String,
    environment_id: String,
    normalized_path: String,
}

#[derive(Clone)]
struct CachedRegisteredProject {
    summary: T3ProjectSummary,
    sequence: u64,
}

struct EndpointState {
    active_tunnel: Option<Arc<dyn T3Tunnel>>,
    active_tunnel_generation: u64,
    active_destination_key: Option<String>,
    active_route_identity: Option<String>,
    route_epoch: u64,
    is_shut_down: bool,
    has_observed_running_server: bool,
    unavailable_probe_cooldown_until: Option<SystemTime>,
    cached_session: Option<CachedEndpointSession>,
    registration_sequence: u64,
    next_discovery_sequence: u64,
    last_published_discovery_sequence: u64,
    registered_projects_by_key: HashMap<RegisteredProjectKey, CachedRegisteredProject>,
}

impl EndpointState {
    fn new() -> Self {
        Self {
            active_tunnel: None,
            active_tunnel_generation: 0,
            active_destination_key: None,
            active_route_identity: None,
            route_epoch: 0,
            is_shut_down: false,
            has_observed_running_server: false,
            unavailable_probe_cooldown_until: None,
            cached_session: None,
            registration_sequence: 0,
            next_discovery_sequence: 0,
            last_published_discovery_sequence: 0,
            registered_projects_by_key: HashMap::new(),
        }
    }

    fn is_current_operation(
        &self,
        epoch: u64,
        destination_key: &str,
        route_identity: &str,
    ) -> bool {
        !self.is_shut_down
            && self.route_epoch == epoch
            && self.active_destination_key.as_deref() == Some(destination_key)
            && self.active_route_identity.as_deref() == Some(route_identity)
    }

    fn is_current_tunnel_operation(
        &self,
        epoch: u64,
        tunnel_generation: u64,
        destination_key: &str,
        route_identity: &str,
    ) -> bool {
        self.is_current_operation(epoch, destination_key, route_identity)
            && self.active_tunnel_generation == tunnel_generation
    }
}

struct ResolvedOrigin {
    origin: Url,
    tunnel_generation: u64,
    _operation_lease: Option<T3ViewLease>,
}

/// Per-host T3 Code coordinator. Owns runtime probing, verified local proxy /
/// SSH tunnel management, ownership-verified persistent cookies, single-flight
/// pairing, and authenticated HTTP/WebSocket RPCs.
pub struct T3HostEndpoint {
    host_key: String,
    config: T3EndpointConfig,
    /// Lock ordering: `tunnel_open_lock` -> `auth_lock` -> `project_registration_lock` -> `state`.
    tunnel_open_lock: Mutex<()>,
    auth_lock: Mutex<()>,
    project_registration_lock: Mutex<()>,
    state: Mutex<EndpointState>,
}

impl T3HostEndpoint {
    #[must_use]
    pub fn new(host_key: impl Into<String>, config: T3EndpointConfig) -> Self {
        Self {
            host_key: normalize_host_key(&host_key.into()),
            config,
            tunnel_open_lock: Mutex::new(()),
            auth_lock: Mutex::new(()),
            project_registration_lock: Mutex::new(()),
            state: Mutex::new(EndpointState::new()),
        }
    }

    #[must_use]
    pub fn host_key(&self) -> &str {
        &self.host_key
    }

    pub fn clear_unavailable_cooldown(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.unavailable_probe_cooldown_until = None;
    }

    /// Polls this host for a running T3 Code server, verifies protocol v2,
    /// ensures authentication, and parses `/api/orchestration/shell`.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn discover_threads(
        &self,
        command_host: &T3CommandHost,
        force_probe: bool,
        cancellation: &CancellationToken,
    ) -> T3DiscoveryResult {
        if cancellation.is_cancelled() {
            return T3DiscoveryResult::Failure("Cancelled.".to_owned());
        }
        {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.is_shut_down {
                return T3DiscoveryResult::Failure("Cancelled.".to_owned());
            }
        }
        self.retire_if_destination_changed(command_host);

        if command_host.is_ssh() && !force_probe {
            let now = (self.config.now)();
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.has_observed_running_server
                && state.active_tunnel.is_none()
                && state.cached_session.is_none()
                && state
                    .unavailable_probe_cooldown_until
                    .is_some_and(|until| now < until)
            {
                return T3DiscoveryResult::Unavailable;
            }
        }

        let destination_key = command_host.destination_key();
        let Some((probe_outcome, route_identity)) =
            self.probe_fresh_runtime_state(command_host, &destination_key, false, cancellation)
        else {
            return T3DiscoveryResult::Failure("Cancelled.".to_owned());
        };
        if cancellation.is_cancelled() {
            return T3DiscoveryResult::Failure("Cancelled.".to_owned());
        }

        let runtime = match probe_outcome {
            T3RuntimeParseOutcome::Running(runtime) => {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.has_observed_running_server = true;
                state.unavailable_probe_cooldown_until = None;
                runtime
            }
            T3RuntimeParseOutcome::Unavailable => {
                if command_host.is_ssh() && !self.config.unavailable_probe_cooldown.is_zero() {
                    let mut state = self
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !state.has_observed_running_server {
                        state.unavailable_probe_cooldown_until =
                            Some((self.config.now)() + self.config.unavailable_probe_cooldown);
                    }
                }
                return T3DiscoveryResult::Unavailable;
            }
            T3RuntimeParseOutcome::Failure(message) => {
                return T3DiscoveryResult::Failure(message);
            }
        };

        let route_identity = route_identity.unwrap_or_else(|| destination_key.clone());
        let operation_epoch = self.retire_if_route_changed(&destination_key, &route_identity);

        let resolved = match self.resolve_local_origin(
            &runtime,
            command_host,
            operation_epoch,
            &destination_key,
            &route_identity,
            cancellation,
        ) {
            Ok(resolved) => resolved,
            Err(T3EndpointError::ServerUnavailable | T3EndpointError::CliUnavailable) => {
                return T3DiscoveryResult::Unavailable;
            }
            Err(error) => return T3DiscoveryResult::Failure(error.to_string()),
        };

        let Some(descriptor) =
            fetch_environment_descriptor(&resolved.origin, Duration::from_secs(3))
        else {
            if cancellation.is_cancelled() {
                return T3DiscoveryResult::Failure("Cancelled.".to_owned());
            }
            self.release_tunnel_if_matching(
                operation_epoch,
                resolved.tunnel_generation,
                &destination_key,
                &route_identity,
                &resolved.origin,
            );
            return T3DiscoveryResult::Failure("T3 Code server did not respond.".to_owned());
        };

        if !self.is_current_tunnel_operation(
            operation_epoch,
            resolved.tunnel_generation,
            &destination_key,
            &route_identity,
        ) {
            return T3DiscoveryResult::Failure("Cancelled.".to_owned());
        }

        if let Err(error) = validate_protocol_version(&descriptor) {
            return T3DiscoveryResult::Failure(error.to_string());
        }

        let mut active_cookie = match self.ensure_authenticated(
            &resolved.origin,
            &runtime,
            command_host,
            operation_epoch,
            resolved.tunnel_generation,
            &destination_key,
            &route_identity,
            &descriptor.environment_id,
            false,
            cancellation,
        ) {
            Ok(cookie) => cookie,
            Err(T3EndpointError::CliUnavailable | T3EndpointError::ServerUnavailable) => {
                return T3DiscoveryResult::Unavailable;
            }
            Err(error) => return T3DiscoveryResult::Failure(error.to_string()),
        };

        let mut snapshot_sequence = self.current_registration_sequence();
        let mut discovery_sequence = self.next_discovery_sequence();
        let data =
            match fetch_shell_snapshot(&resolved.origin, &active_cookie, Duration::from_secs(8)) {
                Ok(bytes) => bytes,
                Err(ShellFetchError::Unauthorized) => {
                    let refreshed = match self.ensure_authenticated(
                        &resolved.origin,
                        &runtime,
                        command_host,
                        operation_epoch,
                        resolved.tunnel_generation,
                        &destination_key,
                        &route_identity,
                        &descriptor.environment_id,
                        true,
                        cancellation,
                    ) {
                        Ok(cookie) => cookie,
                        Err(
                            T3EndpointError::CliUnavailable | T3EndpointError::ServerUnavailable,
                        ) => {
                            return T3DiscoveryResult::Unavailable;
                        }
                        Err(error) => return T3DiscoveryResult::Failure(error.to_string()),
                    };
                    active_cookie = refreshed;
                    snapshot_sequence = self.current_registration_sequence();
                    discovery_sequence = self.next_discovery_sequence();
                    match fetch_shell_snapshot(
                        &resolved.origin,
                        &active_cookie,
                        Duration::from_secs(8),
                    ) {
                        Ok(bytes) => bytes,
                        Err(error) => return T3DiscoveryResult::Failure(error.to_string()),
                    }
                }
                Err(error) => return T3DiscoveryResult::Failure(error.to_string()),
            };

        let parsed = match T3ShellParser::parse_snapshot(
            &data,
            &descriptor.environment_id,
            resolved.origin.as_str(),
        ) {
            Ok(parsed) => parsed,
            Err(error) => return T3DiscoveryResult::Failure(error.to_string()),
        };

        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if cancellation.is_cancelled()
                || !state.is_current_tunnel_operation(
                    operation_epoch,
                    resolved.tunnel_generation,
                    &destination_key,
                    &route_identity,
                )
                || discovery_sequence < state.last_published_discovery_sequence
            {
                return T3DiscoveryResult::Failure("Cancelled.".to_owned());
            }
            state.last_published_discovery_sequence = discovery_sequence;
            reconcile_registered_projects(
                &mut state,
                &parsed,
                &route_identity,
                &descriptor.environment_id,
                snapshot_sequence,
            );
            state.cached_session = Some(CachedEndpointSession {
                destination_key,
                route_identity,
                environment_id: descriptor.environment_id.clone(),
                local_origin: resolved.origin.clone(),
                cookie: active_cookie,
                project_names_by_id: parsed.project_names_by_id,
                projects: parsed.projects.clone(),
                default_model_selection_by_project_id: parsed.default_model_selection_by_project_id,
                fallback_model_selection: parsed.fallback_model_selection,
                fallback_runtime_mode: parsed.fallback_runtime_mode,
            });
        }

        T3DiscoveryResult::Available {
            threads: parsed.threads,
            server_origin: Some(resolved.origin.to_string()),
            environment_id: Some(descriptor.environment_id),
            projects: parsed.projects,
        }
    }

    /// Prepares a verified loopback origin, deterministic data-store
    /// identifier, and view lease for opening a thread view. Uses the warm
    /// fast-path when a matching verified tunnel and session are already live.
    ///
    /// # Errors
    /// Returns `T3EndpointError` if the server is unavailable, protocol is
    /// unsupported, pairing fails, or the operation is cancelled.
    #[allow(clippy::too_many_lines)]
    pub fn prepare_endpoint_load(
        &self,
        command_host: &T3CommandHost,
        force_repair: bool,
        force_reauth: bool,
        cancellation: &CancellationToken,
    ) -> Result<T3PreparedEndpoint, T3EndpointError> {
        if cancellation.is_cancelled() {
            return Err(T3EndpointError::Cancelled);
        }
        {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.is_shut_down {
                return Err(T3EndpointError::Cancelled);
            }
        }
        self.retire_if_destination_changed(command_host);
        let destination_key = command_host.destination_key();

        if !force_repair && !force_reauth {
            let current_route = command_host.route_identity().to_owned();
            let _ = self.retire_if_route_changed(&destination_key, &current_route);
            let fast_path = {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let (Some(session), Some(tunnel)) =
                    (state.cached_session.as_ref(), state.active_tunnel.as_ref())
                    && session.destination_key == destination_key
                    && session.route_identity == current_route
                    && state.active_route_identity.as_deref() == Some(current_route.as_str())
                    && tunnel.destination_key() == destination_key
                    && tunnel.route_identity() == current_route
                    && tunnel.local_origin() == &session.local_origin
                    && tunnel.is_control_socket_alive()
                {
                    match tunnel.retain_view_lease() {
                        T3TunnelViewLeaseResult::Acquired(lease) => Some(T3PreparedEndpoint {
                            origin: session.local_origin.clone(),
                            data_store_identifier: host_data_store_identifier(
                                &self.host_key,
                                &current_route,
                                &session.environment_id,
                            ),
                            environment_id: session.environment_id.clone(),
                            used_fast_path: true,
                            listener_lease: Some(lease),
                            session_cookie: session.cookie.clone(),
                        }),
                        T3TunnelViewLeaseResult::NotApplicable => Some(T3PreparedEndpoint {
                            origin: session.local_origin.clone(),
                            data_store_identifier: host_data_store_identifier(
                                &self.host_key,
                                &current_route,
                                &session.environment_id,
                            ),
                            environment_id: session.environment_id.clone(),
                            used_fast_path: true,
                            listener_lease: None,
                            session_cookie: session.cookie.clone(),
                        }),
                        T3TunnelViewLeaseResult::Unavailable => None,
                    }
                } else {
                    None
                }
            };
            if let Some(prepared) = fast_path {
                return Ok(prepared);
            }
        }

        let Some((probe_outcome, route_identity)) =
            self.probe_fresh_runtime_state(command_host, &destination_key, true, cancellation)
        else {
            return Err(T3EndpointError::Cancelled);
        };
        let runtime = match probe_outcome {
            T3RuntimeParseOutcome::Running(runtime) => {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.has_observed_running_server = true;
                state.unavailable_probe_cooldown_until = None;
                runtime
            }
            T3RuntimeParseOutcome::Unavailable => return Err(T3EndpointError::ServerUnavailable),
            T3RuntimeParseOutcome::Failure(message) => {
                return Err(T3EndpointError::TunnelFailed(message));
            }
        };

        let route_identity = route_identity.unwrap_or_else(|| destination_key.clone());
        let operation_epoch = self.retire_if_route_changed(&destination_key, &route_identity);

        let resolved = self.resolve_local_origin(
            &runtime,
            command_host,
            operation_epoch,
            &destination_key,
            &route_identity,
            cancellation,
        )?;
        let Some(descriptor) =
            fetch_environment_descriptor(&resolved.origin, Duration::from_secs(3))
        else {
            self.release_tunnel_if_matching(
                operation_epoch,
                resolved.tunnel_generation,
                &destination_key,
                &route_identity,
                &resolved.origin,
            );
            return Err(T3EndpointError::TunnelFailed(
                "T3 Code server did not respond.".to_owned(),
            ));
        };
        validate_protocol_version(&descriptor)?;

        let session_cookie = self.ensure_authenticated(
            &resolved.origin,
            &runtime,
            command_host,
            operation_epoch,
            resolved.tunnel_generation,
            &destination_key,
            &route_identity,
            &descriptor.environment_id,
            force_reauth,
            cancellation,
        )?;

        let tunnel = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.is_current_tunnel_operation(
                operation_epoch,
                resolved.tunnel_generation,
                &destination_key,
                &route_identity,
            ) {
                return Err(T3EndpointError::Cancelled);
            }
            state
                .active_tunnel
                .as_ref()
                .filter(|tunnel| {
                    tunnel.local_origin() == &resolved.origin
                        && tunnel.route_identity() == route_identity
                })
                .cloned()
                .ok_or(T3EndpointError::Cancelled)?
        };

        let listener_lease = match tunnel.retain_view_lease() {
            T3TunnelViewLeaseResult::Acquired(lease) => Some(lease),
            T3TunnelViewLeaseResult::NotApplicable => None,
            T3TunnelViewLeaseResult::Unavailable => {
                return Err(T3EndpointError::ServerUnavailable);
            }
        };

        Ok(T3PreparedEndpoint {
            origin: resolved.origin,
            data_store_identifier: host_data_store_identifier(
                &self.host_key,
                &route_identity,
                &descriptor.environment_id,
            ),
            environment_id: descriptor.environment_id,
            used_fast_path: false,
            listener_lease,
            session_cookie,
        })
    }

    /// Queries T3 Code's `orchestration.searchThreads` WebSocket RPC against
    /// this host's active tunnel/loopback origin.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn search_threads(
        &self,
        query: &str,
        host_id: &str,
        host_name: &str,
        limit: usize,
        cancellation: &CancellationToken,
    ) -> T3ServerSearchResult {
        let trimmed = query.trim();
        if trimmed.len() < 2 {
            return T3ServerSearchResult::default();
        }
        let snapshot = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(session) = state.cached_session.as_ref() else {
                return T3ServerSearchResult {
                    hits: Vec::new(),
                    failed_host_names: vec![host_name.to_owned()],
                };
            };
            let Some(tunnel) = state.active_tunnel.as_ref() else {
                return T3ServerSearchResult {
                    hits: Vec::new(),
                    failed_host_names: vec![host_name.to_owned()],
                };
            };
            if state.active_destination_key.as_deref() != Some(session.destination_key.as_str())
                || state.active_route_identity.as_deref() != Some(session.route_identity.as_str())
                || tunnel.local_origin() != &session.local_origin
                || tunnel.route_identity() != session.route_identity
            {
                return T3ServerSearchResult {
                    hits: Vec::new(),
                    failed_host_names: vec![host_name.to_owned()],
                };
            }
            let op_lease = match tunnel.retain_view_lease() {
                T3TunnelViewLeaseResult::Acquired(lease) => Some(lease),
                T3TunnelViewLeaseResult::NotApplicable => None,
                T3TunnelViewLeaseResult::Unavailable => {
                    return T3ServerSearchResult {
                        hits: Vec::new(),
                        failed_host_names: vec![host_name.to_owned()],
                    };
                }
            };
            (
                state.route_epoch,
                state.active_tunnel_generation,
                session.local_origin.clone(),
                session.environment_id.clone(),
                session.cookie.clone(),
                session.project_names_by_id.clone(),
                op_lease,
            )
        };

        let (
            captured_epoch,
            captured_generation,
            origin,
            environment_id,
            cookie,
            project_names_by_id,
            _op_lease,
        ) = snapshot;
        if cancellation.is_cancelled() {
            return T3ServerSearchResult::default();
        }

        let request_id = random_uuid_v4();
        let frame = T3SearchRpc::encode_search_request(&request_id, trimmed, limit, false);
        let outcome = send_websocket_rpc(
            &origin,
            &cookie,
            &frame,
            Duration::from_millis(3500),
            cancellation,
            |bytes| {
                T3SearchRpc::decode_search_response(
                    bytes,
                    &request_id,
                    host_id,
                    &self.host_key,
                    host_name,
                    &environment_id,
                    &project_names_by_id,
                )
            },
        );
        if cancellation.is_cancelled() {
            return T3ServerSearchResult::default();
        }
        match outcome {
            Ok(DecodedSearchResponse::Success(hits)) => {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.route_epoch != captured_epoch
                    || state.active_tunnel_generation != captured_generation
                {
                    return T3ServerSearchResult {
                        hits: Vec::new(),
                        failed_host_names: vec![host_name.to_owned()],
                    };
                }
                T3ServerSearchResult {
                    hits,
                    failed_host_names: Vec::new(),
                }
            }
            Ok(DecodedSearchResponse::Failure) | Err(_) => T3ServerSearchResult {
                hits: Vec::new(),
                failed_host_names: vec![host_name.to_owned()],
            },
        }
    }

    /// Dispatches T3 Code's `thread.settle` orchestration v2 command over this
    /// host's verified tunnel/loopback WebSocket connection.
    ///
    /// # Errors
    /// Returns `T3SettleError` if disconnected, environment mismatches, timed out, or rejected.
    pub fn settle_thread(
        &self,
        command_host: &T3CommandHost,
        thread_id: &str,
        expected_environment_id: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), T3SettleError> {
        let trimmed_thread_id = thread_id.trim();
        if trimmed_thread_id.is_empty() {
            return Err(T3SettleError::InvalidThread);
        }
        if cancellation.is_cancelled() {
            return Err(T3SettleError::Cancelled);
        }

        let destination_key = command_host.destination_key();
        let verified_route = command_host.route_identity().to_owned();
        if let T3CommandHost::Ssh(ssh) = command_host
            && ssh.lease.ensure_live().is_err()
        {
            return Err(T3SettleError::Disconnected);
        }

        // Validate route/session purely under `self.state` without mutating or
        // retiring any active connection so a stale caller from another window
        // cannot tear down a newly reconnected tunnel or cookie.
        let (origin, cookie, _op_lease) = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.is_shut_down {
                return Err(T3SettleError::Disconnected);
            }
            let (Some(session), Some(tunnel)) =
                (state.cached_session.as_ref(), state.active_tunnel.as_ref())
            else {
                return Err(T3SettleError::Disconnected);
            };
            if state.active_destination_key.as_deref() != Some(destination_key.as_str())
                || state.active_route_identity.as_deref() != Some(verified_route.as_str())
                || session.destination_key != destination_key
                || session.route_identity != verified_route
                || tunnel.local_origin() != &session.local_origin
                || tunnel.route_identity() != session.route_identity
            {
                return Err(T3SettleError::Disconnected);
            }
            if session.environment_id != expected_environment_id {
                return Err(T3SettleError::EnvironmentMismatch);
            }
            let op_lease = match tunnel.retain_view_lease() {
                T3TunnelViewLeaseResult::Acquired(lease) => Some(lease),
                T3TunnelViewLeaseResult::NotApplicable => None,
                T3TunnelViewLeaseResult::Unavailable => return Err(T3SettleError::Disconnected),
            };
            (
                session.local_origin.clone(),
                session.cookie.clone(),
                op_lease,
            )
        };

        if cancellation.is_cancelled() {
            return Err(T3SettleError::Cancelled);
        }

        let request_id = random_uuid_v4();
        let command_id = random_uuid_v4();
        let frame =
            T3CommandRpc::encode_settle_request(&request_id, &command_id, trimmed_thread_id);
        match send_websocket_rpc(
            &origin,
            &cookie,
            &frame,
            Duration::from_secs(6),
            cancellation,
            |bytes| T3CommandRpc::decode_command_response(bytes, &request_id),
        ) {
            Ok(DecodedCommandResponse::Success) => Ok(()),
            Ok(DecodedCommandResponse::Failure(reason)) => {
                Err(T3SettleError::ServerRejected(reason))
            }
            Err(WsRpcError::Cancelled) => Err(T3SettleError::Cancelled),
            Err(WsRpcError::TimedOut) => Err(T3SettleError::TimedOut),
            Err(WsRpcError::Transport(message)) => Err(T3SettleError::RequestFailed(message)),
        }
    }

    /// Creates a new T3 Code thread on this host via `thread.create`
    /// (registering a workspace folder first via `projects.mutate`
    /// `project.create` when `workspace_root` is supplied instead of an
    /// existing `project_id`).
    ///
    /// # Errors
    /// Returns `T3CreateThreadError` on validation, route change, missing model,
    /// timeout, or server rejection.
    #[allow(clippy::too_many_lines)]
    pub fn create_thread(
        &self,
        command_host: &T3CommandHost,
        project_id: Option<&str>,
        workspace_root: Option<&str>,
        title: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<T3ThreadSummary, T3CreateThreadError> {
        if cancellation.is_cancelled() {
            return Err(T3CreateThreadError::Cancelled);
        }
        let destination_key = command_host.destination_key();
        let verified_route = command_host.route_identity().to_owned();
        if let T3CommandHost::Ssh(ssh) = command_host
            && ssh.lease.ensure_live().is_err()
        {
            return Err(T3CreateThreadError::Disconnected);
        }

        // Validate route/session purely under `self.state` without mutating or
        // retiring any active connection so a stale caller from another window
        // cannot tear down a newly reconnected tunnel or cookie.
        let (expected_route_epoch, expected_tunnel_generation, session, tunnel, _op_lease) = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.is_shut_down {
                return Err(T3CreateThreadError::Cancelled);
            }
            if state
                .active_destination_key
                .as_deref()
                .is_some_and(|active| active != destination_key)
                || state
                    .active_route_identity
                    .as_deref()
                    .is_some_and(|active| active != verified_route)
            {
                return Err(T3CreateThreadError::HostRouteChanged);
            }
            let (Some(session), Some(tunnel)) =
                (state.cached_session.as_ref(), state.active_tunnel.as_ref())
            else {
                return Err(T3CreateThreadError::Disconnected);
            };
            if session.destination_key != destination_key
                || session.route_identity != verified_route
                || state.active_destination_key.as_deref() != Some(destination_key.as_str())
                || state.active_route_identity.as_deref() != Some(verified_route.as_str())
                || tunnel.destination_key() != destination_key
                || tunnel.local_origin() != &session.local_origin
                || tunnel.route_identity() != verified_route
                || !tunnel.is_control_socket_alive()
            {
                return Err(T3CreateThreadError::Disconnected);
            }
            let op_lease = match tunnel.retain_view_lease() {
                T3TunnelViewLeaseResult::Acquired(lease) => Some(lease),
                T3TunnelViewLeaseResult::NotApplicable => None,
                T3TunnelViewLeaseResult::Unavailable => {
                    return Err(T3CreateThreadError::Disconnected);
                }
            };
            (
                state.route_epoch,
                state.active_tunnel_generation,
                session.clone(),
                Arc::clone(tunnel),
                op_lease,
            )
        };

        let trimmed_project_id = project_id.map(str::trim).filter(|value| !value.is_empty());
        let trimmed_root = workspace_root
            .map(str::trim)
            .filter(|value| !value.is_empty());

        let (resolved_project_id, resolved_project_name, project_default_model) = if let Some(pid) =
            trimmed_project_id
        {
            let matched = session.projects.iter().find(|project| project.id == pid);
            let name = matched
                .map(|project| project.title.clone())
                .or_else(|| session.project_names_by_id.get(pid).cloned());
            let model = matched
                .and_then(|project| project.default_model_selection.clone())
                .or_else(|| {
                    session
                        .default_model_selection_by_project_id
                        .get(pid)
                        .cloned()
                });
            (pid.to_owned(), name, model)
        } else if let Some(root) = trimmed_root {
            let is_windows_paths = cfg!(windows) && !command_host.is_ssh();
            let (project, default_model) =
                self.resolve_or_register_project(root, &session, is_windows_paths, cancellation)?;
            if cancellation.is_cancelled() {
                return Err(T3CreateThreadError::Cancelled);
            }
            if !self.is_session_and_route_unchanged(
                &destination_key,
                &verified_route,
                expected_route_epoch,
                &tunnel,
                expected_tunnel_generation,
                &session,
            ) {
                return Err(self.route_changed_or_cancelled());
            }
            (project.id, Some(project.title), default_model)
        } else {
            return Err(T3CreateThreadError::InvalidProject);
        };

        let mut model_selection =
            project_default_model.or_else(|| session.fallback_model_selection.clone());
        let mut runtime_mode = session.fallback_runtime_mode.clone();

        if model_selection.is_none() || runtime_mode.is_none() {
            let defaults =
                fetch_server_config_defaults(&session.local_origin, &session.cookie, cancellation)?;
            if cancellation.is_cancelled() {
                return Err(T3CreateThreadError::Cancelled);
            }
            if !self.is_session_and_route_unchanged(
                &destination_key,
                &verified_route,
                expected_route_epoch,
                &tunnel,
                expected_tunnel_generation,
                &session,
            ) {
                return Err(self.route_changed_or_cancelled());
            }
            if model_selection.is_none() {
                model_selection = defaults.model_selection;
            }
            if runtime_mode.is_none() {
                runtime_mode = defaults.runtime_mode;
            }
        }

        let resolved_model = model_selection.ok_or(T3CreateThreadError::NoModelAvailable)?;
        let resolved_runtime_mode = runtime_mode.unwrap_or_else(|| "full-access".to_owned());

        let trimmed_title = title.map(str::trim).filter(|value| !value.is_empty());
        let has_custom_title = trimmed_title.is_some();
        let resolved_title = trimmed_title.unwrap_or("New thread");

        let thread_id = random_uuid_v4();
        let request_id = random_uuid_v4();
        let command_id = random_uuid_v4();
        let frame = T3CommandRpc::encode_create_thread_request(
            &request_id,
            &command_id,
            &thread_id,
            &resolved_project_id,
            resolved_title,
            has_custom_title.then_some(true),
            &resolved_model,
            &resolved_runtime_mode,
        );

        if cancellation.is_cancelled() {
            return Err(T3CreateThreadError::Cancelled);
        }
        send_ws_command(
            &session.local_origin,
            &session.cookie,
            &frame,
            &request_id,
            cancellation,
        )?;
        if !self.is_session_and_route_unchanged(
            &destination_key,
            &verified_route,
            expected_route_epoch,
            &tunnel,
            expected_tunnel_generation,
            &session,
        ) {
            return Err(self.route_changed_or_cancelled());
        }

        let mut summary = T3ThreadSummary::new(
            session.environment_id,
            thread_id,
            Some(resolved_title),
            resolved_project_name.as_deref(),
            session.local_origin.as_str(),
        );
        summary.updated_at = Some(format_utc_rfc3339((self.config.now)()));
        Ok(summary)
    }

    /// Detaches any active tunnel and invalidates pending tunnel opens in
    /// memory without performing blocking subprocess I/O.
    pub(crate) fn begin_release_tunnel(&self) -> Option<Arc<dyn T3Tunnel>> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.cached_session = None;
        state.registered_projects_by_key.clear();
        state.active_tunnel_generation = state.active_tunnel_generation.wrapping_add(1);
        state.active_tunnel.take()
    }

    pub fn release_tunnel(&self) {
        if let Some(tunnel) = self.begin_release_tunnel() {
            tunnel.stop();
        }
    }

    pub fn retire(&self, remove_persisted_cookie: bool) {
        let tunnel_to_stop = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.route_epoch = state.route_epoch.wrapping_add(1);
            state.cached_session = None;
            state.registered_projects_by_key.clear();
            state.active_destination_key = None;
            state.active_route_identity = None;
            state.has_observed_running_server = false;
            state.unavailable_probe_cooldown_until = None;
            state.active_tunnel_generation = state.active_tunnel_generation.wrapping_add(1);
            state.active_tunnel.take()
        };
        if let Some(tunnel) = tunnel_to_stop {
            tunnel.stop();
        }
        if remove_persisted_cookie {
            self.config.cookie_store.remove_cookie(&self.host_key);
        }
    }

    pub fn shutdown(&self) {
        self.shutdown_and_retire(false);
    }

    /// Marks this endpoint permanently shut down in memory without performing
    /// any blocking tunnel or cookie I/O. Pair with [`Self::shutdown_and_retire`]
    /// once hot caller locks have been released.
    pub(crate) fn mark_shut_down(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.is_shut_down = true;
        state.route_epoch = state.route_epoch.wrapping_add(1);
        state.cached_session = None;
        state.registered_projects_by_key.clear();
        state.active_destination_key = None;
        state.active_route_identity = None;
        state.has_observed_running_server = false;
        state.unavailable_probe_cooldown_until = None;
        state.active_tunnel_generation = state.active_tunnel_generation.wrapping_add(1);
    }

    /// Permanently shuts down this endpoint instance so any already-captured
    /// in-flight discovery or tunnel operations abort and can never reopen a
    /// tunnel or rewrite a deleted cookie.
    pub fn shutdown_and_retire(&self, remove_persisted_cookie: bool) {
        let tunnel_to_stop = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.is_shut_down = true;
            state.route_epoch = state.route_epoch.wrapping_add(1);
            state.cached_session = None;
            state.registered_projects_by_key.clear();
            state.active_destination_key = None;
            state.active_route_identity = None;
            state.has_observed_running_server = false;
            state.unavailable_probe_cooldown_until = None;
            state.active_tunnel_generation = state.active_tunnel_generation.wrapping_add(1);
            state.active_tunnel.take()
        };
        if let Some(tunnel) = tunnel_to_stop {
            tunnel.stop();
        }
        if remove_persisted_cookie {
            self.config.cookie_store.remove_cookie(&self.host_key);
        }
    }

    pub(crate) fn has_active_tunnel(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active_tunnel
            .is_some()
    }

    fn current_registration_sequence(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .registration_sequence
    }

    fn next_discovery_sequence(&self) -> u64 {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.next_discovery_sequence = state.next_discovery_sequence.wrapping_add(1);
        state.next_discovery_sequence
    }

    fn is_current_tunnel_operation(
        &self,
        epoch: u64,
        tunnel_generation: u64,
        destination_key: &str,
        route_identity: &str,
    ) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_current_tunnel_operation(epoch, tunnel_generation, destination_key, route_identity)
    }

    fn route_changed_or_cancelled(&self) -> T3CreateThreadError {
        let is_shut_down = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_shut_down;
        if is_shut_down {
            T3CreateThreadError::Cancelled
        } else {
            T3CreateThreadError::HostRouteChanged
        }
    }

    fn is_session_and_route_unchanged(
        &self,
        destination_key: &str,
        route_identity: &str,
        expected_route_epoch: u64,
        tunnel: &Arc<dyn T3Tunnel>,
        expected_tunnel_generation: u64,
        session: &CachedEndpointSession,
    ) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(current_tunnel) = state.active_tunnel.as_ref() else {
            return false;
        };
        let Some(current_session) = state.cached_session.as_ref() else {
            return false;
        };
        !state.is_shut_down
            && state.route_epoch == expected_route_epoch
            && state.active_destination_key.as_deref() == Some(destination_key)
            && state.active_route_identity.as_deref() == Some(route_identity)
            && state.active_tunnel_generation == expected_tunnel_generation
            && Arc::ptr_eq(current_tunnel, tunnel)
            && current_tunnel.destination_key() == destination_key
            && current_tunnel.route_identity() == route_identity
            && current_tunnel.local_origin() == &session.local_origin
            && current_tunnel.is_control_socket_alive()
            && current_session.destination_key == session.destination_key
            && current_session.route_identity == session.route_identity
            && current_session.environment_id == session.environment_id
            && current_session.local_origin == session.local_origin
    }

    fn retire_if_destination_changed(&self, command_host: &T3CommandHost) {
        let next_key = command_host.destination_key();
        let changed = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.is_shut_down {
                return;
            }
            state
                .active_destination_key
                .as_deref()
                .is_some_and(|current| current != next_key)
        };
        if changed {
            self.retire(false);
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.is_shut_down {
            return;
        }
        state.active_destination_key = Some(next_key);
    }

    fn retire_if_route_changed(&self, destination_key: &str, route_identity: &str) -> u64 {
        let (assigned_epoch, tunnel_to_stop, remove_cookie, check_persisted_cookie) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.is_shut_down {
                return state.route_epoch;
            }
            match (
                state.active_route_identity.as_deref(),
                state.active_destination_key.as_deref(),
            ) {
                (Some(current_route), Some(current_dest))
                    if current_route == route_identity && current_dest == destination_key =>
                {
                    return state.route_epoch;
                }
                (Some(current_route), _) => {
                    let route_changed = current_route != route_identity;
                    state.cached_session = None;
                    state.registered_projects_by_key.clear();
                    state.has_observed_running_server = false;
                    state.unavailable_probe_cooldown_until = None;
                    state.active_tunnel_generation = state.active_tunnel_generation.wrapping_add(1);
                    let old_tunnel = state.active_tunnel.take();
                    state.active_destination_key = Some(destination_key.to_owned());
                    state.active_route_identity = Some(route_identity.to_owned());
                    state.route_epoch = state.route_epoch.wrapping_add(1);
                    (state.route_epoch, old_tunnel, route_changed, false)
                }
                (None, _) => {
                    state.active_destination_key = Some(destination_key.to_owned());
                    state.active_route_identity = Some(route_identity.to_owned());
                    state.route_epoch = state.route_epoch.wrapping_add(1);
                    (state.route_epoch, None, false, true)
                }
            }
        };

        if let Some(tunnel) = tunnel_to_stop {
            tunnel.stop();
        }
        if remove_cookie {
            self.config.cookie_store.remove_cookie(&self.host_key);
        } else if check_persisted_cookie
            && let Some(persisted) = self.config.cookie_store.stored_ownership(&self.host_key)
            && persisted.route_identity.as_deref() != Some(route_identity)
        {
            let still_current = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_current_operation(assigned_epoch, destination_key, route_identity);
            if still_current {
                self.config.cookie_store.remove_cookie(&self.host_key);
            }
        }

        assigned_epoch
    }

    fn probe_fresh_runtime_state(
        &self,
        command_host: &T3CommandHost,
        destination_key: &str,
        allow_retry: bool,
        cancellation: &CancellationToken,
    ) -> Option<(T3RuntimeParseOutcome, Option<String>)> {
        let attempts = if allow_retry { 2 } else { 1 };
        for attempt in 0..attempts {
            let (observed_epoch, observed_generation) = {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (state.route_epoch, state.active_tunnel_generation)
            };
            let (outcome, route_identity) = self.probe_runtime_state(command_host, cancellation);
            if cancellation.is_cancelled() {
                return Some((
                    T3RuntimeParseOutcome::Failure("Cancelled.".to_owned()),
                    None,
                ));
            }
            let (is_shut_down, state_changed, same_destination, matches_current) = {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let changed = state.route_epoch != observed_epoch
                    || state.active_tunnel_generation != observed_generation
                    || state.active_destination_key.as_deref() != Some(destination_key);
                let same_dest = state.active_destination_key.as_deref() == Some(destination_key);
                let matches = match &outcome {
                    T3RuntimeParseOutcome::Running(rt) => {
                        let resolved_route = route_identity.as_deref().unwrap_or(destination_key);
                        state.route_epoch == observed_epoch
                            && matches_current_tunnel_target(
                                &state,
                                rt,
                                resolved_route,
                                command_host,
                                destination_key,
                            )
                    }
                    _ => false,
                };
                (state.is_shut_down, changed, same_dest, matches)
            };
            if is_shut_down {
                return Some((
                    T3RuntimeParseOutcome::Failure("Cancelled.".to_owned()),
                    None,
                ));
            }
            match outcome {
                T3RuntimeParseOutcome::Running(rt) => {
                    if !state_changed || matches_current {
                        return Some((T3RuntimeParseOutcome::Running(rt), route_identity));
                    }
                    if attempt == 0 && allow_retry && same_destination {
                        continue;
                    }
                    return None;
                }
                T3RuntimeParseOutcome::Unavailable => {
                    if !state_changed {
                        self.release_tunnel_if_generation_matches(observed_generation);
                        return Some((T3RuntimeParseOutcome::Unavailable, route_identity));
                    }
                    if attempt == 0 && allow_retry && same_destination {
                        continue;
                    }
                    return None;
                }
                T3RuntimeParseOutcome::Failure(msg) => {
                    return Some((T3RuntimeParseOutcome::Failure(msg), route_identity));
                }
            }
        }
        None
    }

    fn probe_runtime_state(
        &self,
        command_host: &T3CommandHost,
        cancellation: &CancellationToken,
    ) -> (T3RuntimeParseOutcome, Option<String>) {
        if cancellation.is_cancelled() {
            return (
                T3RuntimeParseOutcome::Failure("Cancelled.".to_owned()),
                None,
            );
        }
        match command_host {
            T3CommandHost::Local => (
                (self.config.local_runtime_probe)(),
                Some("local".to_owned()),
            ),
            T3CommandHost::Ssh(ssh) => {
                if let Err(error) = ssh.lease.ensure_live() {
                    return (T3RuntimeParseOutcome::Failure(error.to_string()), None);
                }
                let output = run_remote_shell(
                    ssh,
                    T3RuntimeProbe::RUNTIME_STATE_COMMAND,
                    false,
                    cancellation,
                    Duration::from_secs(8),
                );
                match output {
                    Ok(result) => {
                        let stdout = String::from_utf8_lossy(&result.stdout);
                        let stderr = String::from_utf8_lossy(&result.stderr);
                        let outcome =
                            T3RuntimeProbe::parse_runtime_state(result.status, &stdout, &stderr);
                        (
                            outcome,
                            Some(ssh.lease.result().route_identity().to_owned()),
                        )
                    }
                    Err(error) => (T3RuntimeParseOutcome::Failure(error), None),
                }
            }
        }
    }

    fn release_tunnel_if_generation_matches(&self, generation: u64) {
        let tunnel_to_stop = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.active_tunnel_generation != generation {
                return;
            }
            state.cached_session = None;
            state.registered_projects_by_key.clear();
            state.active_tunnel_generation = state.active_tunnel_generation.wrapping_add(1);
            state.active_tunnel.take()
        };
        if let Some(tunnel) = tunnel_to_stop {
            tunnel.stop();
        }
    }

    fn release_tunnel_if_matching(
        &self,
        epoch: u64,
        generation: u64,
        destination_key: &str,
        route_identity: &str,
        origin: &Url,
    ) {
        let tunnel_to_stop = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.is_current_tunnel_operation(
                epoch,
                generation,
                destination_key,
                route_identity,
            ) {
                return;
            }
            let matches = if let Some(tunnel) = state.active_tunnel.as_ref() {
                tunnel.local_origin() == origin
            } else {
                state
                    .cached_session
                    .as_ref()
                    .is_none_or(|session| &session.local_origin == origin)
            };
            if !matches {
                return;
            }
            state.cached_session = None;
            state.registered_projects_by_key.clear();
            state.active_tunnel_generation = state.active_tunnel_generation.wrapping_add(1);
            state.active_tunnel.take()
        };
        if let Some(tunnel) = tunnel_to_stop {
            tunnel.stop();
        }
    }

    #[allow(clippy::too_many_lines)]
    fn resolve_local_origin(
        &self,
        runtime: &T3RuntimeState,
        command_host: &T3CommandHost,
        expected_epoch: u64,
        expected_destination_key: &str,
        expected_route_identity: &str,
        cancellation: &CancellationToken,
    ) -> Result<ResolvedOrigin, T3EndpointError> {
        if cancellation.is_cancelled() {
            return Err(T3EndpointError::Cancelled);
        }

        // Fast check without holding `tunnel_open_lock`.
        if let Some(reused) = self.try_reuse_active_tunnel(
            runtime,
            command_host,
            expected_epoch,
            expected_destination_key,
            expected_route_identity,
        )? {
            return Ok(reused);
        }

        // Serialize cold-start and replacement tunnel opens so overlapping
        // callers reuse the freshly opened tunnel instead of creating duplicates.
        let _open_guard = self
            .tunnel_open_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if cancellation.is_cancelled() {
            return Err(T3EndpointError::Cancelled);
        }
        if let Some(reused) = self.try_reuse_active_tunnel(
            runtime,
            command_host,
            expected_epoch,
            expected_destination_key,
            expected_route_identity,
        )? {
            return Ok(reused);
        }

        let (expected_tunnel_generation, previous_tunnel) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.is_current_operation(
                expected_epoch,
                expected_destination_key,
                expected_route_identity,
            ) {
                return Err(T3EndpointError::Cancelled);
            }
            state.cached_session = None;
            (state.active_tunnel_generation, state.active_tunnel.take())
        };
        if let Some(previous) = previous_tunnel {
            previous.stop();
        }

        let new_tunnel: Arc<dyn T3Tunnel> = match command_host {
            T3CommandHost::Local => {
                let origin_url =
                    Url::parse(&runtime.origin).map_err(|_| T3EndpointError::ServerUnavailable)?;
                if !T3RuntimeProbe::is_loopback_origin(&origin_url) {
                    return Err(T3EndpointError::ServerUnavailable);
                }
                let allowed_families = T3LoopbackAddressFamily::allowed_families(&origin_url);
                let verified = self
                    .config
                    .local_process_verifier
                    .verify_listening_process(runtime.pid, runtime.port, &allowed_families)
                    .ok_or(T3EndpointError::ServerUnavailable)?;
                let proxy = T3LocalServerProxy::start(
                    verified.identity,
                    runtime.port,
                    verified.family,
                    Arc::clone(&self.config.local_process_verifier),
                )
                .map_err(|error| T3EndpointError::TunnelFailed(error.to_string()))?;
                Arc::new(proxy)
            }
            T3CommandHost::Ssh(ssh) => {
                let remote_host = T3RuntimeProbe::forward_target(runtime);
                (self.config.tunnel_opener)(
                    ssh,
                    remote_host,
                    runtime.port,
                    expected_route_identity,
                    cancellation,
                )
                .map_err(T3EndpointError::TunnelFailed)?
            }
        };

        let (committed_generation, op_lease) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.is_current_operation(
                expected_epoch,
                expected_destination_key,
                expected_route_identity,
            ) || state.active_tunnel_generation != expected_tunnel_generation
                || new_tunnel.route_identity() != expected_route_identity
            {
                drop(state);
                new_tunnel.stop();
                return Err(T3EndpointError::Cancelled);
            }
            let op_lease = match new_tunnel.retain_view_lease() {
                T3TunnelViewLeaseResult::Acquired(lease) => Some(lease),
                T3TunnelViewLeaseResult::NotApplicable => None,
                T3TunnelViewLeaseResult::Unavailable => {
                    drop(state);
                    new_tunnel.stop();
                    return Err(T3EndpointError::Cancelled);
                }
            };
            state.active_tunnel_generation = state.active_tunnel_generation.wrapping_add(1);
            let generation = state.active_tunnel_generation;
            state.active_tunnel = Some(Arc::clone(&new_tunnel));
            (generation, op_lease)
        };

        Ok(ResolvedOrigin {
            origin: new_tunnel.local_origin().clone(),
            tunnel_generation: committed_generation,
            _operation_lease: op_lease,
        })
    }

    fn try_reuse_active_tunnel(
        &self,
        runtime: &T3RuntimeState,
        command_host: &T3CommandHost,
        expected_epoch: u64,
        expected_destination_key: &str,
        expected_route_identity: &str,
    ) -> Result<Option<ResolvedOrigin>, T3EndpointError> {
        let candidate = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.is_current_operation(
                expected_epoch,
                expected_destination_key,
                expected_route_identity,
            ) {
                return Err(T3EndpointError::Cancelled);
            }
            let Some(tunnel) = state.active_tunnel.as_ref() else {
                return Ok(None);
            };
            let matches = match command_host {
                T3CommandHost::Local => {
                    let origin_url = Url::parse(&runtime.origin)
                        .map_err(|_| T3EndpointError::ServerUnavailable)?;
                    let allowed_families = T3LoopbackAddressFamily::allowed_families(&origin_url);
                    let Some(verified) = self
                        .config
                        .local_process_verifier
                        .verify_listening_process(runtime.pid, runtime.port, &allowed_families)
                    else {
                        return Err(T3EndpointError::ServerUnavailable);
                    };
                    tunnel.local_process_identity() == Some((verified.identity, verified.family))
                        && tunnel.remote_port() == runtime.port
                        && tunnel.is_control_socket_alive()
                }
                T3CommandHost::Ssh(_) => {
                    let remote_host = T3RuntimeProbe::forward_target(runtime);
                    tunnel.destination_key() == expected_destination_key
                        && tunnel.route_identity() == expected_route_identity
                        && tunnel.remote_host() == remote_host
                        && tunnel.remote_port() == runtime.port
                }
            };
            if !matches {
                return Ok(None);
            }
            let lease_result = tunnel.retain_view_lease();
            match lease_result {
                T3TunnelViewLeaseResult::Acquired(lease) => Some((
                    Arc::clone(tunnel),
                    state.active_tunnel_generation,
                    Some(lease),
                )),
                T3TunnelViewLeaseResult::NotApplicable => {
                    Some((Arc::clone(tunnel), state.active_tunnel_generation, None))
                }
                T3TunnelViewLeaseResult::Unavailable => None,
            }
        };

        let Some((tunnel, generation, op_lease)) = candidate else {
            return Ok(None);
        };

        if !tunnel.is_reachable() {
            drop(op_lease);
            return Ok(None);
        }

        if !self.is_current_tunnel_operation(
            expected_epoch,
            generation,
            expected_destination_key,
            expected_route_identity,
        ) {
            drop(op_lease);
            return Err(T3EndpointError::Cancelled);
        }

        Ok(Some(ResolvedOrigin {
            origin: tunnel.local_origin().clone(),
            tunnel_generation: generation,
            _operation_lease: op_lease,
        }))
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn ensure_authenticated(
        &self,
        local_origin: &Url,
        runtime: &T3RuntimeState,
        command_host: &T3CommandHost,
        expected_epoch: u64,
        expected_tunnel_generation: u64,
        expected_destination_key: &str,
        expected_route_identity: &str,
        expected_environment_id: &str,
        force_re_pair: bool,
        cancellation: &CancellationToken,
    ) -> Result<T3SessionCookie, T3EndpointError> {
        let _auth_guard = self
            .auth_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cancellation.is_cancelled()
            || !self.is_current_tunnel_operation(
                expected_epoch,
                expected_tunnel_generation,
                expected_destination_key,
                expected_route_identity,
            )
        {
            return Err(T3EndpointError::Cancelled);
        }

        let now = (self.config.now)();
        if !force_re_pair {
            let cached_cookie = {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state
                    .cached_session
                    .as_ref()
                    .filter(|session| {
                        session.destination_key == expected_destination_key
                            && session.route_identity == expected_route_identity
                            && session.environment_id == expected_environment_id
                    })
                    .map(|session| session.cookie.clone())
            };
            if let Some(existing) = cached_cookie {
                match validate_session(local_origin, &existing, Duration::from_secs(4), now) {
                    SessionValidationResult::Valid => {
                        self.update_cached_session_if_current(
                            expected_epoch,
                            expected_tunnel_generation,
                            expected_destination_key,
                            expected_route_identity,
                            expected_environment_id,
                            local_origin,
                            &existing,
                        )?;
                        return Ok(existing);
                    }
                    SessionValidationResult::Rejected => {
                        let mut state = self
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if state.cached_session.as_ref().is_some_and(|session| {
                            session.cookie.name == existing.name
                                && session.cookie.value == existing.value
                        }) {
                            state.cached_session = None;
                        }
                    }
                    SessionValidationResult::TransientFailure(message) => {
                        return Err(T3EndpointError::TunnelFailed(message));
                    }
                }
            }

            if let Some(persisted) = self.config.cookie_store.load_cookie(
                &self.host_key,
                expected_route_identity,
                expected_environment_id,
                now,
            ) {
                if !self.is_current_tunnel_operation(
                    expected_epoch,
                    expected_tunnel_generation,
                    expected_destination_key,
                    expected_route_identity,
                ) {
                    return Err(T3EndpointError::Cancelled);
                }
                match validate_session(local_origin, &persisted, Duration::from_secs(4), now) {
                    SessionValidationResult::Valid => {
                        self.update_cached_session_if_current(
                            expected_epoch,
                            expected_tunnel_generation,
                            expected_destination_key,
                            expected_route_identity,
                            expected_environment_id,
                            local_origin,
                            &persisted,
                        )?;
                        return Ok(persisted);
                    }
                    SessionValidationResult::Rejected => {
                        self.config.cookie_store.remove_cookie(&self.host_key);
                    }
                    SessionValidationResult::TransientFailure(message) => {
                        // Preserve persisted credentials across transient failures.
                        return Err(T3EndpointError::TunnelFailed(message));
                    }
                }
            } else {
                // Purge any ownership-mismatched or expired cookie before re-pairing.
                self.config.cookie_store.remove_cookie(&self.host_key);
            }
        }

        if cancellation.is_cancelled()
            || !self.is_current_tunnel_operation(
                expected_epoch,
                expected_tunnel_generation,
                expected_destination_key,
                expected_route_identity,
            )
        {
            return Err(T3EndpointError::Cancelled);
        }

        let cookie = self.pair_and_exchange_cookie(
            local_origin,
            runtime,
            command_host,
            expected_epoch,
            expected_tunnel_generation,
            expected_destination_key,
            expected_route_identity,
            cancellation,
        )?;

        if cancellation.is_cancelled()
            || !self.is_current_tunnel_operation(
                expected_epoch,
                expected_tunnel_generation,
                expected_destination_key,
                expected_route_identity,
            )
        {
            return Err(T3EndpointError::Cancelled);
        }

        self.config.cookie_store.save_cookie(
            cookie.clone(),
            &self.host_key,
            expected_route_identity,
            expected_environment_id,
        );

        if !self.is_current_tunnel_operation(
            expected_epoch,
            expected_tunnel_generation,
            expected_destination_key,
            expected_route_identity,
        ) {
            self.config.cookie_store.remove_cookie_if_matching(
                &self.host_key,
                expected_route_identity,
                expected_environment_id,
            );
            return Err(T3EndpointError::Cancelled);
        }

        self.update_cached_session_if_current(
            expected_epoch,
            expected_tunnel_generation,
            expected_destination_key,
            expected_route_identity,
            expected_environment_id,
            local_origin,
            &cookie,
        )?;
        Ok(cookie)
    }

    #[allow(clippy::too_many_arguments)]
    fn update_cached_session_if_current(
        &self,
        epoch: u64,
        tunnel_generation: u64,
        destination_key: &str,
        route_identity: &str,
        environment_id: &str,
        local_origin: &Url,
        cookie: &T3SessionCookie,
    ) -> Result<(), T3EndpointError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.is_current_tunnel_operation(
            epoch,
            tunnel_generation,
            destination_key,
            route_identity,
        ) {
            return Err(T3EndpointError::Cancelled);
        }
        let preserved = state.cached_session.as_ref().filter(|existing| {
            existing.destination_key == destination_key
                && existing.route_identity == route_identity
                && existing.environment_id == environment_id
        });
        let (project_names_by_id, projects, default_models, fallback_model, fallback_mode) =
            preserved.map_or_else(
                || (HashMap::new(), Vec::new(), HashMap::new(), None, None),
                |existing| {
                    (
                        existing.project_names_by_id.clone(),
                        existing.projects.clone(),
                        existing.default_model_selection_by_project_id.clone(),
                        existing.fallback_model_selection.clone(),
                        existing.fallback_runtime_mode.clone(),
                    )
                },
            );
        state.cached_session = Some(CachedEndpointSession {
            destination_key: destination_key.to_owned(),
            route_identity: route_identity.to_owned(),
            environment_id: environment_id.to_owned(),
            local_origin: local_origin.clone(),
            cookie: cookie.clone(),
            project_names_by_id,
            projects,
            default_model_selection_by_project_id: default_models,
            fallback_model_selection: fallback_model,
            fallback_runtime_mode: fallback_mode,
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn pair_and_exchange_cookie(
        &self,
        local_origin: &Url,
        runtime: &T3RuntimeState,
        command_host: &T3CommandHost,
        expected_epoch: u64,
        expected_tunnel_generation: u64,
        expected_destination_key: &str,
        expected_route_identity: &str,
        cancellation: &CancellationToken,
    ) -> Result<T3SessionCookie, T3EndpointError> {
        let token =
            self.mint_pairing_token(runtime, command_host, expected_route_identity, cancellation)?;

        // Re-verify that this exact tunnel/proxy generation and route are still
        // current before transmitting the pairing credential.
        {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let tunnel_matches = state.active_tunnel.as_ref().is_some_and(|tunnel| {
                tunnel.route_identity() == expected_route_identity
                    && tunnel.local_origin() == local_origin
            });
            if !state.is_current_tunnel_operation(
                expected_epoch,
                expected_tunnel_generation,
                expected_destination_key,
                expected_route_identity,
            ) || !tunnel_matches
            {
                return Err(T3EndpointError::TunnelFailed(
                    "T3 Code connection changed before exchanging pairing token.".to_owned(),
                ));
            }
        }

        exchange_pairing_token(
            local_origin,
            &token,
            Duration::from_secs(8),
            (self.config.now)(),
        )
        .map_err(|error| match error {
            ExchangeCookieError::HttpStatus(status) => {
                T3EndpointError::SessionExchangeFailed(status)
            }
            ExchangeCookieError::MissingSessionCookie => T3EndpointError::MissingSessionCookie,
            ExchangeCookieError::Transport(message) => T3EndpointError::TunnelFailed(message),
        })
    }

    fn mint_pairing_token(
        &self,
        runtime: &T3RuntimeState,
        command_host: &T3CommandHost,
        expected_route_identity: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, T3EndpointError> {
        let output = match command_host {
            T3CommandHost::Local => (self.config.local_pair_runner)(runtime, cancellation)
                .map_err(T3EndpointError::PairingFailed)?,
            T3CommandHost::Ssh(ssh) => {
                if ssh.lease.result().route_identity() != expected_route_identity {
                    return Err(T3EndpointError::TunnelFailed(
                        "SSH route changed before minting T3 Code pairing token.".to_owned(),
                    ));
                }
                let command = T3RuntimeProbe::pair_command(runtime);
                run_remote_shell(ssh, &command, true, cancellation, Duration::from_secs(15))
                    .map_err(T3EndpointError::PairingFailed)?
            }
        };
        if output.status == 127 {
            return Err(T3EndpointError::CliUnavailable);
        }
        if output.status != 0 {
            return Err(T3EndpointError::PairingFailed(pair_failure_detail(&output)));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        T3RuntimeProbe::parse_pair_token(&stdout).ok_or(T3EndpointError::TokenMissing)
    }

    #[allow(clippy::too_many_lines)]
    fn resolve_or_register_project(
        &self,
        workspace_root: &str,
        session: &CachedEndpointSession,
        is_windows_paths: bool,
        cancellation: &CancellationToken,
    ) -> Result<(T3ProjectSummary, Option<T3ModelSelection>), T3CreateThreadError> {
        if cancellation.is_cancelled() {
            return Err(T3CreateThreadError::Cancelled);
        }
        let normalized_root = normalize_workspace_path(workspace_root, is_windows_paths);
        if let Some(existing) = session.projects.iter().find(|project| {
            normalize_workspace_path(&project.workspace_root, is_windows_paths) == normalized_root
        }) {
            let model = existing.default_model_selection.clone().or_else(|| {
                session
                    .default_model_selection_by_project_id
                    .get(&existing.id)
                    .cloned()
            });
            return Ok((existing.clone(), model));
        }

        let key = RegisteredProjectKey {
            route_identity: session.route_identity.clone(),
            environment_id: session.environment_id.clone(),
            normalized_path: normalized_root,
        };

        // Serialize project registrations so concurrent callers for the same
        // custom folder create the project only once.
        let _reg_guard = self
            .project_registration_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if cancellation.is_cancelled() {
            return Err(T3CreateThreadError::Cancelled);
        }

        {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.is_shut_down {
                return Err(T3CreateThreadError::Cancelled);
            }
            if let Some(cached) = state.registered_projects_by_key.get(&key) {
                let model = cached.summary.default_model_selection.clone().or_else(|| {
                    state
                        .cached_session
                        .as_ref()
                        .and_then(|current| {
                            current
                                .default_model_selection_by_project_id
                                .get(&cached.summary.id)
                                .cloned()
                        })
                        .or_else(|| {
                            session
                                .default_model_selection_by_project_id
                                .get(&cached.summary.id)
                                .cloned()
                        })
                });
                return Ok((cached.summary.clone(), model));
            }
            // If a catalog refresh reconciled and cleared `registered_projects_by_key`
            // while this caller waited for the registration lock, re-check the live
            // matching session's projects before creating a duplicate project.
            if let Some(current) = state.cached_session.as_ref().filter(|current| {
                current.route_identity == key.route_identity
                    && current.environment_id == key.environment_id
            }) && let Some(existing) = current.projects.iter().find(|project| {
                normalize_workspace_path(&project.workspace_root, is_windows_paths)
                    == key.normalized_path
            }) {
                let model = existing.default_model_selection.clone().or_else(|| {
                    current
                        .default_model_selection_by_project_id
                        .get(&existing.id)
                        .cloned()
                });
                return Ok((existing.clone(), model));
            }
        }

        let new_project_id = random_uuid_v4();
        let resolved_title = Path::new(workspace_root)
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or(workspace_root)
            .to_owned();
        let request_id = random_uuid_v4();
        let command_id = random_uuid_v4();
        let frame = T3CommandRpc::encode_create_project_request(
            &request_id,
            &command_id,
            &new_project_id,
            &resolved_title,
            workspace_root,
        );

        send_ws_command(
            &session.local_origin,
            &session.cookie,
            &frame,
            &request_id,
            cancellation,
        )?;

        let summary = T3ProjectSummary::new(
            new_project_id,
            Some(&resolved_title),
            workspace_root,
            None,
            None,
        );

        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let session_matches = !state.is_shut_down
                && state.cached_session.as_ref().is_some_and(|current| {
                    current.route_identity == key.route_identity
                        && current.environment_id == key.environment_id
                });
            if session_matches {
                state.registration_sequence = state.registration_sequence.wrapping_add(1);
                let seq = state.registration_sequence;
                if let Some(current) = state.cached_session.as_mut()
                    && !current
                        .projects
                        .iter()
                        .any(|project| project.id == summary.id)
                {
                    current.projects.push(summary.clone());
                    current
                        .project_names_by_id
                        .insert(summary.id.clone(), summary.title.clone());
                }
                state.registered_projects_by_key.insert(
                    key,
                    CachedRegisteredProject {
                        summary: summary.clone(),
                        sequence: seq,
                    },
                );
            }
        }

        let model = session
            .default_model_selection_by_project_id
            .get(&summary.id)
            .cloned();
        Ok((summary, model))
    }
}

fn validate_protocol_version(descriptor: &T3EnvironmentDescriptor) -> Result<(), T3EndpointError> {
    let version = descriptor.effective_protocol_version();
    if version == SUPPORTED_PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(T3EndpointError::UnsupportedProtocolVersion(version))
    }
}

fn matches_current_tunnel_target(
    state: &EndpointState,
    runtime: &T3RuntimeState,
    route_identity: &str,
    command_host: &T3CommandHost,
    destination_key: &str,
) -> bool {
    if state.active_destination_key.as_deref() != Some(destination_key)
        || state.active_route_identity.as_deref() != Some(route_identity)
    {
        return false;
    }
    let Some(tunnel) = state.active_tunnel.as_ref() else {
        return false;
    };
    match command_host {
        T3CommandHost::Local => tunnel
            .local_process_identity()
            .is_some_and(|(id, _)| id.pid == runtime.pid && tunnel.remote_port() == runtime.port),
        T3CommandHost::Ssh(_) => {
            let remote_host = T3RuntimeProbe::forward_target(runtime);
            tunnel.destination_key() == destination_key
                && tunnel.route_identity() == route_identity
                && tunnel.remote_host() == remote_host
                && tunnel.remote_port() == runtime.port
        }
    }
}

fn reconcile_registered_projects(
    state: &mut EndpointState,
    snapshot: &ParsedShellSnapshot,
    route_identity: &str,
    environment_id: &str,
    snapshot_sequence: u64,
) {
    let active_ids: HashSet<&str> = snapshot.projects.iter().map(|p| p.id.as_str()).collect();
    state.registered_projects_by_key.retain(|key, entry| {
        if key.route_identity != route_identity || key.environment_id != environment_id {
            return true;
        }
        let is_archived = snapshot.archived_project_ids.contains(&entry.summary.id);
        let is_active = active_ids.contains(entry.summary.id.as_str());
        let superseded = entry.sequence <= snapshot_sequence;
        !(is_archived || is_active || superseded)
    });
}

fn send_ws_command(
    origin: &Url,
    cookie: &T3SessionCookie,
    frame_text: &str,
    expected_request_id: &str,
    cancellation: &CancellationToken,
) -> Result<(), T3CreateThreadError> {
    match send_websocket_rpc(
        origin,
        cookie,
        frame_text,
        Duration::from_secs(8),
        cancellation,
        |bytes| T3CommandRpc::decode_command_response(bytes, expected_request_id),
    ) {
        Ok(DecodedCommandResponse::Success) => Ok(()),
        Ok(DecodedCommandResponse::Failure(reason)) => {
            Err(T3CreateThreadError::ServerRejected(reason))
        }
        Err(WsRpcError::Cancelled) => Err(T3CreateThreadError::Cancelled),
        Err(WsRpcError::TimedOut) => Err(T3CreateThreadError::TimedOut),
        Err(WsRpcError::Transport(message)) => Err(T3CreateThreadError::RequestFailed(message)),
    }
}

fn fetch_server_config_defaults(
    origin: &Url,
    cookie: &T3SessionCookie,
    cancellation: &CancellationToken,
) -> Result<crate::t3::protocol::T3ServerConfigDefaults, T3CreateThreadError> {
    let request_id = random_uuid_v4();
    let frame = T3CommandRpc::encode_get_server_config_request(&request_id);
    match send_websocket_rpc(
        origin,
        cookie,
        &frame,
        Duration::from_secs(6),
        cancellation,
        |bytes| T3CommandRpc::decode_server_config_defaults(bytes, &request_id),
    ) {
        Ok(Ok(defaults)) => Ok(defaults),
        Ok(Err(reason)) => Err(T3CreateThreadError::ServerRejected(reason)),
        Err(WsRpcError::Cancelled) => Err(T3CreateThreadError::Cancelled),
        Err(WsRpcError::TimedOut) => Err(T3CreateThreadError::TimedOut),
        Err(WsRpcError::Transport(message)) => Err(T3CreateThreadError::RequestFailed(message)),
    }
}

/// Normalizes a workspace path for project matching while preserving literal
/// backslashes on POSIX hosts and drive/root semantics on native Windows hosts.
#[must_use]
pub fn normalize_workspace_path(path: &str, is_windows: bool) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if !is_windows {
        let stripped = trimmed.trim_end_matches('/');
        return if stripped.is_empty() {
            "/".to_owned()
        } else {
            stripped.to_owned()
        };
    }

    let unified = trimmed.replace('/', "\\");
    let bytes = unified.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = unified[2..].trim_end_matches('\\');
        if rest.is_empty() {
            return if unified.len() > 2 {
                format!("{}\\", &unified[..2])
            } else {
                unified[..2].to_owned()
            };
        }
        return format!("{}{rest}", &unified[..2]);
    }
    let stripped = unified.trim_end_matches('\\');
    if stripped.is_empty() {
        "\\".to_owned()
    } else {
        stripped.to_owned()
    }
}

fn default_local_runtime_probe() -> T3RuntimeParseOutcome {
    let t3_home = std::env::var_os("T3CODE_HOME").map(PathBuf::from);
    let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = std::env::var_os(home_var).map(PathBuf::from);
    T3RuntimeProbe::probe_local_runtime_directly(
        t3_home.as_deref(),
        home.as_deref(),
        is_local_process_alive,
    )
}

/// Describes a failed `t3 pair`. T3 Code prints its errors to stdout, so
/// this falls back to stdout's first line when stderr is empty.
fn pair_failure_detail(output: &CommandOutput) -> String {
    let first_line = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_owned)
    };
    first_line(&output.stderr)
        .or_else(|| first_line(&output.stdout))
        .unwrap_or_else(|| format!("exit {}", output.status))
}

fn default_local_pair_runner(
    runtime: &T3RuntimeState,
    cancellation: &CancellationToken,
) -> Result<CommandOutput, String> {
    #[cfg(unix)]
    {
        let script = T3RuntimeProbe::pair_command(runtime);
        let shell = std::env::var_os("SHELL").unwrap_or_else(|| OsString::from("/bin/sh"));
        // Wrap POSIX syntax through `/bin/sh -c` so non-POSIX login shells (such
        // as fish or csh/tcsh) still supply login PATH/environment before running it.
        let wrapped = crate::remote::account_shell_command(&script);
        let args = vec![OsString::from("-lc"), OsString::from(wrapped)];
        crate::StdCommandRunner
            .run(&shell, &args, cancellation, Duration::from_secs(15))
            .map_err(|error| error.to_string())
    }
    #[cfg(windows)]
    {
        let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
        let home = std::env::var_os("T3CODE_HOME")
            .map(std::path::absolute)
            .transpose()
            .map_err(|error| error.to_string())?;
        run_windows_pair(
            home.as_deref(),
            profile.as_deref(),
            sanitized_version(runtime.server_version.as_deref()),
            cancellation,
        )
    }
}

#[cfg(windows)]
fn run_windows_pair(
    home: Option<&Path>,
    profile: Option<&Path>,
    version: Option<&str>,
    cancellation: &CancellationToken,
) -> Result<CommandOutput, String> {
    let desktop = profile.map(|path| path.join(".t3"));
    let program = home
        .or(desktop.as_deref())
        .zip(version)
        .map(|(root, version)| root.join("runtime/versions").join(version).join("t3.exe"))
        .filter(|exe| exe.is_file())
        // The desktop app installs its CLI here even with a custom T3CODE_HOME.
        .or_else(|| {
            desktop
                .map(|root| root.join("bin/t3.cmd"))
                .filter(|cmd| cmd.is_file())
        })
        .unwrap_or_else(|| PathBuf::from("t3.exe"));
    let mut command = std::process::Command::new(program);
    // Like the POSIX launcher, avoid T3's linked-worktree home override.
    command
        .current_dir(crate::windows_system::system_directory().map_err(|error| error.to_string())?);
    if let Some(home) = home {
        command.env("T3CODE_HOME", home);
    }
    let args = vec![
        OsString::from("pair"),
        OsString::from("--ttl"),
        OsString::from("5m"),
        OsString::from("--label"),
        OsString::from("ghosthub"),
    ];
    match crate::run_command(
        command,
        &args,
        &[],
        None,
        cancellation,
        Duration::from_secs(15),
    ) {
        Ok(output) => Ok(output),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(CommandOutput {
            status: 127,
            stdout: Vec::new(),
            stderr: Vec::new(),
        }),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(all(test, windows))]
#[test]
fn desktop_launcher_pairs_outside_the_checkout_with_the_configured_home() {
    let profile = tempfile::tempdir().unwrap();
    let bin = profile.path().join(".t3/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("t3.cmd"),
        concat!(
            "@echo off\r\n",
            "if /i not \"%CD%\"==\"%SystemRoot%\\System32\" exit /b 2\r\n",
            "if not exist \"%T3CODE_HOME%\\marker\" exit /b 3\r\n",
            "echo %~1\r\n",
        ),
    )
    .unwrap();
    let home = profile.path().join("custom home");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("marker"), b"").unwrap();
    let result = run_windows_pair(
        Some(&home),
        Some(profile.path()),
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(result.status, 0);
    assert_eq!(String::from_utf8(result.stdout).unwrap().trim(), "pair");
}

fn run_remote_shell(
    ssh: &T3SshHostContext,
    command: &str,
    login_shell: bool,
    cancellation: &CancellationToken,
    timeout: Duration,
) -> Result<CommandOutput, String> {
    let mut args: Vec<OsString> = ssh
        .lease
        .result()
        .arguments()
        .iter()
        .map(OsString::from)
        .collect();
    args.push(OsString::from("-T"));
    args.push(OsString::from("--"));
    let destination = ssh.target.user().map_or_else(
        || ssh.target.hostname().to_owned(),
        |user| format!("{user}@{}", ssh.target.hostname()),
    );
    args.push(OsString::from(destination));
    let remote_cmd = if login_shell {
        crate::remote::account_login_shell_command(command)
    } else {
        crate::remote::account_shell_command(command)
    };
    args.push(OsString::from(remote_cmd));
    let output = ssh
        .runner
        .run(ssh.ssh_executable.as_os_str(), &args, cancellation, timeout)
        .map_err(|error| error.to_string())?;
    // A remote command can also return 255. Only retire the shared lease
    // when OpenSSH's control socket is demonstrably gone.
    #[cfg(target_os = "linux")]
    if output.status == 255
        && let Some(socket) = T3SshTunnelCommand::control_socket(ssh.lease.result().arguments())
        && matches!(Path::new(socket).try_exists(), Ok(false))
    {
        return Err(ssh.lease.mark_control_socket_lost().to_string());
    }
    Ok(output)
}

/// Target descriptor for parallel cross-host `search_threads`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct T3SearchTarget {
    pub host_id: String,
    pub host_key: String,
    pub host_name: String,
}

struct DiscoveryFlightState {
    active_callers: usize,
    cancelled: bool,
    finished: bool,
    result: Option<T3DiscoveryResult>,
}

struct DiscoveryFlight {
    sequence: u64,
    destination_key: String,
    route_identity: String,
    forced: bool,
    cancellation: CancellationToken,
    state: Mutex<DiscoveryFlightState>,
    ready: Condvar,
}

enum AttachOutcome {
    Attached(FlightCallerGuard),
    CallerCancelled,
    FlightClosed,
}

struct FlightCallerGuard {
    flight: Arc<DiscoveryFlight>,
    released: Arc<AtomicBool>,
    _cancel_guard: Option<crate::CancellationGuard>,
}

impl Drop for FlightCallerGuard {
    fn drop(&mut self) {
        if !self.released.swap(true, Ordering::AcqRel) {
            self.flight.release_caller();
        }
    }
}

impl DiscoveryFlight {
    fn new(sequence: u64, destination_key: String, route_identity: String, forced: bool) -> Self {
        Self {
            sequence,
            destination_key,
            route_identity,
            forced,
            cancellation: CancellationToken::new(),
            state: Mutex::new(DiscoveryFlightState {
                active_callers: 0,
                cancelled: false,
                finished: false,
                result: None,
            }),
            ready: Condvar::new(),
        }
    }

    fn try_attach_caller(
        self: &Arc<Self>,
        caller_cancellation: &CancellationToken,
    ) -> AttachOutcome {
        if caller_cancellation.is_cancelled() {
            return AttachOutcome::CallerCancelled;
        }
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.cancelled || state.finished {
                return AttachOutcome::FlightClosed;
            }
            state.active_callers += 1;
            self.ready.notify_all();
        }
        let released = Arc::new(AtomicBool::new(false));
        let cancel_flight = Arc::clone(self);
        let cancel_released = Arc::clone(&released);
        let cancel_guard = caller_cancellation.on_cancel(move || {
            if !cancel_released.swap(true, Ordering::AcqRel) {
                cancel_flight.release_caller();
            }
        });
        if caller_cancellation.is_cancelled() {
            if !released.swap(true, Ordering::AcqRel) {
                self.release_caller();
            }
            return AttachOutcome::CallerCancelled;
        }
        AttachOutcome::Attached(FlightCallerGuard {
            flight: Arc::clone(self),
            released,
            _cancel_guard: cancel_guard,
        })
    }

    fn release_caller(&self) {
        let should_cancel = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.active_callers = state.active_callers.saturating_sub(1);
            self.ready.notify_all();
            if state.active_callers == 0 && !state.finished && !state.cancelled {
                state.cancelled = true;
                if state.result.is_none() {
                    state.result = Some(T3DiscoveryResult::Failure("Cancelled.".to_owned()));
                }
                true
            } else {
                false
            }
        };
        if should_cancel {
            self.cancellation.cancel();
        }
    }

    fn cancel(&self) {
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.cancelled = true;
            if state.result.is_none() {
                state.result = Some(T3DiscoveryResult::Failure("Cancelled.".to_owned()));
            }
            self.ready.notify_all();
        }
        self.cancellation.cancel();
    }

    fn wait(&self, caller_cancellation: &CancellationToken) -> T3DiscoveryResult {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while state.result.is_none() {
            if caller_cancellation.is_cancelled()
                || state.cancelled
                || self.cancellation.is_cancelled()
            {
                return T3DiscoveryResult::Failure("Cancelled.".to_owned());
            }
            let (next_state, _) = self
                .ready
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = next_state;
        }
        state
            .result
            .clone()
            .unwrap_or_else(|| T3DiscoveryResult::Failure("Cancelled.".to_owned()))
    }

    fn finish(&self, outcome: T3DiscoveryResult) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.finished = true;
        state.result = Some(outcome);
        self.ready.notify_all();
    }
}

pub type EndpointFactory = Arc<dyn Fn(&str) -> Arc<T3HostEndpoint> + Send + Sync>;

struct ManagerState {
    endpoints_by_host_key: HashMap<String, Arc<T3HostEndpoint>>,
    discovery_flights: HashMap<String, Arc<DiscoveryFlight>>,
    mutation_version_by_host_key: HashMap<String, u64>,
    retirement_version_by_host_key: HashMap<String, u64>,
    next_discovery_sequence: u64,
    is_shut_down: bool,
}

/// Deferred tunnel stop returned by [`T3HostEndpointManager::begin_disconnect_host`]
/// after atomically advancing the host's lifecycle version, cancelling active
/// discovery, and detaching the host endpoint in memory while preserving
/// persisted credentials. Call [`Self::finish`] outside hot locks (or on a
/// worker thread).
pub struct ReleasedT3Tunnel {
    endpoint: Option<Arc<T3HostEndpoint>>,
}

impl ReleasedT3Tunnel {
    #[must_use]
    pub fn has_tunnel(&self) -> bool {
        self.endpoint
            .as_ref()
            .is_some_and(|endpoint| endpoint.has_active_tunnel())
    }

    pub fn finish(self) {
        if let Some(endpoint) = self.endpoint {
            endpoint.shutdown_and_retire(false);
        }
    }
}

/// Deferred teardown returned by [`T3HostEndpointManager::begin_retire_host`]
/// after atomically advancing the host's lifecycle version and cancelling
/// in-flight work in memory. Call [`Self::finish`] outside hot locks to stop
/// any active tunnel and remove persisted cookies.
pub struct RetiredT3Host {
    host_key: String,
    endpoint: Option<Arc<T3HostEndpoint>>,
    cookie_store: Arc<T3SessionCookieStore>,
}

impl RetiredT3Host {
    pub fn finish(self, remove_persisted_cookie: bool) {
        if let Some(endpoint) = self.endpoint {
            endpoint.shutdown_and_retire(remove_persisted_cookie);
        } else if remove_persisted_cookie {
            self.cookie_store.remove_cookie(&self.host_key);
        }
    }
}

/// Process-wide registry of per-host T3 Code endpoints with shared discovery
/// deduplication and parallel cross-host search.
pub struct T3HostEndpointManager {
    cookie_store: Arc<T3SessionCookieStore>,
    make_endpoint: EndpointFactory,
    state: Mutex<ManagerState>,
}

impl T3HostEndpointManager {
    #[must_use]
    pub fn in_state_root(state_root: &Path) -> Self {
        let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(state_root));
        let factory_store = Arc::clone(&cookie_store);
        Self::with_factory(
            cookie_store,
            Arc::new(move |host_key| {
                Arc::new(T3HostEndpoint::new(
                    host_key,
                    T3EndpointConfig::production(Arc::clone(&factory_store)),
                ))
            }),
        )
    }

    #[must_use]
    pub fn with_factory(
        cookie_store: Arc<T3SessionCookieStore>,
        make_endpoint: EndpointFactory,
    ) -> Self {
        Self {
            cookie_store,
            make_endpoint,
            state: Mutex::new(ManagerState {
                endpoints_by_host_key: HashMap::new(),
                discovery_flights: HashMap::new(),
                mutation_version_by_host_key: HashMap::new(),
                retirement_version_by_host_key: HashMap::new(),
                next_discovery_sequence: 0,
                is_shut_down: false,
            }),
        }
    }

    #[must_use]
    pub fn endpoint(&self, host_key: &str) -> Arc<T3HostEndpoint> {
        let key = normalize_host_key(host_key);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = state.endpoints_by_host_key.get(&key) {
            return Arc::clone(existing);
        }
        let created = (self.make_endpoint)(&key);
        state
            .endpoints_by_host_key
            .insert(key, Arc::clone(&created));
        created
    }

    /// Returns the host's current lifecycle (retirement) version so callers can
    /// capture it before resolving credentials/routes and fence stale requests.
    #[must_use]
    pub fn host_lifecycle_version(&self, host_key: &str) -> u64 {
        let key = normalize_host_key(host_key);
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retirement_version_by_host_key
            .get(&key)
            .copied()
            .unwrap_or(0)
    }

    /// Discovers a host's threads once for all concurrent callers targeting the
    /// same `(host_key, destination_key, route_identity)`. Re-runs if a thread
    /// mutation (`settle_thread` or `create_thread`) landed mid-discovery.
    #[must_use]
    pub fn discover_threads(
        &self,
        host_key: &str,
        command_host: &T3CommandHost,
        force_probe: bool,
        cancellation: &CancellationToken,
    ) -> T3DiscoveryResult {
        self.discover_threads_in_lifecycle(host_key, command_host, force_probe, None, cancellation)
    }

    /// Discovers a host's threads fenced to an optional `expected_lifecycle`
    /// captured via [`Self::host_lifecycle_version`] before resolving the host.
    #[must_use]
    pub fn discover_threads_in_lifecycle(
        &self,
        host_key: &str,
        command_host: &T3CommandHost,
        force_probe: bool,
        expected_lifecycle: Option<u64>,
        cancellation: &CancellationToken,
    ) -> T3DiscoveryResult {
        self.discover_threads_in_lifecycle_sequenced(
            host_key,
            command_host,
            force_probe,
            expected_lifecycle,
            cancellation,
        )
        .1
    }

    /// Discovers a host's threads fenced to an optional `expected_lifecycle`,
    /// returning the monotonically increasing flight sequence alongside the
    /// discovery result so workspace publishers can reject out-of-order
    /// publication while treating coalesced siblings idempotently.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn discover_threads_in_lifecycle_sequenced(
        &self,
        host_key: &str,
        command_host: &T3CommandHost,
        force_probe: bool,
        expected_lifecycle: Option<u64>,
        cancellation: &CancellationToken,
    ) -> (u64, T3DiscoveryResult) {
        enum FlightAction {
            Join(Arc<DiscoveryFlight>, FlightCallerGuard),
            Lead(Arc<DiscoveryFlight>, Arc<T3HostEndpoint>, FlightCallerGuard),
        }

        let key = normalize_host_key(host_key);
        let dest_key = command_host.destination_key();
        let route_id = command_host.route_identity().to_owned();
        let mut should_force = force_probe;

        loop {
            if cancellation.is_cancelled() {
                return (0, T3DiscoveryResult::Failure("Cancelled.".to_owned()));
            }
            let (start_version, start_retirement_version, action) = {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.is_shut_down {
                    return (0, T3DiscoveryResult::Failure("Cancelled.".to_owned()));
                }
                let start_version = state
                    .mutation_version_by_host_key
                    .get(&key)
                    .copied()
                    .unwrap_or(0);
                let start_retirement_version = state
                    .retirement_version_by_host_key
                    .get(&key)
                    .copied()
                    .unwrap_or(0);
                if expected_lifecycle.is_some_and(|expected| start_retirement_version != expected) {
                    return (0, T3DiscoveryResult::Failure("Cancelled.".to_owned()));
                }
                // Coalesce both unforced and overlapping forced refreshes on the
                // same `(host_key, dest_key, route_id)` when an active,
                // uncancelled flight is already running. If the previous flight
                // was cancelled or finished before its worker exited, allocate a
                // fresh flight instead of reusing cancelled work.
                let join_attempt = if let Some(flight) = state.discovery_flights.get(&key)
                    && flight.destination_key == dest_key
                    && flight.route_identity == route_id
                {
                    match flight.try_attach_caller(cancellation) {
                        AttachOutcome::Attached(caller_guard) => {
                            Some(Ok(FlightAction::Join(Arc::clone(flight), caller_guard)))
                        }
                        AttachOutcome::CallerCancelled => Some(Err(())),
                        AttachOutcome::FlightClosed => None,
                    }
                } else {
                    None
                };
                let action = match join_attempt {
                    Some(Ok(join_action)) => join_action,
                    Some(Err(())) => {
                        return (0, T3DiscoveryResult::Failure("Cancelled.".to_owned()));
                    }
                    None => {
                        let endpoint = state
                            .endpoints_by_host_key
                            .entry(key.clone())
                            .or_insert_with(|| (self.make_endpoint)(&key))
                            .clone();
                        state.next_discovery_sequence =
                            state.next_discovery_sequence.wrapping_add(1).max(1);
                        let sequence = state.next_discovery_sequence;
                        let flight = Arc::new(DiscoveryFlight::new(
                            sequence,
                            dest_key.clone(),
                            route_id.clone(),
                            should_force,
                        ));
                        let AttachOutcome::Attached(caller_guard) =
                            flight.try_attach_caller(cancellation)
                        else {
                            return (0, T3DiscoveryResult::Failure("Cancelled.".to_owned()));
                        };
                        state
                            .discovery_flights
                            .insert(key.clone(), Arc::clone(&flight));
                        FlightAction::Lead(flight, endpoint, caller_guard)
                    }
                };
                (start_version, start_retirement_version, action)
            };

            let (flight_sequence, joined_unforced_flight, result) = match action {
                FlightAction::Join(flight, _caller_guard) => {
                    let outcome = flight.wait(cancellation);
                    (flight.sequence, !flight.forced, outcome)
                }
                FlightAction::Lead(flight, endpoint, _caller_guard) => {
                    if should_force {
                        endpoint.clear_unavailable_cooldown();
                    }
                    let outcome = if flight.cancellation.is_cancelled() {
                        T3DiscoveryResult::Failure("Cancelled.".to_owned())
                    } else {
                        endpoint.discover_threads(command_host, should_force, &flight.cancellation)
                    };
                    flight.finish(outcome.clone());
                    let mut state = self
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if state
                        .discovery_flights
                        .get(&key)
                        .is_some_and(|current| Arc::ptr_eq(current, &flight))
                    {
                        state.discovery_flights.remove(&key);
                    }
                    (flight.sequence, false, outcome)
                }
            };

            if cancellation.is_cancelled() {
                return (0, T3DiscoveryResult::Failure("Cancelled.".to_owned()));
            }
            let (is_shut_down, current_version, current_retirement_version) = {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (
                    state.is_shut_down,
                    state
                        .mutation_version_by_host_key
                        .get(&key)
                        .copied()
                        .unwrap_or(0),
                    state
                        .retirement_version_by_host_key
                        .get(&key)
                        .copied()
                        .unwrap_or(0),
                )
            };
            if is_shut_down || current_retirement_version != start_retirement_version {
                return (0, T3DiscoveryResult::Failure("Cancelled.".to_owned()));
            }
            if should_force
                && joined_unforced_flight
                && matches!(result, T3DiscoveryResult::Unavailable)
            {
                // The joined unforced flight may have skipped probing due to
                // the unavailable cooldown; retry once as a forced leader.
                continue;
            }
            if current_version == start_version {
                return (flight_sequence, result);
            }
            should_force = false;
        }
    }

    #[cfg(feature = "test-support")]
    pub fn wait_for_discovery_callers(&self, host_key: &str, expected: usize) {
        let key = normalize_host_key(host_key);
        let flight = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.discovery_flights.get(&key).cloned()
        };
        if let Some(flight) = flight {
            let mut state = flight
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while state.active_callers < expected && !state.finished && !state.cancelled {
                state = flight
                    .ready
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
    }

    pub fn clear_unavailable_cooldowns(&self) {
        let endpoints: Vec<Arc<T3HostEndpoint>> = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.endpoints_by_host_key.values().cloned().collect()
        };
        for endpoint in endpoints {
            endpoint.clear_unavailable_cooldown();
        }
    }

    /// Prepares a host endpoint for view loading.
    ///
    /// # Errors
    /// Returns `T3EndpointError` if shut down or endpoint preparation fails.
    pub fn prepare_endpoint_load(
        &self,
        host_key: &str,
        command_host: &T3CommandHost,
        force_repair: bool,
        force_reauth: bool,
        cancellation: &CancellationToken,
    ) -> Result<T3PreparedEndpoint, T3EndpointError> {
        self.prepare_endpoint_load_in_lifecycle(
            host_key,
            command_host,
            force_repair,
            force_reauth,
            None,
            cancellation,
        )
    }

    /// Prepares a host endpoint fenced to an optional `expected_lifecycle`
    /// captured via [`Self::host_lifecycle_version`] before resolving the host.
    ///
    /// # Errors
    /// Returns `T3EndpointError` if shut down, retired, or endpoint preparation fails.
    pub fn prepare_endpoint_load_in_lifecycle(
        &self,
        host_key: &str,
        command_host: &T3CommandHost,
        force_repair: bool,
        force_reauth: bool,
        expected_lifecycle: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<T3PreparedEndpoint, T3EndpointError> {
        let key = normalize_host_key(host_key);
        let (start_retirement_version, endpoint) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.is_shut_down {
                return Err(T3EndpointError::Cancelled);
            }
            let retirement_version = state
                .retirement_version_by_host_key
                .get(&key)
                .copied()
                .unwrap_or(0);
            if expected_lifecycle.is_some_and(|expected| retirement_version != expected) {
                return Err(T3EndpointError::Cancelled);
            }
            let endpoint = state
                .endpoints_by_host_key
                .entry(key.clone())
                .or_insert_with(|| (self.make_endpoint)(&key))
                .clone();
            (retirement_version, endpoint)
        };
        let result =
            endpoint.prepare_endpoint_load(command_host, force_repair, force_reauth, cancellation);
        let (lifecycle_changed, should_shutdown_endpoint) = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let current_retirement_version = state
                .retirement_version_by_host_key
                .get(&key)
                .copied()
                .unwrap_or(0);
            let still_registered = state
                .endpoints_by_host_key
                .get(&key)
                .is_some_and(|current| Arc::ptr_eq(current, &endpoint));
            let changed =
                state.is_shut_down || current_retirement_version != start_retirement_version;
            (changed, state.is_shut_down || !still_registered)
        };
        if lifecycle_changed {
            if should_shutdown_endpoint {
                endpoint.shutdown_and_retire(false);
            }
            return Err(T3EndpointError::Cancelled);
        }
        result
    }

    /// Settles a thread on `host_key` and invalidates any pre-mutation discovery flight.
    ///
    /// # Errors
    /// Returns `T3SettleError` if shut down, disconnected, or the RPC fails.
    pub fn settle_thread(
        &self,
        host_key: &str,
        command_host: &T3CommandHost,
        thread_id: &str,
        expected_environment_id: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), T3SettleError> {
        self.settle_thread_in_lifecycle(
            host_key,
            command_host,
            thread_id,
            expected_environment_id,
            None,
            cancellation,
        )
    }

    /// Settles a thread fenced to an optional `expected_lifecycle` captured via
    /// [`Self::host_lifecycle_version`] before resolving the host.
    ///
    /// # Errors
    /// Returns `T3SettleError` if shut down, disconnected, stale, or the RPC fails.
    pub fn settle_thread_in_lifecycle(
        &self,
        host_key: &str,
        command_host: &T3CommandHost,
        thread_id: &str,
        expected_environment_id: &str,
        expected_lifecycle: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<(), T3SettleError> {
        let key = normalize_host_key(host_key);
        let endpoint = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.is_shut_down {
                return Err(T3SettleError::Cancelled);
            }
            let current_lifecycle = state
                .retirement_version_by_host_key
                .get(&key)
                .copied()
                .unwrap_or(0);
            if expected_lifecycle.is_some_and(|expected| current_lifecycle != expected) {
                return Err(T3SettleError::Disconnected);
            }
            state
                .endpoints_by_host_key
                .get(&key)
                .cloned()
                .ok_or(T3SettleError::Disconnected)?
        };
        let result = endpoint.settle_thread(
            command_host,
            thread_id,
            expected_environment_id,
            cancellation,
        );
        if result.is_ok() {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let version = state
                .mutation_version_by_host_key
                .entry(key.clone())
                .or_insert(0);
            *version = version.wrapping_add(1);
            state.discovery_flights.remove(&key);
        }
        result
    }

    /// Creates a new thread on `host_key` and invalidates any pre-mutation discovery flight.
    ///
    /// # Errors
    /// Returns `T3CreateThreadError` if shut down, disconnected, or creation fails.
    pub fn create_thread(
        &self,
        host_key: &str,
        command_host: &T3CommandHost,
        project_id: Option<&str>,
        workspace_root: Option<&str>,
        title: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<T3ThreadSummary, T3CreateThreadError> {
        self.create_thread_in_lifecycle(
            host_key,
            command_host,
            project_id,
            workspace_root,
            title,
            None,
            cancellation,
        )
    }

    /// Creates a new thread fenced to an optional `expected_lifecycle` captured
    /// via [`Self::host_lifecycle_version`] before resolving the host.
    ///
    /// # Errors
    /// Returns `T3CreateThreadError` if shut down, disconnected, stale, or creation fails.
    #[allow(clippy::too_many_arguments)]
    pub fn create_thread_in_lifecycle(
        &self,
        host_key: &str,
        command_host: &T3CommandHost,
        project_id: Option<&str>,
        workspace_root: Option<&str>,
        title: Option<&str>,
        expected_lifecycle: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<T3ThreadSummary, T3CreateThreadError> {
        let key = normalize_host_key(host_key);
        let endpoint = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.is_shut_down {
                return Err(T3CreateThreadError::Cancelled);
            }
            let current_lifecycle = state
                .retirement_version_by_host_key
                .get(&key)
                .copied()
                .unwrap_or(0);
            if expected_lifecycle.is_some_and(|expected| current_lifecycle != expected) {
                return Err(T3CreateThreadError::HostRouteChanged);
            }
            state
                .endpoints_by_host_key
                .get(&key)
                .cloned()
                .ok_or(T3CreateThreadError::Disconnected)?
        };
        let result = endpoint.create_thread(
            command_host,
            project_id,
            workspace_root,
            title,
            cancellation,
        );
        if matches!(result, Ok(_) | Err(T3CreateThreadError::HostRouteChanged)) {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let version = state
                .mutation_version_by_host_key
                .entry(key.clone())
                .or_insert(0);
            *version = version.wrapping_add(1);
            state.discovery_flights.remove(&key);
        }
        result
    }

    /// Fans out `orchestration.searchThreads` across all target hosts in parallel,
    /// preserving target order and deduplicating failed host names.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn search_threads(
        &self,
        query: &str,
        targets: &[T3SearchTarget],
        limit_per_host: usize,
        cancellation: &CancellationToken,
    ) -> T3ServerSearchResult {
        let trimmed = query.trim();
        if trimmed.len() < 2 || targets.is_empty() {
            return T3ServerSearchResult::default();
        }

        let resolved_targets: Vec<(usize, &T3SearchTarget, Option<Arc<T3HostEndpoint>>)> = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            targets
                .iter()
                .enumerate()
                .map(|(index, target)| {
                    let endpoint = state
                        .endpoints_by_host_key
                        .get(&normalize_host_key(&target.host_key))
                        .cloned();
                    (index, target, endpoint)
                })
                .collect()
        };

        let mut per_host: Vec<(usize, T3ServerSearchResult)> = thread::scope(|scope| {
            let mut handles = Vec::new();
            let mut missing = Vec::new();
            for (index, target, endpoint) in resolved_targets {
                if let Some(endpoint) = endpoint {
                    handles.push((
                        index,
                        scope.spawn(move || {
                            endpoint.search_threads(
                                trimmed,
                                &target.host_id,
                                &target.host_name,
                                limit_per_host,
                                cancellation,
                            )
                        }),
                    ));
                } else {
                    missing.push((
                        index,
                        T3ServerSearchResult {
                            hits: Vec::new(),
                            failed_host_names: vec![target.host_name.clone()],
                        },
                    ));
                }
            }
            for (index, handle) in handles {
                let result = handle.join().unwrap_or_default();
                missing.push((index, result));
            }
            missing
        });

        per_host.sort_by_key(|(index, _)| *index);

        let mut combined_hits: Vec<T3ServerSearchHit> = Vec::new();
        let mut failed_host_names: Vec<String> = Vec::new();
        let mut seen_failed: HashSet<String> = HashSet::new();
        for (_, result) in per_host {
            combined_hits.extend(result.hits);
            for name in result.failed_host_names {
                if seen_failed.insert(name.clone()) {
                    failed_host_names.push(name);
                }
            }
        }
        T3ServerSearchResult {
            hits: combined_hits,
            failed_host_names,
        }
    }

    /// Atomically invalidates a disconnected host's in-flight T3 operations in
    /// memory (advancing its lifecycle version, cancelling any active discovery
    /// flight, and detaching the host endpoint so a later reconnect gets a fresh
    /// instance) without performing blocking subprocess I/O and while preserving
    /// persisted cookies. Call [`ReleasedT3Tunnel::finish`] outside hot locks or
    /// on a worker thread.
    #[must_use]
    pub fn begin_disconnect_host(&self, host_key: &str) -> ReleasedT3Tunnel {
        let key = normalize_host_key(host_key);
        let (cancelled_flight, removed) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let lifecycle = state
                .retirement_version_by_host_key
                .entry(key.clone())
                .or_insert(0);
            *lifecycle = lifecycle.wrapping_add(1);
            let flight = state.discovery_flights.remove(&key);
            let endpoint = state.endpoints_by_host_key.remove(&key);
            (flight, endpoint)
        };
        if let Some(flight) = cancelled_flight {
            flight.cancel();
        }
        if let Some(endpoint) = &removed {
            endpoint.mark_shut_down();
        }
        ReleasedT3Tunnel { endpoint: removed }
    }

    pub fn release_tunnel(&self, host_key: &str) {
        let endpoint = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state
                .endpoints_by_host_key
                .get(&normalize_host_key(host_key))
                .cloned()
        };
        if let Some(endpoint) = endpoint {
            endpoint.release_tunnel();
        }
    }

    /// Atomically invalidates a host's lifecycle in memory (advancing its
    /// retirement version, cancelling any active discovery flight, and marking
    /// any existing endpoint shut down) without performing blocking tunnel or
    /// cookie I/O. Call [`RetiredT3Host::finish`] after releasing hot locks.
    #[must_use]
    pub fn begin_retire_host(&self, host_key: &str) -> RetiredT3Host {
        let key = normalize_host_key(host_key);
        let (cancelled_flight, removed) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let retirement = state
                .retirement_version_by_host_key
                .entry(key.clone())
                .or_insert(0);
            *retirement = retirement.wrapping_add(1);
            let flight = state.discovery_flights.remove(&key);
            let endpoint = state.endpoints_by_host_key.remove(&key);
            (flight, endpoint)
        };
        if let Some(flight) = cancelled_flight {
            flight.cancel();
        }
        if let Some(endpoint) = &removed {
            endpoint.mark_shut_down();
        }
        RetiredT3Host {
            host_key: key,
            endpoint: removed,
            cookie_store: Arc::clone(&self.cookie_store),
        }
    }

    pub fn retire_host(&self, host_key: &str, remove_persisted_cookie: bool) {
        self.begin_retire_host(host_key)
            .finish(remove_persisted_cookie);
    }

    pub fn shutdown_all(&self) {
        let (flights, endpoints): (Vec<Arc<DiscoveryFlight>>, Vec<Arc<T3HostEndpoint>>) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.is_shut_down = true;
            let flights = state
                .discovery_flights
                .drain()
                .map(|(_, flight)| flight)
                .collect();
            let endpoints = state.endpoints_by_host_key.values().cloned().collect();
            (flights, endpoints)
        };
        for flight in flights {
            flight.cancel();
        }
        for endpoint in endpoints {
            endpoint.shutdown();
        }
    }
}
