use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use host::t3::{
    DecodedCommandResponse, DecodedSearchResponse, T3CommandHost, T3CommandRpc,
    T3CreateThreadError, T3DiscoveryResult, T3EndpointConfig, T3EndpointError, T3HostEndpoint,
    T3HostEndpointManager, T3LocalForwardListener, T3LocalProcessIdentity, T3LocalProcessVerifier,
    T3LoopbackAddressFamily, T3LoopbackHost, T3ProxyUpstream, T3RuntimeParseOutcome,
    T3RuntimeProbe, T3RuntimeState, T3SearchRpc, T3SearchTarget, T3SessionCookie,
    T3SessionCookieStore, T3SettleError, T3ShellParser, T3SshHostContext, T3SshTunnelCommand,
    T3Tunnel, T3TunnelViewLeaseResult, T3VerifiedLocalEndpoint, T3WatchlistStore,
    host_data_store_identifier,
};
use host::{CancellationToken, CommandOutput, CommandRunner, SshExecutable, SshLease, SshTarget};
use model::t3::{T3ModelSelection, WatchedT3Thread};
use serde_json::{Value, json};
use url::Url;

struct FakeLocalVerifier {
    identity: T3LocalProcessIdentity,
    allowed: Arc<AtomicBool>,
}

impl T3LocalProcessVerifier for FakeLocalVerifier {
    fn verify_listening_process(
        &self,
        pid: u32,
        port: u16,
        allowed_families: &[T3LoopbackAddressFamily],
    ) -> Option<T3VerifiedLocalEndpoint> {
        if !self.allowed.load(Ordering::Acquire) || pid != self.identity.pid || port == 0 {
            return None;
        }
        let family = allowed_families.first().copied()?;
        Some(T3VerifiedLocalEndpoint {
            identity: self.identity,
            family,
        })
    }
}

struct MockT3ServerState {
    protocol_version: Option<u32>,
    environment_id: String,
    expected_token: String,
    valid_cookie_value: Mutex<String>,
    session_status_override: Mutex<Option<u16>>,
    session_authenticated: AtomicBool,
    shell_payload: Mutex<String>,
    search_hits_payload: Mutex<Value>,
    server_config_payload: Mutex<Value>,
    settled_thread_ids: Mutex<Vec<String>>,
    created_projects: Mutex<Vec<Value>>,
    created_threads: Mutex<Vec<Value>>,
    browser_session_calls: AtomicUsize,
}

struct MockT3Server {
    port: u16,
    origin: String,
    state: Arc<MockT3ServerState>,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockT3Server {
    fn start(protocol_version: Option<u32>, environment_id: &str) -> Self {
        let listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).expect("bind");
        let port = listener.local_addr().expect("local addr").port();
        listener.set_nonblocking(true).expect("nonblocking");
        let origin = format!("http://127.0.0.1:{port}");

        let default_shell = json!({
            "projects": [
                {
                    "id": "proj-1",
                    "title": "alpha-repo",
                    "workspaceRoot": "/srv/work/alpha-repo",
                    "defaultModelSelection": { "instanceId": "prov-a", "model": "model-1" },
                    "updatedAt": "2026-12-06T12:00:00Z"
                }
            ],
            "threads": [
                {
                    "id": "thr-active",
                    "projectId": "proj-1",
                    "title": "Build proxy",
                    "activeRunId": "run-1",
                    "branch": "feat/proxy",
                    "updatedAt": "2026-12-06T12:05:00Z"
                },
                {
                    "id": "thr-subagent",
                    "projectId": "proj-1",
                    "title": "Hidden subagent",
                    "lineage": { "relationshipToParent": "subagent" }
                },
                {
                    "id": "thr-fork",
                    "projectId": "proj-1",
                    "title": "Kept fork",
                    "lineage": { "relationshipToParent": "fork" },
                    "updatedAt": "2026-12-06T11:00:00Z"
                }
            ]
        })
        .to_string();

        let state = Arc::new(MockT3ServerState {
            protocol_version,
            environment_id: environment_id.to_owned(),
            expected_token: "pair-token-42".to_owned(),
            valid_cookie_value: Mutex::new("sess-abc".to_owned()),
            session_status_override: Mutex::new(None),
            session_authenticated: AtomicBool::new(true),
            shell_payload: Mutex::new(default_shell),
            search_hits_payload: Mutex::new(json!({
                "matches": [
                    {
                        "threadId": "thr-active",
                        "projectId": "proj-1",
                        "snippet": "matched loopback proxy message",
                        "messageCreatedAt": "2026-12-06T12:05:00Z",
                        "quality": 0.9,
                        "hits": 3
                    }
                ],
                "threads": [
                    { "id": "thr-active", "projectId": "proj-1", "title": "Build proxy" }
                ]
            })),
            server_config_payload: Mutex::new(json!({
                "settings": {
                    "defaultModelSelection": { "instanceId": "cfg-prov", "model": "cfg-model" },
                    "defaultRuntimeMode": "auto"
                },
                "providers": []
            })),
            settled_thread_ids: Mutex::new(Vec::new()),
            created_projects: Mutex::new(Vec::new()),
            created_threads: Mutex::new(Vec::new()),
            browser_session_calls: AtomicUsize::new(0),
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_shutdown = Arc::clone(&shutdown);

        let handle = thread::spawn(move || {
            while !thread_shutdown.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let conn_state = Arc::clone(&thread_state);
                        thread::spawn(move || handle_mock_connection(stream, &conn_state));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            origin,
            state,
            shutdown,
            handle: Some(handle),
        }
    }
}

impl Drop for MockT3Server {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_mock_connection(mut stream: TcpStream, state: &MockT3ServerState) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));

    let mut peek_buf = [0_u8; 4096];
    let Ok(n) = stream.peek(&mut peek_buf) else {
        return;
    };
    let head = String::from_utf8_lossy(&peek_buf[..n]);
    if head.starts_with("GET /ws") {
        handle_mock_websocket(stream, state);
        return;
    }

    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
        return;
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let path = parts[1];

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0_u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }

    dispatch_mock_http_request(&mut stream, state, method, path, &headers, &body);
}

