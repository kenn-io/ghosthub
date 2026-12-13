//! App-owned `127.0.0.1:<localPort>` loopback listener with `T3ViewLease` port
//! retention and pre/post-connect upstream ownership verification.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener as StdTcpListener};
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::{Builder as RuntimeBuilder, Runtime};
use tokio::sync::{Semaphore, watch};
use url::Url;

const RELAY_BUFFER_BYTES: usize = 65_536;
const MAX_CONCURRENT_CONNECTIONS: usize = 128;
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(50);

/// Shared multi-threaded Tokio runtime for T3 Code loopback proxies and HTTP requests.
pub(crate) fn t3_tokio_runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        RuntimeBuilder::new_multi_thread()
            .worker_threads(2)
            .thread_name("ghosthub-t3-io")
            .enable_all()
            .build()
            .expect("create ghosthub T3 tokio runtime")
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum T3ProxyUpstream {
    #[cfg(unix)]
    UnixSocket(PathBuf),
    LoopbackIpv4(u16),
    LoopbackIpv6(u16),
}

pub type UpstreamGuard = Arc<dyn Fn() -> bool + Send + Sync>;

struct ListenerState {
    upstream: Option<T3ProxyUpstream>,
    active_view_count: usize,
    listener_closed: bool,
}

struct ListenerInner {
    #[cfg(target_os = "linux")]
    listener: std::sync::Weak<TcpListener>,
    local_port: u16,
    local_origin: Url,
    upstream_guard: Option<UpstreamGuard>,
    state: Mutex<ListenerState>,
    detach_tx: watch::Sender<bool>,
    close_tx: watch::Sender<bool>,
}

impl ListenerInner {
    fn detach_upstream(&self) {
        let should_close = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.upstream = None;
            let close_now = !state.listener_closed && state.active_view_count == 0;
            if close_now {
                state.listener_closed = true;
            }
            close_now
        };
        let _ = self.detach_tx.send(true);
        if should_close {
            let _ = self.close_tx.send(true);
        }
    }

    fn release_view_lease(&self) {
        let should_close = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.active_view_count = state.active_view_count.saturating_sub(1);
            if !state.listener_closed && state.upstream.is_none() && state.active_view_count == 0 {
                state.listener_closed = true;
                true
            } else {
                false
            }
        };
        if should_close {
            let _ = self.close_tx.send(true);
        }
    }
}

/// Keeps the app-owned `127.0.0.1:<localPort>` listener bound until every view
/// or in-flight authenticated operation finishes, preventing another local
/// account from claiming the freed port and stealing session cookies.
pub struct T3ViewLease {
    origin: Url,
    inner: Mutex<Option<Arc<ListenerInner>>>,
}

impl std::fmt::Debug for T3ViewLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("T3ViewLease")
            .field("origin", &self.origin.as_str())
            .finish_non_exhaustive()
    }
}

impl T3ViewLease {
    #[must_use]
    pub const fn origin(&self) -> &Url {
        &self.origin
    }

    /// Whether the original tunnel is still forwarding this view's traffic.
    #[must_use]
    #[cfg(target_os = "linux")]
    pub fn is_attached(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|inner| !*inner.detach_tx.borrow())
    }

    /// Keep the port bound in the Linux viewer even if Ghosthub exits first.
    ///
    /// # Errors
    /// Returns an error if this lease has been released or the tunnel detached.
    #[cfg(target_os = "linux")]
    pub fn reserve_viewer_port(&self) -> io::Result<std::os::fd::OwnedFd> {
        use std::os::fd::AsFd;
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let inner = inner.as_ref().ok_or(io::ErrorKind::NotConnected)?;
        let state = inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.upstream.is_none() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        inner
            .listener
            .upgrade()
            .ok_or(io::ErrorKind::NotConnected)?
            .as_fd()
            .try_clone_to_owned()
    }

    pub fn release(&self) {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(inner) = inner {
            inner.release_view_lease();
        }
    }
}

