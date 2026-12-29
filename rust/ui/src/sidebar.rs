use super::*;
use gpui::Rgba;
use workspace::{BackendLabel, SidebarPreferences, SidebarRowHeight, SidebarSort};

#[derive(Clone)]
pub(super) enum SidebarSession {
    Session(TreeSession),
    SavedTmux {
        selection: SessionSelection,
        entry: workspace::SavedTmuxSession,
    },
    Herdr(TreeHerdrSession),
    HerdrCore {
        selection: SessionSelection,
        title: String,
        detail: Option<String>,
        active: bool,
        available: bool,
    },
    Rex {
        selection: SessionSelection,
        title: String,
        detail: String,
        active: bool,
        available: bool,
    },
}

impl SidebarSession {
    pub(super) fn title(&self) -> String {
        match self {
            Self::Rex { title, .. } | Self::HerdrCore { title, .. } => return title.clone(),
            _ => {}
        }
        let show_endpoint = match self {
            Self::Session(row) => row.show_endpoint,
            Self::Herdr(row) => row.show_endpoint,
            Self::SavedTmux { .. } | Self::HerdrCore { .. } | Self::Rex { .. } => false,
        };
        let selection = self.selection();
        if show_endpoint {
            format!("{} · {}", selection.session(), selection.endpoint())
        } else {
            selection.session().to_owned()
        }
    }

    pub(super) fn selection(&self) -> &SessionSelection {
        match self {
            Self::Session(row) => &row.selection,
            Self::SavedTmux { selection, .. }
            | Self::HerdrCore { selection, .. }
            | Self::Rex { selection, .. } => selection,
            Self::Herdr(row) => &row.selection,
        }
    }

    fn action_selection(&self) -> &SessionSelection {
        match self {
            Self::Session(row) => &row.kill_selection,
            Self::SavedTmux { selection, .. }
            | Self::HerdrCore { selection, .. }
            | Self::Rex { selection, .. } => selection,
            Self::Herdr(row) => &row.selection,
        }
    }

    pub(super) fn saved_tmux(&self) -> Option<&workspace::SavedTmuxSession> {
        match self {
            Self::SavedTmux { entry, .. } => Some(entry),
            Self::Session(_) | Self::Herdr(_) | Self::HerdrCore { .. } | Self::Rex { .. } => None,
        }
    }

    pub(super) fn stopped(&self) -> bool {
        matches!(self, Self::Herdr(row) if row.inventory.as_ref().is_some_and(|item| item.state() == HerdrSessionState::Stopped))
    }

    fn is_inactive(&self) -> bool {
        self.stopped() || self.saved_tmux().is_some()
    }

    fn active(&self) -> bool {
        match self {
            Self::Session(row) => row.state.is_active(),
            Self::SavedTmux { .. } => false,
            Self::Herdr(row) => row.active,
            Self::HerdrCore { active, .. } | Self::Rex { active, .. } => *active,
        }
    }

    fn can_navigate(&self) -> bool {
        match self {
            Self::Session(row) => row.state.can_open(),
            Self::SavedTmux { .. } => false,
            Self::HerdrCore {
                available, active, ..
            }
            | Self::Rex {
                available, active, ..
            } => *available || *active,
            Self::Herdr(row) => {
                !self.stopped()
                    && row.access.can_open()
                    && row
                        .inventory
                        .as_ref()
                        .and_then(herdr_operation_label)
                        .is_none()
            }
        }
    }

    pub(super) fn can_open(&self) -> bool {
        self.can_navigate()
            || matches!(self, Self::SavedTmux { entry, .. } if !entry.is_restoring)
            || matches!(self, Self::Herdr(item) if self.stopped() && item.access.can_restart() && item.inventory.as_ref().and_then(herdr_operation_label).is_none())
    }

    fn activity(&self) -> Option<&workspace::AgentActivity> {
        match self {
            Self::Session(row) => row.agent_activity.as_ref(),
            Self::SavedTmux { .. } | Self::Herdr(_) | Self::HerdrCore { .. } | Self::Rex { .. } => {
                None
            }
        }
    }

