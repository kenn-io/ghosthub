use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use gpui::{
    Context, FontWeight, KeyDownEvent, MouseButton as GpuiMouseButton, Rgba, Window, div,
    prelude::*, px,
};
use workspace::{
    BackendLabel, HostConnectionState, HostItem, ShortcutAction, SidebarPreferences,
    SidebarT3ThreadVisibility, T3PreparedEndpoint, T3ServerSearchHit, T3ServerSearchResult,
    T3ThreadFinderItem, T3ThreadFinderSection, T3ThreadSummary, WatchedT3Thread, Workspace,
    WorkspaceSnapshot, t3_host_key,
};

use super::{
    RootView, UI_MONOSPACE_FONT, components,
    icons::{Icon, icon},
    popup_position, sidebar, text_input, theme,
};

const T3_FINDER_SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
const T3_PERIODIC_POLL_INTERVAL: Duration = Duration::from_secs(15);

// Only a single embedded pane supersedes an earlier selection. On Linux, each
// local or SSH WebKitGTK window belongs to the host connection that opened it.
enum OpenScope {
    Selection(u64),
    LinuxWindow {
        is_ssh: bool,
        route: Option<String>,
        connection: Option<u64>,
    },
}

enum T3AsyncEvent {
    SearchCompleted {
        generation: u64,
        result: T3ServerSearchResult,
    },
    OpenReady {
        scope: OpenScope,
        host_id: String,
        #[cfg(windows)]
        environment_id: String,
        #[cfg(windows)]
        thread_id: String,
        #[cfg(windows)]
        active_generation: u64,
        #[cfg(windows)]
        observed_available: bool,
        #[cfg(windows)]
        observed_discovery_origin: Option<String>,
        #[cfg(windows)]
        reset_repair_guards: bool,
        prepared: Box<T3PreparedEndpoint>,
        url: String,
    },
    OpenFailed {
        scope: OpenScope,
        host_id: String,
        #[cfg(windows)]
        active_generation: u64,
        message: String,
    },
    CreateCompleted {
        request_id: u64,
        host_id: String,
        result: Result<T3ThreadSummary, String>,
    },
    SettleCompleted {
        result: Result<(), String>,
    },
}

pub(super) struct T3NewThreadInputs {
    folder_focus: gpui::FocusHandle,
    pub(super) folder_input: gpui::Entity<text_input::TextInput>,
    _folder_sub: gpui::Subscription,
    title_focus: gpui::FocusHandle,
    pub(super) title_input: gpui::Entity<text_input::TextInput>,
    _title_sub: gpui::Subscription,
}

pub(super) struct T3UiState {
    tx: Sender<T3AsyncEvent>,
    rx: Receiver<T3AsyncEvent>,
    pub(super) finder: Option<T3FinderState>,
    pub(super) finder_input: Option<(gpui::Entity<text_input::TextInput>, gpui::Subscription)>,
    pub(super) new_thread: Option<T3NewThreadState>,
    pub(super) new_thread_inputs: Option<T3NewThreadInputs>,
    pub(super) action_menu: Option<(T3ThreadActionMenu, gpui::Point<gpui::Pixels>)>,
    polled_hosts: HashMap<String, Instant>,
    force_refresh_on_ready: HashSet<String>,
    next_search_generation: u64,
    latest_open_generation: u64,
    next_create_request_id: u64,
    #[cfg(target_os = "linux")]
    windows: Vec<super::t3_linux::ThreadWindow>,
}

impl Default for T3UiState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            finder: None,
            finder_input: None,
            new_thread: None,
            new_thread_inputs: None,
            action_menu: None,
            polled_hosts: HashMap::new(),
            force_refresh_on_ready: HashSet::new(),
            next_search_generation: 1,
            latest_open_generation: 0,
            next_create_request_id: 1,
            #[cfg(target_os = "linux")]
            windows: Vec::new(),
        }
    }
}

impl T3UiState {
    #[must_use]
    pub(super) fn modal_open(&self) -> bool {
        self.finder.is_some() || self.new_thread.is_some() || self.action_menu.is_some()
    }

    pub(super) fn dismiss_modals(&mut self) {
        self.finder = None;
        self.finder_input = None;
        self.new_thread = None;
        self.new_thread_inputs = None;
        self.action_menu = None;
    }

    pub(super) fn bump_open_generation(&mut self) -> u64 {
        self.latest_open_generation = self.latest_open_generation.wrapping_add(1).max(1);
        self.latest_open_generation
    }

    fn begin_open(&mut self, host: Option<&HostItem>) -> OpenScope {
        if cfg!(target_os = "linux")
            && let Some(host) = host
        {
            return OpenScope::LinuxWindow {
                is_ssh: host.is_ssh(),
                route: host.route_identity().map(str::to_owned),
                connection: host.connection_generation(),
            };
        }
        OpenScope::Selection(self.bump_open_generation())
    }

    fn accepts_open(&self, scope: &OpenScope, host: Option<&HostItem>) -> bool {
        let Some(host) = host else { return false };
        if host.is_ssh() && host.connection() != HostConnectionState::Ready {
            return false;
        }
        match scope {
            OpenScope::Selection(generation) => *generation == self.latest_open_generation,
            OpenScope::LinuxWindow {
                is_ssh,
                route,
                connection,
            } => {
                host.is_ssh() == *is_ssh
                    && host.route_identity() == route.as_deref()
                    && host.connection_generation() == *connection
            }
        }
    }

    fn due_host_refresh(&mut self, host_id: &str, now: Instant) -> Option<bool> {
        if self.force_refresh_on_ready.remove(host_id) {
            self.polled_hosts.insert(host_id.to_owned(), now);
            return Some(true);
        }
        let due = self
            .polled_hosts
            .get(host_id)
            .is_none_or(|last| now.saturating_duration_since(*last) >= T3_PERIODIC_POLL_INTERVAL);
        if due {
            self.polled_hosts.insert(host_id.to_owned(), now);
            Some(false)
        } else {
            None
        }
    }
}

type FinderItemKey = (String, String, String);

fn finder_item_key(item: &T3ThreadFinderItem) -> FinderItemKey {
    (
        item.host_id.clone(),
        item.thread.environment_id.clone(),
        item.thread.thread_id.clone(),
    )
}

#[derive(Clone, Debug, Default)]
pub(super) struct T3FinderState {
    pub(super) query: String,
    pub(super) selected_key: Option<FinderItemKey>,
    pub(super) search_generation: u64,
    pub(super) searching: bool,
    pub(super) pending_search_at: Option<Instant>,
    pub(super) server_hits: Vec<T3ServerSearchHit>,
    pub(super) failed_host_names: Vec<String>,
    pub(super) observed_discovery_generation: u64,
}

impl T3FinderState {
    #[cfg(test)]
    fn push_text(&mut self, text: &str) {
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            if self.query.chars().count() >= 120 {
                break;
            }
            self.query.push(ch);
        }
        self.selected_key = None;
    }

    /// Pins the highlighted thread's identity when results first appear or
    /// after a query change so async server hits overtaking index 0 cannot
    /// change what Enter opens. A chosen thread that disappears stays chosen,
    /// so Enter does nothing until the user picks another.
    fn pin_selection(&mut self, items: &[T3ThreadFinderItem]) {
        if self.selected_key.is_none() {
            self.selected_key = items.first().map(finder_item_key);
        }
    }

    /// Records the workspace's latest successful T3 discovery publication
    /// generation and returns `true` when discovery completed since the last
    /// check while an active query (>= 2 chars) is not already debouncing.
    fn note_discovery_generation(&mut self, current_generation: u64) -> bool {
        let advanced = current_generation != self.observed_discovery_generation;
        self.observed_discovery_generation = current_generation;
        advanced && self.query.trim().len() >= 2 && self.pending_search_at.is_none()
    }

    /// The chosen row, or `None` when the chosen thread is gone.
    fn selected_index(&self, items: &[T3ThreadFinderItem]) -> Option<usize> {
        match &self.selected_key {
            Some(key) => items.iter().position(|item| finder_item_key(item) == *key),
            None => (!items.is_empty()).then_some(0),
        }
    }

    fn move_selection(&mut self, items: &[T3ThreadFinderItem], backwards: bool) {
        let count = items.len();
        if count == 0 {
            return;
        }
        let next = match (self.selected_index(items), backwards) {
            (Some(current), true) => (current + count - 1) % count,
            (Some(current), false) => (current + 1) % count,
            (None, true) => count - 1,
            (None, false) => 0,
        };
        self.selected_key = Some(finder_item_key(&items[next]));
    }

    fn schedule_search(
        &mut self,
        generation: u64,
        now: Instant,
        immediate: bool,
    ) -> Option<String> {
        self.search_generation = generation;
        // Clear previous query's server hits immediately on query changes so
        // pressing Enter during debounce/search never opens a stale result.
        if !immediate {
            self.server_hits.clear();
            self.failed_host_names.clear();
        }
        let trimmed = self.query.trim().to_owned();
        if trimmed.len() < 2 {
            self.searching = false;
            self.pending_search_at = None;
            self.server_hits.clear();
            self.failed_host_names.clear();
            return None;
        }
        self.searching = true;
        if immediate {
            self.pending_search_at = None;
            Some(trimmed)
        } else {
            self.pending_search_at = Some(now + T3_FINDER_SEARCH_DEBOUNCE);
            None
        }
    }

    fn take_due_search(&mut self, now: Instant) -> Option<(u64, String)> {
        let due_at = self.pending_search_at?;
        if now < due_at {
            return None;
        }
        self.pending_search_at = None;
        let trimmed = self.query.trim().to_owned();
        if trimmed.len() < 2 {
            self.searching = false;
            return None;
        }
        Some((self.search_generation, trimmed))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NewThreadField {
    Host,
    Project,
    CustomFolder,
    Title,
}

#[derive(Clone, Debug)]
pub(super) struct T3NewThreadState {
    pub(super) host_id: String,
    /// `None` selects Custom folder; `Some(project_id)` selects an existing T3 project.
    pub(super) project_id: Option<String>,
    pub(super) custom_folder: String,
    pub(super) title: String,
    pub(super) field: NewThreadField,
    pub(super) submitting: bool,
    pub(super) request_id: u64,
    pub(super) error: Option<String>,
}

impl T3NewThreadState {
    pub(super) fn new(host_id: String, default_project_id: Option<String>) -> Self {
        let field = if default_project_id.is_some() {
            NewThreadField::Title
        } else {
            NewThreadField::CustomFolder
        };
        Self {
            host_id,
            project_id: default_project_id,
            custom_folder: String::new(),
            title: String::new(),
            field,
            submitting: false,
            request_id: 0,
            error: None,
        }
    }

    fn uses_custom_folder(&self) -> bool {
        self.project_id.is_none()
    }

    pub(super) fn advance_field(&mut self, reverse: bool) {
        let custom = self.uses_custom_folder();
        self.field = match (self.field, reverse, custom) {
            (NewThreadField::Host, false, _)
            | (NewThreadField::CustomFolder, true, _)
            | (NewThreadField::Title, true, false) => NewThreadField::Project,
            (NewThreadField::Host, true, _)
            | (NewThreadField::Project, false, false)
            | (NewThreadField::CustomFolder, false, _) => NewThreadField::Title,
            (NewThreadField::Project, false, true) | (NewThreadField::Title, true, true) => {
                NewThreadField::CustomFolder
            }
            (NewThreadField::Project, true, _) | (NewThreadField::Title, false, _) => {
                NewThreadField::Host
            }
        };
    }
}

#[derive(Clone, Debug)]
pub(super) struct T3ThreadActionMenu {
    pub(super) host_id: String,
    pub(super) host_key: String,
    pub(super) thread: T3ThreadSummary,
    pub(super) is_watched: bool,
    pub(super) visibility: SidebarT3ThreadVisibility,
    pub(super) selected_index: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum T3RowMenuAction {
    Open,
    Settle,
    Unwatch,
}

impl T3ThreadActionMenu {
    fn actions(&self) -> Vec<(T3RowMenuAction, &'static str)> {
        let mut items = vec![(T3RowMenuAction::Open, "Open Thread")];
        if !self.thread.is_settled && !self.thread.environment_id.trim().is_empty() {
            items.push((T3RowMenuAction::Settle, "Settle Thread"));
        }
        if self.is_watched {
            items.push((
                T3RowMenuAction::Unwatch,
                unwatch_menu_label(self.visibility, &self.thread),
            ));
        }
        items
    }
}

#[must_use]
pub(super) fn t3_row_title_color(thread: &T3ThreadSummary) -> Rgba {
    if thread.is_settled || thread.is_offline {
        theme::TEXT_MUTED
    } else {
        theme::TEXT
    }
}

#[must_use]
pub(super) fn t3_status_badge(thread: &T3ThreadSummary) -> Option<(&'static str, Rgba)> {
    if thread.is_offline {
        Some(("Offline", theme::TEXT_MUTED))
    } else if thread.needs_approval {
        Some(("Needs Input", theme::INPUT))
    } else if thread.is_settled {
        Some(("Settled", theme::TEXT_MUTED))
    } else if thread.is_snoozed {
        Some(("Snoozed", theme::TEXT_MUTED))
    } else if thread.is_running {
        Some(("Working", theme::SUCCESS))
    } else {
        None
    }
}

#[must_use]
pub(super) fn unwatch_menu_label(
    visibility: SidebarT3ThreadVisibility,
    thread: &T3ThreadSummary,
) -> &'static str {
    let remains_listed_as_active =
        visibility == SidebarT3ThreadVisibility::ActiveAndWatched && thread.is_sidebar_active();
    if remains_listed_as_active {
        "Unwatch"
    } else {
        "Remove from Sidebar"
    }
}

fn finder_section_title(section: T3ThreadFinderSection) -> &'static str {
    section.title()
}

