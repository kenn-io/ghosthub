use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
enum Action {
    Host(String),
    Connect(String),
    Session(SessionSelection),
    RestartHerdr(SessionSelection),
    RestoreSavedTmux {
        host_id: String,
        entry_ids: Vec<String>,
        continuing: bool,
    },
    DismissSavedTmux {
        host_id: String,
        host_name: String,
        entry_id: String,
        session_name: String,
    },
    SetContinueInterruptedAgents(bool),
    Worktree(WorktreeOpenTarget),
    Settings(SettingsPane),
    CheckForUpdates,
    ToggleSidebar,
    NewWindow,
    Quit,
    SplitPane(workspace::PaneSplitDirection),
    FindInTerminal,
    Rex(u64, rex_window::PaneAction),
    RexWindow(rex_window::WindowAction),
    RenameRexSession(SessionSelection),
    KillRexSession(SessionSelection),
    T3ThreadFinder,
    NewT3Thread(String),
    OpenT3Thread {
        host_id: String,
        environment_id: String,
        thread_id: String,
    },
    SettleT3Thread {
        host_id: String,
        environment_id: String,
        thread_id: String,
    },
    UnwatchT3Thread {
        host_key: String,
        environment_id: String,
        thread_id: String,
    },
}

#[derive(Clone)]
struct Entry {
    title: String,
    subtitle: String,
    action: Action,
}

#[allow(clippy::too_many_lines)] // Catalog follows the existing host, session and workspace groups.
fn entries(
    hosts: &[HostItem],
    active: Option<&SessionSelection>,
    retained: &[SessionSelection],
    preferences: &workspace::SidebarPreferences,
    sidebar_visible: bool,
) -> Vec<Entry> {
    let mut rows = Vec::new();
    for host in hosts {
        for session in sidebar::sessions(host, active, retained, preferences) {
            if session.saved_tmux().is_some() {
                continue;
            }
            if session.can_open() {
                rows.push(Entry {
                    title: if session.stopped() {
                        format!("Restart {}", session.title())
                    } else {
                        session.title()
                    },
                    subtitle: format!(
                        "{} · {} · {}",
                        host.name(),
                        sidebar::backend_label(session.selection().kind()),
                        host.endpoint()
                    ),
                    action: if session.stopped() {
                        Action::RestartHerdr(session.selection().clone())
                    } else {
                        Action::Session(session.selection().clone())
                    },
                });
            }
            if session.selection().kind() == workspace::SessionKind::Rex
                && host.accepts_session_actions()
                && host.rex_diagnostic().is_none()
            {
                let subtitle = format!("{} · Rex · {}", host.name(), host.endpoint());
                rows.push(Entry {
                    title: format!("Rename Rex Session: {}", session.title()),
                    subtitle: subtitle.clone(),
                    action: Action::RenameRexSession(session.selection().clone()),
                });
                rows.push(Entry {
                    title: format!("Kill Rex Session: {}", session.title()),
                    subtitle,
                    action: Action::KillRexSession(session.selection().clone()),
                });
            }
        }
        for project in host.projects() {
            for worktree in project.worktrees() {
                if worktree.is_main() && preferences.hide_root_checkout {
                    continue;
                }
                let selection = SessionSelection::kwt_workspace(
                    host.id(),
                    host.endpoint(),
                    worktree.session_name(),
                    worktree.tmux_attach_mode(),
                    worktree.tmux_socket_name().map(str::to_owned),
                    worktree.path(),
                    worktree.generation().map(str::to_owned),
                );
                let presented = active
                    .into_iter()
                    .chain(retained)
                    .any(|item| kwt_selection_matches_presentation(&selection, item));
                let mode = worktree_row_open_mode(host, worktree, presented);
                if mode == WorktreeOpenMode::Disabled {
                    continue;
                }
                let mut subtitle = format!("{} · Worktree", host.name());
                if let Some(number) = worktree.linked_pull_request_number() {
                    use std::fmt::Write as _;
                    if worktree.pull_request_state() == Some(workspace::KwtPullRequestState::Draft)
                    {
                        let _ = write!(subtitle, " · #{number}·draft");
                    } else {
                        let _ = write!(subtitle, " · #{number}");
                    }
                }
                subtitle.push_str(" · ");
                subtitle.push_str(worktree.path());
                rows.push(Entry {
                    title: format!("{} / {}", project.name(), worktree.branch()),
                    subtitle,
                    action: if mode == WorktreeOpenMode::RepairOrOpen {
                        Action::Worktree(WorktreeOpenTarget {
                            host_id: host.id().into(),
                            endpoint: host.endpoint().into(),
                            repository: project.repository().into(),
                            project_path: project.path().into(),
                            registration_fingerprint: project.registration_fingerprint().into(),
                            worktree_path: worktree.path().into(),
                            generation: worktree.generation().map(str::to_owned),
                            session_name: worktree.session_name().into(),
                            tmux_socket_name: worktree.tmux_socket_name().map(str::to_owned),
                            tmux_attach_mode: worktree.tmux_attach_mode(),
                        })
                    } else {
                        Action::Session(selection)
                    },
                });
            }
        }
        for directory in host.directory_workspaces() {
            let selection = SessionSelection::kwt_workspace(
                host.id(),
                host.endpoint(),
                directory.session_name(),
                directory.tmux_attach_mode(),
                directory.tmux_socket_name().map(str::to_owned),
                directory.path(),
                None,
            );
            let presented = active
                .into_iter()
                .chain(retained)
                .any(|item| kwt_selection_matches_presentation(&selection, item));
            if directory_row_can_open(host, directory, presented) {
                rows.push(Entry {
                    title: directory.name().into(),
                    subtitle: format!("{} · Directory · {}", host.name(), directory.path()),
                    action: Action::Session(selection),
                });
            }
        }
        rows.push(Entry {
            title: format!("Select {}", host.name()),
            subtitle: host.endpoint().into(),
            action: Action::Host(host.id().into()),
        });
        if matches!(
            host.connection(),
            HostConnectionState::Disconnected | HostConnectionState::Unavailable
        ) {
            rows.push(Entry {
                title: format!("Connect to {}", host.name()),
                subtitle: host.endpoint().into(),
                action: Action::Connect(host.id().into()),
            });
        }
    }
    for pane in SettingsPane::ALL {
        rows.push(Entry {
            title: pane.title().into(),
            subtitle: "Settings".into(),
            action: Action::Settings(pane),
        });
    }
    rows.push(Entry {
        title: "Check for Updates".into(),
        subtitle: "About".into(),
        action: Action::CheckForUpdates,
    });
    rows.push(Entry {
        title: format!("{} Sidebar", if sidebar_visible { "Hide" } else { "Show" }),
        subtitle: "View".into(),
        action: Action::ToggleSidebar,
    });
    rows.push(Entry {
        title: "New Window".into(),
        subtitle: "Window".into(),
        action: Action::NewWindow,
    });
    rows.push(Entry {
        title: "Quit Ghosthub".into(),
        subtitle: "Window".into(),
        action: Action::Quit,
    });
    rows
}