    fn attention_rank(&self) -> u8 {
        match self.activity().map(workspace::AgentActivity::state) {
            Some(
                workspace::AgentState::Approval
                | workspace::AgentState::Input
                | workspace::AgentState::Done,
            ) => 0,
            Some(workspace::AgentState::Working) => 1,
            None => 2,
        }
    }

    fn actions(&self, host: &HostItem, continue_interrupted_agents: bool) -> Vec<SessionRowAction> {
        match self {
            Self::HerdrCore { active, .. } => {
                if *active {
                    vec![SessionRowAction::Detach]
                } else {
                    Vec::new()
                }
            }
            Self::Rex {
                active, available, ..
            } => {
                let mut actions = Vec::new();
                if *active {
                    actions.push(SessionRowAction::Detach);
                }
                if *available {
                    actions.push(SessionRowAction::Rename);
                    actions.push(SessionRowAction::KillSession);
                }
                actions
            }
            Self::Session(row) => {
                let mut actions = tmux_row_actions(row.state.is_active(), row.state.can_kill());
                if workspace::can_rename_session(host, &row.selection) {
                    actions.insert(usize::from(row.state.is_active()), SessionRowAction::Rename);
                }
                actions
            }
            Self::SavedTmux { entry, .. } => {
                if entry.is_restoring {
                    return Vec::new();
                }
                let mut actions = vec![SessionRowAction::RestoreSavedTmux {
                    entry_id: entry.id.clone(),
                    continuing: false,
                }];
                if entry.has_interrupted_agents() && !continue_interrupted_agents {
                    actions.push(SessionRowAction::RestoreSavedTmux {
                        entry_id: entry.id.clone(),
                        continuing: true,
                    });
                }
                actions.push(SessionRowAction::DismissSavedTmux {
                    entry_id: entry.id.clone(),
                    host_name: host.name().to_owned(),
                });
                actions
            }
            Self::Herdr(row) => herdr_session_menu_actions(
                row.active,
                row.inventory.as_ref().map_or_else(Vec::new, |item| {
                    available_herdr_row_actions(row.access, item)
                }),
            ),
        }
    }
}

use workspace::session_order_id as order_id;

fn backend_rank(kind: workspace::SessionKind) -> u8 {
    match kind {
        workspace::SessionKind::Tmux => 0,
        workspace::SessionKind::Zellij => 1,
        workspace::SessionKind::HerdrCore => 2,
        workspace::SessionKind::Herdr => 3,
        workspace::SessionKind::Rex => 4,
    }
}

fn compare_names(left: &str, right: &str) -> std::cmp::Ordering {
    let left = left.to_lowercase();
    let right = right.to_lowercase();
    let mut left = left.chars().peekable();
    let mut right = right.chars().peekable();
    loop {
        if left.peek().is_some_and(char::is_ascii_digit)
            && right.peek().is_some_and(char::is_ascii_digit)
        {
            let mut left_digits = String::new();
            let mut right_digits = String::new();
            while left.peek().is_some_and(char::is_ascii_digit) {
                left_digits.push(left.next().expect("digit"));
            }
            while right.peek().is_some_and(char::is_ascii_digit) {
                right_digits.push(right.next().expect("digit"));
            }
            let left_digits = left_digits.trim_start_matches('0');
            let right_digits = right_digits.trim_start_matches('0');
            let order = left_digits
                .len()
                .cmp(&right_digits.len())
                .then_with(|| left_digits.cmp(right_digits));
            if !order.is_eq() {
                return order;
            }
        } else {
            let pair = (left.next(), right.next());
            match pair {
                (None, None) => return std::cmp::Ordering::Equal,
                (left, right) if left != right => return left.cmp(&right),
                _ => {}
            }
        }
    }
}

