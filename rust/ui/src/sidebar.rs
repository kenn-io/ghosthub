use super::*;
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
        SidebarRowHeight::Regular => 28.0,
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

fn backend_tint(kind: workspace::SessionKind) -> u32 {
    match kind {
        workspace::SessionKind::Tmux => 0x54_c4bd,
        workspace::SessionKind::Zellij => 0xd9_b552,
        workspace::SessionKind::HerdrCore | workspace::SessionKind::Herdr => 0x85_a3f2,
        workspace::SessionKind::Rex => 0xc3_9ff0,
    }
}

fn label(kind: workspace::SessionKind, style: BackendLabel) -> gpui::AnyElement {
    let color = backend_tint(kind);
    if style == BackendLabel::Dot {
        return div()
            .size(px(6.0))
            .flex_none()
            .rounded_full()
            .bg(rgb(color))
            .into_any_element();
    }
    div()
        .flex_none()
        .text_size(px(10.0))
        .font_family(UI_MONOSPACE_FONT)
        .text_color(rgb(color))
        .px(px(5.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .when(style == BackendLabel::Chip, |el| {
            el.bg(rgba((color << 8) | 0x1f))
        })
        .child(backend_label(kind))
        .into_any_element()
}

pub(super) fn activity_badge(activity: &workspace::AgentActivity) -> gpui::Div {
    let (color, dot_size, dot_color) = match activity.state() {
        workspace::AgentState::Approval => (0xe8_ad66, 5.0, rgba(0xe8ad_66ff)),
        workspace::AgentState::Input => (0xc0_9be8, 5.0, rgba(0xc09b_e8ff)),
        workspace::AgentState::Done => (0x79_c9a3, 4.0, rgba(0x79c9_a3b3)),
        workspace::AgentState::Working => (0x79_c9a3, 5.0, rgba(0x79c9_a3ff)),
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(3.0))
        .text_size(px(10.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(color))
        .child(div().size(px(dot_size)).rounded_full().bg(dot_color))
        .child(activity.title())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ChecksGlyph {
    Success,
    Failure,
    Pending,
}

/// Derived sidebar badges for one worktree row.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct WorktreeRowStatus {
    pub(super) diff_added: Option<u64>,
    pub(super) diff_removed: Option<u64>,
    pub(super) sync_ahead: Option<u64>,
    pub(super) sync_behind: Option<u64>,
    pub(super) pr_number: Option<u64>,
    pub(super) pr_title: Option<String>,
    pub(super) is_draft: bool,
    pub(super) checks: Option<ChecksGlyph>,
}

impl WorktreeRowStatus {
    pub(super) fn from_worktree(worktree: &workspace::WorktreeItem) -> Self {
        let checks = match worktree.checks_status() {
            Some(workspace::KwtChecksStatus::Success) => Some(ChecksGlyph::Success),
            Some(workspace::KwtChecksStatus::Failure) => Some(ChecksGlyph::Failure),
            Some(workspace::KwtChecksStatus::Pending) => Some(ChecksGlyph::Pending),
            Some(workspace::KwtChecksStatus::None) | None => None,
        };
        Self {
            diff_added: worktree.diff_added().filter(|&count| count > 0),
            diff_removed: worktree.diff_removed().filter(|&count| count > 0),
            sync_ahead: worktree.sync_ahead().filter(|&count| count > 0),
            sync_behind: worktree.sync_behind().filter(|&count| count > 0),
            pr_number: worktree.linked_pull_request_number(),
            pr_title: worktree.pull_request_title().map(str::to_owned),
            is_draft: worktree.pull_request_state() == Some(workspace::KwtPullRequestState::Draft),
            checks,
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

    pub(super) fn is_empty(&self) -> bool {
        self.diff_added.is_none()
            && self.diff_removed.is_none()
            && self.sync_ahead.is_none()
            && self.sync_behind.is_none()
            && self.pr_number.is_none()
    }

    pub(super) fn tooltip(
        &self,
        activity: Option<&workspace::AgentActivity>,
        is_hidden: bool,
    ) -> Option<String> {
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
            if let Some(checks) = self.checks {
                parts.push(
                    match checks {
                        ChecksGlyph::Success => "Checks passing",
                        ChecksGlyph::Failure => "Checks failing",
                        ChecksGlyph::Pending => "Checks pending",
                    }
                    .to_owned(),
                );
            }
        }
        let mut diff_parts = Vec::new();
        if let Some(added) = self.diff_added {
            diff_parts.push(format!("+{added}"));
        }
        if let Some(removed) = self.diff_removed {
            diff_parts.push(format!("−{removed}"));
        }
        if !diff_parts.is_empty() {
            parts.push(diff_parts.join(" "));
        }
        let mut sync_parts = Vec::new();
        if let Some(ahead) = self.sync_ahead {
            sync_parts.push(format!("↑{ahead}"));
        }
        if let Some(behind) = self.sync_behind {
            sync_parts.push(format!("↓{behind}"));
        }
        if !sync_parts.is_empty() {
            parts.push(sync_parts.join(" "));
        }
        if is_hidden {
            parts.push("Hidden worktree".to_owned());
        }
        if let Some(activity) = activity {
            parts.push(activity.label());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

fn checks_glyph_badge(glyph: ChecksGlyph) -> gpui::AnyElement {
    match glyph {
        ChecksGlyph::Success => div()
            .flex_none()
            .size(px(12.0))
            .rounded_full()
            .bg(rgb(0x4c_b86b))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(8.5))
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(rgb(0x0f_141b))
            .child("✓")
            .into_any_element(),
        ChecksGlyph::Failure => div()
            .flex_none()
            .size(px(12.0))
            .rounded_full()
            .bg(rgb(0xd4_5862))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(9.0))
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(rgb(0x0f_141b))
            .child("×")
            .into_any_element(),
        ChecksGlyph::Pending => div()
            .flex_none()
            .size(px(12.0))
            .rounded_full()
            .border_1()
            .border_color(rgb(0x97_a3b5))
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(4.0)).rounded_full().bg(rgb(0x97_a3b5)))
            .into_any_element(),
    }
}

pub(super) fn worktree_status_cluster(status: &WorktreeRowStatus) -> Option<gpui::AnyElement> {
    if status.is_empty() {
        return None;
    }
    let mut cluster = div().flex_none().flex().items_center().gap(px(4.0));
    if status.diff_added.is_some()
        || status.diff_removed.is_some()
        || status.sync_ahead.is_some()
        || status.sync_behind.is_some()
    {
        let mut metrics = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(3.0))
            .text_size(px(10.0))
            .font_family(UI_MONOSPACE_FONT);
        if let Some(added) = status.diff_added {
            metrics = metrics.child(div().text_color(rgb(0x66_c482)).child(format!("+{added}")));
        }
        if let Some(removed) = status.diff_removed {
            metrics = metrics.child(
                div()
                    .text_color(rgb(0xe0_6c75))
                    .child(format!("−{removed}")),
            );
        }
        if let Some(ahead) = status.sync_ahead {
            metrics = metrics.child(div().text_color(rgb(0x8a_96a8)).child(format!("↑{ahead}")));
        }
        if let Some(behind) = status.sync_behind {
            metrics = metrics.child(div().text_color(rgb(0x8a_96a8)).child(format!("↓{behind}")));
        }
        cluster = cluster.child(metrics);
    }
    if let Some(pr_label) = status.pr_label() {
        let mut pr = div().flex_none().flex().items_center().gap(px(3.0)).child(
            div()
                .text_size(px(10.5))
                .font_family(UI_MONOSPACE_FONT)
                .text_color(rgb(0x97_a3b5))
                .child(pr_label),
        );
        if let Some(checks) = status.checks {
            pr = pr.child(checks_glyph_badge(checks));
        }
        cluster = cluster.child(pr);
    }
    Some(cluster.into_any_element())
}

fn title_element(row: &SidebarSession) -> gpui::AnyElement {
    let title = row.title();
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
            .text_size(px(13.0))
            .child(div().flex_none().text_color(rgb(0x84_8c9a)).child(prefix))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(rgb(0xd4_dae4))
                    .child(suffix),
            )
            .into_any_element();
    }
    div()
        .min_w_0()
        .flex_1()
        .truncate()
        .text_size(px(13.0))
        .text_color(rgb(if row.is_inactive() {
            0x84_8c9a
        } else {
            0xd4_dae4
        }))
        .child(title)
        .into_any_element()
}
fn content(row: &SidebarSession, preferences: &SidebarPreferences) -> gpui::AnyElement {
    let selection = row.selection();
    let mut body = div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(6.0))
        .when(preferences.backend_label == BackendLabel::Dot, |el| {
            el.child(label(selection.kind(), BackendLabel::Dot))
        })
        .child(title_element(row));
    if let SidebarSession::Rex { detail, .. } = row {
        body = body.child(
            div()
                .text_size(px(10.0))
                .text_color(rgb(0x84_8c9a))
                .child(detail.clone()),
        );
    } else if let SidebarSession::HerdrCore {
        detail: Some(detail),
        ..
    } = row
    {
        body = body.child(
            div()
                .text_size(px(10.0))
                .text_color(rgb(0x84_8c9a))
                .child(detail.clone()),
        );
    }
    if row.stopped() {
        body = body.child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(0x84_8c9a))
                .child("stopped"),
        );
    }
    if let Some(saved) = row.saved_tmux() {
        let (status, color) = if saved.is_restoring {
            ("restoring…", 0x84_8c9a)
        } else if saved.has_interrupted_agents() {
            ("interrupted", 0xe8_ad66)
        } else {
            ("saved", 0x84_8c9a)
        };
        body = body.child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(color))
                .child(status),
        );
    }
    if let SidebarSession::Herdr(row) = row
        && let Some(operation) = row.inventory.as_ref().and_then(herdr_operation_label)
    {
        body = body.child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(0x84_8c9a))
                .child(operation),
        );
    }
    if let Some(activity) = row.activity() {
        body = body.child(activity_badge(activity));
    }
    body.when(preferences.backend_label != BackendLabel::Dot, |el| {
        el.child(label(selection.kind(), preferences.backend_label))
    })
    .pr(px(14.0))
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
            .bg(rgb(0x25_2d3a))
            .text_color(rgb(0xe1_e5ec))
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
            .bg(rgb(0x25_2d3a))
            .text_color(rgb(0xe1_e5ec))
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
        let mut element = div()
            .id(gpui::SharedString::from(row_id.clone()))
            .group(group.clone())
            .relative()
            .mx_1()
            .h(px(row_height(preferences)))
            .px_2()
            .flex()
            .items_center()
            .rounded(px(5.0))
            .bg(rgb(if row.active() {
                0x20_3349
            } else {
                APP_CHROME_BACKGROUND
            }))
            .when(interactive, |el| {
                el.cursor_pointer()
                    .hover(|style| style.bg(rgb(if row.active() { 0x26_3e58 } else { 0x1b_2029 })))
            })
            .when(!interactive, |el| el.opacity(0.55))
            .tooltip(move |_, cx| tooltip(hint.clone(), cx))
            .child(content(row, preferences));
        if !actions.is_empty() {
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
                    div().absolute().right(px(2.0)).child(
                        Self::session_action_menu_button(
                            0,
                            row_id,
                            action_selection,
                            actions,
                            group,
                            cx,
                        )
                        .w(px(20.0))
                        .h(px(row_height(preferences)))
                        .when(row.active(), |el| el.opacity(1.0)),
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
                .drag_over::<SessionDrag>(|style, _, _, _| style.bg(rgb(0x2b_4563)))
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
