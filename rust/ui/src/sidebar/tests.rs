use super::*;

#[test]
fn mixed_backend_rows_keep_their_own_lifecycle_actions() {
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Ready,
        vec![workspace::SessionItem::new("review", 0)],
        None,
    )
    .with_zellij_sessions(vec![workspace::SessionItem::new("review", 0)])
    .with_herdr_sessions(vec![
        workspace::HerdrSessionItem::new("review", false, HerdrSessionState::Running),
        workspace::HerdrSessionItem::new("notes", false, HerdrSessionState::Stopped),
        workspace::HerdrSessionItem::new("default", true, HerdrSessionState::Stopped),
    ]);
    let active = SessionSelection::herdr("studio", "studio.example", "review");
    let rows = sessions(&host, Some(&active), &[], &SidebarPreferences::default());
    let actions: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.selection().kind(),
                row.selection().session(),
                row.actions(&host, false),
            )
        })
        .collect();
    assert_eq!(
        actions,
        vec![
            (
                workspace::SessionKind::Tmux,
                "review",
                vec![SessionRowAction::KillSession]
            ),
            (
                workspace::SessionKind::Zellij,
                "review",
                vec![SessionRowAction::KillSession]
            ),
            (
                workspace::SessionKind::Herdr,
                "review",
                vec![
                    SessionRowAction::Detach,
                    SessionRowAction::Herdr(HerdrRowAction::Stop)
                ]
            ),
            (
                workspace::SessionKind::Herdr,
                "default",
                vec![SessionRowAction::Herdr(HerdrRowAction::Restart)]
            ),
            (
                workspace::SessionKind::Herdr,
                "notes",
                vec![
                    SessionRowAction::Herdr(HerdrRowAction::Restart),
                    SessionRowAction::Herdr(HerdrRowAction::Delete)
                ]
            ),
        ]
    );
}

#[test]
fn control_tab_remains_representable_when_session_navigation_is_unavailable() {
    for shift in [false, true] {
        let mut key = gpui::Keystroke {
            key: "tab".to_owned(),
            key_char: None,
            modifiers: gpui::Modifiers {
                control: true,
                shift,
                ..gpui::Modifiers::default()
            },
        };
        assert!(terminal_key_input(&key, InputKeyEvent::Press).is_some());
        assert!(terminal_key_input(&key, InputKeyEvent::Release).is_some());
        key.modifiers.control = false;
        assert!(terminal_key_input(&key, InputKeyEvent::Press).is_some());
    }
}

#[test]
fn ordering_and_navigation_cross_backends_and_skip_stopped_sessions() {
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Ready,
        vec![
            workspace::SessionItem::new("zebra", 0),
            workspace::SessionItem::new("alpha", 0),
        ],
        None,
    )
    .with_zellij_sessions(vec![workspace::SessionItem::new("beta", 0)])
    .with_herdr_sessions(vec![
        workspace::HerdrSessionItem::new("aardvark", false, HerdrSessionState::Stopped),
        workspace::HerdrSessionItem::new("delta", false, HerdrSessionState::Running),
    ]);
    let mut preferences = SidebarPreferences::default();
    let rows = sessions(&host, None, &[], &preferences);
    assert_eq!(
        rows.iter()
            .map(|row| row.selection().session())
            .collect::<Vec<_>>(),
        ["alpha", "zebra", "beta", "delta", "aardvark"]
    );
    assert_eq!(
        adjacent_session(&rows, Some(rows[1].selection()), false)
            .unwrap()
            .kind(),
        workspace::SessionKind::Zellij
    );
    assert_eq!(
        adjacent_session(&rows, Some(rows[3].selection()), false)
            .unwrap()
            .session(),
        "alpha"
    );
    assert_eq!(
        adjacent_session(&rows, Some(rows[0].selection()), true)
            .unwrap()
            .session(),
        "delta"
    );

    preferences.session_sort = SidebarSort::Name;
    let rows = sessions(&host, None, &[], &preferences);
    assert_eq!(
        rows.iter()
            .map(|row| row.selection().session())
            .collect::<Vec<_>>(),
        ["alpha", "beta", "delta", "zebra", "aardvark"]
    );
}