pub(super) fn sessions(
    host: &HostItem,
    active: Option<&SessionSelection>,
    retained: &[SessionSelection],
    preferences: &SidebarPreferences,
) -> Vec<SidebarSession> {
    let mut rows: Vec<_> =
        tree_sessions(host, active, retained, preferences.hide_worktree_sessions)
            .into_iter()
            .filter(|row| !preferences.hides_tmux_session(row.selection.session()))
            .chain(tree_zellij_sessions(host, active, retained))
            .map(SidebarSession::Session)
            .chain(
                tree_herdr_sessions(host, active, retained)
                    .into_iter()
                    .map(SidebarSession::Herdr),
            )
            .collect();
    rows.extend(
        host.restorable_saved_tmux_sessions()
            .into_iter()
            .filter(|entry| !preferences.hides_tmux_session(&entry.session))
            .map(|entry| SidebarSession::SavedTmux {
                selection: SessionSelection::new(host.id(), host.endpoint(), &entry.session),
                entry,
            }),
    );
    rows.extend(host.herdr_core_rows().iter().map(|row| {
        let selection = SessionSelection::herdr_core(host.id(), host.endpoint(), &row.address);
        let is_active = active == Some(&selection);
        SidebarSession::HerdrCore {
            selection,
            title: row.title.clone(),
            detail: row.detail.clone(),
            active: is_active,
            available: host.accepts_session_actions() && host.herdr_core_diagnostic().is_none(),
        }
    }));
    rows.extend(host.rex_sessions().iter().map(|session| {
        let selection = SessionSelection::rex(host.id(), host.endpoint(), &session.id);
        let is_active = active == Some(&selection);
        SidebarSession::Rex {
            selection,
            title: session.title.clone(),
            detail: session.detail.clone(),
            active: is_active,
            available: host.accepts_session_actions() && host.rex_diagnostic().is_none(),
        }
    }));
    rows.sort_by(|left, right| {
        backend_rank(left.selection().kind())
            .cmp(&backend_rank(right.selection().kind()))
            .then_with(|| compare_names(&left.title(), &right.title()))
            .then_with(|| order_id(left.selection()).cmp(&order_id(right.selection())))
    });
    match preferences.session_sort {
        SidebarSort::Backend => {}
        SidebarSort::Name => {
            rows.sort_by(|left, right| compare_names(&left.title(), &right.title()));
        }
        SidebarSort::Manual | SidebarSort::Attention => {
            let positions: HashMap<_, _> = preferences
                .session_order
                .iter()
                .enumerate()
                .map(|(index, key)| (key, index))
                .collect();
            rows.sort_by_cached_key(|row| {
                positions
                    .get(&order_id(row.selection()))
                    .copied()
                    .unwrap_or(usize::MAX)
            });
        }
    }
    if preferences.session_sort == SidebarSort::Attention {
        rows.sort_by_key(SidebarSession::attention_rank);
    }
    rows.sort_by_key(SidebarSession::is_inactive);
    rows
}

/// The saved sessions a host-wide restore acts on: the saved rows the
/// sidebar shows, without any that are already restoring.
pub(super) fn restorable_saved(
    host: &HostItem,
    preferences: &SidebarPreferences,
) -> Vec<workspace::SavedTmuxSession> {
    host.restorable_saved_tmux_sessions()
        .into_iter()
        .filter(|entry| !entry.is_restoring && !preferences.hides_tmux_session(&entry.session))
        .collect()
}

pub(super) fn restore_saved_title(count: usize) -> String {
    if count == 1 {
        "Restore Saved tmux Session".to_owned()
    } else {
        format!("Restore {count} Saved tmux Sessions")
    }
}

fn move_session(
    preferences: &mut SidebarPreferences,
    rows: &[SidebarSession],
    source: &str,
    target: &str,
) {
    if preferences.session_sort != SidebarSort::Manual || source == target {
        return;
    }
    let mut ids: Vec<_> = rows.iter().map(|row| order_id(row.selection())).collect();
    // Saved and stopped rows are shown last whatever their saved position.
    // Reorder within the saved order so they keep their place.
    ids.sort_by_key(|id| {
        preferences
            .session_order
            .iter()
            .position(|saved| saved == id)
            .unwrap_or(usize::MAX)
    });
    let (Some(from), Some(to)) = (
        ids.iter().position(|id| id == source),
        ids.iter().position(|id| id == target),
    ) else {
        return;
    };
    let moved = ids.remove(from);
    ids.insert(to, moved);
    let group: HashSet<_> = ids.iter().cloned().collect();
    preferences.session_order.retain(|id| !group.contains(id));
    preferences.session_order.extend(ids);
}

pub(super) fn row_height(preferences: &SidebarPreferences) -> f32 {
    match preferences.row_height {
        SidebarRowHeight::Regular => 30.0,
        SidebarRowHeight::Compact => 24.0,
    }
}

