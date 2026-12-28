use super::{
    APP_NAVIGATION_WIDTH, APP_TITLEBAR_HEIGHT, BackendLabel, Context, FluentBuilder,
    GpuiMouseButton, HostHeaderAction, HostItem, InteractiveElement, IntoElement, KeyDownEvent,
    NAVIGATION_HEADER_HEIGHT, NewSessionKind, ParentElement, RootView, SettingsPane,
    SidebarRowHeight, SidebarSort, StatefulInteractiveElement, Styled, Window, div,
    host_header_action,
    icons::{Icon, icon},
    popup_position, px, session_creation_available, theme, tooltip,
};
use workspace::SidebarT3ThreadVisibility;

#[derive(Clone)]
pub(crate) enum SidebarMenu {
    Options,
    BackendLabel,
    RowHeight,
    T3Threads,
    Create(String),
    Host(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SidebarMenuAction {
    HostPrimary,
    Sort(SidebarSort),
    OpenBackendLabelSubmenu,
    OpenRowHeightSubmenu,
    ToggleHideWorktreeSessions,
    ToggleHideRootCheckout,
    OpenT3ThreadsSubmenu,
    OpenSidebarSettings,
    SetBackendLabel(BackendLabel),
    SetRowHeight(SidebarRowHeight),
    SetT3Visibility(SidebarT3ThreadVisibility),
    NewSession(NewSessionKind),
    NewT3Thread,
    AddProject,
    RestoreSavedTmux,
}

impl SidebarMenuAction {
    const fn element_id(self) -> &'static str {
        match self {
            Self::HostPrimary => "sidebar-menu-host-primary",
            Self::Sort(SidebarSort::Manual) => "sidebar-menu-sort-manual",
            Self::Sort(SidebarSort::Name) => "sidebar-menu-sort-name",
            Self::Sort(SidebarSort::Backend) => "sidebar-menu-sort-backend",
            Self::Sort(SidebarSort::Attention) => "sidebar-menu-sort-attention",
            Self::OpenBackendLabelSubmenu => "sidebar-menu-submenu-backend-label",
            Self::OpenRowHeightSubmenu => "sidebar-menu-submenu-row-height",
            Self::ToggleHideWorktreeSessions => "sidebar-menu-toggle-hide-worktrees",
            Self::ToggleHideRootCheckout => "sidebar-menu-toggle-hide-root",
            Self::OpenT3ThreadsSubmenu => "sidebar-menu-submenu-t3-threads",
            Self::OpenSidebarSettings => "sidebar-menu-open-settings",
            Self::SetBackendLabel(BackendLabel::Chip) => "sidebar-menu-label-chip",
            Self::SetBackendLabel(BackendLabel::Text) => "sidebar-menu-label-text",
            Self::SetBackendLabel(BackendLabel::Dot) => "sidebar-menu-label-dot",
            Self::SetRowHeight(SidebarRowHeight::Regular) => "sidebar-menu-height-regular",
            Self::SetRowHeight(SidebarRowHeight::Compact) => "sidebar-menu-height-compact",
            Self::SetT3Visibility(SidebarT3ThreadVisibility::WatchedOnly) => {
                "sidebar-menu-t3-watched-only"
            }
            Self::SetT3Visibility(SidebarT3ThreadVisibility::ActiveAndWatched) => {
                "sidebar-menu-t3-active-and-watched"
            }
            Self::NewSession(NewSessionKind::Tmux) => "sidebar-menu-new-tmux",
            Self::NewSession(NewSessionKind::Zellij) => "sidebar-menu-new-zellij",
            Self::NewSession(NewSessionKind::Herdr) => "sidebar-menu-new-herdr",
            Self::NewT3Thread => "sidebar-menu-new-t3-thread",
            Self::AddProject => "sidebar-menu-add-project",
            Self::RestoreSavedTmux => "sidebar-menu-restore-saved-tmux",
        }
    }

    const fn has_submenu(self) -> bool {
        matches!(
            self,
            Self::OpenBackendLabelSubmenu | Self::OpenRowHeightSubmenu | Self::OpenT3ThreadsSubmenu
        )
    }
}

struct SidebarMenuRow {
    action: SidebarMenuAction,
    title: String,
    /// Whether a row that toggles or picks a setting is on.
    check: Option<bool>,
    reason: Option<String>,
    separator_before: bool,
}

fn resolve_selected_menu_index(
    rows: &[SidebarMenuRow],
    selected: Option<SidebarMenuAction>,
) -> usize {
    if rows.is_empty() {
        return 0;
    }
    selected
        .and_then(|action| rows.iter().position(|row| row.action == action))
        .unwrap_or(0)
}

fn sort_title(sort: SidebarSort) -> &'static str {
    match sort {
        SidebarSort::Manual => "Manual",
        SidebarSort::Name => "Name",
        SidebarSort::Backend => "Backend",
        SidebarSort::Attention => "Needs Attention",
    }
}