fn dispatch_mock_http_request(
    stream: &mut TcpStream,
    state: &MockT3ServerState,
    method: &str,
    path: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
) {
    let cookie_ok = headers.get("cookie").is_some_and(|cookie| {
        let expected = state.valid_cookie_value.lock().expect("cookie").clone();
        cookie.contains(&format!("t3_session={expected}"))
    });

    match (method, path) {
        ("GET", "/.well-known/t3/environment") => {
            let mut obj = serde_json::Map::new();
            obj.insert("environmentId".to_owned(), json!(state.environment_id));
            obj.insert("label".to_owned(), json!("test-host"));
            if let Some(version) = state.protocol_version {
                obj.insert("orchestrationProtocolVersion".to_owned(), json!(version));
            }
            write_http_response(stream, 200, &[], &Value::Object(obj).to_string());
        }
        ("POST", "/api/auth/browser-session") => {
            state.browser_session_calls.fetch_add(1, Ordering::AcqRel);
            let parsed: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            if parsed.get("credential").and_then(Value::as_str) == Some(&state.expected_token) {
                state.session_authenticated.store(true, Ordering::Release);
                let cookie_val = state.valid_cookie_value.lock().expect("cookie").clone();
                let set_cookie =
                    format!("Set-Cookie: t3_session={cookie_val}; Path=/; HttpOnly; Max-Age=86400");
                write_http_response(stream, 200, &[&set_cookie], r#"{"ok":true}"#);
            } else {
                write_http_response(stream, 401, &[], r#"{"error":"invalid token"}"#);
            }
        }
        ("GET", "/api/auth/session") => {
            if let Some(code) = *state.session_status_override.lock().expect("override") {
                write_http_response(stream, code, &[], r#"{"error":"override"}"#);
                return;
            }
            if !cookie_ok {
                write_http_response(stream, 401, &[], r#"{"authenticated":false}"#);
                return;
            }
            let auth = state.session_authenticated.load(Ordering::Acquire);
            write_http_response(stream, 200, &[], &format!(r#"{{"authenticated":{auth}}}"#));
        }
        ("GET", "/api/orchestration/shell") => {
            if !cookie_ok {
                write_http_response(stream, 401, &[], r#"{"error":"unauthorized"}"#);
                return;
            }
            if headers
                .get("x-t3-orchestration-protocol")
                .map(String::as_str)
                != Some("2")
            {
                write_http_response(stream, 400, &[], r#"{"error":"missing protocol header"}"#);
                return;
            }
            let payload = state.shell_payload.lock().expect("shell").clone();
            write_http_response(stream, 200, &[], &payload);
        }
        _ => write_http_response(stream, 404, &[], r#"{"error":"not found"}"#),
    }
}

#[allow(clippy::result_large_err)]
fn handle_mock_websocket(stream: TcpStream, state: &MockT3ServerState) {
    let expected_cookie = format!(
        "t3_session={}",
        state.valid_cookie_value.lock().expect("cookie").clone()
    );
    let mut authorized = false;
    let Ok(mut ws) = tungstenite::accept_hdr(
        stream,
        |req: &tungstenite::handshake::server::Request,
         resp: tungstenite::handshake::server::Response| {
            let has_proto = req
                .uri()
                .query()
                .is_some_and(|q| q.contains("orchestrationProtocol=2"));
            let has_cookie = req
                .headers()
                .get("cookie")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains(&expected_cookie));
            authorized = has_proto && has_cookie;
            Ok(resp)
        },
    ) else {
        return;
    };
    if !authorized {
        let _ = ws.close(None);
        return;
    }

    while let Ok(message) = ws.read() {
        let text = match message {
            tungstenite::Message::Text(text) => text.to_string(),
            tungstenite::Message::Close(_) => break,
            _ => continue,
        };
        let Ok(req) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let reply = dispatch_mock_ws_request(state, &req);
        let _ = ws.send(tungstenite::Message::Text(reply.to_string().into()));
    }
}

fn dispatch_mock_ws_request(state: &MockT3ServerState, req: &Value) -> Value {
    let id = req.get("id").and_then(Value::as_str).unwrap_or("");
    let tag = req.get("tag").and_then(Value::as_str).unwrap_or("");
    let payload = req.get("payload").cloned().unwrap_or(Value::Null);

    match tag {
        "orchestration.searchThreads" => {
            let value = state.search_hits_payload.lock().expect("search").clone();
            json!({
                "_tag": "Exit",
                "requestId": id,
                "exit": { "_tag": "Success", "value": value }
            })
        }
        "orchestration.dispatchCommand" => match payload.get("type").and_then(Value::as_str) {
            Some("thread.settle") => {
                if let Some(tid) = payload.get("threadId").and_then(Value::as_str) {
                    state
                        .settled_thread_ids
                        .lock()
                        .expect("settled")
                        .push(tid.to_owned());
                }
                json!({
                    "_tag": "Exit",
                    "requestId": id,
                    "exit": { "_tag": "Success", "value": {} }
                })
            }
            Some("thread.create") => {
                state
                    .created_threads
                    .lock()
                    .expect("created threads")
                    .push(payload);
                json!({
                    "_tag": "Exit",
                    "requestId": id,
                    "exit": { "_tag": "Success", "value": {} }
                })
            }
            _ => json!({
                "_tag": "Exit",
                "requestId": id,
                "exit": { "_tag": "Failure", "cause": { "message": "unknown command" } }
            }),
        },
        "projects.mutate" => {
            state
                .created_projects
                .lock()
                .expect("created projects")
                .push(payload);
            json!({
                "_tag": "Exit",
                "requestId": id,
                "exit": { "_tag": "Success", "value": {} }
            })
        }
        "server.getConfig" => {
            let value = state.server_config_payload.lock().expect("config").clone();
            json!({
                "_tag": "Exit",
                "requestId": id,
                "exit": { "_tag": "Success", "value": value }
            })
        }
        _ => json!({
            "_tag": "Exit",
            "requestId": id,
            "exit": { "_tag": "Failure", "cause": { "message": "unsupported tag" } }
        }),
    }
}

fn write_http_response(stream: &mut TcpStream, status: u16, extra_headers: &[&str], body: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let mut response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for header in extra_headers {
        response.push_str(header);
        response.push_str("\r\n");
    }
    response.push_str("\r\n");
    response.push_str(body);
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

#[test]
fn runtime_probe_and_ssh_tunnel_command_contracts() {
    assert_eq!(
        T3RuntimeProbe::parse_runtime_state(10, "", ""),
        T3RuntimeParseOutcome::Unavailable
    );
    assert_eq!(
        T3RuntimeProbe::parse_runtime_state(12, "", ""),
        T3RuntimeParseOutcome::Unavailable
    );
    assert_eq!(
        T3RuntimeProbe::parse_runtime_state(255, "", "ssh lost"),
        T3RuntimeParseOutcome::Failure("ssh lost".to_owned())
    );

    // Non-loopback origin is rejected as unavailable.
    let remote_origin = "GHOSTHUB_T3_RUNTIME_BEGIN\n{\"version\":1,\"pid\":42,\"port\":4100,\"origin\":\"http://192.0.2.10:4100\"}\nGHOSTHUB_T3_RUNTIME_END\n";
    assert_eq!(
        T3RuntimeProbe::parse_runtime_state(0, remote_origin, ""),
        T3RuntimeParseOutcome::Unavailable
    );

    // Valid IPv6 loopback runtime parses cleanly and targets `[::1]`.
    let ipv6_stdout = "motd banner\nGHOSTHUB_T3_RUNTIME_BEGIN\n{\"version\":1,\"pid\":77,\"port\":4321,\"origin\":\"http://[::1]:4321\",\"serverVersion\":\"1.2.3\"}\nGHOSTHUB_T3_RUNTIME_END\n";
    let T3RuntimeParseOutcome::Running(runtime) =
        T3RuntimeProbe::parse_runtime_state(0, ipv6_stdout, "")
    else {
        panic!("expected running runtime");
    };
    assert_eq!(runtime.pid, 77);
    assert_eq!(runtime.port, 4321);
    assert_eq!(
        T3RuntimeProbe::forward_target(&runtime),
        T3LoopbackHost::Ipv6
    );

    // Shell metacharacters or path traversal in serverVersion are sanitized out.
    let evil = T3RuntimeState {
        version: 1,
        pid: 77,
        host: None,
        port: 4321,
        origin: "http://127.0.0.1:4321".to_owned(),
        server_version: Some("../evil;rm -rf /".to_owned()),
    };
    let pair_cmd = T3RuntimeProbe::pair_command(&evil);
    assert!(!pair_cmd.contains("../evil"));
    assert!(!pair_cmd.contains("rm -rf"));

    // ControlMaster and masterless SSH argument builders.
    assert_eq!(
        T3SshTunnelCommand::control_socket(&[
            "-F".to_owned(),
            "/dev/null".to_owned(),
            "-S".to_owned(),
            "/tmp/kwt.sock".to_owned(),
        ]),
        Some("/tmp/kwt.sock")
    );
    assert_eq!(
        T3SshTunnelCommand::control_socket(&["-S".to_owned(), "none".to_owned()]),
        None
    );

    let target = SshTarget::new("dev.example", Some("alice".to_owned()), Some(2222)).unwrap();
    let fwd: Vec<String> = T3SshTunnelCommand::forward_arguments(
        "/tmp/kwt.sock",
        &target,
        "/tmp/gh-t3/a.sock",
        T3LoopbackHost::Ipv6,
        4321,
    )
    .into_iter()
    .map(|arg| arg.to_string_lossy().into_owned())
    .collect();
    assert_eq!(
        fwd,
        vec![
            "-F",
            "/dev/null",
            "-S",
            "/tmp/kwt.sock",
            "-O",
            "forward",
            "-p",
            "2222",
            "-L",
            "/tmp/gh-t3/a.sock:[::1]:4321",
            "--",
            "alice@dev.example",
        ]
    );
}

#[test]
fn local_runtime_probe_reads_t3code_home_and_checks_pid_liveness() {
    let temp = tempfile::tempdir().expect("tempdir");
    let userdata = temp.path().join("userdata");
    fs::create_dir_all(&userdata).expect("mkdir");
    fs::write(
        userdata.join("server-runtime.json"),
        r#"{"version":1,"pid":555,"port":4100,"origin":"http://127.0.0.1:4100"}"#,
    )
    .expect("write runtime");

    assert_eq!(
        T3RuntimeProbe::probe_local_runtime_directly(Some(temp.path()), None, |_| false),
        T3RuntimeParseOutcome::Unavailable
    );
    let outcome =
        T3RuntimeProbe::probe_local_runtime_directly(Some(temp.path()), None, |pid| pid == 555);
    assert!(matches!(outcome, T3RuntimeParseOutcome::Running(rt) if rt.port == 4100));
}

// `t3 pair` looks for the server under a linked Git worktree (a directory
// whose `.git` is a file) instead of the T3 Code home. The fake CLI below
// fails the same way, so the pair command must not inherit the caller's
// working directory.
#[cfg(unix)]
#[test]
fn pair_command_finds_token_when_started_inside_a_linked_worktree() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let t3_home = temp.path().join("t3-home");
    let versioned = t3_home.join("runtime/versions/9.9.9");
    fs::create_dir_all(&versioned).expect("mkdir runtime");
    let fake_t3 = versioned.join("t3");
    fs::write(
        &fake_t3,
        "#!/bin/sh\n\
         if [ -f .git ]; then echo 'NoRunningServerError: No running T3 Code server found.'; exit 1; fi\n\
         echo 'Token: pair-from-anywhere'\n",
    )
    .expect("write fake t3");
    fs::set_permissions(&fake_t3, fs::Permissions::from_mode(0o755)).expect("chmod");
    let worktree = temp.path().join("worktree");
    fs::create_dir_all(&worktree).expect("mkdir worktree");
    fs::write(worktree.join(".git"), "gitdir: /elsewhere\n").expect("write .git");

    let runtime = T3RuntimeState {
        version: 1,
        pid: 0,
        host: None,
        port: 4100,
        origin: "http://127.0.0.1:4100".to_owned(),
        server_version: Some("9.9.9".to_owned()),
    };
    let output = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(T3RuntimeProbe::pair_command(&runtime))
        .current_dir(&worktree)
        .env("T3CODE_HOME", &t3_home)
        .output()
        .expect("run pair command");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        T3RuntimeProbe::parse_pair_token(&String::from_utf8_lossy(&output.stdout)).as_deref(),
        Some("pair-from-anywhere")
    );
}

#[cfg(unix)]
#[test]
fn pair_command_resolves_relative_t3_home_and_relative_path_before_cd_root() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let worktree = temp.path().join("worktree");
    let rel_bin = worktree.join("rel-bin");
    let rel_home = worktree.join("rel-home");
    fs::create_dir_all(&rel_bin).expect("mkdir rel-bin");
    fs::create_dir_all(&rel_home).expect("mkdir rel-home");
    fs::write(worktree.join(".git"), "gitdir: /elsewhere\n").expect("write .git");

    let fake_t3 = rel_bin.join("t3");
    fs::write(
        &fake_t3,
        "#!/bin/sh\n\
         if [ -f .git ]; then echo 'started inside worktree'; exit 1; fi\n\
         case \"$T3CODE_HOME\" in /*) ;; *) echo \"relative T3CODE_HOME: $T3CODE_HOME\"; exit 2;; esac\n\
         [ -d \"$T3CODE_HOME\" ] || { echo \"missing T3CODE_HOME: $T3CODE_HOME\"; exit 3; }\n\
         echo 'Token: relative-resolved-token'\n",
    )
    .expect("write fake t3");
    fs::set_permissions(&fake_t3, fs::Permissions::from_mode(0o755)).expect("chmod");

    let runtime = T3RuntimeState {
        version: 1,
        pid: 0,
        host: None,
        port: 4100,
        origin: "http://127.0.0.1:4100".to_owned(),
        server_version: None,
    };
    let output = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(T3RuntimeProbe::pair_command(&runtime))
        .current_dir(&worktree)
        .env("T3CODE_HOME", "./rel-home")
        .env("PATH", "./rel-bin:/usr/bin:/bin")
        .output()
        .expect("run pair command");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        T3RuntimeProbe::parse_pair_token(&String::from_utf8_lossy(&output.stdout)).as_deref(),
        Some("relative-resolved-token")
    );
}

#[test]
fn failed_pairing_reports_the_error_t3_prints_to_stdout() {
    let server = MockT3Server::start(Some(2), "env-pair-fail");
    let temp = tempfile::tempdir().expect("tempdir");
    let port = server.port;
    let origin = server.origin.clone();
    let endpoint = T3HostEndpoint::new(
        "local",
        T3EndpointConfig {
            cookie_store: Arc::new(T3SessionCookieStore::in_state_root(temp.path())),
            local_process_verifier: Arc::new(FakeLocalVerifier {
                identity: T3LocalProcessIdentity {
                    pid: 4243,
                    owner_id: 1000,
                    start_time: 100,
                },
                allowed: Arc::new(AtomicBool::new(true)),
            }),
            local_runtime_probe: Arc::new(move || {
                T3RuntimeParseOutcome::Running(T3RuntimeState {
                    version: 1,
                    pid: 4243,
                    host: Some("127.0.0.1".to_owned()),
                    port,
                    origin: origin.clone(),
                    server_version: Some("2.0.0".to_owned()),
                })
            }),
            local_pair_runner: Arc::new(|_, _| {
                Ok(CommandOutput {
                    status: 1,
                    stdout:
                        b"\nNoRunningServerError: No running T3 Code server found.\n  checked /x\n"
                            .to_vec(),
                    stderr: Vec::new(),
                })
            }),
            tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
            now: Arc::new(SystemTime::now),
            unavailable_probe_cooldown: Duration::from_mins(5),
        },
    );
    let result = endpoint.discover_threads(&T3CommandHost::Local, true, &CancellationToken::new());
    assert!(
        matches!(
            result,
            T3DiscoveryResult::Failure(ref message)
                if message == "T3 Code pairing failed: NoRunningServerError: No running T3 Code server found."
        ),
        "{result:?}"
    );
}

#[test]
fn shell_parser_and_rpc_codecs_match_reference_semantics() {
    let shell_json = br#"{
        "projects": [
            { "id": "p-archived", "title": "Old", "workspaceRoot": "/old", "archivedAt": "2026-01-01T00:00:00Z" },
            { "id": "p-b", "title": "Beta", "workspaceRoot": "/work/beta", "updatedAt": "2026-12-01T00:00:00Z" },
            { "id": "p-a", "workspaceRoot": "/work/alpha", "updatedAt": "2026-12-05T00:00:00Z" }
        ],
        "threads": [
            { "id": "t-del", "projectId": "p-a", "title": "Deleted", "deletedAt": "2026-12-06T00:00:00Z" },
            { "id": "t-sub", "projectId": "p-a", "title": "Sub", "lineage": { "relationshipToParent": "subagent" } },
            { "id": "t-side", "projectId": "p-a", "title": "Side", "lineage": { "sideChat": true } },
            { "id": "t-wf", "projectId": "p-a", "title": "WF", "lineage": { "workflowStep": true } },
            { "id": "import:1", "projectId": "p-a", "title": "Imported", "settledAt": "2026-12-06T01:00:00Z", "updatedAt": "2026-12-06T09:00:00Z" },
            { "id": "t-settled", "projectId": "p-a", "title": "Settled", "settledAt": "2026-12-06T01:00:00Z", "updatedAt": "2026-12-06T02:00:00Z" },
            { "id": "t-active", "projectId": "p-b", "title": "Active", "status": "waiting", "pendingRuntimeRequest": {"id":"req-1"}, "snoozedUntil": "2026-12-07T00:00:00Z", "linkedPullRequest": {"number": 12}, "modelSelection": {"provider":"p1","model":"m1"}, "runtimeMode": "auto", "updatedAt": "2026-12-06T10:00:00Z" },
            { "id": "t-pinned", "projectId": "p-a", "title": "Pinned", "pinnedAt": "2026-12-06T00:00:00Z", "pinOrderKey": "a", "lineage": { "relationshipToParent": "fork" } }
        ]
    }"#;

    let parsed = T3ShellParser::parse_snapshot(shell_json, "env-1", "http://127.0.0.1:4100")
        .expect("parse shell");
    let thread_ids: Vec<&str> = parsed
        .threads
        .iter()
        .map(|t| t.thread_id.as_str())
        .collect();
    // Pinned -> active -> non-imported settled -> imported settled; excluded lineages/deleted absent.
    assert_eq!(
        thread_ids,
        vec!["t-pinned", "t-active", "t-settled", "import:1"]
    );
    // Beta has latest thread timestamp 2026-12-06T10:00:00Z, so it sorts before Alpha.
    let project_ids: Vec<&str> = parsed.projects.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(project_ids, vec!["p-b", "p-a"]);
    assert_eq!(parsed.projects[1].title, "alpha");
    assert!(parsed.archived_project_ids.contains("p-archived"));
    assert_eq!(
        parsed.default_model_selection_by_project_id.get("p-b"),
        Some(&T3ModelSelection::new("p1", "m1"))
    );
    assert_eq!(parsed.fallback_runtime_mode.as_deref(), Some("auto"));

    let active = &parsed.threads[1];
    assert!(active.is_running);
    assert!(active.needs_approval);
    assert!(active.is_snoozed);
    assert_eq!(active.pull_request_count, 1);

    // Search + command RPC decode checks.
    let ws = T3SearchRpc::websocket_url(&Url::parse("http://127.0.0.1:4100").unwrap()).unwrap();
    assert_eq!(
        ws.as_str(),
        "ws://127.0.0.1:4100/ws?orchestrationProtocol=2"
    );

    let search_reply = br#"{"_tag":"Exit","requestId":"req-1","exit":{"_tag":"Success","value":{"matches":[{"threadId":"t-1","projectId":"p-b","snippet":" hi ","quality":0.8,"hits":2},{"threadId":"t-1","snippet":"dup"}],"threads":[{"id":"t-1","title":"Title"}]}}}"#;
    let DecodedSearchResponse::Success(hits) = T3SearchRpc::decode_search_response(
        search_reply,
        "req-1",
        "local",
        "local",
        "Local",
        "env-1",
        &parsed.project_names_by_id,
    )
    .expect("decoded search") else {
        panic!("expected search success");
    };
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].project_name.as_deref(), Some("Beta"));
    assert_eq!(hits[0].snippet.as_deref(), Some("hi"));

    let fail_cmd = br#"{"_tag":"Exit","requestId":"r2","exit":{"_tag":"Failure","cause":{"error":{"message":"already settled"}}}}"#;
    assert_eq!(
        T3CommandRpc::decode_command_response(fail_cmd, "r2"),
        Some(DecodedCommandResponse::Failure(Some(
            "already settled".to_owned()
        )))
    );

    // Deterministic RFC 4122 v5-formatted data store IDs differ when route/env changes.
    let id_a = host_data_store_identifier("ssh:box", "route-a", "env-1");
    let id_a2 = host_data_store_identifier("ssh:box", "route-a", "env-1");
    let id_b = host_data_store_identifier("ssh:box", "route-b", "env-1");
    assert_eq!(id_a, id_a2);
    assert_ne!(id_a, id_b);
    assert_eq!(id_a.len(), 36);
}

#[test]
fn cookie_and_watchlist_stores_persist_with_owner_private_permissions() {
    let temp = tempfile::tempdir().expect("tempdir");
    let cookies = T3SessionCookieStore::in_state_root(temp.path());
    let now = UNIX_EPOCH + Duration::from_hours(500_000);
    let cookie = T3SessionCookie::parse_set_cookie_headers(
        [
            "other=ignored; Path=/",
            "t3_session=tok-123; Path=/; HttpOnly; Max-Age=3600",
        ],
        "127.0.0.1",
        now,
    )
    .expect("parse cookie");
    assert_eq!(cookie.name, "t3_session");
    assert_eq!(cookie.value, "tok-123");

    cookies.save_cookie(cookie, "local", "local", "env-1");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(cookies.file_path())
            .expect("cookie metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    assert!(
        cookies
            .load_cookie("local", "local", "env-1", now)
            .is_some()
    );
    assert!(
        cookies
            .load_cookie("local", "other-route", "env-1", now)
            .is_none()
    );
    assert!(
        cookies
            .load_cookie("local", "local", "env-2", now)
            .is_none()
    );
    assert!(
        cookies
            .load_cookie("local", "local", "env-1", now + Duration::from_secs(4000))
            .is_none()
    );

    // Watchlist 60-second debounce & metadata refresh.
    let watchlist = T3WatchlistStore::in_state_root(temp.path());
    let (changed, items) = watchlist.watch(WatchedT3Thread::new(
        "local",
        "env-1",
        "thr-1",
        "Initial title",
        Some("repo"),
        Some("main"),
        "2026-12-06T10:00:00Z",
    ));
    assert!(changed);
    assert_eq!(items.len(), 1);

    // Re-watching within 60s with identical metadata is a no-op and preserves
    // the original `last_opened_at` timestamp both in memory and on disk.
    let (changed_again, returned_again) = watchlist.watch(WatchedT3Thread::new(
        "local",
        "env-1",
        "thr-1",
        "Initial title",
        Some("repo"),
        Some("main"),
        "2026-12-06T10:00:30Z",
    ));
    assert!(!changed_again);
    assert_eq!(returned_again.len(), 1);
    assert_eq!(returned_again[0].last_opened_at, "2026-12-06T10:00:00Z");

    let reloaded = T3WatchlistStore::in_state_root(temp.path());
    let persisted = reloaded.all_watched();
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].last_opened_at, "2026-12-06T10:00:00Z");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(watchlist.file_path())
            .expect("watchlist metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    let (removed, remaining) = watchlist.remove("local", "env-1", "thr-1");
    assert!(removed);
    assert!(remaining.is_empty());
}

#[test]
fn loopback_proxy_retains_port_while_leased_and_enforces_ownership_guard() {
    let server = MockT3Server::start(Some(2), "env-proxy");
    let guard_ok = Arc::new(AtomicBool::new(true));
    let guard_flag = Arc::clone(&guard_ok);

    let listener = T3LocalForwardListener::start(
        T3ProxyUpstream::LoopbackIpv4(server.port),
        Some(Arc::new(move || guard_flag.load(Ordering::Acquire))),
    )
    .expect("start listener");

    let port = listener.local_port();
    let lease = listener.retain_view_lease().expect("acquire view lease");
    assert!(host::t3::client::probe_endpoint(
        listener.local_origin(),
        Duration::from_secs(2)
    ));

    // Flipping the ownership guard rejects traffic and detaches upstream, while
    // the held ViewLease keeps `127.0.0.1:<port>` bound so no other process can hijack it.
    guard_ok.store(false, Ordering::Release);
    assert!(!host::t3::client::probe_endpoint(
        listener.local_origin(),
        Duration::from_secs(1)
    ));
    assert!(!listener.is_upstream_active());
    assert!(listener.is_listener_bound());
    assert!(
        TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)).is_err(),
        "port must remain bound while a T3ViewLease is active"
    );

    // Releasing the last lease closes the listener cleanly.
    lease.release();
    assert!(!listener.is_listener_bound());
    let mut rebound = false;
    for _ in 0..40 {
        if TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)).is_ok() {
            rebound = true;
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    assert!(
        rebound,
        "port should be released after the final lease drops"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn viewer_reserves_the_original_port_and_cannot_join_a_detached_tunnel() {
    let proxy = T3LocalForwardListener::start(T3ProxyUpstream::LoopbackIpv4(1), None).unwrap();
    let lease = proxy.retain_view_lease().unwrap();
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, proxy.local_port()));
    let reservation = TcpListener::from(lease.reserve_viewer_port().unwrap());
    assert_eq!(reservation.local_addr().unwrap(), address);
    assert!(lease.is_attached());

    proxy.detach_upstream();
    assert!(!lease.is_attached());
    assert!(lease.reserve_viewer_port().is_err());
    drop(lease);
    drop(proxy);
    assert_eq!(
        TcpListener::bind(address).unwrap_err().kind(),
        std::io::ErrorKind::AddrInUse
    );
}

