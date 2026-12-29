use std::{
    fs,
    sync::atomic::{AtomicU64, Ordering},
};

use config::{ApplicationConfig, Roots, TerminalAppearance, TerminalTheme};
use host::{LocalConfig, WslExecutable};
use workspace::{
    Appearance, AppearanceSettingsDraft, HostConnectionState, LocalHostSpec, Workspace,
    WorkspaceContent, WorkspaceSnapshot,
};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn settings_fixture() -> (std::path::PathBuf, Roots, Workspace) {
    let root = std::env::temp_dir().join(format!(
        "ghosthub-settings-{}-{}",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let value = root.to_string_lossy().into_owned();
    let roots = Roots {
        ghosthub_home: value.clone(),
        config: value.clone(),
        state: value.clone(),
        helpers: value,
    };
    let config = ApplicationConfig::from_toml(
        "[terminal]\nfont-size = 18\n[[ssh-host]]\nname = 'Studio'\nhostname = 'studio.example'\n",
    )
    .unwrap();
    let workspace = Workspace::application_with_remote_hosts(
        TerminalAppearance::default(),
        None,
        Vec::new(),
        config,
        roots.clone(),
        None,
        None,
        Vec::new(),
    );
    (root, roots, workspace)
}

#[test]
fn keyboard_edits_merge_persist_and_reject_failed_writes_without_changing_hosts() {
    use workspace::ShortcutAction;
    let (root, roots, workspace) = settings_fixture();
    let other = workspace.open_scene();
    let hosts = workspace.snapshot().hosts().to_vec();
    workspace
        .set_shortcut(ShortcutAction::ToggleSidebar, Some("alt+b"))
        .unwrap();
    other
        .set_shortcut(ShortcutAction::NextSession, Some("alt+right"))
        .unwrap();
    let saved = ApplicationConfig::load(&roots).unwrap();
    assert_eq!(
        workspace
            .configured_keyboard()
            .binding(ShortcutAction::NextSession)
            .unwrap()
            .config_value(),
        "alt+right"
    );
    assert_eq!(
        saved
            .keyboard()
            .binding(ShortcutAction::ToggleSidebar)
            .unwrap()
            .config_value(),
        "alt+b"
    );
    assert_eq!(saved.terminal().font_size(), 18);
    assert_eq!(saved.ssh_hosts()[0].hostname(), "studio.example");
    assert_eq!(workspace.snapshot().hosts(), hosts);
    let before = other.configured_keyboard();
    assert!(
        other
            .set_shortcut(ShortcutAction::PreviousSession, Some("alt+b"))
            .is_err()
    );
    assert_eq!(other.configured_keyboard(), before);
    assert_eq!(ApplicationConfig::load(&roots).unwrap().keyboard(), &before);
    let path = root.join("config.toml");
    let original = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(
        other
            .set_shortcut(ShortcutAction::PreviousSession, Some("none"))
            .is_err()
    );
    assert_eq!(
        other.configured_keyboard(),
        before,
        "failed save must not activate the new binding"
    );
    fs::remove_dir(&path).unwrap();
    fs::write(&path, original).unwrap();
    workspace.close();
    assert!(
        workspace
            .set_shortcut(ShortcutAction::ToggleSidebar, None)
            .is_err()
    );
    assert_eq!(other.configured_keyboard(), before);
    other.close();
    let restarted = Workspace::application_with_remote_hosts(
        TerminalAppearance::default(),
        None,
        Vec::new(),
        saved,
        roots,
        None,
        None,
        Vec::new(),
    );
    assert_eq!(restarted.configured_keyboard(), before);
    restarted
        .set_shortcut(ShortcutAction::ToggleSidebar, None)
        .unwrap();
    assert_eq!(
        restarted
            .configured_keyboard()
            .binding(ShortcutAction::ToggleSidebar)
            .unwrap()
            .config_value(),
        "ctrl+shift+b"
    );
    restarted.close();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sidebar_edits_merge_across_windows_and_survive_restart_without_changing_hosts() {
    use workspace::{BackendLabel, SidebarRowHeight, SidebarSort};
    let (root, roots, workspace) = settings_fixture();
    let other = workspace.open_scene();
    let before = other.snapshot().revision();
    workspace
        .update_sidebar(|settings| {
            settings.backend_label = BackendLabel::Dot;
            settings.row_height = SidebarRowHeight::Compact;
            settings.hide_root_checkout = true;
            settings.hidden_session_patterns =
                vec![" scratch-* ".into(), String::new(), "scratch-*".into()];
        })
        .unwrap();
    other
        .update_sidebar(|settings| settings.session_sort = SidebarSort::Name)
        .unwrap();
    assert!(other.snapshot().revision() > before);
    assert_eq!(
        workspace.configured_sidebar().backend_label,
        BackendLabel::Dot
    );
    assert_eq!(
        workspace.configured_sidebar().session_sort,
        SidebarSort::Name
    );
    let loaded = ApplicationConfig::load(&roots).unwrap();
    assert_eq!(loaded.sidebar().row_height, SidebarRowHeight::Compact);
    assert!(loaded.sidebar().hide_root_checkout);
    assert!(other.configured_sidebar().hides_tmux_session("scratch-api"));
    assert_eq!(loaded.sidebar().hidden_session_patterns, ["scratch-*"]);
    assert_eq!(loaded.ssh_hosts()[0].name(), "Studio");
    assert_eq!(loaded.terminal().font_size(), 18);
    workspace.close();
    assert!(
        workspace
            .update_sidebar(|settings| settings.backend_label = BackendLabel::Text)
            .is_err()
    );
    assert_eq!(other.configured_sidebar().backend_label, BackendLabel::Dot);
    other.close();
    let restarted = Workspace::application_with_remote_hosts(
        TerminalAppearance::default(),
        None,
        Vec::new(),
        loaded,
        roots,
        None,
        None,
        Vec::new(),
    );
    assert_eq!(
        restarted.configured_sidebar().session_sort,
        SidebarSort::Name
    );
    assert_eq!(
        restarted.configured_sidebar().backend_label,
        BackendLabel::Dot
    );
    assert!(
        restarted
            .configured_sidebar()
            .hides_tmux_session("scratch-api")
    );
    restarted
        .update_sidebar(|settings| settings.hidden_session_patterns.clear())
        .unwrap();
    assert!(
        !restarted
            .configured_sidebar()
            .hides_tmux_session("scratch-api")
    );
    restarted.close();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn application_facade_projects_one_consistent_snapshot_per_client() {
    let spec = LocalHostSpec::available(
        LocalConfig::with_distro("Ubuntu").expect("valid WSL config"),
        WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe").expect("absolute WSL path"),
    );

    let workspace = Workspace::application(TerminalAppearance::default(), Some(spec));

    let snapshot = workspace.snapshot();
    assert!(matches!(snapshot.content(), WorkspaceContent::Shell));
    assert_eq!(snapshot.selected_host(), Some("wsl"));
    assert_eq!(snapshot.hosts().len(), 1);
    assert_eq!(
        snapshot.hosts()[0].connection(),
        HostConnectionState::Disconnected
    );
    assert!(snapshot.notice().is_none());
    assert!(snapshot.active_selection().is_none());
    assert!(snapshot.retained_selections().is_empty());

    // Draining events on an idle workspace observes nothing and publishes
    // nothing: clones of the facade keep reading the same revision.
    let clone = workspace.clone();
    let before = clone.snapshot().revision();
    let (events, has_more) = workspace.drain_events();
    assert!(events.is_empty());
    assert!(!has_more);
    assert_eq!(clone.snapshot().revision(), before);
}

#[test]
fn connecting_enabled_hosts_without_a_host_is_a_no_op() {
    let workspace = Workspace::application(TerminalAppearance::default(), None);

    workspace
        .connect_enabled_hosts()
        .expect("no enabled hosts is successful");

    assert!(workspace.snapshot().hosts().is_empty());
}

#[test]
fn preview_workspace_cannot_accidentally_start_host_discovery() {
    let workspace = workspace::Workspace::preview(WorkspaceSnapshot::ready(
        Appearance::default(),
        "Ubuntu",
        Vec::new(),
    ));

    assert_eq!(
        workspace
            .refresh()
            .expect_err("preview must stay inert")
            .to_string(),
        "preview workspace cannot refresh the local host"
    );
}

#[test]
fn saved_appearance_is_persisted_and_published_without_rebuilding_hosts() {
    let root = std::env::temp_dir().join(format!(
        "ghosthub-workspace-appearance-{}-{}",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let value = root.to_string_lossy().into_owned();
    let roots = Roots {
        ghosthub_home: value.clone(),
        config: value.clone(),
        state: value.clone(),
        helpers: value,
    };
    let workspace = Workspace::application_with_remote_hosts(
        TerminalAppearance::default(),
        None,
        Vec::new(),
        ApplicationConfig::default(),
        roots.clone(),
        None,
        None,
        Vec::new(),
    );

    workspace
        .save_appearance(&AppearanceSettingsDraft {
            theme: TerminalTheme::Custom,
            font_family: "Iosevka Term".to_owned(),
            font_size: "16".to_owned(),
            background: "#102030".to_owned(),
            foreground: "#f0e0d0".to_owned(),
        })
        .expect("save appearance");

    let snapshot = workspace.snapshot();
    assert_eq!(snapshot.appearance().font_family(), "Iosevka Term");
    assert_eq!(snapshot.appearance().font_size(), 16);
    assert_eq!(snapshot.appearance().background(), 0x10_20_30);
    assert_eq!(snapshot.appearance().foreground(), 0xf0_e0_d0);
    assert!(snapshot.hosts().is_empty());
    assert_eq!(
        ApplicationConfig::load(&roots)
            .expect("reload application config")
            .terminal()
            .font_family(),
        "Iosevka Term"
    );
    fs::remove_dir_all(root).expect("remove temporary config root");
}

#[test]
fn saved_terminal_settings_are_persisted_and_published_without_rebuilding_hosts() {
    let root = std::env::temp_dir().join(format!(
        "ghosthub-workspace-terminal-settings-{}-{}",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let value = root.to_string_lossy().into_owned();
    let roots = Roots {
        ghosthub_home: value.clone(),
        config: value.clone(),
        state: value.clone(),
        helpers: value,
    };
    let workspace = Workspace::application_with_remote_hosts(
        TerminalAppearance::default(),
        None,
        Vec::new(),
        ApplicationConfig::default(),
        roots.clone(),
        None,
        None,
        Vec::new(),
    );
    let draft = workspace::TerminalSettingsDraft {
        cursor_style: workspace::CursorStyle::Underline,
        allow_shell_integration_cursor: true,
        hide_mouse_while_typing: false,
        copy_on_select: false,
        allow_remote_clipboard_write: false,
        confirm_before_quitting: false,
    };
    assert!(workspace.hide_mouse_while_typing());
    assert!(workspace.confirm_before_quitting());
    assert!(workspace.is_last_open_window());
    let second_window = workspace.open_window(workspace::WindowFrame {
        x: 20,
        y: 20,
        width: 900,
        height: 600,
    });
    assert!(!workspace.is_last_open_window());
    assert!(!second_window.is_last_open_window());
    second_window.close_window();
    drop(second_window);
    assert!(workspace.is_last_open_window());

    workspace
        .save_terminal_settings(&draft)
        .expect("save terminal settings");

    assert!(!workspace.hide_mouse_while_typing());
    assert!(!workspace.confirm_before_quitting());
    let snapshot = workspace.snapshot();
    assert_eq!(snapshot.appearance().cursor_style(), draft.cursor_style);
    assert!(snapshot.appearance().allow_shell_integration_cursor());
    assert!(!snapshot.appearance().hide_mouse_while_typing());
    assert!(!snapshot.appearance().copy_on_select());
    assert!(!snapshot.appearance().allow_remote_clipboard_write());
    assert!(!snapshot.appearance().confirm_before_quitting());
    assert!(snapshot.hosts().is_empty());
    let loaded = ApplicationConfig::load(&roots).expect("reload application config");
    assert_eq!(loaded.terminal().cursor_style(), draft.cursor_style);
    assert!(loaded.terminal().allow_shell_integration_cursor());
    assert!(!loaded.terminal().hide_mouse_while_typing());
    assert!(!loaded.terminal().copy_on_select());
    assert!(!loaded.terminal().confirm_before_quitting());
    let mut appearance = workspace.configured_appearance();
    appearance.font_size = "18".into();
    workspace
        .save_appearance(&appearance)
        .expect("save appearance");
    let reloaded = ApplicationConfig::load(&roots).unwrap();
    assert!(!reloaded.terminal().copy_on_select());
    assert!(!reloaded.terminal().confirm_before_quitting());
    assert!(!loaded.terminal().allow_remote_clipboard_write());
    workspace.close();
    drop(workspace);
    fs::remove_dir_all(root).expect("remove temporary config root");
}

#[test]
fn font_zoom_is_window_scoped_and_reset_uses_the_latest_saved_size() {
    use workspace::TerminalFontZoom;
    let (root, roots, workspace) = settings_fixture();
    let draft = workspace.configured_appearance();
    workspace.save_appearance(&draft).unwrap();
    let other = workspace.open_scene();
    let path = root.join("config.toml");
    let original = fs::read(&path).unwrap();
    let hosts = workspace.snapshot().hosts().to_vec();
    let revision = workspace.snapshot().revision();
    workspace
        .zoom_terminal_font(TerminalFontZoom::Increase)
        .unwrap();
    workspace
        .zoom_terminal_font(TerminalFontZoom::Increase)
        .unwrap();
    assert_eq!(workspace.snapshot().appearance().font_size(), 20);
    assert!(workspace.snapshot().revision() > revision);
    assert_eq!(other.snapshot().appearance().font_size(), 18);
    other
        .zoom_terminal_font(TerminalFontZoom::Decrease)
        .unwrap();
    assert_eq!(other.snapshot().appearance().font_size(), 17);
    assert_eq!(workspace.configured_appearance().font_size, "18");
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(workspace.snapshot().hosts(), hosts);
    let mut changed = workspace.configured_appearance();
    changed.font_size = "24".to_owned();
    other.save_appearance(&changed).unwrap();
    assert_eq!(workspace.snapshot().appearance().font_size(), 20);
    let fresh = workspace.open_scene();
    assert_eq!(fresh.snapshot().appearance().font_size(), 24);
    workspace
        .zoom_terminal_font(TerminalFontZoom::Reset)
        .unwrap();
    assert_eq!(workspace.snapshot().appearance().font_size(), 24);
    assert_eq!(other.snapshot().appearance().font_size(), 17);
    assert_eq!(
        ApplicationConfig::load(&roots)
            .unwrap()
            .terminal()
            .font_size(),
        24
    );
    workspace.close();
    assert!(
        workspace
            .zoom_terminal_font(TerminalFontZoom::Increase)
            .is_err()
    );
    assert_eq!(other.snapshot().appearance().font_size(), 17);
    other.close();
    fresh.close();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn font_zoom_stops_at_the_supported_point_sizes() {
    use workspace::TerminalFontZoom;
    for (size, command, expected) in [
        (1, TerminalFontZoom::Decrease, 1),
        (u16::MAX, TerminalFontZoom::Increase, u16::MAX),
        (18, TerminalFontZoom::Decrease, 17),
    ] {
        let appearance =
            TerminalAppearance::new("monospace", size, "#101010", "#eeeeee", false).unwrap();
        let workspace = Workspace::preview(WorkspaceSnapshot::shell(appearance.into(), Vec::new()));
        workspace.zoom_terminal_font(command).unwrap();
        assert_eq!(workspace.snapshot().appearance().font_size(), expected);
    }
}

#[test]
fn the_window_frame_is_saved_for_the_next_launch() {
    use workspace::WindowFrame;
    let (root, roots, workspace) = settings_fixture();
    assert_eq!(workspace.saved_window_frame(), None);

    // Only the last frame of a drag matters.
    for width in [900, 1000, 1280] {
        workspace.record_window_frame(WindowFrame {
            x: 40,
            y: -12,
            width,
            height: 800,
        });
    }
    // Closing the last window writes what is queued.
    workspace.close();

    let config = ApplicationConfig::load(&roots).unwrap();
    let relaunched = Workspace::application_with_remote_hosts(
        TerminalAppearance::default(),
        None,
        Vec::new(),
        config,
        roots,
        None,
        None,
        Vec::new(),
    );
    assert_eq!(
        relaunched.saved_window_frame(),
        Some(WindowFrame {
            x: 40,
            y: -12,
            width: 1280,
            height: 800,
        })
    );
    relaunched.close();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_workspace_without_a_state_root_saves_no_window_frame() {
    use workspace::WindowFrame;
    let workspace = Workspace::preview(WorkspaceSnapshot::ready(
        Appearance::default(),
        "Ubuntu",
        Vec::new(),
    ));
    workspace.record_window_frame(WindowFrame {
        x: 0,
        y: 0,
        width: 1100,
        height: 720,
    });
    assert_eq!(workspace.saved_window_frame(), None);
}

#[test]
fn the_open_session_is_saved_for_the_next_launch_until_it_is_closed() {
    use workspace::SessionSelection;
    let relaunch = |roots: &Roots| {
        Workspace::application_with_remote_hosts(
            TerminalAppearance::default(),
            None,
            Vec::new(),
            ApplicationConfig::load(roots).unwrap(),
            roots.clone(),
            None,
            None,
            Vec::new(),
        )
    };
    let (root, roots, workspace) = settings_fixture();
    assert!(workspace.saved_session_restore().is_none());
    workspace.remember_open_session(Some(&SessionSelection::new(
        "ssh:studio",
        "studio",
        "first",
    )));
    workspace.remember_open_session(Some(&SessionSelection::new("ssh:studio", "studio", "work")));
    workspace.close();

    let relaunched = relaunch(&roots);
    let mut pending = relaunched.saved_session_restore().expect("saved session");
    assert_eq!(
        (pending.host_id(), pending.session()),
        ("ssh:studio", "work")
    );
    assert!(relaunched.session_restore_is_current(&mut pending));
    // Detaching leaves nothing to reopen.
    relaunched.remember_open_session(None);
    relaunched.close();

    let again = relaunch(&roots);
    assert!(again.saved_session_restore().is_none());
    again.close();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn herdr_zellij_rex_and_protected_worktree_descriptors_persist_across_relaunch() {
    use workspace::{SessionKind, SessionSelection};
    let relaunch = |roots: &Roots| {
        Workspace::application_with_remote_hosts(
            TerminalAppearance::default(),
            None,
            Vec::new(),
            ApplicationConfig::load(roots).unwrap(),
            roots.clone(),
            None,
            None,
            Vec::new(),
        )
    };
    let (root, roots, workspace) = settings_fixture();
    let cases = [
        (
            SessionSelection::herdr("ssh:studio", "studio", "agent"),
            SessionKind::Herdr,
            false,
            "agent",
        ),
        (
            SessionSelection::zellij("ssh:studio", "studio", "build"),
            SessionKind::Zellij,
            false,
            "build",
        ),
        (
            SessionSelection::rex("ssh:studio", "studio", "session:alpha"),
            SessionKind::Rex,
            false,
            "session:alpha",
        ),
        (
            SessionSelection::kwt_workspace(
                "ssh:studio",
                "studio",
                "widget-pr-17",
                host::KwtTmuxAttachMode::Protected,
                Some("kwt-pr-a1b2".to_owned()),
                "/worktrees/pr-17",
                Some("11111111111111111111111111111111".to_owned()),
            ),
            SessionKind::Tmux,
            true,
            "widget-pr-17",
        ),
    ];
    workspace.close();

    for (selection, expected_kind, expected_protected, expected_session) in cases {
        let writer = relaunch(&roots);
        writer.remember_open_session(Some(&selection));
        writer.close();

        let reopened = relaunch(&roots);
        let pending = reopened
            .saved_session_restore()
            .expect("saved session across relaunch");
        assert_eq!(pending.host_id(), "ssh:studio");
        assert_eq!(pending.endpoint(), "studio");
        assert_eq!(pending.session(), expected_session);
        assert_eq!(pending.kind(), expected_kind);
        assert_eq!(pending.is_protected_worktree(), expected_protected);
        reopened.close();
    }

    let cleaner = relaunch(&roots);
    cleaner.remember_open_session(None);
    cleaner.close();
    let final_launch = relaunch(&roots);
    assert!(final_launch.saved_session_restore().is_none());
    final_launch.close();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn quitting_while_restore_is_expired_preserves_the_saved_session() {
    use std::time::Instant;
    use workspace::{
        HostConnectionState, HostItem, RestoreExpiryReason, RestoreStep, SessionSelection,
    };

    let relaunch = |roots: &Roots| {
        Workspace::application_with_remote_hosts(
            TerminalAppearance::default(),
            None,
            Vec::new(),
            ApplicationConfig::load(roots).unwrap(),
            roots.clone(),
            None,
            None,
            Vec::new(),
        )
    };
    let (root, roots, workspace) = settings_fixture();
    workspace.remember_open_session(Some(&SessionSelection::herdr(
        "ssh:studio",
        "studio",
        "agent",
    )));
    workspace.close();

    // Relaunch and expire the pending restore without dismissing or opening
    // another session; closing preserves the saved descriptor for the next launch.
    let first = relaunch(&roots);
    let mut pending = first.saved_session_restore().expect("saved herdr session");
    let host = HostItem::ssh(
        "ssh:studio",
        "Studio",
        "studio",
        HostConnectionState::Ready,
        Vec::new(),
        None,
    );
    assert_eq!(
        pending.step(&[host], Instant::now() + std::time::Duration::from_mins(10)),
        RestoreStep::Expired(RestoreExpiryReason::TimedOut)
    );
    let _expired = pending.into_expired(RestoreExpiryReason::TimedOut);
    first.close();

    let second = relaunch(&roots);
    let restored = second
        .saved_session_restore()
        .expect("saved session preserved across quit while expired");
    assert_eq!(
        (restored.host_id(), restored.session()),
        ("ssh:studio", "agent")
    );
    second.close();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn every_open_window_is_reopened_and_a_closed_one_is_forgotten() {
    use workspace::{SessionSelection, WindowFrame};
    let relaunch = |roots: &Roots| {
        Workspace::application_with_remote_hosts(
            TerminalAppearance::default(),
            None,
            Vec::new(),
            ApplicationConfig::load(roots).unwrap(),
            roots.clone(),
            None,
            None,
            Vec::new(),
        )
    };
    let frame = |x| WindowFrame {
        x,
        y: 0,
        width: 1000,
        height: 700,
    };
    let session = |name| SessionSelection::new("ssh:studio", "studio", name);
    let shown = |windows: &[Workspace]| {
        windows
            .iter()
            .map(|window| {
                let restore = window.saved_session_restore();
                (
                    window.saved_window_frame().map(|frame| frame.x),
                    restore.map(|pending| pending.session().to_owned()),
                )
            })
            .collect::<Vec<_>>()
    };
    let (root, roots, first) = settings_fixture();
    first.record_window_frame(frame(10));
    first.remember_open_session(Some(&session("api")));
    // Empty additional window: only its initial unmaximized frame is recorded
    // at creation (no later move, resize, or restorable session — the same as
    // a window that stays empty or is maximized before quitting).
    let _second = first.open_window(frame(20));
    let third = first.open_window(frame(30));
    third.remember_open_session(Some(&session("notes")));
    // Quitting keeps every window, including the empty additional one.
    first.close_all_windows();

    let relaunched = relaunch(&roots);
    let windows = relaunched.launch_windows();
    assert_eq!(
        shown(&windows),
        [
            (Some(10), Some("api".to_owned())),
            (Some(20), None),
            (Some(30), Some("notes".to_owned())),
        ]
    );
    // A new window starts empty beside the reopened ones, and closing a window
    // with a saved session then immediately reusing its key must never restore
    // the closed window's session or stale frame.
    let fourth = relaunched.open_window(frame(40));
    assert_eq!(shown(std::slice::from_ref(&fourth)), [(None, None)]);
    fourth.close_window();

    windows[2].close_window();
    let reused = relaunched.open_window(frame(50));
    assert_eq!(shown(std::slice::from_ref(&reused)), [(None, None)]);
    // Quitting after reusing the key persists the new window's initial frame
    // with no session rather than the closed window's old session.
    relaunched.close_all_windows();

    let after_reuse = relaunch(&roots);
    let reopened = after_reuse.launch_windows();
    assert_eq!(
        shown(&reopened),
        [
            (Some(10), Some("api".to_owned())),
            (Some(20), None),
            (Some(50), None),
        ]
    );

    // Closing windows while another stays open forgets them; the last one
    // closed is kept.
    reopened[0].close_window();
    reopened[2].close_window();
    reopened[1].close_window();
    let again = relaunch(&roots).launch_windows();
    assert_eq!(shown(&again), [(Some(20), None)]);
    again[0].close_window();
    fs::remove_dir_all(root).unwrap();
}
