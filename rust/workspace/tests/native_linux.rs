#![cfg(target_os = "linux")]

use std::fs;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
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
            // Keep stdin free for commands that need input. The tmux server and
            // background commands like tmux list-sessions inherit fd 9, so EOF
            // waits for them, but not for terminal attach clients or pane shells.
            let (mut parent, child) = UnixStream::pair().unwrap();
            let result = Command::new("/bin/sh")
                .args(["-c", r#"exec "$@" 9<&0 </dev/null"#, "sh"])
                .arg(std::env::current_exe().unwrap())
                .stdin(OwnedFd::from(child))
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
            parent
                .set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            let bytes = parent.read(&mut [0]).unwrap_or_else(|error| {
                panic!("native test exited with {result}; waiting for fixture descendants failed: {error}")
            });
            assert_eq!(bytes, 0);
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

fn wait_pane_find_event(
    fixture: &Fixture,
    expected_presentation_id: u64,
    expected_generation: u64,
) -> Result<workspace::PaneFindResult, String> {
    let mut found = None;
    fixture.wait(|| {
        let (events, _) = fixture.workspace.drain_events();
        for event in events {
            if let workspace::WorkspaceEvent::PaneFindFinished {
                presentation_id,
                generation,
                result,
            } = event
                && presentation_id == expected_presentation_id
                && generation == expected_generation
            {
                found = Some(result);
                return true;
            }
        }
        false
    });
    found.expect("find event")
}

#[allow(clippy::too_many_lines)] // End-to-end real tmux Find lifecycle checks stay sequential.
fn verify_tmux_pane_find(fixture: &Fixture) {
    let version = fixture.text(&["-V"]);
    if !session::tmux_supports_exact_client_guard(&version) {
        assert!(!fixture.workspace.snapshot().supports_pane_find());
        return;
    }
    assert!(fixture.workspace.snapshot().supports_pane_find());
    let snapshot = fixture.workspace.snapshot();
    let workspace::WorkspaceContent::Terminal {
        presentation_id, ..
    } = snapshot.content()
    else {
        panic!("expected active terminal for tmux Find test");
    };
    let presentation_id = *presentation_id;

    fixture.run(&[
        "send-keys",
        "-t",
        "=work:",
        "printf '\\156\\145\\145\\144\\154\\145 one\\n\\156\\145\\145\\144\\154\\145 two\\n\\156\\145\\145\\144\\154\\145 three\\n'",
        "Enter",
    ]);
    fixture.wait(|| {
        fixture
            .text(&["capture-pane", "-p", "-t", "=work:"])
            .contains("needle three")
    });

    let _ = fixture.workspace.drain_events();
    fixture
        .workspace
        .search_active_pane(presentation_id, 1, "needle".into())
        .expect("search active tmux pane");
    let searched = wait_pane_find_event(fixture, presentation_id, 1).expect("needle search result");
    // tmux 3.4 reports that the query matched, and not how often.
    let total = (!version.trim_start_matches("tmux ").starts_with("3.4")).then_some(3);
    assert_eq!(searched, workspace::PaneFindResult::Match { total });
    assert_eq!(
        fixture
            .text(&[
                "display-message",
                "-p",
                "-t",
                "=work:",
                "#{copy_cursor_x}:#{copy_cursor_line}"
            ])
            .trim(),
        "0:needle three"
    );

    fixture
        .workspace
        .navigate_pane_find(presentation_id, 1, workspace::PaneFindDirection::Next)
        .expect("find next");
    assert_ne!(
        wait_pane_find_event(fixture, presentation_id, 1).expect("next result"),
        workspace::PaneFindResult::NoMatch
    );
    assert_eq!(
        fixture
            .text(&[
                "display-message",
                "-p",
                "-t",
                "=work:",
                "#{copy_cursor_x}:#{copy_cursor_line}"
            ])
            .trim(),
        "0:needle two"
    );
    // In tmux's default emacs mode-keys (-f /dev/null), backward search places
    // the cursor at the match start (x=0) while forward search (search-reverse)
    // places it at the match end (x=6), so reversing direction first advances
    // across the current match and the next reverse step reaches the newer line.
    fixture
        .workspace
        .navigate_pane_find(presentation_id, 1, workspace::PaneFindDirection::Previous)
        .expect("find previous across current match");
    assert_ne!(
        wait_pane_find_event(fixture, presentation_id, 1).expect("first previous result"),
        workspace::PaneFindResult::NoMatch
    );
    assert_eq!(
        fixture
            .text(&[
                "display-message",
                "-p",
                "-t",
                "=work:",
                "#{copy_cursor_x}:#{copy_cursor_line}"
            ])
            .trim(),
        "6:needle two"
    );
    fixture
        .workspace
        .navigate_pane_find(presentation_id, 1, workspace::PaneFindDirection::Previous)
        .expect("find previous to newer line");
    assert_ne!(
        wait_pane_find_event(fixture, presentation_id, 1).expect("second previous result"),
        workspace::PaneFindResult::NoMatch
    );
    assert_eq!(
        fixture
            .text(&[
                "display-message",
                "-p",
                "-t",
                "=work:",
                "#{copy_cursor_x}:#{copy_cursor_line}"
            ])
            .trim(),
        "6:needle three"
    );

    fixture.workspace.end_pane_find();
    fixture.wait(|| {
        fixture.text(&["display-message", "-p", "-t", "=work:", "#{pane_in_mode}"]) == "0"
    });

    // Ending Find takes the pane it searched out of copy mode, also after
    // another pane became active, and leaves that pane's own copy mode alone.
    let pane_a = fixture.text(&["display-message", "-p", "-t", "=work:", "#{pane_id}"]);
    fixture.run(&["split-window", "-h", "-t", "=work:", "/bin/sh"]);
    let pane_b = fixture.text(&["display-message", "-p", "-t", "=work:", "#{pane_id}"]);
    assert_ne!(pane_a, pane_b);
    fixture.run(&[
        "send-keys",
        "-t",
        &pane_b,
        "printf 'pane-b-token\\n'",
        "Enter",
    ]);
    fixture.wait(|| {
        fixture
            .text(&["capture-pane", "-p", "-t", &pane_b])
            .contains("pane-b-token")
    });
    fixture.run(&["select-pane", "-t", &pane_a]);
    fixture
        .workspace
        .search_active_pane(presentation_id, 5, "needle".into())
        .expect("search pane A");
    assert_ne!(
        wait_pane_find_event(fixture, presentation_id, 5).expect("pane A search result"),
        workspace::PaneFindResult::NoMatch
    );
    assert_eq!(
        fixture.text(&["display-message", "-p", "-t", &pane_a, "#{pane_in_mode}"]),
        "1"
    );
    fixture.run(&["select-pane", "-t", &pane_b]);
    fixture.run(&["copy-mode", "-t", &pane_b]);
    assert_eq!(
        fixture.text(&["display-message", "-p", "-t", &pane_b, "#{pane_in_mode}"]),
        "1"
    );
    fixture.workspace.end_pane_find();
    fixture
        .wait(|| fixture.text(&["display-message", "-p", "-t", &pane_a, "#{pane_in_mode}"]) == "0");
    assert_eq!(
        fixture.text(&["display-message", "-p", "-t", &pane_b, "#{pane_in_mode}"]),
        "1"
    );
    fixture.run(&["send-keys", "-t", &pane_b, "-X", "cancel"]);

    // Searching pane B after pane A takes pane A out of copy mode.
    fixture.run(&["select-pane", "-t", &pane_a]);
    fixture
        .workspace
        .search_active_pane(presentation_id, 6, "needle".into())
        .expect("search pane A before switching to B");
    assert_ne!(
        wait_pane_find_event(fixture, presentation_id, 6).expect("pane A search before B"),
        workspace::PaneFindResult::NoMatch
    );
    fixture.run(&["select-pane", "-t", &pane_b]);
    fixture
        .workspace
        .search_active_pane(presentation_id, 7, "pane-b-token".into())
        .expect("search pane B");
    assert_ne!(
        wait_pane_find_event(fixture, presentation_id, 7).expect("pane B search result"),
        workspace::PaneFindResult::NoMatch
    );
    fixture
        .wait(|| fixture.text(&["display-message", "-p", "-t", &pane_a, "#{pane_in_mode}"]) == "0");
    assert_eq!(
        fixture.text(&["display-message", "-p", "-t", &pane_b, "#{pane_in_mode}"]),
        "1"
    );

    // A step is for the pane that was searched. Once another pane is
    // active, Find fails instead of moving a selection nobody is looking at.
    fixture.run(&["select-pane", "-t", &pane_a]);
    fixture
        .workspace
        .navigate_pane_find(presentation_id, 7, workspace::PaneFindDirection::Next)
        .expect("step after another pane became active");
    assert_eq!(
        wait_pane_find_event(fixture, presentation_id, 7).expect_err("a refused step"),
        "The attached tmux session changed."
    );
    fixture.workspace.end_pane_find();
    fixture
        .wait(|| fixture.text(&["display-message", "-p", "-t", &pane_b, "#{pane_in_mode}"]) == "0");
    fixture.run(&["kill-pane", "-t", &pane_b]);

    // Queries with shell/tmux metacharacters and leading dashes search literally.
    let literal = "match;\"x\" #{pane_id} \\ q't $HOME ${x} -lead";
    let quoted_literal = format!("'{}'", literal.replace('\'', "'\\''"));
    fixture.run(&[
        "send-keys",
        "-t",
        "=work:",
        &format!("printf '%s\\n' {quoted_literal}"),
        "Enter",
    ]);
    fixture.wait(|| {
        fixture
            .text(&["capture-pane", "-p", "-t", "=work:"])
            .contains(literal)
    });
    fixture
        .workspace
        .search_active_pane(presentation_id, 2, literal.into())
        .expect("search literal metacharacters");
    assert_ne!(
        wait_pane_find_event(fixture, presentation_id, 2).expect("literal result"),
        workspace::PaneFindResult::NoMatch
    );

    // A query that starts with a dash is text, not an option to tmux.
    fixture
        .workspace
        .search_active_pane(presentation_id, 8, "-lead".into())
        .expect("search a query that starts with a dash");
    assert_ne!(
        wait_pane_find_event(fixture, presentation_id, 8).expect("dash result"),
        workspace::PaneFindResult::NoMatch
    );

    fixture
        .workspace
        .search_active_pane(presentation_id, 3, "absent-find-value".into())
        .expect("search absent value");
    assert_eq!(
        wait_pane_find_event(fixture, presentation_id, 3).expect("absent result"),
        workspace::PaneFindResult::NoMatch
    );

    fixture.workspace.end_pane_find();
    fixture.wait(|| {
        fixture.text(&["display-message", "-p", "-t", "=work:", "#{pane_in_mode}"]) == "0"
    });

    // Switching the attached client to another session rejects Find cleanly
    // without putting either session into copy mode.
    fixture.run(&["new-session", "-d", "-s", "find-other", "/bin/sh"]);
    let client_tty = fixture.text(&["list-clients", "-t", "=work:", "-F", "#{client_tty}"]);
    fixture.run(&["switch-client", "-c", &client_tty, "-t", "=find-other:"]);
    let _ = fixture.workspace.drain_events();
    fixture
        .workspace
        .search_active_pane(presentation_id, 4, "needle".into())
        .expect("enqueue find after switch-client");
    let err =
        wait_pane_find_event(fixture, presentation_id, 4).expect_err("expected target changed");
    assert_eq!(err, "The attached tmux session changed.");
    assert_eq!(
        fixture.text(&["display-message", "-p", "-t", "=work:", "#{pane_in_mode}"]),
        "0"
    );
    assert_eq!(
        fixture.text(&[
            "display-message",
            "-p",
            "-t",
            "=find-other:",
            "#{pane_in_mode}"
        ]),
        "0"
    );
    fixture.run(&["switch-client", "-c", &client_tty, "-t", "=work:"]);
    fixture.run(&["kill-session", "-t", "=find-other:"]);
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

    verify_tmux_pane_find(&fixture);
    verify_tmux_pane_splits(&fixture);

    // A window that detaches with Find open ends the search afterwards, as
    // the Find bar does when its terminal goes away. Leaving copy mode needs
    // no attached client.
    if fixture.workspace.snapshot().supports_pane_find()
        && let workspace::WorkspaceContent::Terminal {
            presentation_id, ..
        } = fixture.workspace.snapshot().content()
    {
        let presentation_id = *presentation_id;
        fixture.run(&[
            "send-keys",
            "-t",
            "=work:",
            "printf 'detach-find-marker\\n'",
            "Enter",
        ]);
        fixture.wait(|| {
            fixture
                .text(&["capture-pane", "-p", "-t", "=work:"])
                .contains("detach-find-marker")
        });
        let _ = fixture.workspace.drain_events();
        fixture
            .workspace
            .search_active_pane(presentation_id, 99, "detach-find-marker".into())
            .expect("start find before detach");
        assert_ne!(
            wait_pane_find_event(&fixture, presentation_id, 99).expect("find before detach"),
            workspace::PaneFindResult::NoMatch
        );
        assert_eq!(
            fixture.text(&["display-message", "-p", "-t", "=work:", "#{pane_in_mode}"]),
            "1"
        );
    }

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
    fixture.workspace.end_pane_find();
    fixture.wait(|| {
        fixture.text(&["display-message", "-p", "-t", "=work:", "#{pane_in_mode}"]) == "0"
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
        ("done 103 codex", Some("Codex finished")),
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

    // Attaching while unfocused keeps Done visible; focusing verifies the
    // active tmux client and acknowledges the finished turn.
    fixture.run(&[
        "set-option",
        "-p",
        "-t",
        "=work:",
        "@kwt_agent",
        "done 104 codex",
    ]);
    fixture.workspace.refresh().unwrap();
    fixture.wait(|| {
        fixture.workspace.snapshot().hosts()[0]
            .tmux_agent_activity("work", None)
            .map(workspace::AgentActivity::label)
            .as_deref()
            == Some("Codex finished")
    });
    let selection = fixture.selection("work");
    fixture.workspace.attach(&selection).unwrap();
    fixture.wait_terminal("work");
    assert_eq!(
        fixture.workspace.snapshot().hosts()[0]
            .tmux_agent_activity("work", None)
            .map(workspace::AgentActivity::label)
            .as_deref(),
        Some("Codex finished")
    );
    fixture.workspace.set_window_focused(true);
    fixture.wait(|| {
        fixture.workspace.snapshot().hosts()[0]
            .tmux_agent_activity("work", None)
            .is_none()
    });
}

#[test]
fn image_paste_stages_png_locally_and_pastes_path_into_tmux() {
    use std::os::unix::fs::PermissionsExt;

    let Some(fixture) = Fixture::new(
        "image_paste_stages_png_locally_and_pastes_path_into_tmux",
        "C.UTF-8",
    ) else {
        return;
    };
    let selection = fixture.selection("work");
    fixture.workspace.attach(&selection).unwrap();
    fixture.wait_terminal("work");
    fixture.shell_probe("image-paste-ready");

    let snapshot = fixture.workspace.snapshot();
    assert!(snapshot.supports_tmux_image_paste());
    let WorkspaceContent::Terminal {
        presentation_id, ..
    } = snapshot.content()
    else {
        panic!("expected attached tmux terminal");
    };
    let presentation_id = *presentation_id;

    let payload = b"\x89PNG\r\n\x1a\nlocal-live-image-paste-payload".to_vec();
    fixture
        .workspace
        .paste_tmux_image(presentation_id, payload.clone())
        .unwrap();

    let mut staged_path = None;
    fixture.wait(|| {
        let (events, _) = fixture.workspace.drain_events();
        for event in events {
            if let WorkspaceEvent::Error(message) = event {
                panic!("image paste failed: {message}");
            }
        }
        let pane = fixture.text(&["capture-pane", "-p", "-J", "-t", "=work:"]);
        if let Some(found) = pane.split_whitespace().find(|token| {
            token.contains("/.ghosthub/paste-images/paste-") && token.strip_suffix(".png").is_some()
        }) {
            staged_path = Some(found.to_owned());
            return true;
        }
        false
    });

    let staged_path = staged_path.expect("staged path appeared in tmux pane");
    let path = std::path::Path::new(&staged_path);
    assert_eq!(std::fs::read(path).expect("read staged png"), payload);
    let file_mode = std::fs::metadata(path)
        .expect("file metadata")
        .permissions()
        .mode()
        & 0o777;
    let dir_mode = std::fs::metadata(path.parent().expect("paste-images dir"))
        .expect("dir metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600);
    assert_eq!(dir_mode, 0o700);
    let _ = std::fs::remove_file(path);
}
