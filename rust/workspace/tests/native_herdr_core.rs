#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use config::TerminalAppearance;
use host::LocalConfig;
use workspace::{
    HostConnectionState, LocalHostSpec, PaneSplitDirection, SessionKind, SessionSelection,
    Workspace, WorkspaceContent, WorkspaceEvent,
};

struct TempFixture {
    root: PathBuf,
    state_dir: PathBuf,
    bin_dir: PathBuf,
}

impl TempFixture {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ghosthub-herdr-core-{label}-{}-{stamp}",
            std::process::id()
        ));
        let state_dir = root.join("state");
        let bin_dir = root.join("bin");
        let tmux_dir = root.join("tmux");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&state_dir)
            .expect("create state dir");
        fs::create_dir_all(&bin_dir).expect("create bin dir");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&tmux_dir)
            .expect("create tmux dir");

        let fake_herdr_core = bin_dir.join("herdr-core");
        let script = format!(
            r#"#!/bin/sh
STATE_DIR='{state}'
case "$1" in
  ls)
    cat "$STATE_DIR/ls.json"
    ;;
  connect)
    read -r req || exit 0
    case "$req" in
      *'"method":"doc.get"'*)
        cat "$STATE_DIR/doc.json"
        ;;
      *'"method":"events.subscribe"'*)
        printf '%s\n' "$$" > "$STATE_DIR/connect.pid"
        printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"ok":true}}}}'
        sent=0
        while true; do
          if [ "$sent" -eq 0 ] && [ -f "$STATE_DIR/trigger_doc" ]; then
            sent=1
            printf '%s\n' '{{"jsonrpc":"2.0","method":"event","params":{{"type":"doc"}}}}'
          fi
          sleep 0.05
        done
        ;;
    esac
    ;;
  attach)
    addr="$2"
    printf 'ATTACH=%s HC_SESSION=[%s] HERDR_SESSION=[%s]\n' "$addr" "${{HC_SESSION:-}}" "${{HERDR_SESSION:-}}"
    while true; do sleep 1; done
    ;;
  *)
    exit 1
    ;;
esac
"#,
            state = state_dir.display()
        );
        fs::write(&fake_herdr_core, script).expect("write fake herdr-core");
        let mut perms = fs::metadata(&fake_herdr_core).unwrap().permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&fake_herdr_core, perms).expect("chmod fake herdr-core");

        let fixture = Self {
            root,
            state_dir,
            bin_dir,
        };
        fixture.write_initial_state();
        fixture
    }

    fn write_initial_state(&self) {
        fs::write(
            self.state_dir.join("ls.json"),
            r#"{"terminals":[
                {"address":"t1","name":"editor","cwd":"/src/app","state":"live"},
                {"address":"t2","agent":"codex","cwd":"/src/app","state":"live"},
                {"address":"t3","where":"ops / logs","state":"live"},
                {"address":"t9","name":"exited","state":"exited"},
                {"address":"builder/t5","name":"remote","state":"live"}
            ]}
"#,
        )
        .expect("write ls.json");
        fs::write(
            self.state_dir.join("doc.json"),
            r#"{"jsonrpc":"2.0","id":1,"result":{"value":{"spaces":[
                {"name":"Work","tabs":[
                    {"id":"main","name":"Dev","root":{
                        "id":"r1","type":"row","children":[
                            {"type":"block","content":{"terminal":"t1"},"size":{"weight":2}},
                            {"type":"block","content":{"terminal":"t2"},"size":{"weight":1}}
                        ]
                    }}
                ]}
            ]}}}
"#,
        )
        .expect("write doc.json");
    }

    fn add_third_pane_and_notify(&self) {
        fs::write(
            self.state_dir.join("ls.json"),
            r#"{"terminals":[
                {"address":"t1","name":"editor","cwd":"/src/app","state":"live"},
                {"address":"t2","agent":"codex","cwd":"/src/app","state":"live"},
                {"address":"t3","where":"ops / logs","state":"live"},
                {"address":"t4","name":"server","cwd":"/src/app","state":"live"}
            ]}