#[test]
fn endpoint_enforces_protocol_v2_before_pairing() {
    let server = MockT3Server::start(Some(1), "env-v1");
    let temp = tempfile::tempdir().expect("tempdir");
    let pair_calls = Arc::new(AtomicUsize::new(0));
    let pair_counter = Arc::clone(&pair_calls);
    let port = server.port;
    let origin = server.origin.clone();

    let config = T3EndpointConfig {
        cookie_store: Arc::new(T3SessionCookieStore::in_state_root(temp.path())),
        local_process_verifier: Arc::new(FakeLocalVerifier {
            identity: T3LocalProcessIdentity {
                pid: 4242,
                owner_id: 1000,
                start_time: 100,
            },
            allowed: Arc::new(AtomicBool::new(true)),
        }),
        local_runtime_probe: Arc::new(move || {
            T3RuntimeParseOutcome::Running(T3RuntimeState {
                version: 1,
                pid: 4242,
                host: Some("127.0.0.1".to_owned()),
                port,
                origin: origin.clone(),
                server_version: Some("1.0.0".to_owned()),
            })
        }),
        local_pair_runner: Arc::new(move |_, _| {
            pair_counter.fetch_add(1, Ordering::AcqRel);
            Ok(CommandOutput {
                status: 0,
                stdout: b"Token: pair-token-42\n".to_vec(),
                stderr: Vec::new(),
            })
        }),
        tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
        now: Arc::new(SystemTime::now),
        unavailable_probe_cooldown: Duration::from_mins(5),
    };

    let endpoint = T3HostEndpoint::new("local", config);
    let result = endpoint.discover_threads(&T3CommandHost::Local, true, &CancellationToken::new());
    assert!(
        matches!(result, T3DiscoveryResult::Failure(ref msg) if msg.contains("protocol version 1")),
        "expected protocol v1 rejection, got {result:?}"
    );
    assert_eq!(
        pair_calls.load(Ordering::Acquire),
        0,
        "Ghosthub must never run `t3 pair` against an unsupported protocol version"
    );
}

fn make_local_test_endpoint(
    server: &MockT3Server,
    cookie_store: &Arc<T3SessionCookieStore>,
    pair_calls: &Arc<AtomicUsize>,
) -> Arc<T3HostEndpoint> {
    let port = server.port;
    let origin = server.origin.clone();
    let pair_counter = Arc::clone(pair_calls);
    Arc::new(T3HostEndpoint::new(
        "local",
        T3EndpointConfig {
            cookie_store: Arc::clone(cookie_store),
            local_process_verifier: Arc::new(FakeLocalVerifier {
                identity: T3LocalProcessIdentity {
                    pid: 7777,
                    owner_id: 1000,
                    start_time: 200,
                },
                allowed: Arc::new(AtomicBool::new(true)),
            }),
            local_runtime_probe: Arc::new(move || {
                T3RuntimeParseOutcome::Running(T3RuntimeState {
                    version: 1,
                    pid: 7777,
                    host: Some("127.0.0.1".to_owned()),
                    port,
                    origin: origin.clone(),
                    server_version: Some("2.0.0".to_owned()),
                })
            }),
            local_pair_runner: Arc::new(move |_, _| {
                pair_counter.fetch_add(1, Ordering::AcqRel);
                Ok(CommandOutput {
                    status: 0,
                    stdout: b"Token: pair-token-42\n".to_vec(),
                    stderr: Vec::new(),
                })
            }),
            tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
            now: Arc::new(SystemTime::now),
            unavailable_probe_cooldown: Duration::from_mins(5),
        },
    ))
}