fn t3_backend_badge(style: BackendLabel, active: bool) -> gpui::AnyElement {
    sidebar::backend_badge("t3", theme::BACKEND_T3, style, active)
}

fn status_pill(label: &'static str, color: Rgba) -> gpui::Div {
    sidebar::status_pill(label, color)
}

fn watched_entry_for_thread(host_key: &str, thread: &T3ThreadSummary) -> WatchedT3Thread {
    WatchedT3Thread::new(
        host_key,
        &thread.environment_id,
        &thread.thread_id,
        &thread.title,
        thread.project_name.as_deref(),
        thread.branch.as_deref(),
        thread
            .updated_at
            .clone()
            .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_owned()),
    )
}

fn apply_create_completed(
    new_thread: &mut Option<T3NewThreadState>,
    diagnostic: &mut Option<String>,
    request_id: u64,
    host_id: &str,
    active_host_ids: &HashSet<String>,
    result: Result<T3ThreadSummary, String>,
) -> Option<(Option<T3ThreadSummary>, bool)> {
    match result {
        Ok(created) => {
            let still_open = new_thread
                .as_ref()
                .is_some_and(|dialog| dialog.request_id == request_id);
            if still_open {
                *new_thread = None;
                let to_open = active_host_ids.contains(host_id).then_some(created);
                Some((to_open, true))
            } else {
                None
            }
        }
        Err(message) => {
            if let Some(dialog) = new_thread
                && dialog.request_id == request_id
            {
                dialog.submitting = false;
                if message != "Cancelled." {
                    dialog.error = Some(message);
                }
            } else if message != "Cancelled." && new_thread.is_none() {
                *diagnostic = Some(message);
            }
            None
        }
    }
}

impl RootView {
    pub(super) fn trigger_host_t3_refresh(&mut self, host_id: &str) {
        if host_id == "wsl" {
            return;
        }
        let snapshot = self.workspace.snapshot();
        let ready = snapshot
            .t3_hosts()
            .find(|host| host.id() == host_id)
            .is_some_and(|host| !host.is_ssh() || host.connection() == HostConnectionState::Ready);
        if ready {
            self.t3.force_refresh_on_ready.remove(host_id);
            self.t3
                .polled_hosts
                .insert(host_id.to_owned(), Instant::now());
            let workspace = self.workspace.clone();
            let host_id = host_id.to_owned();
            let _ = thread::Builder::new()
                .name("ghosthub-t3-host-refresh".to_owned())
                .spawn(move || {
                    let _ = workspace.refresh_t3_host(&host_id, true);
                });
        } else {
            // Defer forced discovery until the SSH host actually reaches Ready.
            self.t3.polled_hosts.remove(host_id);
            self.t3.force_refresh_on_ready.insert(host_id.to_owned());
        }
    }

    pub(super) fn poll_t3_events(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        let now = Instant::now();
        let snapshot = self.workspace.snapshot();
        #[cfg(windows)]
        {
            self.t3_views.reconcile_hosts(&snapshot, now);
            changed |= self.t3_views.has_pending_changes();
        }

        // Kick off initial and periodic T3 discovery for ready hosts. Any
        // browser-exposed loopback listener leases stay pinned on `Runtime`
        // until application exit so freed ports cannot be hijacked after
        // disconnect or endpoint replacement.
        let mut active_host_ids = HashSet::new();
        for host in snapshot.t3_hosts() {
            let ready = !host.is_ssh() || host.connection() == HostConnectionState::Ready;
            if ready {
                active_host_ids.insert(host.id().to_owned());
                if let Some(force) = self.t3.due_host_refresh(host.id(), now) {
                    let workspace = self.workspace.clone();
                    let host_id = host.id().to_owned();
                    let _ = thread::Builder::new()
                        .name("ghosthub-t3-poll".to_owned())
                        .spawn(move || {
                            let _ = workspace.refresh_t3_host(&host_id, force);
                        });
                }
            }
        }
        #[cfg(target_os = "linux")]
        self.t3
            .windows
            .retain(|window| window.is_active(&active_host_ids));
        self.t3
            .polled_hosts
            .retain(|id, _| active_host_ids.contains(id));

        if let Some(finder) = &self.t3.finder {
            let current_items = self
                .workspace
                .t3_finder_items(&finder.query, &finder.server_hits);
            if let Some(finder) = &mut self.t3.finder {
                finder.pin_selection(&current_items);
            }
        }

        let discovery_gen = self.workspace.t3_discovery_generation();
        let rerun_finder_search = self
            .t3
            .finder
            .as_mut()
            .is_some_and(|finder| finder.note_discovery_generation(discovery_gen));
        if rerun_finder_search {
            self.schedule_t3_finder_search(true);
            changed = true;
        }

        if let Some(finder) = &mut self.t3.finder
            && let Some((generation, query)) = finder.take_due_search(now)
        {
            self.spawn_t3_finder_search(generation, query);
        }

        while let Ok(event) = self.t3.rx.try_recv() {
            changed = true;
            self.handle_t3_async_event(event, &snapshot, &active_host_ids, cx);
        }
        changed
    }

    fn accepts_t3_open_result(
        &self,
        scope: &OpenScope,
        host_id: &str,
        #[cfg(windows)] active_generation: u64,
        snapshot: &WorkspaceSnapshot,
    ) -> bool {
        let host = snapshot.t3_hosts().find(|host| host.id() == host_id);
        let base = self.t3.accepts_open(scope, host);
        #[cfg(windows)]
        {
            base && self.t3_views.is_active_host(host_id)
                && self.t3_views.is_active_generation(active_generation)
        }
        #[cfg(not(windows))]
        {
            base
        }
    }

    fn handle_t3_search_completed(&mut self, generation: u64, result: T3ServerSearchResult) {
        if let Some(finder) = &mut self.t3.finder
            && finder.search_generation == generation
        {
            finder.searching = false;
            finder.server_hits = result.hits;
            finder.failed_host_names = result.failed_host_names;
            let items = self
                .workspace
                .t3_finder_items(&finder.query, &finder.server_hits);
            finder.pin_selection(&items);
        }
    }

    fn handle_t3_create_completed(
        &mut self,
        request_id: u64,
        host_id: &str,
        active_host_ids: &HashSet<String>,
        result: Result<T3ThreadSummary, String>,
        cx: &mut Context<Self>,
    ) {
        if let Some((created, clear_diag)) = apply_create_completed(
            &mut self.t3.new_thread,
            &mut self.diagnostic,
            request_id,
            host_id,
            active_host_ids,
            result,
        ) {
            self.t3.new_thread_inputs = None;
            if clear_diag {
                self.diagnostic = None;
            }
            self.restore_focus = true;
            if let Some(thread) = created {
                self.open_t3_thread_summary(host_id, &thread, cx);
            }
        } else {
            self.sync_modal_input_disabled(cx);
        }
    }