#[test]
fn manual_drag_moves_across_backends_without_moving_same_named_sessions_on_other_hosts() {
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Ready,
        vec![workspace::SessionItem::new("same", 0)],
        None,
    )
    .with_zellij_sessions(vec![workspace::SessionItem::new("same", 0)]);
    let other = SessionSelection::new("other", "other.example", "same");
    let mut preferences = SidebarPreferences {
        session_order: vec![order_id(&other)],
        ..SidebarPreferences::default()
    };
    let rows = sessions(&host, None, &[], &preferences);
    move_session(
        &mut preferences,
        &rows,
        &order_id(rows[1].selection()),
        &order_id(rows[0].selection()),
    );
    let reordered = sessions(&host, None, &[], &preferences);
    assert_eq!(
        reordered[0].selection().kind(),
        workspace::SessionKind::Zellij
    );
    assert_eq!(
        reordered[1].selection().kind(),
        workspace::SessionKind::Tmux
    );
    assert_eq!(preferences.session_order.first(), Some(&order_id(&other)));
    preferences.session_sort = SidebarSort::Backend;
    move_session(
        &mut preferences,
        &rows,
        &order_id(rows[0].selection()),
        &order_id(rows[1].selection()),
    );
    preferences.session_sort = SidebarSort::Manual;
    assert_eq!(
        sessions(&host, None, &[], &preferences)[0]
            .selection()
            .kind(),
        workspace::SessionKind::Zellij
    );
}

#[test]
fn navigation_leaves_a_hidden_worktree_in_both_directions() {
    let host = settings::sample_host();
    let active = SessionSelection::kwt_workspace(
        "preview",
        "studio.example",
        "atlas/main",
        KwtTmuxAttachMode::Direct,
        None,
        "/projects/atlas",
        None,
    );
    let rows = sessions(&host, Some(&active), &[], &SidebarPreferences::default());
    assert_eq!(
        adjacent_session(&rows, Some(&active), false),
        Some(SessionSelection::new("preview", "studio.example", "build"))
    );
    assert_eq!(
        adjacent_session(&rows, Some(&active), true),
        Some(SessionSelection::herdr(
            "preview",
            "studio.example",
            "review"
        ))
    );
}

#[test]
fn navigation_uses_the_only_destination_and_preserves_terminal_keys_without_one() {
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Ready,
        vec![workspace::SessionItem::new("build", 0)],
        None,
    );
    let rows = sessions(&host, None, &[], &SidebarPreferences::default());
    let hidden = SessionSelection::new("studio", "studio.example", "hidden");
    let build = SessionSelection::new("studio", "studio.example", "build");
    for backwards in [false, true] {
        assert_eq!(
            adjacent_session(&rows, Some(&hidden), backwards),
            Some(build.clone())
        );
        assert_eq!(
            adjacent_session(&rows, None, backwards),
            Some(build.clone())
        );
        assert_eq!(adjacent_session(&rows, Some(&build), backwards), None);
        assert_eq!(adjacent_session(&[], Some(&hidden), backwards), None);
    }
}

#[test]
fn showing_worktree_sessions_preserves_the_exact_open_and_kill_target() {
    let host = settings::sample_host();
    let mut preferences = SidebarPreferences::default();
    assert!(
        !sessions(&host, None, &[], &preferences)
            .iter()
            .any(|row| row.selection().session() == "atlas/main")
    );
    preferences.hide_worktree_sessions = false;
    let rows = sessions(&host, None, &[], &preferences);
    let row = rows
        .iter()
        .find(|row| row.selection().session() == "atlas/main")
        .expect("visible worktree session");
    assert_eq!(
        row.selection(),
        &SessionSelection::new("preview", "studio.example", "atlas/main")
    );
    assert!(row.can_navigate());
    assert_eq!(row.actions(&host, false), [SessionRowAction::KillSession]);
}

