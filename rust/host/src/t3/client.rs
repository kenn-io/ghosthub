//! Loopback HTTP/1.1 and WebSocket RPC client for T3 Code endpoints.

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant, SystemTime};

use http::header::{CONTENT_TYPE, COOKIE, SET_COOKIE};
use http::{Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde::Deserialize;
use tungstenite::Message;
use tungstenite::client::IntoClientRequest;
use url::Url;

use crate::CancellationToken;
use crate::t3::protocol::{SUPPORTED_PROTOCOL_VERSION, T3EnvironmentDescriptor, T3SearchRpc};
use crate::t3::proxy::t3_tokio_runtime;
use crate::t3::storage::T3SessionCookie;

const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionValidationResult {
    Valid,
    Rejected,
    TransientFailure(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShellFetchError {
    Unauthorized,
    HttpStatus(u16),
    Transport(String),
}

impl std::fmt::Display for ShellFetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthorized => f.write_str("T3 Code rejected the session cookie."),
            Self::HttpStatus(status) => {
                write!(f, "T3 Code catalog request failed (HTTP {status}).")
            }
            Self::Transport(message) => f.write_str(message),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExchangeCookieError {
    HttpStatus(u16),
    MissingSessionCookie,
    Transport(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WsRpcError {
    Cancelled,
    TimedOut,
    Transport(String),
}

#[derive(Deserialize)]
struct SessionStatusResponse {
    authenticated: bool,
}

fn loopback_http_client() -> Client<HttpConnector, Full<Bytes>> {
    let mut connector = HttpConnector::new();
    connector.enforce_http(true);
    Client::builder(TokioExecutor::new())
        .pool_max_idle_per_host(0)
        .build(connector)
}

fn endpoint_uri(origin: &Url, path: &str) -> Result<Uri, String> {
    let joined = origin
        .join(path)
        .map_err(|error| format!("build T3 Code URL for {path}: {error}"))?;
    joined
        .as_str()
        .parse::<Uri>()
        .map_err(|error| format!("parse T3 Code URI for {path}: {error}"))
}

async fn collect_bounded_body(mut body: hyper::body::Incoming) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(frame_result) = body.frame().await {
        let frame = frame_result.map_err(|error| format!("read HTTP body: {error}"))?;
        if let Some(chunk) = frame.data_ref() {
            if out.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err("T3 Code response exceeded maximum size".to_owned());
            }
            out.extend_from_slice(chunk);
        }
    }
    Ok(out)
}

/// Checks `GET /.well-known/t3/environment` for HTTP 200 reachability.
#[must_use]
pub fn probe_endpoint(origin: &Url, timeout: Duration) -> bool {
    let Ok(uri) = endpoint_uri(origin, "/.well-known/t3/environment") else {
        return false;
    };
    t3_tokio_runtime().block_on(async move {
        let client = loopback_http_client();
        let Ok(request) = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .body(Full::new(Bytes::new()))
        else {
            return false;
        };
        matches!(
            tokio::time::timeout(timeout, client.request(request)).await,
            Ok(Ok(response)) if response.status() == StatusCode::OK
        )
    })
}

/// Fetches and decodes `GET /.well-known/t3/environment`.
#[must_use]
pub fn fetch_environment_descriptor(
    origin: &Url,
    timeout: Duration,
) -> Option<T3EnvironmentDescriptor> {
    let uri = endpoint_uri(origin, "/.well-known/t3/environment").ok()?;
    t3_tokio_runtime().block_on(async move {
        let client = loopback_http_client();
        let request = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .body(Full::new(Bytes::new()))
            .ok()?;
        let response = tokio::time::timeout(timeout, client.request(request))
            .await
            .ok()?
            .ok()?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let body = tokio::time::timeout(timeout, collect_bounded_body(response.into_body()))
            .await
            .ok()?
            .ok()?;
        serde_json::from_slice::<T3EnvironmentDescriptor>(&body).ok()
    })
}

/// Validates a session cookie via `GET /api/auth/session`.
/// Preserves cookies on transient failures; returns `Rejected` only when
/// expired, HTTP 401/403, or `authenticated == false`.
#[must_use]
pub fn validate_session(
    origin: &Url,
    cookie: &T3SessionCookie,
    timeout: Duration,
    now: SystemTime,
) -> SessionValidationResult {
    if cookie.is_expired(now) {
        return SessionValidationResult::Rejected;
    }
    let uri = match endpoint_uri(origin, "/api/auth/session") {
        Ok(uri) => uri,
        Err(error) => return SessionValidationResult::TransientFailure(error),
    };
    let cookie_header = cookie.cookie_header_value();
    t3_tokio_runtime().block_on(async move {
        let client = loopback_http_client();
        let request = match Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(COOKIE, cookie_header)
            .body(Full::new(Bytes::new()))
        {
            Ok(request) => request,
            Err(error) => {
                return SessionValidationResult::TransientFailure(format!(
                    "build session check request: {error}"
                ));
            }
        };
        let response = match tokio::time::timeout(timeout, client.request(request)).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                return SessionValidationResult::TransientFailure(error.to_string());
            }
            Err(_) => {
                return SessionValidationResult::TransientFailure(
                    "T3 Code session check timed out.".to_owned(),
                );
            }
        };
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return SessionValidationResult::Rejected;
        }
        if status != StatusCode::OK {
            return SessionValidationResult::TransientFailure(format!(
                "T3 Code session check failed (HTTP {}).",
                status.as_u16()
            ));
        }
        let body =
            match tokio::time::timeout(timeout, collect_bounded_body(response.into_body())).await {
                Ok(Ok(body)) => body,
                Ok(Err(error)) => return SessionValidationResult::TransientFailure(error),
                Err(_) => {
                    return SessionValidationResult::TransientFailure(
                        "T3 Code session check timed out.".to_owned(),
                    );
                }
            };
        match serde_json::from_slice::<SessionStatusResponse>(&body) {
            Ok(parsed) if parsed.authenticated => SessionValidationResult::Valid,
            Ok(_) => SessionValidationResult::Rejected,
            Err(_) => SessionValidationResult::TransientFailure(
                "T3 Code session check returned an unreadable response.".to_owned(),
            ),
        }
    })
}