pub(crate) const SORTS: [SidebarSort; 4] = [
    SidebarSort::Manual,
    SidebarSort::Name,
    SidebarSort::Backend,
    SidebarSort::Attention,
];
const LABELS: [(BackendLabel, &str); 3] = [
    (BackendLabel::Chip, "Chip"),
    (BackendLabel::Text, "Text"),
    (BackendLabel::Dot, "Dot"),
];
const HEIGHTS: [(SidebarRowHeight, &str); 2] = [
    (SidebarRowHeight::Regular, "Regular"),
    (SidebarRowHeight::Compact, "Compact"),
];
const T3_VISIBILITIES: [(SidebarT3ThreadVisibility, &str); 2] = [
    (SidebarT3ThreadVisibility::WatchedOnly, "Watched only"),
    (
        SidebarT3ThreadVisibility::ActiveAndWatched,
        "Active & watched",
    ),
];
const BACKENDS: [NewSessionKind; 3] = [
    NewSessionKind::Tmux,
    NewSessionKind::Zellij,
    NewSessionKind::Herdr,
];

pub(super) fn options_icon(sort: SidebarSort) -> gpui::Div {
    let sorted = sort != SidebarSort::Manual;
    div()
        .size(px(28.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .child(icon(
            Icon::ListFilter,
            15.0,
            if sorted {
                theme::ACCENT
            } else {
                theme::TEXT_SECONDARY
            },
        ))
}

fn creation_reason(host: &HostItem, kind: NewSessionKind) -> Option<String> {
    if session_creation_available(host, kind) {
        return None;
    }
    if !host.accepts_session_actions() {
        return Some("Connect this host to create a session.".to_owned());
    }
    let diagnostic = match kind {
        NewSessionKind::Tmux => host.tmux_diagnostic(),
        NewSessionKind::Zellij => host.zellij_diagnostic(),
        NewSessionKind::Herdr => host.herdr_diagnostic(),
    };
    Some(diagnostic.map_or_else(
        || format!("{} is unavailable on this host.", creation_title(kind)),
        |error| error.message().to_owned(),
    ))
}

fn creation_title(kind: NewSessionKind) -> &'static str {
    match kind {
        NewSessionKind::Tmux => "tmux",
        NewSessionKind::Zellij => "Zellij",
        NewSessionKind::Herdr => "Herdr TUI",
    }
}

impl RootView {
    pub(crate) fn sidebar_options_button(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let sort = self.workspace.configured_sidebar().session_sort;
        let description = match sort {
            SidebarSort::Manual => "Manual order".to_owned(),
            _ => format!("Sorted by {}", sort_title(sort)),
        };
        let open = matches!(
            self.sidebar_menu,
            Some((
                SidebarMenu::Options
                    | SidebarMenu::BackendLabel
                    | SidebarMenu::RowHeight
                    | SidebarMenu::T3Threads,
                _
            ))
        );
        options_icon(sort)
            .id("sidebar-options")
            .cursor_pointer()
            .hover(|style| style.bg(theme::HOVER))
            .when(open, |el| el.bg(theme::HOVER))
            .when(!open, |el| {
                el.tooltip(move |_, cx| tooltip(format!("Sidebar options · {description}"), cx))
            })
            .on_click(cx.listener(|this, _, window, cx| {
                let anchor = gpui::point(
                    px(APP_NAVIGATION_WIDTH - 8.0),
                    px(APP_TITLEBAR_HEIGHT + NAVIGATION_HEADER_HEIGHT),
                );
                this.open_sidebar_menu(SidebarMenu::Options, anchor, window, cx);
            }))
            .into_any_element()
    }

    pub(crate) fn host_create_button(
        host: &HostItem,
        t3_only: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let host_id = host.id().to_owned();
        div()
            .id(gpui::SharedString::from(format!("create-on-{}", host.id())))
            .size(px(28.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .child(icon(Icon::Plus, 14.0, theme::TEXT_SECONDARY))
            .hover(|style| style.bg(theme::HOVER))
            .tooltip(move |_, cx| {
                tooltip(
                    if t3_only {
                        "New T3 Thread"
                    } else {
                        "New session or project"
                    }
                    .to_owned(),
                    cx,
                )
            })
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if t3_only {
                        this.open_new_t3_thread_dialog(Some(&host_id), window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    this.open_sidebar_menu(
                        SidebarMenu::Create(host_id.clone()),
                        event.position(),
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }),
            )
            .into_any_element()
    }

    pub(crate) fn open_sidebar_menu(
        &mut self,
        menu: SidebarMenu,
        point: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preferences = self.workspace.configured_sidebar();
        self.sidebar_menu_selected = match menu {
            SidebarMenu::Options => Some(SidebarMenuAction::Sort(preferences.session_sort)),
            SidebarMenu::BackendLabel => Some(SidebarMenuAction::SetBackendLabel(
                preferences.backend_label,
            )),
            SidebarMenu::RowHeight => Some(SidebarMenuAction::SetRowHeight(preferences.row_height)),
            SidebarMenu::T3Threads => Some(SidebarMenuAction::SetT3Visibility(
                self.workspace.t3_code_preferences().sidebar_visibility,
            )),
            SidebarMenu::Create(_) => Some(SidebarMenuAction::NewSession(BACKENDS[0])),
            SidebarMenu::Host(_) => Some(SidebarMenuAction::HostPrimary),
        };
        self.sidebar_menu = Some((menu, point));
        self.session_action_menu = None;
        window.focus(&self.sidebar_menu_focus, cx);
        cx.notify();
    }

    #[allow(clippy::too_many_lines)] // Menu actions stay grouped with their menu variant.
    fn choose_sidebar_menu_action(
        &mut self,
        action: SidebarMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((menu, point)) = self.sidebar_menu.clone() else {
            return;
        };
        match (menu, action) {
            (SidebarMenu::Host(host_id), SidebarMenuAction::HostPrimary) => {
                let snapshot = self.workspace.snapshot();
                let Some(host) = snapshot.hosts().iter().find(|host| host.id() == host_id) else {
                    return;
                };
                match host_header_action(host.connection()) {
                    HostHeaderAction::Cancel => self.cancel_host_connection(&host_id, cx),
                    HostHeaderAction::Connect
                    | HostHeaderAction::Refresh
                    | HostHeaderAction::Retry => self.connect_host(&host_id, cx),
                }
                window.focus(&self.focus, cx);
            }
            (SidebarMenu::Options, SidebarMenuAction::OpenBackendLabelSubmenu) => {
                self.open_sidebar_menu(SidebarMenu::BackendLabel, point, window, cx);
                return;
            }
            (SidebarMenu::Options, SidebarMenuAction::OpenRowHeightSubmenu) => {
                self.open_sidebar_menu(SidebarMenu::RowHeight, point, window, cx);
                return;
            }
            (SidebarMenu::Options, SidebarMenuAction::OpenT3ThreadsSubmenu) => {
                let snapshot = self.workspace.snapshot();
                let shows_t3 = snapshot.t3_hosts().any(HostItem::t3_available)
                    || !snapshot.t3_watched_threads().is_empty();
                if !shows_t3 {
                    return;
                }
                self.open_sidebar_menu(SidebarMenu::T3Threads, point, window, cx);
                return;
            }
            (SidebarMenu::Options, SidebarMenuAction::OpenSidebarSettings) => {
                self.open_settings(window, cx);
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.pane = SettingsPane::Sidebar;
                    dialog.sidebar_focus = Some(SettingsPane::Sidebar);
                }
            }
            (SidebarMenu::Options, SidebarMenuAction::Sort(sort)) => {
                if let Err(error) = self.workspace.update_sidebar(|preferences| {
                    preferences.session_sort = sort;
                }) {
                    self.diagnostic = Some(error.to_string());
                }
                window.focus(&self.focus, cx);
            }
            (SidebarMenu::Options, SidebarMenuAction::ToggleHideWorktreeSessions) => {
                if let Err(error) = self.workspace.update_sidebar(|preferences| {
                    preferences.hide_worktree_sessions = !preferences.hide_worktree_sessions;
                }) {
                    self.diagnostic = Some(error.to_string());
                }
                window.focus(&self.focus, cx);
            }
            (SidebarMenu::Options, SidebarMenuAction::ToggleHideRootCheckout) => {
                if let Err(error) = self.workspace.update_sidebar(|preferences| {
                    preferences.hide_root_checkout = !preferences.hide_root_checkout;
                }) {
                    self.diagnostic = Some(error.to_string());
                }
                window.focus(&self.focus, cx);
            }
            (SidebarMenu::T3Threads, SidebarMenuAction::SetT3Visibility(value)) => {
                if let Err(error) = self.workspace.update_t3_code_preferences(|prefs| {
                    prefs.sidebar_visibility = value;
                }) {
                    self.diagnostic = Some(error.to_string());
                }
                window.focus(&self.focus, cx);
            }
            (SidebarMenu::BackendLabel, SidebarMenuAction::SetBackendLabel(value)) => {
                if let Err(error) = self.workspace.update_sidebar(|preferences| {
                    preferences.backend_label = value;
                }) {
                    self.diagnostic = Some(error.to_string());
                }
                window.focus(&self.focus, cx);
            }
            (SidebarMenu::RowHeight, SidebarMenuAction::SetRowHeight(value)) => {
                if let Err(error) = self.workspace.update_sidebar(|preferences| {
                    preferences.row_height = value;
                }) {
                    self.diagnostic = Some(error.to_string());
                }
                window.focus(&self.focus, cx);
            }
            (SidebarMenu::Create(host_id), SidebarMenuAction::NewSession(kind)) => {
                let snapshot = self.workspace.snapshot();
                let Some(host) = snapshot.hosts().iter().find(|host| host.id() == host_id) else {
                    return;
                };
                if creation_reason(host, kind).is_some() {
                    return;
                }
                self.open_new_session(&host_id, host.endpoint(), kind, window, cx);
            }
            (SidebarMenu::Create(host_id), SidebarMenuAction::NewT3Thread) => {
                let snapshot = self.workspace.snapshot();
                let Some(host) = snapshot.hosts().iter().find(|host| host.id() == host_id) else {
                    return;
                };
                if !host.t3_available() {
                    return;
                }
                self.open_new_t3_thread_dialog(Some(&host_id), window, cx);
            }
            (SidebarMenu::Create(host_id), SidebarMenuAction::AddProject) => {
                let snapshot = self.workspace.snapshot();
                let Some(host) = snapshot.hosts().iter().find(|host| host.id() == host_id) else {
                    return;
                };
                if !host.can_add_kwt_project() {
                    return;
                }
                self.open_add_project(&host_id, host.endpoint(), window, cx);
            }
            (SidebarMenu::Create(host_id), SidebarMenuAction::RestoreSavedTmux) => {
                let snapshot = self.workspace.snapshot();
                let Some(host) = snapshot.hosts().iter().find(|host| host.id() == host_id) else {
                    return;
                };
                let preferences = self.workspace.configured_sidebar();
                let ids: Vec<String> = super::restorable_saved(host, &preferences)
                    .into_iter()
                    .map(|entry| entry.id)
                    .collect();
                if ids.is_empty() {
                    return;
                }
                self.restore_saved_tmux_sessions(&host_id, ids, false, cx);
                window.focus(&self.focus, cx);
            }
            _ => return,
        }
        self.sidebar_menu = None;
        cx.notify();
    }

    fn parent_sidebar_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((menu, point)) = self.sidebar_menu.clone() else {
            return;
        };
        let selected = match menu {
            SidebarMenu::BackendLabel => SidebarMenuAction::OpenBackendLabelSubmenu,
            SidebarMenu::RowHeight => SidebarMenuAction::OpenRowHeightSubmenu,
            SidebarMenu::T3Threads => SidebarMenuAction::OpenT3ThreadsSubmenu,
            _ => return,
        };
        self.open_sidebar_menu(SidebarMenu::Options, point, window, cx);
        self.sidebar_menu_selected = Some(selected);
    }

    fn sidebar_menu_rows(&self, menu: &SidebarMenu) -> Option<Vec<SidebarMenuRow>> {
        let snapshot = self.workspace.snapshot();
        let preferences = self.workspace.configured_sidebar();
        let rows = match menu {
            SidebarMenu::Host(id) => {
                let host = snapshot.hosts().iter().find(|host| host.id() == id)?;
                vec![SidebarMenuRow {
                    action: SidebarMenuAction::HostPrimary,
                    title: host_header_action(host.connection()).title().to_owned(),
                    check: None,
                    reason: None,
                    separator_before: false,
                }]
            }
            SidebarMenu::Options => {
                let shows_t3 = snapshot.t3_hosts().any(HostItem::t3_available)
                    || !snapshot.t3_watched_threads().is_empty();
                Self::sidebar_options_menu_rows(&preferences, shows_t3)
            }
            SidebarMenu::BackendLabel => LABELS
                .iter()
                .map(|(value, title)| SidebarMenuRow {
                    action: SidebarMenuAction::SetBackendLabel(*value),
                    title: (*title).to_owned(),
                    check: Some(*value == preferences.backend_label),
                    reason: None,
                    separator_before: false,
                })
                .collect(),
            SidebarMenu::RowHeight => HEIGHTS
                .iter()
                .map(|(value, title)| SidebarMenuRow {
                    action: SidebarMenuAction::SetRowHeight(*value),
                    title: (*title).to_owned(),
                    check: Some(*value == preferences.row_height),
                    reason: None,
                    separator_before: false,
                })
                .collect(),
            SidebarMenu::T3Threads => {
                let current = self.workspace.t3_code_preferences().sidebar_visibility;
                T3_VISIBILITIES
                    .iter()
                    .map(|(value, title)| SidebarMenuRow {
                        action: SidebarMenuAction::SetT3Visibility(*value),
                        title: (*title).to_owned(),
                        check: Some(*value == current),
                        reason: None,
                        separator_before: false,
                    })
                    .collect()
            }
            SidebarMenu::Create(id) => {
                let host = snapshot.hosts().iter().find(|host| host.id() == id)?;
                Self::sidebar_create_menu_rows(host, &preferences)
            }
        };
        Some(rows)
    }

    fn sidebar_options_menu_rows(
        preferences: &workspace::SidebarPreferences,
        shows_t3: bool,
    ) -> Vec<SidebarMenuRow> {
        let mut rows: Vec<SidebarMenuRow> = SORTS
            .iter()
            .map(|sort| SidebarMenuRow {
                action: SidebarMenuAction::Sort(*sort),
                title: sort_title(*sort).to_owned(),
                check: Some(*sort == preferences.session_sort),
                reason: None,
                separator_before: false,
            })
            .collect();
        rows.push(SidebarMenuRow {
            action: SidebarMenuAction::OpenBackendLabelSubmenu,
            title: "Backend Label".to_owned(),
            check: None,
            reason: None,
            separator_before: true,
        });
        rows.push(SidebarMenuRow {
            action: SidebarMenuAction::OpenRowHeightSubmenu,
            title: "Row Height".to_owned(),
            check: None,
            reason: None,
            separator_before: false,
        });
        rows.push(SidebarMenuRow {
            action: SidebarMenuAction::ToggleHideWorktreeSessions,
            title: "Hide Worktree Sessions".to_owned(),
            check: Some(preferences.hide_worktree_sessions),
            reason: None,
            separator_before: true,
        });
        rows.push(SidebarMenuRow {
            action: SidebarMenuAction::ToggleHideRootCheckout,
            title: "Hide Root Checkout".to_owned(),
            check: Some(preferences.hide_root_checkout),
            reason: None,
            separator_before: false,
        });
        if shows_t3 {
            rows.push(SidebarMenuRow {
                action: SidebarMenuAction::OpenT3ThreadsSubmenu,
                title: "T3 Code Threads".to_owned(),
                check: None,
                reason: None,
                separator_before: false,
            });
        }
        rows.push(SidebarMenuRow {
            action: SidebarMenuAction::OpenSidebarSettings,
            title: "Sidebar Settings…".to_owned(),
            check: None,
            reason: None,
            separator_before: true,
        });
        rows
    }

    fn sidebar_create_menu_rows(
        host: &HostItem,
        preferences: &workspace::SidebarPreferences,
    ) -> Vec<SidebarMenuRow> {
        let mut rows: Vec<SidebarMenuRow> = BACKENDS
            .iter()
            .map(|kind| SidebarMenuRow {
                action: SidebarMenuAction::NewSession(*kind),
                title: format!("New {} session", creation_title(*kind)),
                check: None,
                reason: creation_reason(host, *kind),
                separator_before: false,
            })
            .collect();
        if host.t3_available() {
            rows.push(SidebarMenuRow {
                action: SidebarMenuAction::NewT3Thread,
                title: "New T3 Thread…".to_owned(),
                check: None,
                reason: None,
                separator_before: false,
            });
        }
        let reason = if host.can_add_kwt_project() {
            None
        } else if !host.accepts_session_actions() {
            Some("Connect this host to add a project.".to_owned())
        } else if host.kwt_mutating() {
            Some("Wait for the current project operation to finish.".to_owned())
        } else {
            Some("KWT is unavailable on this host.".to_owned())
        };
        rows.push(SidebarMenuRow {
            action: SidebarMenuAction::AddProject,
            title: "Add Project…".to_owned(),
            check: None,
            reason,
            separator_before: false,
        });
        let restorable = super::restorable_saved(host, preferences).len();
        if restorable > 0 {
            rows.push(SidebarMenuRow {
                action: SidebarMenuAction::RestoreSavedTmux,
                title: super::restore_saved_title(restorable),
                check: None,
                reason: None,
                separator_before: false,
            });
        }
        rows
    }

    #[allow(clippy::too_many_lines)] // Menu items and their focus behavior stay in visual order.
    pub(crate) fn sidebar_menu_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (menu, point) = self.sidebar_menu.as_ref()?;
        let rows = self.sidebar_menu_rows(menu)?;
        let count = rows.len();
        let selected_index = resolve_selected_menu_index(&rows, self.sidebar_menu_selected);
        let is_options = matches!(menu, SidebarMenu::Options);
        let heading = match menu {
            SidebarMenu::Options => Some("Sort Sessions By"),
            SidebarMenu::BackendLabel => Some("Backend Label"),
            SidebarMenu::RowHeight => Some("Row Height"),
            SidebarMenu::T3Threads => Some("T3 Code Threads"),
            _ => None,
        };
        let (left, top) = popup_position(
            point.x.into(),
            point.y.into(),
            window.bounds().size.width.into(),
            window.bounds().size.height.into(),
            224.0,
            8.0 + 30.0 * f32::from(u16::try_from(count).expect("sidebar menu size"))
                + if heading.is_some() { 28.0 } else { 0.0 }
                + if is_options { 27.0 } else { 0.0 },
        );
        let mut items = div()
            .id("sidebar-menu")
            .track_focus(&self.sidebar_menu_focus)
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(224.0))
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(theme::OUTLINE)
            .bg(theme::RAISED)
            .shadow_lg()
            .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let current_rows = this
                    .sidebar_menu
                    .as_ref()
                    .and_then(|(menu, _)| this.sidebar_menu_rows(menu))
                    .unwrap_or_default();
                let current_count = current_rows.len();
                let current_index =
                    resolve_selected_menu_index(&current_rows, this.sidebar_menu_selected);
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.sidebar_menu = None;
                        window.focus(&this.focus, cx);
                    }
                    "up" if current_count > 0 => {
                        let next = (current_index + current_count - 1) % current_count;
                        this.sidebar_menu_selected = Some(current_rows[next].action);
                    }
                    "down" | "tab" if current_count > 0 => {
                        let next = (current_index + 1) % current_count;
                        this.sidebar_menu_selected = Some(current_rows[next].action);
                    }
                    "enter" | "space" => {
                        if let Some(row) = current_rows.get(current_index) {
                            this.choose_sidebar_menu_action(row.action, window, cx);
                        }
                    }
                    "right" => {
                        if let Some(row) = current_rows.get(current_index)
                            && row.action.has_submenu()
                        {
                            this.choose_sidebar_menu_action(row.action, window, cx);
                        }
                    }
                    "left" => this.parent_sidebar_menu(window, cx),
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        if let Some(heading) = heading {
            items = items.child(
                div()
                    .id("sidebar-menu-heading")
                    .h(px(28.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .text_size(px(11.0))
                    .text_color(theme::TEXT_MUTED)
                    .when(!is_options, |el| {
                        el.cursor_pointer()
                            .hover(|style| style.bg(theme::HOVER))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.parent_sidebar_menu(window, cx);
                            }))
                    })
                    .gap_1()
                    .when(!is_options, |el| {
                        el.child(icon(Icon::ChevronLeft, 12.0, theme::TEXT_MUTED))
                    })
                    .child(heading),
            );
        }
        let checkable = rows.iter().any(|row| row.check.is_some());
        for (index, row) in rows.into_iter().enumerate() {
            if row.separator_before {
                items = items.child(div().h(px(1.0)).my_1().bg(theme::LINE));
            }
            let action = row.action;
            let has_submenu = action.has_submenu();
            items = items.child(
                div()
                    .id(action.element_id())
                    .h(px(30.0))
                    .px_2()
                    .rounded_sm()
                    .flex()
                    .items_center()
                    .text_sm()
                    .text_color(if row.reason.is_some() {
                        theme::TEXT_MUTED
                    } else {
                        theme::TEXT
                    })
                    .when(index == selected_index, |el| el.bg(theme::SELECTED))
                    .when(row.reason.is_none(), |el| {
                        el.cursor_pointer()
                            .hover(move |style| {
                                style.bg(if index == selected_index {
                                    theme::SELECTED_HOVER
                                } else {
                                    theme::HOVER
                                })
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_sidebar_menu_action(action, window, cx);
                            }))
                    })
                    .when_some(row.reason, |el, reason| {
                        el.tooltip(move |_, cx| tooltip(reason.clone(), cx))
                    })
                    .when(checkable, |el| {
                        el.child(
                            div()
                                .w(px(20.0))
                                .flex_none()
                                .when(row.check == Some(true), |el| {
                                    el.child(icon(Icon::Check, 14.0, theme::ACCENT))
                                }),
                        )
                    })
                    .child(div().flex_1().child(row.title))
                    .when(has_submenu, |el| {
                        el.child(icon(Icon::ChevronRight, 14.0, theme::TEXT_MUTED))
                    }),
            );
        }
        Some(
            div()
                .occlude()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    GpuiMouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.sidebar_menu = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }),
                )
                .child(items)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(action: SidebarMenuAction) -> SidebarMenuRow {
        SidebarMenuRow {
            action,
            title: String::new(),
            check: None,
            reason: None,
            separator_before: false,
        }
    }

    #[test]
    fn sidebar_menu_selection_follows_action_identity_when_t3_row_disappears() {
        let with_t3 = vec![
            row(SidebarMenuAction::NewSession(NewSessionKind::Tmux)),
            row(SidebarMenuAction::NewT3Thread),
            row(SidebarMenuAction::AddProject),
            row(SidebarMenuAction::RestoreSavedTmux),
        ];
        assert_eq!(
            resolve_selected_menu_index(&with_t3, Some(SidebarMenuAction::AddProject)),
            2
        );

        let without_t3 = vec![
            row(SidebarMenuAction::NewSession(NewSessionKind::Tmux)),
            row(SidebarMenuAction::AddProject),
            row(SidebarMenuAction::RestoreSavedTmux),
        ];
        // Selection stays on AddProject (index 1), never shifting onto RestoreSavedTmux.
        assert_eq!(
            resolve_selected_menu_index(&without_t3, Some(SidebarMenuAction::AddProject)),
            1
        );
        assert_ne!(
            SidebarMenuAction::AddProject.element_id(),
            SidebarMenuAction::RestoreSavedTmux.element_id()
        );
    }
}