#[test]
fn unregistered_worktree_reopens_its_client_but_kills_the_discovered_session() {
    let host = settings::sample_host().with_kwt_inventory(Vec::new(), Vec::new());
    let retained = SessionSelection::kwt_workspace(
        "preview",
        "studio.example",
        "atlas/main",
        KwtTmuxAttachMode::Direct,
        None,
        "/projects/atlas",
        None,
    );
    let rows = sessions(
        &host,
        None,
        std::slice::from_ref(&retained),
        &SidebarPreferences::default(),
    );
    let row = rows
        .iter()
        .find(|row| row.selection().session() == "atlas/main")
        .unwrap();
    assert!(row.can_navigate());
    assert_eq!(row.selection(), &retained);
    assert_eq!(row.actions(&host, false), [SessionRowAction::KillSession]);
    assert_eq!(
        row.action_selection(),
        &SessionSelection::new("preview", "studio.example", "atlas/main")
    );
}

#[test]
fn retained_session_navigation_survives_missing_inventory() {
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Unavailable,
        Vec::new(),
        None,
    );
    let retained = SessionSelection::new("studio", "studio.example", "review");
    let rows = sessions(
        &host,
        None,
        std::slice::from_ref(&retained),
        &SidebarPreferences::default(),
    );
    assert_eq!(adjacent_session(&rows, Some(&retained), false), None);
    let second = SessionSelection::new("studio", "studio.example", "build");
    let rows = sessions(
        &host,
        Some(&retained),
        std::slice::from_ref(&second),
        &SidebarPreferences::default(),
    );
    assert_eq!(
        adjacent_session(&rows, Some(&retained), false),
        Some(second)
    );
    assert_eq!(rows[0].actions(&host, false), [] as [SessionRowAction; 0]);
}

#[test]
fn visible_worktree_session_keeps_its_active_presentation_without_a_duplicate_row() {
    let host = settings::sample_host();
    let active = SessionSelection::kwt_workspace(
        "preview",
        "studio.example",
        "atlas/main",
        KwtTmuxAttachMode::Direct,
        None,
        "/projects/atlas",
        None,
    );
    let preferences = SidebarPreferences {
        hide_worktree_sessions: false,
        ..SidebarPreferences::default()
    };
    let rows = sessions(&host, Some(&active), &[], &preferences);
    let matching: Vec<_> = rows
        .iter()
        .filter(|row| row.selection().session() == "atlas/main")
        .collect();
    assert_eq!(matching.len(), 1);
    assert_eq!(matching[0].selection(), &active);
    assert_eq!(matching[0].action_selection(), &active);
    assert!(matching[0].active());
    assert_eq!(
        matching[0].actions(&host, false),
        [SessionRowAction::Detach, SessionRowAction::KillSession]
    );
}

#[test]
fn name_sort_uses_numeric_order_and_a_stable_backend_tie_break() {
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Ready,
        vec![
            workspace::SessionItem::new("build10", 0),
            workspace::SessionItem::new("build2", 0),
        ],
        None,
    )
    .with_zellij_sessions(vec![workspace::SessionItem::new("Build2", 0)]);
    let preferences = SidebarPreferences {
        session_sort: SidebarSort::Name,
        ..SidebarPreferences::default()
    };
    let rows = sessions(&host, None, &[], &preferences);
    assert_eq!(
        rows.iter()
            .map(|row| (row.selection().session(), row.selection().kind()))
            .collect::<Vec<_>>(),
        [
            ("build2", workspace::SessionKind::Tmux),
            ("Build2", workspace::SessionKind::Zellij),
            ("build10", workspace::SessionKind::Tmux)
        ]
    );
}