impl Drop for T3ViewLease {
    fn drop(&mut self) {
        self.release();
    }
}

/// App-owned loopback TCP listener (`127.0.0.1:<localPort>`) that proxies
/// connections exclusively to a verified upstream socket.
pub struct T3LocalForwardListener {
    inner: Arc<ListenerInner>,
}

impl T3LocalForwardListener {
    /// Binds a new ephemeral `127.0.0.1` TCP listener and starts accepting and
    /// relaying connections on the shared Tokio runtime.
    ///
    /// # Errors
    /// Returns an I/O error if binding the loopback TCP listener fails.
    pub fn start(
        upstream: T3ProxyUpstream,
        upstream_guard: Option<UpstreamGuard>,
    ) -> io::Result<Self> {
        let std_listener =
            StdTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))?;
        let local_port = std_listener.local_addr()?.port();
        if local_port == 0 {
            return Err(io::Error::other("bound loopback port was zero"));
        }
        std_listener.set_nonblocking(true)?;
        let local_origin = Url::parse(&format!("http://127.0.0.1:{local_port}"))
            .map_err(|error| io::Error::other(format!("invalid local origin: {error}")))?;

        let (detach_tx, detach_rx) = watch::channel(false);
        let (close_tx, close_rx) = watch::channel(false);

        let runtime = t3_tokio_runtime();
        let _guard = runtime.enter();
        let tokio_listener = Arc::new(TcpListener::from_std(std_listener)?);
        let inner = Arc::new(ListenerInner {
            #[cfg(target_os = "linux")]
            listener: Arc::downgrade(&tokio_listener),
            local_port,
            local_origin,
            upstream_guard,
            state: Mutex::new(ListenerState {
                upstream: Some(upstream),
                active_view_count: 0,
                listener_closed: false,
            }),
            detach_tx,
            close_tx,
        });

        let accept_inner = Arc::clone(&inner);
        runtime.spawn(async move {
            run_accept_loop(tokio_listener, accept_inner, detach_rx, close_rx).await;
        });

        Ok(Self { inner })
    }

    #[must_use]
    pub fn local_port(&self) -> u16 {
        self.inner.local_port
    }

    #[must_use]
    pub fn local_origin(&self) -> &Url {
        &self.inner.local_origin
    }

    #[must_use]
    pub fn is_listener_bound(&self) -> bool {
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !state.listener_closed
    }

    #[must_use]
    pub fn is_upstream_active(&self) -> bool {
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !state.listener_closed && state.upstream.is_some()
    }

    #[must_use]
    pub fn retain_view_lease(&self) -> Option<T3ViewLease> {
        let acquired = {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.listener_closed || state.upstream.is_none() {
                false
            } else {
                state.active_view_count += 1;
                true
            }
        };
        acquired.then(|| T3ViewLease {
            origin: self.inner.local_origin.clone(),
            inner: Mutex::new(Some(Arc::clone(&self.inner))),
        })
    }

    /// Stops forwarding immediately and tears down active relays while keeping
    /// `127.0.0.1:<localPort>` bound until every `T3ViewLease` releases.
    pub fn detach_upstream(&self) {
        self.inner.detach_upstream();
    }
}

impl Drop for T3LocalForwardListener {
    fn drop(&mut self) {
        self.inner.detach_upstream();
    }
}