/// Exchanges a pairing token at `POST /api/auth/browser-session` and returns
/// the issued session cookie.
///
/// # Errors
/// Returns `ExchangeCookieError` on HTTP rejection, missing cookie, or transport failure.
pub fn exchange_pairing_token(
    origin: &Url,
    token: &str,
    timeout: Duration,
    now: SystemTime,
) -> Result<T3SessionCookie, ExchangeCookieError> {
    let uri = endpoint_uri(origin, "/api/auth/browser-session")
        .map_err(ExchangeCookieError::Transport)?;
    let origin_host = origin.host_str().unwrap_or("127.0.0.1").to_owned();
    let payload = serde_json::to_vec(&serde_json::json!({ "credential": token }))
        .map_err(|error| ExchangeCookieError::Transport(error.to_string()))?;

    t3_tokio_runtime().block_on(async move {
        let client = loopback_http_client();
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(payload)))
            .map_err(|error| ExchangeCookieError::Transport(error.to_string()))?;
        let response = tokio::time::timeout(timeout, client.request(request))
            .await
            .map_err(|_| {
                ExchangeCookieError::Transport("T3 Code pairing exchange timed out.".to_owned())
            })?
            .map_err(|error| ExchangeCookieError::Transport(error.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(ExchangeCookieError::HttpStatus(status.as_u16()));
        }
        let set_cookies: Vec<String> = response
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok().map(str::to_owned))
            .collect();
        T3SessionCookie::parse_set_cookie_headers(
            set_cookies.iter().map(String::as_str),
            &origin_host,
            now,
        )
        .ok_or(ExchangeCookieError::MissingSessionCookie)
    })
}