#[test]
fn endpoint_cold_start_pairing_and_search_rpc() {
    let server = MockT3Server::start(Some(2), "env-live");
    let temp = tempfile::tempdir().expect("tempdir");
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));
    let pair_calls = Arc::new(AtomicUsize::new(0));
    let endpoint = make_local_test_endpoint(&server, &cookie_store, &pair_calls);

    let manager = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store),
        Arc::new({
            let endpoint = Arc::clone(&endpoint);
            move |_| Arc::clone(&endpoint)
        }),
    ));

    // Cold-start concurrent discovery must coalesce into ONE pairing call.
    let barrier = Arc::new(Barrier::new(4));
    let results: Vec<T3DiscoveryResult> = thread::scope(|scope| {
        (0..4)
            .map(|_| {
                let mgr = Arc::clone(&manager);
                let b = Arc::clone(&barrier);
                scope.spawn(move || {
                    b.wait();
                    mgr.discover_threads(
                        "local",
                        &T3CommandHost::Local,
                        false,
                        &CancellationToken::new(),
                    )
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect()
    });
    for result in results {
        let T3DiscoveryResult::Available {
            threads,
            environment_id,
            projects,
            ..
        } = result
        else {
            panic!("expected available discovery, got {result:?}");
        };
        assert_eq!(environment_id.as_deref(), Some("env-live"));
        assert_eq!(projects.len(), 1);
        let ids: Vec<&str> = threads.iter().map(|t| t.thread_id.as_str()).collect();
        assert_eq!(ids, vec!["thr-active", "thr-fork"]);
    }
    assert_eq!(
        pair_calls.load(Ordering::Acquire),
        1,
        "overlapping cold-start callers must pair only once"
    );

    // Warm prepare_endpoint_load takes fast path without re-pairing.
    let prepared = manager
        .prepare_endpoint_load(
            "local",
            &T3CommandHost::Local,
            false,
            false,
            &CancellationToken::new(),
        )
        .expect("prepare fast path");
    assert!(prepared.used_fast_path);
    assert_eq!(prepared.environment_id, "env-live");
    drop(prepared);

    // Parallel searchThreads fans out and surfaces failed unconfigured host names cleanly.
    let search = manager.search_threads(
        "loopback",
        &[
            T3SearchTarget {
                host_id: "local".to_owned(),
                host_key: "local".to_owned(),
                host_name: "Local".to_owned(),
            },
            T3SearchTarget {
                host_id: "ssh:offline".to_owned(),
                host_key: "ssh:offline".to_owned(),
                host_name: "Offline Box".to_owned(),
            },
        ],
        15,
        &CancellationToken::new(),
    );
    assert_eq!(search.hits.len(), 1);
    assert_eq!(search.hits[0].thread_id, "thr-active");
    assert_eq!(
        search.hits[0].snippet.as_deref(),
        Some("matched loopback proxy message")
    );
    assert_eq!(search.failed_host_names, vec!["Offline Box"]);

    manager.shutdown_all();
}

#[test]
#[allow(clippy::too_many_lines)]
fn endpoint_settle_and_create_thread_rpcs() {
    let server = MockT3Server::start(Some(2), "env-live");
    let temp = tempfile::tempdir().expect("tempdir");
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));
    let pair_calls = Arc::new(AtomicUsize::new(0));
    let endpoint = make_local_test_endpoint(&server, &cookie_store, &pair_calls);

    let manager = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store),
        Arc::new({
            let endpoint = Arc::clone(&endpoint);
            move |_| Arc::clone(&endpoint)
        }),
    ));
    assert!(matches!(
        manager.discover_threads(
            "local",
            &T3CommandHost::Local,
            false,
            &CancellationToken::new()
        ),
        T3DiscoveryResult::Available { .. }
    ));

    // Settle rejects mismatched environment ID before touching server, then succeeds on exact match.
    assert_eq!(
        manager.settle_thread(
            "local",
            &T3CommandHost::Local,
            "thr-active",
            "wrong-env",
            &CancellationToken::new()
        ),
        Err(T3SettleError::EnvironmentMismatch)
    );
    manager
        .settle_thread(
            "local",
            &T3CommandHost::Local,
            "thr-active",
            "env-live",
            &CancellationToken::new(),
        )
        .expect("settle thread");
    assert_eq!(
        *server.state.settled_thread_ids.lock().unwrap(),
        vec!["thr-active"]
    );

    // Create thread on existing project uses project default modelSelection.
    let created = manager
        .create_thread(
            "local",
            &T3CommandHost::Local,
            Some("proj-1"),
            None,
            Some("Port T3"),
            &CancellationToken::new(),
        )
        .expect("create thread");
    assert_eq!(created.title, "Port T3");
    assert_eq!(created.project_name.as_deref(), Some("alpha-repo"));

    // Concurrent creates for the same unregistered custom folder register the
    // project only ONCE and fall back to `server.getConfig` for model/runtimeMode.
    let reg_barrier = Arc::new(Barrier::new(2));
    let reg_results: Vec<Result<_, T3CreateThreadError>> = thread::scope(|scope| {
        (0..2)
            .map(|idx| {
                let mgr = Arc::clone(&manager);
                let b = Arc::clone(&reg_barrier);
                scope.spawn(move || {
                    b.wait();
                    mgr.create_thread(
                        "local",
                        &T3CommandHost::Local,
                        None,
                        Some("/srv/work/new-folder"),
                        Some(&format!("Thread {idx}")),
                        &CancellationToken::new(),
                    )
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect()
    });
    assert!(reg_results.iter().all(Result::is_ok));
    assert_eq!(
        server.state.created_projects.lock().unwrap().len(),
        1,
        "concurrent custom-folder creates must register the project once"
    );

    let recorded_threads = server.state.created_threads.lock().unwrap();
    assert_eq!(recorded_threads.len(), 3);
    let proj_thread = recorded_threads
        .iter()
        .find(|payload| payload["projectId"] == "proj-1")
        .expect("recorded project thread.create");
    assert_eq!(proj_thread["modelSelection"]["instanceId"], "prov-a");
    assert_eq!(proj_thread["modelSelection"]["model"], "model-1");
    let custom_threads: Vec<&Value> = recorded_threads
        .iter()
        .filter(|payload| payload["projectId"] != "proj-1")
        .collect();
    assert_eq!(custom_threads.len(), 2);
    for custom in custom_threads {
        assert_eq!(custom["modelSelection"]["instanceId"], "cfg-prov");
        assert_eq!(custom["modelSelection"]["model"], "cfg-model");
        assert_eq!(custom["runtimeMode"], "auto");
    }
    drop(recorded_threads);

    manager.shutdown_all();
}

#[test]
fn endpoint_reuses_persisted_cookie_and_handles_transient_vs_revoked_sessions() {
    let server = MockT3Server::start(Some(2), "env-live");
    let temp = tempfile::tempdir().expect("tempdir");
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));
    let pair_calls = Arc::new(AtomicUsize::new(0));

    let initial = make_local_test_endpoint(&server, &cookie_store, &pair_calls);
    assert!(matches!(
        initial.discover_threads(&T3CommandHost::Local, true, &CancellationToken::new()),
        T3DiscoveryResult::Available { .. }
    ));
    assert_eq!(pair_calls.load(Ordering::Acquire), 1);

    // Fresh endpoint instance reuses the persisted 0600 cookie without running `t3 pair` again.
    let fresh_endpoint = make_local_test_endpoint(&server, &cookie_store, &pair_calls);
    let fresh_result =
        fresh_endpoint.discover_threads(&T3CommandHost::Local, true, &CancellationToken::new());
    assert!(matches!(fresh_result, T3DiscoveryResult::Available { .. }));
    assert_eq!(
        pair_calls.load(Ordering::Acquire),
        1,
        "relaunch must reuse persisted cookie instead of re-pairing"
    );

    // Transient HTTP 503 on session check must preserve persisted cookie.
    *server.state.session_status_override.lock().unwrap() = Some(503);
    let transient_endpoint = make_local_test_endpoint(&server, &cookie_store, &pair_calls);
    let transient =
        transient_endpoint.discover_threads(&T3CommandHost::Local, true, &CancellationToken::new());
    assert!(matches!(transient, T3DiscoveryResult::Failure(_)));
    assert!(
        cookie_store.stored_ownership("local").is_some(),
        "transient server failure must not purge saved session cookie"
    );
    *server.state.session_status_override.lock().unwrap() = None;

    // Case A: Recognized cookie receiving HTTP 200 `{"authenticated": false}`
    // must purge the revoked cookie and re-pair exactly once.
    server
        .state
        .session_authenticated
        .store(false, Ordering::Release);
    let revoked_endpoint = make_local_test_endpoint(&server, &cookie_store, &pair_calls);
    let revoked =
        revoked_endpoint.discover_threads(&T3CommandHost::Local, true, &CancellationToken::new());
    assert!(matches!(revoked, T3DiscoveryResult::Available { .. }));
    assert_eq!(pair_calls.load(Ordering::Acquire), 2);

    // Case B: Unrecognized/rotated cookie receiving HTTP 401 must also purge
    // and re-pair exactly once.
    *server.state.valid_cookie_value.lock().unwrap() = "sess-rotated".to_owned();
    let unauthorized_endpoint = make_local_test_endpoint(&server, &cookie_store, &pair_calls);
    let unauthorized = unauthorized_endpoint.discover_threads(
        &T3CommandHost::Local,
        true,
        &CancellationToken::new(),
    );
    assert!(matches!(unauthorized, T3DiscoveryResult::Available { .. }));
    assert_eq!(pair_calls.load(Ordering::Acquire), 3);

    initial.shutdown();
    fresh_endpoint.shutdown();
    transient_endpoint.shutdown();
    revoked_endpoint.shutdown();
    unauthorized_endpoint.shutdown();
}

#[test]
fn overlapping_initial_prepare_endpoint_load_reuses_route_epoch_without_cancelling() {
    let server = MockT3Server::start(Some(2), "env-live");
    let temp = tempfile::tempdir().expect("tempdir");
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));
    let pair_calls = Arc::new(AtomicUsize::new(0));
    let endpoint = make_local_test_endpoint(&server, &cookie_store, &pair_calls);

    let barrier = Arc::new(Barrier::new(4));
    let outcomes: Vec<_> = thread::scope(|scope| {
        (0..4)
            .map(|_| {
                let ep = Arc::clone(&endpoint);
                let b = Arc::clone(&barrier);
                scope.spawn(move || {
                    b.wait();
                    ep.prepare_endpoint_load(
                        &T3CommandHost::Local,
                        false,
                        false,
                        &CancellationToken::new(),
                    )
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect()
    });
    for outcome in outcomes {
        let prepared = outcome.expect("concurrent initial prepare must not cancel peer");
        assert_eq!(prepared.environment_id, "env-live");
    }
    assert_eq!(pair_calls.load(Ordering::Acquire), 1);
    endpoint.shutdown();
}

#[test]
fn loopback_proxy_propagates_half_close_for_close_delimited_tcp_and_unix_responses() {
    // TCP close-delimited response (HTTP/1.0-style: server writes body and closes).
    let tcp_backend =
        TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).expect("bind tcp");
    let tcp_port = tcp_backend.local_addr().expect("addr").port();
    let tcp_server = thread::spawn(move || {
        let (mut conn, _) = tcp_backend.accept().expect("accept tcp");
        let mut req = [0_u8; 64];
        let _ = conn.read(&mut req);
        conn.write_all(b"HTTP/1.0 200 OK\r\n\r\nclose-delimited-tcp")
            .expect("write tcp");
        // Closing `conn` without Content-Length relies on FIN propagation.
    });
    let tcp_proxy =
        T3LocalForwardListener::start(T3ProxyUpstream::LoopbackIpv4(tcp_port), None).expect("tcp");
    let mut client = TcpStream::connect(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        tcp_proxy.local_port(),
    ))
    .expect("connect tcp proxy");
    client
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");
    client.write_all(b"GET / HTTP/1.0\r\n\r\n").expect("req");
    let mut tcp_response = String::new();
    client
        .read_to_string(&mut tcp_response)
        .expect("read close-delimited tcp response without timeout");
    assert!(tcp_response.ends_with("close-delimited-tcp"));
    tcp_server.join().expect("tcp join");
    tcp_proxy.detach_upstream();

    #[cfg(unix)]
    {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("close.sock");
        let unix_backend = UnixListener::bind(&sock_path).expect("bind unix");
        let unix_server = thread::spawn(move || {
            let (mut conn, _) = unix_backend.accept().expect("accept unix");
            let mut req = [0_u8; 64];
            let _ = conn.read(&mut req);
            conn.write_all(b"HTTP/1.0 200 OK\r\n\r\nclose-delimited-unix")
                .expect("write unix");
        });
        let unix_proxy =
            T3LocalForwardListener::start(T3ProxyUpstream::UnixSocket(sock_path), None)
                .expect("unix");
        let mut client = TcpStream::connect(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            unix_proxy.local_port(),
        ))
        .expect("connect unix proxy");
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("timeout");
        client.write_all(b"GET / HTTP/1.0\r\n\r\n").expect("req");
        let mut unix_response = String::new();
        client
            .read_to_string(&mut unix_response)
            .expect("read close-delimited unix response without timeout");
        assert!(unix_response.ends_with("close-delimited-unix"));
        unix_server.join().expect("unix join");
        unix_proxy.detach_upstream();
    }
}

struct CountingSshRunner {
    calls: Arc<AtomicUsize>,
}