pub(super) fn backend_label(kind: workspace::SessionKind) -> &'static str {
    match kind {
        workspace::SessionKind::Tmux => "tmux",
        workspace::SessionKind::Zellij => "zellij",
        workspace::SessionKind::HerdrCore => "herdr",
        workspace::SessionKind::Herdr => "herdr tui",
        workspace::SessionKind::Rex => "rex",
    }
}

fn backend_tint(kind: workspace::SessionKind) -> Rgba {
    match kind {
        workspace::SessionKind::Tmux => theme::BACKEND_TMUX,
        workspace::SessionKind::Zellij => theme::BACKEND_ZELLIJ,
        workspace::SessionKind::HerdrCore | workspace::SessionKind::Herdr => theme::BACKEND_HERDR,
        workspace::SessionKind::Rex => theme::BACKEND_REX,
    }
}

pub(super) fn backend_badge(
    text: &'static str,
    tint: Rgba,
    style: BackendLabel,
    active: bool,
) -> gpui::AnyElement {
    match style {
        BackendLabel::Dot => div()
            .size(px(6.0))
            .flex_none()
            .rounded_full()
            .bg(tint)
            .into_any_element(),
        BackendLabel::Text => div()
            .flex_none()
            .text_size(px(11.5))
            .line_height(px(theme::TEXT_CAPTION_LINE_HEIGHT))
            .text_color(if active {
                theme::TEXT_SECONDARY
            } else {
                theme::TEXT_MUTED
            })
            .child(text)
            .into_any_element(),
        BackendLabel::Chip => div()
            .flex_none()
            .text_size(px(10.5))
            .font_family(UI_MONOSPACE_FONT)
            .text_color(tint)
            .px(px(5.0))
            .py(px(1.5))
            .rounded(px(4.0))
            .bg(theme::faded(tint, 12))
            .child(text)
            .into_any_element(),
    }
}

fn label(kind: workspace::SessionKind, style: BackendLabel, active: bool) -> gpui::AnyElement {
    backend_badge(backend_label(kind), backend_tint(kind), style, active)
}

pub(super) fn status_pill(text: &'static str, color: Rgba) -> gpui::Div {
    div()
        .flex_none()
        .h(px(18.0))
        .px(px(6.0))
        .rounded(px(9.0))
        .flex()
        .items_center()
        .bg(theme::faded(color, 16))
        .text_size(px(theme::TEXT_CAPTION))
        .line_height(px(theme::TEXT_CAPTION_LINE_HEIGHT))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(color)
        .child(text)
}

pub(super) fn activity_badge(activity: &workspace::AgentActivity) -> gpui::Div {
    let color = match activity.state() {
        workspace::AgentState::Approval => theme::WARNING,
        workspace::AgentState::Input => theme::INPUT,
        workspace::AgentState::Done => theme::SUCCESS,
        workspace::AgentState::Working => theme::ACCENT,
    };
    status_pill(activity.title(), color)
}

/// Derived pull-request badge state for one worktree row.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct WorktreeRowStatus {
    pub(super) pr_number: Option<u64>,
    pub(super) pr_title: Option<String>,
    pub(super) is_draft: bool,
}

impl WorktreeRowStatus {
    pub(super) fn from_worktree(worktree: &workspace::WorktreeItem) -> Self {
        Self {
            pr_number: worktree.linked_pull_request_number(),
            pr_title: worktree.pull_request_title().map(str::to_owned),
            is_draft: worktree.pull_request_state() == Some(workspace::KwtPullRequestState::Draft),
        }
    }

    pub(super) fn pr_label(&self) -> Option<String> {
        let number = self.pr_number?;
        Some(if self.is_draft {
            format!("#{number}·draft")
        } else {
            format!("#{number}")
        })
    }