/// Fetches the orchestration v2 shell snapshot from `GET /api/orchestration/shell`.
///
/// # Errors
/// Returns `ShellFetchError::Unauthorized` on HTTP 401/403, or `HttpStatus`/`Transport`.
pub fn fetch_shell_snapshot(
    origin: &Url,
    cookie: &T3SessionCookie,
    timeout: Duration,
) -> Result<Vec<u8>, ShellFetchError> {
    let uri =
        endpoint_uri(origin, "/api/orchestration/shell").map_err(ShellFetchError::Transport)?;
    let cookie_header = cookie.cookie_header_value();
    t3_tokio_runtime().block_on(async move {
        let client = loopback_http_client();
        let request = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(
                "x-t3-orchestration-protocol",
                SUPPORTED_PROTOCOL_VERSION.to_string(),
            )
            .header(COOKIE, cookie_header)
            .body(Full::new(Bytes::new()))
            .map_err(|error| ShellFetchError::Transport(error.to_string()))?;
        let response = tokio::time::timeout(timeout, client.request(request))
            .await
            .map_err(|_| ShellFetchError::Transport("T3 Code catalog fetch timed out.".to_owned()))?
            .map_err(|error| ShellFetchError::Transport(error.to_string()))?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(ShellFetchError::Unauthorized);
        }
        if status != StatusCode::OK {
            return Err(ShellFetchError::HttpStatus(status.as_u16()));
        }
        tokio::time::timeout(timeout, collect_bounded_body(response.into_body()))
            .await
            .map_err(|_| ShellFetchError::Transport("T3 Code catalog body timed out.".to_owned()))?
            .map_err(ShellFetchError::Transport)
    })
}

/// Executes one request/response RPC over T3 Code's authenticated WebSocket
/// endpoint (`ws://<origin>/ws?orchestrationProtocol=2`).
///
/// # Errors
/// Returns `WsRpcError::TimedOut` if the deadline elapses before a matching
/// response arrives, or `WsRpcError::Transport` on connect/handshake/socket errors.
#[allow(clippy::too_many_lines)]
pub fn send_websocket_rpc<T, F>(
    origin: &Url,
    cookie: &T3SessionCookie,
    frame_text: &str,
    timeout: Duration,
    cancellation: &CancellationToken,
    mut match_response: F,
) -> Result<T, WsRpcError>
where
    F: FnMut(&[u8]) -> Option<T>,
{
    if cancellation.is_cancelled() {
        return Err(WsRpcError::Cancelled);
    }
    let ws_url = T3SearchRpc::websocket_url(origin)
        .ok_or_else(|| WsRpcError::Transport("invalid T3 Code origin for WebSocket".to_owned()))?;
    let host = origin
        .host_str()
        .ok_or_else(|| WsRpcError::Transport("missing host in T3 Code origin".to_owned()))?;
    let port = origin
        .port_or_known_default()
        .ok_or_else(|| WsRpcError::Transport("missing port in T3 Code origin".to_owned()))?;
    let deadline = Instant::now() + timeout;
    let poll_slice = Duration::from_millis(150);

    let addr = resolve_loopback_addr(host, port)?;
    let stream = loop {
        if cancellation.is_cancelled() {
            return Err(WsRpcError::Cancelled);
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(WsRpcError::TimedOut);
        };
        let step = remaining.min(poll_slice);
        match TcpStream::connect_timeout(&addr, step) {
            Ok(stream) => break stream,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(WsRpcError::TimedOut);
                }
            }
            Err(error) => return Err(WsRpcError::Transport(error.to_string())),
        }
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(poll_slice));
    let _ = stream.set_read_timeout(Some(poll_slice));

    let mut request = ws_url
        .as_str()
        .into_client_request()
        .map_err(|error| WsRpcError::Transport(error.to_string()))?;
    let cookie_value = http::HeaderValue::from_str(&cookie.cookie_header_value())
        .map_err(|error| WsRpcError::Transport(error.to_string()))?;
    request.headers_mut().insert(COOKIE, cookie_value);

    let mut handshake = tungstenite::client(request, HandshakeTimeoutStream(stream));
    let mut socket = loop {
        match handshake {
            Ok((socket, _)) => break socket,
            Err(tungstenite::HandshakeError::Interrupted(mid)) => {
                if cancellation.is_cancelled() {
                    return Err(WsRpcError::Cancelled);
                }
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return Err(WsRpcError::TimedOut);
                };
                let step = remaining.min(poll_slice);
                let _ = mid.get_ref().get_ref().0.set_read_timeout(Some(step));
                let _ = mid.get_ref().get_ref().0.set_write_timeout(Some(step));
                handshake = mid.handshake();
            }
            Err(tungstenite::HandshakeError::Failure(error)) => {
                if cancellation.is_cancelled() {
                    return Err(WsRpcError::Cancelled);
                }
                if let tungstenite::Error::Io(ref io_err) = error
                    && matches!(
                        io_err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    )
                {
                    return Err(WsRpcError::TimedOut);
                }
                return Err(WsRpcError::Transport(format!(
                    "WebSocket handshake failed: {error}"
                )));
            }
        }
    };

    // Final cancellation fence immediately before transmitting the RPC frame:
    // once `send` dispatches the request, preserve the server's completion result.
    if cancellation.is_cancelled() {
        let _ = socket.close(None);
        return Err(WsRpcError::Cancelled);
    }
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        let _ = socket.close(None);
        return Err(WsRpcError::TimedOut);
    };
    let _ = socket.get_ref().0.set_write_timeout(Some(remaining));
    socket
        .send(Message::Text(frame_text.into()))
        .map_err(|error| WsRpcError::Transport(format!("WebSocket send failed: {error}")))?;

    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            let _ = socket.close(None);
            return Err(WsRpcError::TimedOut);
        };
        let _ = socket.get_ref().0.set_read_timeout(Some(remaining));
        match socket.read() {
            Ok(Message::Text(text)) => {
                if let Some(matched) = match_response(text.as_bytes()) {
                    let _ = socket.close(None);
                    return Ok(matched);
                }
            }
            Ok(Message::Binary(bytes)) => {
                if let Some(matched) = match_response(&bytes) {
                    let _ = socket.close(None);
                    return Ok(matched);
                }
            }
            Ok(Message::Ping(payload)) => {
                let _ = socket.send(Message::Pong(payload));
            }
            Ok(Message::Close(_)) => {
                return Err(WsRpcError::Transport(
                    "T3 Code WebSocket closed before response.".to_owned(),
                ));
            }
            Ok(Message::Pong(_) | Message::Frame(_)) => {}
            Err(tungstenite::Error::Io(ref io_err))
                if matches!(
                    io_err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                let _ = socket.close(None);
                return Err(WsRpcError::TimedOut);
            }
            Err(error) => {
                return Err(WsRpcError::Transport(error.to_string()));
            }
        }
    }
}