#[test]
fn rename_actions_exclude_kwt_owned_and_unavailable_sessions() {
    let host = HostItem::wsl(
        "Ubuntu",
        None,
        HostConnectionState::Ready,
        ["review", "kwt-wt-owned", "custom"]
            .map(|name| workspace::SessionItem::new(name, 0))
            .into(),
        None,
    )
    .with_kwt_inventory(
        vec![workspace::ProjectItem::new(
            "example.com/team/orbit",
            "orbit",
            "/projects/orbit",
            "registration",
            vec![workspace::WorktreeItem::new(
                "/projects/orbit",
                "main",
                true,
                None,
                "custom",
                (None, KwtTmuxAttachMode::Direct),
                true,
            )],
        )],
        Vec::new(),
    );
    let preferences = SidebarPreferences {
        hide_worktree_sessions: false,
        ..SidebarPreferences::default()
    };
    let rows = sessions(&host, None, &[], &preferences);
    for name in ["review", "kwt-wt-owned", "custom"] {
        let row = rows
            .iter()
            .find(|row| row.selection().session() == name)
            .unwrap();
        assert_eq!(
            row.actions(&host, false)
                .contains(&SessionRowAction::Rename),
            name == "review"
        );
    }
    let unavailable = HostItem::wsl(
        "Ubuntu",
        None,
        HostConnectionState::Unavailable,
        vec![workspace::SessionItem::new("review", 0)],
        None,
    )
    .with_kwt_inventory(Vec::new(), Vec::new());
    let rows = sessions(&unavailable, None, &[], &preferences);
    assert!(
        !rows[0]
            .actions(&unavailable, false)
            .contains(&SessionRowAction::Rename)
    );
}

#[test]
fn session_patterns_filter_tmux_navigation_and_preserve_other_backends() {
    let host = HostItem::wsl(
        "Ubuntu",
        None,
        HostConnectionState::Ready,
        ["build", "scratch-api", "scratch-web"]
            .map(|name| workspace::SessionItem::new(name, 0))
            .into(),
        None,
    )
    .with_zellij_sessions(vec![workspace::SessionItem::new("scratch-api", 0)])
    .with_herdr_sessions(vec![workspace::HerdrSessionItem::new(
        "scratch-web",
        false,
        HerdrSessionState::Running,
    )]);
    let active = SessionSelection::new(host.id(), host.endpoint(), "scratch-api");
    let retained = SessionSelection::new(host.id(), host.endpoint(), "scratch-web");
    let preferences = SidebarPreferences {
        hidden_session_patterns: vec!["scratch-*".into()],
        ..SidebarPreferences::default()
    };
    let rows = sessions(&host, Some(&active), &[retained], &preferences);
    let visible: Vec<_> = rows
        .iter()
        .map(|row| (row.selection().kind(), row.selection().session()))
        .collect();
    assert_eq!(
        visible,
        [
            (workspace::SessionKind::Tmux, "build"),
            (workspace::SessionKind::Zellij, "scratch-api"),
            (workspace::SessionKind::Herdr, "scratch-web")
        ]
    );
    assert_eq!(
        adjacent_session(&rows, Some(&active), false)
            .unwrap()
            .session(),
        "build"
    );
    assert_eq!(
        adjacent_session(&rows, Some(&active), true).unwrap().kind(),
        workspace::SessionKind::Herdr
    );
    let restored = sessions(&host, Some(&active), &[], &SidebarPreferences::default());
    assert!(restored.iter().any(|row| row.selection() == &active));
}

#[test]
fn attention_sort_keeps_manual_ties_backend_identity_and_stopped_rows() {
    let activity = |name, hook| {
        workspace::SessionItem::new(name, 0)
            .with_agent_activity(workspace::AgentActivity::parse(hook).unwrap())
    };
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Ready,
        vec![
            activity("approve", "approval 100 codex"),
            activity("input", "input 101 claude"),
            activity("done", "done 103 codex"),
            activity("working", "working 102 gemini"),
            workspace::SessionItem::new("plain", 0),
        ],
        None,
    )
    .with_zellij_sessions(vec![workspace::SessionItem::new("approve", 0)])
    .with_herdr_sessions(vec![workspace::HerdrSessionItem::new(
        "stopped",
        false,
        HerdrSessionState::Stopped,
    )]);
    let preferences = SidebarPreferences {
        session_sort: SidebarSort::Attention,
        session_order: ["plain", "working", "done", "input", "approve"]
            .map(|name| order_id(&SessionSelection::new("studio", "studio.example", name)))
            .to_vec(),
        ..SidebarPreferences::default()
    };
    let rows = sessions(&host, None, &[], &preferences);
    let titles: Vec<_> = rows.iter().map(|row| row.selection().session()).collect();
    assert_eq!(
        titles,
        [
            "done", "input", "approve", "working", "plain", "approve", "stopped"
        ]
    );
    assert_eq!(rows[0].activity().unwrap().label(), "Codex finished");
    assert_eq!(rows[0].activity().unwrap().title(), "Done");
    assert_eq!(
        rows[1].activity().unwrap().label(),
        "Claude is waiting for input"
    );
    assert!(
        rows[5].activity().is_none(),
        "same-name Zellij row has no tmux hook"
    );
    let elsewhere = SessionSelection::new("studio", "elsewhere.example", "input");
    let rows = sessions(&host, Some(&elsewhere), &[], &preferences);
    assert!(
        rows.iter()
            .find(|row| row.selection() == &elsewhere)
            .unwrap()
            .activity()
            .is_none()
    );
}