    pub(super) fn tooltip(&self, activity: Option<&workspace::AgentActivity>) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(number) = self.pr_number {
            let mut pr = match self.pr_title.as_deref().map(str::trim) {
                Some(title) if !title.is_empty() => format!("PR #{number}: {title}"),
                _ => format!("PR #{number}"),
            };
            if self.is_draft {
                pr.push_str(" (draft)");
            }
            parts.push(pr);
        }
        if let Some(activity) = activity {
            parts.push(activity.label());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

pub(super) fn worktree_status_cluster(
    status: &WorktreeRowStatus,
    active: bool,
) -> Option<gpui::AnyElement> {
    let pr_label = status.pr_label()?;
    Some(
        div()
            .flex_none()
            .text_size(px(11.5))
            .line_height(px(theme::TEXT_CAPTION_LINE_HEIGHT))
            .text_color(if active {
                theme::TEXT_SECONDARY
            } else {
                theme::TEXT_MUTED
            })
            .child(pr_label)
            .into_any_element(),
    )
}

fn title_element(row: &SidebarSession) -> gpui::AnyElement {
    let title = row.title();
    let active = row.active();
    let metadata_color = if active {
        theme::TEXT_SECONDARY
    } else {
        theme::TEXT_MUTED
    };
    let title_color = if row.is_inactive() {
        metadata_color
    } else if active {
        theme::TEXT
    } else {
        theme::TEXT_SOFT
    };
    let weight = if active {
        gpui::FontWeight::MEDIUM
    } else {
        gpui::FontWeight::NORMAL
    };
    if matches!(row, SidebarSession::HerdrCore { .. })
        && let Some(split) = title.rfind(" / ")
    {
        let prefix = title[..split + 3].to_owned();
        let suffix = title[split + 3..].to_owned();
        return div()
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .overflow_hidden()
            .text_size(px(theme::TEXT_BODY))
            .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
            .font_weight(weight)
            .child(div().flex_none().text_color(metadata_color).child(prefix))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(title_color)
                    .child(suffix),
            )
            .into_any_element();
    }
    div()
        .min_w_0()
        .flex_1()
        .truncate()
        .text_size(px(theme::TEXT_BODY))
        .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
        .font_weight(weight)
        .text_color(title_color)
        .child(title)
        .into_any_element()
}

fn content(row: &SidebarSession, preferences: &SidebarPreferences) -> gpui::AnyElement {
    content_with_hover(row, preferences, None)
}

#[allow(clippy::too_many_lines)] // Keeps session icon, status badges, and hover-swapped label together.
fn content_with_hover(
    row: &SidebarSession,
    preferences: &SidebarPreferences,
    hover_group: Option<String>,
) -> gpui::AnyElement {
    let selection = row.selection();
    let active = row.active();
    let metadata_color = if active {
        theme::TEXT_SECONDARY
    } else {
        theme::TEXT_MUTED
    };
    let mut body = div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .child(if preferences.backend_label == BackendLabel::Dot {
            div()
                .w(px(15.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(label(selection.kind(), BackendLabel::Dot, active))
                .into_any_element()
        } else {
            icon(
                Icon::Terminal,
                15.0,
                if active {
                    theme::TEXT
                } else {
                    theme::TEXT_MUTED
                },
            )
            .into_any_element()
        })
        .child(title_element(row));
    if let SidebarSession::Rex { detail, .. } = row {
        body = body.child(
            div()
                .flex_none()
                .text_size(px(theme::TEXT_CAPTION))
                .text_color(metadata_color)
                .child(detail.clone()),
        );
    } else if let SidebarSession::HerdrCore {
        detail: Some(detail),
        ..
    } = row
    {
        body = body.child(
            div()
                .flex_none()
                .text_size(px(theme::TEXT_CAPTION))
                .text_color(metadata_color)
                .child(detail.clone()),
        );
    }
    if row.stopped() {
        body = body.child(
            div()
                .flex_none()
                .text_size(px(theme::TEXT_CAPTION))
                .text_color(metadata_color)
                .child("stopped"),
        );
    }
    if let Some(saved) = row.saved_tmux() {
        let (status, color) = if saved.is_restoring {
            ("restoring…", metadata_color)
        } else if saved.has_interrupted_agents() {
            ("interrupted", theme::WARNING)
        } else {
            ("saved", metadata_color)
        };
        body = body.child(
            div()
                .flex_none()
                .text_size(px(theme::TEXT_CAPTION))
                .text_color(color)
                .child(status),
        );
    }
    if let SidebarSession::Herdr(row) = row
        && let Some(operation) = row.inventory.as_ref().and_then(herdr_operation_label)
    {
        body = body.child(
            div()
                .flex_none()
                .text_size(px(theme::TEXT_CAPTION))
                .text_color(metadata_color)
                .child(operation),
        );
    }
    if let Some(activity) = row.activity() {
        body = body.child(activity_badge(activity));
    }
    body.when(preferences.backend_label != BackendLabel::Dot, |el| {
        let trailing = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .child(label(selection.kind(), preferences.backend_label, active));
        el.child(match hover_group {
            Some(group) => trailing.group_hover(group, |style| style.opacity(0.0)),
            None => trailing,
        })
    })
    .into_any_element()
}

#[derive(Clone)]
struct SessionDrag {
    selection: SessionSelection,
}

impl Render for SessionDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .when(cfg!(target_os = "linux"), |el| el.font_family("Inter"))
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme::OUTLINE)
            .bg(theme::RAISED)
            .shadow_md()
            .text_color(theme::TEXT)
            .text_sm()
            .child(self.selection.session().to_owned())
    }
}

