//! Cross-platform T3 Code discovery, loopback proxy, SSH tunnel forwarding,
//! pairing/cookie persistence, catalog parsing, and WebSocket RPC backend.

pub mod client;
pub mod endpoint;
pub mod local_process;
pub mod protocol;
pub mod proxy;
pub mod storage;
pub mod tunnel;

pub use endpoint::{
    ClockFn, EndpointFactory, LocalPairRunnerFn, LocalRuntimeProbeFn, ReleasedT3Tunnel,
    RetiredT3Host, T3CommandHost, T3CreateThreadError, T3DiscoveryResult, T3EndpointConfig,
    T3EndpointError, T3HostEndpoint, T3HostEndpointManager, T3PreparedEndpoint, T3SearchTarget,
    T3SettleError, T3SshHostContext, TunnelOpenerFn, normalize_workspace_path,
};
pub use local_process::{
    OsLocalProcessVerifier, T3LocalProcessIdentity, T3LocalProcessVerifier,
    T3LoopbackAddressFamily, T3VerifiedLocalEndpoint, is_local_process_alive,
};
pub use protocol::{
    ACTIVE_RUN_STATUSES, DecodedCommandResponse, DecodedSearchResponse, ParsedShellSnapshot,
    RUNTIME_BEGIN_MARKER, RUNTIME_END_MARKER, SUPPORTED_PROTOCOL_VERSION, T3CommandRpc,
    T3EnvironmentDescriptor, T3LoopbackHost, T3RuntimeParseOutcome, T3RuntimeProbe, T3RuntimeState,
    T3SearchRpc, T3ServerConfigDefaults, T3ShellParser, format_utc_rfc3339,
    host_data_store_identifier, parse_rfc3339_utc_secs, random_uuid_v4, sanitized_version,
};
pub use proxy::{T3LocalForwardListener, T3ProxyUpstream, T3ViewLease, UpstreamGuard};
pub use storage::{
    StoredCookieOwnership, T3SessionCookie, T3SessionCookieStore, T3WatchlistStore,
    write_private_atomically,
};
pub use tunnel::{
    T3LocalServerProxy, T3SshTunnel, T3SshTunnelCommand, T3Tunnel, T3TunnelViewLeaseResult,
};
