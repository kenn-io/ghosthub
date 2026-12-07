//! Verified local-server proxies and KWT-leased SSH loopback tunnels for T3 Code.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
#[cfg(unix)]
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use url::Url;

use crate::command_process::{self, CommandContainment};
use crate::t3::client::probe_endpoint;
use crate::t3::local_process::{
    OsLocalProcessVerifier, T3LocalProcessIdentity, T3LocalProcessVerifier, T3LoopbackAddressFamily,
};
use crate::t3::protocol::T3LoopbackHost;
#[cfg(unix)]
use crate::t3::protocol::random_uuid_v4;
use crate::t3::proxy::{T3LocalForwardListener, T3ProxyUpstream, T3ViewLease};
use crate::{CancellationToken, CommandRunner, SshExecutable, SshLease, SshLeaseMode, SshTarget};

#[derive(Debug)]
pub enum T3TunnelViewLeaseResult {
    Acquired(T3ViewLease),
    Unavailable,
    NotApplicable,
}

/// Active loopback proxy or SSH forward managed by `T3HostEndpoint`.
pub trait T3Tunnel: Send + Sync {
    fn local_port(&self) -> u16;
    fn remote_host(&self) -> T3LoopbackHost;
    fn remote_port(&self) -> u16;
    fn route_identity(&self) -> &str;
    fn destination_key(&self) -> &str;
    fn local_origin(&self) -> &Url;
    fn is_control_socket_alive(&self) -> bool;
    fn local_process_identity(&self) -> Option<(T3LocalProcessIdentity, T3LoopbackAddressFamily)> {
        None
    }
    fn retain_view_lease(&self) -> T3TunnelViewLeaseResult;
    fn is_reachable(&self) -> bool;
    fn stop(&self);
}

/// App-owned loopback proxy for a local T3 Code server. Verifies before and
/// after every upstream `connect()` that the exact current-user server
/// PID/start-time still owns its exact loopback endpoint (`127.0.0.1:<port>`
/// or `[::1]:<port>`), and keeps `127.0.0.1:<localPort>` bound until every
/// `T3ViewLease` releases.
pub struct T3LocalServerProxy {
    process_identity: T3LocalProcessIdentity,
    remote_host: T3LoopbackHost,
    remote_port: u16,
    address_family: T3LoopbackAddressFamily,
    verifier: Arc<dyn T3LocalProcessVerifier>,
    listener: T3LocalForwardListener,
}

impl T3LocalServerProxy {
    /// Starts a verified local loopback proxy for `process_identity` on `remote_port`.
    ///
    /// # Errors
    /// Returns an I/O error if binding the local loopback listener fails.
    pub fn start(
        process_identity: T3LocalProcessIdentity,
        remote_port: u16,
        address_family: T3LoopbackAddressFamily,
        verifier: Arc<dyn T3LocalProcessVerifier>,
    ) -> io::Result<Self> {
        let upstream = match address_family {
            T3LoopbackAddressFamily::Ipv4 => T3ProxyUpstream::LoopbackIpv4(remote_port),
            T3LoopbackAddressFamily::Ipv6 => T3ProxyUpstream::LoopbackIpv6(remote_port),
        };
        let guard_verifier = Arc::clone(&verifier);
        let guard = Arc::new(move || {
            guard_verifier.is_process_listening(process_identity, remote_port, address_family)
        });
        let listener = T3LocalForwardListener::start(upstream, Some(guard))?;
        let remote_host = match address_family {
            T3LoopbackAddressFamily::Ipv4 => T3LoopbackHost::Ipv4,
            T3LoopbackAddressFamily::Ipv6 => T3LoopbackHost::Ipv6,
        };
        Ok(Self {
            process_identity,
            remote_host,
            remote_port,
            address_family,
            verifier,
            listener,
        })
    }

    #[must_use]
    pub fn matches(
        &self,
        identity: T3LocalProcessIdentity,
        port: u16,
        family: T3LoopbackAddressFamily,
    ) -> bool {
        self.process_identity == identity
            && self.remote_port == port
            && self.address_family == family
            && self.is_control_socket_alive()
    }
}