#[test]
fn unavailable_hosts_do_not_present_cached_hook_activity() {
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Unavailable,
        vec![
            workspace::SessionItem::new("review", 0).with_agent_activity(
                workspace::AgentActivity::parse("approval 100 codex").unwrap(),
            ),
        ],
        None,
    );
    assert!(
        sessions(&host, None, &[], &SidebarPreferences::default())[0]
            .activity()
            .is_none()
    );
}

#[test]
fn saved_tmux_rows_sort_after_live_sessions_skip_navigation_and_gate_continue_action() {
    let make_saved = |id: &str, name: &str, interrupted: bool, is_restoring: bool| {
        let agents = if interrupted {
            vec!["claude".to_owned()]
        } else {
            Vec::new()
        };
        workspace::SavedTmuxSession {
            id: id.into(),
            socket: workspace::SavedTmuxSocket {
                path: "/tmp/tmux-1000/default".into(),
                name: Some("default".into()),
            },
            session: name.into(),
            windows: 1,
            panes: 1,
            agents: agents.clone(),
            interrupted: agents,
            name_taken: false,
            worktree: false,
            saved_at: 1_776_333_600,
            is_restoring,
        }
    };
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Ready,
        vec![workspace::SessionItem::new("live", 0)],
        None,
    )
    .with_saved_tmux_sessions(vec![
        make_saved("entry-plain", "alpha", false, false),
        make_saved("entry-int", "beta", true, false),
        make_saved("entry-busy", "gamma", true, true),
    ]);
    let rows = sessions(&host, None, &[], &SidebarPreferences::default());
    assert_eq!(
        rows.iter()
            .map(|row| row.selection().session())
            .collect::<Vec<_>>(),
        ["live", "alpha", "beta", "gamma"]
    );
    assert_eq!(
        adjacent_session(&rows, Some(rows[0].selection()), false),
        None
    );

    assert!(rows[1].can_open());
    assert!(!rows[1].can_navigate());
    assert_eq!(
        rows[1].actions(&host, false),
        vec![
            SessionRowAction::RestoreSavedTmux {
                entry_id: "entry-plain".into(),
                continuing: false,
            },
            SessionRowAction::DismissSavedTmux {
                entry_id: "entry-plain".into(),
                host_name: "Studio".into(),
            },
        ]
    );
    assert_eq!(
        rows[2].actions(&host, false),
        vec![
            SessionRowAction::RestoreSavedTmux {
                entry_id: "entry-int".into(),
                continuing: false,
            },
            SessionRowAction::RestoreSavedTmux {
                entry_id: "entry-int".into(),
                continuing: true,
            },
            SessionRowAction::DismissSavedTmux {
                entry_id: "entry-int".into(),
                host_name: "Studio".into(),
            },
        ]
    );
    assert_eq!(
        rows[2].actions(&host, true),
        vec![
            SessionRowAction::RestoreSavedTmux {
                entry_id: "entry-int".into(),
                continuing: false,
            },
            SessionRowAction::DismissSavedTmux {
                entry_id: "entry-int".into(),
                host_name: "Studio".into(),
            },
        ]
    );
    assert!(!rows[3].can_open());
    assert!(rows[3].actions(&host, false).is_empty());
}