async fn run_accept_loop(
    listener: Arc<TcpListener>,
    inner: Arc<ListenerInner>,
    detach_rx: watch::Receiver<bool>,
    mut close_rx: watch::Receiver<bool>,
) {
    let connection_slots = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
    loop {
        if *close_rx.borrow() {
            break;
        }
        tokio::select! {
            biased;
            _ = close_rx.changed() => {
                if *close_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((client_stream, _)) => {
                        let Ok(permit) = Arc::clone(&connection_slots).try_acquire_owned() else {
                            drop(client_stream);
                            continue;
                        };
                        let _ = client_stream.set_nodelay(true);
                        let conn_inner = Arc::clone(&inner);
                        let conn_detach = detach_rx.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            handle_connection(client_stream, conn_inner, conn_detach).await;
                        });
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::Interrupted
                                | io::ErrorKind::ConnectionAborted
                                | io::ErrorKind::ConnectionReset
                                | io::ErrorKind::BrokenPipe
                                | io::ErrorKind::WouldBlock
                        ) => {}
                    // Never drop the bound listener on EMFILE/ENFILE/ENOBUFS/etc.
                    // while views or leases may still own this loopback origin.
                    Err(_) => {
                        tokio::select! {
                            biased;
                            _ = close_rx.changed() => {}
                            () = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => {}
                        }
                    }
                }
            }
        }
    }
    // Fail closed if the loop ever exits so callers never observe a live origin
    // after the listener is dropped.
    {
        let mut state = inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.listener_closed = true;
        state.upstream = None;
    }
    let _ = inner.detach_tx.send(true);
}

async fn handle_connection(
    client_stream: TcpStream,
    inner: Arc<ListenerInner>,
    detach_rx: watch::Receiver<bool>,
) {
    let target = {
        let state = inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.upstream.clone()
    };
    let Some(target) = target else {
        drop(client_stream);
        return;
    };

    // Pre-connect ownership check off the accept loop.
    if let Some(guard) = &inner.upstream_guard {
        let guard = Arc::clone(guard);
        let ok = tokio::task::spawn_blocking(move || guard())
            .await
            .unwrap_or(false);
        if !ok {
            inner.detach_upstream();
            drop(client_stream);
            return;
        }
    }

    match target.clone() {
        T3ProxyUpstream::LoopbackIpv4(port) => {
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
            let Ok(upstream) = TcpStream::connect(addr).await else {
                drop(client_stream);
                return;
            };
            let _ = upstream.set_nodelay(true);
            if !verify_post_connect(&inner, &target).await {
                drop(upstream);
                drop(client_stream);
                return;
            }
            relay_tcp_to_tcp(client_stream, upstream, detach_rx).await;
        }
        T3ProxyUpstream::LoopbackIpv6(port) => {
            let addr = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port);
            let Ok(upstream) = TcpStream::connect(addr).await else {
                drop(client_stream);
                return;
            };
            let _ = upstream.set_nodelay(true);
            if !verify_post_connect(&inner, &target).await {
                drop(upstream);
                drop(client_stream);
                return;
            }
            relay_tcp_to_tcp(client_stream, upstream, detach_rx).await;
        }
        #[cfg(unix)]
        T3ProxyUpstream::UnixSocket(path) => {
            let Ok(upstream) = UnixStream::connect(&path).await else {
                drop(client_stream);
                return;
            };
            if !verify_post_connect(&inner, &target).await {
                drop(upstream);
                drop(client_stream);
                return;
            }
            relay_tcp_to_unix(client_stream, upstream, detach_rx).await;
        }
    }
}

async fn verify_post_connect(inner: &ListenerInner, expected_target: &T3ProxyUpstream) -> bool {
    // Re-verify process ownership AFTER `connect()` completes and BEFORE
    // forwarding any request bytes to close any sub-millisecond exit race.
    if let Some(guard) = &inner.upstream_guard {
        let guard = Arc::clone(guard);
        let ok = tokio::task::spawn_blocking(move || guard())
            .await
            .unwrap_or(false);
        if !ok {
            inner.detach_upstream();
            return false;
        }
    }
    let state = inner
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.upstream.as_ref() == Some(expected_target)
}