impl T3Tunnel for T3LocalServerProxy {
    fn local_port(&self) -> u16 {
        self.listener.local_port()
    }

    fn remote_host(&self) -> T3LoopbackHost {
        self.remote_host
    }

    fn remote_port(&self) -> u16 {
        self.remote_port
    }

    fn route_identity(&self) -> &'static str {
        "local"
    }

    fn destination_key(&self) -> &'static str {
        "local"
    }

    fn local_origin(&self) -> &Url {
        self.listener.local_origin()
    }

    fn is_control_socket_alive(&self) -> bool {
        self.listener.is_upstream_active()
            && self.verifier.is_process_listening(
                self.process_identity,
                self.remote_port,
                self.address_family,
            )
    }

    fn local_process_identity(&self) -> Option<(T3LocalProcessIdentity, T3LoopbackAddressFamily)> {
        Some((self.process_identity, self.address_family))
    }

    fn retain_view_lease(&self) -> T3TunnelViewLeaseResult {
        if !self.is_control_socket_alive() {
            return T3TunnelViewLeaseResult::Unavailable;
        }
        self.listener.retain_view_lease().map_or(
            T3TunnelViewLeaseResult::Unavailable,
            T3TunnelViewLeaseResult::Acquired,
        )
    }

    fn is_reachable(&self) -> bool {
        self.is_control_socket_alive()
            && probe_endpoint(self.listener.local_origin(), Duration::from_millis(1500))
    }

    fn stop(&self) {
        self.listener.detach_upstream();
    }
}

/// Builds OpenSSH multiplexing control commands (`-O forward` / `-O cancel`)
/// against a KWT-leased `ControlMaster` socket, and masterless `-N -L` forward
/// commands for Windows OpenSSH.
pub struct T3SshTunnelCommand;

impl T3SshTunnelCommand {
    #[must_use]
    pub fn destination_key(target: &SshTarget) -> String {
        let user = target.user().unwrap_or("");
        let port = target.port().map_or_else(String::new, |p| p.to_string());
        format!("ssh:{user}@{}:{port}", target.hostname())
    }

    #[must_use]
    pub fn control_socket(lease_arguments: &[String]) -> Option<&str> {
        let mut index = 0;
        while index + 1 < lease_arguments.len() {
            if lease_arguments[index] == "-S" {
                let value = lease_arguments[index + 1].as_str();
                if !value.is_empty() && value != "none" {
                    return Some(value);
                }
                return None;
            }
            index += 2;
        }
        None
    }

    #[must_use]
    pub fn forward_arguments(
        control_socket: &str,
        target: &SshTarget,
        local_socket_path: &str,
        remote_host: T3LoopbackHost,
        remote_port: u16,
    ) -> Vec<OsString> {
        Self::control_arguments(
            "forward",
            control_socket,
            target,
            local_socket_path,
            remote_host,
            remote_port,
        )
    }

    #[must_use]
    pub fn cancel_arguments(
        control_socket: &str,
        target: &SshTarget,
        local_socket_path: &str,
        remote_host: T3LoopbackHost,
        remote_port: u16,
    ) -> Vec<OsString> {
        Self::control_arguments(
            "cancel",
            control_socket,
            target,
            local_socket_path,
            remote_host,
            remote_port,
        )
    }

    fn control_arguments(
        command: &str,
        control_socket: &str,
        target: &SshTarget,
        local_socket_path: &str,
        remote_host: T3LoopbackHost,
        remote_port: u16,
    ) -> Vec<OsString> {
        let mut arguments = vec![
            OsString::from("-F"),
            OsString::from("/dev/null"),
            OsString::from("-S"),
            OsString::from(control_socket),
            OsString::from("-O"),
            OsString::from(command),
        ];
        if let Some(ssh_port) = target.port() {
            arguments.push(OsString::from("-p"));
            arguments.push(OsString::from(ssh_port.to_string()));
        }
        let destination = target.user().map_or_else(
            || target.hostname().to_owned(),
            |u| format!("{u}@{}", target.hostname()),
        );
        arguments.push(OsString::from("-L"));
        arguments.push(OsString::from(format!(
            "{local_socket_path}:{}:{remote_port}",
            remote_host.as_str()
        )));
        arguments.push(OsString::from("--"));
        arguments.push(OsString::from(destination));
        arguments
    }