impl CommandRunner for CountingSshRunner {
    fn run(
        &self,
        _program: &std::ffi::OsStr,
        _args: &[std::ffi::OsString],
        _cancellation: &CancellationToken,
        _timeout: Duration,
    ) -> std::io::Result<CommandOutput> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        Ok(CommandOutput {
            status: 10,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    }
}

#[test]
fn ssh_unavailable_cooldown_suppresses_repeated_probes_until_forced_or_expired() {
    let temp = tempfile::tempdir().expect("tempdir");
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let clock = Arc::new(Mutex::new(UNIX_EPOCH + Duration::from_hours(500_000)));
    let clock_reader = Arc::clone(&clock);

    let endpoint = T3HostEndpoint::new(
        "ssh:dev.example",
        T3EndpointConfig {
            cookie_store: Arc::new(T3SessionCookieStore::in_state_root(temp.path())),
            local_process_verifier: Arc::new(FakeLocalVerifier {
                identity: T3LocalProcessIdentity {
                    pid: 1,
                    owner_id: 1,
                    start_time: 1,
                },
                allowed: Arc::new(AtomicBool::new(false)),
            }),
            local_runtime_probe: Arc::new(|| T3RuntimeParseOutcome::Unavailable),
            local_pair_runner: Arc::new(|_, _| Err("unused".to_owned())),
            tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
            now: Arc::new(move || *clock_reader.lock().unwrap()),
            unavailable_probe_cooldown: Duration::from_mins(5),
        },
    );

    let ssh_bin = temp.path().join("fake-ssh");
    fs::write(&ssh_bin, b"").expect("create fake ssh path");
    let ssh_host = T3CommandHost::Ssh(T3SshHostContext {
        target: SshTarget::new("dev.example", None, None).unwrap(),
        ssh_executable: SshExecutable::from_absolute(&ssh_bin).unwrap(),
        lease: SshLease::test_live_fixture("route-1", 1),
        runner: Arc::new(CountingSshRunner {
            calls: Arc::clone(&probe_calls),
        }),
    });

    assert_eq!(
        endpoint.discover_threads(&ssh_host, false, &CancellationToken::new()),
        T3DiscoveryResult::Unavailable
    );
    assert_eq!(probe_calls.load(Ordering::Acquire), 1);

    // Within 5-minute cooldown, non-forced polls skip spawning ssh.
    *clock.lock().unwrap() += Duration::from_mins(2);
    assert_eq!(
        endpoint.discover_threads(&ssh_host, false, &CancellationToken::new()),
        T3DiscoveryResult::Unavailable
    );
    assert_eq!(probe_calls.load(Ordering::Acquire), 1);

    // Manual refresh (`force_probe = true`) bypasses cooldown.
    assert_eq!(
        endpoint.discover_threads(&ssh_host, true, &CancellationToken::new()),
        T3DiscoveryResult::Unavailable
    );
    assert_eq!(probe_calls.load(Ordering::Acquire), 2);

    // After 5-minute cooldown expires, periodic poll probes again.
    *clock.lock().unwrap() += Duration::from_mins(6);
    assert_eq!(
        endpoint.discover_threads(&ssh_host, false, &CancellationToken::new()),
        T3DiscoveryResult::Unavailable
    );
    assert_eq!(probe_calls.load(Ordering::Acquire), 3);
}

struct StubTunnel {
    origin: Url,
}

impl T3Tunnel for StubTunnel {
    fn local_port(&self) -> u16 {
        self.origin.port().unwrap_or(0)
    }
    fn remote_host(&self) -> T3LoopbackHost {
        T3LoopbackHost::Ipv4
    }
    fn remote_port(&self) -> u16 {
        4100
    }
    fn route_identity(&self) -> &'static str {
        "route-1"
    }
    fn destination_key(&self) -> &'static str {
        "ssh:@dev.example:"
    }
    fn local_origin(&self) -> &Url {
        &self.origin
    }
    fn is_control_socket_alive(&self) -> bool {
        true
    }
    fn retain_view_lease(&self) -> T3TunnelViewLeaseResult {
        T3TunnelViewLeaseResult::NotApplicable
    }
    fn is_reachable(&self) -> bool {
        true
    }
    fn stop(&self) {}
}

#[test]
fn prepare_endpoint_load_reports_server_unavailable_when_local_runtime_missing() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _stub = StubTunnel {
        origin: Url::parse("http://127.0.0.1:4100").unwrap(),
    };
    let endpoint = T3HostEndpoint::new(
        "local",
        T3EndpointConfig {
            cookie_store: Arc::new(T3SessionCookieStore::in_state_root(temp.path())),
            local_process_verifier: Arc::new(FakeLocalVerifier {
                identity: T3LocalProcessIdentity {
                    pid: 1,
                    owner_id: 1,
                    start_time: 1,
                },
                allowed: Arc::new(AtomicBool::new(false)),
            }),
            local_runtime_probe: Arc::new(|| T3RuntimeParseOutcome::Unavailable),
            local_pair_runner: Arc::new(|_, _| Err("unused".to_owned())),
            tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
            now: Arc::new(SystemTime::now),
            unavailable_probe_cooldown: Duration::from_mins(5),
        },
    );
    assert_eq!(
        endpoint
            .prepare_endpoint_load(
                &T3CommandHost::Local,
                false,
                false,
                &CancellationToken::new()
            )
            .unwrap_err(),
        T3EndpointError::ServerUnavailable
    );
}

#[test]
fn retire_host_cancels_in_flight_discovery_without_recreating_endpoint_or_restoring_cookie() {
    let server = MockT3Server::start(Some(2), "env-live");
    let temp = tempfile::tempdir().expect("tempdir");
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));
    let saved = T3SessionCookie::parse_set_cookie_headers(
        ["t3_session=sess-initial; Path=/; HttpOnly"],
        "127.0.0.1",
        SystemTime::now(),
    )
    .expect("parse cookie");
    cookie_store.save_cookie(saved, "local", "local", "env-live");
    assert!(cookie_store.stored_ownership("local").is_some());

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_rx = Arc::new(Mutex::new(release_rx));
    let pair_calls = Arc::new(AtomicUsize::new(0));
    let endpoint_creations = Arc::new(AtomicUsize::new(0));

    let port = server.port;
    let origin = server.origin.clone();
    let factory_store = Arc::clone(&cookie_store);
    let factory_pairs = Arc::clone(&pair_calls);
    let factory_creations = Arc::clone(&endpoint_creations);
    let manager = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store),
        Arc::new(move |host_key| {
            factory_creations.fetch_add(1, Ordering::AcqRel);
            let entered_tx = Arc::clone(&entered_tx);
            let release_rx = Arc::clone(&release_rx);
            let origin = origin.clone();
            let pair_counter = Arc::clone(&factory_pairs);
            Arc::new(T3HostEndpoint::new(
                host_key,
                T3EndpointConfig {
                    cookie_store: Arc::clone(&factory_store),
                    local_process_verifier: Arc::new(FakeLocalVerifier {
                        identity: T3LocalProcessIdentity {
                            pid: 7777,
                            owner_id: 1000,
                            start_time: 200,
                        },
                        allowed: Arc::new(AtomicBool::new(true)),
                    }),
                    local_runtime_probe: Arc::new(move || {
                        if let Some(tx) = entered_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let _ = release_rx.lock().unwrap().recv();
                        T3RuntimeParseOutcome::Running(T3RuntimeState {
                            version: 1,
                            pid: 7777,
                            host: Some("127.0.0.1".to_owned()),
                            port,
                            origin: origin.clone(),
                            server_version: Some("2.0.0".to_owned()),
                        })
                    }),
                    local_pair_runner: Arc::new(move |_, _| {
                        pair_counter.fetch_add(1, Ordering::AcqRel);
                        Ok(CommandOutput {
                            status: 0,
                            stdout: b"Token: pair-token-42\n".to_vec(),
                            stderr: Vec::new(),
                        })
                    }),
                    tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
                    now: Arc::new(SystemTime::now),
                    unavailable_probe_cooldown: Duration::from_mins(5),
                },
            ))
        }),
    ));

    let mgr_for_thread = Arc::clone(&manager);
    let handle = thread::spawn(move || {
        mgr_for_thread.discover_threads(
            "local",
            &T3CommandHost::Local,
            true,
            &CancellationToken::new(),
        )
    });

    entered_rx.recv().expect("probe entered");
    manager.retire_host("local", true);
    assert!(
        cookie_store.stored_ownership("local").is_none(),
        "retire_host must remove persisted cookie"
    );
    release_tx.send(()).expect("release probe");

    let outcome = handle.join().expect("join discovery");
    assert_eq!(outcome, T3DiscoveryResult::Failure("Cancelled.".to_owned()));
    assert_eq!(pair_calls.load(Ordering::Acquire), 0);
    assert_eq!(
        endpoint_creations.load(Ordering::Acquire),
        1,
        "retired discovery must abort rather than loop and recreate an endpoint"
    );
    assert!(
        cookie_store.stored_ownership("local").is_none(),
        "aborted retired discovery must not restore deleted cookie"
    );
}

#[test]
fn websocket_rpc_aborts_during_stalled_handshake_and_preserves_post_send_completion() {
    use host::t3::client::{WsRpcError, send_websocket_rpc};

    // Part 1: cancelling while the TCP handshake stalls aborts promptly without dispatching a frame.
    let stalled_listener =
        TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).expect("bind");
    let stalled_port = stalled_listener.local_addr().expect("addr").port();
    let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let stalled_server = thread::spawn(move || {
        let (_conn, _) = stalled_listener.accept().expect("accept");
        let _ = accepted_tx.send(());
        let _ = done_rx.recv();
    });

    let origin = Url::parse(&format!("http://127.0.0.1:{stalled_port}")).expect("origin");
    let cookie = T3SessionCookie::parse_set_cookie_headers(
        ["t3_session=sess-live; Path=/; HttpOnly"],
        "127.0.0.1",
        SystemTime::now(),
    )
    .expect("parse cookie");
    let cancel = CancellationToken::new();
    let cancel_for_rpc = cancel.clone();
    let (res_tx, res_rx) = std::sync::mpsc::channel();
    let rpc_handle = thread::spawn(move || {
        // Use an hour-long RPC timeout so a broken cancellation path can never
        // pass by waiting for the socket timeout to expire.
        let result = send_websocket_rpc(
            &origin,
            &cookie,
            r#"{"id":"req-1","tag":"orchestration.dispatchCommand"}"#,
            Duration::from_hours(1),
            &cancel_for_rpc,
            |_| Some(()),
        );
        let _ = res_tx.send(result);
    });

    accepted_rx.recv().expect("server accepted tcp connection");
    cancel.cancel();
    let stalled_result = res_rx.recv_timeout(Duration::from_secs(3)).expect(
        "stalled handshake must abort promptly on cancellation instead of waiting for RPC timeout",
    );
    rpc_handle.join().expect("join stalled rpc");
    assert_eq!(stalled_result, Err(WsRpcError::Cancelled));
    let _ = done_tx.send(());
    stalled_server.join().expect("join stalled server");

    // Part 2: once the RPC frame has been dispatched, cancelling while waiting for the reply
    // preserves the server's completion response instead of falsely reporting Cancelled.
    let completion_listener =
        TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).expect("bind");
    let completion_port = completion_listener.local_addr().expect("addr").port();
    let (received_tx, received_rx) = std::sync::mpsc::channel();
    let (cancel_done_tx, cancel_done_rx) = std::sync::mpsc::channel::<()>();
    let completion_server = thread::spawn(move || {
        let (stream, _) = completion_listener.accept().expect("accept");
        let mut ws = tungstenite::accept(stream).expect("ws accept");
        let frame = ws.read().expect("read dispatched frame");
        assert!(matches!(frame, tungstenite::Message::Text(_)));
        let _ = received_tx.send(());
        let _ = cancel_done_rx.recv();
        ws.send(tungstenite::Message::Text(
            r#"{"_tag":"Exit","requestId":"req-2","exit":{"_tag":"Success","value":{}}}"#.into(),
        ))
        .expect("send completion reply");
    });

    let origin = Url::parse(&format!("http://127.0.0.1:{completion_port}")).expect("origin");
    let cookie = T3SessionCookie::parse_set_cookie_headers(
        ["t3_session=sess-live; Path=/; HttpOnly"],
        "127.0.0.1",
        SystemTime::now(),
    )
    .expect("parse cookie");
    let cancel = CancellationToken::new();
    let cancel_for_rpc = cancel.clone();
    let rpc_handle = thread::spawn(move || {
        send_websocket_rpc(
            &origin,
            &cookie,
            r#"{"id":"req-2","tag":"orchestration.dispatchCommand"}"#,
            Duration::from_secs(5),
            &cancel_for_rpc,
            |bytes| {
                let value: Value = serde_json::from_slice(bytes).ok()?;
                (value["requestId"] == "req-2").then_some("completed")
            },
        )
    });

    received_rx.recv().expect("server received dispatched rpc");
    cancel.cancel();
    cancel_done_tx.send(()).expect("allow server reply");
    let completed = rpc_handle.join().expect("join completion rpc");
    assert_eq!(completed, Ok("completed"));
    completion_server.join().expect("join completion server");
}