async fn relay_tcp_to_tcp(
    client: TcpStream,
    upstream: TcpStream,
    mut detach_rx: watch::Receiver<bool>,
) {
    let (client_read, client_write) = client.into_split();
    let (upstream_read, upstream_write) = upstream.into_split();
    // Dropping an `OwnedWriteHalf` shuts down the write half (`SHUT_WR`), so
    // EOF on either input half-closes the peer write side while allowing the
    // reverse direction to finish draining. `try_join!` aborts both directions
    // immediately on I/O error.
    let c2u = copy_tcp_direction(client_read, upstream_write);
    let u2c = copy_tcp_direction(upstream_read, client_write);
    tokio::select! {
        biased;
        () = wait_detached(&mut detach_rx) => {}
        _ = async { tokio::try_join!(c2u, u2c) } => {}
    }
}

async fn copy_tcp_direction(
    src: tokio::net::tcp::OwnedReadHalf,
    dst: tokio::net::tcp::OwnedWriteHalf,
) -> io::Result<()> {
    let mut buf = vec![0_u8; RELAY_BUFFER_BYTES];
    loop {
        src.readable().await?;
        match src.try_read(&mut buf) {
            Ok(0) => {
                // Dropping `dst` propagates TCP write half-close (FIN) to peer.
                drop(dst);
                return Ok(());
            }
            Ok(n) => {
                write_all_tcp(&dst, &buf[..n]).await?;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
}

async fn write_all_tcp(dst: &tokio::net::tcp::OwnedWriteHalf, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        dst.writable().await?;
        match dst.try_write(data) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "write zero bytes to TCP peer",
                ));
            }
            Ok(n) => data = &data[n..],
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(unix)]
async fn relay_tcp_to_unix(
    client: TcpStream,
    upstream: UnixStream,
    mut detach_rx: watch::Receiver<bool>,
) {
    let (client_read, client_write) = client.into_split();
    let (upstream_read, upstream_write) = upstream.into_split();
    let c2u = copy_tcp_to_unix(client_read, upstream_write);
    let u2c = copy_unix_to_tcp(upstream_read, client_write);
    tokio::select! {
        biased;
        () = wait_detached(&mut detach_rx) => {}
        _ = async { tokio::try_join!(c2u, u2c) } => {}
    }
}

#[cfg(unix)]
async fn copy_tcp_to_unix(
    src: tokio::net::tcp::OwnedReadHalf,
    dst: tokio::net::unix::OwnedWriteHalf,
) -> io::Result<()> {
    let mut buf = vec![0_u8; RELAY_BUFFER_BYTES];
    loop {
        src.readable().await?;
        match src.try_read(&mut buf) {
            Ok(0) => {
                // Dropping `dst` shuts down the Unix socket write half.
                drop(dst);
                return Ok(());
            }
            Ok(n) => {
                let mut slice = &buf[..n];
                while !slice.is_empty() {
                    dst.writable().await?;
                    match dst.try_write(slice) {
                        Ok(0) => {
                            return Err(io::Error::new(
                                io::ErrorKind::WriteZero,
                                "write zero bytes to Unix socket peer",
                            ));
                        }
                        Ok(written) => slice = &slice[written..],
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(unix)]
async fn copy_unix_to_tcp(
    src: tokio::net::unix::OwnedReadHalf,
    dst: tokio::net::tcp::OwnedWriteHalf,
) -> io::Result<()> {
    let mut buf = vec![0_u8; RELAY_BUFFER_BYTES];
    loop {
        src.readable().await?;
        match src.try_read(&mut buf) {
            Ok(0) => {
                // Dropping `dst` propagates TCP write half-close (FIN) to client.
                drop(dst);
                return Ok(());
            }
            Ok(n) => write_all_tcp(&dst, &buf[..n]).await?,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
}

async fn wait_detached(detach_rx: &mut watch::Receiver<bool>) {
    if *detach_rx.borrow() {
        return;
    }
    while detach_rx.changed().await.is_ok() {
        if *detach_rx.borrow() {
            return;
        }
    }
}