    /// Builds arguments for a masterless non-interactive SSH forward (`ssh -N -L`)
    /// used on Windows where OpenSSH `ControlMaster` sockets are unavailable.
    #[must_use]
    pub fn masterless_forward_arguments(
        lease_arguments: &[String],
        target: &SshTarget,
        local_forward_port: u16,
        remote_host: T3LoopbackHost,
        remote_port: u16,
    ) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = lease_arguments.iter().map(OsString::from).collect();
        arguments.push(OsString::from("-N"));
        arguments.push(OsString::from("-T"));
        arguments.push(OsString::from("-o"));
        arguments.push(OsString::from("ExitOnForwardFailure=yes"));
        arguments.push(OsString::from("-L"));
        arguments.push(OsString::from(format!(
            "127.0.0.1:{local_forward_port}:{}:{remote_port}",
            remote_host.as_str()
        )));
        arguments.push(OsString::from("--"));
        let destination = target.user().map_or_else(
            || target.hostname().to_owned(),
            |u| format!("{u}@{}", target.hostname()),
        );
        arguments.push(OsString::from(destination));
        arguments
    }
}

#[cfg(unix)]
pub struct T3PrivateSocketDirectory;

#[cfg(unix)]
impl T3PrivateSocketDirectory {
    /// Creates a user-private (`0700`) directory for OpenSSH Unix-domain tunnel
    /// sockets and returns a fresh socket path short enough for `sockaddr_un`.
    #[must_use]
    pub fn make_socket_path() -> Option<PathBuf> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

        let uid = current_uid()?;
        let suffix = random_uuid_v4().replace('-', "");
        let file_name = format!("{}.sock", &suffix[..12]);
        let mut candidates = Vec::with_capacity(3);
        if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(runtime_dir).join(format!("gh-t3-{uid}")));
        }
        candidates.push(std::env::temp_dir().join(format!("gh-t3-{uid}")));
        candidates.push(PathBuf::from(format!("/tmp/gh-t3-{uid}")));

        for directory in candidates {
            let Some(dir_str) = directory.to_str() else {
                continue;
            };
            if dir_str.contains(':') {
                continue;
            }
            let socket_path = directory.join(&file_name);
            let Some(sock_str) = socket_path.to_str() else {
                continue;
            };
            // POSIX `sockaddr_un.sun_path` is 104–108 bytes including NUL.
            if sock_str.len() >= 100 {
                continue;
            }
            if !directory.exists()
                && std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&directory)
                    .is_err()
                && !directory.exists()
            {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&directory) else {
                continue;
            };
            if !meta.file_type().is_dir() || meta.uid() != uid {
                continue;
            }
            if (meta.permissions().mode() & 0o777) != 0o700 {
                let mut perms = meta.permissions();
                perms.set_mode(0o700);
                if std::fs::set_permissions(&directory, perms).is_err() {
                    continue;
                }
            }
            return Some(socket_path);
        }
        None
    }
}

#[cfg(unix)]
fn current_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:")
                && let Some(uid) = rest.split_whitespace().next().and_then(|s| s.parse().ok())
            {
                return Some(uid);
            }
        }
    }
    std::fs::metadata("/proc/self")
        .or_else(|_| std::fs::metadata(std::env::current_exe().unwrap_or_default()))
        .ok()
        .map(|meta| meta.uid())
}

struct MasterlessForwardChild {
    child: Child,
    containment: CommandContainment,
}