fn append_saved_session_entries(
    rows: &mut Vec<Entry>,
    hosts: &[HostItem],
    preferences: &workspace::SidebarPreferences,
    continue_interrupted_agents: bool,
) {
    for host in hosts {
        let restorable = sidebar::restorable_saved(host, preferences);
        if restorable.is_empty() {
            continue;
        }
        rows.push(Entry {
            title: sidebar::restore_saved_title(restorable.len()),
            subtitle: format!("{} · {}", host.name(), host.endpoint()),
            action: Action::RestoreSavedTmux {
                host_id: host.id().into(),
                entry_ids: restorable.iter().map(|entry| entry.id.clone()).collect(),
                continuing: false,
            },
        });
        for entry in restorable {
            rows.push(Entry {
                title: format!("Restore saved tmux session: {}", entry.session),
                subtitle: format!("{} · tmux · {}", host.name(), host.endpoint()),
                action: Action::RestoreSavedTmux {
                    host_id: host.id().into(),
                    entry_ids: vec![entry.id.clone()],
                    continuing: false,
                },
            });
            if entry.has_interrupted_agents() && !continue_interrupted_agents {
                rows.push(Entry {
                    title: format!("Restore and continue: {}", entry.session),
                    subtitle: format!("{} · tmux · continue interrupted agents", host.name()),
                    action: Action::RestoreSavedTmux {
                        host_id: host.id().into(),
                        entry_ids: vec![entry.id.clone()],
                        continuing: true,
                    },
                });
            }
            rows.push(Entry {
                title: format!("Dismiss saved tmux session: {}", entry.session),
                subtitle: format!("Stop offering it for restore on {}.", host.name()),
                action: Action::DismissSavedTmux {
                    host_id: host.id().into(),
                    host_name: host.name().into(),
                    entry_id: entry.id,
                    session_name: entry.session,
                },
            });
        }
    }
    rows.push(Entry {
        title: if continue_interrupted_agents {
            "Stop Continuing Interrupted Agents After a Restart".into()
        } else {
            "Continue Interrupted Agents After a Restart".into()
        },
        subtitle: if continue_interrupted_agents {
            "Restored agents that were mid-turn wait for your next prompt.".into()
        } else {
            "Restored agents that were mid-turn get a prompt to check their work and continue."
                .into()
        },
        action: Action::SetContinueInterruptedAgents(!continue_interrupted_agents),
    });
}

fn append_t3_entries(
    rows: &mut Vec<Entry>,
    snapshot: &workspace::WorkspaceSnapshot,
    visibility: workspace::SidebarT3ThreadVisibility,
) {
    rows.push(Entry {
        title: "T3 Thread Finder".into(),
        subtitle: "T3 Code".into(),
        action: Action::T3ThreadFinder,
    });
    let watched = snapshot.t3_watched_threads();
    for host in snapshot.t3_hosts() {
        if host.t3_available() {
            rows.push(Entry {
                title: format!("New T3 Thread on {}", host.name()),
                subtitle: format!("T3 Code · {}", host.endpoint()),
                action: Action::NewT3Thread(host.id().to_owned()),
            });
        }
        let host_key = workspace::t3_host_key(host.id());
        for thread in host.sidebar_t3_threads(watched, visibility) {
            let subtitle = match &thread.project_name {
                Some(project) => format!("{} · T3 · {project}", host.name()),
                None => format!("{} · T3", host.name()),
            };
            let is_watched = watched.iter().any(|entry| {
                entry.host_key == host_key
                    && entry.environment_id == thread.environment_id
                    && entry.thread_id == thread.thread_id
            });
            rows.push(Entry {
                title: thread.title.clone(),
                subtitle: subtitle.clone(),
                action: Action::OpenT3Thread {
                    host_id: host.id().to_owned(),
                    environment_id: thread.environment_id.clone(),
                    thread_id: thread.thread_id.clone(),
                },
            });
            if !thread.is_settled && !thread.environment_id.trim().is_empty() {
                rows.push(Entry {
                    title: format!("Settle T3 Thread: {}", thread.title),
                    subtitle: subtitle.clone(),
                    action: Action::SettleT3Thread {
                        host_id: host.id().to_owned(),
                        environment_id: thread.environment_id.clone(),
                        thread_id: thread.thread_id.clone(),
                    },
                });
            }
            if is_watched {
                let label = super::t3_ui::unwatch_menu_label(visibility, &thread);
                rows.push(Entry {
                    title: format!("{label}: {}", thread.title),
                    subtitle,
                    action: Action::UnwatchT3Thread {
                        host_key: host_key.clone(),
                        environment_id: thread.environment_id,
                        thread_id: thread.thread_id,
                    },
                });
            }
        }
    }
}