"#,
        )
        .expect("update ls.json");
        fs::write(
            self.state_dir.join("doc.json"),
            r#"{"jsonrpc":"2.0","id":1,"result":{"value":{"spaces":[
                {"name":"Work","tabs":[
                    {"id":"main","name":"Dev","root":{
                        "id":"r1","type":"row","children":[
                            {"type":"block","content":{"terminal":"t1"},"size":{"weight":2}},
                            {"type":"block","content":{"terminal":"t2"},"size":{"weight":1}},
                            {"type":"block","content":{"terminal":"t4"},"size":{"weight":1}}
                        ]
                    }}
                ]}
            ]}}}
"#,
        )
        .expect("update doc.json");
        fs::write(self.state_dir.join("trigger_doc"), "1").expect("trigger doc event");
    }

    fn tmux_dir(&self) -> PathBuf {
        self.root.join("tmux")
    }
}

impl Drop for TempFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn surface_text(surface: &surface::SurfaceStore) -> String {
    surface.load().cells().map(surface::Cell::text).collect()
}

fn wait_until(workspace: &Workspace, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        for event in workspace.drain_events().0 {
            if let WorkspaceEvent::Error(message) = event {
                panic!("unexpected workspace error: {message}");
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        thread::sleep(Duration::from_millis(20));
    }
}

fn pid_alive(pid_path: &Path) -> bool {
    let Ok(pid_text) = fs::read_to_string(pid_path) else {
        return false;
    };
    let pid = pid_text.trim();
    if pid.is_empty() {
        return false;
    }
    Command::new("/bin/kill")
        .args(["-0", pid])
        .status()
        .is_ok_and(|s| s.success())
}

#[allow(
    clippy::too_many_lines,
    reason = "End-to-end discovery, attach, live event update, and teardown flow."
)]
fn run_e2e_in_child(state_dir: &Path, tmux_dir: &Path) {
    let config = LocalConfig::native("/usr/bin/tmux", Some(tmux_dir.display().to_string()))
        .expect("local config");
    let workspace = Workspace::application(
        TerminalAppearance::default(),
        Some(LocalHostSpec::native(config)),
    );
    workspace.start_inventory_cadence().expect("start cadence");
    workspace.connect_host("local").expect("connect local");

    wait_until(&workspace, || {
        let snapshot = workspace.snapshot();
        snapshot.hosts()[0].connection() == HostConnectionState::Ready
            && snapshot.hosts()[0].herdr_core_available()
            && snapshot.hosts()[0].herdr_core_rows().len() == 2
    });

    let snapshot = workspace.snapshot();
    let host = &snapshot.hosts()[0];
    assert!(host.herdr_core_diagnostic().is_none());
    let rows = host.herdr_core_rows();
    assert_eq!(rows[0].address, "tab:main");
    assert_eq!(rows[0].title, "Dev");
    assert_eq!(rows[0].detail.as_deref(), Some("Work · 2 panes"));
    assert!(rows[0].is_tab);
    assert_eq!(rows[1].address, "t3");
    assert_eq!(rows[1].title, "ops / logs");
    assert_eq!(rows[1].detail.as_deref(), Some("t3"));
    assert!(!rows[1].is_tab);

    // 1. Open standalone terminal t3 and verify scrubbed env vars + read-only split refusal.
    let standalone = SessionSelection::herdr_core(host.id(), host.endpoint(), "t3");
    workspace.attach(&standalone).expect("attach standalone t3");
    wait_until(&workspace, || {
        let s = workspace.snapshot();
        matches!(
            s.content(),
            WorkspaceContent::Terminal {
                session,
                kind: SessionKind::HerdrCore,
                surface,
                ..
            } if session == "t3"
                && surface_text(surface).contains("ATTACH=t3 HC_SESSION=[] HERDR_SESSION=[]")
        )
    });
    assert!(!workspace.snapshot().supports_pane_split());
    assert!(
        workspace
            .split_active_pane(PaneSplitDirection::Right)
            .is_err()
    );

    // 2. Switch to desktop tab `tab:main` -> read-only multi-pane split view.
    let tab_selection = SessionSelection::herdr_core(host.id(), host.endpoint(), "tab:main");
    workspace
        .switch_session(&tab_selection)
        .expect("open desktop tab");
    wait_until(&workspace, || {
        let s = workspace.snapshot();
        s.rex_window().is_some_and(|w| {
            w.read_only
                && w.has_view
                && w.windows.is_empty()
                && w.panes.len() == 2
                && w.panes
                    .iter()
                    .any(|p| p.id == "t1" && surface_text(&p.surface).contains("ATTACH=t1"))
                && w.panes
                    .iter()
                    .any(|p| p.id == "t2" && surface_text(&p.surface).contains("ATTACH=t2"))
        })
    });

    let tab_snap = workspace.snapshot();
    assert!(!tab_snap.supports_pane_split());
    let rex = tab_snap.rex_window().expect("herdr tab snapshot");
    let first_pane = rex.panes.iter().find(|p| p.id == "t1").expect("t1 pane");
    let second_pane = rex.panes.iter().find(|p| p.id == "t2").expect("t2 pane");
    assert!(first_pane.focused);
    assert!(!second_pane.focused);

    // Layout mutations are refused; local focus and zoom succeed.
    assert!(
        workspace
            .split_rex_pane(first_pane.presentation_id, false)
            .is_err()
    );
    assert!(
        workspace
            .close_rex_pane(first_pane.presentation_id, &first_pane.id)
            .is_err()
    );
    assert!(workspace.new_rex_window().is_err());
    workspace
        .focus_rex_pane(second_pane.presentation_id)
        .expect("focus second pane locally");
    assert!(
        workspace
            .snapshot()
            .rex_window()
            .unwrap()
            .panes
            .iter()
            .find(|p| p.id == "t2")
            .unwrap()
            .focused
    );
    workspace
        .zoom_rex_pane(second_pane.presentation_id)
        .expect("zoom second pane locally");
    {
        let zoomed = workspace.snapshot();
        let w = zoomed.rex_window().unwrap();
        assert!(w.dividers.is_empty());
        assert_eq!(
            w.panes.iter().find(|p| p.id == "t1").unwrap().rect.width,
            0.0
        );
        assert!(w.panes.iter().find(|p| p.id == "t2").unwrap().rect.width > 0.0);
    }
    workspace
        .zoom_rex_pane(second_pane.presentation_id)
        .expect("unzoom second pane");

    // 3. Emit a live `doc` event adding a 3rd pane `t4` and verify layout updates live.
    let fixture_view = TempFixture {
        root: PathBuf::new(),
        state_dir: state_dir.to_path_buf(),
        bin_dir: PathBuf::new(),
    };
    fixture_view.add_third_pane_and_notify();
    std::mem::forget(fixture_view);
    wait_until(&workspace, || {
        workspace.snapshot().rex_window().is_some_and(|w| {
            w.panes.len() == 3
                && w.panes
                    .iter()
                    .any(|p| p.id == "t4" && surface_text(&p.surface).contains("ATTACH=t4"))
        })
    });

    // 4. Detaching shuts down the event stream process cleanly.
    let pid_path = state_dir.join("connect.pid");
    assert!(pid_alive(&pid_path));
    workspace.detach();
    assert!(workspace.snapshot().rex_window().is_none());
    let shutdown_deadline = Instant::now() + Duration::from_secs(5);
    while pid_alive(&pid_path) && Instant::now() < shutdown_deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !pid_alive(&pid_path),
        "herdr-core connect process survived detach"
    );
}