fn saved_session(id: &str, name: &str, is_restoring: bool) -> workspace::SavedTmuxSession {
    workspace::SavedTmuxSession {
        id: id.into(),
        socket: workspace::SavedTmuxSocket {
            path: "/tmp/tmux-1000/default".into(),
            name: Some("default".into()),
        },
        session: name.into(),
        windows: 1,
        panes: 1,
        agents: Vec::new(),
        interrupted: Vec::new(),
        name_taken: false,
        worktree: false,
        saved_at: 1_776_333_600,
        is_restoring,
    }
}

#[test]
fn dragging_running_sessions_keeps_a_saved_session_in_its_saved_position() {
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Ready,
        vec![
            workspace::SessionItem::new("api", 0),
            workspace::SessionItem::new("docs", 0),
        ],
        None,
    )
    .with_saved_tmux_sessions(vec![saved_session("entry-notes", "notes", false)]);
    let id = |name: &str| order_id(&SessionSelection::new("studio", "studio.example", name));
    let mut preferences = SidebarPreferences {
        session_order: vec![id("notes"), id("api"), id("docs")],
        ..SidebarPreferences::default()
    };
    // The saved session is shown last although it is first in the saved order.
    let rows = sessions(&host, None, &[], &preferences);
    assert_eq!(
        rows.iter()
            .map(|row| row.selection().session())
            .collect::<Vec<_>>(),
        ["api", "docs", "notes"]
    );

    move_session(&mut preferences, &rows, &id("docs"), &id("api"));

    assert_eq!(
        preferences.session_order,
        [id("notes"), id("docs"), id("api")]
    );
}

#[test]
fn a_host_wide_restore_covers_the_saved_rows_shown_and_not_already_restoring() {
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Ready,
        Vec::new(),
        None,
    )
    .with_saved_tmux_sessions(vec![
        saved_session("entry-notes", "notes", false),
        saved_session("entry-busy", "busy", true),
        saved_session("entry-hidden", "scratch-1", false),
    ]);
    let preferences = SidebarPreferences {
        hidden_session_patterns: vec!["scratch-*".to_owned()],
        ..SidebarPreferences::default()
    };

    let restorable = restorable_saved(&host, &preferences);

    assert_eq!(
        restorable
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["entry-notes"]
    );
    assert_eq!(
        restore_saved_title(restorable.len()),
        "Restore Saved tmux Session"
    );
}
#[test]
fn worktree_row_status_omits_zero_counters_formats_pr_draft_and_maps_checks() {
    let clean = workspace::WorktreeItem::new(
        "/projects/atlas",
        "main",
        true,
        Some("g1".into()),
        "atlas/main",
        (None, KwtTmuxAttachMode::Direct),
        true,
    )
    .with_metadata(workspace::KwtWorktreeMetadata {
        diff_added: Some(0),
        diff_removed: Some(0),
        sync_ahead: Some(0),
        sync_behind: Some(0),
        checks_status: Some(workspace::KwtChecksStatus::None),
        ..workspace::KwtWorktreeMetadata::default()
    });
    let clean_status = WorktreeRowStatus::from_worktree(&clean);
    assert!(clean_status.is_empty());
    assert_eq!(clean_status.checks, None);
    assert_eq!(clean_status.tooltip(None, false), None);

    let draft_pr = workspace::WorktreeItem::new(
        "/projects/atlas-pr",
        "feat/checkout",
        false,
        Some("g2".into()),
        "atlas/feat",
        (Some("kwt".into()), KwtTmuxAttachMode::Direct),
        true,
    )
    .with_metadata(workspace::KwtWorktreeMetadata {
        diff_added: Some(42),
        diff_removed: Some(7),
        sync_ahead: Some(2),
        sync_behind: Some(1),
        linked_pull_request_number: Some(482),
        pull_request_title: Some("Show delivery estimate".into()),
        pull_request_state: Some(workspace::KwtPullRequestState::Draft),
        checks_status: Some(workspace::KwtChecksStatus::Failure),
        ..workspace::KwtWorktreeMetadata::default()
    });
    let status = WorktreeRowStatus::from_worktree(&draft_pr);
    assert!(!status.is_empty());
    assert_eq!(status.diff_added, Some(42));
    assert_eq!(status.diff_removed, Some(7));
    assert_eq!(status.sync_ahead, Some(2));
    assert_eq!(status.sync_behind, Some(1));
    assert_eq!(status.pr_label().as_deref(), Some("#482·draft"));
    assert_eq!(status.checks, Some(ChecksGlyph::Failure));
    let activity = workspace::AgentActivity::parse("approval 100 codex").unwrap();
    assert_eq!(
        status.tooltip(Some(&activity), true).as_deref(),
        Some(
            "PR #482: Show delivery estimate (draft) · Checks failing · +42 −7 · ↑2 ↓1 · Hidden worktree · Codex needs approval"
        )
    );
}