fn append_terminal_find_entry(rows: &mut Vec<Entry>, session: &str) {
    rows.push(Entry {
        title: "Find in Terminal".into(),
        subtitle: format!("tmux · {session}"),
        action: Action::FindInTerminal,
    });
}

fn append_terminal_split_entries(
    rows: &mut Vec<Entry>,
    kind: workspace::SessionKind,
    session: &str,
) {
    if !matches!(
        kind,
        workspace::SessionKind::Tmux | workspace::SessionKind::Herdr
    ) {
        return;
    }
    let subtitle = format!("{} · {session}", sidebar::backend_label(kind));
    for direction in [
        workspace::PaneSplitDirection::Right,
        workspace::PaneSplitDirection::Down,
    ] {
        rows.push(Entry {
            title: direction.title().into(),
            subtitle: subtitle.clone(),
            action: Action::SplitPane(direction),
        });
    }
}

fn matching<'a>(rows: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
    rows.iter()
        .filter(|row| {
            let text = format!("{} {}", row.title, row.subtitle).to_lowercase();
            words.iter().all(|word| text.contains(word))
        })
        .collect()
}

// GPUI retains a mouse press by element ID between renders.
fn result_id(entry: &Entry) -> gpui::ElementId {
    gpui::ElementId::Name(
        format!(
            "palette-result:{:?}",
            (&entry.action, &entry.title, &entry.subtitle)
        )
        .into(),
    )
}

pub(super) struct Dialog {
    query: String,
    selected: Option<gpui::ElementId>,
    select_all: bool,
    scroll: gpui::ScrollHandle,
}

impl Dialog {
    fn new(rows: &[Entry]) -> Self {
        Self {
            query: String::new(),
            selected: rows.first().map(result_id),
            select_all: false,
            scroll: gpui::ScrollHandle::new(),
        }
    }

    fn chosen<'a>(&self, rows: &'a [Entry]) -> Option<&'a Entry> {
        matching(rows, &self.query)
            .into_iter()
            .find(|row| Some(result_id(row)).as_ref() == self.selected.as_ref())
    }

    fn set_query(&mut self, query: String, rows: &[Entry]) {
        self.query = query;
        self.select_all = false;
        self.selected = matching(rows, &self.query)
            .first()
            .map(|row| result_id(row));
        self.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
    }

    fn move_selection(&mut self, rows: &[Entry], reverse: bool) {
        let matches = matching(rows, &self.query);
        if matches.is_empty() {
            return;
        }
        let index = matches
            .iter()
            .position(|row| Some(result_id(row)).as_ref() == self.selected.as_ref());
        let index = index.map_or(if reverse { matches.len() - 1 } else { 0 }, |index| {
            if reverse {
                (index + matches.len() - 1) % matches.len()
            } else {
                (index + 1) % matches.len()
            }
        });
        self.selected = Some(result_id(matches[index]));
        self.scroll.scroll_to_item(index);
    }
}

impl RootView {
    fn palette_entries(&self) -> Vec<Entry> {
        let snapshot = self.workspace.snapshot();
        let active = snapshot
            .active_selection()
            .cloned()
            .or_else(|| active_session_selection(snapshot.content()));
        let preferences = self.workspace.configured_sidebar();
        let continue_interrupted_agents = self
            .workspace
            .configured_agents()
            .continue_interrupted_agents;
        let mut rows = entries(
            snapshot.hosts(),
            active.as_ref(),
            snapshot.retained_selections(),
            &preferences,
            self.sidebar_visible,
        );
        append_saved_session_entries(
            &mut rows,
            snapshot.hosts(),
            &preferences,
            continue_interrupted_agents,
        );
        append_t3_entries(
            &mut rows,
            &snapshot,
            self.workspace.t3_code_preferences().sidebar_visibility,
        );
        if let Some(rex) = snapshot.rex_window() {
            if rex.error.is_none() {
                use rex_window::{PaneAction, WindowAction};
                let backend = if rex.read_only { "Herdr" } else { "Rex" };
                if let Some(pane) = rex.panes.iter().find(|p| p.focused) {
                    let actions: &[PaneAction] = if rex.read_only {
                        &[PaneAction::Zoom, PaneAction::Next, PaneAction::Previous]
                    } else {
                        &[
                            PaneAction::SplitRight,
                            PaneAction::SplitDown,
                            PaneAction::Zoom,
                            PaneAction::Next,
                            PaneAction::Previous,
                            PaneAction::Close,
                        ]
                    };
                    for &action in actions {
                        rows.push(Entry {
                            title: action.title().into(),
                            subtitle: format!("{backend} · {}", rex.title),
                            action: Action::Rex(pane.presentation_id, action),
                        });
                    }
                }
                if !rex.read_only && rex.has_view {
                    rows.push(Entry {
                        title: WindowAction::New.title().into(),
                        subtitle: format!("Rex · {}", rex.title),
                        action: Action::RexWindow(WindowAction::New),
                    });
                    if rex.windows.len() > 1 {
                        for action in [WindowAction::Next, WindowAction::Previous] {
                            rows.push(Entry {
                                title: action.title().into(),
                                subtitle: format!("Rex · {}", rex.title),
                                action: Action::RexWindow(action),
                            });
                        }
                    }
                    if rex.active_window_id.is_some() {
                        for action in [WindowAction::Rename, WindowAction::Close] {
                            rows.push(Entry {
                                title: action.title().into(),
                                subtitle: format!("Rex · {}", rex.title),
                                action: Action::RexWindow(action),
                            });
                        }
                    }
                }
            }
        } else if let WorkspaceContent::Terminal { session, kind, .. } = snapshot.content() {
            if snapshot.supports_pane_split() {
                append_terminal_split_entries(&mut rows, *kind, session);
            }
            if snapshot.supports_pane_find() {
                append_terminal_find_entry(&mut rows, session);
            }
        }
        rows
    }