impl MasterlessForwardChild {
    fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn terminate(&mut self) {
        self.containment.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum SshTunnelBackend {
    #[cfg(unix)]
    Multiplexed {
        ssh_executable: SshExecutable,
        runner: Arc<dyn CommandRunner>,
        target: SshTarget,
        control_socket: PathBuf,
        local_socket_path: PathBuf,
    },
    Masterless {
        child: Arc<Mutex<Option<MasterlessForwardChild>>>,
        expected_identity: T3LocalProcessIdentity,
        forward_port: u16,
    },
}

/// Maintains one app-owned local loopback listener proxying to a KWT-leased
/// SSH forward (`ControlMaster` Unix socket on Unix, contained `ssh -N -L` child
/// on Windows/masterless leases).
pub struct T3SshTunnel {
    remote_host: T3LoopbackHost,
    remote_port: u16,
    route_identity: String,
    destination_key: String,
    listener: T3LocalForwardListener,
    backend: SshTunnelBackend,
    lease: Mutex<Option<SshLease>>,
    stopped: std::sync::atomic::AtomicBool,
}

impl fmt::Debug for T3SshTunnel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("T3SshTunnel")
            .field("local_port", &self.listener.local_port())
            .field("remote_host", &self.remote_host)
            .field("remote_port", &self.remote_port)
            .field("route_identity", &self.route_identity)
            .finish_non_exhaustive()
    }
}