#[test]
#[allow(clippy::too_many_lines)]
fn loopback_proxy_keeps_port_bound_under_connection_cap_saturation_and_recovers() {
    use std::sync::Condvar;

    let upstream =
        TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).expect("bind");
    let upstream_port = upstream.local_addr().expect("addr").port();
    let accepted_count = Arc::new(AtomicUsize::new(0));
    let (accepted_tx, accepted_rx) = std::sync::mpsc::channel::<usize>();
    let release_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let stop_upstream = Arc::new(AtomicBool::new(false));

    let up_count = Arc::clone(&accepted_count);
    let up_gate = Arc::clone(&release_gate);
    let up_stop = Arc::clone(&stop_upstream);
    let upstream_handle = thread::spawn(move || {
        let mut workers = Vec::new();
        while !up_stop.load(Ordering::Acquire) {
            let Ok((mut conn, _)) = upstream.accept() else {
                break;
            };
            if up_stop.load(Ordering::Acquire) {
                break;
            }
            let seq = up_count.fetch_add(1, Ordering::AcqRel) + 1;
            let _ = accepted_tx.send(seq);
            let gate = Arc::clone(&up_gate);
            workers.push(thread::spawn(move || {
                let (lock, cvar) = &*gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cvar.wait(released).unwrap();
                }
                drop(released);
                let _ = conn.write_all(b"ok");
            }));
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let listener =
        T3LocalForwardListener::start(T3ProxyUpstream::LoopbackIpv4(upstream_port), None)
            .expect("start listener");
    let port = listener.local_port();
    let lease = listener.retain_view_lease().expect("acquire view lease");
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);

    // Establish 128 confirmed upstream-connected sessions through the proxy.
    let mut held: Vec<TcpStream> = Vec::with_capacity(128);
    for _ in 0..128 {
        held.push(TcpStream::connect(addr).expect("connect within cap"));
    }
    for _ in 0..128 {
        accepted_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("upstream must accept all 128 in-cap connections");
    }
    assert_eq!(accepted_count.load(Ordering::Acquire), 128);

    // The 129th connection must be closed by the proxy without ever reaching upstream.
    let mut overflow = TcpStream::connect(addr).expect("connect 129th");
    overflow
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");
    let _ = overflow.write_all(b"x");
    let mut buf = [0_u8; 8];
    match overflow.read(&mut buf) {
        Ok(0) => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
            ) => {}
        other => panic!("expected 129th connection to close at cap, got {other:?}"),
    }
    assert_eq!(
        accepted_count.load(Ordering::Acquire),
        128,
        "overflow connection must not reach upstream while 128 slots are occupied"
    );

    // Listener must stay bound and un-hijackable while leased.
    assert!(listener.is_listener_bound());
    assert!(
        TcpListener::bind(addr).is_err(),
        "port must stay bound while leased even at connection cap"
    );

    // Release the 128 held connections and verify a fresh 129th connection reaches upstream.
    {
        let (lock, cvar) = &*release_gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    drop(held);

    let mut recovered = false;
    for _ in 0..40 {
        let mut probe = TcpStream::connect(addr).expect("connect recovery probe");
        probe
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("probe timeout");
        let mut reply = [0_u8; 2];
        if probe.read_exact(&mut reply).is_ok() && &reply == b"ok" {
            recovered = true;
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    assert!(
        recovered,
        "proxy must keep accepting and relay normally once slots free up"
    );
    assert!(accepted_count.load(Ordering::Acquire) >= 129);

    listener.detach_upstream();
    lease.release();
    stop_upstream.store(true, Ordering::Release);
    let _ = TcpStream::connect(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        upstream_port,
    ));
    upstream_handle.join().expect("join upstream");
}

#[test]
fn prepare_endpoint_load_aborts_and_shuts_down_when_retired_mid_flight() {
    let server = MockT3Server::start(Some(2), "env-live");
    let temp = tempfile::tempdir().expect("tempdir");
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_rx = Arc::new(Mutex::new(release_rx));
    let port = server.port;
    let origin = server.origin.clone();
    let factory_store = Arc::clone(&cookie_store);

    let manager = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store),
        Arc::new(move |host_key| {
            let entered_tx = Arc::clone(&entered_tx);
            let release_rx = Arc::clone(&release_rx);
            let origin = origin.clone();
            Arc::new(T3HostEndpoint::new(
                host_key,
                T3EndpointConfig {
                    cookie_store: Arc::clone(&factory_store),
                    local_process_verifier: Arc::new(FakeLocalVerifier {
                        identity: T3LocalProcessIdentity {
                            pid: 7777,
                            owner_id: 1000,
                            start_time: 200,
                        },
                        allowed: Arc::new(AtomicBool::new(true)),
                    }),
                    local_runtime_probe: Arc::new(move || {
                        if let Some(tx) = entered_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let _ = release_rx.lock().unwrap().recv();
                        T3RuntimeParseOutcome::Running(T3RuntimeState {
                            version: 1,
                            pid: 7777,
                            host: Some("127.0.0.1".to_owned()),
                            port,
                            origin: origin.clone(),
                            server_version: Some("2.0.0".to_owned()),
                        })
                    }),
                    local_pair_runner: Arc::new(|_, _| {
                        Ok(CommandOutput {
                            status: 0,
                            stdout: b"Token: pair-token-42\n".to_vec(),
                            stderr: Vec::new(),
                        })
                    }),
                    tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
                    now: Arc::new(SystemTime::now),
                    unavailable_probe_cooldown: Duration::from_mins(5),
                },
            ))
        }),
    ));

    let mgr_for_thread = Arc::clone(&manager);
    let handle = thread::spawn(move || {
        mgr_for_thread.prepare_endpoint_load(
            "local",
            &T3CommandHost::Local,
            false,
            false,
            &CancellationToken::new(),
        )
    });

    entered_rx.recv().expect("prepare entered probe");
    manager.retire_host("local", true);
    release_tx.send(()).expect("release probe");

    let result = handle.join().expect("join prepare");
    assert_eq!(result.unwrap_err(), T3EndpointError::Cancelled);
    assert!(cookie_store.stored_ownership("local").is_none());
}

#[test]
fn workspace_path_normalization_preserves_posix_backslashes_and_windows_roots() {
    use host::t3::normalize_workspace_path;

    // POSIX hosts preserve literal trailing backslashes while stripping trailing slashes.
    assert_eq!(
        normalize_workspace_path("/srv/work/demo\\", false),
        "/srv/work/demo\\"
    );
    assert_eq!(
        normalize_workspace_path("/srv/work/demo/", false),
        "/srv/work/demo"
    );
    assert_ne!(
        normalize_workspace_path("/srv/work/demo\\", false),
        normalize_workspace_path("/srv/work/demo", false)
    );
    assert_eq!(normalize_workspace_path("///", false), "/");

    // Native Windows normalizes both separators and preserves drive/root semantics.
    assert_eq!(
        normalize_workspace_path("C:\\work\\demo\\", true),
        "C:\\work\\demo"
    );
    assert_eq!(
        normalize_workspace_path("C:/work/demo/", true),
        "C:\\work\\demo"
    );
    assert_eq!(normalize_workspace_path("C:\\", true), "C:\\");
    assert_eq!(normalize_workspace_path("C:/", true), "C:\\");
    assert_eq!(normalize_workspace_path("C:", true), "C:");
    assert_eq!(normalize_workspace_path("/", true), "\\");
}

#[test]
fn stale_lifecycle_version_rejects_discovery_and_prepare_without_creating_endpoint_or_cookie() {
    let server = MockT3Server::start(Some(2), "env-live");
    let temp = tempfile::tempdir().expect("tempdir");
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));
    let pair_calls = Arc::new(AtomicUsize::new(0));
    let endpoint_creations = Arc::new(AtomicUsize::new(0));

    let port = server.port;
    let origin = server.origin.clone();
    let factory_store = Arc::clone(&cookie_store);
    let factory_pairs = Arc::clone(&pair_calls);
    let factory_creations = Arc::clone(&endpoint_creations);
    let manager = T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store),
        Arc::new(move |host_key| {
            factory_creations.fetch_add(1, Ordering::AcqRel);
            let origin = origin.clone();
            let pair_counter = Arc::clone(&factory_pairs);
            Arc::new(T3HostEndpoint::new(
                host_key,
                T3EndpointConfig {
                    cookie_store: Arc::clone(&factory_store),
                    local_process_verifier: Arc::new(FakeLocalVerifier {
                        identity: T3LocalProcessIdentity {
                            pid: 7777,
                            owner_id: 1000,
                            start_time: 200,
                        },
                        allowed: Arc::new(AtomicBool::new(true)),
                    }),
                    local_runtime_probe: Arc::new(move || {
                        T3RuntimeParseOutcome::Running(T3RuntimeState {
                            version: 1,
                            pid: 7777,
                            host: Some("127.0.0.1".to_owned()),
                            port,
                            origin: origin.clone(),
                            server_version: Some("2.0.0".to_owned()),
                        })
                    }),
                    local_pair_runner: Arc::new(move |_, _| {
                        pair_counter.fetch_add(1, Ordering::AcqRel);
                        Ok(CommandOutput {
                            status: 0,
                            stdout: b"Token: pair-token-42\n".to_vec(),
                            stderr: Vec::new(),
                        })
                    }),
                    tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
                    now: Arc::new(SystemTime::now),
                    unavailable_probe_cooldown: Duration::from_mins(5),
                },
            ))
        }),
    );

    let stale_lifecycle = manager.host_lifecycle_version("local");
    manager.begin_retire_host("local").finish(true);

    // Stale lifecycle requests must abort before creating any endpoint or cookie.
    assert_eq!(
        manager.discover_threads_in_lifecycle(
            "local",
            &T3CommandHost::Local,
            true,
            Some(stale_lifecycle),
            &CancellationToken::new(),
        ),
        T3DiscoveryResult::Failure("Cancelled.".to_owned())
    );
    assert_eq!(
        manager
            .prepare_endpoint_load_in_lifecycle(
                "local",
                &T3CommandHost::Local,
                false,
                false,
                Some(stale_lifecycle),
                &CancellationToken::new(),
            )
            .unwrap_err(),
        T3EndpointError::Cancelled
    );
    assert_eq!(endpoint_creations.load(Ordering::Acquire), 0);
    assert_eq!(pair_calls.load(Ordering::Acquire), 0);
    assert!(cookie_store.stored_ownership("local").is_none());

    // A request from the new lifecycle proceeds normally.
    let new_lifecycle = manager.host_lifecycle_version("local");
    assert_ne!(new_lifecycle, stale_lifecycle);
    assert!(matches!(
        manager.discover_threads_in_lifecycle(
            "local",
            &T3CommandHost::Local,
            true,
            Some(new_lifecycle),
            &CancellationToken::new(),
        ),
        T3DiscoveryResult::Available { .. }
    ));
    assert_eq!(endpoint_creations.load(Ordering::Acquire), 1);
    assert_eq!(pair_calls.load(Ordering::Acquire), 1);
    manager.shutdown_all();
}

struct TrackingTunnel {
    origin: Url,
    stopped: Arc<AtomicBool>,
}

impl T3Tunnel for TrackingTunnel {
    fn local_port(&self) -> u16 {
        self.origin.port().unwrap_or(0)
    }
    fn remote_host(&self) -> T3LoopbackHost {
        T3LoopbackHost::Ipv4
    }
    fn remote_port(&self) -> u16 {
        4100
    }
    fn route_identity(&self) -> &'static str {
        "route-1"
    }
    fn destination_key(&self) -> &'static str {
        "ssh:@dev.example:"
    }
    fn local_origin(&self) -> &Url {
        &self.origin
    }
    fn is_control_socket_alive(&self) -> bool {
        !self.stopped.load(Ordering::Acquire)
    }
    fn retain_view_lease(&self) -> T3TunnelViewLeaseResult {
        T3TunnelViewLeaseResult::NotApplicable
    }
    fn is_reachable(&self) -> bool {
        !self.stopped.load(Ordering::Acquire)
    }
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }
}

struct RunningRemoteRuntimeRunner;

impl CommandRunner for RunningRemoteRuntimeRunner {
    fn run(
        &self,
        _program: &std::ffi::OsStr,
        _args: &[std::ffi::OsString],
        _cancellation: &CancellationToken,
        _timeout: Duration,
    ) -> std::io::Result<CommandOutput> {
        let payload = format!(
            "{}\n{{\"version\":1,\"pid\":4242,\"host\":\"127.0.0.1\",\"port\":4100,\"origin\":\"http://127.0.0.1:4100\",\"serverVersion\":\"2.0.0\"}}\n{}\n",
            host::t3::RUNTIME_BEGIN_MARKER,
            host::t3::RUNTIME_END_MARKER
        );
        Ok(CommandOutput {
            status: 0,
            stdout: payload.into_bytes(),
            stderr: Vec::new(),
        })
    }
}