#[test]
fn sample_host_worktrees_follow_root_and_hidden_visibility_rules() {
    let host = settings::sample_host();
    let worktrees = host.projects()[0].worktrees();

    let default_vis = workspace::WorktreeVisibility::from_sidebar(&SidebarPreferences::default());
    let default_branches: Vec<_> = worktrees
        .iter()
        .filter(|w| default_vis.includes(w))
        .map(workspace::WorktreeItem::branch)
        .collect();
    assert_eq!(default_branches, ["main", "feature/theme"]);

    let show_hidden_hide_root = workspace::WorktreeVisibility::from_sidebar(&SidebarPreferences {
        hide_root_checkout: true,
        show_hidden_worktrees: true,
        ..SidebarPreferences::default()
    });
    let filtered_branches: Vec<_> = worktrees
        .iter()
        .filter(|w| show_hidden_hide_root.includes(w))
        .map(workspace::WorktreeItem::branch)
        .collect();
    assert_eq!(filtered_branches, ["feature/theme", "spike/old-cart"]);
}

#[test]
fn herdr_core_sidebar_rows_sort_label_and_expose_detach_only() {
    let host = HostItem::ssh(
        "studio",
        "Studio",
        "studio.example",
        HostConnectionState::Ready,
        vec![workspace::SessionItem::new("work", 0)],
        None,
    )
    .with_zellij_sessions(vec![workspace::SessionItem::new("z1", 0)])
    .with_herdr_sessions(vec![workspace::HerdrSessionItem::new(
        "tui-box",
        true,
        workspace::HerdrSessionState::Running,
    )])
    .with_herdr_core_rows(vec![
        workspace::HerdrCoreRow {
            address: "tab:main".to_owned(),
            title: "Dev".to_owned(),
            detail: Some("Work · 2 panes".to_owned()),
            is_tab: true,
        },
        workspace::HerdrCoreRow {
            address: "t3".to_owned(),
            title: "ops / logs".to_owned(),
            detail: Some("t3".to_owned()),
            is_tab: false,
        },
    ])
    .with_rex_sessions(vec![workspace::RexSession {
        id: "session:studio".to_owned(),
        title: "Studio".to_owned(),
        raw_label: "Studio".to_owned(),
        detail: "1 window".to_owned(),
        window_ids: vec!["window:w1".to_owned()],
    }]);

    let active = SessionSelection::herdr_core("studio", "studio.example", "tab:main");
    let rows = sessions(&host, Some(&active), &[], &SidebarPreferences::default());
    let kinds: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.title(),
                row.selection().kind(),
                backend_label(row.selection().kind()),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("work".to_owned(), workspace::SessionKind::Tmux, "tmux"),
            ("z1".to_owned(), workspace::SessionKind::Zellij, "zellij"),
            ("Dev".to_owned(), workspace::SessionKind::HerdrCore, "herdr"),
            (
                "ops / logs".to_owned(),
                workspace::SessionKind::HerdrCore,
                "herdr",
            ),
            (
                "tui-box".to_owned(),
                workspace::SessionKind::Herdr,
                "herdr tui",
            ),
            ("Studio".to_owned(), workspace::SessionKind::Rex, "rex"),
        ]
    );
    assert_eq!(rows[2].actions(&host, false), [SessionRowAction::Detach]);
    assert_eq!(rows[3].actions(&host, false), [] as [SessionRowAction; 0]);
}