/// Normalizes `TimedOut` socket-timeout errors to `WouldBlock` so
/// `tungstenite`'s handshake state machine consistently returns
/// `HandshakeError::Interrupted` across Linux (`EAGAIN`) and Windows
/// (`WSAETIMEDOUT`) on each cancellation poll slice.
struct HandshakeTimeoutStream(TcpStream);

impl std::io::Read for HandshakeTimeoutStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf).map_err(|error| {
            if error.kind() == std::io::ErrorKind::TimedOut {
                std::io::Error::new(std::io::ErrorKind::WouldBlock, error)
            } else {
                error
            }
        })
    }
}

impl std::io::Write for HandshakeTimeoutStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf).map_err(|error| {
            if error.kind() == std::io::ErrorKind::TimedOut {
                std::io::Error::new(std::io::ErrorKind::WouldBlock, error)
            } else {
                error
            }
        })
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush().map_err(|error| {
            if error.kind() == std::io::ErrorKind::TimedOut {
                std::io::Error::new(std::io::ErrorKind::WouldBlock, error)
            } else {
                error
            }
        })
    }
}

fn resolve_loopback_addr(host: &str, port: u16) -> Result<SocketAddr, WsRpcError> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    (bare, port)
        .to_socket_addrs()
        .map_err(|error| WsRpcError::Transport(error.to_string()))?
        .next()
        .ok_or_else(|| WsRpcError::Transport("unable to resolve T3 Code address".to_owned()))
}
