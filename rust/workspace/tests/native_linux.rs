#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use config::TerminalAppearance;
use host::LocalConfig;
use workspace::{
    HostConnectionState, KeyInput, LocalHostSpec, Modifiers, NamedKey, SessionSelection, Workspace,
    WorkspaceContent, WorkspaceEvent,
};

struct Fixture {
    workspace: Workspace,
    root: PathBuf,
}

impl Fixture {
    fn new(test_name: &str, locale: &str) -> Option<Self> {
        let root = if let Some(root) = std::env::var_os("GHOSTHUB_NATIVE_FIXTURE") {
            PathBuf::from(root)
        } else {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("gh-native-{}-{nonce:x}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            for dir in ["home", "config", "state", "runtime"] {
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(root.join(dir))
                    .unwrap();
            }
            fs::write(root.join("gitconfig"), "").unwrap();
            // Optional backend discovery must see fixture configuration even when
            // Herdr is installed on the developer's machine.
            let result = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test_name, "--nocapture"])
                .env_clear()
                .env("GHOSTHUB_NATIVE_FIXTURE", &root)
                .env("HOME", root.join("home"))
                .env("XDG_CONFIG_HOME", root.join("config"))
                .env("XDG_STATE_HOME", root.join("state"))
                .env("XDG_RUNTIME_DIR", root.join("runtime"))
                .env("GIT_CONFIG_GLOBAL", root.join("gitconfig"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("PATH", "/usr/bin:/bin")
                .env("SHELL", "/bin/sh")
                .env("LC_ALL", locale)
                .status()
                .unwrap();
            fs::remove_dir_all(root).unwrap();
            assert!(result.success());
            return None;
        };
        let config =
            LocalConfig::native("/usr/bin/tmux", Some(root.display().to_string())).unwrap();
        let workspace = Workspace::application(
            TerminalAppearance::default(),
            Some(LocalHostSpec::native(config)),
        );
        let fixture = Self { workspace, root };
        fixture.run(&["new-session", "-d", "-s", "keep", "/bin/sh"]);
        fixture.run(&["set-option", "-g", "default-shell", "/bin/sh"]);
        fixture.run(&["set-option", "-g", "default-command", "/bin/sh"]);
        let socket = fixture.text(&["display-message", "-p", "#{socket_path}"]);
        assert!(PathBuf::from(socket).starts_with(&fixture.root));
        fixture.run(&["new-session", "-d", "-s", "work", "/bin/sh"]);
        fixture
            .workspace
            .start_inventory_cadence()
            .expect("event pump");
        fixture
            .workspace
            .connect_host("local")
            .expect("connect native host");
        fixture.wait(|| {
            let snapshot = fixture.workspace.snapshot();
            let host = &snapshot.hosts()[0];
            host.connection() == HostConnectionState::Ready
                && host.kwt_initialized()
                && !host.kwt_refreshing()
        });
        Some(fixture)
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new("/usr/bin/tmux")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("ENV")
            .env_remove("BASH_ENV")
            .env("TMUX_TMPDIR", &self.root)
            .args(["-f", "/dev/null"])
            .args(args)
            .output()
            .expect("isolated tmux")
    }