struct SidebarTooltip(String);
impl Render for SidebarTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .when(cfg!(target_os = "linux"), |el| el.font_family("Inter"))
            .max_w(px(360.0))
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme::OUTLINE)
            .bg(theme::RAISED)
            .shadow_md()
            .text_color(theme::TEXT)
            .text_xs()
            .child(self.0.clone())
    }
}

pub(super) fn tooltip(text: String, cx: &mut App) -> gpui::AnyView {
    cx.new(|_| SidebarTooltip(text)).into()
}

impl RootView {
    #[allow(clippy::too_many_lines)] // One row keeps its click, drag and action targets together.
    pub(super) fn flat_session_row(
        row: &SidebarSession,
        host: &HostItem,
        preferences: &SidebarPreferences,
        continue_interrupted_agents: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let selection = row.selection().clone();
        let row_id = row.saved_tmux().map_or_else(
            || order_id(&selection),
            |entry| format!("saved-tmux-{}", entry.id),
        );
        let group = format!("session-{row_id}");
        let actions = row.actions(host, continue_interrupted_agents);
        let interactive = row.can_open();
        let stopped = row.stopped();
        let saved_entry_id = row.saved_tmux().map(|entry| entry.id.clone());
        let mut hint = format!(
            "{} · {} · {}",
            backend_label(selection.kind()),
            selection.session(),
            selection.endpoint()
        );
        if let Some(socket) = selection.tmux_socket_name() {
            hint.push_str(" · ");
            hint.push_str(socket);
        }
        if let Some(saved) = row.saved_tmux() {
            hint.push_str(" · ");
            hint.push_str(if saved.is_restoring {
                "restoring…"
            } else if saved.has_interrupted_agents() {
                "saved · interrupted agents"
            } else {
                "saved"
            });
        }
        if let Some(activity) = row.activity() {
            hint.push_str(" · ");
            hint.push_str(&activity.label());
        }
        let has_actions = !actions.is_empty();
        let mut element = div()
            .id(gpui::SharedString::from(row_id.clone()))
            .group(group.clone())
            .relative()
            .mx(px(6.0))
            .h(px(row_height(preferences)))
            .px(px(theme::SPACE_2))
            .flex()
            .items_center()
            .rounded(px(theme::RADIUS_SM))
            .bg(if row.active() {
                theme::SELECTED
            } else {
                theme::CHROME
            })
            .when(interactive, |el| {
                el.cursor_pointer().hover(|style| {
                    style.bg(if row.active() {
                        theme::SELECTED_HOVER
                    } else {
                        theme::HOVER
                    })
                })
            })
            .when(!interactive, |el| el.opacity(0.55))
            .tooltip(move |_, cx| tooltip(hint.clone(), cx))
            .child(content_with_hover(
                row,
                preferences,
                has_actions.then(|| group.clone()),
            ));
        if has_actions {
            let action_selection = row.action_selection().clone();
            let context_selection = action_selection.clone();
            let context_actions = actions.clone();
            element = element
                .on_mouse_down(
                    GpuiMouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.open_session_action_menu(
                            context_selection.clone(),
                            context_actions.clone(),
                            event.position,
                            window,
                            cx,
                        );
                    }),
                )
                .child(
                    div().absolute().right(px(4.0)).child(
                        Self::session_action_menu_button(
                            0,
                            row_id,
                            action_selection,
                            actions,
                            group,
                            cx,
                        )
                        .w(px(22.0))
                        .h(px(row_height(preferences) - 4.0)),
                    ),
                );
        }
        if preferences.session_sort == SidebarSort::Manual && saved_entry_id.is_none() {
            let target = selection.clone();
            element = element
                .on_drag(
                    SessionDrag {
                        selection: selection.clone(),
                    },
                    |drag, _, _, cx| cx.new(|_| drag.clone()),
                )
                .drag_over::<SessionDrag>(|style, _, _, _| style.bg(theme::SELECTED))
                .on_drop(cx.listener(move |this, drag: &SessionDrag, _, cx| {
                    if drag.selection.host_id() != target.host_id() {
                        return;
                    }
                    let snapshot = this.workspace.snapshot();
                    let Some(host) = snapshot
                        .hosts()
                        .iter()
                        .find(|host| host.id() == target.host_id())
                    else {
                        return;
                    };
                    let result = this.workspace.update_sidebar(|preferences| {
                        let rows = sessions(
                            host,
                            snapshot.active_selection(),
                            snapshot.retained_selections(),
                            preferences,
                        );
                        move_session(
                            preferences,
                            &rows,
                            &order_id(&drag.selection),
                            &order_id(&target),
                        );
                    });
                    if let Err(error) = result {
                        this.diagnostic = Some(error.to_string());
                    }
                    cx.notify();
                }));
        }
        element
            .when(interactive, |el| {
                el.on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(entry_id) = &saved_entry_id {
                        this.restore_saved_tmux_sessions(
                            selection.host_id(),
                            vec![entry_id.clone()],
                            false,
                            cx,
                        );
                    } else if stopped {
                        this.restart_herdr_session(&selection, window, cx);
                    } else {
                        this.select_session(&selection, window, cx);
                    }
                }))
            })
            .into_any_element()
    }

    pub(super) fn cycle_session(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(selection) = self.session_navigation_target(backwards) {
            self.select_session(&selection, window, cx);
        }
    }

    pub(super) fn session_navigation_target(&self, backwards: bool) -> Option<SessionSelection> {
        if self.settings_dialog.is_some()
            || self.new_session.is_some()
            || self.project_dialog.is_some()
            || self.kwt_trust_notice.is_some()
            || self.sidebar_menu.is_some()
            || self.session_action_menu.is_some()
            || self.directory_menu.is_some()
            || !self.ssh_prompts.is_empty()
            || self.saved_tmux_dismiss.is_some()
            || self.quit_confirmation.is_prompting()
            || self.workspace.session_kill_confirmation().is_some()
            || self.workspace.herdr_lifecycle_confirmation().is_some()
        {
            return None;
        }
        let snapshot = self.workspace.snapshot();
        let active = snapshot
            .active_selection()
            .cloned()
            .or_else(|| active_session_selection(snapshot.content()));
        let host_id = active
            .as_ref()
            .map(SessionSelection::host_id)
            .or(snapshot.selected_host());
        let host = snapshot
            .hosts()
            .iter()
            .find(|host| Some(host.id()) == host_id)?;
        let rows = sessions(
            host,
            active.as_ref(),
            snapshot.retained_selections(),
            &self.workspace.configured_sidebar(),
        );
        adjacent_session(&rows, active.as_ref(), backwards)
    }
}

fn adjacent_session(
    rows: &[SidebarSession],
    active: Option<&SessionSelection>,
    backwards: bool,
) -> Option<SessionSelection> {
    let available: Vec<_> = rows.iter().filter(|row| row.can_navigate()).collect();
    let Some(index) = available
        .iter()
        .position(|row| Some(row.selection()) == active)
    else {
        return if backwards {
            available.last()
        } else {
            available.first()
        }
        .map(|row| row.selection().clone());
    };
    if available.len() == 1 {
        return None;
    }
    let next = if backwards {
        (index + available.len() - 1) % available.len()
    } else {
        (index + 1) % available.len()
    };
    Some(available[next].selection().clone())
}

pub(super) mod menus;
pub(super) mod settings;
#[cfg(test)]
mod tests;
