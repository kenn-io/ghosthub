use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use config::{ApplicationConfig, Roots, SidebarT3ThreadVisibility, TerminalAppearance};
use host::t3::{
    T3DiscoveryResult, T3EndpointConfig, T3HostEndpoint, T3HostEndpointManager,
    T3LocalProcessIdentity, T3LocalProcessVerifier, T3LoopbackAddressFamily, T3RuntimeParseOutcome,
    T3RuntimeState, T3SessionCookieStore, T3VerifiedLocalEndpoint, T3WatchlistStore,
};
use host::{CommandOutput, LocalConfig};
use serde_json::{Value, json};
use workspace::{LocalHostSpec, WatchedT3Thread, Workspace};

struct FakeVerifier(T3LocalProcessIdentity);

impl T3LocalProcessVerifier for FakeVerifier {
    fn verify_listening_process(
        &self,
        pid: u32,
        port: u16,
        allowed_families: &[T3LoopbackAddressFamily],
    ) -> Option<T3VerifiedLocalEndpoint> {
        if pid != self.0.pid || port == 0 {
            return None;
        }
        Some(T3VerifiedLocalEndpoint {
            identity: self.0,
            family: *allowed_families.first()?,
        })
    }
}

struct LoopbackT3Server {
    port: u16,
    origin: String,
    settled: Arc<Mutex<Vec<String>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LoopbackT3Server {
    fn start() -> Self {
        let listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        listener.set_nonblocking(true).expect("nonblocking");
        let origin = format!("http://127.0.0.1:{port}");
        let settled = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let s_settled = Arc::clone(&settled);
        let s_shutdown = Arc::clone(&shutdown);

        let handle = thread::spawn(move || {
            while !s_shutdown.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let settled = Arc::clone(&s_settled);
                        thread::spawn(move || serve_connection(stream, &settled));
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
            settled,
            shutdown,
            handle: Some(handle),
        }
    }
}

impl Drop for LoopbackT3Server {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve_connection(mut stream: TcpStream, settled: &Mutex<Vec<String>>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut peek = [0_u8; 512];
    let Ok(n) = stream.peek(&mut peek) else {
        return;
    };
    if String::from_utf8_lossy(&peek[..n]).starts_with("GET /ws") {
        serve_websocket(stream, settled);
        return;
    }

    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).is_err() {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0_u8; content_len];
    if content_len > 0 {
        let _ = reader.read_exact(&mut body);
    }

    let (status, extra, payload) = match (parts[0], parts[1]) {
        ("GET", "/.well-known/t3/environment") => (
            200,
            Vec::new(),
            json!({"environmentId": "env-ws", "orchestrationProtocolVersion": 2}).to_string(),
        ),
        ("POST", "/api/auth/browser-session") => (
            200,
            vec!["Set-Cookie: t3_session=ws-tok; Path=/; HttpOnly; Max-Age=3600"],
            r#"{"ok":true}"#.to_owned(),
        ),
        ("GET", "/api/auth/session") => (200, Vec::new(), r#"{"authenticated":true}"#.to_owned()),
        ("GET", "/api/orchestration/shell") => (
            200,
            Vec::new(),
            json!({
                "projects": [{
                    "id": "proj-1",
                    "title": "demo-repo",
                    "workspaceRoot": "/srv/demo-repo",
                    "defaultModelSelection": {"instanceId": "prov", "model": "m-1"}
                }],
                "threads": [
                    {
                        "id": "thr-1",
                        "projectId": "proj-1",
                        "title": "Working thread",
                        "activeRunId": "run-1",
                        "updatedAt": "2026-12-06T12:00:00Z"
                    },
                    {
                        "id": "thr-2",
                        "projectId": "proj-1",
                        "title": "Settled thread",
                        "settledAt": "2026-12-05T00:00:00Z",
                        "updatedAt": "2026-12-05T00:00:00Z"
                    }
                ]
            })
            .to_string(),
        ),
        _ => (404, Vec::new(), "{}".to_owned()),
    };

    let mut resp = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        payload.len()
    );
    for header in extra {
        resp.push_str(header);
        resp.push_str("\r\n");
    }
    resp.push_str("\r\n");
    resp.push_str(&payload);
    let _ = stream.write_all(resp.as_bytes());
}

fn serve_websocket(stream: TcpStream, settled: &Mutex<Vec<String>>) {
    let Ok(mut ws) = tungstenite::accept(stream) else {
        return;
    };
    while let Ok(msg) = ws.read() {
        let tungstenite::Message::Text(text) = msg else {
            break;
        };
        let Ok(req) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let id = req["id"].as_str().unwrap_or("");
        let tag = req["tag"].as_str().unwrap_or("");
        let reply = match tag {
            "orchestration.searchThreads" => json!({
                "_tag": "Exit",
                "requestId": id,
                "exit": {
                    "_tag": "Success",
                    "value": {
                        "matches": [{
                            "threadId": "thr-1",
                            "projectId": "proj-1",
                            "snippet": "workspace test snippet",
                            "quality": 0.95,
                            "hits": 2
                        }],
                        "threads": [{"id": "thr-1", "projectId": "proj-1", "title": "Working thread"}]
                    }
                }
            }),
            "orchestration.dispatchCommand" => {
                if req["payload"]["type"] == "thread.settle"
                    && let Some(tid) = req["payload"]["threadId"].as_str()
                {
                    settled.lock().unwrap().push(tid.to_owned());
                }
                json!({
                    "_tag": "Exit",
                    "requestId": id,
                    "exit": { "_tag": "Success", "value": {} }
                })
            }
            _ => json!({
                "_tag": "Exit",
                "requestId": id,
                "exit": { "_tag": "Success", "value": {} }
            }),
        };
        let _ = ws.send(tungstenite::Message::Text(reply.to_string().into()));
    }
}

fn build_test_workspace(server: &LoopbackT3Server) -> (tempfile::TempDir, Roots, Workspace) {
    let spec =
        LocalHostSpec::native(LocalConfig::native("/usr/bin/tmux", None).expect("local config"));
    workspace_with_host(server, Some(spec))
}

fn workspace_with_host(
    server: &LoopbackT3Server,
    local_spec: Option<LocalHostSpec>,
) -> (tempfile::TempDir, Roots, Workspace) {
    let temp = tempfile::tempdir().expect("tempdir");
    let roots = Roots {
        ghosthub_home: temp.path().join("home").to_string_lossy().into_owned(),
        config: temp.path().join("config").to_string_lossy().into_owned(),
        state: temp.path().join("state").to_string_lossy().into_owned(),
        helpers: temp.path().join("helpers").to_string_lossy().into_owned(),
    };
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(std::path::Path::new(
        &roots.state,
    )));
    let watchlist = Arc::new(T3WatchlistStore::in_state_root(std::path::Path::new(
        &roots.state,
    )));
    let port = server.port;
    let origin = server.origin.clone();

    let endpoints = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store),
        Arc::new(move |host_key| {
            let origin = origin.clone();
            Arc::new(T3HostEndpoint::new(
                host_key,
                T3EndpointConfig {
                    cookie_store: Arc::clone(&cookie_store),
                    local_process_verifier: Arc::new(FakeVerifier(T3LocalProcessIdentity {
                        pid: 8888,
                        owner_id: 1000,
                        start_time: 10,
                    })),
                    local_runtime_probe: Arc::new(move || {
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
                            stdout: b"Token: ws-pair\n".to_vec(),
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

    let workspace = Workspace::with_t3_components_for_tests(
        TerminalAppearance::default(),
        local_spec,
        ApplicationConfig::default(),
        roots.clone(),
        endpoints,
        watchlist,
    );
    (temp, roots, workspace)
}

fn connect_local_t3(workspace: &Workspace) {
    let discovery = workspace
        .refresh_t3_host("local", true)
        .expect("refresh local T3");
    assert!(
        matches!(discovery, T3DiscoveryResult::Available { .. }),
        "local T3 did not connect: {discovery:?}"
    );
}

#[test]
fn workspace_t3_discovery_visibility_and_finder_search() {
    let server = LoopbackT3Server::start();
    let (_temp, roots, workspace) = build_test_workspace(&server);

    connect_local_t3(&workspace);

    let snap = workspace.snapshot();
    assert_eq!(snap.unwatched_t3_attention_count(), 1);
    let local_host = &snap.hosts()[0];
    assert!(local_host.t3_available());
    assert_eq!(local_host.t3_environment_id(), Some("env-ws"));
    assert_eq!(local_host.t3_projects().len(), 1);

    // Default visibility is WatchedOnly: nothing in sidebar yet, attention count is 1.
    assert!(
        local_host
            .sidebar_t3_threads(
                snap.t3_watched_threads(),
                SidebarT3ThreadVisibility::WatchedOnly
            )
            .is_empty()
    );
    // ActiveAndWatched projects the active thread and zeroes unwatched attention count.
    workspace
        .update_t3_code_preferences(|prefs| {
            prefs.sidebar_visibility = SidebarT3ThreadVisibility::ActiveAndWatched;
        })
        .expect("save t3 prefs");
    let snap_active = workspace.snapshot();
    assert_eq!(snap_active.unwatched_t3_attention_count(), 0);
    let active_rows = snap_active.hosts()[0].sidebar_t3_threads(
        snap_active.t3_watched_threads(),
        SidebarT3ThreadVisibility::ActiveAndWatched,
    );
    assert_eq!(active_rows.len(), 1);
    assert_eq!(active_rows[0].thread_id, "thr-1");

    // Finder merges live server search hits.
    let server_hits = workspace.search_t3_threads("workspace", 10);
    assert_eq!(server_hits.hits.len(), 1);
    let finder = workspace.t3_finder_items("workspace", &server_hits.hits);
    assert_eq!(finder.len(), 1);
    assert_eq!(
        finder[0].match_snippet.as_deref(),
        Some("workspace test snippet")
    );

    // Persisted [t3-code] preference reloads from disk.
    let reloaded = ApplicationConfig::load(&roots).expect("reload config");
    assert_eq!(
        reloaded.t3_code().sidebar_visibility,
        SidebarT3ThreadVisibility::ActiveAndWatched
    );
}

#[test]
fn workspace_t3_create_unwatch_and_settle_lifecycle() {
    let server = LoopbackT3Server::start();
    let (_temp, _roots, workspace) = build_test_workspace(&server);
    connect_local_t3(&workspace);

    // Create thread immediately adds it to catalog and watchlist.
    let created = workspace
        .create_t3_thread("local", Some("proj-1"), None, Some("Fresh thread"))
        .expect("create thread");
    assert_eq!(created.title, "Fresh thread");
    assert!(
        workspace
            .watched_t3_threads()
            .iter()
            .any(|w| w.thread_id == created.thread_id)
    );

    // Unwatching removes from Ghosthub watchlist without settling on the server.
    let after_unwatch = workspace.unwatch_t3_thread("local", "env-ws", &created.thread_id);
    assert!(
        !after_unwatch
            .iter()
            .any(|w| w.thread_id == created.thread_id)
    );
    assert!(server.settled.lock().unwrap().is_empty());

    // Watch thr-1, then settle it: settles on server, marks catalog settled, removes watch.
    let watched = workspace.watch_t3_thread(WatchedT3Thread::new(
        "local",
        "env-ws",
        "thr-1",
        "Working thread",
        Some("demo-repo"),
        None,
        "2026-12-06T12:00:00Z",
    ));
    assert_eq!(watched.len(), 1);
    workspace
        .settle_t3_thread("local", "env-ws", "thr-1")
        .expect("settle thr-1");
    assert_eq!(*server.settled.lock().unwrap(), vec!["thr-1"]);
    assert!(workspace.watched_t3_threads().is_empty());
    let after_settle = workspace.snapshot();
    let settled_row = after_settle.hosts()[0]
        .t3_threads()
        .iter()
        .find(|t| t.thread_id == "thr-1")
        .expect("thr-1 in catalog");
    assert!(settled_row.is_settled);
    assert!(!settled_row.is_running);
}

#[test]
fn desktop_t3_works_without_a_native_terminal_host() {
    let server = LoopbackT3Server::start();
    let wsl = LocalHostSpec::available(
        LocalConfig::configured(Some("Example".into()), "/usr/bin/tmux", None).unwrap(),
        host::WslExecutable::from_absolute("C:\\Windows\\System32\\wsl.exe").unwrap(),
    );
    for spec in [None, Some(wsl)] {
        let has_wsl = spec.is_some();
        let (_temp, _roots, workspace) = workspace_with_host(&server, spec);
        let snapshot = workspace.snapshot();
        assert_eq!(snapshot.has_sidebar_hosts(), has_wsl);
        assert!(snapshot.local_t3_sidebar_host().is_none());
        let target = snapshot.t3_hosts().next().expect("native discovery target");
        workspace.refresh_t3_host(target.id(), true).unwrap();
        let snapshot = workspace.snapshot();
        assert!(snapshot.has_sidebar_hosts());
        assert_eq!(snapshot.hosts().len(), usize::from(has_wsl));
        assert!(snapshot.hosts().iter().all(|host| host.id() == "wsl"));
        let local = snapshot.local_t3_sidebar_host().unwrap();
        assert!(local.t3_available());
        assert_eq!(local.t3_environment_id(), Some("env-ws"));
        assert_eq!(snapshot.t3_hosts().count(), 1);
        assert!(
            workspace
                .t3_finder_items("", &[])
                .iter()
                .any(|item| item.host_id == "local" && item.thread.thread_id == "thr-1")
        );
        let prepared = workspace
            .prepare_t3_endpoint("local", false, false)
            .unwrap();
        assert_eq!(prepared.environment_id, "env-ws");
    }
}

#[test]
fn watched_desktop_thread_keeps_the_sidebar_visible_while_offline() {
    let server = LoopbackT3Server::start();
    let (_temp, _roots, workspace) = workspace_with_host(&server, None);
    let _ = workspace.watch_t3_thread(WatchedT3Thread::new(
        "local",
        "env-ws",
        "thr-1",
        "Working thread",
        None,
        None,
        "2026-12-06T12:00:00Z",
    ));
    let snapshot = workspace.snapshot();
    assert!(snapshot.has_sidebar_hosts());
    assert!(snapshot.hosts().is_empty());
    assert!(snapshot.selected_host().is_none());
    let local = snapshot.local_t3_sidebar_host().unwrap();
    assert!(!local.t3_available());
    let rows = local.sidebar_t3_threads(
        snapshot.t3_watched_threads(),
        SidebarT3ThreadVisibility::WatchedOnly,
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].thread_id, "thr-1");

    let _ = workspace.unwatch_t3_thread("local", "env-ws", "thr-1");
    assert!(!workspace.snapshot().has_sidebar_hosts());
}

#[test]
fn workspace_t3_rejects_wsl_host_instead_of_targeting_native_local() {
    let server = LoopbackT3Server::start();
    let (_temp, _roots, workspace) = build_test_workspace(&server);
    let err = workspace
        .refresh_t3_host("wsl", true)
        .expect_err("WSL must not silently target native local T3");
    assert!(err.to_string().contains("WSL"));
}

#[test]
fn workspace_t3_refresh_discards_stale_result_when_host_retired_mid_flight() {
    let server = LoopbackT3Server::start();
    let temp = tempfile::tempdir().expect("tempdir");
    let roots = Roots {
        ghosthub_home: temp.path().join("home").to_string_lossy().into_owned(),
        config: temp.path().join("config").to_string_lossy().into_owned(),
        state: temp.path().join("state").to_string_lossy().into_owned(),
        helpers: temp.path().join("helpers").to_string_lossy().into_owned(),
    };
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(std::path::Path::new(
        &roots.state,
    )));
    let watchlist = Arc::new(T3WatchlistStore::in_state_root(std::path::Path::new(
        &roots.state,
    )));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_rx = Arc::new(Mutex::new(release_rx));
    let port = server.port;
    let origin = server.origin.clone();

    let endpoints = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store),
        Arc::new(move |host_key| {
            let entered_tx = Arc::clone(&entered_tx);
            let release_rx = Arc::clone(&release_rx);
            let origin = origin.clone();
            Arc::new(T3HostEndpoint::new(
                host_key,
                T3EndpointConfig {
                    cookie_store: Arc::clone(&cookie_store),
                    local_process_verifier: Arc::new(FakeVerifier(T3LocalProcessIdentity {
                        pid: 8888,
                        owner_id: 1000,
                        start_time: 10,
                    })),
                    local_runtime_probe: Arc::new(move || {
                        if let Some(tx) = entered_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let _ = release_rx.lock().unwrap().recv();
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
                            stdout: b"Token: ws-pair\n".to_vec(),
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

    let local_spec =
        LocalHostSpec::native(LocalConfig::native("/usr/bin/tmux", None).expect("local config"));
    let workspace = Workspace::with_t3_components_for_tests(
        TerminalAppearance::default(),
        Some(local_spec),
        ApplicationConfig::default(),
        roots,
        endpoints,
        watchlist,
    );

    let ws_for_thread = workspace.clone();
    let handle = thread::spawn(move || ws_for_thread.refresh_t3_host("local", true));

    entered_rx.recv().expect("refresh entered probe");
    workspace.retire_t3_host("local", true);
    release_tx.send(()).expect("release probe");

    let outcome = handle
        .join()
        .expect("join refresh")
        .expect("refresh result");
    assert_eq!(
        outcome,
        host::t3::T3DiscoveryResult::Failure("Cancelled.".to_owned())
    );
    let snap = workspace.snapshot();
    assert!(!snap.hosts()[0].t3_available());
    assert!(snap.hosts()[0].t3_threads().is_empty());
}

#[test]
fn closed_workspace_window_cannot_mutate_shared_t3_state_or_start_operations() {
    let server = LoopbackT3Server::start();
    let (_temp, _roots, window_a) = build_test_workspace(&server);
    connect_local_t3(&window_a);
    let _ = window_a.watch_t3_thread(WatchedT3Thread::new(
        "local",
        "env-ws",
        "thr-1",
        "Working thread",
        Some("demo-repo"),
        None,
        "2026-12-06T12:00:00Z",
    ));

    let window_b = window_a.open_window(workspace::WindowFrame {
        x: 0,
        y: 0,
        width: 1200,
        height: 800,
    });
    window_a.close_window();

    // Closed handle cannot mutate shared watchlist or retire a live host.
    let _ = window_a.watch_t3_thread(WatchedT3Thread::new(
        "local",
        "env-ws",
        "thr-ghost",
        "Ghost thread",
        Some("demo-repo"),
        None,
        "2026-12-06T12:00:00Z",
    ));
    let _ = window_a.unwatch_t3_thread("local", "env-ws", "thr-1");
    window_a.retire_t3_host("local", true);

    let watched: Vec<String> = window_b
        .watched_t3_threads()
        .into_iter()
        .map(|entry| entry.thread_id)
        .collect();
    assert_eq!(watched, vec!["thr-1"]);
    assert!(window_b.snapshot().hosts()[0].t3_available());

    // Closed handle cannot start T3 operations.
    assert!(window_a.refresh_t3_host("local", true).is_err());
    assert!(
        window_a
            .settle_t3_thread("local", "env-ws", "thr-1")
            .is_err()
    );
    assert!(
        window_a
            .create_t3_thread("local", Some("proj-1"), None, Some("Ghost"))
            .is_err()
    );
    assert!(window_a.prepare_t3_endpoint("local", false, false).is_err());
    assert!(window_a.search_t3_threads("workspace", 10).hits.is_empty());
    assert!(server.settled.lock().unwrap().is_empty());

    // Remaining open window continues operating normally.
    assert_eq!(window_b.search_t3_threads("workspace", 10).hits.len(), 1);
    assert!(window_b.prepare_t3_endpoint("local", false, false).is_ok());
    window_b
        .settle_t3_thread("local", "env-ws", "thr-1")
        .expect("live window can still settle");
    assert_eq!(*server.settled.lock().unwrap(), vec!["thr-1"]);
}

#[test]
fn workspace_t3_internal_cancelled_discovery_preserves_cached_availability_without_diagnostic() {
    let server = LoopbackT3Server::start();
    let temp = tempfile::tempdir().expect("tempdir");
    let roots = Roots {
        ghosthub_home: temp.path().join("home").to_string_lossy().into_owned(),
        config: temp.path().join("config").to_string_lossy().into_owned(),
        state: temp.path().join("state").to_string_lossy().into_owned(),
        helpers: temp.path().join("helpers").to_string_lossy().into_owned(),
    };
    let cookie_store = Arc::new(T3SessionCookieStore::in_state_root(std::path::Path::new(
        &roots.state,
    )));
    let watchlist = Arc::new(T3WatchlistStore::in_state_root(std::path::Path::new(
        &roots.state,
    )));
    let return_cancelled = Arc::new(AtomicBool::new(false));
    let port = server.port;
    let origin = server.origin.clone();

    let endpoints = Arc::new(T3HostEndpointManager::with_factory(
        Arc::clone(&cookie_store),
        Arc::new(move |host_key| {
            let return_cancelled = Arc::clone(&return_cancelled);
            let origin = origin.clone();
            Arc::new(T3HostEndpoint::new(
                host_key,
                T3EndpointConfig {
                    cookie_store: Arc::clone(&cookie_store),
                    local_process_verifier: Arc::new(FakeVerifier(T3LocalProcessIdentity {
                        pid: 8888,
                        owner_id: 1000,
                        start_time: 10,
                    })),
                    local_runtime_probe: Arc::new(move || {
                        if return_cancelled.swap(true, Ordering::AcqRel) {
                            T3RuntimeParseOutcome::Failure("Cancelled.".to_owned())
                        } else {
                            T3RuntimeParseOutcome::Running(T3RuntimeState {
                                version: 1,
                                pid: 8888,
                                host: Some("127.0.0.1".to_owned()),
                                port,
                                origin: origin.clone(),
                                server_version: Some("2.0.0".to_owned()),
                            })
                        }
                    }),
                    local_pair_runner: Arc::new(|_, _| {
                        Ok(CommandOutput {
                            status: 0,
                            stdout: b"Token: ws-pair\n".to_vec(),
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

    let local_spec =
        LocalHostSpec::native(LocalConfig::native("/usr/bin/tmux", None).expect("local config"));
    let workspace = Workspace::with_t3_components_for_tests(
        TerminalAppearance::default(),
        Some(local_spec),
        ApplicationConfig::default(),
        roots,
        endpoints,
        watchlist,
    );

    // First refresh populates cached availability and threads.
    assert!(matches!(
        workspace.refresh_t3_host("local", true).expect("initial"),
        host::t3::T3DiscoveryResult::Available { .. }
    ));
    // A subsequent internal "Cancelled." abort must NOT clear cached availability
    // or surface a "Cancelled." transport diagnostic.
    assert_eq!(
        workspace.refresh_t3_host("local", true).expect("cancelled"),
        host::t3::T3DiscoveryResult::Failure("Cancelled.".to_owned())
    );
    let snap = workspace.snapshot();
    assert!(snap.hosts()[0].t3_available());
    assert!(snap.hosts()[0].t3_diagnostic().is_none());
    assert!(!snap.hosts()[0].t3_threads().is_empty());
}

#[test]
fn browser_exposed_ports_stay_bound_without_forwarding_until_runtime_exit() {
    let server = LoopbackT3Server::start();
    let (_temp, _roots, workspace_1) = build_test_workspace(&server);
    let workspace_2 = workspace_1.open_window(workspace::WindowFrame {
        x: 0,
        y: 0,
        width: 1200,
        height: 800,
    });

    let prepared_1 = workspace_1
        .prepare_t3_endpoint("local", false, false)
        .expect("prepare first endpoint");
    let port_1 = prepared_1.origin.port().expect("first proxy port");
    assert!(
        prepared_1.listener_lease.is_some(),
        "local proxy must supply a view lease"
    );
    workspace_1.retain_t3_browser_lease(prepared_1);

    // Close the window that opened the browser tab; runtime stays alive via window 2.
    workspace_1.close_window();
    drop(workspace_1);

    // Retire/disconnect the host: upstream forwarding must stop immediately,
    // yet port_1 must remain bound so another local account cannot claim it.
    workspace_2.retire_t3_host("local", false);

    let bind_attempt_1 = std::net::TcpListener::bind(("127.0.0.1", port_1));
    assert!(
        bind_attempt_1.is_err(),
        "old browser-exposed port {port_1} must remain bound after disconnect and window close"
    );

    // Verify connections to old port_1 do not forward to the upstream T3 server.
    let mut probe = std::net::TcpStream::connect(("127.0.0.1", port_1))
        .expect("connect to detached reserved port");
    probe
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set read timeout");
    let _ = std::io::Write::write_all(
        &mut probe,
        b"GET /.well-known/t3/environment HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    );
    let mut buf = Vec::new();
    let _ = std::io::Read::read_to_end(&mut probe, &mut buf);
    assert!(
        buf.is_empty(),
        "detached reserved port must not forward bytes to upstream, got {} bytes",
        buf.len()
    );

    // Re-prepare a replacement endpoint on a new port; BOTH old port_1 and new
    // port_2 must stay reserved until application exit (Runtime drop).
    let prepared_2 = workspace_2
        .prepare_t3_endpoint("local", false, false)
        .expect("prepare replacement endpoint");
    let port_2 = prepared_2.origin.port().expect("second proxy port");
    assert_ne!(port_1, port_2);
    workspace_2.retain_t3_browser_lease(prepared_2);

    assert!(std::net::TcpListener::bind(("127.0.0.1", port_1)).is_err());
    assert!(std::net::TcpListener::bind(("127.0.0.1", port_2)).is_err());

    // Dropping the last window drops Runtime (application exit), cleanly releasing ports.
    drop(workspace_2);
}