    fn run(&self, args: &[&str]) -> Output {
        let output = self.command(args);
        assert!(
            output.status.success(),
            "tmux {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn text(&self, args: &[&str]) -> String {
        String::from_utf8(self.run(args).stdout)
            .unwrap()
            .trim()
            .to_owned()
    }

    fn identity(&self, name: &str) -> String {
        self.text(&[
            "display-message",
            "-p",
            "-t",
            &format!("={name}:"),
            "#{pid}:#{session_id}:#{session_created}",
        ])
    }

    fn selection(&self, name: &str) -> SessionSelection {
        let snapshot = self.workspace.snapshot();
        let host = &snapshot.hosts()[0];
        SessionSelection::new(host.id(), host.endpoint(), name)
    }

    #[track_caller]
    fn wait(&self, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !condition() {
            let snapshot = self.workspace.snapshot();
            assert!(
                Instant::now() < deadline,
                "native workspace timed out: {:?}",
                snapshot.hosts()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_terminal(&self, name: &str) {
        self.wait(|| matches!(self.workspace.snapshot().content(), WorkspaceContent::Terminal { session, .. } if session == name));
    }

    fn hyperlink_probe(&self) {
        // Admitted tmux 3.2/3.3 clients predate OSC 8 forwarding.
        let version = self.text(&["-V"]);
        if version.starts_with("tmux 3.2") || version.starts_with("tmux 3.3") {
            return;
        }
        self.workspace
            .send_key(KeyInput::text(
                "printf '\\033]8;;https://example.com/docs\\033\\\\Docs\\033]8;;\\033\\\\\\n'",
                Modifiers::default(),
            ))
            .unwrap();
        self.workspace
            .send_key(KeyInput::named(NamedKey::Enter, Modifiers::default()))
            .unwrap();
        self.wait(|| {
            let snapshot = self.workspace.snapshot();
            let WorkspaceContent::Terminal { surface, .. } = snapshot.content() else {
                return false;
            };
            surface.load().cells().any(|cell| {
                cell.text() == "D" && cell.hyperlink.as_deref() == Some("https://example.com/docs")
            })
        });
    }

    fn shell_probe(&self, marker: &str) {
        self.workspace
            .send_key(KeyInput::text(
                format!("printf 'native-%s\\n' {marker}"),
                Modifiers::default(),
            ))
            .expect("type command");
        self.workspace
            .send_key(KeyInput::named(NamedKey::Enter, Modifiers::default()))
            .expect("execute command");
        self.wait(|| {
            let snapshot = self.workspace.snapshot();
            let WorkspaceContent::Terminal { surface, .. } = snapshot.content() else {
                return false;
            };
            surface
                .load()
                .cells()
                .map(surface::Cell::text)
                .collect::<String>()
                .contains(&format!("native-{marker}"))
        });
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.workspace.close();
        let _ = self.command(&["kill-server"]);
    }
}

fn verify_tmux_pane_splits(fixture: &Fixture) {
    // tmux 3.2/3.3 cannot verify the exact attached client, so the split
    // shortcut stays with the terminal there.
    let version = fixture.text(&["-V"]);
    if version.starts_with("tmux 3.2") || version.starts_with("tmux 3.3") {
        assert!(!fixture.workspace.snapshot().supports_pane_split());
        return;
    }
    assert!(fixture.workspace.snapshot().supports_pane_split());
    fixture
        .workspace
        .split_active_pane(workspace::PaneSplitDirection::Right)
        .expect("split active tmux pane right");
    fixture.wait(|| {
        let panes = fixture.text(&["list-panes", "-t", "=work:", "-F", "#{pane_left}"]);
        let lefts: Vec<&str> = panes.lines().collect();
        lefts.len() == 2 && lefts[0] != lefts[1]
    });
    fixture
        .workspace
        .split_active_pane(workspace::PaneSplitDirection::Down)
        .expect("split active tmux pane down");
    fixture.wait(|| {
        let panes = fixture.text(&["list-panes", "-t", "=work:", "-F", "#{pane_top}"]);
        let tops: Vec<&str> = panes.lines().collect();
        tops.len() == 3 && tops.iter().any(|top| *top != "0")
    });

    // Renaming the attached session and spawning a same-name replacement still
    // splits the attached session identity rather than the replacement.
    fixture.run(&["rename-session", "-t", "=work:", "work-renamed"]);
    fixture.run(&["new-session", "-d", "-s", "work", "/bin/sh"]);
    fixture
        .workspace
        .split_active_pane(workspace::PaneSplitDirection::Right)
        .expect("split renamed tmux session");
    fixture.wait(|| {
        fixture
            .text(&["list-panes", "-t", "=work-renamed:", "-F", "#{pane_id}"])
            .lines()
            .count()
            == 4
    });
    assert_eq!(
        fixture
            .text(&["list-panes", "-t", "=work:", "-F", "#{pane_id}"])
            .lines()
            .count(),
        1
    );
    fixture.run(&["kill-session", "-t", "=work:"]);
    fixture.run(&["rename-session", "-t", "=work-renamed:", "work"]);

    // Switching the attached client to another session via `switch-client`
    // must reject pane splits without modifying either the original hidden
    // session or the newly displayed session.
    fixture.run(&["new-session", "-d", "-s", "other", "/bin/sh"]);
    let client_tty = fixture.text(&["list-clients", "-t", "=work:", "-F", "#{client_tty}"]);
    assert!(!client_tty.is_empty(), "expected live tmux client tty");
    fixture.run(&["switch-client", "-c", &client_tty, "-t", "=other:"]);
    let _ = fixture.workspace.drain_events();
    fixture
        .workspace
        .split_active_pane(workspace::PaneSplitDirection::Right)
        .expect("enqueue split after switch-client");
    fixture.wait(|| {
        let (events, _) = fixture.workspace.drain_events();
        events.iter().any(|event| {
            matches!(
                event,
                workspace::WorkspaceEvent::Error(message)
                    if message.contains("The attached tmux session changed.")
            )
        })
    });
    assert_eq!(
        fixture
            .text(&["list-panes", "-t", "=work:", "-F", "#{pane_id}"])
            .lines()
            .count(),
        4,
        "original hidden session must stay unchanged after switch-client"
    );
    assert_eq!(
        fixture
            .text(&["list-panes", "-t", "=other:", "-F", "#{pane_id}"])
            .lines()
            .count(),
        1,
        "switched-to session must stay unchanged after switch-client"
    );
    fixture.run(&["switch-client", "-c", &client_tty, "-t", "=work:"]);
    fixture.run(&["kill-session", "-t", "=other:"]);
}

#[test]
fn native_sessions_attach_resize_create_and_survive_detach_and_close() {
    let Some(fixture) = Fixture::new(
        "native_sessions_attach_resize_create_and_survive_detach_and_close",
        "C",
    ) else {
        return;
    };
    let identity = fixture.identity("work");
    let selection = fixture.selection("work");
    fixture
        .workspace
        .attach(&selection)
        .expect("attach discovered native session");
    fixture.wait_terminal("work");
    fixture.shell_probe("ready");
    fixture.hyperlink_probe();
    fixture
        .workspace
        .resize(91, 29)
        .expect("resize native terminal");
    fixture.wait(|| {
        fixture.text(&["list-clients", "-F", "#{client_width}:#{client_height}"]) == "91:29"
    });

    verify_tmux_pane_splits(&fixture);

    fixture.workspace.detach();
    fixture.wait(|| {
        fixture.text(&[
            "display-message",
            "-p",
            "-t",
            "=work:",
            "#{session_attached}",
        ]) == "0"
    });
    assert_eq!(fixture.identity("work"), identity);

    fixture
        .workspace
        .create_session("local", selection.endpoint(), "created here")
        .expect("create native session");
    fixture.wait_terminal("created here");
    fixture.shell_probe("ready");
    fixture.hyperlink_probe();
    let created_identity = fixture.identity("created here");
    fixture.workspace.close();
    fixture.wait(|| {
        fixture.text(&[
            "display-message",
            "-p",
            "-t",
            "=created here:",
            "#{session_attached}",
        ]) == "0"
    });
    assert_eq!(fixture.identity("created here"), created_identity);
    assert_eq!(fixture.identity("work"), identity);
}

#[test]
fn a_window_says_its_session_ended_but_not_that_it_was_detached() {
    let Some(fixture) = Fixture::new(
        "a_window_says_its_session_ended_but_not_that_it_was_detached",
        "C",
    ) else {
        return;
    };
    let listed = |name: &str| {
        fixture.workspace.snapshot().hosts()[0]
            .sessions()
            .iter()
            .any(|session| session.name() == name)
    };
    let back_at_the_host = || {
        matches!(
            fixture.workspace.snapshot().content(),
            WorkspaceContent::Shell | WorkspaceContent::Ready { .. }
        )
    };
    // Ended from outside Ghosthub, as when its last shell exits.
    fixture
        .workspace
        .attach(&fixture.selection("work"))
        .expect("attach work");
    fixture.wait_terminal("work");
    fixture.shell_probe("ready");
    fixture.run(&["kill-session", "-t", "=work"]);
    fixture.wait(|| {
        matches!(
            fixture.workspace.snapshot().content(),
            WorkspaceContent::SessionEnded { session, .. } if session == "work"
        )
    });
    fixture.wait(|| !listed("work"));

    // Opening another session replaces the notice. Detaching leaves that
    // session running, so nothing ended.
    fixture
        .workspace
        .attach(&fixture.selection("keep"))
        .expect("attach keep");
    fixture.wait_terminal("keep");
    fixture.shell_probe("ready");
    fixture.run(&["detach-client", "-s", "=keep"]);
    fixture.wait(back_at_the_host);
    assert!(
        fixture
            .command(&["has-session", "-t", "=keep"])
            .status
            .success()
    );
}

#[test]
fn native_kill_confirmation_preserves_cancelled_and_replaced_sessions() {
    let Some(fixture) = Fixture::new(
        "native_kill_confirmation_preserves_cancelled_and_replaced_sessions",
        "C.UTF-8",
    ) else {
        return;
    };
    let selection = fixture.selection("work");
    let original = fixture.identity("work");
    fixture
        .workspace
        .request_session_kill(&selection)
        .expect("request kill");
    fixture.wait(|| fixture.workspace.session_kill_confirmation().is_some());
    fixture.workspace.cancel_session_kill();
    assert_eq!(fixture.identity("work"), original);

    fixture
        .workspace
        .request_session_kill(&selection)
        .expect("request kill again");
    fixture.wait(|| fixture.workspace.session_kill_confirmation().is_some());
    fixture.run(&["kill-session", "-t", "=work"]);
    fixture.run(&["new-session", "-d", "-s", "work", "/bin/sh"]);
    let replacement = fixture.identity("work");
    assert_ne!(replacement, original);
    fixture
        .workspace
        .confirm_session_kill()
        .expect("confirm stale identity");
    fixture.wait(|| fixture.workspace.drain_events().0.iter().any(|event| matches!(event, WorkspaceEvent::Error(message) if message.contains("replaced after confirmation"))));
    assert_eq!(fixture.identity("work"), replacement);

    fixture
        .workspace
        .request_session_kill(&selection)
        .expect("request replacement kill");
    fixture.wait(|| fixture.workspace.session_kill_confirmation().is_some());
    fixture
        .workspace
        .confirm_session_kill()
        .expect("confirm replacement identity");
    fixture.wait(|| {
        !fixture
            .command(&["has-session", "-t", "=work"])
            .status
            .success()
    });
    assert!(
        fixture
            .command(&["has-session", "-t", "=keep"])
            .status
            .success()
    );
}

#[test]
fn missing_kwt_helper_blocks_rename_without_blocking_session_attachment() {
    let Some(fixture) = Fixture::new(
        "missing_kwt_helper_blocks_rename_without_blocking_session_attachment",
        "C.UTF-8",
    ) else {
        return;
    };
    fixture.wait(|| {
        fixture.workspace.snapshot().hosts()[0]
            .kwt_diagnostic()
            .is_some()
    });
    let selection = fixture.selection("work");
    assert!(
        fixture
            .workspace
            .session_rename_request(&selection)
            .is_err()
    );
    fixture.workspace.attach(&selection).unwrap();
    fixture.wait_terminal("work");
    fixture.shell_probe("ownership-unknown");
    assert!(
        fixture
            .workspace
            .session_rename_request(&selection)
            .is_err()
    );
}

#[test]
fn pane_hooks_refresh_live_agent_activity_without_changing_the_session() {
    let Some(fixture) = Fixture::new(
        "pane_hooks_refresh_live_agent_activity_without_changing_the_session",
        "C.UTF-8",
    ) else {
        return;
    };
    let identity = fixture.identity("work");
    for (hook, expected) in [
        ("approval 100 codex", Some("Codex needs approval")),
        ("input 101 claude", Some("Claude is waiting for input")),
        ("working 102 gemini", Some("Gemini is working")),
        ("done 103 codex", None),
        ("malformed", None),
    ] {
        fixture.run(&["set-option", "-p", "-t", "=work:", "@kwt_agent", hook]);
        fixture.workspace.refresh().unwrap();
        fixture.wait(|| {
            let snapshot = fixture.workspace.snapshot();
            let host = &snapshot.hosts()[0];
            host.connection() == HostConnectionState::Ready
                && host
                    .tmux_agent_activity("work", None)
                    .map(workspace::AgentActivity::label)
                    .as_deref()
                    == expected
        });
        assert_eq!(fixture.identity("work"), identity);
        assert!(
            fixture.workspace.snapshot().hosts()[0]
                .tmux_agent_activity("keep", None)
                .is_none()
        );
    }
}