    pub(super) fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.rex_close.is_some()
            || self.rex_rename.is_some()
            || self.new_session.is_some()
            || self.project_dialog.is_some()
            || self.kwt_trust_notice.is_some()
            || self.settings_dialog.is_some()
            || self.renaming_session.is_some()
            || self.t3.modal_open()
            || !self.ssh_prompts.is_empty()
            || self.saved_tmux_dismiss.is_some()
            || self.quit_confirmation.is_prompting()
            || terminal_presentation_id(self.workspace.snapshot().content())
                .and_then(|id| self.workspace.pending_paste_id(id))
                .is_some()
            || self.workspace.session_kill_confirmation().is_some()
            || self.workspace.herdr_lifecycle_confirmation().is_some()
        {
            return;
        }
        self.sidebar_menu = None;
        self.session_action_menu = None;
        self.directory_menu = None;
        self.dismiss_pane_find();
        self.rex_tab_menu = None;
        self.palette = Some(Dialog::new(&self.palette_entries()));
        window.focus(&self.palette_focus, cx);
        cx.notify();
    }

    fn open_settings_pane(
        &mut self,
        pane: SettingsPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(window, cx);
        let dialog = self.settings_dialog.as_mut().unwrap();
        dialog.pane = pane;
        dialog.sidebar_focus = Some(pane);
    }

    fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn run_palette_action(&mut self, action: &Action, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .palette_entries()
            .iter()
            .any(|row| &row.action == action)
        {
            return;
        }
        self.close_command_palette(window, cx);
        match action {
            Action::Session(selection) => self.select_session(selection, window, cx),
            Action::RestartHerdr(selection) => self.restart_herdr_session(selection, window, cx),
            Action::RestoreSavedTmux {
                host_id,
                entry_ids,
                continuing,
            } => {
                self.restore_saved_tmux_sessions(host_id, entry_ids.clone(), *continuing, cx);
            }
            Action::DismissSavedTmux {
                host_id,
                host_name,
                entry_id,
                session_name,
            } => {
                self.request_dismiss_saved_tmux(
                    host_id.clone(),
                    host_name.clone(),
                    entry_id.clone(),
                    session_name.clone(),
                    window,
                    cx,
                );
            }
            Action::SetContinueInterruptedAgents(enabled) => {
                self.set_continue_interrupted_agents(*enabled, cx);
            }
            Action::Worktree(target) => self.select_worktree(target, window, cx),
            Action::Host(id) => {
                self.diagnostic = self
                    .workspace
                    .select_host(id)
                    .err()
                    .map(|error| error.to_string());
                cx.notify();
            }
            Action::Connect(id) => self.connect_host(id, cx),
            Action::Settings(pane) => self.open_settings_pane(*pane, window, cx),
            Action::CheckForUpdates => {
                self.open_settings_pane(SettingsPane::About, window, cx);
                self.workspace.check_for_updates();
                cx.notify();
            }
            Action::ToggleSidebar => self.toggle_sidebar(window, cx),
            Action::NewWindow => self.open_new_window(window, cx),
            Action::Quit => self.request_quit(window, cx),
            Action::SplitPane(direction) => self.trigger_pane_split(*direction, window, cx),
            Action::FindInTerminal => self.open_pane_find(window, cx),
            Action::Rex(presentation, action) => {
                self.run_rex_action(*presentation, *action, window, cx);
            }
            Action::RexWindow(action) => {
                self.run_rex_window_action(*action, window, cx);
            }
            Action::RenameRexSession(selection) => {
                self.open_rex_session_rename(selection, window, cx);
            }
            Action::KillRexSession(selection) => {
                self.request_session_kill(selection, cx);
            }
            Action::T3ThreadFinder => self.open_t3_finder(window, cx),
            Action::NewT3Thread(host_id) => {
                self.open_new_t3_thread_dialog(Some(host_id), window, cx);
            }
            Action::OpenT3Thread {
                host_id,
                environment_id,
                thread_id,
            } => {
                self.open_t3_thread_by_ids(host_id, environment_id, thread_id, cx);
            }
            Action::SettleT3Thread {
                host_id,
                environment_id,
                thread_id,
            } => {
                self.settle_t3_thread_async(host_id, environment_id, thread_id, cx);
            }
            Action::UnwatchT3Thread {
                host_key,
                environment_id,
                thread_id,
            } => {
                self.unwatch_t3_thread_async(host_key, environment_id, thread_id);
            }
        }
    }

    fn on_palette_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.palette_entries();
        let dialog = self.palette.as_mut().unwrap();
        let key = &event.keystroke;
        match key.key.as_str() {
            "escape" => self.close_command_palette(window, cx),
            "enter" if !event.is_held => {
                let action = dialog.chosen(&rows).map(|row| row.action.clone());
                if let Some(action) = action {
                    self.run_palette_action(&action, window, cx);
                }
            }
            "up" | "down" => dialog.move_selection(&rows, key.key == "up"),
            "a" if key.modifiers.control => dialog.select_all = true,
            _ => {
                let mut query = dialog.query.clone();
                if key.key == "backspace" {
                    if dialog.select_all {
                        query.clear();
                    } else {
                        query.pop();
                    }
                } else if is_paste_shortcut(key) || (key.key == "v" && key.modifiers.control) {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        if dialog.select_all {
                            query.clear();
                        }
                        append_non_control_characters(
                            &mut query,
                            &text,
                            SETTINGS_FIELD_CHARACTER_LIMIT,
                        );
                    }
                } else if let Some(text) = dialog_text(key) {
                    if dialog.select_all {
                        query.clear();
                    }
                    append_non_control_characters(&mut query, text, SETTINGS_FIELD_CHARACTER_LIMIT);
                }
                if query != dialog.query {
                    dialog.set_query(query, &rows);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    #[allow(clippy::too_many_lines)] // Keep the focused search field and its result list together.
    pub(super) fn command_palette_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let dialog = self.palette.as_ref()?;
        let rows = self.palette_entries();
        let matches = matching(&rows, &dialog.query);
        let width = (f32::from(window.viewport_size().width) - 32.0).min(560.0);
        let height = (f32::from(window.viewport_size().height) - 180.0).clamp(48.0, 352.0);
        let mut results = div()
            .id("palette-results")
            .max_h(px(height))
            .overflow_y_scroll()
            .track_scroll(&dialog.scroll);
        for entry in &matches {
            let action = entry.action.clone();
            let selected = Some(result_id(entry)).as_ref() == dialog.selected.as_ref();
            results = results.child(
                div()
                    .id(result_id(entry))
                    .h(px(44.0))
                    .px_4()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .overflow_hidden()
                    .cursor_pointer()
                    .bg(if selected {
                        theme::SELECTED
                    } else {
                        theme::RAISED
                    })
                    .hover(|style| {
                        style.bg(if selected {
                            theme::SELECTED_HOVER
                        } else {
                            theme::HOVER
                        })
                    })
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme::TEXT)
                            .text_ellipsis()
                            .child(entry.title.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_SECONDARY)
                            .text_ellipsis()
                            .child(entry.subtitle.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_palette_action(&action, window, cx);
                    })),
            );
        }
        if matches.is_empty() {
            results = results.child(
                div()
                    .px_4()
                    .py_4()
                    .text_sm()
                    .text_color(theme::TEXT_SECONDARY)
                    .child("No matching commands"),
            );
        }
        Some(
            div()
                .occlude()
                .absolute()
                .inset_0()
                .size_full()
                .flex()
                .items_start()
                .justify_center()
                .bg(theme::SCRIM)
                .on_mouse_down(
                    GpuiMouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_command_palette(window, cx)),
                )
                .child(
                    div()
                        .id("command-palette")
                        .occlude()
                        .track_focus(&self.palette_focus)
                        .mt(px(64.0))
                        .w(px(width))
                        .h_auto()
                        .flex()
                        .flex_col()
                        .rounded_lg()
                        .overflow_hidden()
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .bg(theme::RAISED)
                        .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_key_down(cx.listener(Self::on_palette_key_down))
                        .on_key_up(cx.listener(|this, event, window, cx| {
                            if let Some(id) =
                                terminal_presentation_id(this.workspace.snapshot().content())
                            {
                                this.on_key_up(id, event, window, cx);
                            }
                            cx.stop_propagation();
                        }))
                        .child(
                            div()
                                .h(px(52.0))
                                .px_4()
                                .flex()
                                .items_center()
                                .border_b_1()
                                .border_color(theme::OUTLINE)
                                .text_size(px(16.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .text_color(if dialog.query.is_empty() {
                                            theme::TEXT_SECONDARY
                                        } else {
                                            theme::TEXT
                                        })
                                        .when(dialog.select_all, |el| el.bg(theme::SELECTED))
                                        .child(if dialog.query.is_empty() {
                                            "Search commands…".into()
                                        } else {
                                            format!("{}▏", dialog.query)
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::TEXT_SECONDARY)
                                        .child("Esc"),
                                ),
                        )
                        .child(results),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_uses_all_words_across_host_backend_and_destination() {
        let host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            vec![workspace::SessionItem::new("Release REVIEW", 0)],
            None,
        );
        let rows = entries(
            &[host],
            None,
            &[],
            &workspace::SidebarPreferences::default(),
            true,
        );
        let matches = matching(&rows, " REVIEW  studio tmux ");
        assert_eq!(matches.len(), 1);
        assert!(matches[0].title.contains("Release REVIEW"));
        assert!(matching(&rows, "review absent").is_empty());
        assert_eq!(matching(&rows, "  ").len(), rows.len());
    }

    #[test]
    fn selection_wraps_preserves_identity_and_refuses_a_removed_destination() {
        let rows = vec![
            Entry {
                title: "Local".into(),
                subtitle: "Linux".into(),
                action: Action::Host("local".into()),
            },
            Entry {
                title: "Studio".into(),
                subtitle: "studio.example".into(),
                action: Action::Host("studio".into()),
            },
        ];
        let mut dialog = Dialog::new(&rows);
        assert_eq!(
            dialog.chosen(&rows).map(|row| &row.action),
            Some(&Action::Host("local".into()))
        );
        dialog.move_selection(&rows, true);
        assert_eq!(
            dialog.chosen(&rows).map(|row| &row.action),
            Some(&Action::Host("studio".into()))
        );
        dialog.move_selection(&rows, false);
        assert_eq!(
            dialog.chosen(&rows).map(|row| &row.action),
            Some(&Action::Host("local".into()))
        );
        let reordered = vec![rows[1].clone(), rows[0].clone()];
        assert_eq!(
            dialog.chosen(&reordered).map(|row| &row.action),
            Some(&Action::Host("local".into()))
        );
        assert!(dialog.chosen(&rows[1..]).is_none());
        dialog.set_query("STUDIO".into(), &rows);
        assert_eq!(
            dialog.chosen(&rows).map(|row| &row.action),
            Some(&Action::Host("studio".into()))
        );
        dialog.set_query("missing".into(), &rows);
        dialog.move_selection(&rows, false);
        assert!(dialog.chosen(&rows).is_none());
    }

    #[test]
    fn visibility_and_readiness_match_the_sidebar_without_hiding_project_worktrees() {
        let worktree = workspace::WorktreeItem::new(
            "/work/atlas/topic",
            "feature/theme",
            false,
            Some("generation".into()),
            "managed-topic",
            (None, KwtTmuxAttachMode::Direct),
            false,
        );
        let host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            vec![
                workspace::SessionItem::new("build", 0),
                workspace::SessionItem::new("secret", 0),
            ],
            None,
        )
        .with_herdr_sessions(vec![workspace::HerdrSessionItem::new(
            "notes",
            false,
            HerdrSessionState::Running,
        )])
        .with_kwt_inventory(
            vec![workspace::ProjectItem::new(
                "example.com/team/atlas",
                "Atlas",
                "/work/atlas",
                "registration",
                vec![worktree],
            )],
            Vec::new(),
        );
        let preferences = workspace::SidebarPreferences {
            hidden_session_patterns: vec!["secret".into()],
            ..workspace::SidebarPreferences::default()
        };
        let rows = entries(&[host], None, &[], &preferences, true);
        assert!(matching(&rows, "secret").is_empty());
        assert_eq!(matching(&rows, "build studio tmux").len(), 1);
        assert_eq!(matching(&rows, "notes herdr").len(), 1);
        let matches = matching(&rows, "atlas feature/theme");
        assert_eq!(matches.len(), 1);
        let Action::Worktree(target) = &matches[0].action else {
            panic!("expected a worktree open")
        };
        assert_eq!(target.generation.as_deref(), Some("generation"));
        assert_eq!(target.registration_fingerprint, "registration");
        assert_eq!(target.host_id, "ssh:studio");
        let unavailable = HostItem::ssh(
            "ssh:offline",
            "Offline",
            "offline.example",
            HostConnectionState::Unavailable,
            vec![workspace::SessionItem::new("cached", 0)],
            None,
        );
        let rows = entries(&[unavailable], None, &[], &preferences, true);
        assert!(
            !rows
                .iter()
                .any(|row| matches!(row.action, Action::Session(_)))
        );
        assert!(
            rows.iter()
                .any(|row| matches!(row.action, Action::Connect(_)))
        );
    }
    #[test]
    fn direct_worktrees_directories_and_retained_protected_clients_keep_their_open_paths() {
        let protected = SessionSelection::kwt_workspace(
            "ssh:studio",
            "studio.example",
            "review",
            KwtTmuxAttachMode::Protected,
            Some("protected-review".into()),
            "/work/removed",
            Some("old-checkout".into()),
        );
        let host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            vec![workspace::SessionItem::new("main", 0)],
            None,
        )
        .with_kwt_inventory(
            vec![workspace::ProjectItem::new(
                "example.com/team/atlas",
                "Atlas",
                "/work/atlas",
                "registration",
                vec![workspace::WorktreeItem::new(
                    "/work/atlas",
                    "main",
                    true,
                    None,
                    "main",
                    (None, KwtTmuxAttachMode::Direct),
                    true,
                )],
            )],
            vec![workspace::DirectoryWorkspaceItem::new(
                "Logs",
                "/work/logs",
                "logs",
                (Some("kwt".into()), KwtTmuxAttachMode::Direct),
                false,
            )],
        );
        let mut preferences = workspace::SidebarPreferences::default();
        let rows = entries(
            std::slice::from_ref(&host),
            None,
            std::slice::from_ref(&protected),
            &preferences,
            true,
        );
        let main = matching(&rows, "atlas main");
        assert_eq!(main.len(), 1);
        assert!(
            matches!(&main[0].action, Action::Session(selection) if selection.session() == "main" && selection.tmux_socket_name().is_none())
        );
        let logs = matching(&rows, "logs directory");
        assert_eq!(logs.len(), 1);
        assert!(
            matches!(&logs[0].action, Action::Session(selection) if selection.worktree_path() == Some("/work/logs") && selection.tmux_socket_name() == Some("kwt"))
        );
        let review = matching(&rows, "review");
        assert_eq!(review.len(), 1);
        assert!(matches!(&review[0].action, Action::Session(selection) if selection == &protected));
        preferences.hide_root_checkout = true;
        assert!(
            matching(
                &entries(&[host], None, &[protected], &preferences, true),
                "atlas main"
            )
            .is_empty()
        );
    }

    #[test]
    fn pr_numbers_and_draft_state_appear_in_palette_worktree_subtitles() {
        let host = HostItem::wsl(
            "Linux",
            None,
            HostConnectionState::Ready,
            vec![
                workspace::SessionItem::new("atlas-draft", 0),
                workspace::SessionItem::new("atlas-open", 0),
            ],
            None,
        )
        .with_kwt_inventory(
            vec![workspace::ProjectItem::new(
                "example.com/team/atlas",
                "Atlas",
                "/work/atlas",
                "registration",
                vec![
                    workspace::WorktreeItem::new(
                        "/work/atlas-draft",
                        "feat/checkout",
                        false,
                        Some("g1".into()),
                        "atlas-draft",
                        (None, KwtTmuxAttachMode::Direct),
                        true,
                    )
                    .with_pull_request(workspace::KwtWorktreePullRequest {
                        number: 482,
                        title: "Draft checkout flow".into(),
                        state: Some(workspace::KwtPullRequestState::Draft),
                        url: "https://example.com/team/atlas/pull/482".into(),
                    }),
                    workspace::WorktreeItem::new(
                        "/work/atlas-open",
                        "fix/sidebar",
                        false,
                        Some("g2".into()),
                        "atlas-open",
                        (None, KwtTmuxAttachMode::Direct),
                        true,
                    )
                    .with_pull_request(workspace::KwtWorktreePullRequest {
                        number: 483,
                        title: "Fix sidebar badge".into(),
                        state: Some(workspace::KwtPullRequestState::Open),
                        url: "https://example.com/team/atlas/pull/483".into(),
                    }),
                ],
            )],
            Vec::new(),
        );
        let preferences = workspace::SidebarPreferences::default();
        let host_name = host.name().to_owned();
        let rows = entries(&[host], None, &[], &preferences, true);
        let draft = matching(&rows, "482");
        assert_eq!(draft.len(), 1);
        assert_eq!(
            draft[0].subtitle,
            format!("{host_name} · Worktree · #482·draft · /work/atlas-draft")
        );

        let open = matching(&rows, "483");
        assert_eq!(open.len(), 1);
        assert_eq!(
            open[0].subtitle,
            format!("{host_name} · Worktree · #483 · /work/atlas-open")
        );
    }

    #[test]
    fn result_click_identity_follows_the_destination_across_reordering_and_replacement() {
        let studio = Entry {
            title: "Select Studio".into(),
            subtitle: "studio.example".into(),
            action: Action::Host("studio".into()),
        };
        let local = Entry {
            title: "Select Local".into(),
            subtitle: "Linux".into(),
            action: Action::Host("local".into()),
        };
        let before: Vec<_> = [&studio, &local].into_iter().map(result_id).collect();
        let after: Vec<_> = [&local, &studio].into_iter().map(result_id).collect();
        assert_eq!(before[0], after[1]);
        assert_ne!(before[0], after[0]);
        let replacement = Entry {
            action: Action::Host("replacement".into()),
            ..studio.clone()
        };
        assert_ne!(result_id(&studio), result_id(&replacement));
    }
    #[test]
    fn duplicate_workspace_destinations_remain_separately_navigable() {
        let host = HostItem::wsl(
            "Linux",
            None,
            HostConnectionState::Ready,
            vec![
                workspace::SessionItem::new("main", 0),
                workspace::SessionItem::new("logs", 0),
            ],
            None,
        )
        .with_kwt_inventory(
            vec![workspace::ProjectItem::new(
                "example.com/team/atlas",
                "Atlas",
                "/work/atlas",
                "registration",
                vec![workspace::WorktreeItem::new(
                    "/work/atlas",
                    "main",
                    true,
                    None,
                    "main",
                    (None, KwtTmuxAttachMode::Direct),
                    true,
                )],
            )],
            vec![workspace::DirectoryWorkspaceItem::new(
                "Logs",
                "/work/logs",
                "logs",
                (None, KwtTmuxAttachMode::Direct),
                true,
            )],
        );
        let preferences = workspace::SidebarPreferences {
            hide_worktree_sessions: false,
            ..workspace::SidebarPreferences::default()
        };
        let active = SessionSelection::kwt_workspace(
            host.id(),
            host.endpoint(),
            "main",
            KwtTmuxAttachMode::Direct,
            None,
            "/work/atlas",
            None,
        );
        let retained = SessionSelection::kwt_workspace(
            host.id(),
            host.endpoint(),
            "logs",
            KwtTmuxAttachMode::Direct,
            None,
            "/work/logs",
            None,
        );
        let rows = entries(&[host], Some(&active), &[retained], &preferences, true);
        let mut dialog = Dialog::new(&rows);
        for row in &rows {
            assert!(
                dialog.chosen(&rows).unwrap().title == row.title,
                "{} was skipped",
                row.title
            );
            dialog.move_selection(&rows, false);
        }
        assert_eq!(dialog.chosen(&rows).unwrap().title, rows[0].title);
        for row in rows.iter().rev() {
            dialog.move_selection(&rows, true);
            assert!(
                dialog.chosen(&rows).unwrap().title == row.title,
                "{} was skipped",
                row.title
            );
        }
    }

    #[test]
    fn stopped_herdr_results_keep_the_restart_intent_when_inventory_changes() {
        for mut host in [
            HostItem::wsl("Linux", None, HostConnectionState::Ready, Vec::new(), None),
            HostItem::ssh(
                "ssh:studio",
                "Studio",
                "studio.example",
                HostConnectionState::Ready,
                Vec::new(),
                None,
            ),
        ] {
            host = host.with_herdr_sessions(vec![workspace::HerdrSessionItem::new(
                "notes",
                false,
                HerdrSessionState::Stopped,
            )]);
            let rows = entries(
                std::slice::from_ref(&host),
                None,
                &[],
                &workspace::SidebarPreferences::default(),
                true,
            );
            let mut dialog = Dialog::new(&rows);
            dialog.set_query("notes".into(), &rows);
            let action = &dialog.chosen(&rows).unwrap().action;
            assert!(
                matches!(action, Action::RestartHerdr(selection) if selection.host_id() == host.id() && selection.session() == "notes")
            );
            host = host.with_herdr_sessions(vec![workspace::HerdrSessionItem::new(
                "notes",
                false,
                HerdrSessionState::Running,
            )]);
            let current = entries(
                &[host],
                None,
                &[],
                &workspace::SidebarPreferences::default(),
                true,
            );
            assert_eq!(matching(&current, "notes").len(), 1);
            assert!(dialog.chosen(&current).is_none());
            assert!(!current.iter().any(|row| &row.action == action));
        }
    }

    #[test]
    fn terminal_split_entries_appear_for_tmux_and_herdr_but_not_zellij() {
        let mut tmux_rows = Vec::new();
        append_terminal_split_entries(&mut tmux_rows, workspace::SessionKind::Tmux, "work");
        assert_eq!(tmux_rows.len(), 2);
        assert_eq!(tmux_rows[0].title, "Split Right");
        assert_eq!(tmux_rows[0].subtitle, "tmux · work");
        assert_eq!(
            tmux_rows[0].action,
            Action::SplitPane(workspace::PaneSplitDirection::Right)
        );
        assert_eq!(tmux_rows[1].title, "Split Down");
        assert_eq!(tmux_rows[1].subtitle, "tmux · work");
        assert_eq!(
            tmux_rows[1].action,
            Action::SplitPane(workspace::PaneSplitDirection::Down)
        );

        let mut herdr_rows = Vec::new();
        append_terminal_split_entries(&mut herdr_rows, workspace::SessionKind::Herdr, "notes");
        assert_eq!(herdr_rows.len(), 2);
        assert_eq!(herdr_rows[0].subtitle, "herdr tui · notes");

        let mut zellij_rows = Vec::new();
        append_terminal_split_entries(&mut zellij_rows, workspace::SessionKind::Zellij, "dev");
        assert!(zellij_rows.is_empty());
    }

    #[test]
    fn saved_tmux_palette_entries_cover_restore_continue_dismiss_and_agent_toggle() {
        let host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_saved_tmux_sessions(vec![
            workspace::SavedTmuxSession {
                id: "entry-int".into(),
                socket: workspace::SavedTmuxSocket {
                    path: "/tmp/tmux-1000/default".into(),
                    name: Some("default".into()),
                },
                session: "work".into(),
                windows: 2,
                panes: 3,
                agents: vec!["codex".into()],
                interrupted: vec!["codex".into()],
                name_taken: false,
                worktree: false,
                saved_at: 1_776_333_600,
                is_restoring: false,
            },
            workspace::SavedTmuxSession {
                id: "entry-busy".into(),
                socket: workspace::SavedTmuxSocket {
                    path: "/tmp/tmux-1000/default".into(),
                    name: Some("default".into()),
                },
                session: "busy".into(),
                windows: 1,
                panes: 1,
                agents: Vec::new(),
                interrupted: Vec::new(),
                name_taken: false,
                worktree: false,
                saved_at: 1_776_333_660,
                is_restoring: true,
            },
        ]);
        let prefs = workspace::SidebarPreferences::default();
        let mut rows = Vec::new();
        append_saved_session_entries(&mut rows, std::slice::from_ref(&host), &prefs, false);
        assert!(rows.iter().any(|row| {
            matches!(
                &row.action,
                Action::RestoreSavedTmux {
                    host_id,
                    entry_ids,
                    continuing: false
                } if host_id == "ssh:studio" && entry_ids == &["entry-int"]
            )
        }));
        assert!(rows.iter().any(|row| {
            matches!(
                &row.action,
                Action::RestoreSavedTmux {
                    host_id,
                    entry_ids,
                    continuing: true
                } if host_id == "ssh:studio" && entry_ids == &["entry-int"]
            )
        }));
        assert!(rows.iter().any(|row| {
            matches!(
                &row.action,
                Action::DismissSavedTmux {
                    host_id,
                    entry_id,
                    ..
                } if host_id == "ssh:studio" && entry_id == "entry-int"
            )
        }));
        assert!(!rows.iter().any(|row| row.title.contains("busy")));
        assert!(
            rows.iter()
                .any(|row| { row.action == Action::SetContinueInterruptedAgents(true) })
        );

        let mut continuing_rows = Vec::new();
        append_saved_session_entries(&mut continuing_rows, &[host], &prefs, true);
        assert!(!continuing_rows.iter().any(|row| {
            matches!(
                row.action,
                Action::RestoreSavedTmux {
                    continuing: true,
                    ..
                }
            )
        }));
        assert!(
            continuing_rows
                .iter()
                .any(|row| { row.action == Action::SetContinueInterruptedAgents(false) })
        );
    }
    #[test]
    fn terminal_find_entry_labels_the_active_tmux_session() {
        let mut rows = Vec::new();
        append_terminal_find_entry(&mut rows, "work");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Find in Terminal");
        assert_eq!(rows[0].subtitle, "tmux · work");
        assert_eq!(rows[0].action, Action::FindInTerminal);
    }

    #[test]
    fn command_palette_offers_rename_and_kill_for_unopened_available_rex_sessions() {
        let host = HostItem::ssh(
            "ssh:box",
            "Build Box",
            "build-box",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_rex_sessions(vec![workspace::RexSession {
            id: "session:studio".into(),
            title: "Studio".into(),
            raw_label: "Studio".into(),
            detail: "2 windows".into(),
            window_ids: vec!["window:work".into(), "window:logs".into()],
        }]);
        let selection = SessionSelection::rex("ssh:box", "build-box", "session:studio");
        let rows = entries(
            std::slice::from_ref(&host),
            None,
            &[],
            &workspace::SidebarPreferences::default(),
            true,
        );
        assert!(rows.iter().any(|row| {
            row.title == "Rename Rex Session: Studio"
                && row.action == Action::RenameRexSession(selection.clone())
        }));
        assert!(rows.iter().any(|row| {
            row.title == "Kill Rex Session: Studio"
                && row.action == Action::KillRexSession(selection.clone())
        }));

        let disconnected = HostItem::ssh(
            "ssh:box",
            "Build Box",
            "build-box",
            HostConnectionState::Disconnected,
            Vec::new(),
            None,
        )
        .with_rex_sessions(vec![workspace::RexSession {
            id: "session:studio".into(),
            title: "Studio".into(),
            raw_label: "Studio".into(),
            detail: "2 windows".into(),
            window_ids: vec!["window:work".into()],
        }]);
        let disconnected_rows = entries(
            &[disconnected],
            None,
            &[],
            &workspace::SidebarPreferences::default(),
            true,
        );
        assert!(!disconnected_rows.iter().any(|row| matches!(
            row.action,
            Action::RenameRexSession(_) | Action::KillRexSession(_)
        )));
    }
}