impl T3SshTunnel {
    /// Opens a KWT-leased SSH tunnel to `<remote_host>:<remote_port>` behind an
    /// app-owned `127.0.0.1` loopback listener.
    ///
    /// # Errors
    /// Returns a descriptive error string when the route mismatches, the SSH
    /// forward fails, or the tunnel does not become reachable.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        target: &SshTarget,
        ssh_executable: &SshExecutable,
        lease: SshLease,
        runner: Arc<dyn CommandRunner>,
        remote_host: T3LoopbackHost,
        remote_port: u16,
        expected_route_identity: &str,
        cancellation: &CancellationToken,
    ) -> Result<Arc<dyn T3Tunnel>, String> {
        if cancellation.is_cancelled() {
            return Err("Cancelled.".to_owned());
        }
        if lease.result().route_identity() != expected_route_identity {
            return Err(format!(
                "SSH route for {} changed while opening T3 Code tunnel.",
                target.hostname()
            ));
        }
        lease
            .ensure_live()
            .map_err(|error| format!("SSH lease is no longer live: {error}"))?;

        match lease.result().mode() {
            SshLeaseMode::Multiplexed => {
                #[cfg(unix)]
                {
                    Self::open_multiplexed(
                        target,
                        ssh_executable,
                        lease,
                        runner,
                        remote_host,
                        remote_port,
                        cancellation,
                    )
                }
                #[cfg(not(unix))]
                {
                    let _ = (ssh_executable, runner, remote_host, remote_port);
                    Err(format!(
                        "Multiplexed SSH Unix-socket forwarding is unsupported on this platform for {}.",
                        target.hostname()
                    ))
                }
            }
            SshLeaseMode::Masterless => Self::open_masterless(
                target,
                ssh_executable,
                lease,
                remote_host,
                remote_port,
                cancellation,
            ),
        }
    }

    #[cfg(unix)]
    #[allow(clippy::too_many_lines)]
    fn open_multiplexed(
        target: &SshTarget,
        ssh_executable: &SshExecutable,
        lease: SshLease,
        runner: Arc<dyn CommandRunner>,
        remote_host: T3LoopbackHost,
        remote_port: u16,
        cancellation: &CancellationToken,
    ) -> Result<Arc<dyn T3Tunnel>, String> {
        let Some(control_socket) =
            T3SshTunnelCommand::control_socket(lease.result().arguments()).map(str::to_owned)
        else {
            return Err(format!(
                "SSH lease for {} has no control socket for port forwarding.",
                target.hostname()
            ));
        };

        let mut last_error = "Unable to bind local port.".to_owned();
        for _ in 0..3 {
            if cancellation.is_cancelled() {
                return Err("Cancelled.".to_owned());
            }
            let Some(local_socket_path) = T3PrivateSocketDirectory::make_socket_path() else {
                "Unable to prepare private SSH tunnel socket directory."
                    .clone_into(&mut last_error);
                continue;
            };
            let local_socket_str = local_socket_path.to_string_lossy().into_owned();
            let forward_args = T3SshTunnelCommand::forward_arguments(
                &control_socket,
                target,
                &local_socket_str,
                remote_host,
                remote_port,
            );
            let output = runner.run(
                ssh_executable.as_os_str(),
                &forward_args,
                cancellation,
                Duration::from_secs(8),
            );
            match output {
                Ok(result) if result.status == 0 => {}
                Ok(result) => {
                    let detail = String::from_utf8_lossy(&result.stderr).trim().to_owned();
                    let _ = std::fs::remove_file(&local_socket_path);
                    last_error = if detail.is_empty() {
                        format!("SSH forward failed (exit {}).", result.status)
                    } else {
                        detail
                    };
                    continue;
                }
                Err(error) => {
                    // Best-effort cancel if `-O forward` timed out right as the
                    // master installed the listener.
                    let cancel_args = T3SshTunnelCommand::cancel_arguments(
                        &control_socket,
                        target,
                        &local_socket_str,
                        remote_host,
                        remote_port,
                    );
                    let _ = runner.run(
                        ssh_executable.as_os_str(),
                        &cancel_args,
                        &CancellationToken::new(),
                        Duration::from_secs(3),
                    );
                    let _ = std::fs::remove_file(&local_socket_path);
                    last_error = error.to_string();
                    continue;
                }
            }

            let listener = match T3LocalForwardListener::start(
                T3ProxyUpstream::UnixSocket(local_socket_path.clone()),
                None,
            ) {
                Ok(listener) => listener,
                Err(error) => {
                    let cancel_args = T3SshTunnelCommand::cancel_arguments(
                        &control_socket,
                        target,
                        &local_socket_str,
                        remote_host,
                        remote_port,
                    );
                    let _ = runner.run(
                        ssh_executable.as_os_str(),
                        &cancel_args,
                        &CancellationToken::new(),
                        Duration::from_secs(5),
                    );
                    let _ = std::fs::remove_file(&local_socket_path);
                    last_error = error.to_string();
                    continue;
                }
            };

            if wait_until_reachable(
                listener.local_origin(),
                Duration::from_secs(4),
                cancellation,
            ) {
                if cancellation.is_cancelled() {
                    listener.detach_upstream();
                    let cancel_args = T3SshTunnelCommand::cancel_arguments(
                        &control_socket,
                        target,
                        &local_socket_str,
                        remote_host,
                        remote_port,
                    );
                    let _ = runner.run(
                        ssh_executable.as_os_str(),
                        &cancel_args,
                        &CancellationToken::new(),
                        Duration::from_secs(5),
                    );
                    let _ = std::fs::remove_file(&local_socket_path);
                    return Err("Cancelled.".to_owned());
                }
                let route_identity = lease.result().route_identity().to_owned();
                return Ok(Arc::new(Self {
                    remote_host,
                    remote_port,
                    route_identity,
                    destination_key: T3SshTunnelCommand::destination_key(target),
                    listener,
                    backend: SshTunnelBackend::Multiplexed {
                        ssh_executable: ssh_executable.clone(),
                        runner,
                        target: target.clone(),
                        control_socket: PathBuf::from(control_socket),
                        local_socket_path,
                    },
                    lease: Mutex::new(Some(lease)),
                    stopped: std::sync::atomic::AtomicBool::new(false),
                }));
            }

            listener.detach_upstream();
            let cancel_args = T3SshTunnelCommand::cancel_arguments(
                &control_socket,
                target,
                &local_socket_str,
                remote_host,
                remote_port,
            );
            let _ = runner.run(
                ssh_executable.as_os_str(),
                &cancel_args,
                &CancellationToken::new(),
                Duration::from_secs(5),
            );
            let _ = std::fs::remove_file(&local_socket_path);
            last_error = format!(
                "T3 Code tunnel to {}:{remote_port} did not become ready.",
                target.hostname()
            );
        }

        Err(last_error)
    }

    #[allow(clippy::too_many_lines)]
    fn open_masterless(
        target: &SshTarget,
        ssh_executable: &SshExecutable,
        lease: SshLease,
        remote_host: T3LoopbackHost,
        remote_port: u16,
        cancellation: &CancellationToken,
    ) -> Result<Arc<dyn T3Tunnel>, String> {
        let mut last_error = "Unable to open masterless SSH forward.".to_owned();
        for _ in 0..3 {
            if cancellation.is_cancelled() {
                return Err("Cancelled.".to_owned());
            }
            let forward_port = match reserve_ephemeral_loopback_port() {
                Ok(port) => port,
                Err(error) => {
                    last_error = error.to_string();
                    continue;
                }
            };
            let args = T3SshTunnelCommand::masterless_forward_arguments(
                lease.result().arguments(),
                target,
                forward_port,
                remote_host,
                remote_port,
            );
            let mut command = Command::new(ssh_executable.as_os_str());
            command_process::prepare(&mut command);
            command
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(error) => {
                    last_error = error.to_string();
                    continue;
                }
            };
            let containment = match CommandContainment::attach(&mut child) {
                Ok(containment) => containment,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    last_error = error.to_string();
                    continue;
                }
            };
            let ssh_pid = child.id();
            let forward_child = Arc::new(Mutex::new(Some(MasterlessForwardChild {
                child,
                containment,
            })));
            let verifier = Arc::new(OsLocalProcessVerifier);

            // Wait for the spawned SSH child process itself to own the loopback
            // forwarding socket before exposing or sending anything over it.
            let ready_deadline = Instant::now() + Duration::from_secs(4);
            let mut verified_identity: Option<T3LocalProcessIdentity> = None;
            while Instant::now() < ready_deadline {
                if cancellation.is_cancelled() {
                    break;
                }
                let still_running = forward_child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_mut()
                    .is_some_and(MasterlessForwardChild::is_running);
                if !still_running {
                    break;
                }
                if let Some(verified) = verifier.verify_listening_process(
                    ssh_pid,
                    forward_port,
                    &[T3LoopbackAddressFamily::Ipv4],
                ) {
                    verified_identity = Some(verified.identity);
                    break;
                }
                thread::sleep(Duration::from_millis(80));
            }
            let Some(expected_identity) = verified_identity else {
                if let Some(mut fc) = forward_child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    fc.terminate();
                }
                last_error = format!(
                    "T3 Code tunnel to {}:{remote_port} did not bind its local forward socket.",
                    target.hostname()
                );
                continue;
            };

            let guard_child = Arc::clone(&forward_child);
            let guard_verifier = Arc::clone(&verifier);
            let upstream_guard: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
                let running = guard_child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_mut()
                    .is_some_and(MasterlessForwardChild::is_running);
                if !running {
                    return false;
                }
                guard_verifier
                    .verify_listening_process(
                        expected_identity.pid,
                        forward_port,
                        &[T3LoopbackAddressFamily::Ipv4],
                    )
                    .is_some_and(|v| v.identity == expected_identity)
            });

            let listener = match T3LocalForwardListener::start(
                T3ProxyUpstream::LoopbackIpv4(forward_port),
                Some(upstream_guard),
            ) {
                Ok(listener) => listener,
                Err(error) => {
                    if let Some(mut fc) = forward_child
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take()
                    {
                        fc.terminate();
                    }
                    last_error = error.to_string();
                    continue;
                }
            };

            let deadline = Instant::now() + Duration::from_secs(4);
            let mut ready = false;
            while Instant::now() < deadline {
                if cancellation.is_cancelled() {
                    break;
                }
                let running = forward_child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_mut()
                    .is_some_and(MasterlessForwardChild::is_running);
                if !running {
                    break;
                }
                if probe_endpoint(listener.local_origin(), Duration::from_secs(1)) {
                    ready = true;
                    break;
                }
                thread::sleep(Duration::from_millis(120));
            }
            if ready && !cancellation.is_cancelled() {
                let route_identity = lease.result().route_identity().to_owned();
                return Ok(Arc::new(Self {
                    remote_host,
                    remote_port,
                    route_identity,
                    destination_key: T3SshTunnelCommand::destination_key(target),
                    listener,
                    backend: SshTunnelBackend::Masterless {
                        child: forward_child,
                        expected_identity,
                        forward_port,
                    },
                    lease: Mutex::new(Some(lease)),
                    stopped: std::sync::atomic::AtomicBool::new(false),
                }));
            }

            listener.detach_upstream();
            if let Some(mut fc) = forward_child
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                fc.terminate();
            }
            last_error = format!(
                "T3 Code tunnel to {}:{remote_port} did not become ready.",
                target.hostname()
            );
        }
        Err(last_error)
    }
}