#[test]
fn release_tunnel_invalidates_in_flight_tunnel_open_and_stops_late_tunnel() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_rx = Arc::new(Mutex::new(release_rx));
    let late_tunnel_stopped = Arc::new(AtomicBool::new(false));
    let stopped_flag = Arc::clone(&late_tunnel_stopped);

    let endpoint = Arc::new(T3HostEndpoint::new(
        "ssh:dev.example",
        T3EndpointConfig {
            cookie_store: Arc::new(T3SessionCookieStore::in_state_root(temp.path())),
            local_process_verifier: Arc::new(FakeLocalVerifier {
                identity: T3LocalProcessIdentity {
                    pid: 1,
                    owner_id: 1,
                    start_time: 1,
                },
                allowed: Arc::new(AtomicBool::new(false)),
            }),
            local_runtime_probe: Arc::new(|| T3RuntimeParseOutcome::Unavailable),
            local_pair_runner: Arc::new(|_, _| Err("unused".to_owned())),
            tunnel_opener: Arc::new(move |_, _, _, _, _| {
                if let Some(tx) = entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let _ = release_rx.lock().unwrap().recv();
                Ok(Arc::new(TrackingTunnel {
                    origin: Url::parse("http://127.0.0.1:4100").unwrap(),
                    stopped: Arc::clone(&stopped_flag),
                }))
            }),
            now: Arc::new(SystemTime::now),
            unavailable_probe_cooldown: Duration::from_mins(5),
        },
    ));

    let ssh_bin = temp.path().join("fake-ssh");
    fs::write(&ssh_bin, b"").expect("create fake ssh path");
    let ssh_host = T3CommandHost::Ssh(T3SshHostContext {
        target: SshTarget::new("dev.example", None, None).unwrap(),
        ssh_executable: SshExecutable::from_absolute(&ssh_bin).unwrap(),
        lease: SshLease::test_live_fixture("route-1", 1),
        runner: Arc::new(RunningRemoteRuntimeRunner),
    });

    let ep_for_thread = Arc::clone(&endpoint);
    let handle = thread::spawn(move || {
        ep_for_thread.discover_threads(&ssh_host, true, &CancellationToken::new())
    });

    entered_rx.recv().expect("tunnel_opener entered");
    endpoint.release_tunnel();
    release_tx.send(()).expect("release tunnel_opener");

    let outcome = handle.join().expect("join discovery");
    assert_eq!(outcome, T3DiscoveryResult::Failure("Cancelled.".to_owned()));
    assert!(
        late_tunnel_stopped.load(Ordering::Acquire),
        "tunnel finishing after release_tunnel must be stopped immediately instead of installed"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn begin_disconnect_host_invalidates_stale_lifecycle_stops_tunnel_and_preserves_cookie() {
    let server = MockT3Server::start(Some(2), "env-live");
    let temp = tempfile::tempdir().expect("tempdir");
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));
    let pair_calls = Arc::new(AtomicUsize::new(0));
    let pause_next_probe = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_rx = Arc::new(Mutex::new(release_rx));

    let port = server.port;
    let origin = server.origin.clone();
    let factory_store = Arc::clone(&cookie_store);
    let factory_pairs = Arc::clone(&pair_calls);
    let factory_pause = Arc::clone(&pause_next_probe);
    let manager = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store),
        Arc::new(move |host_key| {
            let origin = origin.clone();
            let pair_counter = Arc::clone(&factory_pairs);
            let pause_flag = Arc::clone(&factory_pause);
            let entered_tx = Arc::clone(&entered_tx);
            let release_rx = Arc::clone(&release_rx);
            Arc::new(T3HostEndpoint::new(
                host_key,
                T3EndpointConfig {
                    cookie_store: Arc::clone(&factory_store),
                    local_process_verifier: Arc::new(FakeLocalVerifier {
                        identity: T3LocalProcessIdentity {
                            pid: 7777,
                            owner_id: 1000,
                            start_time: 200,
                        },
                        allowed: Arc::new(AtomicBool::new(true)),
                    }),
                    local_runtime_probe: Arc::new(move || {
                        if pause_flag.swap(false, Ordering::AcqRel) {
                            if let Some(tx) = entered_tx.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                            let _ = release_rx.lock().unwrap().recv();
                        }
                        T3RuntimeParseOutcome::Running(T3RuntimeState {
                            version: 1,
                            pid: 7777,
                            host: Some("127.0.0.1".to_owned()),
                            port,
                            origin: origin.clone(),
                            server_version: Some("2.0.0".to_owned()),
                        })
                    }),
                    local_pair_runner: Arc::new(move |_, _| {
                        pair_counter.fetch_add(1, Ordering::AcqRel);
                        Ok(CommandOutput {
                            status: 0,
                            stdout: b"Token: pair-token-42\n".to_vec(),
                            stderr: Vec::new(),
                        })
                    }),
                    tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
                    now: Arc::new(SystemTime::now),
                    unavailable_probe_cooldown: Duration::from_mins(5),
                },
            ))
        }),
    ));

    // Initial connection discovers threads and persists the session cookie.
    let initial_lifecycle = manager.host_lifecycle_version("local");
    assert!(matches!(
        manager.discover_threads_in_lifecycle(
            "local",
            &T3CommandHost::Local,
            true,
            Some(initial_lifecycle),
            &CancellationToken::new(),
        ),
        T3DiscoveryResult::Available { .. }
    ));
    assert_eq!(pair_calls.load(Ordering::Acquire), 1);
    assert!(cookie_store.stored_ownership("local").is_some());

    // Start an overlapping forced `prepare_endpoint_load_in_lifecycle`, disconnect
    // mid-flight, then verify stale prepare aborts without poisoning reconnect.
    pause_next_probe.store(true, Ordering::Release);
    let mgr_for_prepare = Arc::clone(&manager);
    let prepare_handle = thread::spawn(move || {
        mgr_for_prepare.prepare_endpoint_load_in_lifecycle(
            "local",
            &T3CommandHost::Local,
            true,
            false,
            Some(initial_lifecycle),
            &CancellationToken::new(),
        )
    });
    entered_rx.recv().expect("prepare entered probe");

    let released = manager.begin_disconnect_host("local");
    assert!(released.has_tunnel());
    released.finish();
    release_tx.send(()).expect("release stale prepare probe");

    assert_eq!(
        prepare_handle
            .join()
            .expect("join stale prepare")
            .unwrap_err(),
        T3EndpointError::Cancelled
    );
    assert_eq!(
        manager.discover_threads_in_lifecycle(
            "local",
            &T3CommandHost::Local,
            true,
            Some(initial_lifecycle),
            &CancellationToken::new(),
        ),
        T3DiscoveryResult::Failure("Cancelled.".to_owned())
    );
    assert!(
        cookie_store.stored_ownership("local").is_some(),
        "disconnecting a host must preserve saved credentials"
    );

    // Reconnecting in the new lifecycle through the same route succeeds (not Cancelled)
    // and reuses the preserved cookie without re-pairing.
    let next_lifecycle = manager.host_lifecycle_version("local");
    assert_ne!(next_lifecycle, initial_lifecycle);
    assert!(matches!(
        manager.discover_threads_in_lifecycle(
            "local",
            &T3CommandHost::Local,
            true,
            Some(next_lifecycle),
            &CancellationToken::new(),
        ),
        T3DiscoveryResult::Available { .. }
    ));
    assert!(
        manager
            .prepare_endpoint_load_in_lifecycle(
                "local",
                &T3CommandHost::Local,
                false,
                false,
                Some(next_lifecycle),
                &CancellationToken::new(),
            )
            .is_ok(),
        "reconnect after mid-prepare disconnect must succeed cleanly"
    );
    assert_eq!(
        pair_calls.load(Ordering::Acquire),
        1,
        "reconnect after disconnect must reuse preserved cookie without re-pairing"
    );
    manager.shutdown_all();
}

#[test]
#[allow(clippy::too_many_lines)]
fn sole_caller_cancellation_aborts_discovery_while_shared_flight_continues_for_remaining_caller() {
    let server = MockT3Server::start(Some(2), "env-live");
    let temp = tempfile::tempdir().expect("tempdir");

    // Part A: when the sole caller cancels mid-probe, discovery aborts before
    // pairing or writing any cookie.
    let cookie_store_a = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));
    let pair_calls_a = Arc::new(AtomicUsize::new(0));
    let (entered_a_tx, entered_a_rx) = std::sync::mpsc::channel();
    let (release_a_tx, release_a_rx) = std::sync::mpsc::channel::<()>();
    let entered_a_tx = Arc::new(Mutex::new(Some(entered_a_tx)));
    let release_a_rx = Arc::new(Mutex::new(release_a_rx));

    let port = server.port;
    let origin = server.origin.clone();
    let store_a = Arc::clone(&cookie_store_a);
    let pairs_a = Arc::clone(&pair_calls_a);
    let manager_a = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store_a),
        Arc::new(move |host_key| {
            let origin = origin.clone();
            let pairs = Arc::clone(&pairs_a);
            let entered = Arc::clone(&entered_a_tx);
            let release = Arc::clone(&release_a_rx);
            Arc::new(T3HostEndpoint::new(
                host_key,
                T3EndpointConfig {
                    cookie_store: Arc::clone(&store_a),
                    local_process_verifier: Arc::new(FakeLocalVerifier {
                        identity: T3LocalProcessIdentity {
                            pid: 7777,
                            owner_id: 1000,
                            start_time: 200,
                        },
                        allowed: Arc::new(AtomicBool::new(true)),
                    }),
                    local_runtime_probe: Arc::new(move || {
                        if let Some(tx) = entered.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let _ = release.lock().unwrap().recv();
                        T3RuntimeParseOutcome::Running(T3RuntimeState {
                            version: 1,
                            pid: 7777,
                            host: Some("127.0.0.1".to_owned()),
                            port,
                            origin: origin.clone(),
                            server_version: Some("2.0.0".to_owned()),
                        })
                    }),
                    local_pair_runner: Arc::new(move |_, _| {
                        pairs.fetch_add(1, Ordering::AcqRel);
                        Ok(CommandOutput {
                            status: 0,
                            stdout: b"Token: pair-token-42\n".to_vec(),
                            stderr: Vec::new(),
                        })
                    }),
                    tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
                    now: Arc::new(SystemTime::now),
                    unavailable_probe_cooldown: Duration::from_mins(5),
                },
            ))
        }),
    ));

    let solo_cancel = CancellationToken::new();
    let solo_cancel_bg = solo_cancel.clone();
    let mgr_a = Arc::clone(&manager_a);
    let solo_handle = thread::spawn(move || {
        mgr_a.discover_threads("local", &T3CommandHost::Local, false, &solo_cancel_bg)
    });
    entered_a_rx.recv().expect("solo probe entered");
    solo_cancel.cancel();
    release_a_tx.send(()).expect("release solo probe");
    assert_eq!(
        solo_handle.join().expect("join solo"),
        T3DiscoveryResult::Failure("Cancelled.".to_owned())
    );
    assert_eq!(
        pair_calls_a.load(Ordering::Acquire),
        0,
        "cancelling the sole discovery caller must abort before pairing"
    );
    assert!(cookie_store_a.stored_ownership("local").is_none());
    manager_a.shutdown_all();

    // Part B: when two callers share a flight and the initiator cancels, the
    // remaining caller still receives the completed discovery result.
    let temp_b = tempfile::tempdir().expect("tempdir");
    let cookie_store_b = Arc::new(T3SessionCookieStore::in_state_root(temp_b.path()));
    let probe_calls_b = Arc::new(AtomicUsize::new(0));
    let (entered_b_tx, entered_b_rx) = std::sync::mpsc::channel();
    let (release_b_tx, release_b_rx) = std::sync::mpsc::channel::<()>();
    let entered_b_tx = Arc::new(Mutex::new(Some(entered_b_tx)));
    let release_b_rx = Arc::new(Mutex::new(release_b_rx));

    let origin_b = server.origin.clone();
    let store_b = Arc::clone(&cookie_store_b);
    let probes_b = Arc::clone(&probe_calls_b);
    let manager_b = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store_b),
        Arc::new(move |host_key| {
            let origin = origin_b.clone();
            let probes = Arc::clone(&probes_b);
            let entered = Arc::clone(&entered_b_tx);
            let release = Arc::clone(&release_b_rx);
            Arc::new(T3HostEndpoint::new(
                host_key,
                T3EndpointConfig {
                    cookie_store: Arc::clone(&store_b),
                    local_process_verifier: Arc::new(FakeLocalVerifier {
                        identity: T3LocalProcessIdentity {
                            pid: 7777,
                            owner_id: 1000,
                            start_time: 200,
                        },
                        allowed: Arc::new(AtomicBool::new(true)),
                    }),
                    local_runtime_probe: Arc::new(move || {
                        probes.fetch_add(1, Ordering::AcqRel);
                        if let Some(tx) = entered.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let _ = release.lock().unwrap().recv();
                        T3RuntimeParseOutcome::Running(T3RuntimeState {
                            version: 1,
                            pid: 7777,
                            host: Some("127.0.0.1".to_owned()),
                            port,
                            origin: origin.clone(),
                            server_version: Some("2.0.0".to_owned()),
                        })
                    }),
                    local_pair_runner: Arc::new(|_, _| {
                        Ok(CommandOutput {
                            status: 0,
                            stdout: b"Token: pair-token-42\n".to_vec(),
                            stderr: Vec::new(),
                        })
                    }),
                    tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
                    now: Arc::new(SystemTime::now),
                    unavailable_probe_cooldown: Duration::from_mins(5),
                },
            ))
        }),
    ));

    let leader_cancel = CancellationToken::new();
    let leader_cancel_bg = leader_cancel.clone();
    let mgr_b1 = Arc::clone(&manager_b);
    let leader_handle = thread::spawn(move || {
        mgr_b1.discover_threads("local", &T3CommandHost::Local, true, &leader_cancel_bg)
    });
    entered_b_rx.recv().expect("shared probe entered");

    // Second caller joins the same forced flight (also verifying Finding #4 coalescing).
    let joiner_cancel = CancellationToken::new();
    let mgr_b2 = Arc::clone(&manager_b);
    let joiner_handle = thread::spawn(move || {
        mgr_b2.discover_threads("local", &T3CommandHost::Local, true, &joiner_cancel)
    });
    manager_b.wait_for_discovery_callers("local", 2);
    leader_cancel.cancel();
    release_b_tx.send(()).expect("release shared probe");

    assert_eq!(
        leader_handle.join().expect("join leader"),
        T3DiscoveryResult::Failure("Cancelled.".to_owned())
    );
    assert!(
        matches!(
            joiner_handle.join().expect("join joiner"),
            T3DiscoveryResult::Available { .. }
        ),
        "remaining shared caller must still receive live discovery result"
    );
    assert_eq!(
        probe_calls_b.load(Ordering::Acquire),
        1,
        "overlapping forced refreshes must coalesce into one discovery flight"
    );
    manager_b.shutdown_all();
}

