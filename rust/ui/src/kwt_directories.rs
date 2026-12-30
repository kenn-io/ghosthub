use std::collections::{BTreeMap, BTreeSet};

use gpui::{
    ClipboardItem, Context, FontWeight, KeyDownEvent, Pixels, Point, Window, deferred, div,
    prelude::*, px,
};
use workspace::{
    DirectoryWorkspaceItem, HostConnectionState, HostItem, KwtConfigTrust, KwtDirectoryEntry,
    KwtDirectoryListing, KwtTmuxAttachMode, SessionSelection, normalize_posix_path,
};

use super::{
    NESTED_SESSION_ROW_INSET, ProjectDialog, RootView, SESSION_GROUP_ROW_HEIGHT, SESSION_ROW_INSET,
    UI_MONOSPACE_FONT, WorktreeSocket, can_kill_directory_workspace, directory_row_can_open,
    icons::{Icon, icon},
    kwt_selection_matches_presentation, sidebar, theme,
};

const MAX_BROWSE_DEPTH: usize = 12;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TrustNotice {
    pub(super) trust: KwtConfigTrust,
    pub(super) name: String,
    pub(super) host_name: String,
    pub(super) trust_command: String,
    pub(super) copied: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct FolderKey {
    host_id: String,
    path: String,
}

impl FolderKey {
    fn new(host_id: &str, path: &str) -> Self {
        Self {
            host_id: host_id.to_owned(),
            path: normalize_posix_path(path),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct FolderState {
    expanded: bool,
    loading_op: Option<u64>,
    listing: Option<KwtDirectoryListing>,
    route_identity: Option<String>,
    error: Option<String>,
}

#[derive(Default)]
pub(super) struct BrowserState {
    folders: BTreeMap<FolderKey, FolderState>,
    host_epochs: BTreeMap<String, (bool, Option<String>, Option<u64>)>,
}

impl BrowserState {
    pub(super) fn sync_hosts(&mut self, hosts: &[HostItem]) {
        let mut live = BTreeSet::new();
        for host in hosts {
            live.insert(host.id().to_owned());
            let ready = host.connection() == HostConnectionState::Ready;
            let epoch = (
                ready,
                host.route_identity().map(str::to_owned),
                host.connection_generation(),
            );
            let previous = self.host_epochs.insert(host.id().to_owned(), epoch.clone());
            if !ready || previous.as_ref().is_some_and(|prev| prev != &epoch) {
                self.invalidate_host(host.id());
            }
        }
        self.host_epochs.retain(|id, _| live.contains(id));
        self.folders.retain(|key, _| live.contains(&key.host_id));
    }

    fn invalidate_host(&mut self, host_id: &str) {
        for (key, state) in &mut self.folders {
            if key.host_id == host_id {
                state.loading_op = None;
                state.listing = None;
                state.route_identity = None;
                state.error = None;
            }
        }
    }

    fn is_expanded(&self, host_id: &str, path: &str) -> bool {
        self.folders
            .get(&FolderKey::new(host_id, path))
            .is_some_and(|state| state.expanded)
    }
}

fn selection_is_active_in_snapshot(
    selection: &SessionSelection,
    snapshot: &workspace::WorkspaceSnapshot,
) -> bool {
    snapshot
        .active_selection()
        .cloned()
        .or_else(|| super::active_session_selection(snapshot.content()))
        .as_ref()
        .is_some_and(|current| kwt_selection_matches_presentation(selection, current))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum FolderMenuKind {
    RegisteredDirectory {
        host_name: String,
        name: String,
        path: String,
        route_identity: Option<String>,
        active_selection: Option<Box<SessionSelection>>,
        kill_selection: Option<Box<SessionSelection>>,
    },
    UnregisteredChild {
        path: String,
        project_path: Option<String>,
        route_identity: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct FolderMenu {
    pub(super) host_id: String,
    pub(super) endpoint: String,
    pub(super) kind: FolderMenuKind,
    pub(super) position: Point<Pixels>,
}

/// Filter browsed child entries to folders not already registered as a project or directory.
#[must_use]
pub(super) fn unregistered_children(
    entries: &[KwtDirectoryEntry],
    host: &HostItem,
) -> Vec<KwtDirectoryEntry> {
    let mut registered = BTreeSet::new();
    for project in host.projects() {
        registered.insert(normalize_posix_path(project.path()));
    }
    for directory in host.directory_workspaces() {
        registered.insert(normalize_posix_path(directory.path()));
    }
    entries
        .iter()
        .filter(|entry| !registered.contains(&normalize_posix_path(entry.path())))
        .cloned()
        .collect()
}

pub(super) fn project_path_is_registered(host: &HostItem, path: &str) -> bool {
    let normalized = normalize_posix_path(path);
    host.projects()
        .iter()
        .any(|project| normalize_posix_path(project.path()) == normalized)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TrustBadgeTarget {
    pub(super) trust: KwtConfigTrust,
    pub(super) name: String,
    pub(super) host_id: String,
    pub(super) host_name: String,
    pub(super) path: String,
}

pub(super) fn kwt_trust_badge_button(
    id: impl Into<gpui::ElementId>,
    target: TrustBadgeTarget,
    cx: &mut Context<RootView>,
) -> gpui::AnyElement {
    let tooltip_text = if target.trust == KwtConfigTrust::Unsafe {
        "kwt ignored .kwt.toml"
    } else {
        "kwt ignored an untrusted .kwt.toml"
    };
    div()
        .id(id)
        .size(px(22.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .cursor_pointer()
        .bg(theme::WARNING_SOFT)
        .border_1()
        .border_color(theme::WARNING)
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(theme::WARNING)
        .hover(|style| style.bg(theme::WARNING_SOFT).text_color(theme::WARNING))
        .child("!")
        .tooltip(move |_, cx| sidebar::tooltip(tooltip_text.to_owned(), cx))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.open_kwt_trust_notice(&target, window, cx);
        }))
        .into_any_element()
}

impl RootView {
    pub(super) fn open_kwt_trust_notice(
        &mut self,
        target: &TrustBadgeTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trust_command = self
            .workspace
            .kwt_config_trust_command(&target.host_id, &target.path);
        self.sidebar_menu = None;
        self.session_action_menu = None;
        self.directory_menu = None;
        self.rex_tab_menu = None;
        self.kwt_trust_notice = Some(TrustNotice {
            trust: target.trust,
            name: target.name.clone(),
            host_name: target.host_name.clone(),
            trust_command,
            copied: false,
        });
        window.focus(&self.kwt_trust_focus, cx);
        cx.notify();
    }

    pub(super) fn close_kwt_trust_notice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.kwt_trust_notice = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn kwt_trust_notice_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event.keystroke.key.as_str(), "escape" | "enter") && !event.is_held {
            self.close_kwt_trust_notice(window, cx);
        }
        cx.stop_propagation();
    }

    #[allow(clippy::too_many_lines)] // Declarative GPUI modal hierarchy.
    pub(super) fn kwt_trust_notice_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let notice = self.kwt_trust_notice.as_ref()?;
        let is_unsafe = notice.trust == KwtConfigTrust::Unsafe;
        let title = if is_unsafe {
            "kwt ignored .kwt.toml"
        } else {
            "kwt ignored an untrusted .kwt.toml"
        };
        let description = if is_unsafe {
            "The file is a symlink or not a regular file, so kwt never applies it.".to_owned()
        } else {
            format!(
                "Its settings don't apply when Ghosthub opens {}. To review and trust it, run this in a terminal on {}:",
                notice.name, notice.host_name
            )
        };
        let command = notice.trust_command.clone();
        let copied = notice.copied;
        Some(
            div()
                .occlude()
                .id("kwt-trust-notice-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::SCRIM)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_kwt_trust_notice(window, cx);
                }))
                .child(
                    div()
                        .id("kwt-trust-notice-dialog")
                        .track_focus(&self.kwt_trust_focus)
                        .w(px(560.0))
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .bg(theme::RAISED)
                        .shadow_lg()
                        .on_key_down(cx.listener(Self::kwt_trust_notice_key_down))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_b_1()
                                .border_color(theme::LINE)
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .size(px(20.0))
                                        .rounded_sm()
                                        .bg(theme::WARNING_SOFT)
                                        .border_1()
                                        .border_color(theme::WARNING)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme::WARNING)
                                        .child("!"),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme::TEXT)
                                        .child(title),
                                ),
                        )
                        .child(
                            div()
                                .px_4()
                                .py_4()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(theme::TEXT_SOFT)
                                        .child(description),
                                )
                                .when(!is_unsafe, |body| {
                                    let command_for_copy = command.clone();
                                    body.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .p_2()
                                            .rounded_md()
                                            .border_1()
                                            .border_color(theme::LINE)
                                            .bg(theme::FIELD)
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .font_family(UI_MONOSPACE_FONT)
                                                    .text_xs()
                                                    .text_color(theme::TEXT)
                                                    .child(command),
                                            )
                                            .child(
                                                div()
                                                    .id("kwt-trust-copy-button")
                                                    .px_3()
                                                    .py_1()
                                                    .rounded_sm()
                                                    .border_1()
                                                    .border_color(theme::OUTLINE)
                                                    .bg(theme::CONTROL)
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .text_color(theme::TEXT)
                                                    .hover(|style| style.bg(theme::CONTROL_HOVER))
                                                    .child(if copied { "Copied" } else { "Copy" })
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    command_for_copy.clone(),
                                                                ),
                                                            );
                                                            if let Some(notice) =
                                                                &mut this.kwt_trust_notice
                                                            {
                                                                notice.copied = true;
                                                            }
                                                            cx.notify();
                                                        },
                                                    )),
                                            ),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_t_1()
                                .border_color(theme::LINE)
                                .flex()
                                .justify_end()
                                .child(
                                    div()
                                        .id("kwt-trust-close-button")
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(theme::SELECTED)
                                        .cursor_pointer()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::TEXT)
                                        .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                                        .child("Close")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_kwt_trust_notice(window, cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn toggle_directory_folder(
        &mut self,
        host_id: &str,
        endpoint: &str,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let key = FolderKey::new(host_id, path);
        let should_load = {
            let state = self
                .directory_browser
                .folders
                .entry(key.clone())
                .or_default();
            state.expanded = !state.expanded;
            state.expanded && state.listing.is_none() && state.loading_op.is_none()
        };
        if should_load {
            self.start_directory_browse(host_id, endpoint, path, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn refresh_directory_folder(
        &mut self,
        host_id: &str,
        endpoint: &str,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let key = FolderKey::new(host_id, path);
        let state = self.directory_browser.folders.entry(key).or_default();
        state.expanded = true;
        state.listing = None;
        state.route_identity = None;
        state.error = None;
        self.start_directory_browse(host_id, endpoint, path, cx);
    }

    fn start_directory_browse(
        &mut self,
        host_id: &str,
        endpoint: &str,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let key = FolderKey::new(host_id, path);
        let state = self.directory_browser.folders.entry(key).or_default();
        state.error = None;
        match self.workspace.browse_kwt_directory(host_id, endpoint, path) {
            Ok(operation_id) => {
                state.loading_op = Some(operation_id);
            }
            Err(error) => {
                state.loading_op = None;
                state.error = Some(error.to_string());
            }
        }
        cx.notify();
    }

    pub(super) fn handle_directory_browsed(
        &mut self,
        operation_id: u64,
        host_id: &str,
        path: &str,
        route_identity: Option<String>,
        result: Option<Result<KwtDirectoryListing, String>>,
    ) {
        let key = FolderKey::new(host_id, path);
        let Some(state) = self.directory_browser.folders.get_mut(&key) else {
            return;
        };
        if state.loading_op != Some(operation_id) {
            return;
        }
        state.loading_op = None;
        match result {
            Some(Ok(listing)) => {
                state.listing = Some(listing);
                state.route_identity = route_identity;
                state.error = None;
            }
            Some(Err(message)) => {
                state.error = Some(message);
            }
            None => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn register_browsed_folder(
        &mut self,
        host_id: &str,
        endpoint: &str,
        path: &str,
        project_path: Option<&str>,
        route_identity: Option<&str>,
        as_project: bool,
        cx: &mut Context<Self>,
    ) {
        let result = if as_project {
            let target = project_path.unwrap_or(path);
            self.workspace
                .add_kwt_project_for_route(host_id, endpoint, target, route_identity)
                .map(|_| ())
        } else {
            self.workspace
                .add_kwt_directory(host_id, endpoint, path, route_identity)
                .map(|_| ())
        };
        if let Err(error) = result {
            self.diagnostic = Some(error.to_string());
        } else {
            self.diagnostic = None;
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_remove_directory(
        &mut self,
        host_id: &str,
        endpoint: &str,
        host_name: &str,
        name: &str,
        path: &str,
        expected_route_identity: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_worktree_navigation = None;
        self.directory_menu = None;
        self.project_dialog = Some(ProjectDialog::RemoveDirectory {
            host_id: host_id.to_owned(),
            endpoint: endpoint.to_owned(),
            host_name: host_name.to_owned(),
            name: name.to_owned(),
            path: path.to_owned(),
            expected_route_identity,
            operation_id: None,
            submitting: false,
            error: None,
        });
        self.diagnostic = None;
        window.focus(&self.project_focus, cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(super) fn directory_browser_rows(
        &self,
        host_index: usize,
        host: &HostItem,
        active: Option<&SessionSelection>,
        retained: &[SessionSelection],
        preferences: &workspace::SidebarPreferences,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let mut rows = Vec::new();
        if host.directory_workspaces().is_empty() {
            return rows;
        }
        rows.push(
            div()
                .h(px(SESSION_GROUP_ROW_HEIGHT))
                .flex()
                .items_center()
                .pl(px(SESSION_ROW_INSET))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::TEXT_MUTED)
                .child("DIRECTORY WORKSPACES")
                .into_any_element(),
        );
        for (index, workspace) in host.directory_workspaces().iter().enumerate() {
            rows.push(self.registered_directory_row(
                host_index,
                index,
                host,
                workspace,
                active,
                retained,
                preferences,
                cx,
            ));
            if self
                .directory_browser
                .is_expanded(host.id(), workspace.path())
            {
                self.push_child_folder_rows(
                    &mut rows,
                    host_index,
                    host,
                    workspace.path(),
                    None,
                    1,
                    preferences,
                    cx,
                );
            }
        }
        rows
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn registered_directory_row(
        &self,
        host_index: usize,
        index: usize,
        host: &HostItem,
        workspace: &DirectoryWorkspaceItem,
        active: Option<&SessionSelection>,
        retained: &[SessionSelection],
        preferences: &workspace::SidebarPreferences,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let selection = SessionSelection::kwt_workspace(
            host.id(),
            host.endpoint(),
            workspace.session_name(),
            workspace.tmux_attach_mode(),
            workspace.tmux_socket_name().map(str::to_owned),
            workspace.path(),
            None,
        );
        let is_active =
            active.is_some_and(|active| kwt_selection_matches_presentation(&selection, active));
        let is_retained = retained
            .iter()
            .any(|retained| kwt_selection_matches_presentation(&selection, retained));
        let is_live = workspace.session_available() || is_retained;
        let socket = if workspace.tmux_socket_name().is_some() {
            WorktreeSocket::Custom
        } else {
            WorktreeSocket::Default
        };
        let supported = !host.is_ssh()
            || (workspace.tmux_attach_mode() != KwtTmuxAttachMode::Protected
                && matches!(workspace.tmux_socket_name(), None | Some("kwt")));
        let can_open = directory_row_can_open(host, workspace, is_active || is_retained);
        let can_kill = supported
            && can_kill_directory_workspace(
                host.accepts_session_actions(),
                workspace.tmux_attach_mode(),
                socket,
                workspace.session_available(),
            );
        let expanded = self
            .directory_browser
            .is_expanded(host.id(), workspace.path());
        let host_id = host.id().to_owned();
        let endpoint = host.endpoint().to_owned();
        let path = workspace.path().to_owned();
        let row_group = format!("directory-row-{host_index}-{index}");
        let activity =
            host.tmux_agent_activity(workspace.session_name(), workspace.tmux_socket_name());
        let open_selection = selection.clone();
        let toggle_host_id = host_id.clone();
        let toggle_endpoint = endpoint.clone();
        let toggle_path = path.clone();

        let mut row = div()
            .id((
                gpui::ElementId::named_usize("directory-host", host_index),
                index.to_string(),
            ))
            .group(row_group)
            .ml_1()
            .mr_1()
            .h(px(sidebar::row_height(preferences)))
            .flex()
            .items_center()
            .gap_1()
            .pl(px(SESSION_ROW_INSET))
            .pr_2()
            .rounded_md()
            .bg(if is_active {
                theme::SELECTED
            } else {
                theme::CHROME
            })
            .when(can_open, |element| {
                element.cursor_pointer().hover(|style| {
                    style.bg(if is_active {
                        theme::SELECTED_HOVER
                    } else {
                        theme::HOVER
                    })
                })
            })
            .when(!can_open, |element| element.opacity(0.55))
            .child(
                div()
                    .id((
                        gpui::ElementId::named_usize("directory-toggle-host", host_index),
                        index.to_string(),
                    ))
                    .w(px(18.0))
                    .h(px(22.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::HOVER))
                    .child(icon(
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        14.0,
                        theme::TEXT_MUTED,
                    ))
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_directory_folder(
                            &toggle_host_id,
                            &toggle_endpoint,
                            &toggle_path,
                            cx,
                        );
                    })),
            )
            .child(div().flex_none().child(icon(
                Icon::Folder,
                14.0,
                if is_active {
                    theme::ACCENT
                } else if is_live {
                    theme::SUCCESS
                } else {
                    theme::TEXT_MUTED
                },
            )))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_sm()
                    .text_color(if is_active {
                        theme::TEXT
                    } else {
                        theme::TEXT_SOFT
                    })
                    .child(workspace.name().to_owned()),
            );

        if let Some(activity) = activity {
            let hint = activity.label();
            row = row
                .child(sidebar::activity_badge(activity))
                .tooltip(move |_, cx| sidebar::tooltip(hint.clone(), cx));
        }

        if let Some(trust) = workspace.config_trust().filter(|t| t.is_ignored()) {
            row = row.child(kwt_trust_badge_button(
                (
                    gpui::ElementId::named_usize("directory-trust-host", host_index),
                    index.to_string(),
                ),
                TrustBadgeTarget {
                    trust,
                    name: workspace.name().to_owned(),
                    host_id: host_id.clone(),
                    host_name: host.name().to_owned(),
                    path: path.clone(),
                },
                cx,
            ));
        }

        let menu_host_id = host_id;
        let menu_endpoint = endpoint;
        let menu_host_name = host.name().to_owned();
        let menu_name = workspace.name().to_owned();
        let menu_path = path;
        let menu_route_identity = host.route_identity().map(str::to_owned);
        let active_selection = is_active.then(|| Box::new(selection.clone()));
        let kill_selection = can_kill.then(|| Box::new(selection));
        row = row.child(
            div()
                .id((
                    gpui::ElementId::named_usize("directory-menu-host", host_index),
                    index.to_string(),
                ))
                .size(px(22.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .cursor_pointer()
                .text_xs()
                .text_color(theme::TEXT_MUTED)
                .hover(|style| style.bg(theme::SELECTED_HOVER).text_color(theme::TEXT))
                .child("···")
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.sidebar_menu = None;
                    this.session_action_menu = None;
                    this.rex_tab_menu = None;
                    this.directory_menu = Some(FolderMenu {
                        host_id: menu_host_id.clone(),
                        endpoint: menu_endpoint.clone(),
                        kind: FolderMenuKind::RegisteredDirectory {
                            host_name: menu_host_name.clone(),
                            name: menu_name.clone(),
                            path: menu_path.clone(),
                            route_identity: menu_route_identity.clone(),
                            active_selection: active_selection.clone(),
                            kill_selection: kill_selection.clone(),
                        },
                        position: event.position(),
                    });
                    cx.notify();
                })),
        );

        if can_open {
            row = row.on_click(cx.listener(move |this, _, window, cx| {
                this.select_session(&open_selection, window, cx);
            }));
        }
        row.into_any_element()
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn push_child_folder_rows(
        &self,
        rows: &mut Vec<gpui::AnyElement>,
        host_index: usize,
        host: &HostItem,
        parent_path: &str,
        inherited_route: Option<&str>,
        depth: usize,
        preferences: &workspace::SidebarPreferences,
        cx: &mut Context<Self>,
    ) {
        if depth > MAX_BROWSE_DEPTH {
            return;
        }
        let key = FolderKey::new(host.id(), parent_path);
        let Some(state) = self.directory_browser.folders.get(&key) else {
            return;
        };
        let indent =
            NESTED_SESSION_ROW_INSET + f32::from(u16::try_from(depth).unwrap_or(u16::MAX)) * 14.0;
        if let Some(error) = &state.error {
            rows.push(
                div()
                    .pl(px(indent))
                    .pr_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme::DANGER)
                    .child(error.clone())
                    .into_any_element(),
            );
            return;
        }
        if state.loading_op.is_some() && state.listing.is_none() {
            rows.push(
                div()
                    .pl(px(indent))
                    .pr_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme::TEXT_MUTED)
                    .child("Loading folders…")
                    .into_any_element(),
            );
            return;
        }
        let Some(listing) = &state.listing else {
            return;
        };
        let route_identity = state
            .route_identity
            .as_deref()
            .or(inherited_route)
            .map(str::to_owned);
        let children = unregistered_children(listing.entries(), host);
        if children.is_empty() {
            rows.push(
                div()
                    .pl(px(indent))
                    .pr_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme::TEXT_MUTED)
                    .child("No visible child folders")
                    .into_any_element(),
            );
        }
        for child in &children {
            let child_path = child.path().to_owned();
            let child_expanded = self.directory_browser.is_expanded(host.id(), &child_path);
            let is_git = child.project_path().is_some();
            let toggle_host_id = host.id().to_owned();
            let toggle_endpoint = host.endpoint().to_owned();
            let toggle_path = child_path.clone();
            let click_host_id = host.id().to_owned();
            let click_endpoint = host.endpoint().to_owned();
            let click_path = child_path.clone();
            let menu_host_id = host.id().to_owned();
            let menu_endpoint = host.endpoint().to_owned();
            let menu_path = child_path.clone();
            let menu_project_path = child.project_path().map(str::to_owned);
            let menu_route = route_identity.clone();

            rows.push(
                div()
                    .id((
                        gpui::ElementId::named_usize("browsed-folder-host", host_index),
                        child_path.clone(),
                    ))
                    .ml_1()
                    .mr_1()
                    .h(px(sidebar::row_height(preferences)))
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl(px(indent))
                    .pr_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::HOVER))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_directory_folder(
                            &click_host_id,
                            &click_endpoint,
                            &click_path,
                            cx,
                        );
                    }))
                    .child(
                        div()
                            .id((
                                gpui::ElementId::named_usize(
                                    "browsed-folder-toggle-host",
                                    host_index,
                                ),
                                child_path.clone(),
                            ))
                            .w(px(16.0))
                            .h(px(22.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(
                                if child_expanded {
                                    Icon::ChevronDown
                                } else {
                                    Icon::ChevronRight
                                },
                                13.0,
                                theme::TEXT_MUTED,
                            ))
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_directory_folder(
                                    &toggle_host_id,
                                    &toggle_endpoint,
                                    &toggle_path,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .text_color(theme::TEXT_SECONDARY)
                            .child(child.name().to_owned()),
                    )
                    .when(is_git, |row| {
                        row.child(
                            div()
                                .px_1()
                                .rounded_sm()
                                .bg(theme::CONTROL)
                                .text_xs()
                                .text_color(theme::ACCENT)
                                .child("git"),
                        )
                    })
                    .child(
                        div()
                            .id((
                                gpui::ElementId::named_usize(
                                    "browsed-folder-menu-host",
                                    host_index,
                                ),
                                child_path.clone(),
                            ))
                            .size(px(22.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .hover(|style| style.bg(theme::SELECTED_HOVER).text_color(theme::TEXT))
                            .child("···")
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.sidebar_menu = None;
                                this.session_action_menu = None;
                                this.rex_tab_menu = None;
                                this.directory_menu = Some(FolderMenu {
                                    host_id: menu_host_id.clone(),
                                    endpoint: menu_endpoint.clone(),
                                    kind: FolderMenuKind::UnregisteredChild {
                                        path: menu_path.clone(),
                                        project_path: menu_project_path.clone(),
                                        route_identity: menu_route.clone(),
                                    },
                                    position: event.position(),
                                });
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
            if child_expanded {
                self.push_child_folder_rows(
                    rows,
                    host_index,
                    host,
                    &child_path,
                    route_identity.as_deref(),
                    depth + 1,
                    preferences,
                    cx,
                );
            }
        }
        if listing.truncated() {
            rows.push(
                div()
                    .pl(px(indent))
                    .pr_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme::TEXT_MUTED)
                    .child("Large folder: only the first 1,000 entries were inspected.")
                    .into_any_element(),
            );
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn directory_menu_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.directory_menu.as_ref()?.clone();
        let viewport = window.viewport_size();
        let width = px(200.0);
        let left = (menu.position.x - width + px(24.0))
            .max(px(8.0))
            .min((viewport.width - width - px(8.0)).max(px(8.0)));
        let top = (menu.position.y + px(8.0))
            .max(px(8.0))
            .min((viewport.height - px(160.0)).max(px(8.0)));
        let snapshot = self.workspace.snapshot();
        let host = snapshot.hosts().iter().find(|h| h.id() == menu.host_id);
        let mut items: Vec<gpui::AnyElement> = Vec::new();
        match &menu.kind {
            FolderMenuKind::RegisteredDirectory {
                host_name,
                name,
                path,
                route_identity,
                active_selection,
                kill_selection,
            } => {
                if let Some(active) = active_selection.as_deref().cloned()
                    && selection_is_active_in_snapshot(&active, &snapshot)
                {
                    items.push(Self::folder_menu_item(
                        "dir-menu-detach",
                        "Detach",
                        false,
                        cx.listener(move |this, _, window, cx| {
                            this.directory_menu = None;
                            let current = this.workspace.snapshot();
                            if selection_is_active_in_snapshot(&active, &current) {
                                this.detach_session(window, cx);
                            }
                        }),
                    ));
                }
                let refresh_host = menu.host_id.clone();
                let refresh_endpoint = menu.endpoint.clone();
                let refresh_path = path.clone();
                items.push(Self::folder_menu_item(
                    "dir-menu-refresh",
                    "Refresh Folders",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.directory_menu = None;
                        this.refresh_directory_folder(
                            &refresh_host,
                            &refresh_endpoint,
                            &refresh_path,
                            cx,
                        );
                    }),
                ));
                if let Some(selection) = kill_selection.as_deref().cloned() {
                    items.push(Self::folder_menu_item(
                        "dir-menu-kill",
                        "Kill Session…",
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.directory_menu = None;
                            this.request_session_kill(&selection, cx);
                        }),
                    ));
                }
                if host.is_some_and(|h| {
                    h.can_remove_kwt_project() && (!h.is_ssh() || route_identity.is_some())
                }) {
                    let remove_host = menu.host_id.clone();
                    let remove_endpoint = menu.endpoint.clone();
                    let remove_host_name = host_name.clone();
                    let remove_name = name.clone();
                    let remove_path = path.clone();
                    let remove_route = route_identity.clone();
                    items.push(Self::folder_menu_item(
                        "dir-menu-remove",
                        "Remove Directory…",
                        true,
                        cx.listener(move |this, _, window, cx| {
                            this.open_remove_directory(
                                &remove_host,
                                &remove_endpoint,
                                &remove_host_name,
                                &remove_name,
                                &remove_path,
                                remove_route.clone(),
                                window,
                                cx,
                            );
                        }),
                    ));
                }
            }
            FolderMenuKind::UnregisteredChild {
                path,
                project_path,
                route_identity,
            } => {
                let can_add = host.is_some_and(HostItem::can_add_kwt_project);
                if can_add
                    && let Some(project_path) = project_path
                    && host.is_none_or(|h| !project_path_is_registered(h, project_path))
                {
                    let p_host = menu.host_id.clone();
                    let p_endpoint = menu.endpoint.clone();
                    let p_path = path.clone();
                    let p_project = project_path.clone();
                    let p_route = route_identity.clone();
                    items.push(Self::folder_menu_item(
                        "dir-menu-add-project",
                        "Add Project",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.directory_menu = None;
                            this.register_browsed_folder(
                                &p_host,
                                &p_endpoint,
                                &p_path,
                                Some(&p_project),
                                p_route.as_deref(),
                                true,
                                cx,
                            );
                        }),
                    ));
                }
                if can_add {
                    let d_host = menu.host_id.clone();
                    let d_endpoint = menu.endpoint.clone();
                    let d_path = path.clone();
                    let d_route = route_identity.clone();
                    items.push(Self::folder_menu_item(
                        "dir-menu-add-directory",
                        "Add Directory",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.directory_menu = None;
                            this.register_browsed_folder(
                                &d_host,
                                &d_endpoint,
                                &d_path,
                                None,
                                d_route.as_deref(),
                                false,
                                cx,
                            );
                        }),
                    ));
                }
                let r_host = menu.host_id.clone();
                let r_endpoint = menu.endpoint.clone();
                let r_path = path.clone();
                items.push(Self::folder_menu_item(
                    "dir-menu-refresh-child",
                    "Refresh Folders",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.directory_menu = None;
                        this.refresh_directory_folder(&r_host, &r_endpoint, &r_path, cx);
                    }),
                ));
            }
        }
        Some(
            deferred(
                div()
                    .id("directory-menu-backdrop")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.directory_menu = None;
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .id("directory-menu-surface")
                            .absolute()
                            .left(left)
                            .top(top)
                            .w(width)
                            .p_1()
                            .rounded_md()
                            .border_1()
                            .border_color(theme::OUTLINE)
                            .bg(theme::RAISED)
                            .shadow_lg()
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .children(items),
                    ),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    fn folder_menu_item(
        id: &'static str,
        label: &'static str,
        destructive: bool,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::AnyElement {
        div()
            .id(id)
            .px_2()
            .py_1()
            .rounded_sm()
            .cursor_pointer()
            .text_xs()
            .text_color(if destructive {
                theme::DANGER
            } else {
                theme::TEXT
            })
            .hover(move |style| {
                style.bg(if destructive {
                    theme::DANGER_SOFT
                } else {
                    theme::HOVER
                })
            })
            .child(label)
            .on_click(on_click)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{BrowserState, project_path_is_registered, unregistered_children};
    use workspace::{
        DirectoryWorkspaceItem, HostConnectionState, HostItem, KwtDirectoryEntry,
        KwtDirectoryListing, KwtTmuxAttachMode, ProjectItem,
    };

    #[test]
    fn unregistered_children_filters_existing_projects_and_directories() {
        let host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_kwt_inventory(
            vec![ProjectItem::new(
                "github.com/acme/api",
                "api",
                "/srv/code/api/",
                "fp-1",
                Vec::new(),
            )],
            vec![DirectoryWorkspaceItem::new(
                "docs",
                "/srv/code/docs",
                "docs",
                (None, KwtTmuxAttachMode::Direct),
                false,
            )],
        );
        let entries = vec![
            KwtDirectoryEntry::new("api", "/srv/code/api", Some("/srv/code/api".into())),
            KwtDirectoryEntry::new("docs", "/srv/code/docs", None),
            KwtDirectoryEntry::new("web", "/srv/code/web", Some("/srv/code/web".into())),
            KwtDirectoryEntry::new("scratch", "/srv/code/scratch", None),
        ];
        let visible = unregistered_children(&entries, &host);
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].name(), "web");
        assert_eq!(visible[1].name(), "scratch");
        assert!(project_path_is_registered(&host, "/srv/code/api"));
        assert!(!project_path_is_registered(&host, "/srv/code/web"));
    }

    #[test]
    fn browser_state_invalidates_cached_listings_when_host_disconnects() {
        let mut browser = BrowserState::default();
        let ready = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        );
        browser.sync_hosts(&[ready]);
        let key = super::FolderKey::new("ssh:studio", "/srv/code");
        browser.folders.insert(
            key.clone(),
            super::FolderState {
                expanded: true,
                loading_op: None,
                listing: Some(KwtDirectoryListing::new("/srv/code", Vec::new(), false)),
                route_identity: Some("route-1".into()),
                error: None,
            },
        );
        let disconnected = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Disconnected,
            Vec::new(),
            None,
        );
        browser.sync_hosts(&[disconnected]);
        let state = browser.folders.get(&key).unwrap();
        assert!(state.listing.is_none());
        assert!(state.route_identity.is_none());
        assert!(state.expanded);
    }

    #[test]
    fn browser_state_invalidates_cached_listings_when_route_changes_without_disconnect_frame() {
        let mut browser = BrowserState::default();
        let route_a = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_route_identity("route-a");
        browser.sync_hosts(&[route_a]);
        let key = super::FolderKey::new("ssh:studio", "/srv/code");
        browser.folders.insert(
            key.clone(),
            super::FolderState {
                expanded: true,
                loading_op: None,
                listing: Some(KwtDirectoryListing::new("/srv/code", Vec::new(), false)),
                route_identity: Some("route-a".into()),
                error: None,
            },
        );

        let route_b = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_route_identity("route-b");
        browser.sync_hosts(&[route_b]);
        let state = browser.folders.get(&key).unwrap();
        assert!(state.listing.is_none());
        assert!(state.route_identity.is_none());
        assert!(state.expanded);
    }

    #[test]
    fn browser_state_clears_loading_when_generation_bumps_with_same_route() {
        let mut browser = BrowserState::default();
        let gen_1 = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_route_identity("route-a")
        .with_connection_generation(1);
        browser.sync_hosts(&[gen_1]);
        let key = super::FolderKey::new("ssh:studio", "/srv/code");
        browser.folders.insert(
            key.clone(),
            super::FolderState {
                expanded: true,
                loading_op: Some(42),
                listing: None,
                route_identity: None,
                error: None,
            },
        );

        let gen_2 = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_route_identity("route-a")
        .with_connection_generation(2);
        browser.sync_hosts(&[gen_2]);
        let state = browser.folders.get(&key).unwrap();
        assert_eq!(state.loading_op, None);
        assert!(state.listing.is_none());
        assert!(state.expanded);
    }

    #[test]
    fn project_dialog_only_owns_matching_submitted_host_mutation() {
        let unsubmitted = super::ProjectDialog::Add {
            host_id: "ssh:host-b".to_owned(),
            endpoint: "host-b".to_owned(),
            kind: super::super::AddProjectKind::Directory,
            path: "/srv/draft".to_owned(),
            picked_path: false,
            operation_id: None,
            submitting: false,
            error: None,
        };
        assert!(!unsubmitted.owns_mutation(
            10,
            "ssh:host-b",
            workspace::KwtProjectAction::AddDirectory
        ));
        assert!(!unsubmitted.owns_mutation(
            10,
            "ssh:host-a",
            workspace::KwtProjectAction::AddDirectory
        ));

        let submitted_b = super::ProjectDialog::Add {
            host_id: "ssh:host-b".to_owned(),
            endpoint: "host-b".to_owned(),
            kind: super::super::AddProjectKind::Directory,
            path: "/srv/draft".to_owned(),
            picked_path: false,
            operation_id: Some(11),
            submitting: true,
            error: None,
        };
        assert!(!submitted_b.owns_mutation(
            10,
            "ssh:host-b",
            workspace::KwtProjectAction::AddDirectory
        ));
        assert!(!submitted_b.owns_mutation(
            11,
            "ssh:host-a",
            workspace::KwtProjectAction::AddDirectory
        ));
        assert!(submitted_b.owns_mutation(
            11,
            "ssh:host-b",
            workspace::KwtProjectAction::AddDirectory
        ));
        assert!(!submitted_b.owns_mutation(11, "ssh:host-b", workspace::KwtProjectAction::Add));
    }
}