#[test]
fn herdr_core_discovers_standalone_and_read_only_desktop_tabs_with_live_updates() {
    if let (Ok(state_dir), Ok(tmux_dir)) = (
        std::env::var("GHOSTHUB_HERDR_CORE_STATE_DIR"),
        std::env::var("GHOSTHUB_HERDR_CORE_TMUX_DIR"),
    ) {
        run_e2e_in_child(Path::new(&state_dir), Path::new(&tmux_dir));
        return;
    }

    let fixture = TempFixture::new("e2e");
    let current_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    let joined_path = format!("{}:{current_path}", fixture.bin_dir.display());
    let output = Command::new(std::env::current_exe().expect("current test binary"))
        .args([
            "--exact",
            "herdr_core_discovers_standalone_and_read_only_desktop_tabs_with_live_updates",
            "--nocapture",
        ])
        .env("PATH", joined_path)
        .env("HC_SESSION", "leaked-hc-session")
        .env("HERDR_SESSION", "leaked-herdr-session")
        .env("GHOSTHUB_HERDR_CORE_STATE_DIR", &fixture.state_dir)
        .env("GHOSTHUB_HERDR_CORE_TMUX_DIR", fixture.tmux_dir())
        .output()
        .expect("spawn isolated herdr-core test child");
    assert!(
        output.status.success(),
        "isolated herdr-core child failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