    fn handle_t3_async_event(
        &mut self,
        event: T3AsyncEvent,
        snapshot: &WorkspaceSnapshot,
        active_host_ids: &HashSet<String>,
        cx: &mut Context<Self>,
    ) {
        match event {
            T3AsyncEvent::SearchCompleted { generation, result } => {
                self.handle_t3_search_completed(generation, result);
            }
            T3AsyncEvent::OpenReady {
                scope,
                host_id,
                #[cfg(windows)]
                environment_id,
                #[cfg(windows)]
                thread_id,
                #[cfg(windows)]
                active_generation,
                #[cfg(windows)]
                observed_available,
                #[cfg(windows)]
                observed_discovery_origin,
                #[cfg(windows)]
                reset_repair_guards,
                prepared,
                url,
            } => {
                if self.accepts_t3_open_result(
                    &scope,
                    &host_id,
                    #[cfg(windows)]
                    active_generation,
                    snapshot,
                ) {
                    #[cfg(windows)]
                    {
                        self.diagnostic = None;
                        self.t3_pending_view = Some(embedded_view_load(
                            &host_id,
                            &environment_id,
                            &thread_id,
                            active_generation,
                            *prepared,
                            observed_available,
                            observed_discovery_origin,
                            url,
                            reset_repair_guards,
                        ));
                        if !observed_available {
                            self.trigger_host_t3_refresh(&host_id);
                        }
                    }
                    #[cfg(target_os = "linux")]
                    {
                        self.open_linux_t3_window(host_id, scope, *prepared, url);
                    }
                    #[cfg(not(any(windows, target_os = "linux")))]
                    {
                        self.workspace.retain_t3_browser_lease(*prepared);
                        cx.open_url(&url);
                    }
                }
            }
            T3AsyncEvent::OpenFailed {
                scope,
                host_id,
                #[cfg(windows)]
                active_generation,
                message,
            } => {
                if self.accepts_t3_open_result(
                    &scope,
                    &host_id,
                    #[cfg(windows)]
                    active_generation,
                    snapshot,
                ) && message != "Cancelled."
                {
                    #[cfg(windows)]
                    {
                        self.t3_views.fail_active(&host_id, message.clone(), true);
                    }
                    self.diagnostic = Some(message);
                }
            }
            T3AsyncEvent::CreateCompleted {
                request_id,
                host_id,
                result,
            } => {
                self.handle_t3_create_completed(request_id, &host_id, active_host_ids, result, cx);
            }
            T3AsyncEvent::SettleCompleted { result } => match result {
                Ok(()) => {
                    self.diagnostic = None;
                }
                Err(message) => {
                    if message != "Cancelled." {
                        self.diagnostic = Some(message);
                    }
                }
            },
        }
    }

    pub(super) fn competing_modal_open(&self) -> bool {
        self.rex_close.is_some()
            || self.rex_rename.is_some()
            || self.new_session.is_some()
            || self.project_dialog.is_some()
            || self.kwt_trust_notice.is_some()
            || self.settings_dialog.is_some()
            || self.renaming_session.is_some()
            || !self.ssh_prompts.is_empty()
            || self.saved_tmux_dismiss.is_some()
            || self.quit_confirmation.is_prompting()
            || super::terminal_presentation_id(self.workspace.snapshot().content())
                .and_then(|id| self.workspace.pending_paste_id(id))
                .is_some()
            || self.workspace.session_kill_confirmation().is_some()
            || self.workspace.herdr_lifecycle_confirmation().is_some()
    }