struct RouteTrackingTunnel {
    origin: Url,
    route: String,
    dest: String,
    stopped: Arc<AtomicBool>,
}

impl T3Tunnel for RouteTrackingTunnel {
    fn local_port(&self) -> u16 {
        self.origin.port().unwrap_or(0)
    }
    fn remote_host(&self) -> T3LoopbackHost {
        T3LoopbackHost::Ipv4
    }
    fn remote_port(&self) -> u16 {
        self.origin.port().unwrap_or(0)
    }
    fn route_identity(&self) -> &str {
        &self.route
    }
    fn destination_key(&self) -> &str {
        &self.dest
    }
    fn local_origin(&self) -> &Url {
        &self.origin
    }
    fn is_control_socket_alive(&self) -> bool {
        !self.stopped.load(Ordering::Acquire)
    }
    fn retain_view_lease(&self) -> T3TunnelViewLeaseResult {
        T3TunnelViewLeaseResult::NotApplicable
    }
    fn is_reachable(&self) -> bool {
        !self.stopped.load(Ordering::Acquire)
    }
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }
}

struct PairAndProbeSshRunner {
    port: u16,
    origin: String,
}

impl CommandRunner for PairAndProbeSshRunner {
    fn run(
        &self,
        _program: &std::ffi::OsStr,
        args: &[std::ffi::OsString],
        _cancellation: &CancellationToken,
        _timeout: Duration,
    ) -> std::io::Result<CommandOutput> {
        let joined = args
            .iter()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        if joined.contains("pair") {
            Ok(CommandOutput {
                status: 0,
                stdout: b"Token: pair-token-42\n".to_vec(),
                stderr: Vec::new(),
            })
        } else {
            let payload = format!(
                "{}\n{{\"version\":1,\"pid\":4242,\"host\":\"127.0.0.1\",\"port\":{},\"origin\":\"{}\",\"serverVersion\":\"2.0.0\"}}\n{}\n",
                host::t3::RUNTIME_BEGIN_MARKER,
                self.port,
                self.origin,
                host::t3::RUNTIME_END_MARKER
            );
            Ok(CommandOutput {
                status: 0,
                stdout: payload.into_bytes(),
                stderr: Vec::new(),
            })
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn stale_settle_and_create_thread_reject_without_disrupting_active_route_or_cookie() {
    let server = MockT3Server::start(Some(2), "env-live");
    let temp = tempfile::tempdir().expect("tempdir");
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));
    let active_tunnel_stopped = Arc::new(AtomicBool::new(false));
    let stopped_flag = Arc::clone(&active_tunnel_stopped);
    let server_origin = Url::parse(&server.origin).expect("origin");

    let endpoint = T3HostEndpoint::new(
        "ssh:dev.example",
        T3EndpointConfig {
            cookie_store: Arc::clone(&cookie_store),
            local_process_verifier: Arc::new(FakeLocalVerifier {
                identity: T3LocalProcessIdentity {
                    pid: 1,
                    owner_id: 1,
                    start_time: 1,
                },
                allowed: Arc::new(AtomicBool::new(false)),
            }),
            local_runtime_probe: Arc::new(|| T3RuntimeParseOutcome::Unavailable),
            local_pair_runner: Arc::new(|_, _| Err("unused".to_owned())),
            tunnel_opener: Arc::new(move |ssh, _, _, expected_route, _| {
                Ok(Arc::new(RouteTrackingTunnel {
                    origin: server_origin.clone(),
                    route: expected_route.to_owned(),
                    dest: T3SshTunnelCommand::destination_key(&ssh.target),
                    stopped: Arc::clone(&stopped_flag),
                }))
            }),
            now: Arc::new(SystemTime::now),
            unavailable_probe_cooldown: Duration::from_mins(5),
        },
    );

    let ssh_bin = temp.path().join("fake-ssh");
    fs::write(&ssh_bin, b"").expect("create fake ssh path");
    let runner: Arc<dyn CommandRunner> = Arc::new(PairAndProbeSshRunner {
        port: server.port,
        origin: server.origin.clone(),
    });
    let new_route_host = T3CommandHost::Ssh(T3SshHostContext {
        target: SshTarget::new("dev.example", None, None).unwrap(),
        ssh_executable: SshExecutable::from_absolute(&ssh_bin).unwrap(),
        lease: SshLease::test_live_fixture("route-new", 2),
        runner: Arc::clone(&runner),
    });
    let stale_route_host = T3CommandHost::Ssh(T3SshHostContext {
        target: SshTarget::new("dev.example", None, None).unwrap(),
        ssh_executable: SshExecutable::from_absolute(&ssh_bin).unwrap(),
        lease: SshLease::test_live_fixture("route-old", 1),
        runner,
    });

    // Establish active connection on `route-new`.
    assert!(matches!(
        endpoint.discover_threads(&new_route_host, true, &CancellationToken::new()),
        T3DiscoveryResult::Available { .. }
    ));
    assert_eq!(
        cookie_store
            .stored_ownership("ssh:dev.example")
            .and_then(|o| o.route_identity),
        Some("route-new".to_owned())
    );

    // Stale `settle_thread` and `create_thread` targeting `route-old` must reject
    // WITHOUT stopping `route-new`'s tunnel or deleting `route-new`'s cookie.
    assert_eq!(
        endpoint.settle_thread(
            &stale_route_host,
            "thr-active",
            "env-live",
            &CancellationToken::new(),
        ),
        Err(T3SettleError::Disconnected)
    );
    assert_eq!(
        endpoint.create_thread(
            &stale_route_host,
            Some("proj-1"),
            None,
            Some("Stale"),
            &CancellationToken::new(),
        ),
        Err(T3CreateThreadError::HostRouteChanged)
    );
    assert!(
        !active_tunnel_stopped.load(Ordering::Acquire),
        "stale settle/create must never tear down the active route's tunnel"
    );
    assert_eq!(
        cookie_store
            .stored_ownership("ssh:dev.example")
            .and_then(|o| o.route_identity),
        Some("route-new".to_owned()),
        "stale settle/create must never delete the active route's cookie"
    );

    // Active `route-new` remains fully operational.
    endpoint
        .settle_thread(
            &new_route_host,
            "thr-active",
            "env-live",
            &CancellationToken::new(),
        )
        .expect("active route must remain usable after stale rejection");
    endpoint.shutdown();
}

#[test]
fn watchlist_snapshot_is_non_blocking_until_background_load_publishes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let writer = T3WatchlistStore::in_state_root(temp.path());
    let (changed, _) = writer.watch(WatchedT3Thread::new(
        "local",
        "env-1",
        "thr-1",
        "Persisted thread",
        Some("demo"),
        Some("main"),
        "2026-12-07T00:00:00Z",
    ));
    assert!(changed);

    // A fresh store's `snapshot()` must return the in-memory published snapshot
    // immediately without reading disk, then expose persisted entries once
    // `load_from_disk_if_needed()` hydrates it.
    let reader = T3WatchlistStore::in_state_root(temp.path());
    assert!(
        reader.snapshot().is_empty(),
        "snapshot() must not perform synchronous disk I/O before hydration"
    );
    let loaded = reader.load_from_disk_if_needed();
    assert_eq!(loaded.len(), 1);
    assert_eq!(reader.snapshot().len(), 1);
    assert_eq!(reader.snapshot()[0].thread_id, "thr-1");
}

#[test]
fn retry_after_sole_caller_cancels_starts_new_flight_while_old_worker_still_stalled() {
    let server = MockT3Server::start(Some(2), "env-retry");
    let port = Url::parse(&server.origin).unwrap().port().unwrap();
    let temp = tempfile::tempdir().expect("tempdir");
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(temp.path()));
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_first_tx, release_first_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_first_rx = Arc::new(Mutex::new(release_first_rx));

    let origin = server.origin.clone();
    let store = Arc::clone(&cookie_store);
    let probes = Arc::clone(&probe_calls);
    let manager = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store),
        Arc::new(move |host_key| {
            let origin = origin.clone();
            let probes = Arc::clone(&probes);
            let entered = Arc::clone(&entered_tx);
            let release = Arc::clone(&release_first_rx);
            Arc::new(T3HostEndpoint::new(
                host_key,
                T3EndpointConfig {
                    cookie_store: Arc::clone(&store),
                    local_process_verifier: Arc::new(FakeLocalVerifier {
                        identity: T3LocalProcessIdentity {
                            pid: 8888,
                            owner_id: 1000,
                            start_time: 300,
                        },
                        allowed: Arc::new(AtomicBool::new(true)),
                    }),
                    local_runtime_probe: Arc::new(move || {
                        let call = probes.fetch_add(1, Ordering::AcqRel) + 1;
                        if call == 1 {
                            if let Some(tx) = entered.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                            let _ = release.lock().unwrap().recv();
                        }
                        T3RuntimeParseOutcome::Running(T3RuntimeState {
                            version: 1,
                            pid: 8888,
                            host: Some("127.0.0.1".to_owned()),
                            port,
                            origin: origin.clone(),
                            server_version: Some("2.0.0".to_owned()),
                        })
                    }),
                    local_pair_runner: Arc::new(|_, _| {
                        Ok(CommandOutput {
                            status: 0,
                            stdout: b"Token: pair-token-42\n".to_vec(),
                            stderr: Vec::new(),
                        })
                    }),
                    tunnel_opener: Arc::new(|_, _, _, _, _| Err("unused".to_owned())),
                    now: Arc::new(SystemTime::now),
                    unavailable_probe_cooldown: Duration::from_mins(5),
                },
            ))
        }),
    ));

    let first_cancel = CancellationToken::new();
    let first_cancel_bg = first_cancel.clone();
    let mgr_bg = Arc::clone(&manager);
    let first_handle = thread::spawn(move || {
        mgr_bg.discover_threads_in_lifecycle_sequenced(
            "local",
            &T3CommandHost::Local,
            false,
            None,
            &first_cancel_bg,
        )
    });
    entered_rx.recv().expect("first probe entered");

    // Cancel the sole caller while its worker is still stalled inside the probe.
    first_cancel.cancel();

    // A retry (both forced and unforced) must not attach to the cancelled
    // flight; it must immediately launch a fresh flight with a higher sequence.
    let (retry_seq, retry_result) = manager.discover_threads_in_lifecycle_sequenced(
        "local",
        &T3CommandHost::Local,
        true,
        None,
        &CancellationToken::new(),
    );
    assert!(
        matches!(retry_result, T3DiscoveryResult::Available { .. }),
        "retry after sole-caller cancellation must succeed while old worker is stalled, got: {retry_result:?}"
    );
    assert_eq!(retry_seq, 2);
    assert_eq!(probe_calls.load(Ordering::Acquire), 2);

    // Unblock the stalled worker; it must finish as Cancelled without harming the endpoint.
    release_first_tx.send(()).expect("release stalled probe");
    let (first_seq, first_result) = first_handle.join().expect("join stalled worker");
    assert_eq!(first_seq, 0);
    assert_eq!(
        first_result,
        T3DiscoveryResult::Failure("Cancelled.".to_owned())
    );
    manager.shutdown_all();
}