impl T3Tunnel for T3SshTunnel {
    fn local_port(&self) -> u16 {
        self.listener.local_port()
    }

    fn remote_host(&self) -> T3LoopbackHost {
        self.remote_host
    }

    fn remote_port(&self) -> u16 {
        self.remote_port
    }

    fn route_identity(&self) -> &str {
        &self.route_identity
    }

    fn destination_key(&self) -> &str {
        &self.destination_key
    }

    fn local_origin(&self) -> &Url {
        self.listener.local_origin()
    }

    fn is_control_socket_alive(&self) -> bool {
        if !self.listener.is_upstream_active() {
            return false;
        }
        match &self.backend {
            #[cfg(unix)]
            SshTunnelBackend::Multiplexed {
                control_socket,
                local_socket_path,
                ..
            } => control_socket.exists() && local_socket_path.exists(),
            SshTunnelBackend::Masterless {
                child,
                expected_identity,
                forward_port,
            } => {
                let running = child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_mut()
                    .is_some_and(MasterlessForwardChild::is_running);
                let owned = running
                    && OsLocalProcessVerifier
                        .verify_listening_process(
                            expected_identity.pid,
                            *forward_port,
                            &[T3LoopbackAddressFamily::Ipv4],
                        )
                        .is_some_and(|v| v.identity == *expected_identity);
                if !owned {
                    // Detach forwarding immediately while keeping any leased port
                    // reserved so another local user cannot steal credentials.
                    self.listener.detach_upstream();
                }
                owned
            }
        }
    }