    pub(super) fn toggle_t3_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.t3.finder.is_some() {
            self.t3.finder = None;
            self.t3.finder_input = None;
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        }
        self.open_t3_finder(window, cx);
    }

    pub(super) fn open_t3_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.competing_modal_open() {
            return;
        }
        self.palette = None;
        self.sidebar_menu = None;
        self.directory_menu = None;
        self.session_action_menu = None;
        self.t3.action_menu = None;
        self.t3.new_thread = None;
        self.t3.new_thread_inputs = None;
        let initial_items = self.workspace.t3_finder_items("", &[]);
        let mut finder = T3FinderState {
            observed_discovery_generation: self.workspace.t3_discovery_generation(),
            ..T3FinderState::default()
        };
        finder.pin_selection(&initial_items);
        let focus = self.t3_finder_focus.clone();
        let input = cx.new(|_| {
            text_input::TextInput::with_focus_handle(
                focus,
                String::new(),
                "Search threads by title or message…",
                256,
                false,
                text_input::TextInputStyle::search(),
            )
        });
        let sub = cx.subscribe(&input, |this, _, event, cx| match event {
            text_input::TextInputEvent::Changed(query) => {
                let changed = this.t3.finder.as_mut().is_some_and(|finder| {
                    if finder.query == *query {
                        false
                    } else {
                        finder.query.clone_from(query);
                        finder.selected_key = None;
                        true
                    }
                });
                if changed {
                    this.schedule_t3_finder_search(false);
                    if let Some(finder) = &this.t3.finder {
                        let updated_items = this
                            .workspace
                            .t3_finder_items(&finder.query, &finder.server_hits);
                        if let Some(finder) = &mut this.t3.finder {
                            finder.pin_selection(&updated_items);
                        }
                    }
                    cx.notify();
                }
            }
            text_input::TextInputEvent::Focused => {}
        });
        self.t3.finder = Some(finder);
        self.t3.finder_input = Some((input, sub));
        self.workspace.refresh_all_t3_hosts_async(true);
        window.focus(&self.t3_finder_focus, cx);
        cx.notify();
    }

    fn schedule_t3_finder_search(&mut self, immediate: bool) {
        self.t3.next_search_generation = self.t3.next_search_generation.wrapping_add(1).max(1);
        let generation = self.t3.next_search_generation;
        let query = self
            .t3
            .finder
            .as_mut()
            .and_then(|finder| finder.schedule_search(generation, Instant::now(), immediate));
        if let Some(query) = query {
            self.spawn_t3_finder_search(generation, query);
        }
    }

    fn spawn_t3_finder_search(&self, generation: u64, query: String) {
        let workspace = self.workspace.clone();
        let tx = self.t3.tx.clone();
        let _ = thread::Builder::new()
            .name("ghosthub-t3-search".to_owned())
            .spawn(move || {
                let result = workspace.search_t3_threads(&query, 20);
                let _ = tx.send(T3AsyncEvent::SearchCompleted { generation, result });
            });
    }

    pub(super) fn open_new_t3_thread_dialog(
        &mut self,
        preferred_host_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.competing_modal_open() {
            return;
        }
        let snapshot = self.workspace.snapshot();
        let target_host = preferred_host_id
            .and_then(|id| snapshot.t3_hosts().find(|h| h.id() == id))
            .filter(|h| h.t3_available())
            .or_else(|| snapshot.t3_hosts().find(|h| h.t3_available()));
        let Some(host) = target_host else {
            self.diagnostic = Some("No connected host is running T3 Code.".to_owned());
            cx.notify();
            return;
        };
        let default_project_id = host.t3_projects().first().map(|p| p.id.clone());
        self.palette = None;
        self.sidebar_menu = None;
        self.session_action_menu = None;
        self.t3.action_menu = None;
        self.t3.finder = None;
        self.t3.finder_input = None;
        let folder_focus = cx.focus_handle();
        let folder_style = text_input::TextInputStyle {
            font_family: Some(UI_MONOSPACE_FONT.into()),
            ..text_input::TextInputStyle::field()
        };
        let folder_input = cx.new(|_| {
            text_input::TextInput::with_focus_handle(
                folder_focus.clone(),
                String::new(),
                "/path/to/workspace",
                1024,
                false,
                folder_style,
            )
        });
        let folder_sub = cx.subscribe(&folder_input, |this, _, event, cx| match event {
            text_input::TextInputEvent::Changed(value) => {
                if let Some(dialog) = &mut this.t3.new_thread
                    && !dialog.submitting
                {
                    dialog.custom_folder.clone_from(value);
                    dialog.error = None;
                    cx.notify();
                }
            }
            text_input::TextInputEvent::Focused => {
                if let Some(dialog) = &mut this.t3.new_thread
                    && dialog.field != NewThreadField::CustomFolder
                {
                    dialog.field = NewThreadField::CustomFolder;
                    cx.notify();
                }
            }
        });
        let title_focus = cx.focus_handle();
        let title_input = cx.new(|_| {
            text_input::TextInput::with_focus_handle(
                title_focus.clone(),
                String::new(),
                "Optional title",
                256,
                false,
                text_input::TextInputStyle::field(),
            )
        });
        let title_sub = cx.subscribe(&title_input, |this, _, event, cx| match event {
            text_input::TextInputEvent::Changed(value) => {
                if let Some(dialog) = &mut this.t3.new_thread
                    && !dialog.submitting
                {
                    dialog.title.clone_from(value);
                    dialog.error = None;
                    cx.notify();
                }
            }
            text_input::TextInputEvent::Focused => {
                if let Some(dialog) = &mut this.t3.new_thread
                    && dialog.field != NewThreadField::Title
                {
                    dialog.field = NewThreadField::Title;
                    cx.notify();
                }
            }
        });
        self.t3.new_thread = Some(T3NewThreadState::new(
            host.id().to_owned(),
            default_project_id,
        ));
        self.t3.new_thread_inputs = Some(T3NewThreadInputs {
            folder_focus,
            folder_input,
            _folder_sub: folder_sub,
            title_focus,
            title_input,
            _title_sub: title_sub,
        });
        self.focus_new_t3_thread_field(window, cx);
        cx.notify();
    }

    pub(super) fn new_thread_focus_handle(&self) -> gpui::FocusHandle {
        match (
            self.t3.new_thread.as_ref().map(|dialog| dialog.field),
            &self.t3.new_thread_inputs,
        ) {
            (Some(NewThreadField::CustomFolder), Some(inputs)) => inputs.folder_focus.clone(),
            (Some(NewThreadField::Title), Some(inputs)) => inputs.title_focus.clone(),
            _ => self.t3_new_thread_focus.clone(),
        }
    }

    pub(super) fn focus_new_t3_thread_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.t3.new_thread.is_none() {
            return;
        }
        let target = self.new_thread_focus_handle();
        window.focus(&target, cx);
    }

    pub(super) fn open_t3_thread_summary(
        &mut self,
        host_id: &str,
        thread: &T3ThreadSummary,
        cx: &mut Context<Self>,
    ) {
        let host_key = t3_host_key(host_id);
        let watch_entry = Some(watched_entry_for_thread(&host_key, thread));
        self.launch_t3_thread(
            host_id,
            &thread.environment_id,
            &thread.thread_id,
            watch_entry,
            cx,
        );
    }

    pub(super) fn open_t3_thread_by_ids(
        &mut self,
        host_id: &str,
        environment_id: &str,
        thread_id: &str,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.workspace.snapshot();
        let host = snapshot.t3_hosts().find(|h| h.id() == host_id);
        let host_key = t3_host_key(host_id);
        let watch_entry = host
            .and_then(|h| {
                h.t3_threads()
                    .iter()
                    .find(|t| t.environment_id == environment_id && t.thread_id == thread_id)
            })
            .map(|summary| watched_entry_for_thread(&host_key, summary));
        self.launch_t3_thread(host_id, environment_id, thread_id, watch_entry, cx);
    }

    #[cfg(target_os = "linux")]
    fn open_linux_t3_window(
        &mut self,
        host_id: String,
        scope: OpenScope,
        prepared: T3PreparedEndpoint,
        url: String,
    ) {
        let tx = self.t3.tx.clone();
        let id = host_id.clone();
        let workspace = self.workspace.clone();
        match super::t3_linux::ThreadWindow::open(
            host_id,
            prepared,
            url,
            workspace,
            move |message| {
                let _ = tx.send(T3AsyncEvent::OpenFailed {
                    scope,
                    host_id: id,
                    message,
                });
            },
        ) {
            Ok(window) => self.t3.windows.push(window),
            Err(error) => self.diagnostic = Some(format!("Could not open the T3 window: {error}")),
        }
    }

    fn launch_t3_thread(
        &mut self,
        host_id: &str,
        environment_id: &str,
        thread_id: &str,
        watch_entry: Option<WatchedT3Thread>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        {
            // Explicit T3 thread selection supersedes any pending startup,
            // saved-session, or worktree auto-open without cancelling the
            // underlying background restoration.
            self.session_restore = None;
            self.pending_worktree_navigation = None;
            self.workspace.invalidate_saved_restore_intent();

            let host_key = t3_host_key(host_id);
            if self
                .t3_views
                .try_spa_navigate(host_id, &host_key, environment_id, thread_id)
            {
                self.t3_pending_view = None;
                self.t3.bump_open_generation();
                if let Some(entry) = watch_entry {
                    let workspace = self.workspace.clone();
                    let _ = thread::Builder::new()
                        .name("ghosthub-t3-watch".to_owned())
                        .spawn(move || {
                            let _ = workspace.watch_t3_thread(entry);
                        });
                }
                self.diagnostic = None;
                cx.notify();
                return;
            }
        }
        // A new Linux window has no retained view to repair a cached session.
        // Recheck the local proxy or SSH tunnel and validate the cookie first.
        let verify_session = cfg!(target_os = "linux");
        self.spawn_t3_open(
            host_id,
            environment_id,
            thread_id,
            watch_entry,
            verify_session,
            false,
            true,
            cx,
        );
    }

    #[cfg(windows)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reload_t3_thread_view(
        &mut self,
        host_id: &str,
        environment_id: &str,
        thread_id: &str,
        force_repair: bool,
        force_reauth: bool,
        reset_repair_guards: bool,
        cx: &mut Context<Self>,
    ) {
        self.spawn_t3_open(
            host_id,
            environment_id,
            thread_id,
            None,
            force_repair,
            force_reauth,
            reset_repair_guards,
            cx,
        );
    }

    #[cfg(windows)]
    pub(super) fn handle_in_page_t3_navigation(
        &self,
        host_id: &str,
        environment_id: &str,
        thread_id: &str,
    ) {
        let snapshot = self.workspace.snapshot();
        let host_key = t3_host_key(host_id);
        let entry = snapshot
            .t3_hosts()
            .find(|h| h.id() == host_id)
            .and_then(|host| {
                host.t3_threads()
                    .iter()
                    .find(|t| t.environment_id == environment_id && t.thread_id == thread_id)
            })
            .map_or_else(
                || {
                    WatchedT3Thread::new(
                        &host_key,
                        environment_id,
                        thread_id,
                        thread_id,
                        None,
                        None,
                        "1970-01-01T00:00:00Z",
                    )
                },
                |summary| watched_entry_for_thread(&host_key, summary),
            );
        let workspace = self.workspace.clone();
        let _ = thread::Builder::new()
            .name("ghosthub-t3-watch".to_owned())
            .spawn(move || {
                let _ = workspace.watch_t3_thread(entry);
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_t3_open(
        &mut self,
        host_id: &str,
        environment_id: &str,
        thread_id: &str,
        watch_entry: Option<WatchedT3Thread>,
        force_repair: bool,
        force_reauth: bool,
        reset_repair_guards: bool,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.workspace.snapshot();
        let host = snapshot.t3_hosts().find(|h| h.id() == host_id);
        let scope = self.t3.begin_open(host);
        // Clear the previous notice on user intent. Completing a different
        // window must not erase an error received while this one was opening.
        #[cfg(target_os = "linux")]
        {
            self.diagnostic = None;
        }
        #[cfg(windows)]
        let (active_generation, observed_available, observed_discovery_origin) = {
            self.t3_pending_view = None;
            let available = host.is_some_and(HostItem::t3_available);
            let observed = host.and_then(HostItem::t3_server_origin).map(str::to_owned);
            let host_key = t3_host_key(host_id);
            let active_gen = self.t3_views.begin_loading(
                host_id,
                &host_key,
                environment_id,
                thread_id,
                available,
                observed.clone(),
                reset_repair_guards,
            );
            (active_gen, available, observed)
        };
        #[cfg(not(windows))]
        let _ = reset_repair_guards;
        let workspace = self.workspace.clone();
        let tx = self.t3.tx.clone();
        let host_id = host_id.to_owned();
        let environment_id = environment_id.to_owned();
        let thread_id = thread_id.to_owned();
        let _ = thread::Builder::new()
            .name("ghosthub-t3-open".to_owned())
            .spawn(move || {
                if let Some(entry) = watch_entry {
                    let _ = workspace.watch_t3_thread(entry);
                }
                match workspace.prepare_t3_endpoint(&host_id, force_repair, force_reauth) {
                    Ok(prepared) => {
                        let env = if environment_id.trim().is_empty() {
                            prepared.environment_id.clone()
                        } else {
                            environment_id.clone()
                        };
                        if let Some(url) =
                            Workspace::t3_thread_url(prepared.origin.as_str(), &env, &thread_id)
                        {
                            let _ = tx.send(T3AsyncEvent::OpenReady {
                                scope,
                                host_id,
                                #[cfg(windows)]
                                environment_id: env,
                                #[cfg(windows)]
                                thread_id,
                                #[cfg(windows)]
                                active_generation,
                                #[cfg(windows)]
                                observed_available,
                                #[cfg(windows)]
                                observed_discovery_origin,
                                #[cfg(windows)]
                                reset_repair_guards,
                                prepared: Box::new(prepared),
                                url,
                            });
                        } else {
                            let _ = tx.send(T3AsyncEvent::OpenFailed {
                                scope,
                                host_id,
                                #[cfg(windows)]
                                active_generation,
                                message: "Could not build T3 Code thread URL.".to_owned(),
                            });
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(T3AsyncEvent::OpenFailed {
                            scope,
                            host_id,
                            #[cfg(windows)]
                            active_generation,
                            message: error.to_string(),
                        });
                    }
                }
            });
        cx.notify();
    }

    pub(super) fn unwatch_t3_thread_async(
        &self,
        host_key: &str,
        environment_id: &str,
        thread_id: &str,
    ) {
        let workspace = self.workspace.clone();
        let host_key = host_key.to_owned();
        let environment_id = environment_id.to_owned();
        let thread_id = thread_id.to_owned();
        let _ = thread::Builder::new()
            .name("ghosthub-t3-unwatch".to_owned())
            .spawn(move || {
                let _ = workspace.unwatch_t3_thread(&host_key, &environment_id, &thread_id);
            });
    }

    pub(super) fn settle_t3_thread_async(
        &mut self,
        host_id: &str,
        environment_id: &str,
        thread_id: &str,
        cx: &mut Context<Self>,
    ) {
        let workspace = self.workspace.clone();
        let tx = self.t3.tx.clone();
        let host_id = host_id.to_owned();
        let environment_id = environment_id.to_owned();
        let thread_id = thread_id.to_owned();
        let _ = thread::Builder::new()
            .name("ghosthub-t3-settle".to_owned())
            .spawn(move || {
                let result = workspace
                    .settle_t3_thread(&host_id, &environment_id, &thread_id)
                    .map_err(|error| error.to_string());
                let _ = tx.send(T3AsyncEvent::SettleCompleted { result });
            });
        cx.notify();
    }

    fn submit_new_t3_thread(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.workspace.snapshot();
        let Some(dialog) = &mut self.t3.new_thread else {
            return;
        };
        if dialog.submitting {
            return;
        }
        let Some(host) = snapshot
            .t3_hosts()
            .find(|h| h.id() == dialog.host_id && h.t3_available())
        else {
            dialog.error = Some("Selected host is no longer running T3 Code.".to_owned());
            cx.notify();
            return;
        };
        if let Some(pid) = dialog.project_id.as_deref()
            && !host.t3_projects().iter().any(|p| p.id == pid)
        {
            dialog.error = Some(
                "Selected project is no longer available. Choose another project or Custom folder."
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let host_id = dialog.host_id.clone();
        let project_id = dialog.project_id.clone();
        let custom_folder = dialog.custom_folder.trim().to_owned();
        if project_id.is_none() && custom_folder.is_empty() {
            dialog.error = Some("Enter a folder path or choose an existing project.".to_owned());
            cx.notify();
            return;
        }
        let title = {
            let trimmed = dialog.title.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        self.t3.next_create_request_id = self.t3.next_create_request_id.wrapping_add(1).max(1);
        let request_id = self.t3.next_create_request_id;
        dialog.submitting = true;
        dialog.request_id = request_id;
        dialog.error = None;
        self.sync_modal_input_disabled(cx);

        let workspace = self.workspace.clone();
        let tx = self.t3.tx.clone();
        let _ = thread::Builder::new()
            .name("ghosthub-t3-create".to_owned())
            .spawn(move || {
                let result = workspace
                    .create_t3_thread(
                        &host_id,
                        project_id.as_deref(),
                        project_id.is_none().then_some(custom_folder.as_str()),
                        title.as_deref(),
                    )
                    .map_err(|error| error.to_string());
                let _ = tx.send(T3AsyncEvent::CreateCompleted {
                    request_id,
                    host_id,
                    result,
                });
            });
        cx.notify();
    }

    /// Compact `T3` button in the sidebar header with unwatched attention badge.
    pub(super) fn sidebar_t3_button(
        &self,
        snapshot: &WorkspaceSnapshot,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let any_available = snapshot.t3_hosts().any(HostItem::t3_available);
        let has_watched = !snapshot.t3_watched_threads().is_empty();
        if !any_available && !has_watched {
            return None;
        }
        let attention = snapshot.unwatched_t3_attention_count();
        let open = self.t3.finder.is_some();
        let mut button = div()
            .id("sidebar-t3-finder")
            .h(px(24.0))
            .px(px(7.0))
            .mr_1()
            .rounded_md()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.0))
            .cursor_pointer()
            .text_size(px(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if open {
                theme::ON_FILL
            } else {
                theme::BACKEND_T3
            })
            .bg(if open {
                theme::ACCENT_FILL
            } else {
                theme::SELECTED
            })
            .hover(|style| {
                style.bg(if open {
                    theme::ACCENT_FILL_HOVER
                } else {
                    theme::SELECTED_HOVER
                })
            })
            .child("T3")
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_t3_finder(window, cx);
            }));
        if attention > 0 {
            button = button.child(
                div()
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded_full()
                    .bg(theme::INPUT)
                    .text_size(px(9.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::CHROME)
                    .child(attention.to_string()),
            );
        }
        Some(button.into_any_element())
    }

    /// Renders watched and/or active T3 Code thread rows under a host section.
    #[allow(clippy::too_many_lines)] // Row click, status pill, backend chip, and action menu share one row.
    pub(super) fn host_t3_thread_rows(
        &self,
        host: &HostItem,
        snapshot: &WorkspaceSnapshot,
        sidebar_prefs: &SidebarPreferences,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let visibility = self.workspace.t3_code_preferences().sidebar_visibility;
        let watched = snapshot.t3_watched_threads();
        let threads = host.sidebar_t3_threads(watched, visibility);
        let host_id = host.id().to_owned();
        let host_key = t3_host_key(host.id());
        let height = sidebar::row_height(sidebar_prefs);
        #[cfg(windows)]
        let active_selection = self.t3_views.active_thread_selection();
        #[cfg(not(windows))]
        let active_selection: Option<(String, String, String)> = None;

        threads
            .into_iter()
            .map(|thread| {
                let is_active = active_selection.as_ref().is_some_and(|(h, env, thr)| {
                    h == &host_id && env == &thread.environment_id && thr == &thread.thread_id
                });
                let is_watched = watched.iter().any(|entry| {
                    entry.host_key == host_key
                        && entry.environment_id == thread.environment_id
                        && entry.thread_id == thread.thread_id
                });
                let row_id = format!(
                    "t3-row-{}-{}-{}",
                    host.id(),
                    thread.environment_id,
                    thread.thread_id
                );
                let group = format!("t3-group-{row_id}");
                let open_host_id = host_id.clone();
                let open_thread = thread.clone();
                let menu_host_id = host_id.clone();
                let menu_host_key = host_key.clone();
                let menu_thread = thread.clone();
                let right_click_host_id = host_id.clone();
                let right_click_host_key = host_key.clone();
                let right_click_thread = thread.clone();

                let mut body = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .child(if sidebar_prefs.backend_label == BackendLabel::Dot {
                        div()
                            .w(px(15.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(t3_backend_badge(BackendLabel::Dot, is_active))
                            .into_any_element()
                    } else {
                        icon(
                            Icon::MessagesSquare,
                            15.0,
                            if is_active {
                                theme::TEXT
                            } else {
                                theme::TEXT_MUTED
                            },
                        )
                        .into_any_element()
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(theme::TEXT_BODY))
                            .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
                            .font_weight(if is_active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_active {
                                theme::TEXT
                            } else {
                                t3_row_title_color(&thread)
                            })
                            .child(thread.title.clone()),
                    );

                if let Some((label, color)) = t3_status_badge(&thread) {
                    body = body.child(status_pill(label, color));
                }
                if sidebar_prefs.backend_label != BackendLabel::Dot {
                    body = body.child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_end()
                            .group_hover(gpui::SharedString::from(group.clone()), |style| {
                                style.opacity(0.0)
                            })
                            .child(t3_backend_badge(sidebar_prefs.backend_label, is_active)),
                    );
                }

                let mut hint = format!("T3 · {}", thread.title);
                if let Some(project) = &thread.project_name {
                    hint.push_str(" · ");
                    hint.push_str(project);
                }
                if let Some(branch) = &thread.branch {
                    hint.push_str(" (");
                    hint.push_str(branch);
                    hint.push(')');
                }

                div()
                    .id(gpui::SharedString::from(row_id.clone()))
                    .group(gpui::SharedString::from(group.clone()))
                    .relative()
                    .h(px(height))
                    .px(px(theme::SPACE_2))
                    .mx(px(6.0))
                    .rounded(px(theme::RADIUS_SM))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(is_active, |style| {
                        style
                            .bg(theme::SELECTED)
                            .hover(|style| style.bg(theme::SELECTED_HOVER))
                    })
                    .when(!is_active, |style| {
                        style.hover(|style| style.bg(theme::HOVER))
                    })
                    .tooltip(move |_, cx| sidebar::tooltip(hint.clone(), cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.t3.action_menu = None;
                        this.open_t3_thread_summary(&open_host_id, &open_thread, cx);
                    }))
                    .on_mouse_down(
                        GpuiMouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            this.open_t3_thread_action_menu(
                                T3ThreadActionMenu {
                                    host_id: right_click_host_id.clone(),
                                    host_key: right_click_host_key.clone(),
                                    thread: right_click_thread.clone(),
                                    is_watched,
                                    visibility,
                                    selected_index: 0,
                                },
                                event.position,
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .child(body)
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!("t3-menu-{row_id}")))
                            .absolute()
                            .right(px(4.0))
                            .size(px(22.0))
                            .rounded(px(theme::RADIUS_SM))
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(0.0)
                            .group_hover(gpui::SharedString::from(group), |style| {
                                style.opacity(1.0)
                            })
                            .hover(|style| style.bg(theme::HOVER))
                            .child(icon(Icon::Ellipsis, theme::ICON_SM, theme::TEXT_MUTED))
                            .on_click(cx.listener(
                                move |this, event: &gpui::ClickEvent, window, cx| {
                                    this.open_t3_thread_action_menu(
                                        T3ThreadActionMenu {
                                            host_id: menu_host_id.clone(),
                                            host_key: menu_host_key.clone(),
                                            thread: menu_thread.clone(),
                                            is_watched,
                                            visibility,
                                            selected_index: 0,
                                        },
                                        event.position(),
                                        window,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                },
                            )),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn open_t3_thread_action_menu(
        &mut self,
        menu: T3ThreadActionMenu,
        point: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if menu.actions().is_empty() {
            return;
        }
        self.sidebar_menu = None;
        self.session_action_menu = None;
        self.t3.action_menu = Some((menu, point));
        window.focus(&self.t3_menu_focus, cx);
        cx.notify();
    }

    fn execute_t3_row_menu_action(
        &mut self,
        action: T3RowMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((menu, _)) = self.t3.action_menu.take() else {
            return;
        };
        match action {
            T3RowMenuAction::Open => {
                self.open_t3_thread_summary(&menu.host_id, &menu.thread, cx);
            }
            T3RowMenuAction::Settle => {
                self.settle_t3_thread_async(
                    &menu.host_id,
                    &menu.thread.environment_id,
                    &menu.thread.thread_id,
                    cx,
                );
            }
            T3RowMenuAction::Unwatch => {
                self.unwatch_t3_thread_async(
                    &menu.host_key,
                    &menu.thread.environment_id,
                    &menu.thread.thread_id,
                );
            }
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn t3_thread_action_menu_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (menu, point) = self.t3.action_menu.as_ref()?;
        let actions = menu.actions();
        let count = actions.len();
        let (left, top) = popup_position(
            point.x.into(),
            point.y.into(),
            window.bounds().size.width.into(),
            window.bounds().size.height.into(),
            200.0,
            8.0 + 30.0 * f32::from(u16::try_from(count).unwrap_or(3)),
        );
        let mut container = components::menu_surface("t3-thread-action-menu", left, top, 200.0)
            .track_focus(&self.t3_menu_focus)
            .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.t3.action_menu = None;
                        window.focus(&this.focus, cx);
                    }
                    "up" => {
                        if let Some((menu, _)) = &mut this.t3.action_menu {
                            menu.selected_index = (menu.selected_index + count - 1) % count;
                        }
                    }
                    "down" | "tab" => {
                        if let Some((menu, _)) = &mut this.t3.action_menu {
                            menu.selected_index = (menu.selected_index + 1) % count;
                        }
                    }
                    "enter" | "space" => {
                        if let Some((menu, _)) = &this.t3.action_menu
                            && let Some((action, _)) =
                                menu.actions().get(menu.selected_index).copied()
                        {
                            this.execute_t3_row_menu_action(action, window, cx);
                        }
                    }
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_up(cx.listener(Self::forward_terminal_key_up));

        for (index, (action, label)) in actions.into_iter().enumerate() {
            container = container.child(
                components::menu_row(
                    ("t3-row-action", index),
                    None,
                    label,
                    index == menu.selected_index,
                    false,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.execute_t3_row_menu_action(action, window, cx);
                })),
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
                        this.t3.action_menu = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }),
                )
                .child(container)
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_lines)] // Compact Finder modal keeps search bar, grouped results, and keyboard actions together.
    pub(super) fn t3_finder_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let finder = self.t3.finder.as_ref()?;
        let snapshot = self.workspace.snapshot();
        let items = self
            .workspace
            .t3_finder_items(&finder.query, &finder.server_hits);
        let selected = finder.selected_index(&items);
        let any_t3_available = snapshot.t3_hosts().any(HostItem::t3_available);
        let preferred_host_id = snapshot.selected_host().map(str::to_owned);

        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 32.0).clamp(320.0, 600.0);
        let top = (f32::from(viewport.height) * 0.12).clamp(24.0, 88.0);
        let list_height = (f32::from(viewport.height) - top - 160.0).clamp(80.0, 380.0);

        let mut list = div()
            .id("t3-finder-results")
            .flex_1()
            .min_h_0()
            .max_h(px(list_height))
            .overflow_y_scroll()
            .py(px(6.0))
            .flex()
            .flex_col();

        if items.is_empty() {
            let empty_text = if finder.searching {
                "Searching…"
            } else if !finder.query.trim().is_empty() {
                "No matching threads"
            } else if any_t3_available {
                "No threads yet"
            } else {
                "No T3 Code servers found"
            };
            list = list.child(
                div()
                    .px(px(theme::SPACE_4))
                    .py(px(theme::SPACE_4))
                    .text_sm()
                    .text_color(theme::TEXT_SECONDARY)
                    .child(empty_text),
            );
        } else {
            let mut last_section: Option<T3ThreadFinderSection> = None;
            for (index, item) in items.iter().enumerate() {
                if last_section != Some(item.section) {
                    last_section = Some(item.section);
                    list = list.child(
                        div()
                            .h(px(28.0))
                            .px(px(theme::SPACE_4))
                            .flex()
                            .items_center()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::TEXT_MUTED)
                            .child(finder_section_title(item.section)),
                    );
                }
                let is_selected = Some(index) == selected;
                let item_clone = item.clone();
                let mut header = div().flex().items_center().gap_2().child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(theme::TEXT_BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::TEXT)
                        .child(item.thread.title.clone()),
                );
                if let Some((badge, color)) = t3_status_badge(&item.thread) {
                    header = header.child(status_pill(badge, color));
                }
                header = header.child(
                    div()
                        .flex_none()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(theme::CONTROL)
                        .text_size(px(10.5))
                        .text_color(theme::TEXT_SECONDARY)
                        .child(item.host_name.clone()),
                );

                let mut subtitle_parts = Vec::new();
                if let Some(project) = &item.thread.project_name {
                    subtitle_parts.push(project.clone());
                }
                if let Some(branch) = &item.thread.branch {
                    subtitle_parts.push(branch.clone());
                }
                let subtitle = subtitle_parts.join(" · ");

                let row_id = format!(
                    "t3-finder-item-{}-{}-{}",
                    item.host_id, item.thread.environment_id, item.thread.thread_id
                );
                let mut row = div()
                    .id(gpui::SharedString::from(row_id))
                    .mx(px(6.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(theme::RADIUS_SM))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .cursor_pointer()
                    .bg(if is_selected {
                        theme::SELECTED
                    } else {
                        theme::RAISED
                    })
                    .hover(move |el| {
                        el.bg(if is_selected {
                            theme::SELECTED_HOVER
                        } else {
                            theme::HOVER
                        })
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_finder_item(&item_clone, window, cx);
                    }))
                    .child(header);
                if !subtitle.is_empty() {
                    row = row.child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(if is_selected {
                                theme::TEXT_SECONDARY
                            } else {
                                theme::TEXT_MUTED
                            })
                            .child(subtitle),
                    );
                }
                if let Some(snippet) = &item.match_snippet {
                    row = row.child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme::ACCENT)
                            .child(snippet.clone()),
                    );
                }
                list = list.child(row);
            }
        }

        let mut panel = components::popover(width)
            .id("t3-thread-finder")
            .occlude()
            .track_focus(&self.t3_finder_focus)
            .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.sync_keyboard_bindings();
                if !event.is_held
                    && this.application_shortcut(&event.keystroke)
                        == Some(ShortcutAction::T3ThreadFinder)
                {
                    this.toggle_t3_finder(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.handle_t3_finder_key(event, window, cx);
            }))
            .on_key_up(cx.listener(Self::forward_terminal_key_up))
            .child(
                div()
                    .h(px(50.0))
                    .px(px(theme::SPACE_4))
                    .border_b_1()
                    .border_color(theme::LINE)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(icon(Icon::Search, theme::ICON_MD, theme::TEXT_MUTED))
                    .children(
                        self.t3
                            .finder_input
                            .as_ref()
                            .map(|(input, _)| input.clone()),
                    )
                    .child(
                        components::button(
                            "t3-finder-refresh",
                            "Refresh",
                            components::ButtonKind::Secondary,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace.refresh_all_t3_hosts_async(true);
                            this.schedule_t3_finder_search(true);
                            cx.notify();
                        })),
                    )
                    .when(any_t3_available, |el| {
                        el.child(
                            components::button(
                                "t3-finder-new",
                                "+ New",
                                components::ButtonKind::Primary,
                                true,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_new_t3_thread_dialog(
                                        preferred_host_id.as_deref(),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            )
            .child(list);

        if !finder.failed_host_names.is_empty() {
            panel = panel.child(
                div()
                    .px(px(theme::SPACE_4))
                    .py_1()
                    .border_t_1()
                    .border_color(theme::LINE)
                    .text_xs()
                    .text_color(theme::WARNING)
                    .child(format!(
                        "Search unavailable on: {}",
                        finder.failed_host_names.join(", ")
                    )),
            );
        }

        panel = panel.child(
            div()
                .h(px(38.0))
                .px(px(theme::SPACE_4))
                .border_t_1()
                .border_color(theme::LINE)
                .flex()
                .items_center()
                .justify_end()
                .gap(px(14.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(theme::TEXT_LABEL))
                        .text_color(theme::TEXT_MUTED)
                        .child("Open")
                        .child(components::keycap_icon(Icon::CornerDownLeft)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(theme::TEXT_LABEL))
                        .text_color(theme::TEXT_MUTED)
                        .child("Close")
                        .child(components::keycap("Esc")),
                ),
        );

        Some(
            components::scrim(Some(top))
                .on_mouse_down(
                    GpuiMouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.t3.finder = None;
                        this.t3.finder_input = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }),
                )
                .child(panel)
                .into_any_element(),
        )
    }

    fn open_finder_item(
        &mut self,
        item: &T3ThreadFinderItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.t3.finder = None;
        self.t3.finder_input = None;
        window.focus(&self.focus, cx);
        self.open_t3_thread_summary(&item.host_id, &item.thread, cx);
    }

    fn handle_t3_finder_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.to_ascii_lowercase();
        let items = self.t3.finder.as_ref().map_or_else(Vec::new, |finder| {
            self.workspace
                .t3_finder_items(&finder.query, &finder.server_hits)
        });
        let count = items.len();

        match key.as_str() {
            "escape" => {
                self.t3.finder = None;
                self.t3.finder_input = None;
                window.focus(&self.focus, cx);
                cx.stop_propagation();
                cx.notify();
            }
            "up" if count > 0 => {
                if let Some(finder) = &mut self.t3.finder {
                    finder.move_selection(&items, true);
                }
                cx.stop_propagation();
                cx.notify();
            }
            "down" if count > 0 => {
                if let Some(finder) = &mut self.t3.finder {
                    finder.move_selection(&items, false);
                }
                cx.stop_propagation();
                cx.notify();
            }
            "enter" if !event.is_held => {
                if let Some(finder) = &self.t3.finder
                    && let Some(index) = finder.selected_index(&items)
                    && let Some(item) = items.get(index)
                {
                    let chosen = item.clone();
                    self.open_finder_item(&chosen, window, cx);
                }
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_lines)] // Dialog fields and actions stay in visual order.
    pub(super) fn t3_new_thread_overlay(
        &self,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let dialog = self.t3.new_thread.as_ref()?;
        let snapshot = self.workspace.snapshot();
        let available_hosts: Vec<&HostItem> =
            snapshot.t3_hosts().filter(|h| h.t3_available()).collect();
        let current_host = available_hosts
            .iter()
            .copied()
            .find(|h| h.id() == dialog.host_id);
        let host_available = current_host.is_some();
        let host_label = current_host.map_or("Unavailable", HostItem::name);
        let projects = current_host.map_or(&[][..], HostItem::t3_projects);
        let project_label = match dialog.project_id.as_deref() {
            None => "Custom folder…".to_owned(),
            Some(pid) => projects.iter().find(|p| p.id == pid).map_or_else(
                || "Unavailable project".to_owned(),
                |p| format!("{} ({})", p.title, p.workspace_root),
            ),
        };
        let can_cycle_host =
            available_hosts.len() > 1 || (!host_available && !available_hosts.is_empty());

        let border_for = |field: NewThreadField| {
            if dialog.field == field {
                theme::ACCENT
            } else {
                theme::OUTLINE
            }
        };

        let mut fields = div()
            .p(px(theme::SPACE_4))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_SECONDARY)
                            .child("Host"),
                    )
                    .child(
                        div()
                            .id("t3-new-host")
                            .px_3()
                            .h(px(36.0))
                            .rounded(px(theme::RADIUS_MD))
                            .border_1()
                            .border_color(border_for(NewThreadField::Host))
                            .bg(theme::FIELD)
                            .text_sm()
                            .text_color(if host_available {
                                theme::TEXT
                            } else {
                                theme::TEXT_MUTED
                            })
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .child(div().flex_1().child(host_label.to_owned()))
                            .when(can_cycle_host, |el| {
                                el.child(icon(Icon::ChevronsUpDown, 14.0, theme::TEXT_MUTED))
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cycle_new_t3_thread_host(false);
                                if let Some(d) = &mut this.t3.new_thread {
                                    d.field = NewThreadField::Host;
                                }
                                this.focus_new_t3_thread_field(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_SECONDARY)
                            .child("Project"),
                    )
                    .child(
                        div()
                            .id("t3-new-project")
                            .px_3()
                            .h(px(36.0))
                            .rounded(px(theme::RADIUS_MD))
                            .border_1()
                            .border_color(border_for(NewThreadField::Project))
                            .bg(theme::FIELD)
                            .text_sm()
                            .text_color(theme::TEXT)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .child(div().flex_1().truncate().child(project_label))
                            .child(icon(Icon::ChevronsUpDown, 14.0, theme::TEXT_MUTED))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cycle_new_t3_thread_project(false);
                                if let Some(d) = &mut this.t3.new_thread {
                                    d.field = NewThreadField::Project;
                                }
                                this.focus_new_t3_thread_field(window, cx);
                                cx.notify();
                            })),
                    ),
            );

        if dialog.uses_custom_folder() {
            fields = fields.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_SECONDARY)
                            .child("Folder path"),
                    )
                    .child(
                        div()
                            .id("t3-new-folder")
                            .px_3()
                            .h(px(36.0))
                            .rounded(px(theme::RADIUS_MD))
                            .border_1()
                            .border_color(border_for(NewThreadField::CustomFolder))
                            .bg(theme::FIELD)
                            .flex()
                            .items_center()
                            .cursor_text()
                            .children(
                                self.t3
                                    .new_thread_inputs
                                    .as_ref()
                                    .map(|inputs| inputs.folder_input.clone()),
                            )
                            .on_mouse_down(
                                GpuiMouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    if let Some(d) = &mut this.t3.new_thread {
                                        d.field = NewThreadField::CustomFolder;
                                    }
                                    this.focus_new_t3_thread_field(window, cx);
                                    cx.notify();
                                }),
                            ),
                    ),
            );
        }

        fields =
            fields
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::TEXT_SECONDARY)
                                .child("Title"),
                        )
                        .child(
                            div()
                                .id("t3-new-title")
                                .px_3()
                                .h(px(36.0))
                                .rounded(px(theme::RADIUS_MD))
                                .border_1()
                                .border_color(border_for(NewThreadField::Title))
                                .bg(theme::FIELD)
                                .flex()
                                .items_center()
                                .cursor_text()
                                .children(
                                    self.t3
                                        .new_thread_inputs
                                        .as_ref()
                                        .map(|inputs| inputs.title_input.clone()),
                                )
                                .on_mouse_down(
                                    GpuiMouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        if let Some(d) = &mut this.t3.new_thread {
                                            d.field = NewThreadField::Title;
                                        }
                                        this.focus_new_t3_thread_field(window, cx);
                                        cx.notify();
                                    }),
                                ),
                        ),
                )
                .when(dialog.submitting, |el| {
                    el.child(div().text_xs().text_color(theme::TEXT_SECONDARY).child(
                        "Closing this dialog lets thread creation finish in the background.",
                    ))
                })
                .when_some(dialog.error.as_ref(), |el, error| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(theme::DANGER)
                            .child(error.clone()),
                    )
                });

        let form = components::popover(460.0)
            .id("t3-new-thread-dialog")
            .track_focus(&self.t3_new_thread_focus)
            .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_new_t3_thread_key(event, window, cx);
            }))
            .on_key_up(cx.listener(Self::forward_terminal_key_up))
            .child(components::dialog_header("New T3 Thread"))
            .child(fields)
            .child(
                components::dialog_footer()
                    .child(
                        components::button(
                            "t3-new-cancel",
                            if dialog.submitting { "Close" } else { "Cancel" },
                            components::ButtonKind::Ghost,
                            true,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.t3.new_thread = None;
                            this.t3.new_thread_inputs = None;
                            window.focus(&this.focus, cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        components::button(
                            "t3-new-submit",
                            if dialog.submitting {
                                "Creating…"
                            } else {
                                "Create Thread"
                            },
                            components::ButtonKind::Primary,
                            !dialog.submitting,
                        )
                        .when(!dialog.submitting, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.submit_new_t3_thread(cx);
                            }))
                        }),
                    ),
            );

        Some(
            components::scrim(None)
                .on_mouse_down(
                    GpuiMouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.t3.new_thread = None;
                        this.t3.new_thread_inputs = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }),
                )
                .child(form)
                .into_any_element(),
        )
    }

    fn cycle_new_t3_thread_host(&mut self, reverse: bool) {
        let snapshot = self.workspace.snapshot();
        let hosts: Vec<&HostItem> = snapshot.t3_hosts().filter(|h| h.t3_available()).collect();
        if hosts.is_empty() {
            return;
        }
        let Some(dialog) = &mut self.t3.new_thread else {
            return;
        };
        if dialog.submitting {
            return;
        }
        let next = if let Some(idx) = hosts.iter().position(|h| h.id() == dialog.host_id) {
            if hosts.len() <= 1 {
                return;
            }
            (idx + if reverse { hosts.len() - 1 } else { 1 }) % hosts.len()
        } else {
            0
        };
        let host = hosts[next];
        host.id().clone_into(&mut dialog.host_id);
        dialog.project_id = host.t3_projects().first().map(|p| p.id.clone());
        dialog.error = None;
    }

    fn cycle_new_t3_thread_project(&mut self, reverse: bool) {
        let snapshot = self.workspace.snapshot();
        let Some(dialog) = &mut self.t3.new_thread else {
            return;
        };
        if dialog.submitting {
            return;
        }
        let projects = snapshot
            .t3_hosts()
            .find(|h| h.id() == dialog.host_id)
            .map_or(&[][..], HostItem::t3_projects);
        let mut choices: Vec<Option<String>> =
            projects.iter().map(|p| Some(p.id.clone())).collect();
        choices.push(None); // Custom folder
        let idx = choices
            .iter()
            .position(|c| *c == dialog.project_id)
            .unwrap_or(0);
        let next = (idx + if reverse { choices.len() - 1 } else { 1 }) % choices.len();
        dialog.project_id.clone_from(&choices[next]);
        dialog.error = None;
    }

    fn handle_new_t3_thread_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.to_ascii_lowercase();
        if self.t3.new_thread.as_ref().is_some_and(|d| d.submitting) {
            if key == "escape" {
                self.t3.new_thread = None;
                self.t3.new_thread_inputs = None;
                window.focus(&self.focus, cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let field = self.t3.new_thread.as_ref().map(|d| d.field);

        match key.as_str() {
            "escape" => {
                self.t3.new_thread = None;
                self.t3.new_thread_inputs = None;
                window.focus(&self.focus, cx);
                cx.stop_propagation();
                cx.notify();
            }
            "tab" => {
                if let Some(dialog) = &mut self.t3.new_thread {
                    dialog.advance_field(event.keystroke.modifiers.shift);
                }
                self.focus_new_t3_thread_field(window, cx);
                cx.stop_propagation();
                cx.notify();
            }
            "enter" if !event.is_held => {
                self.submit_new_t3_thread(cx);
                cx.stop_propagation();
                cx.notify();
            }
            "left" | "right" | "space" if field == Some(NewThreadField::Host) => {
                self.cycle_new_t3_thread_host(key == "left");
                cx.stop_propagation();
                cx.notify();
            }
            "left" | "right" | "space" if field == Some(NewThreadField::Project) => {
                self.cycle_new_t3_thread_project(key == "left");
                cx.stop_propagation();
                cx.notify();
            }
            _ => {
                if matches!(field, Some(NewThreadField::Host | NewThreadField::Project)) {
                    cx.stop_propagation();
                }
            }
        }
    }
}

/// Converts a prepared endpoint into what the Windows thread view loads. The
/// session cookie goes only into the host's own `WebView2` profile, and the
/// embedded view takes ownership of the loopback listener lease.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn embedded_view_load(
    host_id: &str,
    environment_id: &str,
    thread_id: &str,
    expected_active_generation: u64,
    prepared: workspace::T3PreparedEndpoint,
    observed_available: bool,
    observed_discovery_origin: Option<String>,
    url: String,
    reset_repair_guards: bool,
) -> crate::t3_webview::T3ViewLoad {
    let session = &prepared.session_cookie;
    let mut cookie = wry::cookie::Cookie::new(session.name.clone(), session.value.clone());
    cookie.set_domain(session.domain.clone());
    cookie.set_path(if session.path.is_empty() {
        "/".to_owned()
    } else {
        session.path.clone()
    });
    cookie.set_http_only(session.is_http_only);
    cookie.set_secure(session.is_secure);
    crate::t3_webview::T3ViewLoad {
        host_id: host_id.to_owned(),
        host_key: workspace::t3_host_key(host_id),
        environment_id: environment_id.to_owned(),
        thread_id: thread_id.to_owned(),
        expected_active_generation,
        data_store_identifier: prepared.data_store_identifier,
        origin: prepared.origin.as_str().trim_end_matches('/').to_owned(),
        observed_available,
        observed_discovery_origin,
        url,
        cookie,
        used_fast_path: prepared.used_fast_path,
        reset_repair_guards,
        listener_lease: prepared.listener_lease,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_thread(is_running: bool, is_settled: bool) -> T3ThreadSummary {
        T3ThreadSummary {
            environment_id: "env-1".to_owned(),
            thread_id: "thr-1".to_owned(),
            title: "Build UI".to_owned(),
            project_name: Some("demo".to_owned()),
            server_origin: "http://127.0.0.1:41234".to_owned(),
            is_pinned: false,
            is_settled,
            is_snoozed: false,
            is_running,
            needs_approval: false,
            pull_request_count: 0,
            branch: Some("main".to_owned()),
            updated_at: Some("2026-12-06T12:00:00Z".to_owned()),
            is_imported: false,
            is_offline: false,
        }
    }

    #[test]
    fn unwatch_label_distinguishes_active_and_watched_from_watched_only() {
        let running = sample_thread(true, false);
        assert_eq!(
            unwatch_menu_label(SidebarT3ThreadVisibility::WatchedOnly, &running),
            "Remove from Sidebar"
        );
        assert_eq!(
            unwatch_menu_label(SidebarT3ThreadVisibility::ActiveAndWatched, &running),
            "Unwatch"
        );

        let settled = sample_thread(false, true);
        assert_eq!(
            unwatch_menu_label(SidebarT3ThreadVisibility::ActiveAndWatched, &settled),
            "Remove from Sidebar"
        );
    }

    #[test]
    fn new_thread_dialog_tab_order_skips_custom_folder_when_project_is_selected() {
        let mut with_project = T3NewThreadState::new("local".to_owned(), Some("proj-1".to_owned()));
        assert_eq!(with_project.field, NewThreadField::Title);
        with_project.advance_field(false);
        assert_eq!(with_project.field, NewThreadField::Host);
        with_project.advance_field(false);
        assert_eq!(with_project.field, NewThreadField::Project);
        with_project.advance_field(false);
        assert_eq!(with_project.field, NewThreadField::Title);

        let mut custom = T3NewThreadState::new("local".to_owned(), None);
        assert_eq!(custom.field, NewThreadField::CustomFolder);
        custom.advance_field(false);
        assert_eq!(custom.field, NewThreadField::Title);
        custom.advance_field(true);
        assert_eq!(custom.field, NewThreadField::CustomFolder);
    }

    #[test]
    fn row_action_menu_omits_settle_for_already_settled_threads() {
        let active_menu = T3ThreadActionMenu {
            host_id: "local".to_owned(),
            host_key: "local".to_owned(),
            thread: sample_thread(true, false),
            is_watched: true,
            visibility: SidebarT3ThreadVisibility::WatchedOnly,
            selected_index: 0,
        };
        assert_eq!(active_menu.actions().len(), 3);

        let settled_menu = T3ThreadActionMenu {
            host_id: "local".to_owned(),
            host_key: "local".to_owned(),
            thread: sample_thread(false, true),
            is_watched: false,
            visibility: SidebarT3ThreadVisibility::WatchedOnly,
            selected_index: 0,
        };
        assert_eq!(settled_menu.actions().len(), 1);
    }

    #[test]
    fn row_action_menu_opens_local_and_ssh_threads_in_app_window() {
        let menu_for = |host_id: &str| T3ThreadActionMenu {
            host_id: host_id.to_owned(),
            host_key: t3_host_key(host_id),
            thread: sample_thread(true, false),
            is_watched: true,
            visibility: SidebarT3ThreadVisibility::WatchedOnly,
            selected_index: 0,
        };

        for host_id in ["local", "devbox"] {
            assert_eq!(
                menu_for(host_id).actions(),
                vec![
                    (T3RowMenuAction::Open, "Open Thread"),
                    (T3RowMenuAction::Settle, "Settle Thread"),
                    (T3RowMenuAction::Unwatch, "Remove from Sidebar"),
                ]
            );
        }
    }

    #[test]
    fn finder_search_debounces_keystrokes_and_clears_short_queries() {
        let mut finder = T3FinderState::default();
        let t0 = Instant::now();

        finder.push_text("a");
        assert_eq!(finder.schedule_search(1, t0, false), None);
        assert!(!finder.searching);
        assert!(finder.pending_search_at.is_none());

        finder.push_text("uth");
        assert_eq!(finder.schedule_search(2, t0, false), None);
        assert!(finder.searching);
        assert_eq!(
            finder.take_due_search(t0 + Duration::from_millis(100)),
            None
        );
        assert_eq!(
            finder.take_due_search(t0 + T3_FINDER_SEARCH_DEBOUNCE),
            Some((2, "auth".to_owned()))
        );
        assert_eq!(
            finder.take_due_search(t0 + T3_FINDER_SEARCH_DEBOUNCE + Duration::from_millis(50)),
            None
        );

        // Explicit refresh dispatches immediately without waiting for debounce.
        assert_eq!(finder.schedule_search(3, t0, true), Some("auth".to_owned()));
        assert!(finder.pending_search_at.is_none());

        // Changing query immediately clears prior server hits so stale hits
        // cannot stay selectable during the debounce window.
        finder.server_hits.push(T3ServerSearchHit {
            host_id: "local".to_owned(),
            host_key: "local".to_owned(),
            host_name: "Local".to_owned(),
            environment_id: "env-1".to_owned(),
            thread_id: "thr-1".to_owned(),
            title: Some("Stale hit".to_owned()),
            project_name: None,
            snippet: Some("auth token".to_owned()),
            message_created_at: None,
            quality: 1.0,
            hits: 1,
        });
        finder.push_text("z");
        assert_eq!(finder.schedule_search(4, t0, false), None);
        assert!(finder.server_hits.is_empty());
        assert!(finder.failed_host_names.is_empty());
    }

    #[test]
    fn finder_selection_tracks_thread_identity_across_list_reordering() {
        let item_a = T3ThreadFinderItem {
            section: T3ThreadFinderSection::Recent,
            host_id: "local".to_owned(),
            host_key: "local".to_owned(),
            host_name: "Local".to_owned(),
            thread: T3ThreadSummary {
                thread_id: "thr-a".to_owned(),
                ..sample_thread(false, false)
            },
            is_watched: false,
            last_opened_at: None,
            match_snippet: None,
        };
        let item_b = T3ThreadFinderItem {
            section: T3ThreadFinderSection::Recent,
            host_id: "local".to_owned(),
            host_key: "local".to_owned(),
            host_name: "Local".to_owned(),
            thread: T3ThreadSummary {
                thread_id: "thr-b".to_owned(),
                ..sample_thread(false, false)
            },
            is_watched: false,
            last_opened_at: None,
            match_snippet: None,
        };
        let mut finder = T3FinderState::default();
        let initial = vec![item_a.clone(), item_b.clone()];
        finder.move_selection(&initial, false);
        assert_eq!(finder.selected_index(&initial), Some(1));

        // When async results arrive and reorder items, selection stays on thr-b.
        let reordered = vec![item_b, item_a.clone()];
        finder.pin_selection(&reordered);
        assert_eq!(finder.selected_index(&reordered), Some(0));

        // When results drop thr-b, Enter must not open thr-a in its place.
        let without_b = vec![item_a];
        finder.pin_selection(&without_b);
        assert_eq!(finder.selected_index(&without_b), None);
        finder.move_selection(&without_b, false);
        assert_eq!(finder.selected_index(&without_b), Some(0));
    }

    #[test]
    fn finder_pins_initial_highlight_before_server_results_overtake_index_zero() {
        let local_item = T3ThreadFinderItem {
            section: T3ThreadFinderSection::Recent,
            host_id: "local".to_owned(),
            host_key: "local".to_owned(),
            host_name: "Local".to_owned(),
            thread: T3ThreadSummary {
                thread_id: "thr-local".to_owned(),
                ..sample_thread(false, false)
            },
            is_watched: false,
            last_opened_at: None,
            match_snippet: None,
        };
        let server_item = T3ThreadFinderItem {
            section: T3ThreadFinderSection::Active,
            host_id: "local".to_owned(),
            host_key: "local".to_owned(),
            host_name: "Local".to_owned(),
            thread: T3ThreadSummary {
                thread_id: "thr-server".to_owned(),
                ..sample_thread(true, false)
            },
            is_watched: false,
            last_opened_at: None,
            match_snippet: Some("message match".to_owned()),
        };

        let mut finder = T3FinderState::default();
        // Initial local results appear and pin thr-local without needing an arrow key.
        finder.pin_selection(std::slice::from_ref(&local_item));
        let overtaken = vec![server_item, local_item];
        assert_eq!(finder.selected_index(&overtaken), Some(1));
    }

    #[test]
    fn finder_reruns_search_when_discovery_generation_advances() {
        let mut finder = T3FinderState {
            observed_discovery_generation: 1,
            ..T3FinderState::default()
        };
        finder.push_text("oauth");
        let t0 = Instant::now();
        // Still waiting on debounce -> discovery completion does not bypass debounce.
        assert_eq!(finder.schedule_search(1, t0, false), None);
        assert!(!finder.note_discovery_generation(2));

        // Once the debounced search has been dispatched, any subsequent
        // successful discovery publication (including same-route SSH reconnect)
        // triggers an immediate rerun of the active query.
        assert_eq!(
            finder.take_due_search(t0 + T3_FINDER_SEARCH_DEBOUNCE),
            Some((1, "oauth".to_owned()))
        );
        assert!(finder.note_discovery_generation(3));
        // Repeating the same generation does not retrigger.
        assert!(!finder.note_discovery_generation(3));
    }

    #[test]
    fn status_badge_prioritizes_needs_input_over_snoozed_and_settled_when_online() {
        let mut snoozed_approval = sample_thread(false, false);
        snoozed_approval.is_snoozed = true;
        snoozed_approval.needs_approval = true;
        assert_eq!(
            t3_status_badge(&snoozed_approval).map(|(label, _)| label),
            Some("Needs Input")
        );

        let mut settled_approval = sample_thread(false, true);
        settled_approval.needs_approval = true;
        assert_eq!(
            t3_status_badge(&settled_approval).map(|(label, _)| label),
            Some("Needs Input")
        );

        let mut offline_approval = snoozed_approval;
        offline_approval.is_offline = true;
        assert_eq!(
            t3_status_badge(&offline_approval).map(|(label, _)| label),
            Some("Offline")
        );
    }

    #[test]
    fn create_completed_clears_submitting_on_cancel_and_ignores_dismissed_dialogs() {
        let mut active = HashSet::new();
        active.insert("remote-1".to_owned());
        let mut diagnostic = None;

        // Cancellation (e.g. SSH disconnect) must clear submitting without flashing "Cancelled.".
        let mut dialog = Some(T3NewThreadState {
            request_id: 7,
            submitting: true,
            ..T3NewThreadState::new("remote-1".to_owned(), Some("proj-1".to_owned()))
        });
        assert!(
            apply_create_completed(
                &mut dialog,
                &mut diagnostic,
                7,
                "remote-1",
                &active,
                Err("Cancelled.".to_owned()),
            )
            .is_none()
        );
        let d = dialog.as_ref().expect("dialog stays open");
        assert!(!d.submitting);
        assert!(d.error.is_none());
        assert!(diagnostic.is_none());

        // Dismissed dialog completing Ok must NOT trigger browser open.
        let mut dismissed = None;
        assert!(
            apply_create_completed(
                &mut dismissed,
                &mut diagnostic,
                7,
                "remote-1",
                &active,
                Ok(sample_thread(true, false)),
            )
            .is_none()
        );

        // Stale error for an older request must not clobber a newer dialog.
        let mut newer = Some(T3NewThreadState {
            request_id: 8,
            submitting: true,
            ..T3NewThreadState::new("remote-1".to_owned(), Some("proj-1".to_owned()))
        });
        assert!(
            apply_create_completed(
                &mut newer,
                &mut diagnostic,
                7,
                "remote-1",
                &active,
                Err("boom".to_owned()),
            )
            .is_none()
        );
        assert!(newer.as_ref().unwrap().submitting);
        assert!(newer.as_ref().unwrap().error.is_none());
        assert!(diagnostic.is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_windows_accept_out_of_order_opens_for_local_and_ssh_hosts() {
        let mut ui = T3UiState::default();
        let ssh = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            vec![],
            None,
        )
        .with_route_identity("route-a")
        .with_connection_generation(4);
        let first = ui.begin_open(Some(&ssh));
        let second = ui.begin_open(Some(&ssh));
        assert!(ui.accepts_open(&second, Some(&ssh)));
        assert!(ui.accepts_open(&first, Some(&ssh)));

        // A later selection cannot discard a running viewer's failure.
        let _third = ui.begin_open(Some(&ssh));
        assert!(ui.accepts_open(&first, Some(&ssh)));
        assert!(!ui.accepts_open(&first, None));
        assert!(!ui.accepts_open(&first, Some(&ssh.clone().with_connection_generation(5))));
        assert!(!ui.accepts_open(&first, Some(&ssh.with_route_identity("route-b"))));

        // Local threads also open in independent Linux windows without cancelling earlier opens.
        let local = HostItem::wsl("local", None, HostConnectionState::Ready, vec![], None);
        let local_first = ui.begin_open(Some(&local));
        let local_second = ui.begin_open(Some(&local));
        assert!(ui.accepts_open(&local_first, Some(&local)));
        assert!(ui.accepts_open(&local_second, Some(&local)));
        assert!(!ui.accepts_open(&local_first, None));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn only_the_latest_single_view_selection_can_complete() {
        let mut ui = T3UiState::default();
        let local = HostItem::wsl("local", None, HostConnectionState::Ready, vec![], None);
        let first = ui.begin_open(Some(&local));
        let second = ui.begin_open(Some(&local));
        assert!(!ui.accepts_open(&first, Some(&local)));
        assert!(ui.accepts_open(&second, Some(&local)));
    }

    #[test]
    fn periodic_poll_schedule_respects_interval_and_forced_ready_refresh() {
        let mut ui = T3UiState::default();
        let t0 = Instant::now();
        assert_eq!(ui.due_host_refresh("local", t0), Some(false));
        assert_eq!(
            ui.due_host_refresh("local", t0 + Duration::from_secs(5)),
            None
        );
        assert_eq!(
            ui.due_host_refresh("local", t0 + T3_PERIODIC_POLL_INTERVAL),
            Some(false)
        );

        ui.force_refresh_on_ready.insert("remote-1".to_owned());
        assert_eq!(
            ui.due_host_refresh("remote-1", t0 + Duration::from_secs(1)),
            Some(true)
        );
        assert_eq!(
            ui.due_host_refresh("remote-1", t0 + Duration::from_secs(2)),
            None
        );
    }

    #[test]
    fn offline_and_settled_threads_use_dimmed_sidebar_title_color() {
        let active = sample_thread(true, false);
        let settled = sample_thread(false, true);
        let mut offline = sample_thread(false, false);
        offline.is_offline = true;

        assert_ne!(t3_row_title_color(&active), t3_row_title_color(&settled));
        assert_eq!(t3_row_title_color(&offline), t3_row_title_color(&settled));
    }
}