    fn retain_view_lease(&self) -> T3TunnelViewLeaseResult {
        if !self.is_control_socket_alive() {
            return T3TunnelViewLeaseResult::Unavailable;
        }
        self.listener.retain_view_lease().map_or(
            T3TunnelViewLeaseResult::Unavailable,
            T3TunnelViewLeaseResult::Acquired,
        )
    }

    fn is_reachable(&self) -> bool {
        self.is_control_socket_alive()
            && probe_endpoint(self.listener.local_origin(), Duration::from_millis(1500))
    }

    fn stop(&self) {
        if self.stopped.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        self.listener.detach_upstream();
        match &self.backend {
            #[cfg(unix)]
            SshTunnelBackend::Multiplexed {
                ssh_executable,
                runner,
                target,
                control_socket,
                local_socket_path,
            } => {
                let control_str = control_socket.to_string_lossy();
                let local_str = local_socket_path.to_string_lossy();
                let cancel_args = T3SshTunnelCommand::cancel_arguments(
                    &control_str,
                    target,
                    &local_str,
                    self.remote_host,
                    self.remote_port,
                );
                let _ = runner.run(
                    ssh_executable.as_os_str(),
                    &cancel_args,
                    &CancellationToken::new(),
                    Duration::from_secs(5),
                );
                let _ = std::fs::remove_file(local_socket_path);
            }
            SshTunnelBackend::Masterless { child, .. } => {
                if let Some(mut forward_child) = child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    forward_child.terminate();
                }
            }
        }
        if let Some(lease) = self
            .lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = lease.release();
        }
    }
}

impl Drop for T3SshTunnel {
    fn drop(&mut self) {
        self.stop();
    }
}

fn reserve_ephemeral_loopback_port() -> io::Result<u16> {
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))?;
    Ok(listener.local_addr()?.port())
}

#[cfg(unix)]
fn wait_until_reachable(origin: &Url, timeout: Duration, cancellation: &CancellationToken) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cancellation.is_cancelled() {
            return false;
        }
        if probe_endpoint(origin, Duration::from_secs(1)) {
            return true;
        }
        if cancellation.wait_cancelled(Duration::from_millis(120)) {
            return false;
        }
    }
    false
}
