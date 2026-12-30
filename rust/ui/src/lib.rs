//! GPUI presentation for the Rust Ghosthub application.

#[cfg(target_os = "linux")]
mod t3_linux;
#[cfg(windows)]
#[allow(unsafe_code)]
mod t3_webview;
#[cfg_attr(not(windows), allow(dead_code))]
mod t3_webview_policy;
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_key;

mod about_settings;
mod agent_hooks_settings;
mod agents_settings;
mod command_palette;
mod file_preview;
mod icons;
mod image_paste;
mod integrations_settings;
mod keyboard_settings;
mod kwt_directories;
mod pane_find;
mod rex_window;
mod session_rename;
mod sidebar;
mod t3_settings;
mod t3_ui;
mod terminal_links;
mod theme;
mod window_frame;
mod worktrees_settings;
mod wsl_settings;
use sidebar::menus::SidebarMenu;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClipboardItem, Context, FocusHandle, Focusable, FontWeight, IntoElement,
    KeyDownEvent, KeyUpEvent, MouseButton as GpuiMouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathPromptOptions, Render, ScrollEvent, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowDecorations, WindowOptions,
    actions, div, font, prelude::*, px, size,
};
use icons::{Icon, icon};
use model::PortStatus;
use surface::{CellStyle, CursorShape, Damage, GridSize, Rgb, SurfaceFrame, SurfaceStore};
use workspace::{
    AppearanceSettingsDraft, ConfiguredSshHost, CursorStyle, HerdrSessionState,
    HostConnectionState, HostItem, KeyEvent as InputKeyEvent, KeyInput, KwtProjectAction,
    KwtTmuxAttachMode, Modifiers as InputModifiers, MouseAction, MouseButton, MouseInput, NamedKey,
    SessionName, SessionSelection, SshHostDraft, SshPromptRequest, TerminalSettingsDraft,
    TerminalTheme, Workspace, WorkspaceContent, WorkspaceEvent,
};

pub const WINDOW_TITLE: &str = "Ghosthub";
const APP_NAVIGATION_WIDTH: f32 = 264.0;
const APP_TITLEBAR_HEIGHT: f32 = 42.0;
const TITLEBAR_LEFT_PADDING: f32 = theme::SPACE_2;
const TITLEBAR_SIDEBAR_LEFT_WIDTH: f32 = APP_NAVIGATION_WIDTH - theme::SPACE_2;
const TITLEBAR_COMPACT_BRAND_WIDTH: f32 = 104.0;
const TITLEBAR_TOGGLE_ONLY_WIDTH: f32 = 28.0;
const TITLEBAR_SEARCH_ICON_WIDTH: f32 = 28.0;
const TITLEBAR_SEARCH_LABEL_WIDTH: f32 = 88.0;
const TITLEBAR_UPDATE_PILL_WIDTH: f32 = 72.0;
const TITLEBAR_SETTINGS_WIDTH: f32 = 32.0;
const TITLEBAR_DIVIDER_WIDTH: f32 = 17.0;
const TITLEBAR_WINDOW_CONTROLS_WIDTH: f32 = 46.0 * 3.0;
const TITLEBAR_MIN_CENTER_WIDTH: f32 = 120.0;
/// Outer inset around the framed main workspace canvas.
const WORKSPACE_FRAME_INSET: f32 = theme::SPACE_2;
const WORKSPACE_FRAME_BORDER: f32 = 1.0;
/// Inner terminal-colored breathing room around a single-terminal grid.
const TERMINAL_PAD_X: f32 = 14.0;
const TERMINAL_PAD_Y: f32 = 12.0;
const UI_MONOSPACE_FONT: &str = if cfg!(target_os = "linux") {
    "JetBrains Mono"
} else {
    "monospace"
};
const NAVIGATION_HEADER_HEIGHT: f32 = 32.0;
const HOST_ROW_HEIGHT: f32 = 28.0;
const SESSION_GROUP_ROW_HEIGHT: f32 = 24.0;
const SESSION_GROUP_INSET: f32 = 12.0;
const SESSION_ROW_INSET: f32 = 18.0;
const NESTED_SESSION_ROW_INSET: f32 = 28.0;
const CELL_LINE_GAP: f32 = 4.0;
const UI_INPUT_CAPACITY: usize = 512;
const MOUSE_RELEASE_RESERVE: usize = 3;
const MAX_WHEEL_EVENTS_PER_CALLBACK: usize = 64;
const UI_INPUT_BYTE_CAPACITY: usize = 512 * 1024;
const SETTINGS_FIELD_CHARACTER_LIMIT: usize = 4 * 1024;
const TERMINAL_FONT_SIZES: [u16; 10] = [10, 11, 12, 13, 14, 15, 16, 18, 20, 24];
const SSH_PROMPT_CHARACTER_LIMIT: usize = 64 * 1024;
const INPUT_BUFFERED_DIAGNOSTIC: &str = "Terminal is busy; input is buffered.";
const INPUT_BUFFER_FULL_DIAGNOSTIC: &str =
    "Terminal input buffer is full; wait for pending input to be delivered.";
const TERMINAL_NOTICE_DURATION: Duration = Duration::from_secs(5);

actions!(ghosthub, [ToggleSidebar, NextSession, PreviousSession]);

#[must_use]
pub fn headline_text(status: &PortStatus) -> String {
    status.headline()
}

#[must_use]
pub fn host_status_text(host: &HostItem) -> String {
    match host.connection() {
        HostConnectionState::Disconnected => format!("{} is ready to connect", host.endpoint()),
        HostConnectionState::Connecting => {
            format!(
                "Connecting to {} and discovering sessions…",
                host.endpoint()
            )
        }
        HostConnectionState::Ready => format!("Sessions in {}", host.endpoint()),
        HostConnectionState::Unavailable => host.diagnostic().map_or_else(
            || "Host is unavailable".to_owned(),
            |error| error.message().to_owned(),
        ),
    }
}

#[must_use]
pub fn empty_inventory_text(host: &HostItem) -> String {
    let namespace = host
        .socket_directory()
        .unwrap_or("the default tmux socket namespace");
    format!("No tmux sessions in {} using {namespace}.", host.endpoint())
}

#[must_use]
pub fn surface_text_rows(frame: &SurfaceFrame) -> Vec<String> {
    surface_paint_rows(frame)
        .into_iter()
        .map(|row| row.into_iter().map(|run| run.text).collect())
        .collect()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaintRun {
    text: String,
    columns: usize,
    foreground: u32,
    background: u32,
    style: CellStyle,
    cursor: Option<CursorShape>,
}

impl PaintRun {
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub const fn columns(&self) -> usize {
        self.columns
    }

    #[must_use]
    pub const fn foreground(&self) -> u32 {
        self.foreground
    }

    #[must_use]
    pub const fn background(&self) -> u32 {
        self.background
    }

    #[must_use]
    pub const fn bold(&self) -> bool {
        self.style.contains(CellStyle::BOLD)
    }

    #[must_use]
    pub const fn cursor_shape(&self) -> Option<CursorShape> {
        self.cursor
    }
}

#[must_use]
pub fn surface_paint_rows(frame: &SurfaceFrame) -> Vec<Vec<PaintRun>> {
    surface_paint_rows_with_cursor(frame, None)
}

fn surface_paint_rows_with_cursor(
    frame: &SurfaceFrame,
    cursor_override: Option<CursorShape>,
) -> Vec<Vec<PaintRun>> {
    (0..frame.size().rows())
        .map(|row| surface_paint_row(frame, row, cursor_override))
        .collect()
}

fn surface_paint_row(
    frame: &SurfaceFrame,
    row_index: usize,
    cursor_override: Option<CursorShape>,
) -> Vec<PaintRun> {
    let cursor = frame.cursor().filter(|cursor| cursor.visible);
    let row = frame.row(row_index);
    let mut runs: Vec<PaintRun> = Vec::new();
    for (column, cell) in row.iter().enumerate() {
        if cell.text().is_empty() && column > 0 && row[column - 1].style.contains(CellStyle::WIDE) {
            continue;
        }
        let cell_cursor = cursor
            .filter(|cursor| cursor.row == row_index && cursor.column == column)
            .map(|cursor| cursor_override.unwrap_or(cursor.shape));
        let inverted = cell.style.contains(CellStyle::INVERSE)
            ^ matches!(cell_cursor, Some(CursorShape::Block));
        let (mut foreground, mut background) = if inverted {
            (cell.background, cell.foreground)
        } else {
            (cell.foreground, cell.background)
        };
        if cell.style.contains(CellStyle::DIM) {
            foreground = Rgb::new(
                foreground.red / 2,
                foreground.green / 2,
                foreground.blue / 2,
            );
        }
        if cell.selected {
            foreground = Rgb::new(0xf1, 0xf4, 0xf8);
            background = Rgb::new(0x24, 0x52, 0x7c);
        }
        if cell.style.contains(CellStyle::HIDDEN) {
            foreground = background;
        }
        let mut style = cell.style;
        if cell.hyperlink.is_some() && !style.contains(CellStyle::HIDDEN) {
            style.insert(CellStyle::UNDERLINE);
        }
        let run = PaintRun {
            text: if cell.text().is_empty() {
                " ".to_owned()
            } else {
                cell.text().to_owned()
            },
            columns: usize::from(cell.style.contains(CellStyle::WIDE)) + 1,
            foreground: rgb_value(foreground),
            background: rgb_value(background),
            style,
            cursor: cell_cursor
                .filter(|shape| !matches!(shape, CursorShape::Block | CursorShape::Hidden)),
        };
        if let Some(previous) = runs.last_mut()
            && previous.foreground == run.foreground
            && previous.background == run.background
            && previous.style == run.style
            && previous.cursor == run.cursor
        {
            previous.text.push_str(&run.text);
            previous.columns += run.columns;
        } else {
            runs.push(run);
        }
    }
    runs
}

#[derive(Default)]
pub struct SurfacePaintCache {
    generation: u64,
    size: Option<GridSize>,
    cursor: Option<surface::Cursor>,
    cursor_override: Option<CursorShape>,
    rows: Vec<Arc<Vec<PaintRun>>>,
}

impl SurfacePaintCache {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn update(
        &mut self,
        frame: &SurfaceFrame,
        cursor_override: Option<CursorShape>,
    ) -> &[Arc<Vec<PaintRun>>] {
        let scrolled = frame
            .damage()
            .iter()
            .any(|damage| matches!(damage, Damage::Scroll { .. }));
        let full = self.size != Some(frame.size())
            || self.rows.len() != frame.size().rows()
            || frame.requires_full_repaint(self.generation)
            || frame.damage().contains(&Damage::Full)
            || self.cursor_override != cursor_override;
        if full {
            self.rows = surface_paint_rows_with_cursor(frame, cursor_override)
                .into_iter()
                .map(Arc::new)
                .collect();
        } else {
            let mut scrolled_cursor_rows = Vec::new();
            for damage in frame.damage() {
                match *damage {
                    Damage::Full => unreachable!("full damage was handled above"),
                    Damage::Scroll { top, bottom, delta } => {
                        if let Some(exposed) =
                            apply_cached_scroll(&mut self.rows, top, bottom, delta)
                        {
                            repaint_rows(
                                &mut self.rows,
                                frame,
                                exposed.start,
                                exposed.end,
                                cursor_override,
                            );
                        }
                        if let Some(cursor) = self.cursor
                            && cursor.row >= top
                            && cursor.row < bottom
                            && let Ok(row) = usize::try_from(
                                i64::try_from(cursor.row).unwrap_or(i64::MAX) + i64::from(delta),
                            )
                            && row < self.rows.len()
                        {
                            scrolled_cursor_rows.push(row);
                        }
                    }
                    Damage::Rows { start, end } => {
                        repaint_rows(&mut self.rows, frame, start, end, cursor_override);
                    }
                }
            }
            for row in scrolled_cursor_rows {
                repaint_rows(&mut self.rows, frame, row, row + 1, cursor_override);
            }
            if scrolled || self.cursor != frame.cursor() {
                if let Some(cursor) = self.cursor {
                    repaint_rows(
                        &mut self.rows,
                        frame,
                        cursor.row,
                        cursor.row + 1,
                        cursor_override,
                    );
                }
                if let Some(cursor) = frame.cursor() {
                    repaint_rows(
                        &mut self.rows,
                        frame,
                        cursor.row,
                        cursor.row + 1,
                        cursor_override,
                    );
                }
            }
        }
        self.generation = frame.generation();
        self.size = Some(frame.size());
        self.cursor = frame.cursor();
        self.cursor_override = cursor_override;
        &self.rows
    }
}

fn repaint_rows(
    rows: &mut [Arc<Vec<PaintRun>>],
    frame: &SurfaceFrame,
    start: usize,
    end: usize,
    cursor_override: Option<CursorShape>,
) {
    for row in start..end.min(rows.len()) {
        rows[row] = Arc::new(surface_paint_row(frame, row, cursor_override));
    }
}

fn apply_cached_scroll(
    rows: &mut [Arc<Vec<PaintRun>>],
    top: usize,
    bottom: usize,
    delta: i32,
) -> Option<std::ops::Range<usize>> {
    if top >= bottom || bottom > rows.len() || delta == 0 {
        return None;
    }
    let affected = &mut rows[top..bottom];
    let distance = usize::try_from(delta.unsigned_abs())
        .unwrap_or(usize::MAX)
        .min(affected.len());
    if delta < 0 {
        affected.rotate_left(distance);
        Some(bottom - distance..bottom)
    } else {
        affected.rotate_right(distance);
        Some(top..top + distance)
    }
}

const fn rgb_value(color: Rgb) -> u32 {
    (color.red as u32) << 16 | (color.green as u32) << 8 | color.blue as u32
}

pub struct RootView {
    status: PortStatus,
    workspace: Workspace,
    focus: FocusHandle,
    create_focus: FocusHandle,
    project_focus: FocusHandle,
    settings_focus: FocusHandle,
    palette_focus: FocusHandle,
    pane_find_focus: FocusHandle,
    pane_find: pane_find::Controller,
    palette: Option<command_palette::Dialog>,
    observed_keyboard: Option<workspace::KeyboardPreferences>,
    keyboard_bindings: Vec<(workspace::ShortcutAction, gpui::KeybindingKeystroke)>,
    hooks_focus: FocusHandle,
    host_settings_scroll: gpui::ScrollHandle,
    ssh_prompt_focus: FocusHandle,
    kill_focus: FocusHandle,
    quit_focus: FocusHandle,
    diagnostic: Option<String>,
    terminal_notice: TransientNotice,
    observed_presentation_id: Option<u64>,
    observed_revision: u64,
    observed_surface_generation: u64,
    observed_surface_identity: Option<usize>,
    paint_cache: SurfacePaintCache,
    rex_paint: HashMap<u64, SurfacePaintCache>,
    rex_dimensions: (f32, f32),
    rex_close: Option<rex_window::ClosePrompt>,
    rex_rename: Option<rex_window::RenameDraft>,
    rex_tab_menu: Option<rex_window::TabMenu>,
    saved_tmux_dismiss: Option<PendingSavedTmuxDismiss>,
    quit_confirmation: QuitConfirmationState,
    /// A session opened from an event, where no window is at hand to size
    /// its terminal. The next render does it.
    resize_after_open: bool,
    /// The session the window showed when the app last quit, waiting for
    /// its host to list it, attaching, or awaiting an explicit retry.
    session_restore: Option<SessionRestoreUi>,
    rex_drag: Option<(workspace::RexDivider, f64)>,
    terminal_metrics: TerminalMetrics,
    measured_font: (String, u16),
    pending_input: VecDeque<QueuedUiInput>,
    pending_input_bytes: usize,
    input_refusal: InputRefusal,
    wheel_remainder: f32,
    keyboard: TerminalKeyboard,
    pointer: TerminalPointer,
    links: terminal_links::TerminalLinks,
    sidebar_visible: bool,
    collapsed_hosts: HashSet<String>,
    sidebar_menu: Option<(SidebarMenu, gpui::Point<gpui::Pixels>)>,
    sidebar_menu_selected: Option<sidebar::menus::SidebarMenuAction>,
    sidebar_menu_focus: FocusHandle,
    sidebar_preview_revision: u64,
    new_session: Option<NewSessionDraft>,
    renaming_session: Option<session_rename::Draft>,
    project_dialog: Option<ProjectDialog>,
    kwt_trust_notice: Option<kwt_directories::TrustNotice>,
    kwt_trust_focus: FocusHandle,
    directory_browser: kwt_directories::BrowserState,
    directory_menu: Option<kwt_directories::FolderMenu>,
    settings_dialog: Option<SettingsDialog>,
    cached_monospace_fonts: Option<Vec<String>>,
    ssh_prompts: VecDeque<SshPromptDialog>,
    pending_worktree_navigation: Option<u64>,
    session_action_menu: Option<SessionActionMenu>,
    t3: t3_ui::T3UiState,
    t3_finder_focus: FocusHandle,
    t3_new_thread_focus: FocusHandle,
    t3_menu_focus: FocusHandle,
    #[cfg(windows)]
    t3_views: t3_webview::T3WebViews,
    /// A thread view waiting for `render`, which has the native window.
    #[cfg(windows)]
    t3_pending_view: Option<t3_webview::T3ViewLoad>,
    restore_focus: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingSavedTmuxDismiss {
    host_id: String,
    host_name: String,
    entry_id: String,
    session_name: String,
    confirm_focused: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum QuitConfirmationState {
    #[default]
    Idle,
    Prompting {
        confirm_focused: bool,
    },
    Confirmed,
}

impl QuitConfirmationState {
    const fn is_prompting(self) -> bool {
        matches!(self, Self::Prompting { .. })
    }
}

const fn should_confirm_window_close(
    confirm_before_quitting: bool,
    is_last_open_window: bool,
    state: QuitConfirmationState,
) -> bool {
    !matches!(state, QuitConfirmationState::Confirmed)
        && confirm_before_quitting
        && is_last_open_window
}

enum SessionRestoreUi {
    Pending(workspace::PendingSessionRestore),
    Attaching(workspace::AttachingSessionRestore),
    Expired(workspace::ExpiredSessionRestore),
}

const fn session_restore_holds_saved_selection(restore: Option<&SessionRestoreUi>) -> bool {
    matches!(
        restore,
        Some(
            SessionRestoreUi::Pending(_)
                | SessionRestoreUi::Attaching(_)
                | SessionRestoreUi::Expired(_)
        )
    )
}

fn snapshot_has_open_session(snapshot: &workspace::WorkspaceSnapshot) -> bool {
    matches!(snapshot.content(), WorkspaceContent::Terminal { .. })
        || snapshot
            .rex_window()
            .is_some_and(|rex| rex.has_view && rex.error.is_none())
}

/// Settle active restore UI state against `snapshot`, checking host and
/// navigation guards before accepting completion. When `check_in_flight` is
/// true (polling cadence), an `Attaching` restore with no remaining in-flight
/// work transitions to `Expired(Failed)`.
fn reconcile_restore_state_for_snapshot(
    workspace: &Workspace,
    session_restore: &mut Option<SessionRestoreUi>,
    diagnostic: &mut Option<String>,
    snapshot: &mut workspace::WorkspaceSnapshot,
    check_in_flight: bool,
) -> bool {
    let Some(state) = session_restore.take() else {
        return false;
    };
    match state {
        SessionRestoreUi::Pending(mut pending) => {
            if !workspace.session_restore_is_current(&mut pending) {
                return true;
            }
            *session_restore = Some(SessionRestoreUi::Pending(pending));
            false
        }
        SessionRestoreUi::Attaching(mut attaching) => {
            if !workspace.attaching_restore_is_current(&mut attaching) {
                if workspace.navigation_intent_is_current(attaching.navigation_generation()) {
                    workspace.detach();
                    *snapshot = workspace.snapshot();
                }
                return true;
            }
            if snapshot_has_open_session(snapshot) {
                return true;
            }
            if let Some(message) = snapshot.rex_window().and_then(|rex| rex.error.clone()) {
                *diagnostic = Some(message);
                workspace.detach();
                *snapshot = workspace.snapshot();
                *session_restore = Some(SessionRestoreUi::Expired(
                    workspace.expire_attaching_restore(
                        attaching,
                        workspace::RestoreExpiryReason::Failed,
                    ),
                ));
                return true;
            }
            if check_in_flight {
                let in_flight = workspace.has_pending_attachment(attaching.navigation_generation())
                    || snapshot
                        .rex_window()
                        .is_some_and(|rex| !rex.has_view && rex.error.is_none());
                if !in_flight {
                    *session_restore = Some(SessionRestoreUi::Expired(
                        attaching.into_expired(workspace::RestoreExpiryReason::Failed),
                    ));
                    return true;
                }
            }
            *session_restore = Some(SessionRestoreUi::Attaching(attaching));
            false
        }
        SessionRestoreUi::Expired(mut expired) => {
            if !workspace.expired_restore_is_current(&mut expired)
                || snapshot_has_open_session(snapshot)
            {
                return true;
            }
            *session_restore = Some(SessionRestoreUi::Expired(expired));
            false
        }
    }
}

fn synchronize_session_restore_on_render(
    workspace: &Workspace,
    session_restore: &mut Option<SessionRestoreUi>,
    diagnostic: &mut Option<String>,
    snapshot: &mut workspace::WorkspaceSnapshot,
) {
    let _ = reconcile_restore_state_for_snapshot(
        workspace,
        session_restore,
        diagnostic,
        snapshot,
        false,
    );
    let rex_open = snapshot
        .rex_window()
        .is_some_and(|rex| rex.has_view && rex.error.is_none());
    // Saving waits while the last session is still waiting, attaching, or
    // showing the expired Retry panel, so quitting preserves the saved row.
    if !session_restore_holds_saved_selection(session_restore.as_ref())
        && (rex_open
            || matches!(
                snapshot.content(),
                WorkspaceContent::Terminal { .. }
                    | WorkspaceContent::Shell
                    | WorkspaceContent::Ready { .. }
            ))
    {
        workspace.remember_open_session(snapshot.active_selection());
    }
}

fn dismiss_session_restore_state(
    workspace: &Workspace,
    session_restore: &mut Option<SessionRestoreUi>,
) -> bool {
    let Some(previous) = session_restore.take() else {
        return false;
    };
    if matches!(previous, SessionRestoreUi::Attaching(_)) {
        workspace.detach();
    }
    workspace.remember_open_session(None);
    true
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SessionRestorePanelCopy {
    headline: String,
    detail: Option<String>,
    primary_action: Option<&'static str>,
    dismiss_label: &'static str,
}

fn session_restore_panel_copy(
    restore: &SessionRestoreUi,
    hosts: &[HostItem],
) -> SessionRestorePanelCopy {
    match restore {
        SessionRestoreUi::Pending(pending) => {
            let host = hosts.iter().find(|host| host.id() == pending.host_id());
            let name = pending.display_name(hosts);
            let host_name = host.map_or_else(|| pending.endpoint(), HostItem::name);
            let target_detail = if pending.kind() == workspace::SessionKind::Tmux
                && !pending.is_protected_worktree()
            {
                host_name.to_owned()
            } else {
                format!("{host_name} · {}", pending.backend_label())
            };
            match host.map(HostItem::connection) {
                Some(HostConnectionState::Disconnected) => SessionRestorePanelCopy {
                    headline: format!("Restore “{name}”"),
                    detail: Some(format!("{host_name} is disconnected.")),
                    primary_action: Some("Connect"),
                    dismiss_label: "Cancel",
                },
                Some(HostConnectionState::Unavailable) => SessionRestorePanelCopy {
                    headline: format!("Restoring “{name}”…"),
                    detail: host
                        .and_then(HostItem::diagnostic)
                        .map(|diagnostic| diagnostic.message().to_owned())
                        .or_else(|| Some(format!("{host_name} is unavailable."))),
                    primary_action: Some("Retry"),
                    dismiss_label: "Cancel",
                },
                Some(HostConnectionState::Connecting) => SessionRestorePanelCopy {
                    headline: format!("Restoring “{name}”…"),
                    detail: Some(format!("Connecting to {host_name}…")),
                    primary_action: Some("Retry"),
                    dismiss_label: "Cancel",
                },
                Some(HostConnectionState::Ready) | None => SessionRestorePanelCopy {
                    headline: format!("Restoring “{name}”…"),
                    detail: host
                        .and_then(|host| pending.backend_diagnostic(host))
                        .map(str::to_owned)
                        .or(Some(target_detail)),
                    primary_action: Some("Retry"),
                    dismiss_label: "Cancel",
                },
            }
        }
        SessionRestoreUi::Attaching(attaching) => {
            let host = hosts.iter().find(|host| host.id() == attaching.host_id());
            let name = attaching.display_name(hosts);
            let host_name = host.map_or_else(|| attaching.endpoint(), HostItem::name);
            SessionRestorePanelCopy {
                headline: format!("Restoring “{name}”…"),
                detail: Some(host_name.to_owned()),
                primary_action: None,
                dismiss_label: "Cancel",
            }
        }
        SessionRestoreUi::Expired(expired) => {
            let host = hosts.iter().find(|host| host.id() == expired.host_id());
            let name = expired.display_name(hosts);
            let host_name = host.map_or_else(|| expired.endpoint(), HostItem::name);
            let detail = match host.map(HostItem::connection) {
                Some(HostConnectionState::Disconnected) => {
                    Some(format!("{host_name} is disconnected."))
                }
                Some(HostConnectionState::Unavailable) => host
                    .and_then(HostItem::diagnostic)
                    .map(|diagnostic| diagnostic.message().to_owned())
                    .or_else(|| Some(format!("{host_name} is unavailable."))),
                _ => host
                    .and_then(|host| expired.backend_diagnostic(host))
                    .map(str::to_owned)
                    .or_else(|| {
                        Some(match expired.reason() {
                            workspace::RestoreExpiryReason::TimedOut => {
                                format!("Timed out waiting for {host_name}.")
                            }
                            workspace::RestoreExpiryReason::MissingReads
                            | workspace::RestoreExpiryReason::NotRunning => {
                                format!("Not running on {host_name}.")
                            }
                            workspace::RestoreExpiryReason::Failed => {
                                format!("Unable to attach on {host_name}.")
                            }
                        })
                    }),
            };
            SessionRestorePanelCopy {
                headline: format!("Couldn’t restore “{name}”"),
                detail,
                primary_action: Some("Retry"),
                dismiss_label: "Dismiss",
            }
        }
    }
}

#[derive(Default)]
struct TransientNotice {
    source: Option<(Option<u64>, String)>,
    expires_at: Option<Instant>,
    visible: bool,
}

impl TransientNotice {
    fn synchronize(
        &mut self,
        presentation_id: Option<u64>,
        notice: Option<&str>,
        transient: bool,
        now: Instant,
    ) {
        let source = notice.map(|notice| (presentation_id, notice.to_owned()));
        if self.source != source {
            self.source = source;
            self.visible = self.source.is_some();
            self.expires_at = (self.visible && transient).then(|| now + TERMINAL_NOTICE_DURATION);
        }
    }

    fn expire(&mut self, now: Instant) -> bool {
        if self.expires_at.is_some_and(|deadline| now >= deadline) {
            self.expires_at = None;
            self.visible = false;
            true
        } else {
            false
        }
    }

    fn visible(&self) -> Option<&str> {
        self.visible
            .then(|| self.source.as_ref().map(|(_, notice)| notice.as_str()))
            .flatten()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SshField {
    Name,
    Hostname,
    User,
    Port,
    TmuxBinary,
    SocketDirectory,
    ForwardAgent,
    Compression,
}

impl SshField {
    const fn adjacent(self, backwards: bool) -> Self {
        if backwards {
            match self {
                Self::Name => Self::Compression,
                Self::Hostname => Self::Name,
                Self::User => Self::Hostname,
                Self::Port => Self::User,
                Self::TmuxBinary => Self::Port,
                Self::SocketDirectory => Self::TmuxBinary,
                Self::ForwardAgent => Self::SocketDirectory,
                Self::Compression => Self::ForwardAgent,
            }
        } else {
            match self {
                Self::Name => Self::Hostname,
                Self::Hostname => Self::User,
                Self::User => Self::Port,
                Self::Port => Self::TmuxBinary,
                Self::TmuxBinary => Self::SocketDirectory,
                Self::SocketDirectory => Self::ForwardAgent,
                Self::ForwardAgent => Self::Compression,
                Self::Compression => Self::Name,
            }
        }
    }
}

const fn cycle_ssh_forward_agent(current: Option<bool>, reverse: bool) -> Option<bool> {
    match (current, reverse) {
        (None, false) | (Some(false), true) => Some(true),
        (Some(true), false) | (None, true) => Some(false),
        (Some(false), false) | (Some(true), true) => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SettingsPane {
    Appearance,
    Sidebar,
    Terminal,
    T3Code,
    Keyboard,
    Worktrees,
    Agents,
    Hosts,
    Integrations,
    #[cfg(windows)]
    Wsl,
    About,
}

impl SettingsPane {
    #[cfg(windows)]
    const ALL: [Self; 11] = [
        Self::Appearance,
        Self::Sidebar,
        Self::Terminal,
        Self::T3Code,
        Self::Keyboard,
        Self::Worktrees,
        Self::Agents,
        Self::Hosts,
        Self::Integrations,
        Self::Wsl,
        Self::About,
    ];

    #[cfg(not(windows))]
    const ALL: [Self; 10] = [
        Self::Appearance,
        Self::Sidebar,
        Self::Terminal,
        Self::T3Code,
        Self::Keyboard,
        Self::Worktrees,
        Self::Agents,
        Self::Hosts,
        Self::Integrations,
        Self::About,
    ];

    const fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Sidebar => "Sidebar",
            Self::Terminal => "Terminal",
            Self::T3Code => "T3 Code",
            Self::Keyboard => "Keyboard",
            Self::Worktrees => "Worktrees",
            Self::Agents => "Agents",
            Self::Hosts => "Hosts",
            Self::Integrations => "Integrations",
            #[cfg(windows)]
            Self::Wsl => "WSL",
            Self::About => "About",
        }
    }

    const fn icon(self) -> Icon {
        match self {
            Self::Appearance => Icon::Palette,
            Self::Sidebar => Icon::PanelLeft,
            Self::Terminal => Icon::Terminal,
            Self::T3Code => Icon::MessagesSquare,
            Self::Keyboard => Icon::Keyboard,
            Self::Worktrees => Icon::GitBranch,
            Self::Agents => Icon::Bot,
            Self::Hosts => Icon::Server,
            Self::Integrations => Icon::Settings,
            #[cfg(windows)]
            Self::Wsl => Icon::Layers,
            Self::About => Icon::Info,
        }
    }

    const fn subtitle(self) -> &'static str {
        match self {
            Self::Appearance => "Choose a terminal theme and installed monospace font.",
            Self::Sidebar
            | Self::T3Code
            | Self::Keyboard
            | Self::Worktrees
            | Self::Hosts
            | Self::About => "",
            Self::Agents => "Agent hooks and interrupted-agent restarts.",
            Self::Integrations => "Connect third-party services that contribute hosts.",
            #[cfg(windows)]
            Self::Wsl => "Configure the local Windows WSL2 distro and tmux paths.",
            Self::Terminal => "Control cursor, pointer, and remote clipboard behavior.",
        }
    }

    const fn adjacent(self, reverse: bool) -> Option<Self> {
        let mut index = 0;
        while index < Self::ALL.len() {
            if Self::ALL[index] as usize == self as usize {
                return if reverse {
                    if index == 0 {
                        None
                    } else {
                        Some(Self::ALL[index - 1])
                    }
                } else if index + 1 >= Self::ALL.len() {
                    None
                } else {
                    Some(Self::ALL[index + 1])
                };
            }
            index += 1;
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TerminalField {
    CursorStyle,
    ShellIntegrationCursor,
    HideMouseWhileTyping,
    CopyOnSelect,
    RemoteClipboardWrite,
    ConfirmBeforeQuitting,
}

impl TerminalField {
    const fn adjacent(self, reverse: bool) -> Self {
        match (self, reverse) {
            (Self::CursorStyle, false) | (Self::HideMouseWhileTyping, true) => {
                Self::ShellIntegrationCursor
            }
            (Self::ShellIntegrationCursor, false) | (Self::CopyOnSelect, true) => {
                Self::HideMouseWhileTyping
            }
            (Self::HideMouseWhileTyping, false) | (Self::RemoteClipboardWrite, true) => {
                Self::CopyOnSelect
            }
            (Self::CopyOnSelect, false) | (Self::ConfirmBeforeQuitting, true) => {
                Self::RemoteClipboardWrite
            }
            (Self::RemoteClipboardWrite, false) | (Self::CursorStyle, true) => {
                Self::ConfirmBeforeQuitting
            }
            (Self::ConfirmBeforeQuitting, false) | (Self::ShellIntegrationCursor, true) => {
                Self::CursorStyle
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TerminalEditor {
    draft: TerminalSettingsDraft,
    field: TerminalField,
    error: Option<String>,
}

impl TerminalEditor {
    const fn new(draft: TerminalSettingsDraft) -> Self {
        Self {
            draft,
            field: TerminalField::CursorStyle,
            error: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AppearanceField {
    Theme,
    FontFamily,
    FontSize,
    Background,
    Foreground,
}

impl AppearanceField {
    const fn adjacent(self, reverse: bool) -> Self {
        if reverse {
            match self {
                Self::Theme => Self::Foreground,
                Self::FontFamily => Self::Theme,
                Self::FontSize => Self::FontFamily,
                Self::Background => Self::FontSize,
                Self::Foreground => Self::Background,
            }
        } else {
            match self {
                Self::Theme => Self::FontFamily,
                Self::FontFamily => Self::FontSize,
                Self::FontSize => Self::Background,
                Self::Background => Self::Foreground,
                Self::Foreground => Self::Theme,
            }
        }
    }
}

fn adjacent_appearance_field(
    field: AppearanceField,
    reverse: bool,
    custom_theme: bool,
) -> AppearanceField {
    let mut adjacent = field.adjacent(reverse);
    while !custom_theme
        && matches!(
            adjacent,
            AppearanceField::Background | AppearanceField::Foreground
        )
    {
        adjacent = adjacent.adjacent(reverse);
    }
    adjacent
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AppearancePicker {
    FontFamily,
    FontSize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct AppearanceEditor {
    draft: AppearanceSettingsDraft,
    field: AppearanceField,
    open_picker: Option<AppearancePicker>,
    font_families: Vec<String>,
    font_families_loaded: bool,
    error: Option<String>,
}

impl AppearanceEditor {
    fn new(draft: AppearanceSettingsDraft, font_families: Vec<String>) -> Self {
        let font_families_loaded = !font_families.is_empty();
        Self {
            draft,
            field: AppearanceField::Theme,
            open_picker: None,
            font_families,
            font_families_loaded,
            error: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SshHostEditor {
    original_id: Option<String>,
    draft: SshHostDraft,
    field: SshField,
    error: Option<String>,
}

impl SshHostEditor {
    fn new(host: Option<&ConfiguredSshHost>) -> Self {
        Self {
            original_id: host.map(|host| host.id().to_owned()),
            draft: host.map_or_else(SshHostDraft::default, |host| host.draft().clone()),
            field: SshField::Name,
            error: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SettingsDialog {
    pane: SettingsPane,
    sidebar_focus: Option<SettingsPane>,
    sidebar_field: usize,
    about_focus: usize,
    appearance_editor: AppearanceEditor,
    terminal_editor: TerminalEditor,
    t3_editor: t3_settings::Editor,
    worktrees_editor: worktrees_settings::Editor,
    keyboard_editor: keyboard_settings::Editor,
    agents_editor: agents_settings::Editor,
    integrations_editor: integrations_settings::Editor,
    #[cfg_attr(not(windows), allow(dead_code))]
    wsl_editor: wsl_settings::WslEditor,
    #[cfg_attr(windows, allow(dead_code))]
    local_editor: wsl_settings::LocalEditor,
    hook_panels: HashMap<String, agent_hooks_settings::Panel>,
    selected_host_id: Option<String>,
    host_editor: Option<SshHostEditor>,
    pending_remove: Option<ConfiguredSshHost>,
    error: Option<String>,
}

impl SettingsDialog {
    fn new(
        hosts: &[ConfiguredSshHost],
        appearance: AppearanceSettingsDraft,
        terminal: TerminalSettingsDraft,
        font_families: Vec<String>,
    ) -> Self {
        let selected = hosts.first();
        Self {
            pane: SettingsPane::Appearance,
            sidebar_focus: Some(SettingsPane::Appearance),
            sidebar_field: 0,
            about_focus: 0,
            appearance_editor: AppearanceEditor::new(appearance, font_families),
            terminal_editor: TerminalEditor::new(terminal),
            t3_editor: t3_settings::Editor::default(),
            worktrees_editor: worktrees_settings::Editor::default(),
            keyboard_editor: keyboard_settings::Editor::default(),
            agents_editor: agents_settings::Editor::default(),
            integrations_editor: integrations_settings::Editor::default(),
            wsl_editor: wsl_settings::WslEditor::default(),
            local_editor: wsl_settings::LocalEditor::default(),
            hook_panels: HashMap::new(),
            selected_host_id: selected.map(|host| host.id().to_owned()),
            host_editor: selected.map(|host| SshHostEditor::new(Some(host))),
            pending_remove: None,
            error: None,
        }
    }
}

fn focus_settings_detail(
    dialog: &mut SettingsDialog,
    reverse: bool,
    about_actions: usize,
    agents_controls: usize,
) -> bool {
    match dialog.pane {
        SettingsPane::Keyboard => {
            dialog.keyboard_editor.focus = if reverse {
                keyboard_settings::FIELD_COUNT - 1
            } else {
                0
            };
            true
        }
        SettingsPane::Worktrees => {
            dialog.worktrees_editor.clear_focused = reverse;
            true
        }
        SettingsPane::Agents => {
            if agents_controls == 0 {
                return false;
            }
            dialog.agents_editor.focus_edge(reverse, agents_controls);
            true
        }
        SettingsPane::Integrations => {
            dialog.integrations_editor.focus_edge(reverse);
            dialog.integrations_editor.focus.is_some()
        }
        #[cfg(windows)]
        SettingsPane::Wsl => {
            dialog.wsl_editor.focus_edge(reverse);
            true
        }
        SettingsPane::Sidebar => {
            dialog.sidebar_field = if reverse {
                sidebar::settings::FIELD_COUNT - 1
            } else {
                0
            };
            true
        }
        SettingsPane::Appearance => {
            let custom = dialog.appearance_editor.draft.theme == TerminalTheme::Custom;
            dialog.appearance_editor.field = if reverse && custom {
                AppearanceField::Foreground
            } else if reverse {
                AppearanceField::FontSize
            } else {
                AppearanceField::Theme
            };
            true
        }
        SettingsPane::Terminal => {
            dialog.terminal_editor.field = if reverse {
                TerminalField::ConfirmBeforeQuitting
            } else {
                TerminalField::CursorStyle
            };
            true
        }
        SettingsPane::T3Code => {
            dialog.t3_editor.focus_edge(reverse);
            true
        }
        SettingsPane::Hosts => {
            if let Some(editor) = &mut dialog.host_editor {
                editor.field = if reverse {
                    SshField::Compression
                } else {
                    SshField::Name
                };
                return true;
            }
            #[cfg(not(windows))]
            if dialog.selected_host_id.is_some() {
                dialog.local_editor.field = if reverse {
                    wsl_settings::LocalField::Save
                } else {
                    wsl_settings::LocalField::TmuxBinary
                };
                return true;
            }
            false
        }
        SettingsPane::About => {
            if about_actions == 0 {
                return false;
            }
            dialog.about_focus = if reverse { about_actions - 1 } else { 0 };
            true
        }
    }
}

#[allow(clippy::too_many_lines)] // Tab-order dispatch across all Settings panes.
fn advance_settings_focus(
    dialog: &mut SettingsDialog,
    reverse: bool,
    about_actions: usize,
    agents_controls: usize,
) {
    let edge = Some(if reverse {
        SettingsPane::About
    } else {
        SettingsPane::Appearance
    });
    if let Some(pane) = dialog.sidebar_focus {
        if let Some(next) = pane.adjacent(reverse) {
            dialog.sidebar_focus = Some(next);
        } else if focus_settings_detail(dialog, reverse, about_actions, agents_controls) {
            dialog.sidebar_focus = None;
        } else {
            dialog.sidebar_focus = edge;
        }
        return;
    }

    match dialog.pane {
        SettingsPane::Keyboard => {
            let focus = &mut dialog.keyboard_editor.focus;
            if (reverse && *focus == 0)
                || (!reverse && *focus == keyboard_settings::FIELD_COUNT - 1)
            {
                dialog.sidebar_focus = edge;
            } else if reverse {
                *focus -= 1;
            } else {
                *focus += 1;
            }
            dialog.keyboard_editor.cancel();
        }
        SettingsPane::Worktrees => {
            if dialog.worktrees_editor.advance_focus(reverse) {
                dialog.sidebar_focus = edge;
            }
        }
        SettingsPane::Agents => {
            if dialog.agents_editor.advance_focus(reverse, agents_controls) {
                dialog.sidebar_focus = edge;
            }
        }
        SettingsPane::Integrations => {
            if dialog.integrations_editor.advance_focus(reverse) {
                dialog.sidebar_focus = edge;
            }
        }
        #[cfg(windows)]
        SettingsPane::Wsl => {
            if dialog.wsl_editor.advance_focus(reverse) {
                dialog.sidebar_focus = edge;
            }
        }
        SettingsPane::Sidebar => {
            if (reverse && dialog.sidebar_field == 0)
                || (!reverse && dialog.sidebar_field == sidebar::settings::FIELD_COUNT - 1)
            {
                dialog.sidebar_focus = edge;
            } else if reverse {
                dialog.sidebar_field -= 1;
            } else {
                dialog.sidebar_field += 1;
            }
        }
        SettingsPane::Appearance => {
            let custom = dialog.appearance_editor.draft.theme == TerminalTheme::Custom;
            let first = AppearanceField::Theme;
            let last = if custom {
                AppearanceField::Foreground
            } else {
                AppearanceField::FontSize
            };
            let at_edge = if reverse {
                dialog.appearance_editor.field == first
            } else {
                dialog.appearance_editor.field == last
            };
            if at_edge {
                dialog.sidebar_focus = edge;
            } else {
                dialog.appearance_editor.field =
                    adjacent_appearance_field(dialog.appearance_editor.field, reverse, custom);
            }
            dialog.appearance_editor.open_picker = None;
            dialog.appearance_editor.error = None;
        }
        SettingsPane::Terminal => {
            let at_edge = if reverse {
                dialog.terminal_editor.field == TerminalField::CursorStyle
            } else {
                dialog.terminal_editor.field == TerminalField::ConfirmBeforeQuitting
            };
            if at_edge {
                dialog.sidebar_focus = edge;
            } else {
                dialog.terminal_editor.field = dialog.terminal_editor.field.adjacent(reverse);
            }
            dialog.terminal_editor.error = None;
        }
        SettingsPane::T3Code => {
            if dialog.t3_editor.advance_focus(reverse) {
                dialog.sidebar_focus = edge;
            }
        }
        SettingsPane::Hosts => {
            if let Some(editor) = &mut dialog.host_editor {
                let at_edge = if reverse {
                    editor.field == SshField::Name
                } else {
                    editor.field == SshField::Compression
                };
                if at_edge {
                    dialog.sidebar_focus = edge;
                } else {
                    editor.field = editor.field.adjacent(reverse);
                }
                editor.error = None;
            } else {
                #[cfg(not(windows))]
                if dialog.selected_host_id.is_some() {
                    if dialog.local_editor.advance_focus(reverse) {
                        dialog.sidebar_focus = edge;
                    }
                    return;
                }
                dialog.sidebar_focus = Some(SettingsPane::Appearance);
            }
        }
        SettingsPane::About => {
            if about_actions == 0 {
                dialog.sidebar_focus = edge;
                return;
            }
            let current = dialog.about_focus.min(about_actions - 1);
            if (reverse && current == 0) || (!reverse && current + 1 >= about_actions) {
                dialog.sidebar_focus = edge;
            } else if reverse {
                dialog.about_focus = current - 1;
            } else {
                dialog.about_focus = current + 1;
            }
        }
    }
}

fn activate_settings_sidebar_pane(dialog: &mut SettingsDialog) -> bool {
    let Some(pane) = dialog.sidebar_focus else {
        return false;
    };
    dialog.pane = pane;
    dialog.keyboard_editor.cancel();
    dialog.error = None;
    true
}

const fn focused_settings_detail(dialog: &SettingsDialog) -> Option<SettingsPane> {
    if dialog.sidebar_focus.is_none() {
        Some(dialog.pane)
    } else {
        None
    }
}

#[derive(Clone)]
struct SshPromptDialog {
    request: SshPromptRequest,
    value: String,
}

fn ssh_draft_field_mut(draft: &mut SshHostDraft, field: SshField) -> Option<&mut String> {
    match field {
        SshField::Name => Some(&mut draft.name),
        SshField::Hostname => Some(&mut draft.hostname),
        SshField::User => Some(&mut draft.user),
        SshField::Port => Some(&mut draft.port),
        SshField::TmuxBinary => Some(&mut draft.tmux_binary),
        SshField::SocketDirectory => Some(&mut draft.socket_directory),
        SshField::ForwardAgent | SshField::Compression => None,
    }
}

fn appearance_draft_field_mut(
    draft: &mut AppearanceSettingsDraft,
    field: AppearanceField,
) -> Option<&mut String> {
    match field {
        AppearanceField::Background => Some(&mut draft.background),
        AppearanceField::Foreground => Some(&mut draft.foreground),
        AppearanceField::Theme | AppearanceField::FontFamily | AppearanceField::FontSize => None,
    }
}

fn appearance_preview_color(value: &str, fallback: u32) -> u32 {
    value
        .strip_prefix('#')
        .filter(|digits| digits.len() == 6)
        .and_then(|digits| u32::from_str_radix(digits, 16).ok())
        .unwrap_or(fallback)
}

fn appearance_draft_is_persistable(draft: &AppearanceSettingsDraft) -> bool {
    let valid_font_size = draft
        .font_size
        .trim()
        .parse::<u16>()
        .is_ok_and(|size| size > 0);
    let valid_color = |value: &str| {
        value
            .strip_prefix('#')
            .is_some_and(|digits| digits.len() == 6 && u32::from_str_radix(digits, 16).is_ok())
    };
    !draft.font_family.trim().is_empty()
        && valid_font_size
        && (draft.theme != TerminalTheme::Custom
            || (valid_color(&draft.background) && valid_color(&draft.foreground)))
}

fn appearance_preview_colors(draft: &AppearanceSettingsDraft) -> (u32, u32) {
    draft.theme.colors().unwrap_or_else(|| {
        (
            appearance_preview_color(&draft.background, 0x0c_0f_14),
            appearance_preview_color(&draft.foreground, 0xd8_de_e9),
        )
    })
}

fn is_monospace_advance_set(mut probe: impl FnMut(char) -> Option<f32>) -> bool {
    let Some(first) = probe('i') else {
        return false;
    };
    if first <= 0.0 {
        return false;
    }
    let mut minimum = first;
    let mut maximum = first;
    for character in ['W', '0', 'm', ' '] {
        let Some(width) = probe(character) else {
            return false;
        };
        if width <= 0.0 {
            return false;
        }
        minimum = minimum.min(width);
        maximum = maximum.max(width);
        if maximum - minimum >= 0.1 {
            return false;
        }
    }
    true
}

fn discover_monospace_font_families(cx: &Context<RootView>) -> Vec<String> {
    let text_system = cx.text_system();
    let mut families = text_system
        .all_font_names()
        .into_iter()
        .filter(|family| !family.starts_with('.'))
        .filter(|family| {
            let font_id = text_system.resolve_font(&font(family.clone()));
            is_monospace_advance_set(|character| {
                text_system
                    .advance(font_id, px(14.0), character)
                    .ok()
                    .map(|advance| f32::from(advance.width))
            })
        })
        .collect::<Vec<_>>();
    families.sort_by_key(|family| family.to_ascii_lowercase());
    families.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    families
}

fn merge_configured_font_family(discovered: &[String], configured: &str) -> Vec<String> {
    let mut families = discovered.to_vec();
    if !configured.trim().is_empty() && !families.iter().any(|family| family == configured) {
        families.push(configured.to_owned());
    }
    families.sort_by_key(|family| family.to_ascii_lowercase());
    families.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    families
}

fn ssh_draft_field(draft: &SshHostDraft, field: SshField) -> Option<&str> {
    match field {
        SshField::Name => Some(&draft.name),
        SshField::Hostname => Some(&draft.hostname),
        SshField::User => Some(&draft.user),
        SshField::Port => Some(&draft.port),
        SshField::TmuxBinary => Some(&draft.tmux_binary),
        SshField::SocketDirectory => Some(&draft.socket_directory),
        SshField::ForwardAgent | SshField::Compression => None,
    }
}

fn ssh_host_subtitle(draft: &SshHostDraft) -> String {
    let user = (!draft.user.trim().is_empty()).then(|| format!("{}@", draft.user.trim()));
    let port = (!draft.port.trim().is_empty()).then(|| format!(":{}", draft.port.trim()));
    format!(
        "{}{}{}",
        user.unwrap_or_default(),
        draft.hostname.trim(),
        port.unwrap_or_default()
    )
}

fn dialog_text(keystroke: &gpui::Keystroke) -> Option<&str> {
    let modifiers = keystroke.modifiers;
    if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
        return None;
    }
    // GPUI reports Space without a character on Windows.
    keystroke
        .key_char
        .as_deref()
        .or_else(|| keystroke.key.eq_ignore_ascii_case("space").then_some(" "))
}

fn append_non_control_characters(value: &mut String, text: &str, limit: usize) {
    let remaining = limit.saturating_sub(value.chars().count());
    value.extend(
        text.chars()
            .filter(|character| !character.is_control())
            .take(remaining),
    );
}

fn ssh_prompt_input_text(value: &str, focused: bool) -> String {
    if value.is_empty() {
        return if focused {
            "▏".to_owned()
        } else {
            "Password or passphrase".to_owned()
        };
    }
    let mut displayed = "•".repeat(value.chars().count());
    if focused {
        displayed.push('▏');
    }
    displayed
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct NewSessionDraft {
    host_id: String,
    endpoint: String,
    kind: NewSessionKind,
    name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorktreeOpenTarget {
    host_id: String,
    endpoint: String,
    repository: String,
    project_path: String,
    registration_fingerprint: String,
    worktree_path: String,
    generation: Option<String>,
    session_name: String,
    tmux_socket_name: Option<String>,
    tmux_attach_mode: KwtTmuxAttachMode,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorktreeRemoveTarget {
    open: WorktreeOpenTarget,
    project_name: String,
    branch: String,
    session_was_running: bool,
    force_required: bool,
    authority: Option<u64>,
    operation_id: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NewSessionKind {
    Tmux,
    Herdr,
    Zellij,
}

#[derive(Clone, Debug, PartialEq)]
struct SessionActionMenu {
    selection: SessionSelection,
    actions: Vec<SessionRowAction>,
    anchor_x: f32,
    anchor_y: f32,
}

const SESSION_ACTION_MENU_WIDTH: f32 = 188.0;
const SESSION_ACTION_MENU_ITEM_HEIGHT: f32 = 26.0;
const SESSION_ACTION_MENU_VERTICAL_CHROME: f32 = 8.0;
const SESSION_ACTION_MENU_MARGIN: f32 = 4.0;
const SESSION_ACTION_MENU_OFFSET: f32 = 3.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AddProjectKind {
    Project,
    Directory,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ProjectDialog {
    Add {
        host_id: String,
        endpoint: String,
        kind: AddProjectKind,
        path: String,
        picked_path: bool,
        operation_id: Option<u64>,
        submitting: bool,
        error: Option<String>,
    },
    Remove {
        host_id: String,
        endpoint: String,
        name: String,
        repository: String,
        path: String,
        registration_fingerprint: String,
        operation_id: Option<u64>,
        submitting: bool,
        error: Option<String>,
    },
    RemoveDirectory {
        host_id: String,
        endpoint: String,
        host_name: String,
        name: String,
        path: String,
        expected_route_identity: Option<String>,
        operation_id: Option<u64>,
        submitting: bool,
        error: Option<String>,
    },
    NewWorktree {
        host_id: String,
        endpoint: String,
        project_name: String,
        repository: String,
        project_path: String,
        registration_fingerprint: String,
        branch: String,
        mode: NewWorktreeMode,
        selected_source: Option<String>,
        selected_pull_request: Option<String>,
        branches: Vec<workspace::KwtBranchItem>,
        pull_requests: Vec<workspace::KwtPullRequestItem>,
        operation_id: Option<u64>,
        loading: bool,
        loaded: bool,
        submitting: bool,
        error: Option<String>,
    },
    RemoveWorktree {
        target: WorktreeRemoveTarget,
        submitting: bool,
        error: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NewWorktreeMode {
    Branch,
    PullRequest,
}

impl ProjectDialog {
    pub(crate) fn owns_mutation(
        &self,
        event_operation_id: u64,
        event_host_id: &str,
        action: KwtProjectAction,
    ) -> bool {
        match self {
            Self::Add {
                host_id,
                kind,
                operation_id,
                submitting: true,
                ..
            } => {
                *operation_id == Some(event_operation_id)
                    && host_id == event_host_id
                    && matches!(
                        (kind, action),
                        (AddProjectKind::Project, KwtProjectAction::Add)
                            | (AddProjectKind::Directory, KwtProjectAction::AddDirectory)
                    )
            }
            Self::Remove {
                host_id,
                operation_id,
                submitting: true,
                ..
            } => {
                *operation_id == Some(event_operation_id)
                    && host_id == event_host_id
                    && action == KwtProjectAction::Remove
            }
            Self::RemoveDirectory {
                host_id,
                operation_id,
                submitting: true,
                ..
            } => {
                *operation_id == Some(event_operation_id)
                    && host_id == event_host_id
                    && action == KwtProjectAction::RemoveDirectory
            }
            _ => false,
        }
    }
}

fn kwt_operation_failure_owns_dialog(
    dialog: Option<&ProjectDialog>,
    operation_id: u64,
    project_path: &str,
    worktree_path: Option<&str>,
) -> bool {
    match dialog {
        Some(ProjectDialog::NewWorktree {
            project_path: dialog_project,
            operation_id: dialog_operation,
            ..
        }) => *dialog_operation == Some(operation_id) && dialog_project == project_path,
        Some(ProjectDialog::RemoveWorktree { target, .. }) => {
            target.operation_id == Some(operation_id)
                && target.open.project_path == project_path
                && worktree_path == Some(target.open.worktree_path.as_str())
        }
        Some(
            ProjectDialog::Add { .. }
            | ProjectDialog::Remove { .. }
            | ProjectDialog::RemoveDirectory { .. },
        )
        | None => false,
    }
}

fn apply_worktree_removal_failure(
    dialog: &mut ProjectDialog,
    operation_id: u64,
    project_path: &str,
    worktree_path: Option<&str>,
    message: String,
) -> bool {
    let ProjectDialog::RemoveWorktree {
        target,
        submitting,
        error,
    } = dialog
    else {
        return false;
    };
    if target.open.project_path != project_path
        || target.operation_id != Some(operation_id)
        || worktree_path != Some(target.open.worktree_path.as_str())
    {
        return false;
    }
    *submitting = false;
    target.authority = None;
    target.operation_id = None;
    *error = Some(message);
    true
}

fn apply_new_worktree_failure(
    dialog: &mut ProjectDialog,
    operation_id: u64,
    project_path: &str,
    message: String,
) -> bool {
    let ProjectDialog::NewWorktree {
        project_path: dialog_path,
        operation_id: dialog_operation,
        loading,
        submitting,
        error,
        ..
    } = dialog
    else {
        return false;
    };
    if dialog_path != project_path || *dialog_operation != Some(operation_id) {
        return false;
    }
    *loading = false;
    *submitting = false;
    *error = Some(message);
    true
}

fn has_ambiguous_worktree_source(dialog: &ProjectDialog) -> bool {
    let ProjectDialog::NewWorktree {
        branch,
        mode: NewWorktreeMode::Branch,
        selected_source,
        branches,
        loaded: true,
        loading: false,
        submitting: false,
        ..
    } = dialog
    else {
        return false;
    };
    let normalized = branch.trim();
    selected_source.is_none()
        && branches
            .iter()
            .filter(|candidate| candidate.name() == normalized)
            .take(2)
            .count()
            > 1
}

fn visible_kwt_pull_requests<'a>(
    pull_requests: &'a [workspace::KwtPullRequestItem],
    query: &str,
) -> Vec<&'a workspace::KwtPullRequestItem> {
    let query = query.trim().to_ascii_lowercase();
    pull_requests
        .iter()
        .filter(|pull_request| {
            query.is_empty()
                || pull_request.number().to_string() == query
                || pull_request.id().to_ascii_lowercase().contains(&query)
                || pull_request.url().to_ascii_lowercase().contains(&query)
                || pull_request.title().to_ascii_lowercase().contains(&query)
                || pull_request.author().to_ascii_lowercase().contains(&query)
                || pull_request
                    .source_branch()
                    .to_ascii_lowercase()
                    .contains(&query)
        })
        .collect()
}

fn pull_request_import_selector(
    pull_requests: &[workspace::KwtPullRequestItem],
    query: &str,
    selected_pull_request: Option<&str>,
) -> Option<String> {
    let query = query.trim();
    if selected_pull_request == Some(query)
        && pull_requests
            .iter()
            .any(|pull_request| pull_request.id() == query)
    {
        return Some(query.to_owned());
    }
    if pull_requests
        .iter()
        .any(|pull_request| pull_request.id() == query)
    {
        return Some(query.to_owned());
    }
    let number = query.strip_prefix('#').unwrap_or(query);
    if let Ok(number) = number.parse::<u64>()
        && number > 0
    {
        return Some(number.to_string());
    }
    ((query.starts_with("https://") || query.starts_with("http://"))
        && !query.chars().any(char::is_whitespace))
    .then(|| query.to_owned())
}

fn visible_kwt_branch_candidates<'a>(
    branches: &'a [workspace::KwtBranchItem],
    branch: &str,
) -> Vec<&'a workspace::KwtBranchItem> {
    const FUZZY_SUGGESTION_LIMIT: usize = 7;

    let query = branch.trim();
    let folded_query = query.to_ascii_lowercase();
    let mut exact = branches
        .iter()
        .filter(|candidate| !query.is_empty() && candidate.name() == query)
        .collect::<Vec<_>>();
    let fuzzy_limit = FUZZY_SUGGESTION_LIMIT.saturating_sub(exact.len());
    exact.extend(
        branches
            .iter()
            .filter(|candidate| candidate.name() != query)
            .filter(|candidate| {
                folded_query.is_empty()
                    || candidate
                        .name()
                        .to_ascii_lowercase()
                        .contains(&folded_query)
                    || candidate
                        .source()
                        .to_ascii_lowercase()
                        .contains(&folded_query)
            })
            .take(fuzzy_limit),
    );
    exact
}

fn can_create_worktree(branch: &str, loaded: bool, loading: bool, submitting: bool) -> bool {
    workspace::is_valid_git_branch_name(branch.trim()) && loaded && !loading && !submitting
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorktreeOpenMode {
    Disabled,
    DirectTmux,
    RepairOrOpen,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct WorktreeOpenContext {
    attach_mode: KwtTmuxAttachMode,
    authority: WorktreeAuthority,
    socket: WorktreeSocket,
    session: WorktreeSessionPresence,
    presentation: WorktreePresentation,
    host: WorktreeHostAccess,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorktreeAuthority {
    Generation,
    Generationless,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorktreeSocket {
    Default,
    Custom,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorktreeSessionPresence {
    Discovered,
    Absent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorktreePresentation {
    ActiveOrRetained,
    Inactive,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorktreeRowPresence {
    Idle,
    Live,
    Active,
}

impl WorktreeRowPresence {
    const fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }

    const fn is_live(self) -> bool {
        !matches!(self, Self::Idle)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorktreeHostAccess {
    Ready { kwt_available: bool },
    Unavailable,
}

const fn worktree_open_mode(context: WorktreeOpenContext) -> WorktreeOpenMode {
    if matches!(context.presentation, WorktreePresentation::ActiveOrRetained) {
        return WorktreeOpenMode::DirectTmux;
    }
    let WorktreeHostAccess::Ready { kwt_available } = context.host else {
        return WorktreeOpenMode::Disabled;
    };
    if matches!(context.authority, WorktreeAuthority::Generation) && kwt_available {
        WorktreeOpenMode::RepairOrOpen
    } else if (matches!(context.attach_mode, KwtTmuxAttachMode::Direct)
        && matches!(context.authority, WorktreeAuthority::Generation)
        && (matches!(context.socket, WorktreeSocket::Custom)
            || matches!(context.session, WorktreeSessionPresence::Discovered)))
        || (matches!(context.authority, WorktreeAuthority::Generationless)
            && matches!(context.session, WorktreeSessionPresence::Discovered))
    {
        WorktreeOpenMode::DirectTmux
    } else {
        WorktreeOpenMode::Disabled
    }
}

fn worktree_row_open_mode(
    host: &HostItem,
    worktree: &workspace::WorktreeItem,
    retained: bool,
) -> WorktreeOpenMode {
    let has_generation = worktree.generation().is_some();
    let host_can_attach = host.accepts_session_actions();
    let authority = if has_generation {
        WorktreeAuthority::Generation
    } else {
        WorktreeAuthority::Generationless
    };
    let socket = if worktree.tmux_socket_name().is_some() {
        WorktreeSocket::Custom
    } else {
        WorktreeSocket::Default
    };
    let session = if worktree.session_available() {
        WorktreeSessionPresence::Discovered
    } else {
        WorktreeSessionPresence::Absent
    };
    let endpoint_is_resolved = match worktree.tmux_attach_mode() {
        KwtTmuxAttachMode::Protected => worktree
            .tmux_socket_name()
            .is_some_and(|socket| !socket.is_empty()),
        KwtTmuxAttachMode::Direct => {
            !host.is_ssh() || matches!(worktree.tmux_socket_name(), None | Some("kwt"))
        }
    };
    if endpoint_is_resolved
        && (!host.is_ssh() || worktree.session_available() || retained || host.kwt_available())
    {
        worktree_open_mode(WorktreeOpenContext {
            attach_mode: worktree.tmux_attach_mode(),
            authority,
            socket,
            session,
            presentation: if retained {
                WorktreePresentation::ActiveOrRetained
            } else {
                WorktreePresentation::Inactive
            },
            host: if host_can_attach {
                WorktreeHostAccess::Ready {
                    kwt_available: host.kwt_available(),
                }
            } else {
                WorktreeHostAccess::Unavailable
            },
        })
    } else {
        WorktreeOpenMode::Disabled
    }
}

fn can_kill_worktree(host: &HostItem, worktree: &workspace::WorktreeItem, presented: bool) -> bool {
    if host.is_ssh() && worktree.tmux_attach_mode() == KwtTmuxAttachMode::Protected {
        return host.accepts_session_actions()
            && presented
            && worktree
                .tmux_socket_name()
                .is_some_and(|socket| !socket.is_empty());
    }
    let endpoint_is_resolved = (!host.is_ssh()
        || (worktree.tmux_attach_mode() != KwtTmuxAttachMode::Protected
            && matches!(worktree.tmux_socket_name(), None | Some("kwt"))))
        && (worktree.tmux_attach_mode() != KwtTmuxAttachMode::Protected
            || worktree.tmux_socket_name().is_some());
    endpoint_is_resolved
        && host.accepts_session_actions()
        && if host.is_ssh() {
            worktree.session_available()
        } else if worktree.tmux_socket_name().is_some() {
            worktree.generation().is_some()
        } else {
            worktree.session_available()
        }
}

const fn can_open_directory_workspace(
    is_presented: bool,
    attach_mode: KwtTmuxAttachMode,
    socket: WorktreeSocket,
    session_available: bool,
    kwt_open_available: bool,
) -> bool {
    matches!(attach_mode, KwtTmuxAttachMode::Direct)
        && (is_presented
            || (matches!(socket, WorktreeSocket::Default) && session_available)
            || kwt_open_available)
}

fn directory_row_can_open(
    host: &HostItem,
    workspace: &workspace::DirectoryWorkspaceItem,
    is_presented: bool,
) -> bool {
    let host_can_attach = host.accepts_session_actions();
    let supported = !host.is_ssh()
        || (workspace.tmux_attach_mode() == KwtTmuxAttachMode::Direct
            && matches!(workspace.tmux_socket_name(), None | Some("kwt")));
    supported
        && ((host.is_ssh() && workspace.session_available() && host_can_attach)
            || can_open_directory_workspace(
                is_presented,
                workspace.tmux_attach_mode(),
                if workspace.tmux_socket_name().is_some() {
                    WorktreeSocket::Custom
                } else {
                    WorktreeSocket::Default
                },
                workspace.session_available() && host_can_attach,
                host.kwt_available() && host_can_attach,
            ))
}

const fn can_kill_directory_workspace(
    host_can_attach: bool,
    attach_mode: KwtTmuxAttachMode,
    socket: WorktreeSocket,
    session_available: bool,
) -> bool {
    host_can_attach
        && session_available
        && (matches!(attach_mode, KwtTmuxAttachMode::Direct)
            || matches!(socket, WorktreeSocket::Custom))
}

fn owns_created_worktree_navigation(
    pending: Option<u64>,
    event_generation: u64,
    workspace_generation_is_current: bool,
    dialog_project_path: Option<&str>,
    created_project_path: &str,
) -> bool {
    pending == Some(event_generation)
        && workspace_generation_is_current
        && dialog_project_path.is_none_or(|path| path == created_project_path)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct WheelBatch {
    input: MouseInput,
    remaining: u32,
}

#[derive(Clone, Copy, Debug)]
struct TerminalMetrics {
    cell_width: f32,
    line_height: f32,
}

#[derive(Default)]
struct TerminalPointer {
    pressed: [bool; 3],
    last_cell: Option<(usize, usize)>,
}

#[derive(Default)]
struct TerminalKeyboard {
    pressed: HashMap<TerminalKeyIdentity, KeyInput>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum TerminalKeyIdentity {
    Layout(u16),
    Logical(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LayoutKey {
    virtual_key: u16,
    unshifted: Option<char>,
    shifted: Option<char>,
    shift_required: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CanonicalTerminalKey {
    identity: TerminalKeyIdentity,
    modifiers: InputModifiers,
    layout: Option<LayoutKey>,
}

impl TerminalKeyboard {
    fn reserved_releases(&self) -> usize {
        self.pressed.len()
    }

    fn reservations_after_press(&self, key: &TerminalKeyIdentity) -> usize {
        self.pressed.len() + usize::from(!self.pressed.contains_key(key))
    }

    fn accepts(&self, key: &TerminalKeyIdentity, event: InputKeyEvent) -> bool {
        event == InputKeyEvent::Press || self.pressed.contains_key(key)
    }

    fn input_for(
        &self,
        key: &TerminalKeyIdentity,
        event: InputKeyEvent,
        modifiers: InputModifiers,
    ) -> Option<KeyInput> {
        self.pressed.get(key).cloned().map(|mut input| {
            match &mut input {
                KeyInput::Text {
                    modifiers: input_modifiers,
                    ..
                }
                | KeyInput::Named {
                    modifiers: input_modifiers,
                    ..
                } => *input_modifiers = modifiers,
                KeyInput::Paste(_) => {}
            }
            input.with_event(event)
        })
    }

    fn finish_accepted(
        &mut self,
        key: &TerminalKeyIdentity,
        pressed_input: Option<KeyInput>,
        event: InputKeyEvent,
    ) {
        match event {
            InputKeyEvent::Press => {
                self.pressed.insert(
                    key.clone(),
                    pressed_input.expect("accepted press retains its input"),
                );
            }
            InputKeyEvent::Release => {
                self.pressed.remove(key);
            }
            InputKeyEvent::Repeat => {}
        }
    }
}

impl TerminalPointer {
    fn press(&mut self, button: MouseButton, cell: (usize, usize)) {
        self.pressed[mouse_button_index(button)] = true;
        self.last_cell = Some(cell);
    }

    fn observe(&mut self, cell: Option<(usize, usize)>) -> Option<(usize, usize)> {
        if cell.is_some() {
            self.last_cell = cell;
        }
        cell
    }

    fn release_cell(
        &mut self,
        button: MouseButton,
        cell: Option<(usize, usize)>,
    ) -> Option<(usize, usize)> {
        if !self.pressed[mouse_button_index(button)] {
            return None;
        }
        if cell.is_some() {
            self.last_cell = cell;
        }
        cell.or(self.last_cell)
    }

    fn finish_release(&mut self, button: MouseButton) {
        self.pressed[mouse_button_index(button)] = false;
    }
}

enum PendingUiInput {
    Key(KeyInput),
    Mouse(MouseInput),
    CopySelection,
    Wheel(WheelBatch),
    ClipboardResponse(u64, Vec<u8>),
    Resize(TerminalResize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TerminalResize {
    columns: usize,
    rows: usize,
    pixel_width: u16,
    pixel_height: u16,
}

struct QueuedUiInput {
    presentation_id: u64,
    input: PendingUiInput,
    bytes: usize,
    accepted_after_refusal: Option<u64>,
}

#[derive(Default)]
struct InputRefusal {
    generation: u64,
    pending: bool,
}

impl InputRefusal {
    fn refuse(&mut self) {
        self.generation = self.generation.checked_add(1).unwrap_or(1);
        self.pending = true;
    }

    const fn acceptance_marker(&self) -> Option<u64> {
        if self.pending {
            Some(self.generation)
        } else {
            None
        }
    }

    fn delivered(&mut self, marker: Option<u64>) -> bool {
        if self.pending && marker == Some(self.generation) {
            self.pending = false;
            true
        } else {
            false
        }
    }

    const fn is_pending(&self) -> bool {
        self.pending
    }
}

impl PendingUiInput {
    fn byte_len(&self) -> usize {
        match self {
            Self::Key(KeyInput::Text { text, .. } | KeyInput::Paste(text)) => text.len(),
            Self::ClipboardResponse(_, bytes) => bytes.len(),
            Self::Key(KeyInput::Named { .. })
            | Self::CopySelection
            | Self::Mouse(_)
            | Self::Wheel(_)
            | Self::Resize(_) => 0,
        }
    }

    const fn counts_toward_input_capacity(&self) -> bool {
        !matches!(self, Self::Resize(_))
    }

    fn is_balancing_release(&self) -> bool {
        matches!(
            self,
            Self::Key(
                KeyInput::Text {
                    event: InputKeyEvent::Release,
                    ..
                } | KeyInput::Named {
                    event: InputKeyEvent::Release,
                    ..
                }
            ) | Self::Mouse(MouseInput {
                action: MouseAction::Release(_),
                ..
            })
        )
    }
}

fn input_queue_has_capacity(
    input: &PendingUiInput,
    pending_items: usize,
    pending_bytes: usize,
    input_bytes: usize,
    reserved_key_releases: usize,
) -> bool {
    if !input.counts_toward_input_capacity() {
        return true;
    }
    let balancing_release = input.is_balancing_release();
    let item_capacity = if balancing_release {
        UI_INPUT_CAPACITY
    } else {
        UI_INPUT_CAPACITY.saturating_sub(MOUSE_RELEASE_RESERVE + reserved_key_releases)
    };
    pending_items < item_capacity
        && (balancing_release
            || pending_bytes.saturating_add(input_bytes) <= UI_INPUT_BYTE_CAPACITY)
}

impl RootView {
    #[must_use]
    pub fn new(
        status: PortStatus,
        workspace: Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::start_ui_polling(cx);
        Self::attach_window_observers(window, cx);

        let appearance = workspace.snapshot().appearance().clone();
        let terminal_metrics = measure_terminal_metrics(window, &appearance);
        let session_restore = workspace
            .saved_session_restore()
            .map(SessionRestoreUi::Pending);
        let mut view = Self {
            status,
            workspace,
            focus: cx.focus_handle(),
            create_focus: cx.focus_handle(),
            project_focus: cx.focus_handle(),
            settings_focus: cx.focus_handle(),
            palette_focus: cx.focus_handle(),
            pane_find_focus: cx.focus_handle(),
            pane_find: pane_find::Controller::default(),
            palette: None,
            observed_keyboard: None,
            keyboard_bindings: Vec::new(),
            hooks_focus: cx.focus_handle(),
            host_settings_scroll: gpui::ScrollHandle::new(),
            ssh_prompt_focus: cx.focus_handle(),
            kill_focus: cx.focus_handle(),
            quit_focus: cx.focus_handle(),
            diagnostic: None,
            terminal_notice: TransientNotice::default(),
            observed_presentation_id: None,
            observed_revision: u64::MAX,
            observed_surface_generation: u64::MAX,
            observed_surface_identity: None,
            paint_cache: SurfacePaintCache::default(),
            rex_paint: HashMap::new(),
            rex_dimensions: (800.0, 600.0),
            rex_close: None,
            rex_rename: None,
            rex_tab_menu: None,
            saved_tmux_dismiss: None,
            quit_confirmation: QuitConfirmationState::Idle,
            resize_after_open: false,
            session_restore,
            rex_drag: None,
            terminal_metrics,
            measured_font: (appearance.font_family().to_owned(), appearance.font_size()),
            pending_input: VecDeque::new(),
            pending_input_bytes: 0,
            input_refusal: InputRefusal::default(),
            wheel_remainder: 0.0,
            keyboard: TerminalKeyboard::default(),
            pointer: TerminalPointer::default(),
            links: terminal_links::TerminalLinks::default(),
            sidebar_visible: true,
            collapsed_hosts: HashSet::new(),
            sidebar_menu: None,
            sidebar_menu_selected: None,
            sidebar_menu_focus: cx.focus_handle(),
            sidebar_preview_revision: 0,
            new_session: None,
            renaming_session: None,
            project_dialog: None,
            kwt_trust_notice: None,
            kwt_trust_focus: cx.focus_handle(),
            directory_browser: kwt_directories::BrowserState::default(),
            directory_menu: None,
            settings_dialog: None,
            cached_monospace_fonts: None,
            ssh_prompts: VecDeque::new(),
            pending_worktree_navigation: None,
            session_action_menu: None,
            t3: t3_ui::T3UiState::default(),
            t3_finder_focus: cx.focus_handle(),
            t3_new_thread_focus: cx.focus_handle(),
            t3_menu_focus: cx.focus_handle(),
            #[cfg(windows)]
            t3_views: t3_webview::T3WebViews::default(),
            #[cfg(windows)]
            t3_pending_view: None,
            restore_focus: false,
        };
        Self::observe_shortcut_recording(window, cx);
        view.resize_for_window(window);
        window.focus(&view.focus, cx);
        view
    }

    fn attach_window_observers(window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_bounds(window, |view, window, cx| {
            view.resize_for_window(window);
            if let Some(frame) =
                window_frame::frame_to_save(window.window_bounds(), window.is_fullscreen())
            {
                view.workspace.record_window_frame(frame);
            }
            cx.notify();
        })
        .detach();

        cx.observe_window_activation(window, |view, window, _cx| {
            let active = window.is_window_active();
            view.workspace.set_inventory_polling_enabled(active);
            view.workspace.set_window_focused(active);
        })
        .detach();

        cx.on_next_frame(window, |view, window, cx| {
            let active = window.is_window_active();
            view.workspace.set_inventory_polling_enabled(active);
            view.workspace.set_window_focused(active);
            if let Err(error) = view.workspace.connect_enabled_hosts() {
                view.diagnostic = Some(error.to_string());
            }
            if let Err(error) = view.workspace.start_inventory_cadence() {
                view.diagnostic = Some(error.to_string());
            }
            view.workspace.maybe_start_startup_update_check();
            cx.notify();
        });
    }

    fn start_ui_polling(cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                if view
                    .update(cx, |view, cx| {
                        let scope_changed = view.sync_terminal_scope();
                        let handled = view.handle_events(cx);
                        let reopened = view.step_session_restore();
                        let hooks = view.poll_agent_hooks() || view.poll_agents_overview();
                        let t3 = view.poll_t3_events(cx);
                        let flushed = view.flush_pending_input();
                        let notice_expired = view.terminal_notice.expire(Instant::now());
                        if scope_changed
                            || handled
                            || reopened
                            || hooks
                            || t3
                            || flushed
                            || notice_expired
                            || view.poll_changed()
                        {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    #[must_use]
    pub fn headline(&self) -> String {
        headline_text(&self.status)
    }

    fn attach(
        &mut self,
        selection: &SessionSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        self.dismiss_t3_view();
        if let Err(error) = self.workspace.attach(selection) {
            self.diagnostic = Some(error.to_string());
        } else {
            self.diagnostic = None;
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn select_session(
        &mut self,
        selection: &SessionSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        self.dismiss_t3_view();
        if let Err(error) = self.workspace.select_host(selection.host_id()) {
            self.diagnostic = Some(error.to_string());
            cx.notify();
            return;
        }
        let snapshot = self.workspace.snapshot();
        if snapshot
            .active_selection()
            .cloned()
            .or_else(|| active_session_selection(snapshot.content()))
            .as_ref()
            == Some(selection)
            && !matches!(
                selection.kind(),
                workspace::SessionKind::Rex | workspace::SessionKind::HerdrCore
            )
        {
            if matches!(snapshot.content(), WorkspaceContent::Terminal { .. }) {
                window.focus(&self.focus, cx);
            }
            return;
        }

        let switching = matches!(
            snapshot.content(),
            WorkspaceContent::Attaching { .. } | WorkspaceContent::Terminal { .. }
        );
        let result = if switching {
            self.workspace.switch_session(selection)
        } else {
            self.workspace.attach(selection)
        };
        if let Err(error) = result {
            self.diagnostic = Some(error.to_string());
        } else {
            self.diagnostic = None;
            self.observed_presentation_id = None;
            self.clear_terminal_input();
            self.paint_cache.clear();
            self.resize_for_window(window);
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn select_worktree(
        &mut self,
        target: &WorktreeOpenTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        self.dismiss_t3_view();
        let result = self.open_worktree(target);
        if let Err(error) = result {
            self.diagnostic = Some(error.to_string());
        } else {
            self.diagnostic = None;
            self.observed_presentation_id = None;
            self.clear_terminal_input();
            self.paint_cache.clear();
            self.resize_for_window(window);
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Open a session that came back on its own: one kwt just rebuilt, or
    /// the one the window showed when the app last quit. It replaces the
    /// terminal on screen the way a sidebar click would.
    fn open_restored_session(&mut self, selection: &SessionSelection) {
        #[cfg(windows)]
        self.dismiss_t3_view();
        let switching = matches!(
            self.workspace.snapshot().content(),
            WorkspaceContent::Attaching { .. } | WorkspaceContent::Terminal { .. }
        );
        let result = self
            .workspace
            .select_host(selection.host_id())
            .and_then(|()| {
                if switching {
                    self.workspace.switch_session(selection)
                } else {
                    self.workspace.attach(selection)
                }
            });
        if let Err(error) = result {
            self.diagnostic = Some(error.to_string());
        } else {
            self.diagnostic = None;
            self.observed_presentation_id = None;
            self.clear_terminal_input();
            self.paint_cache.clear();
            self.restore_focus = true;
            self.resize_after_open = true;
        }
    }

    /// Open a relaunch-restored session through the attach-only restore path.
    fn open_relaunch_session(
        &mut self,
        pending: workspace::PendingSessionRestore,
        selection: &SessionSelection,
    ) {
        #[cfg(windows)]
        self.dismiss_t3_view();
        let result = self
            .workspace
            .select_host(selection.host_id())
            .and_then(|()| self.workspace.attach_restored(selection));
        if let Err(error) = result {
            self.diagnostic = Some(error.to_string());
            self.session_restore = Some(SessionRestoreUi::Expired(
                self.workspace
                    .begin_attaching_restore(pending, selection.clone())
                    .into_expired(workspace::RestoreExpiryReason::Failed),
            ));
        } else {
            self.diagnostic = None;
            self.observed_presentation_id = None;
            self.clear_terminal_input();
            self.paint_cache.clear();
            self.restore_focus = true;
            self.resize_after_open = true;
            self.session_restore = Some(SessionRestoreUi::Attaching(
                self.workspace
                    .begin_attaching_restore(pending, selection.clone()),
            ));
        }
    }

    /// Reopen the session the window showed when the app last quit once its
    /// host lists it as running. Any navigation before then cancels it.
    fn step_session_restore(&mut self) -> bool {
        let mut snapshot = self.workspace.snapshot();
        if matches!(self.session_restore, Some(SessionRestoreUi::Pending(_))) {
            let Some(SessionRestoreUi::Pending(mut pending)) = self.session_restore.take() else {
                return false;
            };
            if !self.workspace.session_restore_is_current(&mut pending) {
                return true;
            }
            return match pending.step(snapshot.hosts(), Instant::now()) {
                workspace::RestoreStep::Wait => {
                    self.session_restore = Some(SessionRestoreUi::Pending(pending));
                    false
                }
                workspace::RestoreStep::GiveUp => true,
                workspace::RestoreStep::Expired(reason) => {
                    self.session_restore =
                        Some(SessionRestoreUi::Expired(pending.into_expired(reason)));
                    true
                }
                workspace::RestoreStep::Open(selection) => {
                    self.open_relaunch_session(pending, &selection);
                    true
                }
            };
        }
        reconcile_restore_state_for_snapshot(
            &self.workspace,
            &mut self.session_restore,
            &mut self.diagnostic,
            &mut snapshot,
            true,
        )
    }

    fn retry_session_restore(&mut self, cx: &mut Context<Self>) {
        let mut next = match self.session_restore.take() {
            Some(SessionRestoreUi::Pending(pending)) => {
                self.workspace.retry_pending_restore(&pending)
            }
            Some(SessionRestoreUi::Expired(expired)) => {
                self.workspace.retry_session_restore(&expired)
            }
            other => {
                self.session_restore = other;
                return;
            }
        };
        let host_id = next.host_id().to_owned();
        let snapshot = self.workspace.snapshot();
        match next.step(snapshot.hosts(), Instant::now()) {
            workspace::RestoreStep::Open(selection) => {
                self.open_relaunch_session(next, &selection);
                cx.notify();
            }
            workspace::RestoreStep::GiveUp => {
                cx.notify();
            }
            workspace::RestoreStep::Wait | workspace::RestoreStep::Expired(_) => {
                self.session_restore = Some(SessionRestoreUi::Pending(next));
                self.connect_host(&host_id, cx);
            }
        }
    }

    fn dismiss_session_restore(&mut self, cx: &mut Context<Self>) {
        if dismiss_session_restore_state(&self.workspace, &mut self.session_restore) {
            cx.notify();
        }
    }

    fn open_worktree(&self, target: &WorktreeOpenTarget) -> Result<(), workspace::WorkspaceError> {
        self.workspace.select_host(&target.host_id)?;
        self.workspace.open_kwt_worktree(
            &target.host_id,
            &target.endpoint,
            &target.repository,
            &target.project_path,
            &target.registration_fingerprint,
            &target.worktree_path,
            target.generation.as_deref(),
            &target.session_name,
            target.tmux_socket_name.as_deref(),
            target.tmux_attach_mode,
        )
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.workspace.refresh() {
            self.diagnostic = Some(error.to_string());
        } else {
            self.diagnostic = None;
        }
        cx.notify();
    }

    fn connect_host(&mut self, host_id: &str, cx: &mut Context<Self>) {
        if let Err(error) = self.workspace.connect_host(host_id) {
            self.diagnostic = Some(error.to_string());
        } else {
            self.diagnostic = None;
            self.trigger_host_t3_refresh(host_id);
        }
        cx.notify();
    }

    fn cancel_host_connection(&mut self, host_id: &str, cx: &mut Context<Self>) {
        if self.workspace.cancel_host_connection(host_id) {
            let mut retained = VecDeque::with_capacity(self.ssh_prompts.len());
            while let Some(prompt) = self.ssh_prompts.pop_front() {
                if prompt.request.host_id() == host_id {
                    prompt.request.respond(None);
                } else {
                    retained.push_back(prompt);
                }
            }
            self.ssh_prompts = retained;
            self.diagnostic = None;
        }
        cx.notify();
    }

    fn ensure_appearance_font_families(&mut self, cx: &Context<Self>) {
        let Some(dialog) = &mut self.settings_dialog else {
            return;
        };
        if dialog.appearance_editor.font_families_loaded {
            return;
        }
        let discovered = self
            .cached_monospace_fonts
            .get_or_insert_with(|| discover_monospace_font_families(cx));
        dialog.appearance_editor.font_families =
            merge_configured_font_family(discovered, &dialog.appearance_editor.draft.font_family);
        dialog.appearance_editor.font_families_loaded = true;
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hosts = self.workspace.configured_ssh_hosts();
        let appearance = self.workspace.configured_appearance();
        let terminal = self.workspace.configured_terminal_settings();
        let font_families = self
            .cached_monospace_fonts
            .as_deref()
            .map_or_default(|discovered| {
                merge_configured_font_family(discovered, &appearance.font_family)
            });
        self.settings_dialog = Some(SettingsDialog::new(
            &hosts,
            appearance,
            terminal,
            font_families,
        ));
        if let Some(dialog) = &mut self.settings_dialog {
            if let Some(local) = self
                .workspace
                .snapshot()
                .hosts()
                .iter()
                .find(|host| !host.is_ssh())
            {
                dialog.selected_host_id = Some(local.id().to_owned());
                dialog.host_editor = None;
            }
            dialog.worktrees_editor = worktrees_settings::Editor::new(
                &self.workspace.configured_sidebar().hidden_session_patterns,
            );
            dialog.t3_editor = t3_settings::Editor::default();
            dialog.agents_editor = agents_settings::Editor::default();
            dialog.integrations_editor =
                integrations_settings::Editor::new(self.workspace.configured_exe_accounts());
            dialog.wsl_editor =
                wsl_settings::WslEditor::new(self.workspace.configured_wsl_settings());
            dialog.local_editor =
                wsl_settings::LocalEditor::new(self.workspace.configured_local_settings());
        }
        self.session_action_menu = None;
        self.sidebar_menu = None;
        self.directory_menu = None;
        self.kwt_trust_notice = None;
        self.t3.finder = None;
        self.t3.new_thread = None;
        self.t3.action_menu = None;
        window.focus(&self.settings_focus, cx);
        cx.notify();
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_dialog = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn select_ssh_host(
        &mut self,
        host: &ConfiguredSshHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.host_settings_scroll
            .set_offset(gpui::point(px(0.0), px(0.0)));
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.sidebar_focus = None;
            dialog.selected_host_id = Some(host.id().to_owned());
            dialog.host_editor = Some(SshHostEditor::new(Some(host)));
            dialog.pending_remove = None;
            dialog.error = None;
        }
        window.focus(&self.settings_focus, cx);
        cx.notify();
    }

    fn open_add_ssh_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.pane = SettingsPane::Hosts;
        }
        self.add_ssh_host(window, cx);
    }

    fn add_ssh_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.sidebar_focus = None;
            dialog.selected_host_id = None;
            dialog.host_editor = Some(SshHostEditor::new(None));
            dialog.pending_remove = None;
            dialog.error = None;
        }
        window.focus(&self.settings_focus, cx);
        cx.notify();
    }

    fn save_ssh_host(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.host_editor.as_ref())
        else {
            return;
        };
        let original_id = editor.original_id.clone();
        let draft = editor.draft.clone();
        match self.workspace.save_ssh_host(original_id.as_deref(), &draft) {
            Ok(id) => {
                if let Err(error) = self.workspace.start_inventory_cadence() {
                    self.diagnostic = Some(error.to_string());
                }

                let saved = self
                    .workspace
                    .configured_ssh_hosts()
                    .into_iter()
                    .find(|host| host.id() == id);
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.selected_host_id = Some(id);
                    dialog.host_editor = saved
                        .as_ref()
                        .map(|host| SshHostEditor::new(Some(host)))
                        .or_else(|| {
                            Some(SshHostEditor {
                                original_id: dialog.selected_host_id.clone(),
                                draft,
                                field: SshField::Name,
                                error: None,
                            })
                        });
                    dialog.error = None;
                }
            }
            Err(error) => {
                if let Some(editor) = self
                    .settings_dialog
                    .as_mut()
                    .and_then(|dialog| dialog.host_editor.as_mut())
                {
                    editor.error = Some(error.to_string());
                }
            }
        }
        cx.notify();
    }

    fn persist_appearance(
        &mut self,
        draft: &AppearanceSettingsDraft,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !appearance_draft_is_persistable(draft) {
            if let Some(dialog) = &mut self.settings_dialog {
                dialog.appearance_editor.error = None;
            }
            cx.notify();
            return;
        }
        match self.workspace.save_appearance(draft) {
            Ok(()) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.appearance_editor.error = None;
                }
                let appearance = self.workspace.snapshot().appearance().clone();
                self.sync_terminal_font(window, &appearance);
            }
            Err(error) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.appearance_editor.error = Some(error.to_string());
                }
            }
        }
        cx.notify();
    }

    fn edit_appearance_field(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.to_ascii_lowercase();
        let needs_fonts = !event.is_held
            && matches!(key.as_str(), "up" | "down" | "left" | "right")
            && self.settings_dialog.as_ref().is_some_and(|dialog| {
                dialog.appearance_editor.field == AppearanceField::FontFamily
            });
        if needs_fonts {
            self.ensure_appearance_font_families(cx);
        }
        let Some(editor) = self
            .settings_dialog
            .as_mut()
            .map(|dialog| &mut dialog.appearance_editor)
        else {
            return;
        };
        editor.error = None;
        if !event.is_held && matches!(key.as_str(), "up" | "down" | "left" | "right") {
            let reverse = matches!(key.as_str(), "up" | "left");
            match editor.field {
                AppearanceField::Theme => {
                    let current = TerminalTheme::ALL
                        .iter()
                        .position(|theme| *theme == editor.draft.theme)
                        .unwrap_or_default();
                    let offset = if reverse {
                        TerminalTheme::ALL.len() - 1
                    } else {
                        1
                    };
                    editor.draft.theme =
                        TerminalTheme::ALL[(current + offset) % TerminalTheme::ALL.len()];
                }
                AppearanceField::FontFamily if !editor.font_families.is_empty() => {
                    let current = editor
                        .font_families
                        .iter()
                        .position(|family| family == &editor.draft.font_family)
                        .unwrap_or_default();
                    let offset = if reverse {
                        editor.font_families.len() - 1
                    } else {
                        1
                    };
                    editor.draft.font_family = editor.font_families
                        [(current + offset) % editor.font_families.len()]
                    .clone();
                }
                AppearanceField::FontSize => {
                    let current = TERMINAL_FONT_SIZES
                        .iter()
                        .position(|size| size.to_string() == editor.draft.font_size)
                        .unwrap_or_default();
                    let offset = if reverse {
                        TERMINAL_FONT_SIZES.len() - 1
                    } else {
                        1
                    };
                    editor.draft.font_size = TERMINAL_FONT_SIZES
                        [(current + offset) % TERMINAL_FONT_SIZES.len()]
                    .to_string();
                }
                _ => {}
            }
            editor.open_picker = None;
            let draft = editor.draft.clone();
            self.persist_appearance(&draft, window, cx);
            cx.stop_propagation();
            return;
        }
        if editor.draft.theme != TerminalTheme::Custom {
            return;
        }
        let Some(value) = appearance_draft_field_mut(&mut editor.draft, editor.field) else {
            return;
        };
        if is_paste_shortcut(&event.keystroke) {
            if !event.is_held
                && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
            {
                append_non_control_characters(value, &text, SETTINGS_FIELD_CHARACTER_LIMIT);
            }
        } else if key == "backspace" {
            value.pop();
        } else if let Some(text) = dialog_text(&event.keystroke) {
            append_non_control_characters(value, text, SETTINGS_FIELD_CHARACTER_LIMIT);
        }
        let draft = editor.draft.clone();
        self.persist_appearance(&draft, window, cx);
        cx.stop_propagation();
    }

    fn persist_terminal_settings(&mut self, draft: TerminalSettingsDraft, cx: &mut Context<Self>) {
        match self.workspace.save_terminal_settings(&draft) {
            Ok(()) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.terminal_editor.error = None;
                }
            }
            Err(error) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.terminal_editor.error = Some(error.to_string());
                }
            }
        }
        cx.notify();
    }

    fn edit_terminal_field(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.is_held {
            return;
        }
        let key = event.keystroke.key.to_ascii_lowercase();
        let Some(editor) = self
            .settings_dialog
            .as_mut()
            .map(|dialog| &mut dialog.terminal_editor)
        else {
            return;
        };
        let activate = matches!(key.as_str(), "enter" | "space");
        let arrows = matches!(key.as_str(), "up" | "down" | "left" | "right");
        let changed = match editor.field {
            TerminalField::CursorStyle if activate || arrows => {
                let current = CursorStyle::ALL
                    .iter()
                    .position(|style| *style == editor.draft.cursor_style)
                    .unwrap_or_default();
                let reverse = matches!(key.as_str(), "up" | "left");
                let offset = if reverse {
                    CursorStyle::ALL.len() - 1
                } else {
                    1
                };
                editor.draft.cursor_style =
                    CursorStyle::ALL[(current + offset) % CursorStyle::ALL.len()];
                true
            }
            TerminalField::ShellIntegrationCursor if activate => {
                editor.draft.allow_shell_integration_cursor =
                    !editor.draft.allow_shell_integration_cursor;
                true
            }
            TerminalField::HideMouseWhileTyping if activate => {
                editor.draft.hide_mouse_while_typing = !editor.draft.hide_mouse_while_typing;
                true
            }
            TerminalField::RemoteClipboardWrite if activate => {
                editor.draft.allow_remote_clipboard_write =
                    !editor.draft.allow_remote_clipboard_write;
                true
            }
            TerminalField::CopyOnSelect if activate => {
                editor.draft.copy_on_select = !editor.draft.copy_on_select;
                true
            }
            TerminalField::ConfirmBeforeQuitting if activate => {
                editor.draft.confirm_before_quitting = !editor.draft.confirm_before_quitting;
                true
            }
            _ => false,
        };
        if changed {
            let draft = editor.draft;
            self.persist_terminal_settings(draft, cx);
            cx.stop_propagation();
        }
    }

    fn remove_ssh_host(&mut self, cx: &mut Context<Self>) {
        let Some(host) = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.pending_remove.clone())
        else {
            return;
        };
        match self.workspace.remove_ssh_host(host.id()) {
            Ok(()) => {
                let hosts = self.workspace.configured_ssh_hosts();
                let replacement = hosts.first();
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.selected_host_id = replacement.map(|host| host.id().to_owned());
                    dialog.host_editor = replacement.map(|host| SshHostEditor::new(Some(host)));
                    dialog.pending_remove = None;
                    dialog.error = None;
                }
            }
            Err(error) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.error = Some(error.to_string());
                }
            }
        }
        cx.notify();
    }

    fn cancel_ssh_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = self.ssh_prompts.pop_front() {
            self.workspace.cancel_ssh_prompt(&prompt.request);
        }
        self.focus_after_ssh_prompt(window, cx);
        cx.notify();
    }

    fn submit_ssh_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.ssh_prompts.pop_front() else {
            return;
        };
        let response = if prompt.request.sensitive() {
            prompt.value
        } else {
            "yes".to_owned()
        };
        prompt.request.respond(Some(response));
        self.focus_after_ssh_prompt(window, cx);
        cx.notify();
    }

    fn focus_after_ssh_prompt(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ssh_prompts.is_empty() {
            window.focus(
                if self.settings_dialog.is_some() {
                    &self.settings_focus
                } else {
                    &self.focus
                },
                cx,
            );
        } else {
            window.focus(&self.ssh_prompt_focus, cx);
        }
    }

    #[allow(clippy::too_many_lines)] // Keyboard dispatch across all seven Settings panes.
    fn on_settings_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.record_shortcut(event, cx) {
            cx.stop_propagation();
            return;
        }
        let key = event.keystroke.key.to_ascii_lowercase();
        let pane = self
            .settings_dialog
            .as_ref()
            .map_or(SettingsPane::Appearance, |dialog| dialog.pane);
        let detail_pane = self
            .settings_dialog
            .as_ref()
            .and_then(focused_settings_detail);
        if key == "escape" && !event.is_held {
            if self
                .settings_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.pending_remove.is_some())
            {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.pending_remove = None;
                    dialog.error = None;
                }
                cx.notify();
            } else {
                self.close_settings(window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if matches!(key.as_str(), "enter" | "space")
            && !event.is_held
            && self
                .settings_dialog
                .as_mut()
                .is_some_and(activate_settings_sidebar_pane)
        {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if detail_pane == Some(SettingsPane::Keyboard) && key != "tab" {
            self.edit_keyboard_setting(event, cx);
            return;
        }
        if detail_pane == Some(SettingsPane::T3Code) && key != "tab" {
            self.edit_t3_code_setting(event, cx);
            return;
        }
        if detail_pane == Some(SettingsPane::Worktrees) && key != "tab" {
            self.edit_worktree_patterns(event, cx);
            return;
        }
        if detail_pane == Some(SettingsPane::Agents) && key != "tab" {
            self.edit_agents_setting(event, cx);
            return;
        }
        if detail_pane == Some(SettingsPane::Integrations) && key != "tab" {
            self.edit_integrations_setting(event, cx);
            return;
        }
        #[cfg(windows)]
        if detail_pane == Some(SettingsPane::Wsl) && key != "tab" {
            self.edit_wsl_setting(event, cx);
            return;
        }
        #[cfg(not(windows))]
        if detail_pane == Some(SettingsPane::Hosts)
            && key != "tab"
            && self.settings_dialog.as_ref().is_some_and(|dialog| {
                dialog.host_editor.is_none() && dialog.selected_host_id.is_some()
            })
        {
            self.edit_local_host_setting(event, cx);
            return;
        }
        if detail_pane == Some(SettingsPane::Sidebar) && key != "tab" {
            self.edit_sidebar_setting(event, cx);
            return;
        }
        if detail_pane == Some(SettingsPane::About) && key != "tab" {
            self.edit_about_setting(event, cx);
            return;
        }
        if detail_pane == Some(SettingsPane::Terminal)
            && matches!(
                key.as_str(),
                "enter" | "space" | "up" | "down" | "left" | "right"
            )
        {
            self.edit_terminal_field(event, cx);
            return;
        }
        if key == "enter" && !event.is_held {
            if pane == SettingsPane::Appearance {
                cx.stop_propagation();
                return;
            } else if self
                .settings_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.pending_remove.is_some())
            {
                self.remove_ssh_host(cx);
            } else {
                self.save_ssh_host(cx);
            }
            cx.stop_propagation();
            return;
        }
        if key == "tab" {
            self.advance_settings_tab(event.keystroke.modifiers.shift, window, cx);
            cx.stop_propagation();
            return;
        }
        if self
            .settings_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.sidebar_focus.is_some())
        {
            cx.stop_propagation();
            return;
        }
        if pane == SettingsPane::Appearance {
            self.edit_appearance_field(event, window, cx);
            return;
        }
        if pane == SettingsPane::Terminal || pane == SettingsPane::About {
            cx.stop_propagation();
            return;
        }
        self.edit_ssh_field(event, cx);
    }

    fn edit_ssh_field(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_ascii_lowercase();
        let Some(editor) = self
            .settings_dialog
            .as_mut()
            .and_then(|dialog| dialog.host_editor.as_mut())
        else {
            return;
        };
        editor.error = None;
        match editor.field {
            SshField::ForwardAgent => {
                if !event.is_held {
                    if matches!(key.as_str(), "left" | "up") {
                        editor.draft.forward_agent =
                            cycle_ssh_forward_agent(editor.draft.forward_agent, true);
                    } else if matches!(key.as_str(), "right" | "down" | "space") {
                        editor.draft.forward_agent =
                            cycle_ssh_forward_agent(editor.draft.forward_agent, false);
                    }
                }
            }
            SshField::Compression => {
                if !event.is_held
                    && matches!(key.as_str(), "space" | "left" | "right" | "up" | "down")
                {
                    editor.draft.compression = !editor.draft.compression;
                }
            }
            field => {
                let Some(value) = ssh_draft_field_mut(&mut editor.draft, field) else {
                    return;
                };
                if is_paste_shortcut(&event.keystroke) {
                    if !event.is_held
                        && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
                    {
                        append_non_control_characters(value, &text, SETTINGS_FIELD_CHARACTER_LIMIT);
                    }
                } else if key == "backspace" {
                    value.pop();
                } else if let Some(text) = dialog_text(&event.keystroke) {
                    append_non_control_characters(value, text, SETTINGS_FIELD_CHARACTER_LIMIT);
                }
            }
        }
        cx.notify();
        cx.stop_propagation();
    }

    fn on_ssh_prompt_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.to_ascii_lowercase();
        if key == "escape" && !event.is_held {
            self.cancel_ssh_prompt(window, cx);
            cx.stop_propagation();
            return;
        }
        if key == "enter" && !event.is_held {
            self.submit_ssh_prompt(window, cx);
            cx.stop_propagation();
            return;
        }
        let Some(prompt) = self.ssh_prompts.front_mut() else {
            return;
        };
        if !prompt.request.sensitive() {
            cx.stop_propagation();
            return;
        }
        if is_paste_shortcut(&event.keystroke) {
            if !event.is_held
                && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
            {
                append_non_control_characters(&mut prompt.value, &text, SSH_PROMPT_CHARACTER_LIMIT);
            }
        } else if key == "backspace" {
            prompt.value.pop();
        } else if let Some(text) = dialog_text(&event.keystroke) {
            append_non_control_characters(&mut prompt.value, text, SSH_PROMPT_CHARACTER_LIMIT);
        }
        cx.notify();
        cx.stop_propagation();
    }

    fn open_new_session(
        &mut self,
        host_id: &str,
        endpoint: &str,
        kind: NewSessionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_worktree_navigation = None;
        self.new_session = Some(NewSessionDraft {
            host_id: host_id.to_owned(),
            endpoint: endpoint.to_owned(),
            kind,
            name: String::new(),
        });
        self.diagnostic = None;
        window.focus(&self.create_focus, cx);
        cx.notify();
    }

    fn cancel_new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_session = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn open_add_project(
        &mut self,
        host_id: &str,
        endpoint: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_worktree_navigation = None;
        self.directory_menu = None;
        self.project_dialog = Some(ProjectDialog::Add {
            host_id: host_id.to_owned(),
            endpoint: endpoint.to_owned(),
            kind: AddProjectKind::Project,
            path: String::new(),
            picked_path: false,
            operation_id: None,
            submitting: false,
            error: None,
        });
        self.diagnostic = None;
        window.focus(&self.project_focus, cx);
        cx.notify();
    }

    fn browse_for_project(&mut self, cx: &mut Context<Self>) {
        let Some(ProjectDialog::Add {
            kind,
            submitting: false,
            ..
        }) = self.project_dialog.as_ref()
        else {
            return;
        };
        let prompt = match kind {
            AddProjectKind::Project => "Choose project folder",
            AddProjectKind::Directory => "Choose folder",
        };
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |view, cx| {
            let result = selection.await;
            let _ignored = view.update(cx, |view, cx| {
                let Some(ProjectDialog::Add {
                    path,
                    picked_path,
                    submitting: false,
                    error,
                    ..
                }) = &mut view.project_dialog
                else {
                    return;
                };
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(selected) = paths.into_iter().next() {
                            *path = selected.to_string_lossy().into_owned();
                            *picked_path = true;
                            *error = None;
                        }
                    }
                    Ok(Ok(None)) | Err(_) => {}
                    Ok(Err(prompt_error)) => {
                        *error = Some(format!("Could not open the folder browser: {prompt_error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_remove_project(
        &mut self,
        host_id: &str,
        endpoint: &str,
        project: &workspace::ProjectItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_worktree_navigation = None;
        self.project_dialog = Some(ProjectDialog::Remove {
            host_id: host_id.to_owned(),
            endpoint: endpoint.to_owned(),
            name: project.name().to_owned(),
            repository: project.repository().to_owned(),
            path: project.path().to_owned(),
            registration_fingerprint: project.registration_fingerprint().to_owned(),
            operation_id: None,
            submitting: false,
            error: None,
        });
        self.diagnostic = None;
        window.focus(&self.project_focus, cx);
        cx.notify();
    }

    fn open_new_worktree(
        &mut self,
        host_id: &str,
        endpoint: &str,
        project: &workspace::ProjectItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_worktree_navigation = None;
        let result = self.workspace.load_kwt_branches(
            host_id,
            endpoint,
            project.repository(),
            project.path(),
            project.registration_fingerprint(),
        );
        let (operation_id, error) = match result {
            Ok(operation_id) => (Some(operation_id), None),
            Err(error) => (None, Some(error.to_string())),
        };
        self.project_dialog = Some(ProjectDialog::NewWorktree {
            host_id: host_id.to_owned(),
            endpoint: endpoint.to_owned(),
            project_name: project.name().to_owned(),
            repository: project.repository().to_owned(),
            project_path: project.path().to_owned(),
            registration_fingerprint: project.registration_fingerprint().to_owned(),
            branch: String::new(),
            mode: NewWorktreeMode::Branch,
            selected_source: None,
            selected_pull_request: None,
            branches: Vec::new(),
            pull_requests: Vec::new(),
            operation_id,
            loading: operation_id.is_some(),
            loaded: false,
            submitting: false,
            error,
        });
        self.diagnostic = None;
        window.focus(&self.project_focus, cx);
        cx.notify();
    }

    fn open_remove_worktree(
        &mut self,
        mut target: WorktreeRemoveTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_worktree_navigation = None;
        target.force_required = false;
        let result = if let Some(generation) = target.open.generation.as_deref() {
            self.workspace.request_kwt_worktree_removal(
                &target.open.host_id,
                &target.open.endpoint,
                &target.open.repository,
                &target.open.project_path,
                &target.open.registration_fingerprint,
                &target.open.worktree_path,
                generation,
                &target.open.session_name,
                target.open.tmux_socket_name.as_deref(),
                target.open.tmux_attach_mode,
            )
        } else {
            target.authority = None;
            self.project_dialog = Some(ProjectDialog::RemoveWorktree {
                target,
                submitting: false,
                error: Some("Refresh KWT inventory before removing this worktree.".to_owned()),
            });
            self.diagnostic = None;
            window.focus(&self.project_focus, cx);
            cx.notify();
            return;
        };
        target.authority = None;
        let (operation_id, error) = match result {
            Ok(operation_id) => (Some(operation_id), None),
            Err(error) => (None, Some(error.to_string())),
        };
        target.operation_id = operation_id;
        self.project_dialog = Some(ProjectDialog::RemoveWorktree {
            target,
            submitting: false,
            error,
        });
        self.diagnostic = None;
        window.focus(&self.project_focus, cx);
        cx.notify();
    }

    fn switch_new_worktree_mode(&mut self, mode: NewWorktreeMode, cx: &mut Context<Self>) {
        let Some(ProjectDialog::NewWorktree {
            host_id,
            endpoint,
            repository,
            project_path,
            registration_fingerprint,
            mode: current_mode,
            branch,
            selected_source,
            selected_pull_request,
            operation_id,
            loading,
            loaded,
            submitting: false,
            error,
            ..
        }) = &mut self.project_dialog
        else {
            return;
        };
        if *current_mode == mode {
            return;
        }
        if *loading && let Some(active_operation) = operation_id.take() {
            let _cancelled = self.workspace.cancel_kwt_worktree_listing(active_operation);
            *loading = false;
        }
        *current_mode = mode;
        branch.clear();
        *selected_source = None;
        *selected_pull_request = None;
        *error = None;
        let result = match mode {
            NewWorktreeMode::Branch => self.workspace.load_kwt_branches(
                host_id,
                endpoint,
                repository,
                project_path,
                registration_fingerprint,
            ),
            NewWorktreeMode::PullRequest => self.workspace.load_kwt_pull_requests(
                host_id,
                endpoint,
                repository,
                project_path,
                registration_fingerprint,
            ),
        };
        match result {
            Ok(id) => {
                *operation_id = Some(id);
                *loading = true;
                *loaded = false;
            }
            Err(failure) => {
                *operation_id = None;
                *loading = false;
                *loaded = false;
                *error = Some(failure.to_string());
            }
        }
        cx.notify();
    }

    fn cancel_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .project_dialog
            .as_ref()
            .is_some_and(|dialog| match dialog {
                ProjectDialog::Add { submitting, .. }
                | ProjectDialog::Remove { submitting, .. }
                | ProjectDialog::RemoveDirectory { submitting, .. }
                | ProjectDialog::NewWorktree { submitting, .. }
                | ProjectDialog::RemoveWorktree { submitting, .. } => *submitting,
            })
        {
            return;
        }
        if matches!(
            self.project_dialog,
            Some(ProjectDialog::RemoveWorktree { .. })
        ) {
            self.workspace.cancel_kwt_worktree_removal();
        }
        if let Some(ProjectDialog::NewWorktree {
            operation_id: Some(operation_id),
            loading: true,
            ..
        }) = &self.project_dialog
        {
            let _cancelled = self.workspace.cancel_kwt_worktree_listing(*operation_id);
        }
        self.project_dialog = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn set_project_dialog_error(&mut self, message: impl Into<String>) {
        let Some(dialog) = &mut self.project_dialog else {
            return;
        };
        let error = match dialog {
            ProjectDialog::Add { error, .. }
            | ProjectDialog::Remove { error, .. }
            | ProjectDialog::RemoveDirectory { error, .. }
            | ProjectDialog::NewWorktree { error, .. } => error,
            ProjectDialog::RemoveWorktree { target, error, .. } => {
                target.authority = None;
                target.operation_id = None;
                error
            }
        };
        *error = Some(message.into());
    }

    #[allow(
        clippy::too_many_lines,
        reason = "dialog submission keeps one exhaustive mapping from UI state to workspace capabilities"
    )]
    fn submit_project_dialog(&mut self, cx: &mut Context<Self>) {
        enum DialogSubmission {
            Mutation(u64),
            WorktreeNavigation(u64),
            RemoveWorktree,
        }
        if self
            .project_dialog
            .as_ref()
            .is_some_and(has_ambiguous_worktree_source)
        {
            self.set_project_dialog_error("Choose which existing branch to use.");
            cx.notify();
            return;
        }
        if let Some(open) = self.project_dialog.as_ref().and_then(|dialog| {
            let ProjectDialog::RemoveWorktree {
                target,
                submitting: false,
                error: Some(_),
            } = dialog
            else {
                return None;
            };
            target.authority.is_none().then(|| target.open.clone())
        }) {
            let Some(generation) = open.generation.as_deref() else {
                self.set_project_dialog_error(
                    "Refresh KWT inventory before removing this worktree.",
                );
                cx.notify();
                return;
            };
            match self.workspace.request_kwt_worktree_removal(
                &open.host_id,
                &open.endpoint,
                &open.repository,
                &open.project_path,
                &open.registration_fingerprint,
                &open.worktree_path,
                generation,
                &open.session_name,
                open.tmux_socket_name.as_deref(),
                open.tmux_attach_mode,
            ) {
                Ok(operation_id) => {
                    if let Some(ProjectDialog::RemoveWorktree { target, error, .. }) =
                        &mut self.project_dialog
                    {
                        target.operation_id = Some(operation_id);
                        target.session_was_running = false;
                        *error = None;
                    }
                }
                Err(error) => self.set_project_dialog_error(error.to_string()),
            }
            cx.notify();
            return;
        }
        let invalid_pull_request = self.project_dialog.as_ref().is_some_and(|dialog| {
            let ProjectDialog::NewWorktree {
                branch,
                mode: NewWorktreeMode::PullRequest,
                selected_pull_request,
                pull_requests,
                loaded: true,
                loading: false,
                submitting: false,
                ..
            } = dialog
            else {
                return false;
            };
            pull_request_import_selector(pull_requests, branch, selected_pull_request.as_deref())
                .is_none()
        });
        if invalid_pull_request {
            self.set_project_dialog_error("Choose a pull request, or enter its number or URL.");
            cx.notify();
            return;
        }
        let result = match self.project_dialog.as_ref() {
            Some(ProjectDialog::Add {
                host_id,
                endpoint,
                kind: AddProjectKind::Project,
                path,
                picked_path,
                submitting: false,
                ..
            }) => {
                let target = if *picked_path {
                    path.as_str()
                } else {
                    path.trim()
                };
                self.workspace
                    .add_kwt_project_for_route(host_id, endpoint, target, None)
                    .map(DialogSubmission::Mutation)
            }
            Some(ProjectDialog::Add {
                host_id,
                endpoint,
                kind: AddProjectKind::Directory,
                path,
                picked_path,
                submitting: false,
                ..
            }) => {
                let target = if *picked_path {
                    path.as_str()
                } else {
                    path.trim()
                };
                self.workspace
                    .add_kwt_directory(host_id, endpoint, target, None)
                    .map(DialogSubmission::Mutation)
            }
            Some(ProjectDialog::Remove {
                host_id,
                endpoint,
                repository,
                path,
                registration_fingerprint,
                submitting: false,
                ..
            }) => self
                .workspace
                .remove_kwt_project_tracked(
                    host_id,
                    endpoint,
                    repository,
                    path,
                    registration_fingerprint,
                )
                .map(DialogSubmission::Mutation),
            Some(ProjectDialog::RemoveDirectory {
                host_id,
                endpoint,
                name,
                path,
                expected_route_identity,
                submitting: false,
                ..
            }) => self
                .workspace
                .remove_kwt_directory(
                    host_id,
                    endpoint,
                    name,
                    path,
                    expected_route_identity.as_deref(),
                )
                .map(DialogSubmission::Mutation),
            Some(ProjectDialog::NewWorktree {
                host_id,
                endpoint,
                repository,
                project_path,
                registration_fingerprint,
                branch,
                mode: NewWorktreeMode::Branch,
                selected_source,
                branches,
                loaded: true,
                loading: false,
                submitting: false,
                ..
            }) => {
                let normalized = branch.trim();
                let exact = branches
                    .iter()
                    .filter(|candidate| {
                        candidate.name() == normalized
                            && selected_source
                                .as_deref()
                                .is_none_or(|source| source == candidate.source())
                    })
                    .collect::<Vec<_>>();
                self.workspace
                    .create_kwt_worktree(
                        host_id,
                        endpoint,
                        repository,
                        project_path,
                        registration_fingerprint,
                        normalized,
                        exact.first().map(|candidate| candidate.source()),
                        exact.is_empty(),
                    )
                    .map(DialogSubmission::WorktreeNavigation)
            }
            Some(ProjectDialog::NewWorktree {
                host_id,
                endpoint,
                repository,
                project_path,
                registration_fingerprint,
                branch,
                mode: NewWorktreeMode::PullRequest,
                selected_pull_request,
                pull_requests,
                loaded: true,
                loading: false,
                submitting: false,
                ..
            }) => {
                let selector = pull_request_import_selector(
                    pull_requests,
                    branch,
                    selected_pull_request.as_deref(),
                )
                .expect("pull request selector was validated before submission");
                self.workspace
                    .import_kwt_pull_request(
                        host_id,
                        endpoint,
                        repository,
                        project_path,
                        registration_fingerprint,
                        &selector,
                    )
                    .map(DialogSubmission::WorktreeNavigation)
            }
            Some(ProjectDialog::RemoveWorktree {
                target,
                submitting: false,
                ..
            }) => {
                let Some(generation) = target.open.generation.as_deref() else {
                    self.set_project_dialog_error(
                        "Refresh KWT inventory before removing this worktree.",
                    );
                    cx.notify();
                    return;
                };
                let Some(authority) = target.authority else {
                    self.set_project_dialog_error(
                        "Wait for Ghosthub to verify the worktree session.",
                    );
                    cx.notify();
                    return;
                };
                self.workspace
                    .remove_kwt_worktree(
                        &target.open.host_id,
                        &target.open.endpoint,
                        &target.open.repository,
                        &target.open.project_path,
                        &target.open.registration_fingerprint,
                        &target.open.worktree_path,
                        generation,
                        &target.open.session_name,
                        authority,
                        target.force_required,
                    )
                    .map(|()| DialogSubmission::RemoveWorktree)
            }
            _ => return,
        };
        match result {
            Ok(submission) => {
                let mutation_id = match submission {
                    DialogSubmission::Mutation(id) => Some(id),
                    DialogSubmission::WorktreeNavigation(navigation_generation) => {
                        self.pending_worktree_navigation = Some(navigation_generation);
                        if let Some(ProjectDialog::NewWorktree { operation_id, .. }) =
                            &mut self.project_dialog
                        {
                            *operation_id = Some(navigation_generation);
                        }
                        None
                    }
                    DialogSubmission::RemoveWorktree => None,
                };
                if let Some(dialog) = &mut self.project_dialog {
                    match dialog {
                        ProjectDialog::Add {
                            operation_id,
                            submitting,
                            error,
                            ..
                        }
                        | ProjectDialog::Remove {
                            operation_id,
                            submitting,
                            error,
                            ..
                        }
                        | ProjectDialog::RemoveDirectory {
                            operation_id,
                            submitting,
                            error,
                            ..
                        } => {
                            *operation_id = mutation_id;
                            *submitting = true;
                            *error = None;
                        }
                        ProjectDialog::NewWorktree {
                            submitting, error, ..
                        }
                        | ProjectDialog::RemoveWorktree {
                            submitting, error, ..
                        } => {
                            *submitting = true;
                            *error = None;
                        }
                    }
                }
            }
            Err(error) => {
                self.set_project_dialog_error(error.to_string());
            }
        }
        cx.notify();
    }

    fn on_project_dialog_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.to_ascii_lowercase();
        if key == "escape" && !event.is_held {
            self.cancel_project_dialog(window, cx);
            cx.stop_propagation();
            return;
        }
        if key == "enter" && !event.is_held {
            self.submit_project_dialog(cx);
            cx.stop_propagation();
            return;
        }
        let Some(dialog) = &mut self.project_dialog else {
            return;
        };
        let (value, picked_path, error) = match dialog {
            ProjectDialog::Add {
                path,
                picked_path,
                submitting: false,
                error,
                ..
            } => (path, Some(picked_path), error),
            ProjectDialog::NewWorktree {
                branch,
                selected_source,
                selected_pull_request,
                submitting: false,
                error,
                ..
            } => {
                *selected_source = None;
                *selected_pull_request = None;
                (branch, None, error)
            }
            ProjectDialog::Remove { .. }
            | ProjectDialog::RemoveDirectory { .. }
            | ProjectDialog::Add { .. }
            | ProjectDialog::NewWorktree { .. }
            | ProjectDialog::RemoveWorktree { .. } => {
                cx.stop_propagation();
                return;
            }
        };
        let mut edited = false;
        if is_paste_shortcut(&event.keystroke) {
            if !event.is_held
                && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
            {
                let before = value.len();
                value.extend(text.chars().filter(|character| !character.is_control()));
                edited = value.len() != before;
            }
        } else if key == "backspace" {
            edited = value.pop().is_some();
        } else if let Some(text) = dialog_text(&event.keystroke) {
            let before = value.len();
            value.extend(text.chars().filter(|character| !character.is_control()));
            edited = value.len() != before;
        }
        if edited {
            if let Some(picked) = picked_path {
                *picked = false;
            }
            *error = None;
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn submit_new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.new_session.clone() else {
            return;
        };
        if draft.name.trim().is_empty() {
            return;
        }
        let snapshot = self.workspace.snapshot();
        if let Some(error) = new_session_validation(&snapshot, &draft) {
            self.diagnostic = Some(error);
            cx.notify();
            return;
        }
        let result = self
            .workspace
            .select_host(&draft.host_id)
            .and_then(|()| match draft.kind {
                NewSessionKind::Tmux => {
                    self.workspace
                        .create_session(&draft.host_id, &draft.endpoint, &draft.name)
                }
                NewSessionKind::Herdr => self.workspace.create_herdr_session(
                    &draft.host_id,
                    &draft.endpoint,
                    &draft.name,
                ),
                NewSessionKind::Zellij => self.workspace.create_zellij_session(
                    &draft.host_id,
                    &draft.endpoint,
                    &draft.name,
                ),
            });
        match result {
            Ok(()) => {
                #[cfg(windows)]
                self.dismiss_t3_view();
                self.new_session = None;
                self.diagnostic = None;
                self.observed_presentation_id = None;
                self.clear_terminal_input();
                self.paint_cache.clear();
                window.focus(&self.focus, cx);
            }
            Err(error) => self.diagnostic = Some(error.to_string()),
        }
        cx.notify();
    }

    fn on_new_session_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diagnostic = None;
        if is_paste_shortcut(&event.keystroke) {
            if !event.is_held
                && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
                && let Some(draft) = &mut self.new_session
            {
                draft
                    .name
                    .extend(text.chars().filter(|character| !character.is_control()));
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        let key = event.keystroke.key.to_ascii_lowercase();
        match key.as_str() {
            "escape" if !event.is_held => self.cancel_new_session(window, cx),
            "enter" if !event.is_held => self.submit_new_session(window, cx),
            "backspace" => {
                if let Some(draft) = &mut self.new_session {
                    draft.name.pop();
                }
                cx.notify();
            }
            _ => {
                if let Some(text) = dialog_text(&event.keystroke)
                    && let Some(draft) = &mut self.new_session
                {
                    draft
                        .name
                        .extend(text.chars().filter(|character| !character.is_control()));
                    cx.notify();
                }
            }
        }
        cx.stop_propagation();
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        self.resize_for_window(window);
        if matches!(
            self.workspace.snapshot().content(),
            WorkspaceContent::Terminal { .. }
        ) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn trigger_pane_split(
        &mut self,
        direction: workspace::PaneSplitDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.workspace.split_active_pane(direction) {
            self.diagnostic = Some(error.to_string());
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn navigation_width(&self, snapshot: &workspace::WorkspaceSnapshot) -> f32 {
        application_navigation_width(self.sidebar_visible, snapshot.has_sidebar_hosts())
    }

    fn request_session_kill(&mut self, selection: &SessionSelection, cx: &mut Context<Self>) {
        self.pending_worktree_navigation = None;
        match self
            .workspace
            .select_host(selection.host_id())
            .and_then(|()| self.workspace.request_session_kill(selection))
        {
            Ok(()) => self.diagnostic = None,
            Err(error) => self.diagnostic = Some(error.to_string()),
        }
        cx.notify();
    }

    fn detach_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.detach();
        self.diagnostic = None;
        self.observed_presentation_id = None;
        self.clear_terminal_input();
        self.paint_cache.clear();
        self.resize_for_window(window);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn cancel_session_kill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.cancel_session_kill();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn confirm_session_kill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.workspace.confirm_session_kill() {
            Ok(()) => self.diagnostic = None,
            Err(error) => self.diagnostic = Some(error.to_string()),
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn restart_herdr_session(
        &mut self,
        selection: &SessionSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self
            .workspace
            .select_host(selection.host_id())
            .and_then(|()| self.workspace.restart_herdr_session(selection))
        {
            Ok(()) => {
                #[cfg(windows)]
                self.dismiss_t3_view();
                self.diagnostic = None;
                self.observed_presentation_id = None;
                self.clear_terminal_input();
                self.paint_cache.clear();
                self.resize_for_window(window);
            }
            Err(error) => self.diagnostic = Some(error.to_string()),
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn request_herdr_lifecycle(
        &mut self,
        selection: &SessionSelection,
        action: workspace::HerdrLifecycleAction,
        cx: &mut Context<Self>,
    ) {
        self.pending_worktree_navigation = None;
        match self
            .workspace
            .select_host(selection.host_id())
            .and_then(|()| self.workspace.request_herdr_lifecycle(selection, action))
        {
            Ok(()) => self.diagnostic = None,
            Err(error) => self.diagnostic = Some(error.to_string()),
        }
        cx.notify();
    }

    fn cancel_herdr_lifecycle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.cancel_herdr_lifecycle();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn confirm_herdr_lifecycle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.workspace.confirm_herdr_lifecycle() {
            Ok(()) => self.diagnostic = None,
            Err(error) => self.diagnostic = Some(error.to_string()),
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn sync_terminal_scope(&mut self) -> bool {
        let snapshot = self.workspace.snapshot();
        let presentation_id = terminal_presentation_id(snapshot.content());
        if !transitioned_presentation(&mut self.observed_presentation_id, presentation_id) {
            return false;
        }
        self.clear_terminal_input();
        true
    }

    fn presentation_accepts_input(&mut self, presentation_id: u64) -> bool {
        let _scope_changed = self.sync_terminal_scope();
        terminal_presentation_id(self.workspace.snapshot().content()) == Some(presentation_id)
    }

    fn clear_terminal_input(&mut self) {
        clear_terminal_input_state(
            &mut self.pending_input,
            &mut self.pending_input_bytes,
            &mut self.input_refusal,
        );
        self.wheel_remainder = 0.0;
        self.keyboard = TerminalKeyboard::default();
        self.pointer = TerminalPointer::default();
        self.links = terminal_links::TerminalLinks::default();
        if matches!(
            self.diagnostic.as_deref(),
            Some(INPUT_BUFFERED_DIAGNOSTIC | INPUT_BUFFER_FULL_DIAGNOSTIC)
        ) {
            self.diagnostic = None;
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "workspace events stay in one exhaustive UI-thread dispatch"
    )]
    fn handle_events(&mut self, cx: &mut Context<Self>) -> bool {
        let (events, may_have_more) = self.workspace.drain_events();
        if may_have_more {
            cx.notify();
        }
        let mut handled = may_have_more;
        for event in events {
            handled = true;
            match event {
                WorkspaceEvent::AgentHooksFinished {
                    host_id,
                    operation_id,
                    result,
                    ..
                } => {
                    if let Some(panel) = self
                        .settings_dialog
                        .as_mut()
                        .and_then(|dialog| dialog.hook_panels.get_mut(&host_id))
                    {
                        panel.finish(operation_id, result);
                    }
                }
                WorkspaceEvent::ClipboardWrite { text, .. } => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                WorkspaceEvent::ClipboardRead(request) => {
                    let contents = cx
                        .read_from_clipboard()
                        .and_then(|clipboard| clipboard.text())
                        .unwrap_or_default();
                    if let Some(presentation_id) =
                        terminal_presentation_id(self.workspace.snapshot().content())
                    {
                        self.enqueue_input(
                            presentation_id,
                            PendingUiInput::ClipboardResponse(
                                request.worker_generation(),
                                request.respond(&contents),
                            ),
                        );
                    }
                }
                WorkspaceEvent::SshPrompt(request) => {
                    if !self
                        .workspace
                        .ssh_prompt_is_current(request.host_id(), request.generation())
                    {
                        request.respond(None);
                        continue;
                    }
                    self.ssh_prompts.push_back(SshPromptDialog {
                        request,
                        value: String::new(),
                    });
                    self.restore_focus = false;
                }
                WorkspaceEvent::SshPromptDismissed {
                    host_id,
                    generation,
                } => {
                    if let Some(index) = self.ssh_prompts.iter().position(|prompt| {
                        prompt.request.host_id() == host_id
                            && prompt.request.generation() == generation
                    }) && let Some(prompt) = self.ssh_prompts.remove(index)
                    {
                        prompt.request.respond(None);
                        self.restore_focus = index == 0 && self.ssh_prompts.is_empty();
                    }
                }
                WorkspaceEvent::KwtProjectMutationFinished {
                    operation_id,
                    host_id,
                    action,
                } => {
                    if self
                        .project_dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.owns_mutation(operation_id, &host_id, action))
                    {
                        self.project_dialog = None;
                        self.restore_focus = true;
                    }
                    self.diagnostic = None;
                }
                WorkspaceEvent::KwtProjectMutationFailed {
                    operation_id,
                    host_id,
                    action,
                    message,
                } => {
                    if let Some(dialog) = &mut self.project_dialog
                        && dialog.owns_mutation(operation_id, &host_id, action)
                    {
                        match dialog {
                            ProjectDialog::Add {
                                operation_id: dialog_op,
                                submitting,
                                error,
                                ..
                            }
                            | ProjectDialog::Remove {
                                operation_id: dialog_op,
                                submitting,
                                error,
                                ..
                            }
                            | ProjectDialog::RemoveDirectory {
                                operation_id: dialog_op,
                                submitting,
                                error,
                                ..
                            } => {
                                *dialog_op = None;
                                *submitting = false;
                                *error = Some(message);
                            }
                            ProjectDialog::NewWorktree { .. }
                            | ProjectDialog::RemoveWorktree { .. } => {}
                        }
                    } else {
                        self.diagnostic = Some(message);
                    }
                }
                WorkspaceEvent::KwtDirectoryBrowsed {
                    operation_id,
                    host_id,
                    path,
                    route_identity,
                    result,
                    ..
                } => {
                    self.handle_directory_browsed(
                        operation_id,
                        &host_id,
                        &path,
                        route_identity,
                        result,
                    );
                }
                WorkspaceEvent::KwtBranchesLoaded {
                    operation_id,
                    project_path,
                    branches,
                } => {
                    if let Some(ProjectDialog::NewWorktree {
                        project_path: dialog_path,
                        mode: NewWorktreeMode::Branch,
                        operation_id: dialog_operation,
                        branches: dialog_branches,
                        loading,
                        loaded,
                        error,
                        ..
                    }) = &mut self.project_dialog
                        && *dialog_path == project_path
                        && *dialog_operation == Some(operation_id)
                    {
                        *dialog_branches = branches;
                        *loading = false;
                        *loaded = true;
                        *error = None;
                    }
                }
                WorkspaceEvent::KwtPullRequestsLoaded {
                    operation_id,
                    project_path,
                    pull_requests,
                } => {
                    if let Some(ProjectDialog::NewWorktree {
                        project_path: dialog_path,
                        mode: NewWorktreeMode::PullRequest,
                        operation_id: dialog_operation,
                        pull_requests: dialog_pull_requests,
                        loading,
                        loaded,
                        error,
                        ..
                    }) = &mut self.project_dialog
                        && *dialog_path == project_path
                        && *dialog_operation == Some(operation_id)
                    {
                        *dialog_pull_requests = pull_requests;
                        *loading = false;
                        *loaded = true;
                        *error = None;
                    }
                }
                WorkspaceEvent::KwtWorktreeRemovalReady {
                    project_path,
                    worktree_path,
                    authority,
                    session_was_running,
                    force_required,
                } => {
                    if let Some(ProjectDialog::RemoveWorktree {
                        target,
                        submitting: false,
                        error,
                    }) = &mut self.project_dialog
                        && target.open.project_path == project_path
                        && target.open.worktree_path == worktree_path
                        && target.operation_id == Some(authority)
                    {
                        target.authority = Some(authority);
                        target.session_was_running = session_was_running;
                        target.force_required = force_required;
                        *error = None;
                    }
                }
                WorkspaceEvent::KwtWorktreeCreated {
                    target,
                    navigation_generation,
                    // Keep reconnect deferred through the open request below.
                    opening: _opening,
                } => {
                    let open = WorktreeOpenTarget {
                        host_id: target.host_id().to_owned(),
                        endpoint: target.endpoint().to_owned(),
                        repository: target.repository().to_owned(),
                        project_path: target.project_path().to_owned(),
                        registration_fingerprint: target.registration_fingerprint().to_owned(),
                        worktree_path: target.worktree_path().to_owned(),
                        generation: target.generation().map(str::to_owned),
                        session_name: target.session_name().to_owned(),
                        tmux_socket_name: target.tmux_socket_name().map(str::to_owned),
                        tmux_attach_mode: target.tmux_attach_mode(),
                    };
                    let dialog_project_path = self.project_dialog.as_ref().map(|dialog| {
                        if let ProjectDialog::NewWorktree { project_path, .. } = dialog {
                            project_path.as_str()
                        } else {
                            ""
                        }
                    });
                    let owns_navigation = owns_created_worktree_navigation(
                        self.pending_worktree_navigation,
                        navigation_generation,
                        self.workspace
                            .navigation_intent_is_current(navigation_generation),
                        dialog_project_path,
                        target.project_path(),
                    );
                    if self.pending_worktree_navigation == Some(navigation_generation) {
                        self.pending_worktree_navigation = None;
                    }
                    if !owns_navigation {
                        self.diagnostic =
                            Some(format!("Created worktree {}.", target.worktree_path()));
                        continue;
                    }
                    self.project_dialog = None;
                    self.restore_focus = true;
                    #[cfg(windows)]
                    self.dismiss_t3_view();
                    if let Err(error) = self.open_worktree(&open) {
                        self.diagnostic = Some(error.to_string());
                    } else {
                        self.diagnostic = None;
                        self.observed_presentation_id = None;
                        self.clear_terminal_input();
                        self.paint_cache.clear();
                    }
                }
                WorkspaceEvent::KwtWorktreeRemoved {
                    operation_id,
                    project_path,
                    worktree_path,
                } => {
                    if self.project_dialog.as_ref().is_some_and(|dialog| {
                        matches!(
                            dialog,
                            ProjectDialog::RemoveWorktree { target, .. }
                                if target.open.project_path == project_path
                                    && target.open.worktree_path == worktree_path
                                    && target.operation_id == Some(operation_id)
                        )
                    }) {
                        self.project_dialog = None;
                        self.restore_focus = true;
                    }
                    self.diagnostic = None;
                }
                WorkspaceEvent::KwtWorktreeCreationPending {
                    project_path,
                    message,
                    navigation_generation,
                } => {
                    if self.pending_worktree_navigation == Some(navigation_generation)
                        && self.project_dialog.as_ref().is_some_and(|dialog| {
                            matches!(
                                dialog,
                                ProjectDialog::NewWorktree {
                                    project_path: dialog_path,
                                    ..
                                } if dialog_path == &project_path
                            )
                        })
                    {
                        self.project_dialog = None;
                        self.restore_focus = true;
                    }
                    self.diagnostic = Some(message);
                }
                WorkspaceEvent::KwtWorktreeCreationExpired {
                    project_path,
                    message,
                    navigation_generation,
                } => {
                    if self.pending_worktree_navigation == Some(navigation_generation) {
                        self.pending_worktree_navigation = None;
                    }
                    if self.project_dialog.as_ref().is_some_and(|dialog| {
                        matches!(
                            dialog,
                            ProjectDialog::NewWorktree {
                                project_path: dialog_path,
                                operation_id: Some(operation_id),
                                ..
                            } if dialog_path == &project_path
                                && *operation_id == navigation_generation
                        )
                    }) {
                        self.project_dialog = None;
                        self.restore_focus = true;
                    }
                    self.diagnostic = Some(message);
                }
                WorkspaceEvent::KwtWorktreeOperationFailed {
                    operation_id,
                    project_path,
                    worktree_path,
                    message,
                } => {
                    if !kwt_operation_failure_owns_dialog(
                        self.project_dialog.as_ref(),
                        operation_id,
                        &project_path,
                        worktree_path.as_deref(),
                    ) {
                        continue;
                    }
                    if self.project_dialog.as_mut().is_some_and(|dialog| {
                        apply_worktree_removal_failure(
                            dialog,
                            operation_id,
                            &project_path,
                            worktree_path.as_deref(),
                            message.clone(),
                        )
                    }) {
                        continue;
                    }
                    if let Some(dialog) = &mut self.project_dialog {
                        apply_new_worktree_failure(dialog, operation_id, &project_path, message);
                    }
                }
                // Paste and recovery notices read their current workspace state.
                WorkspaceEvent::SavedTmuxSessionRestored { selection, intent } => {
                    if self.workspace.saved_restore_intent_is_current(&intent) {
                        self.open_restored_session(&selection);
                    }
                }
                WorkspaceEvent::ProtectedRestoreAbsent { selection } => {
                    match self.session_restore.take() {
                        Some(SessionRestoreUi::Attaching(attaching))
                            if attaching.matches_selection(&selection) =>
                        {
                            self.session_restore = Some(SessionRestoreUi::Expired(
                                attaching.into_expired(workspace::RestoreExpiryReason::NotRunning),
                            ));
                        }
                        other => self.session_restore = other,
                    }
                }
                WorkspaceEvent::ConfirmPaste | WorkspaceEvent::RemoteSessionInterrupted(_) => {}
                WorkspaceEvent::SessionRenamed {
                    operation_id,
                    result,
                    ..
                } => self.finish_session_rename(operation_id, result),
                WorkspaceEvent::PaneFindFinished {
                    presentation_id,
                    generation,
                    result,
                } => self.finish_pane_find(presentation_id, generation, result),
                WorkspaceEvent::Error(error) => self.diagnostic = Some(error),
            }
        }
        handled
    }

    fn poll_changed(&self) -> bool {
        let snapshot = self.workspace.snapshot();
        if snapshot.revision() != self.observed_revision {
            return true;
        }
        #[cfg(windows)]
        if self.t3_views.is_active() {
            return false;
        }
        let WorkspaceContent::Terminal { surface, .. } = snapshot.content() else {
            return self.observed_surface_identity.is_some();
        };
        let identity = Arc::as_ptr(surface).cast::<()>() as usize;
        Some(identity) != self.observed_surface_identity
            || surface.load().generation() != self.observed_surface_generation
    }

    /// Whether an application shortcut acts while a terminal has focus,
    /// instead of reaching the terminal as an ordinary key.
    fn shortcut_applies_in_terminal(&self, action: workspace::ShortcutAction) -> bool {
        use workspace::ShortcutAction;
        match action {
            ShortcutAction::ToggleSidebar
            | ShortcutAction::CommandPalette
            | ShortcutAction::T3ThreadFinder
            | ShortcutAction::NewWindow
            | ShortcutAction::Quit
            | ShortcutAction::IncreaseFontSize
            | ShortcutAction::DecreaseFontSize
            | ShortcutAction::ResetFontSize => true,
            ShortcutAction::SplitRight | ShortcutAction::SplitDown => {
                self.workspace.snapshot().supports_pane_split()
            }
            ShortcutAction::Find => self.workspace.snapshot().supports_pane_find(),
            ShortcutAction::NextSession | ShortcutAction::PreviousSession => self
                .session_navigation_target(action == ShortcutAction::PreviousSession)
                .is_some(),
        }
    }

    fn on_key_down(
        &mut self,
        presentation_id: u64,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.presentation_accepts_input(presentation_id) {
            return;
        }
        self.sync_keyboard_bindings();
        let keystroke = &event.keystroke;
        if event.is_held
            && let Some((canonical, input)) =
                retained_key_event(&self.keyboard, keystroke, InputKeyEvent::Repeat)
        {
            let _ = self.send_key_event(
                presentation_id,
                input,
                &canonical.identity,
                InputKeyEvent::Repeat,
            );
            cx.stop_propagation();
            return;
        }
        let action = self.application_shortcut(keystroke);
        let is_zoom = action.and_then(keyboard_settings::font_zoom).is_some();
        if action.is_some_and(|action| self.shortcut_applies_in_terminal(action)) {
            // Bubble to the application's handler after retained key events,
            // without also sending the shortcut to the terminal.
            if event.is_held && !is_zoom {
                cx.stop_propagation();
            }
            return;
        }
        if self.workspace.snapshot().rex_window().is_some()
            && self.application_shortcut(keystroke).is_none()
            && let Some(action) = rex_window::shortcut(keystroke)
        {
            if !event.is_held {
                self.run_rex_action(presentation_id, action, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.workspace.snapshot().rex_window().is_some_and(|w| {
            w.panes
                .iter()
                .any(|p| p.focused && (p.connecting || p.error.is_some()))
        }) {
            cx.stop_propagation();
            return;
        }
        if is_copy_shortcut(keystroke) {
            if !event.is_held {
                self.enqueue_input(presentation_id, PendingUiInput::CopySelection);
            }
            cx.stop_propagation();
            return;
        }
        if is_paste_shortcut(keystroke) {
            if !event.is_held
                && let Some(item) = cx.read_from_clipboard()
                && let Some(paste) = image_paste::extract_clipboard_paste(&item)
            {
                match paste {
                    image_paste::ClipboardPaste::Text(text) => {
                        let _ = self.send_key(presentation_id, KeyInput::paste(text));
                    }
                    image_paste::ClipboardPaste::Image(clipboard_image) => {
                        if self.workspace.snapshot().supports_tmux_image_paste()
                            && let Err(error) =
                                self.workspace
                                    .paste_tmux_image_from(presentation_id, move || {
                                        Ok(image_paste::encode_clipboard_image_as_png(
                                            clipboard_image,
                                        ))
                                    })
                            && !error.is_stale_input()
                        {
                            self.diagnostic = Some(error.to_string());
                            cx.notify();
                        }
                    }
                }
            }
            cx.stop_propagation();
            return;
        }

        let event = if event.is_held {
            InputKeyEvent::Repeat
        } else {
            InputKeyEvent::Press
        };
        let canonical = canonical_terminal_key(keystroke);
        let input = terminal_key_input_with_canonical(keystroke, event, &canonical).or_else(|| {
            self.keyboard
                .input_for(&canonical.identity, event, canonical.modifiers)
        });
        if let Some(input) = input {
            let _ = self.send_key_event(presentation_id, input, &canonical.identity, event);
            cx.stop_propagation();
        }
    }

    fn on_key_up(
        &mut self,
        presentation_id: u64,
        event: &KeyUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.presentation_accepts_input(presentation_id) {
            return;
        }
        if let Some((canonical, input)) =
            retained_key_event(&self.keyboard, &event.keystroke, InputKeyEvent::Release)
        {
            self.send_key_event(
                presentation_id,
                input,
                &canonical.identity,
                InputKeyEvent::Release,
            );
            cx.stop_propagation();
            return;
        }
        if self.workspace.snapshot().rex_window().is_some()
            && rex_window::shortcut(&event.keystroke).is_some()
        {
            cx.stop_propagation();
            return;
        }
        if is_paste_shortcut(&event.keystroke)
            || is_copy_shortcut(&event.keystroke)
            || self.application_shortcut(&event.keystroke).is_some()
        {
            cx.stop_propagation();
        }
    }

    /// Passes a key release from an overlay that has keyboard focus to the
    /// terminal, so a key pressed there before the overlay opened does not
    /// stay recorded as held.
    fn forward_terminal_key_up(
        &mut self,
        event: &KeyUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = terminal_presentation_id(self.workspace.snapshot().content()) {
            self.on_key_up(id, event, window, cx);
        }
        cx.stop_propagation();
    }

    fn terminal_surface_for(
        snapshot: &workspace::WorkspaceSnapshot,
        presentation_id: u64,
    ) -> Option<Arc<SurfaceStore>> {
        if let Some(rex) = snapshot.rex_window()
            && let Some(pane) = rex
                .panes
                .iter()
                .find(|pane| pane.presentation_id == presentation_id)
        {
            return Some(Arc::clone(&pane.surface));
        }
        if terminal_presentation_id(snapshot.content()) != Some(presentation_id) {
            return None;
        }
        let WorkspaceContent::Terminal { surface, .. } = snapshot.content() else {
            return None;
        };
        Some(Arc::clone(surface))
    }

    fn terminal_link_at(&self, presentation_id: u64, cell: (usize, usize)) -> Option<String> {
        let snapshot = self.workspace.snapshot();
        let surface = Self::terminal_surface_for(&snapshot, presentation_id)?;
        surface
            .load()
            .hyperlink_at(cell.0, cell.1)
            .map(str::to_owned)
    }

    fn activate_terminal_link(
        &self,
        presentation_id: u64,
        target: &str,
        cell: Option<(usize, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clicked_cell = cell.and_then(|(column, row)| {
            let snapshot = self.workspace.snapshot();
            let surface = Self::terminal_surface_for(&snapshot, presentation_id)?;
            let size = surface.load().size();
            Some(workspace::TerminalGridPoint {
                column,
                row,
                columns: size.columns(),
                rows: size.rows(),
            })
        });
        match self.workspace.route_terminal_link(
            presentation_id,
            target,
            workspace::LinkKind::Osc8,
            clicked_cell,
        ) {
            workspace::TerminalLinkAction::OpenExternally(url) => {
                if file_preview::external_url_is_valid(&url) {
                    cx.open_url(&url);
                }
            }
            workspace::TerminalLinkAction::Preview(preview) => {
                file_preview::open_file_preview_window(preview, window, cx);
            }
            workspace::TerminalLinkAction::Refused(_) => {}
        }
    }

    fn on_mouse_down(
        &mut self,
        presentation_id: u64,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.snapshot().rex_window().is_some()
            && self.rex_close.is_none()
            && self.rex_rename.is_none()
            && self.saved_tmux_dismiss.is_none()
            && !self.quit_confirmation.is_prompting()
            && let Err(e) = self.workspace.focus_rex_pane(presentation_id)
        {
            if !e.is_stale_input() {
                self.diagnostic = Some(e.to_string());
            }
            return;
        }
        if !self.presentation_accepts_input(presentation_id) {
            return;
        }
        window.focus(&self.focus, cx);
        if let Some(button) = terminal_mouse_button(event.button) {
            let cell = self.terminal_cell_at_presentation(
                presentation_id,
                event.position.x.into(),
                event.position.y.into(),
            );
            if button == MouseButton::Left
                && let Some(cell) = cell
            {
                let target = self.terminal_link_at(presentation_id, cell);
                if self
                    .links
                    .press(presentation_id, cell, event.modifiers, target.as_deref())
                {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
            }
            if let Some(cell) = cell
                && self.send_mouse_at_cell(
                    presentation_id,
                    MouseAction::Press(button),
                    cell,
                    event.modifiers,
                    event.click_count,
                )
            {
                self.pointer.press(button, cell);
            }
            cx.stop_propagation();
        }
    }

    fn on_mouse_up(
        &mut self,
        presentation_id: u64,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rex_drag.is_some() {
            self.update_rex_drag(event.position, cx);
            self.finish_rex_drag(cx);
            return;
        }
        if !self.presentation_accepts_input(presentation_id) {
            return;
        }
        if let Some(button) = terminal_mouse_button(event.button) {
            let cell = self.terminal_cell_at_presentation(
                presentation_id,
                event.position.x.into(),
                event.position.y.into(),
            );
            if button == MouseButton::Left && self.links.is_pressed() {
                let target = cell.and_then(|cell| self.terminal_link_at(presentation_id, cell));
                if let Some(target) =
                    self.links
                        .release(presentation_id, cell, event.modifiers, target.as_deref())
                {
                    self.activate_terminal_link(presentation_id, &target, cell, window, cx);
                }
                cx.stop_propagation();
                return;
            }
            if let Some(cell) = self.pointer.release_cell(button, cell) {
                if self.send_mouse_at_cell(
                    presentation_id,
                    MouseAction::Release(button),
                    cell,
                    event.modifiers,
                    0,
                ) {
                    self.pointer.finish_release(button);
                    if button == MouseButton::Left
                        && self.workspace.snapshot().appearance().copy_on_select()
                    {
                        self.enqueue_input(presentation_id, PendingUiInput::CopySelection);
                    }
                }
                cx.stop_propagation();
            }
        }
    }

    fn on_mouse_move(
        &mut self,
        presentation_id: u64,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rex_drag.is_some() {
            self.update_rex_drag(event.position, cx);
            return;
        }
        if !self.presentation_accepts_input(presentation_id) {
            return;
        }
        let button = event.pressed_button.and_then(terminal_mouse_button);
        let cell = self.terminal_cell_at_presentation(
            presentation_id,
            event.position.x.into(),
            event.position.y.into(),
        );
        if self.links.observe(
            presentation_id,
            cell,
            event.modifiers,
            button == Some(MouseButton::Left),
        ) {
            cx.notify();
        }
        if self.links.is_pressed() {
            cx.stop_propagation();
            return;
        }
        if let Some(cell) = self.pointer.observe(cell) {
            self.send_mouse_at_cell(
                presentation_id,
                MouseAction::Move(button),
                cell,
                event.modifiers,
                0,
            );
        }
        cx.stop_propagation();
    }

    fn on_scroll_wheel(
        &mut self,
        presentation_id: u64,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.presentation_accepts_input(presentation_id) {
            return;
        }
        let delta = event
            .delta
            .pixel_delta(px(self.terminal_metrics.line_height));
        let vertical = f32::from(delta.y);
        if vertical == 0.0 {
            return;
        }
        if let Some(cell) = self.terminal_cell_at(event.position.x.into(), event.position.y.into())
        {
            let steps = terminal_wheel_steps(
                &mut self.wheel_remainder,
                vertical,
                self.terminal_metrics.line_height,
            );
            if let Some(action) = terminal_wheel_action(steps) {
                let input = MouseInput {
                    click_count: 0,
                    action,
                    column: cell.0,
                    row: cell.1,
                    modifiers: input_modifiers(event.modifiers),
                };
                let _accepted = self.enqueue_input(
                    presentation_id,
                    PendingUiInput::Wheel(WheelBatch {
                        input,
                        remaining: steps.unsigned_abs(),
                    }),
                );
            }
        }
        cx.stop_propagation();
    }

    fn terminal_cell_at_presentation(
        &self,
        presentation_id: u64,
        x: f32,
        y: f32,
    ) -> Option<(usize, usize)> {
        let snapshot = self.workspace.snapshot();
        if let Some(rex) = snapshot.rex_window()
            && let Some(pane) = rex
                .panes
                .iter()
                .find(|pane| pane.presentation_id == presentation_id)
        {
            let size = pane.surface.load().size();
            let (canvas_x, canvas_y) = workspace_canvas_origin(self.navigation_width(&snapshot));
            let x_offset = canvas_x + pane.rect.x;
            let y_offset = canvas_y
                + rex_window::tab_strip_height(rex)
                + pane.rect.y
                + workspace::PANE_HEADER_HEIGHT;
            return terminal_cell_at_with_offset(
                x,
                y,
                x_offset,
                y_offset,
                self.terminal_metrics.cell_width,
                self.terminal_metrics.line_height,
                size,
            );
        }
        self.terminal_cell_at(x, y)
    }

    fn terminal_cell_at(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        let snapshot = self.workspace.snapshot();
        let WorkspaceContent::Terminal { surface, .. } = snapshot.content() else {
            return None;
        };
        let size = surface.load().size();
        let (x_offset, y_offset) =
            terminal_content_origin(self.navigation_width(&snapshot), snapshot.rex_window());
        terminal_cell_at_with_offset(
            x,
            y,
            x_offset,
            y_offset,
            self.terminal_metrics.cell_width,
            self.terminal_metrics.line_height,
            size,
        )
    }

    fn send_mouse_at_cell(
        &mut self,
        presentation_id: u64,
        action: MouseAction,
        (column, row): (usize, usize),
        modifiers: gpui::Modifiers,
        click_count: usize,
    ) -> bool {
        let input = MouseInput {
            click_count,
            action,
            column,
            row,
            modifiers: input_modifiers(modifiers),
        };
        self.enqueue_input(presentation_id, PendingUiInput::Mouse(input))
    }

    fn send_key(&mut self, presentation_id: u64, input: KeyInput) -> bool {
        self.enqueue_input(presentation_id, PendingUiInput::Key(input))
    }

    fn send_key_event(
        &mut self,
        presentation_id: u64,
        input: KeyInput,
        key: &TerminalKeyIdentity,
        event: InputKeyEvent,
    ) -> bool {
        if !self.presentation_accepts_input(presentation_id) {
            return false;
        }
        if !self.keyboard.accepts(key, event) {
            return false;
        }
        let reserved_key_releases = match event {
            InputKeyEvent::Press => self.keyboard.reservations_after_press(key),
            InputKeyEvent::Repeat | InputKeyEvent::Release => self.keyboard.reserved_releases(),
        };
        let pressed_input = (event == InputKeyEvent::Press).then(|| input.clone());
        if self.enqueue_input_with_reserve(
            presentation_id,
            PendingUiInput::Key(input),
            reserved_key_releases,
        ) {
            self.keyboard.finish_accepted(key, pressed_input, event);
            return true;
        }
        false
    }

    fn enqueue_input(&mut self, presentation_id: u64, input: PendingUiInput) -> bool {
        self.enqueue_input_with_reserve(presentation_id, input, self.keyboard.reserved_releases())
    }

    fn enqueue_input_with_reserve(
        &mut self,
        presentation_id: u64,
        input: PendingUiInput,
        reserved_key_releases: usize,
    ) -> bool {
        if !self.presentation_accepts_input(presentation_id) {
            return false;
        }
        if let PendingUiInput::Resize(resize) = &input
            && coalesce_last_resize(&mut self.pending_input, presentation_id, *resize)
        {
            return true;
        }
        if let PendingUiInput::Wheel(batch) = &input
            && coalesce_last_wheel(
                &mut self.pending_input,
                presentation_id,
                *batch,
                self.input_refusal.acceptance_marker(),
            )
        {
            return true;
        }
        if matches!(
            &input,
            PendingUiInput::Mouse(MouseInput {
                action: MouseAction::Move(_),
                ..
            })
        ) && let Some(last) = self.pending_input.back_mut()
            && last.presentation_id == presentation_id
            && matches!(
                last.input,
                PendingUiInput::Mouse(MouseInput {
                    action: MouseAction::Move(_),
                    ..
                })
            )
        {
            last.input = input;
            last.accepted_after_refusal = self.input_refusal.acceptance_marker();
            return true;
        }

        let bytes = input.byte_len();
        if !input_queue_has_capacity(
            &input,
            self.pending_input
                .iter()
                .filter(|queued| queued.input.counts_toward_input_capacity())
                .count(),
            self.pending_input_bytes,
            bytes,
            reserved_key_releases,
        ) {
            self.input_refusal.refuse();
            self.diagnostic = Some(INPUT_BUFFER_FULL_DIAGNOSTIC.to_owned());
            return false;
        }
        let accepted_after_refusal = input
            .counts_toward_input_capacity()
            .then(|| self.input_refusal.acceptance_marker())
            .flatten();
        self.pending_input_bytes += bytes;
        self.pending_input.push_back(QueuedUiInput {
            presentation_id,
            input,
            bytes,
            accepted_after_refusal,
        });
        let _changed = self.flush_pending_input();
        true
    }

    fn deliver_terminal_input(
        &self,
        queued: &QueuedUiInput,
    ) -> Result<(), workspace::WorkspaceError> {
        let presentation = queued.presentation_id;
        match &queued.input {
            PendingUiInput::Key(input) => self.workspace.send_key_to(presentation, input.clone()),
            PendingUiInput::Mouse(input) => self.workspace.send_mouse_to(presentation, *input),
            PendingUiInput::CopySelection => {
                self.workspace.copy_terminal_selection_from(presentation)
            }
            PendingUiInput::Wheel(batch) => self.workspace.send_mouse_to(presentation, batch.input),
            PendingUiInput::ClipboardResponse(generation, bytes) => self
                .workspace
                .send_clipboard_response(*generation, bytes.clone()),
            PendingUiInput::Resize(resize) => self.workspace.resize_with_pixels(
                resize.columns,
                resize.rows,
                resize.pixel_width,
                resize.pixel_height,
            ),
        }
    }

    fn flush_pending_input(&mut self) -> bool {
        let mut changed = self.sync_terminal_scope();
        let mut delivered_wheel_steps = 0;
        loop {
            let Some(input) = self.pending_input.front() else {
                if clears_when_input_queue_is_empty(self.diagnostic.as_deref()) {
                    self.diagnostic = None;
                    changed = true;
                }
                return changed;
            };
            if delivered_wheel_steps >= MAX_WHEEL_EVENTS_PER_CALLBACK
                && matches!(input.input, PendingUiInput::Wheel(_))
            {
                return changed;
            }
            let active_presentation = terminal_presentation_id(self.workspace.snapshot().content());
            if !queued_input_matches_presentation(input, active_presentation) {
                let stale = self.pending_input.pop_front().expect("front input exists");
                self.pending_input_bytes = self.pending_input_bytes.saturating_sub(stale.bytes);
                changed = true;
                continue;
            }
            if self
                .workspace
                .pending_paste_id(input.presentation_id)
                .is_some()
            {
                return changed;
            }
            match self.deliver_terminal_input(input) {
                Ok(()) => {
                    if let Some(QueuedUiInput {
                        input: PendingUiInput::Wheel(batch),
                        ..
                    }) = self.pending_input.front_mut()
                    {
                        debug_assert!(batch.remaining > 0);
                        batch.remaining = batch.remaining.saturating_sub(1);
                        delivered_wheel_steps += 1;
                        changed = true;
                        if batch.remaining > 0 {
                            if delivered_wheel_steps >= MAX_WHEEL_EVENTS_PER_CALLBACK {
                                return changed;
                            }
                            continue;
                        }
                    }
                    let delivered = self.pending_input.pop_front().expect("front input exists");
                    self.pending_input_bytes =
                        self.pending_input_bytes.saturating_sub(delivered.bytes);
                    let recovered = self
                        .input_refusal
                        .delivered(delivered.accepted_after_refusal);
                    if clears_after_input_delivery(
                        self.diagnostic.as_deref(),
                        recovered,
                        self.input_refusal.is_pending(),
                    ) {
                        self.diagnostic = None;
                    }
                    changed = true;
                }
                Err(error) if error.is_stale_input() => {
                    // Input for an old presentation must never go to its replacement.
                    let dropped = self.pending_input.pop_front().expect("front input exists");
                    self.pending_input_bytes =
                        self.pending_input_bytes.saturating_sub(dropped.bytes);
                    changed = true;
                }
                Err(error) if error.is_backpressure() => {
                    let diagnostic = if self.input_refusal.is_pending() {
                        INPUT_BUFFER_FULL_DIAGNOSTIC
                    } else {
                        INPUT_BUFFERED_DIAGNOSTIC
                    };
                    if self.diagnostic.as_deref() != Some(diagnostic) {
                        self.diagnostic = Some(diagnostic.to_owned());
                        changed = true;
                    }
                    return changed;
                }
                Err(error) => {
                    self.pending_input.clear();
                    self.pending_input_bytes = 0;
                    self.input_refusal = InputRefusal::default();
                    self.diagnostic = Some(error.to_string());
                    return true;
                }
            }
        }
    }

    fn apply_font_zoom(
        &mut self,
        command: workspace::TerminalFontZoom,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        match self.workspace.zoom_terminal_font(command) {
            Ok(()) => {
                let appearance = self.workspace.snapshot().appearance().clone();
                self.sync_terminal_font(window, &appearance);
            }
            Err(error) => self.diagnostic = Some(error.to_string()),
        }
        cx.notify();
    }

    fn sync_terminal_font(&mut self, window: &Window, appearance: &workspace::Appearance) {
        if terminal_font_changed(
            &self.measured_font.0,
            self.measured_font.1,
            appearance.font_family(),
            appearance.font_size(),
        ) {
            self.measured_font = (appearance.font_family().to_owned(), appearance.font_size());
            self.terminal_metrics = measure_terminal_metrics(window, appearance);
            self.resize_for_window(window);
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn resize_for_window(&mut self, window: &Window) {
        let bounds = window.bounds();
        let snapshot = self.workspace.snapshot();
        let navigation_width = self.navigation_width(&snapshot);
        let (_, _, canvas_width, canvas_height) = workspace_canvas_rect(
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            navigation_width,
        );
        self.rex_dimensions = (canvas_width, canvas_height);
        if snapshot.rex_window().is_some() {
            return;
        }
        let (_, _, content_width, content_height) = single_terminal_content_rect(
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            navigation_width,
        );
        let (columns, rows) = terminal_grid_size(
            content_width,
            content_height,
            self.terminal_metrics.cell_width,
            self.terminal_metrics.line_height,
        );
        let pixel_width = content_width.min(f32::from(u16::MAX)) as u16;
        let pixel_height = content_height.min(f32::from(u16::MAX)) as u16;
        let resize = TerminalResize {
            columns,
            rows,
            pixel_width,
            pixel_height,
        };
        if let Some(presentation_id) = terminal_presentation_id(snapshot.content()) {
            let _accepted = self.enqueue_input(presentation_id, PendingUiInput::Resize(resize));
        } else if let Err(error) = self.workspace.resize_with_pixels(
            resize.columns,
            resize.rows,
            resize.pixel_width,
            resize.pixel_height,
        ) {
            self.diagnostic = Some(error.to_string());
        }
    }

    fn resolve_paste(
        &mut self,
        presentation: u64,
        paste_id: u64,
        approve: bool,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self
            .workspace
            .resolve_terminal_paste(presentation, paste_id, approve)
            && !error.is_stale_input()
        {
            self.diagnostic = Some(error.to_string());
        }
        let _changed = self.flush_pending_input();
        cx.notify();
    }

    fn terminal_element(
        &mut self,
        presentation_id: u64,
        surface: &Arc<SurfaceStore>,
        snapshot: &workspace::WorkspaceSnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let frame = surface.load();
        let identity = Arc::as_ptr(surface).cast::<()>() as usize;
        if self.observed_surface_identity != Some(identity) {
            self.paint_cache.clear();
        }
        let appearance = snapshot.appearance();
        let cursor_override = (!appearance.allow_shell_integration_cursor()).then(|| {
            match appearance.cursor_style() {
                CursorStyle::Block => CursorShape::Block,
                CursorStyle::Bar => CursorShape::Bar,
                CursorStyle::Underline => CursorShape::Underline,
            }
        });
        let rows = self.paint_cache.update(&frame, cursor_override).to_vec();
        self.observed_surface_identity = Some(identity);
        self.observed_surface_generation = frame.generation();
        let terminal =
            self.terminal_surface_element(presentation_id, appearance, &frame, rows, true, cx);

        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .px(px(TERMINAL_PAD_X))
            .py(px(TERMINAL_PAD_Y))
            .bg(theme::content(appearance.background()))
            .child(terminal)
    }

    fn terminal_surface_element(
        &self,
        presentation_id: u64,
        appearance: &workspace::Appearance,
        frame: &SurfaceFrame,
        rows: Vec<Arc<Vec<PaintRun>>>,
        track_focus: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hover = self
            .links
            .hover
            .filter(|hover| hover.presentation_id == presentation_id);
        let hover_link = hover
            .and_then(|hover| frame.hyperlink_at(hover.cell.0, hover.cell.1))
            .and_then(|target| {
                let host = self.workspace.link_host_for_presentation(presentation_id)?;
                let action = match model::link_policy::decide(
                    target,
                    model::link_policy::LinkKind::Osc8,
                    host,
                ) {
                    model::link_policy::LinkDecision::OpenExternally(_) => "Ctrl+click to open",
                    model::link_policy::LinkDecision::Preview(_) => "Ctrl+click to preview",
                    model::link_policy::LinkDecision::Refuse(_) => return None,
                };
                Some((target.to_owned(), action))
            });
        let mut element = div()
            .id(("terminal-surface", presentation_id))
            .when(track_focus, |el| el.track_focus(&self.focus))
            .flex()
            .flex_col()
            .flex_1()
            .overflow_hidden()
            .bg(theme::content(appearance.background()))
            .text_color(theme::content(appearance.foreground()))
            .font_family(appearance.font_family().to_owned())
            .text_size(px(f32::from(appearance.font_size())))
            .line_height(px(self.terminal_metrics.line_height))
            .font_weight(FontWeight::NORMAL)
            .when(
                hover_link.is_some() && hover.is_some_and(|hover| hover.control),
                |element| element.cursor(gpui::CursorStyle::PointingHand),
            )
            .when_some(hover_link, |element, (target, action)| {
                element.tooltip(move |_, cx| sidebar::tooltip(format!("{target}\n{action}"), cx))
            })
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.on_key_down(presentation_id, event, window, cx);
            }))
            .on_key_up(cx.listener(move |this, event, window, cx| {
                this.on_key_up(presentation_id, event, window, cx);
            }));
        for button in [
            GpuiMouseButton::Left,
            GpuiMouseButton::Middle,
            GpuiMouseButton::Right,
        ] {
            element = element
                .on_mouse_down(
                    button,
                    cx.listener(move |this, event, window, cx| {
                        this.on_mouse_down(presentation_id, event, window, cx);
                    }),
                )
                .on_mouse_up(
                    button,
                    cx.listener(move |this, event, window, cx| {
                        this.on_mouse_up(presentation_id, event, window, cx);
                    }),
                )
                .on_mouse_up_out(
                    button,
                    cx.listener(move |this, event, window, cx| {
                        this.on_mouse_up(presentation_id, event, window, cx);
                    }),
                );
        }
        element
            .on_mouse_move(cx.listener(move |this, event, window, cx| {
                this.on_mouse_move(presentation_id, event, window, cx);
            }))
            .on_scroll(cx.listener(move |this, event, window, cx| {
                this.on_scroll_wheel(presentation_id, event, window, cx);
            }))
            .children(rows.into_iter().map(|row| {
                div()
                    .flex()
                    .flex_none()
                    .h(px(self.terminal_metrics.line_height))
                    .whitespace_nowrap()
                    .children(
                        row.iter()
                            .cloned()
                            .map(|run| paint_run_element(run, self.terminal_metrics.cell_width)),
                    )
                    .into_any_element()
            }))
    }

    fn content_element(
        &mut self,
        snapshot: &workspace::WorkspaceSnapshot,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if snapshot.has_sidebar_hosts() {
            return self.application_shell(snapshot, cx);
        }
        match snapshot.content() {
            WorkspaceContent::Shell => Self::no_hosts_landing_element(cx),
            WorkspaceContent::Loading => centered("Discovering sessions…"),
            WorkspaceContent::Error { message } => div()
                .size_full()
                .flex()
                .flex_col()
                .gap_3()
                .items_center()
                .justify_center()
                .text_color(theme::TEXT_SOFT)
                .child(message.clone())
                .child(
                    div()
                        .id("retry-wsl")
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(theme::CONTROL)
                        .child("Retry")
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .into_any_element(),
            WorkspaceContent::Attaching {
                endpoint, session, ..
            } => centered(format!("Attaching to {endpoint} · {session}…")),
            WorkspaceContent::SessionEnded {
                host_id, session, ..
            } => Self::session_ended_element(snapshot.hosts(), host_id, session, cx),
            WorkspaceContent::Ready { endpoint, sessions } => {
                Self::ready_element(endpoint, sessions, None, cx)
            }
            WorkspaceContent::Terminal {
                endpoint: _,
                session: _,
                presentation_id,
                surface,
                ..
            } => div()
                .size_full()
                .px(px(WORKSPACE_FRAME_INSET))
                .pb(px(WORKSPACE_FRAME_INSET))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .rounded(px(theme::RADIUS_MD))
                        .border_1()
                        .border_color(theme::LINE)
                        .bg(theme::content(snapshot.appearance().background()))
                        .overflow_hidden()
                        .child(self.terminal_element(*presentation_id, surface, snapshot, cx))
                        .children(self.pane_find_bar(cx)),
                )
                .into_any_element(),
        }
    }

    #[allow(clippy::too_many_lines)] // Composes the sidebar and framed workspace canvas together.
    fn application_shell(
        &mut self,
        snapshot: &workspace::WorkspaceSnapshot,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let hosts = snapshot.hosts();
        let selected = snapshot
            .selected_host()
            .and_then(|id| hosts.iter().find(|host| host.id() == id));
        #[cfg(windows)]
        let t3_main = self.render_t3_view_pane(cx);
        #[cfg(not(windows))]
        let t3_main: Option<gpui::AnyElement> = None;
        let main = if let Some(t3_main) = t3_main {
            t3_main
        } else if let Some(rex) = snapshot.rex_window() {
            let pane_height = rex_window::pane_canvas_height(rex, self.rex_dimensions.1);
            if self.rex_drag.is_none()
                && let Err(e) = self.workspace.resize_rex_window(
                    self.rex_dimensions.0,
                    pane_height,
                    self.terminal_metrics.cell_width,
                    self.terminal_metrics.line_height,
                )
            {
                self.diagnostic = Some(e.to_string());
            }
            self.rex_paint
                .retain(|id, _| rex.panes.iter().any(|p| p.presentation_id == *id));
            if !rex.has_view
                && let Some(panel) = self.session_restore_panel(hosts, cx)
            {
                panel
            } else {
                self.rex_window_element(snapshot, rex, cx)
            }
        } else {
            match snapshot.content() {
                WorkspaceContent::Terminal {
                    endpoint: _,
                    session: _,
                    presentation_id,
                    surface,
                    ..
                } => self
                    .terminal_element(*presentation_id, surface, snapshot, cx)
                    .into_any_element(),
                WorkspaceContent::Attaching {
                    endpoint, session, ..
                } => self
                    .session_restore_panel(hosts, cx)
                    .unwrap_or_else(|| centered(format!("Attaching to {endpoint} · {session}…"))),
                WorkspaceContent::SessionEnded {
                    host_id, session, ..
                } => Self::session_ended_element(hosts, host_id, session, cx),
                WorkspaceContent::Loading => self
                    .session_restore_panel(hosts, cx)
                    .unwrap_or_else(|| centered("Starting WSL and discovering sessions…")),
                WorkspaceContent::Error { message } => self
                    .session_restore_panel(hosts, cx)
                    .unwrap_or_else(|| centered(message.clone())),
                WorkspaceContent::Shell if hosts.is_empty() => centered("Choose a T3 thread."),
                WorkspaceContent::Shell | WorkspaceContent::Ready { .. } => {
                    self.session_restore_panel(hosts, cx).unwrap_or_else(|| {
                        if let Some(host) = selected {
                            Self::host_landing_element(host, cx)
                        } else {
                            Self::no_hosts_landing_element(cx)
                        }
                    })
                }
            }
        };
        let has_terminal_surface = snapshot.rex_window().is_some()
            || matches!(snapshot.content(), WorkspaceContent::Terminal { .. });
        let frame_bg = if has_terminal_surface {
            theme::content(snapshot.appearance().background())
        } else {
            theme::PANEL
        };
        let mut shell = div().size_full().flex().min_w_0();
        if self.sidebar_visible {
            shell = shell.child(self.workspace_tree(snapshot, cx));
        }
        shell
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .when(!self.sidebar_visible, |el| el.pl(px(WORKSPACE_FRAME_INSET)))
                    .pr(px(WORKSPACE_FRAME_INSET))
                    .pb(px(WORKSPACE_FRAME_INSET))
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .rounded(px(theme::RADIUS_MD))
                            .border_1()
                            .border_color(theme::LINE)
                            .bg(frame_bg)
                            .overflow_hidden()
                            .child(main)
                            .children(self.pane_find_bar(cx)),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_lines)] // Keep the native title bar and its controls in one composition.
    fn title_bar(
        &self,
        snapshot: &workspace::WorkspaceSnapshot,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let keyboard = self.workspace.configured_keyboard();
        let verb = if self.sidebar_visible { "Hide" } else { "Show" };
        let toggle_label = keyboard
            .binding(workspace::ShortcutAction::ToggleSidebar)
            .map_or_else(
                || format!("{verb} sidebar"),
                |binding| format!("{verb} sidebar ({})", binding.display()),
            );
        let palette_binding = keyboard.binding(workspace::ShortcutAction::CommandPalette);
        let palette_tooltip = palette_binding.as_ref().map_or_else(
            || "Command Palette".to_owned(),
            |binding| format!("Command Palette ({})", binding.display()),
        );
        let window_width = f32::from(window.bounds().size.width);
        let has_update = self.workspace.update_state().has_actionable_update();
        let sidebar_aligned = self.sidebar_visible && snapshot.has_sidebar_hosts();
        let keycaps_width = palette_binding
            .as_ref()
            .map_or(0.0, |chord| keycap_badges_width(&keycap_tokens(chord)));
        let layout = title_bar_layout(window_width, sidebar_aligned, has_update, keycaps_width);
        let maximized = matches!(window.window_bounds(), gpui::WindowBounds::Maximized(_));
        let context = title_bar_context(snapshot);
        let toggle_tip = toggle_label.clone();

        let brand_drag = div()
            .id("window-brand-drag-region")
            .h_full()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(GpuiMouseButton::Left, |event, window, _| {
                if event.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            })
            .child(
                div()
                    .pl(px(theme::SPACE_1))
                    .text_size(px(theme::TEXT_BODY))
                    .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::TEXT)
                    .truncate()
                    .child(WINDOW_TITLE),
            );

        let left_zone = div()
            .when(layout.left == TitleBarLeftMode::AlignedToSidebar, |el| {
                el.w(px(TITLEBAR_SIDEBAR_LEFT_WIDTH))
            })
            .h_full()
            .flex_shrink(1.0)
            .min_w(px(TITLEBAR_TOGGLE_ONLY_WIDTH))
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_1))
            .child(
                div()
                    .id("toggle-sidebar")
                    .size(px(28.0))
                    .flex_none()
                    .rounded(px(theme::RADIUS_SM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::HOVER))
                    .tooltip(move |_, cx| sidebar::tooltip(toggle_tip.clone(), cx))
                    .child(icon(Icon::PanelLeft, theme::ICON_MD, theme::TEXT_SECONDARY))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_sidebar(window, cx);
                    })),
            )
            .when(layout.left != TitleBarLeftMode::ToggleOnly, |el| {
                el.child(brand_drag)
            });

        let mut center_drag = div()
            .id("window-drag-region")
            .h_full()
            .flex_1()
            .min_w_0()
            .pl(px(theme::SPACE_1))
            .pr(px(theme::SPACE_2))
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .overflow_hidden()
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(GpuiMouseButton::Left, |event, window, _| {
                if event.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            });
        if let Some((session_icon, primary, host_label)) = context {
            center_drag = center_drag
                .child(icon(session_icon, 15.0, theme::TEXT_SECONDARY))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(theme::TEXT_BODY))
                        .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::TEXT)
                        .child(primary),
                )
                .when(!host_label.is_empty(), |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_size(px(theme::TEXT_BODY))
                            .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
                            .text_color(theme::TEXT_MUTED)
                            .child(host_label),
                    )
                });
        }

        let mut search_button = div()
            .id("open-command-palette")
            .flex_none()
            .h(px(28.0))
            .rounded(px(theme::RADIUS_SM))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style.bg(theme::HOVER).text_color(theme::TEXT))
            .tooltip(move |_, cx| sidebar::tooltip(palette_tooltip.clone(), cx))
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_command_palette(window, cx);
            }));
        if layout.search == TitleBarSearchMode::IconOnly {
            search_button = search_button.w(px(28.0)).child(icon(
                Icon::Search,
                theme::ICON_MD,
                theme::TEXT_SECONDARY,
            ));
        } else {
            search_button = search_button
                .px(px(theme::SPACE_2))
                .gap(px(theme::SPACE_2))
                .border_1()
                .border_color(theme::LINE)
                .child(icon(Icon::Search, theme::ICON_SM, theme::TEXT_MUTED))
                .child(
                    div()
                        .text_size(px(theme::TEXT_LABEL))
                        .line_height(px(theme::TEXT_LABEL_LINE_HEIGHT))
                        .text_color(theme::TEXT_SECONDARY)
                        .child("Search"),
                )
                .when(layout.search == TitleBarSearchMode::FullWithKeycaps, |el| {
                    el.when_some(palette_binding.as_ref(), |el, chord| {
                        el.child(keycap_badges(chord))
                    })
                });
        }

        div()
            .h(px(APP_TITLEBAR_HEIGHT))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .pl(px(TITLEBAR_LEFT_PADDING))
            .bg(theme::CHROME)
            .child(left_zone)
            .child(center_drag)
            .when(has_update, |element| {
                element.child(
                    div()
                        .id("open-update-notice")
                        .flex_none()
                        .h(px(24.0))
                        .px(px(theme::SPACE_2))
                        .mr(px(theme::SPACE_2))
                        .rounded(px(theme::RADIUS_SM))
                        .flex()
                        .items_center()
                        .bg(theme::ACCENT_FILL)
                        .text_size(px(theme::TEXT_CAPTION))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::ON_FILL)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                        .child("Update")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_settings(window, cx);
                            if let Some(dialog) = &mut this.settings_dialog {
                                dialog.pane = SettingsPane::About;
                                dialog.sidebar_focus = Some(SettingsPane::About);
                            }
                            cx.notify();
                        })),
                )
            })
            .child(search_button)
            .child(
                div()
                    .id("open-settings")
                    .ml(px(theme::SPACE_1))
                    .size(px(28.0))
                    .flex_none()
                    .rounded(px(theme::RADIUS_SM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::HOVER))
                    .tooltip(|_, cx| sidebar::tooltip("Settings".to_owned(), cx))
                    .child(icon(Icon::Settings, theme::ICON_MD, theme::TEXT_SECONDARY))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings(window, cx);
                    })),
            )
            .child(
                div()
                    .w(px(1.0))
                    .h(px(16.0))
                    .mx(px(theme::SPACE_2))
                    .flex_none()
                    .bg(theme::LINE),
            )
            .child(window_control(
                "window-minimize",
                Icon::Minus,
                WindowControlArea::Min,
            ))
            .child(window_control(
                "window-maximize",
                if maximized { Icon::Copy } else { Icon::Square },
                WindowControlArea::Max,
            ))
            .child(window_close_control(cx))
            .on_mouse_down(GpuiMouseButton::Right, |event, window, _| {
                window.show_window_menu(event.position);
            })
            .child(
                div()
                    .id("sidebar-shortcut-description")
                    .absolute()
                    .invisible()
                    .child(toggle_label),
            )
            .into_any_element()
    }

    fn new_session_overlay(
        &self,
        snapshot: &workspace::WorkspaceSnapshot,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let draft = self.new_session.as_ref()?;
        let empty = draft.name.trim().is_empty();
        let validation = new_session_validation(snapshot, draft);
        let can_create = !empty && validation.is_none();
        let focused = self.create_focus.is_focused(window);

        Some(
            div()
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::SCRIM)
                .child(
                    div()
                        .id("new-session-dialog")
                        .track_focus(&self.create_focus)
                        .w(px(460.0))
                        .flex()
                        .flex_col()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .bg(theme::RAISED)
                        .shadow_lg()
                        .on_key_down(cx.listener(|this, event, window, cx| {
                            this.on_new_session_key_down(event, window, cx);
                        }))
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_b_1()
                                .border_color(theme::LINE)
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::TEXT)
                                .child(match draft.kind {
                                    NewSessionKind::Tmux => "New tmux session",
                                    NewSessionKind::Herdr => "New Herdr session",
                                    NewSessionKind::Zellij => "New Zellij session",
                                }),
                        )
                        .child(Self::new_session_name_input(draft, focused, cx))
                        .children(validation.map(|message| {
                            div()
                                .px_4()
                                .pb_3()
                                .text_xs()
                                .text_color(theme::DANGER)
                                .child(message)
                        }))
                        .child(Self::new_session_actions(can_create, cx)),
                )
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_lines)] // Declarative GPUI dialog hierarchy.
    fn project_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let dialog = self.project_dialog.as_ref()?;
        let focused = self.project_focus.is_focused(window);
        let (title, body, action_label, submitting, can_submit, error) = match dialog {
            ProjectDialog::Add {
                host_id,
                endpoint,
                kind,
                path,
                picked_path,
                submitting,
                error,
                ..
            } => {
                let remote = self
                    .workspace
                    .snapshot()
                    .hosts()
                    .iter()
                    .any(|host| host.id() == host_id && host.is_ssh());
                let effective_path = if *picked_path {
                    path.as_str()
                } else {
                    path.trim()
                };
                let is_directory = *kind == AddProjectKind::Directory;
                let contains_dollar = is_directory
                    && workspace::directory_path_has_unsupported_dollar(effective_path, remote);
                let valid = workspace::is_absolute_project_path_input(effective_path)
                    && (!remote || effective_path.starts_with('/'))
                    && !contains_dollar;
                let text = if path.is_empty() && !focused {
                    if remote {
                        "Absolute path on the SSH host"
                    } else if is_directory {
                        "Choose a folder or enter an absolute directory path"
                    } else {
                        "Choose a folder or enter an absolute path"
                    }
                    .to_owned()
                } else if path.is_empty() {
                    "▏".to_owned()
                } else {
                    format!("{path}▏")
                };
                let segmented = div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .p(px(2.0))
                    .rounded_md()
                    .bg(theme::FIELD)
                    .border_1()
                    .border_color(theme::LINE)
                    .child(
                        div()
                            .id("add-kind-project")
                            .flex_1()
                            .py_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .bg(if is_directory {
                                theme::FIELD
                            } else {
                                theme::SELECTED
                            })
                            .text_color(if is_directory {
                                theme::TEXT_MUTED
                            } else {
                                theme::TEXT
                            })
                            .child("Git Project")
                            .when(!*submitting, |element| {
                                element
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(ProjectDialog::Add { kind, error, .. }) =
                                            &mut this.project_dialog
                                        {
                                            *kind = AddProjectKind::Project;
                                            *error = None;
                                            cx.notify();
                                        }
                                    }))
                            }),
                    )
                    .child(
                        div()
                            .id("add-kind-directory")
                            .flex_1()
                            .py_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .bg(if is_directory {
                                theme::SELECTED
                            } else {
                                theme::FIELD
                            })
                            .text_color(if is_directory {
                                theme::TEXT
                            } else {
                                theme::TEXT_MUTED
                            })
                            .child("Directory")
                            .when(!*submitting, |element| {
                                element
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(ProjectDialog::Add { kind, error, .. }) =
                                            &mut this.project_dialog
                                        {
                                            *kind = AddProjectKind::Directory;
                                            *error = None;
                                            cx.notify();
                                        }
                                    }))
                            }),
                    );
                let helper_text = if is_directory {
                    "Registers a folder with kwt so you can open a session there and browse its subfolders in the sidebar without requiring Git."
                } else {
                    "Registers a Git repository with kwt so you can manage worktrees and branch sessions."
                };
                let input = div()
                    .id("kwt-project-path-input")
                    .px_3()
                    .h(px(38.0))
                    .flex_1()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .border_1()
                    .border_color(if focused {
                        theme::ACCENT
                    } else {
                        theme::OUTLINE
                    })
                    .bg(theme::FIELD)
                    .cursor_text()
                    .text_sm()
                    .text_color(if path.is_empty() && !focused {
                        theme::TEXT_MUTED
                    } else {
                        theme::TEXT
                    })
                    .child(text)
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.project_focus, cx);
                        cx.notify();
                    }))
                    .into_any_element();
                let path_row =
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(input)
                        .when(!remote, |row| {
                            row.child(
                                div()
                                    .id("browse-kwt-project")
                                    .h(px(38.0))
                                    .px_3()
                                    .flex()
                                    .items_center()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(theme::OUTLINE)
                                    .text_sm()
                                    .text_color(if *submitting {
                                        theme::TEXT_MUTED
                                    } else {
                                        theme::TEXT_SOFT
                                    })
                                    .child("Browse…")
                                    .when(!*submitting, |element| {
                                        element
                                            .cursor_pointer()
                                            .hover(|style| style.bg(theme::HOVER))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.browse_for_project(cx);
                                            }))
                                    }),
                            )
                        });
                let body = div()
                    .m_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(segmented)
                    .child(path_row)
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child(helper_text),
                    )
                    .into_any_element();
                let validation_error = if contains_dollar {
                    Some("Directory paths containing '$' are not supported by kwt.")
                } else {
                    error.as_deref()
                };
                let title = match (is_directory, remote) {
                    (false, true) => format!("Add Project on {endpoint}"),
                    (false, false) => "Add Project".to_owned(),
                    (true, true) => format!("Add Directory on {endpoint}"),
                    (true, false) => "Add Directory".to_owned(),
                };
                let button_label = match (*submitting, is_directory) {
                    (true, _) => "Adding…",
                    (false, false) => "Add Project",
                    (false, true) => "Add Directory",
                };
                (
                    title,
                    body,
                    button_label,
                    *submitting,
                    valid && !*submitting,
                    validation_error,
                )
            }
            ProjectDialog::Remove {
                endpoint,
                name,
                path,
                submitting,
                error,
                ..
            } => {
                let body = div()
                    .px_4()
                    .py_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .text_color(theme::TEXT_SOFT)
                    .child(format!("Remove “{name}” from {endpoint}?"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child(path.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child("The repository, worktrees, and tmux sessions are not deleted."),
                    )
                    .into_any_element();
                (
                    "Remove Project".to_owned(),
                    body,
                    if *submitting { "Removing…" } else { "Remove" },
                    *submitting,
                    !*submitting,
                    error.as_deref(),
                )
            }
            ProjectDialog::RemoveDirectory {
                host_name,
                name,
                path,
                submitting,
                error,
                ..
            } => {
                let body = div()
                    .px_4()
                    .py_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .text_color(theme::TEXT_SOFT)
                    .child(format!(
                        "Remove “{name}” on {host_name} from registered directories?"
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child(path.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child(
                                "Files, nested project and directory registrations, and running sessions are preserved.",
                            ),
                    )
                    .into_any_element();
                (
                    "Remove Directory".to_owned(),
                    body,
                    if *submitting {
                        "Removing…"
                    } else {
                        "Remove Directory"
                    },
                    *submitting,
                    !*submitting,
                    error.as_deref(),
                )
            }
            ProjectDialog::NewWorktree {
                project_name,
                branch,
                mode,
                selected_source,
                selected_pull_request,
                branches,
                pull_requests,
                loading,
                loaded,
                submitting,
                error,
                ..
            } => {
                let visible_branches = visible_kwt_branch_candidates(branches, branch);
                let visible_pull_requests = visible_kwt_pull_requests(pull_requests, branch);
                let text = if branch.is_empty() && !focused {
                    match mode {
                        NewWorktreeMode::Branch => "Branch name".to_owned(),
                        NewWorktreeMode::PullRequest => {
                            "Pull request number, title, or URL".to_owned()
                        }
                    }
                } else if branch.is_empty() {
                    "▏".to_owned()
                } else {
                    format!("{branch}▏")
                };
                let tabs = div()
                    .flex()
                    .gap_1()
                    .child(
                        div()
                            .id("new-worktree-branch-mode")
                            .px_3()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if *mode == NewWorktreeMode::Branch {
                                theme::SELECTED
                            } else {
                                theme::PANEL
                            })
                            .text_xs()
                            .child("Branch")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switch_new_worktree_mode(NewWorktreeMode::Branch, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("new-worktree-pr-mode")
                            .px_3()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if *mode == NewWorktreeMode::PullRequest {
                                theme::SELECTED
                            } else {
                                theme::PANEL
                            })
                            .text_xs()
                            .child("Pull Request")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switch_new_worktree_mode(NewWorktreeMode::PullRequest, cx);
                            })),
                    );
                let mut body = div().m_4().flex().flex_col().gap_2().child(tabs).child(
                    div()
                        .id("kwt-worktree-branch-input")
                        .px_3()
                        .h(px(38.0))
                        .flex()
                        .items_center()
                        .rounded_md()
                        .border_1()
                        .border_color(if focused {
                            theme::ACCENT
                        } else {
                            theme::OUTLINE
                        })
                        .bg(theme::FIELD)
                        .cursor_text()
                        .text_sm()
                        .text_color(if branch.is_empty() && !focused {
                            theme::TEXT_MUTED
                        } else {
                            theme::TEXT
                        })
                        .child(text)
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.project_focus, cx);
                            cx.notify();
                        })),
                );
                if *loading {
                    body = body.child(div().text_xs().text_color(theme::TEXT_MUTED).child(
                        match mode {
                            NewWorktreeMode::Branch => "Loading branches…",
                            NewWorktreeMode::PullRequest => "Loading pull requests…",
                        },
                    ));
                } else if *mode == NewWorktreeMode::Branch {
                    let mut candidates = div()
                        .id("kwt-branch-candidates")
                        .max_h(px(196.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_1();
                    for (index, candidate) in visible_branches.into_iter().enumerate() {
                        let name = candidate.name().to_owned();
                        let source = candidate.source().to_owned();
                        let selected = branch == &name
                            && selected_source
                                .as_deref()
                                .is_some_and(|value| value == source);
                        let detail = if candidate.is_remote() {
                            format!("{}  ·  {}", candidate.name(), candidate.source())
                        } else {
                            candidate.name().to_owned()
                        };
                        candidates = candidates.child(
                            div()
                                .id(("kwt-branch-candidate", index))
                                .h(px(28.0))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded_sm()
                                .cursor_pointer()
                                .bg(if selected {
                                    theme::SELECTED
                                } else {
                                    theme::PANEL
                                })
                                .text_xs()
                                .text_color(theme::TEXT_SOFT)
                                .hover(|style| style.bg(theme::HOVER))
                                .child(detail)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(ProjectDialog::NewWorktree {
                                        branch,
                                        selected_source,
                                        error,
                                        ..
                                    }) = &mut this.project_dialog
                                    {
                                        branch.clone_from(&name);
                                        *selected_source = Some(source.clone());
                                        *error = None;
                                    }
                                    window.focus(&this.project_focus, cx);
                                    cx.notify();
                                })),
                        );
                    }
                    body = body.child(candidates);
                } else {
                    let mut candidates = div()
                        .id("kwt-pull-request-candidates")
                        .max_h(px(240.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_1();
                    for (index, pull_request) in visible_pull_requests.into_iter().enumerate() {
                        let id = pull_request.id().to_owned();
                        let selected = selected_pull_request.as_deref() == Some(id.as_str());
                        let imported = pull_request.imported();
                        let title = format!(
                            "#{}  {}{}",
                            pull_request.number(),
                            pull_request.title(),
                            if pull_request.draft() {
                                "  ·  draft"
                            } else {
                                ""
                            }
                        );
                        let detail = format!(
                            "{}  ·  {}",
                            pull_request.author(),
                            pull_request.source_branch()
                        );
                        candidates = candidates.child(
                            div()
                                .id(("kwt-pull-request-candidate", index))
                                .px_2()
                                .py_1()
                                .flex()
                                .flex_col()
                                .rounded_sm()
                                .cursor_pointer()
                                .bg(if selected {
                                    theme::SELECTED
                                } else {
                                    theme::PANEL
                                })
                                .text_xs()
                                .text_color(theme::TEXT_SOFT)
                                .hover(|style| style.bg(theme::HOVER))
                                .child(title)
                                .child(div().text_color(theme::TEXT_MUTED).child(if imported {
                                    format!("{detail}  ·  imported")
                                } else {
                                    detail
                                }))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(ProjectDialog::NewWorktree {
                                        branch,
                                        mode: NewWorktreeMode::PullRequest,
                                        selected_pull_request,
                                        error,
                                        ..
                                    }) = &mut this.project_dialog
                                    {
                                        branch.clone_from(&id);
                                        *selected_pull_request = Some(id.clone());
                                        *error = None;
                                    }
                                    window.focus(&this.project_focus, cx);
                                    cx.notify();
                                })),
                        );
                    }
                    body = body.child(candidates);
                }
                (
                    format!("New worktree · {project_name}"),
                    body.into_any_element(),
                    if *submitting {
                        "Creating…"
                    } else if *mode == NewWorktreeMode::PullRequest {
                        "Import"
                    } else {
                        "Create"
                    },
                    *submitting,
                    match mode {
                        NewWorktreeMode::Branch => {
                            can_create_worktree(branch, *loaded, *loading, *submitting)
                        }
                        NewWorktreeMode::PullRequest => {
                            *loaded
                                && !*loading
                                && !*submitting
                                && pull_request_import_selector(
                                    pull_requests,
                                    branch,
                                    selected_pull_request.as_deref(),
                                )
                                .is_some()
                        }
                    },
                    error.as_deref(),
                )
            }
            ProjectDialog::RemoveWorktree {
                target,
                submitting,
                error,
            } => {
                let session_copy = if target.session_was_running {
                    " Its live tmux session will be terminated first."
                } else {
                    ""
                };
                let checking = target.authority.is_none() && error.is_none();
                let review_again = target.authority.is_none() && error.is_some();
                let body = div()
                    .px_4()
                    .py_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .text_color(theme::TEXT_SOFT)
                    .child(format!(
                        "Remove “{}” from {} on {}?{}",
                        target.branch, target.project_name, target.open.endpoint, session_copy
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child(target.open.worktree_path.clone()),
                    )
                    .when(target.force_required, |body| {
                        body.child(
                            div()
                                .text_color(theme::DANGER)
                                .child("Force removal permanently discards all staged, unstaged, and untracked changes in this worktree."),
                        )
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child("The Git branch will be kept."),
                    )
                    .into_any_element();
                (
                    "Remove Worktree".to_owned(),
                    body,
                    if *submitting {
                        "Removing…"
                    } else if checking {
                        "Checking…"
                    } else if review_again {
                        "Review Again"
                    } else if target.force_required {
                        "Force Remove Worktree"
                    } else {
                        "Remove Worktree"
                    },
                    *submitting,
                    (target.authority.is_some() || review_again) && !*submitting,
                    error.as_deref(),
                )
            }
        };

        Some(
            div()
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::SCRIM)
                .child(
                    div()
                        .id("kwt-project-dialog")
                        .track_focus(&self.project_focus)
                        .w(px(460.0))
                        .flex()
                        .flex_col()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .bg(theme::RAISED)
                        .shadow_lg()
                        .on_key_down(cx.listener(|this, event, window, cx| {
                            this.on_project_dialog_key_down(event, window, cx);
                        }))
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_b_1()
                                .border_color(theme::LINE)
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::TEXT)
                                .child(title),
                        )
                        .child(body)
                        .children(error.map(|message| {
                            div()
                                .px_4()
                                .pb_3()
                                .text_xs()
                                .text_color(theme::DANGER)
                                .child(message.to_owned())
                        }))
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_t_1()
                                .border_color(theme::LINE)
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_2()
                                .child(
                                    div()
                                        .id("cancel-kwt-project")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .text_sm()
                                        .text_color(if submitting {
                                            theme::TEXT_MUTED
                                        } else {
                                            theme::TEXT_SOFT
                                        })
                                        .child("Cancel")
                                        .when(!submitting, |element| {
                                            element
                                                .cursor_pointer()
                                                .hover(|style| style.bg(theme::HOVER))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.cancel_project_dialog(window, cx);
                                                }))
                                        }),
                                )
                                .child(
                                    div()
                                        .id("submit-kwt-project")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .bg(if can_submit {
                                            theme::ACCENT_FILL
                                        } else {
                                            theme::CONTROL
                                        })
                                        .text_sm()
                                        .text_color(if can_submit {
                                            theme::ON_FILL
                                        } else {
                                            theme::TEXT_MUTED
                                        })
                                        .child(action_label)
                                        .when(can_submit, |element| {
                                            element.cursor_pointer().on_click(cx.listener(
                                                |this, _, _, cx| this.submit_project_dialog(cx),
                                            ))
                                        }),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn ssh_field_row(
        &self,
        label: &'static str,
        field: SshField,
        draft: &SshHostDraft,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let selected = self
            .settings_dialog
            .as_ref()
            .filter(|dialog| dialog.sidebar_focus.is_none())
            .and_then(|dialog| dialog.host_editor.as_ref())
            .is_some_and(|editor| editor.field == field);
        let value = ssh_draft_field(draft, field).unwrap_or_default();
        let placeholder = match field {
            SshField::Name => "Display name",
            SshField::Hostname => "Hostname or SSH alias",
            SshField::User
            | SshField::Port
            | SshField::SocketDirectory
            | SshField::ForwardAgent
            | SshField::Compression => "Optional",
            SshField::TmuxBinary => "Automatic",
        };
        let display = if value.is_empty() {
            if selected { "▏" } else { placeholder }.to_owned()
        } else if selected {
            format!("{value}▏")
        } else {
            value.to_owned()
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().text_color(theme::TEXT_MUTED).child(label))
            .child(
                div()
                    .id(("ssh-setting-field", field as usize))
                    .h(px(36.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        theme::ACCENT
                    } else {
                        theme::OUTLINE
                    })
                    .bg(theme::FIELD)
                    .cursor_text()
                    .text_sm()
                    .text_color(if value.is_empty() && !selected {
                        theme::TEXT_MUTED
                    } else {
                        theme::TEXT
                    })
                    .child(display)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.sidebar_focus = None;
                            if let Some(editor) = &mut dialog.host_editor {
                                editor.field = field;
                            }
                        }
                        window.focus(&this.settings_focus, cx);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn ssh_forward_agent_row(
        &self,
        draft: &SshHostDraft,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let keyboard_focused = self
            .settings_dialog
            .as_ref()
            .filter(|dialog| dialog.sidebar_focus.is_none())
            .and_then(|dialog| dialog.host_editor.as_ref())
            .is_some_and(|editor| editor.field == SshField::ForwardAgent);
        let options = [
            ("SSH configuration", None),
            ("On", Some(true)),
            ("Off", Some(false)),
        ];
        let mut picker = div()
            .flex()
            .items_center()
            .gap_1()
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(if keyboard_focused {
                theme::ACCENT
            } else {
                theme::OUTLINE
            })
            .bg(theme::FIELD);
        for (index, (label, choice)) in options.into_iter().enumerate() {
            let active = draft.forward_agent == choice;
            picker = picker.child(
                div()
                    .id(("ssh-forward-agent-option", index))
                    .px_3()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_xs()
                    .bg(if active {
                        theme::ACCENT_FILL
                    } else {
                        theme::FIELD
                    })
                    .text_color(if active {
                        theme::ON_FILL
                    } else {
                        theme::TEXT_SOFT
                    })
                    .hover(|style| {
                        style.bg(if active {
                            theme::ACCENT_FILL_HOVER
                        } else {
                            theme::HOVER
                        })
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.sidebar_focus = None;
                            if let Some(editor) = &mut dialog.host_editor {
                                editor.field = SshField::ForwardAgent;
                                editor.draft.forward_agent = choice;
                                editor.error = None;
                            }
                        }
                        window.focus(&this.settings_focus, cx);
                        cx.notify();
                    })),
            );
        }
        div()
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .rounded_md()
            .border_1()
            .border_color(if keyboard_focused {
                theme::ACCENT
            } else {
                theme::OUTLINE
            })
            .bg(theme::FIELD)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().child("Agent forwarding"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child("Allow remote sessions to use your local SSH agent."),
                    ),
            )
            .child(picker)
            .into_any_element()
    }

    fn ssh_compression_row(
        &self,
        draft: &SshHostDraft,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let keyboard_focused = self
            .settings_dialog
            .as_ref()
            .filter(|dialog| dialog.sidebar_focus.is_none())
            .and_then(|dialog| dialog.host_editor.as_ref())
            .is_some_and(|editor| editor.field == SshField::Compression);
        let enabled = draft.compression;
        div()
            .id("ssh-compression-toggle")
            .min_h(px(62.0))
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .rounded_md()
            .border_1()
            .border_color(if keyboard_focused {
                theme::ACCENT
            } else {
                theme::OUTLINE
            })
            .bg(theme::FIELD)
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().child("SSH compression"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child("Reduce network traffic on slow or congested links."),
                    ),
            )
            .child(
                div()
                    .w(px(38.0))
                    .h(px(22.0))
                    .p(px(3.0))
                    .flex()
                    .justify_end()
                    .when(!enabled, gpui::Styled::justify_start)
                    .rounded_full()
                    .bg(if enabled {
                        theme::ACCENT_FILL
                    } else {
                        theme::CONTROL
                    })
                    .child(div().size(px(16.0)).rounded_full().bg(theme::ON_FILL)),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(dialog) = &mut this.settings_dialog {
                    dialog.sidebar_focus = None;
                    if let Some(editor) = &mut dialog.host_editor {
                        editor.field = SshField::Compression;
                        editor.draft.compression = !editor.draft.compression;
                        editor.error = None;
                    }
                }
                window.focus(&this.settings_focus, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    fn appearance_theme_card(
        theme: TerminalTheme,
        draft: &AppearanceSettingsDraft,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let selected = draft.theme == theme;
        let (background, foreground) = theme
            .colors()
            .unwrap_or_else(|| appearance_preview_colors(draft));
        div()
            .id(("appearance-theme", theme as usize))
            .w(px(154.0))
            .h(px(88.0))
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(if selected {
                theme::ACCENT
            } else {
                theme::OUTLINE
            })
            .bg(if selected {
                theme::ACCENT_SOFT
            } else {
                theme::FIELD
            })
            .cursor_pointer()
            .child(
                div()
                    .h(px(34.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_sm()
                    .bg(theme::content(background))
                    .child(
                        div()
                            .font_family(draft.font_family.clone())
                            .text_sm()
                            .text_color(theme::content(foreground))
                            .child("$ _"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_sm()
                    .text_color(if selected {
                        theme::TEXT
                    } else {
                        theme::TEXT_SOFT
                    })
                    .child(theme.title())
                    .when(selected, |element| {
                        element.child(icon(Icon::Check, 14.0, theme::ACCENT))
                    }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(dialog) = &mut this.settings_dialog {
                    dialog.sidebar_focus = None;
                    dialog.appearance_editor.draft.theme = theme;
                    dialog.appearance_editor.field = AppearanceField::Theme;
                    dialog.appearance_editor.open_picker = None;
                    dialog.appearance_editor.error = None;
                }
                window.focus(&this.settings_focus, cx);
                let draft = this
                    .settings_dialog
                    .as_ref()
                    .map(|dialog| dialog.appearance_editor.draft.clone());
                if let Some(draft) = draft {
                    this.persist_appearance(&draft, window, cx);
                }
            }))
            .into_any_element()
    }

    fn appearance_select(
        &self,
        label: &'static str,
        value: String,
        field: AppearanceField,
        picker: AppearancePicker,
        open: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let selected = self.settings_dialog.as_ref().is_some_and(|dialog| {
            dialog.sidebar_focus.is_none() && dialog.appearance_editor.field == field
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().text_color(theme::TEXT_MUTED).child(label))
            .child(
                div()
                    .id(("appearance-select", field as usize))
                    .h(px(38.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        theme::ACCENT
                    } else {
                        theme::OUTLINE
                    })
                    .bg(theme::FIELD)
                    .cursor_pointer()
                    .text_sm()
                    .text_color(theme::TEXT)
                    .child(value)
                    .child(icon(
                        if open {
                            Icon::ChevronUp
                        } else {
                            Icon::ChevronDown
                        },
                        14.0,
                        theme::TEXT_MUTED,
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let opening_font_picker =
                            this.settings_dialog.as_ref().is_some_and(|dialog| {
                                picker == AppearancePicker::FontFamily
                                    && dialog.appearance_editor.open_picker != Some(picker)
                            });
                        if opening_font_picker {
                            this.ensure_appearance_font_families(cx);
                        }
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.sidebar_focus = None;
                            let editor = &mut dialog.appearance_editor;
                            editor.field = field;
                            editor.open_picker =
                                (editor.open_picker != Some(picker)).then_some(picker);
                            editor.error = None;
                        }
                        window.focus(&this.settings_focus, cx);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn appearance_font_options(
        editor: &AppearanceEditor,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut options = div()
            .id("appearance-font-options")
            .max_h(px(220.0))
            .overflow_y_scroll()
            .rounded_md()
            .border_1()
            .border_color(theme::OUTLINE)
            .bg(theme::FIELD);
        for (index, family) in editor.font_families.iter().enumerate() {
            let selected = family == &editor.draft.font_family;
            let selected_family = family.clone();
            options = options.child(
                div()
                    .id(("appearance-font-option", index))
                    .h(px(30.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .bg(if selected {
                        theme::SELECTED
                    } else {
                        theme::FIELD
                    })
                    .font_family(family.clone())
                    .text_sm()
                    .text_color(theme::TEXT)
                    .child(family.clone())
                    .when(selected, |element| {
                        element.child(icon(Icon::Check, 14.0, theme::ACCENT))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog
                                .appearance_editor
                                .draft
                                .font_family
                                .clone_from(&selected_family);
                            dialog.appearance_editor.open_picker = None;
                            dialog.appearance_editor.error = None;
                        }
                        let draft = this
                            .settings_dialog
                            .as_ref()
                            .map(|dialog| dialog.appearance_editor.draft.clone());
                        if let Some(draft) = draft {
                            this.persist_appearance(&draft, window, cx);
                        }
                    })),
            );
        }
        options.into_any_element()
    }

    fn appearance_size_options(
        editor: &AppearanceEditor,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut options = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::OUTLINE)
            .bg(theme::FIELD);
        for size in TERMINAL_FONT_SIZES {
            let selected = editor.draft.font_size == size.to_string();
            options = options.child(
                div()
                    .id(("appearance-size-option", usize::from(size)))
                    .w(px(54.0))
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if selected {
                        theme::ACCENT_SOFT
                    } else {
                        theme::PANEL
                    })
                    .text_sm()
                    .child(format!("{size} pt"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.appearance_editor.draft.font_size = size.to_string();
                            dialog.appearance_editor.open_picker = None;
                            dialog.appearance_editor.error = None;
                        }
                        let draft = this
                            .settings_dialog
                            .as_ref()
                            .map(|dialog| dialog.appearance_editor.draft.clone());
                        if let Some(draft) = draft {
                            this.persist_appearance(&draft, window, cx);
                        }
                    })),
            );
        }
        options.into_any_element()
    }

    fn appearance_color_field(
        &self,
        label: &'static str,
        value: &str,
        field: AppearanceField,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let selected = self.settings_dialog.as_ref().is_some_and(|dialog| {
            dialog.sidebar_focus.is_none() && dialog.appearance_editor.field == field
        });
        let display = if selected {
            format!("{value}▏")
        } else {
            value.to_owned()
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().text_color(theme::TEXT_MUTED).child(label))
            .child(
                div()
                    .id(("appearance-color-field", field as usize))
                    .h(px(38.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        theme::ACCENT
                    } else {
                        theme::OUTLINE
                    })
                    .bg(theme::FIELD)
                    .cursor_text()
                    .text_sm()
                    .child(display)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.sidebar_focus = None;
                            dialog.appearance_editor.field = field;
                            dialog.appearance_editor.open_picker = None;
                            dialog.appearance_editor.error = None;
                        }
                        window.focus(&this.settings_focus, cx);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn appearance_theme_section(
        draft: &AppearanceSettingsDraft,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut themes = div().flex().flex_wrap().gap_2();
        for theme in TerminalTheme::ALL {
            themes = themes.child(Self::appearance_theme_card(theme, draft, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Terminal theme"),
            )
            .child(themes)
            .child(
                div()
                    .text_xs()
                    .text_color(theme::TEXT_MUTED)
                    .child(draft.theme.summary()),
            )
            .into_any_element()
    }

    fn appearance_font_section(
        &self,
        editor: &AppearanceEditor,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let draft = &editor.draft;
        let font_open = editor.open_picker == Some(AppearancePicker::FontFamily);
        let size_open = editor.open_picker == Some(AppearancePicker::FontSize);
        let mut section = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Terminal font"),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(div().flex_1().child(self.appearance_select(
                        "Font family",
                        draft.font_family.clone(),
                        AppearanceField::FontFamily,
                        AppearancePicker::FontFamily,
                        font_open,
                        cx,
                    )))
                    .child(div().w(px(170.0)).child(self.appearance_select(
                        "Font size",
                        format!("{} pt", draft.font_size),
                        AppearanceField::FontSize,
                        AppearancePicker::FontSize,
                        size_open,
                        cx,
                    ))),
            );
        if font_open {
            section = section.child(Self::appearance_font_options(editor, cx));
        } else if size_open {
            section = section.child(Self::appearance_size_options(editor, cx));
        }
        section.into_any_element()
    }

    fn appearance_custom_color_section(
        &self,
        draft: &AppearanceSettingsDraft,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Custom colors"),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(div().flex_1().child(self.appearance_color_field(
                        "Background",
                        &draft.background,
                        AppearanceField::Background,
                        cx,
                    )))
                    .child(div().flex_1().child(self.appearance_color_field(
                        "Foreground",
                        &draft.foreground,
                        AppearanceField::Foreground,
                        cx,
                    ))),
            )
            .into_any_element()
    }

    fn settings_appearance_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(editor) = self
            .settings_dialog
            .as_ref()
            .map(|dialog| &dialog.appearance_editor)
        else {
            return div().into_any_element();
        };
        let draft = &editor.draft;
        let mut form = div()
            .w_full()
            .max_w(px(1080.0))
            .flex()
            .flex_col()
            .gap_6()
            .child(Self::appearance_theme_section(draft, cx))
            .child(self.appearance_font_section(editor, cx));
        if draft.theme == TerminalTheme::Custom {
            form = form.child(self.appearance_custom_color_section(draft, cx));
        }
        form = form.child(Self::appearance_preview(draft));
        if let Some(error) = &editor.error {
            form = form.child(
                div()
                    .text_xs()
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        div()
            .id("settings-appearance-editor")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .child(form)
            .into_any_element()
    }

    fn appearance_preview(draft: &AppearanceSettingsDraft) -> gpui::AnyElement {
        let (background, foreground) = appearance_preview_colors(draft);
        let font_size = draft
            .font_size
            .parse::<f32>()
            .ok()
            .filter(|size| *size > 0.0)
            .unwrap_or(14.0)
            .clamp(8.0, 32.0);
        let font_family = if draft.font_family.trim().is_empty() {
            UI_MONOSPACE_FONT.to_owned()
        } else {
            draft.font_family.clone()
        };
        let red = (foreground >> 16) & 0xff;
        let green = (foreground >> 8) & 0xff;
        let blue = foreground & 0xff;
        let light_foreground = red + green + blue > 0x17f;
        let accent = if light_foreground {
            0x78_b5_ff
        } else {
            0x1d_5f_9a
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Preview"),
            )
            .child(
                div()
                    .h(px(230.0))
                    .rounded_md()
                    .border_1()
                    .border_color(theme::OUTLINE)
                    .bg(theme::content(background))
                    .overflow_hidden()
                    .child(
                        div()
                            .h(px(34.0))
                            .px_3()
                            .flex()
                            .items_center()
                            .justify_between()
                            .border_b_1()
                            .border_color(theme::LINE)
                            .text_xs()
                            .text_color(theme::content(foreground))
                            .child("ghosthub — workspace")
                            .child(draft.theme.title()),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .font_family(font_family)
                            .text_size(px(font_size))
                            .text_color(theme::content(foreground))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_color(theme::content(accent))
                                            .child("~/ghosthub"),
                                    )
                                    .child("on rust-port"),
                            )
                            .child("❯ cargo test --workspace")
                            .child(
                                div()
                                    .text_color(theme::content(accent))
                                    .child("   Compiling ghosthub-ui v0.0.0"),
                            )
                            .child("   Finished test profile in 2.14s")
                            .child("   248 tests passed")
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .child(div().text_color(theme::content(accent)).child("❯"))
                                    .child("▏"),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn terminal_cursor_option(
        style: CursorStyle,
        draft: TerminalSettingsDraft,
        keyboard_focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let selected = draft.cursor_style == style;
        let cursor = match style {
            CursorStyle::Block => div().w(px(12.0)).h(px(20.0)).bg(theme::ACCENT),
            CursorStyle::Bar => div().w(px(2.0)).h(px(20.0)).bg(theme::ACCENT),
            CursorStyle::Underline => div().w(px(12.0)).h(px(2.0)).bg(theme::ACCENT),
        };
        div()
            .id(("terminal-cursor-style", style as usize))
            .w(px(170.0))
            .h(px(82.0))
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .rounded_md()
            .border_1()
            .border_color(if keyboard_focused || selected {
                theme::ACCENT
            } else {
                theme::OUTLINE
            })
            .bg(if selected {
                theme::ACCENT_SOFT
            } else {
                theme::FIELD
            })
            .cursor_pointer()
            .child(
                div()
                    .w(px(34.0))
                    .h(px(36.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .bg(theme::FIELD)
                    .child(cursor),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(style.title())
                    .when(selected, |element| {
                        element.child(div().text_xs().text_color(theme::ACCENT).child("Selected"))
                    }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(dialog) = &mut this.settings_dialog {
                    dialog.sidebar_focus = None;
                    dialog.terminal_editor.field = TerminalField::CursorStyle;
                    dialog.terminal_editor.draft.cursor_style = style;
                }
                window.focus(&this.settings_focus, cx);
                if let Some(draft) = this
                    .settings_dialog
                    .as_ref()
                    .map(|dialog| dialog.terminal_editor.draft)
                {
                    this.persist_terminal_settings(draft, cx);
                }
            }))
            .into_any_element()
    }

    fn terminal_toggle_row(
        &self,
        id: &'static str,
        title: &'static str,
        description: &'static str,
        field: TerminalField,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let keyboard_focused = self.settings_dialog.as_ref().is_some_and(|dialog| {
            dialog.sidebar_focus.is_none() && dialog.terminal_editor.field == field
        });
        div()
            .id(id)
            .min_h(px(66.0))
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .rounded_md()
            .border_1()
            .border_color(if keyboard_focused {
                theme::ACCENT
            } else {
                theme::OUTLINE
            })
            .bg(theme::FIELD)
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().child(title))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child(description),
                    ),
            )
            .child(
                div()
                    .w(px(38.0))
                    .h(px(22.0))
                    .p(px(3.0))
                    .flex()
                    .justify_end()
                    .when(!enabled, gpui::Styled::justify_start)
                    .rounded_full()
                    .bg(if enabled {
                        theme::ACCENT_FILL
                    } else {
                        theme::CONTROL
                    })
                    .child(div().size(px(16.0)).rounded_full().bg(theme::ON_FILL)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(dialog) = &mut this.settings_dialog {
                    dialog.sidebar_focus = None;
                    dialog.terminal_editor.field = field;
                    match field {
                        TerminalField::ShellIntegrationCursor => {
                            dialog.terminal_editor.draft.allow_shell_integration_cursor =
                                !dialog.terminal_editor.draft.allow_shell_integration_cursor;
                        }
                        TerminalField::HideMouseWhileTyping => {
                            dialog.terminal_editor.draft.hide_mouse_while_typing =
                                !dialog.terminal_editor.draft.hide_mouse_while_typing;
                        }
                        TerminalField::RemoteClipboardWrite => {
                            dialog.terminal_editor.draft.allow_remote_clipboard_write =
                                !dialog.terminal_editor.draft.allow_remote_clipboard_write;
                        }
                        TerminalField::CopyOnSelect => {
                            dialog.terminal_editor.draft.copy_on_select =
                                !dialog.terminal_editor.draft.copy_on_select;
                        }
                        TerminalField::ConfirmBeforeQuitting => {
                            dialog.terminal_editor.draft.confirm_before_quitting =
                                !dialog.terminal_editor.draft.confirm_before_quitting;
                        }
                        TerminalField::CursorStyle => {}
                    }
                }
                window.focus(&this.settings_focus, cx);
                if let Some(draft) = this
                    .settings_dialog
                    .as_ref()
                    .map(|dialog| dialog.terminal_editor.draft)
                {
                    this.persist_terminal_settings(draft, cx);
                }
            }))
            .into_any_element()
    }

    fn terminal_settings_section(
        title: &'static str,
        content: gpui::AnyElement,
    ) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(content)
            .into_any_element()
    }

    #[allow(clippy::too_many_lines)] // Terminal settings pane groups all interactive preferences together.
    fn settings_terminal_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(editor) = self
            .settings_dialog
            .as_ref()
            .map(|dialog| &dialog.terminal_editor)
        else {
            return div().into_any_element();
        };
        let cursor_keyboard_focused = self.settings_dialog.as_ref().is_some_and(|dialog| {
            dialog.sidebar_focus.is_none()
                && dialog.terminal_editor.field == TerminalField::CursorStyle
        });
        let mut cursor_options = div().flex().flex_wrap().gap_2();
        for style in CursorStyle::ALL {
            cursor_options = cursor_options.child(Self::terminal_cursor_option(
                style,
                editor.draft,
                cursor_keyboard_focused,
                cx,
            ));
        }
        let mut form = div()
            .w_full()
            .max_w(px(900.0))
            .flex()
            .flex_col()
            .gap_6()
            .child(Self::terminal_settings_section(
                "Cursor",
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(cursor_options)
                    .child(self.terminal_toggle_row(
                        "terminal-shell-cursor",
                        "Allow shell integration to control cursor shape",
                        "Honor cursor-shape requests from shells and terminal applications.",
                        TerminalField::ShellIntegrationCursor,
                        editor.draft.allow_shell_integration_cursor,
                        cx,
                    ))
                    .into_any_element(),
            ))
            .child(Self::terminal_settings_section(
                "Interaction",
                self.terminal_toggle_row(
                    "terminal-hide-mouse",
                    "Hide mouse while typing",
                    "Reveal the pointer again as soon as it moves over the terminal.",
                    TerminalField::HideMouseWhileTyping,
                    editor.draft.hide_mouse_while_typing,
                    cx,
                ),
            ))
            .child(Self::terminal_settings_section(
                "Clipboard",
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(self.terminal_toggle_row(
                        "terminal-copy-on-select",
                        "Copy selections directly to the clipboard",
                        "Replace clipboard contents when a selection finishes.",
                        TerminalField::CopyOnSelect,
                        editor.draft.copy_on_select,
                        cx,
                    ))
                    .child(self.terminal_toggle_row(
                        "terminal-remote-clipboard-write",
                        "Allow remote clipboard writes",
                        "Let terminal applications copy text to your clipboard with OSC 52.",
                        TerminalField::RemoteClipboardWrite,
                        editor.draft.allow_remote_clipboard_write,
                        cx,
                    ))
                    .into_any_element(),
            ))
            .child(Self::terminal_settings_section(
                "Quit Behavior",
                self.terminal_toggle_row(
                    "terminal-confirm-before-quitting",
                    "Confirm before quitting Ghosthub",
                    "Ask before quitting or closing the last window. Your multiplexer sessions keep running either way.",
                    TerminalField::ConfirmBeforeQuitting,
                    editor.draft.confirm_before_quitting,
                    cx,
                ),
            ));
        if let Some(error) = &editor.error {
            form = form.child(
                div()
                    .text_xs()
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        div()
            .id("settings-terminal-editor")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .child(form)
            .into_any_element()
    }

    fn settings_sidebar(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let active = self
            .settings_dialog
            .as_ref()
            .map_or(SettingsPane::Appearance, |dialog| dialog.pane);
        let focused = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.sidebar_focus);
        let mut panes = div().flex().flex_col().gap_1();
        for (index, pane) in SettingsPane::ALL.into_iter().enumerate() {
            let keyboard_focused = focused == Some(pane);
            panes = panes.child(
                div()
                    .id(("settings-pane", index))
                    .h(px(34.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if pane == active {
                        theme::SELECTED
                    } else {
                        theme::PANEL
                    })
                    .text_color(if pane == active {
                        theme::TEXT
                    } else {
                        theme::TEXT_SECONDARY
                    })
                    .when(keyboard_focused, |element| {
                        element.border_1().border_color(theme::ACCENT)
                    })
                    .child(icon(
                        pane.icon(),
                        16.0,
                        if pane == active {
                            theme::TEXT
                        } else {
                            theme::TEXT_SECONDARY
                        },
                    ))
                    .child(pane.title())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.pane = pane;
                            dialog.keyboard_editor.cancel();
                            dialog.sidebar_focus = Some(pane);
                            dialog.error = None;
                        }
                        window.focus(&this.settings_focus, cx);
                        cx.notify();
                    })),
            );
        }
        div()
            .w(px(188.0))
            .h_full()
            .flex_none()
            .px_3()
            .py_4()
            .border_r_1()
            .border_color(theme::LINE)
            .bg(theme::PANEL)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .px_2()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::TEXT_MUTED)
                    .child("SETTINGS"),
            )
            .child(panes)
            .into_any_element()
    }

    #[allow(clippy::too_many_lines)] // Declarative GPUI host-list hierarchy.
    fn settings_host_list(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let hosts = self.workspace.configured_ssh_hosts();
        let selected = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.selected_host_id.as_deref());
        let mut rows = div()
            .id("settings-host-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py_1();
        if let Some(host) = self
            .workspace
            .snapshot()
            .hosts()
            .iter()
            .find(|host| !host.is_ssh())
        {
            let id = host.id().to_owned();
            let is_selected = selected == Some(host.id());
            rows = rows.child(
                div()
                    .id("settings-local-host")
                    .px_3()
                    .py_3()
                    .cursor_pointer()
                    .bg(if is_selected {
                        theme::SELECTED
                    } else {
                        theme::PANEL
                    })
                    .hover(move |style| {
                        style.bg(if is_selected {
                            theme::SELECTED_HOVER
                        } else {
                            theme::HOVER
                        })
                    })
                    .child(host.name().to_owned())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.selected_host_id = Some(id.clone());
                            dialog.host_editor = None;
                            dialog.pending_remove = None;
                            dialog.error = None;
                        }
                        this.focus_agent_hooks(false, window, cx);
                    })),
            );
        }
        if hosts.is_empty() {
            rows = rows.child(
                div()
                    .px_3()
                    .py_4()
                    .text_sm()
                    .text_color(theme::TEXT_MUTED)
                    .child("No SSH hosts configured."),
            );
        }
        for (index, host) in hosts.into_iter().enumerate() {
            let is_selected = selected == Some(host.id());
            let target = host.clone();
            rows = rows.child(
                div()
                    .id(("settings-host-row", index))
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .cursor_pointer()
                    .bg(if is_selected {
                        theme::SELECTED
                    } else {
                        theme::PANEL
                    })
                    .hover(move |style| {
                        style.bg(if is_selected {
                            theme::SELECTED_HOVER
                        } else {
                            theme::HOVER
                        })
                    })
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::TEXT)
                            .child(host.draft().name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if is_selected {
                                theme::TEXT_SECONDARY
                            } else {
                                theme::TEXT_MUTED
                            })
                            .child(ssh_host_subtitle(host.draft())),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_ssh_host(&target, window, cx);
                    })),
            );
        }

        let selected_host = self.settings_dialog.as_ref().and_then(|dialog| {
            let selected = dialog.selected_host_id.as_deref()?;
            self.workspace
                .configured_ssh_hosts()
                .into_iter()
                .find(|host| host.id() == selected)
        });
        let mut footer = div()
            .h(px(42.0))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(theme::LINE);
        if let Some(host) = selected_host {
            footer = footer.child(
                div()
                    .id("remove-selected-ssh-host")
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(theme::DANGER)
                    .hover(|style| style.bg(theme::DANGER_SOFT))
                    .child("Remove")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.pending_remove = Some(host.clone());
                            dialog.error = None;
                        }
                        window.focus(&this.settings_focus, cx);
                        cx.notify();
                    })),
            );
        }
        footer = footer.child(
            div()
                .id("add-ssh-host")
                .px_2()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .text_xs()
                .bg(theme::ACCENT_FILL)
                .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                .text_color(theme::ON_FILL)
                .child("Add Host")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.add_ssh_host(window, cx);
                })),
        );

        div()
            .w(px(248.0))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::LINE)
            .bg(theme::PANEL)
            .child(rows)
            .child(footer)
            .into_any_element()
    }

    #[allow(clippy::too_many_lines)] // Declarative GPUI form for SSH host settings.
    fn settings_host_editor(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(editor) = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.host_editor.as_ref())
        else {
            return div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme::TEXT_MUTED)
                .child("Select a host or add a new one.")
                .into_any_element();
        };

        let heading = if editor.original_id.is_some() {
            "SSH Tmux Host"
        } else {
            "New SSH Host"
        };
        let mut form = div()
            .w_full()
            .max_w(px(620.0))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(heading),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme::TEXT_MUTED)
                    .child("Ghosthub connects through the system OpenSSH client and KWT."),
            )
            .child(self.ssh_field_row("Name", SshField::Name, &editor.draft, cx))
            .child(self.ssh_field_row("Host", SshField::Hostname, &editor.draft, cx))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(div().flex_1().child(self.ssh_field_row(
                        "User",
                        SshField::User,
                        &editor.draft,
                        cx,
                    )))
                    .child(div().w(px(150.0)).child(self.ssh_field_row(
                        "Port",
                        SshField::Port,
                        &editor.draft,
                        cx,
                    ))),
            )
            .child(self.ssh_field_row("Tmux path", SshField::TmuxBinary, &editor.draft, cx))
            .child(self.ssh_field_row(
                "Tmux socket directory",
                SshField::SocketDirectory,
                &editor.draft,
                cx,
            ))
            .child(self.ssh_forward_agent_row(&editor.draft, cx))
            .child(self.ssh_compression_row(&editor.draft, cx));
        if let Some(error) = &editor.error {
            form = form.child(
                div()
                    .text_xs()
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        form = form.child(
            div().pt_2().flex().justify_end().child(
                div()
                    .id("save-ssh-host")
                    .px_4()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(theme::ACCENT_FILL)
                    .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                    .text_color(theme::ON_FILL)
                    .child("Save Host")
                    .on_click(cx.listener(|this, _, _, cx| this.save_ssh_host(cx))),
            ),
        );

        if let Some(id) = &editor.original_id {
            form = form.child(self.agent_hooks_section(id, window, cx));
        }

        div()
            .id("settings-host-editor")
            .track_scroll(&self.host_settings_scroll)
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .child(form)
            .into_any_element()
    }

    fn settings_remove_confirmation(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let dialog = self.settings_dialog.as_ref()?;
        let host = dialog.pending_remove.as_ref()?;
        let mut body = div()
            .px_4()
            .py_4()
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .child(format!("Remove “{}” from Ghosthub?", host.draft().name))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::TEXT_MUTED)
                    .child("Any open terminal client for this host will detach."),
            );
        if let Some(error) = &dialog.error {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::SCRIM)
                .child(
                    div()
                        .id("remove-ssh-host-confirmation")
                        .w(px(440.0))
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .bg(theme::RAISED)
                        .shadow_lg()
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_b_1()
                                .border_color(theme::LINE)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Remove SSH Host"),
                        )
                        .child(body)
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_t_1()
                                .border_color(theme::LINE)
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    div()
                                        .id("cancel-remove-ssh-host")
                                        .px_3()
                                        .py_1()
                                        .cursor_pointer()
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(dialog) = &mut this.settings_dialog {
                                                dialog.pending_remove = None;
                                                dialog.error = None;
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("confirm-remove-ssh-host")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .bg(theme::DANGER_FILL)
                                        .hover(|style| style.bg(theme::DANGER_FILL_HOVER))
                                        .text_color(theme::ON_FILL)
                                        .child("Remove")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.remove_ssh_host(cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_lines)] // Declarative GPUI settings-shell hierarchy.
    fn settings_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let dialog = self.settings_dialog.as_ref()?;
        let pane = dialog.pane;
        let detail = match pane {
            SettingsPane::Appearance => self.settings_appearance_editor(cx),
            SettingsPane::Terminal => self.settings_terminal_editor(cx),
            SettingsPane::T3Code => self.settings_t3_code_editor(cx),
            SettingsPane::Sidebar => self.settings_sidebar_editor(cx),
            SettingsPane::Keyboard => self.settings_keyboard_editor(window, cx),
            SettingsPane::Worktrees => self.settings_worktrees_editor(cx),
            SettingsPane::Agents => self.settings_agents_editor(cx),
            SettingsPane::Hosts => div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(self.settings_host_list(cx))
                .child(
                    match (&dialog.host_editor, dialog.selected_host_id.as_deref()) {
                        (None, Some(id)) => self.local_hook_settings(id, window, cx),
                        _ => self.settings_host_editor(window, cx),
                    },
                )
                .into_any_element(),
            SettingsPane::Integrations => self.settings_integrations_editor(cx),
            #[cfg(windows)]
            SettingsPane::Wsl => self.settings_wsl_editor(cx),
            SettingsPane::About => self.settings_about_editor(cx),
        };
        let pane_header = div()
            .px_6()
            .py_4()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(theme::LINE)
            .child(
                div()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .child(pane.title()),
                    )
                    .when(!pane.subtitle().is_empty(), |element| {
                        element.child(
                            div()
                                .pt_1()
                                .text_sm()
                                .text_color(theme::TEXT_MUTED)
                                .child(pane.subtitle()),
                        )
                    }),
            );
        let confirmation = self.settings_remove_confirmation(cx);

        Some(
            div()
                .occlude()
                .absolute()
                .inset_0()
                .bg(theme::SCRIM)
                .child(
                    div()
                        .id("settings-shell")
                        .track_focus(&self.settings_focus)
                        .absolute()
                        .left(px(24.0))
                        .right(px(24.0))
                        .top(px(24.0))
                        .bottom(px(24.0))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .bg(theme::RAISED)
                        .shadow_lg()
                        .on_key_down(cx.listener(|this, event, window, cx| {
                            this.on_settings_key_down(event, window, cx);
                        }))
                        .child(
                            div()
                                .h(px(50.0))
                                .px_4()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_between()
                                .border_b_1()
                                .border_color(theme::LINE)
                                .child(
                                    div()
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Settings"),
                                )
                                .child(
                                    div()
                                        .id("close-settings")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .hover(|style| style.bg(theme::HOVER))
                                        .child("Done")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_settings(window, cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .child(self.settings_sidebar(cx))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .when(pane != SettingsPane::Keyboard, |element| {
                                            element.child(pane_header)
                                        })
                                        .child(detail),
                                ),
                        )
                        .children(confirmation),
                )
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_lines)] // Declarative GPUI SSH prompt hierarchy.
    fn ssh_prompt_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let prompt = self.ssh_prompts.front()?;
        let sensitive = prompt.request.sensitive();
        let focused = self.ssh_prompt_focus.is_focused(window);
        let displayed = if sensitive {
            ssh_prompt_input_text(&prompt.value, focused)
        } else {
            String::new()
        };
        let mut body = div()
            .px_4()
            .py_4()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(prompt.request.message().to_owned())
            .child(
                div()
                    .text_xs()
                    .text_color(theme::TEXT_MUTED)
                    .child(prompt.request.display_target().to_owned()),
            );
        if let Some(host_key) = prompt.request.host_key() {
            body = body.child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme::OUTLINE)
                    .bg(theme::FIELD)
                    .child(host_key.host().to_owned())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child(host_key.algorithm().to_owned()),
                    )
                    .child(
                        div()
                            .font_family(UI_MONOSPACE_FONT)
                            .text_xs()
                            .child(host_key.fingerprint().to_owned()),
                    ),
            );
        }
        if sensitive {
            body = body.child(
                div()
                    .id("ssh-prompt-input")
                    .h(px(38.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .border_1()
                    .border_color(if focused {
                        theme::ACCENT
                    } else {
                        theme::OUTLINE
                    })
                    .bg(theme::FIELD)
                    .cursor_text()
                    .text_color(if prompt.value.is_empty() && !focused {
                        theme::TEXT_MUTED
                    } else {
                        theme::TEXT
                    })
                    .child(displayed)
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.ssh_prompt_focus, cx);
                        cx.notify();
                    })),
            );
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::SCRIM)
                .child(
                    div()
                        .id("ssh-prompt-dialog")
                        .track_focus(&self.ssh_prompt_focus)
                        .w(px(520.0))
                        .flex()
                        .flex_col()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .bg(theme::RAISED)
                        .shadow_lg()
                        .on_key_down(cx.listener(|this, event, window, cx| {
                            this.on_ssh_prompt_key_down(event, window, cx);
                        }))
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_b_1()
                                .border_color(theme::LINE)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(if sensitive {
                                    "Authenticate SSH Connection"
                                } else {
                                    "Verify SSH Host"
                                }),
                        )
                        .child(body)
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_t_1()
                                .border_color(theme::LINE)
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    div()
                                        .id("cancel-ssh-prompt")
                                        .px_3()
                                        .py_1()
                                        .cursor_pointer()
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.cancel_ssh_prompt(window, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("submit-ssh-prompt")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .bg(theme::ACCENT_FILL)
                                        .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                                        .text_color(theme::ON_FILL)
                                        .child(if sensitive { "Continue" } else { "Trust Host" })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_ssh_prompt(window, cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn session_kill_overlay(
        &self,
        confirmation: &workspace::SessionKillConfirmation,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let title = if confirmation.selection().kind() == workspace::SessionKind::Rex {
            format!(
                "Kill “{}” on {}?",
                confirmation.display_name(),
                confirmation.selection().endpoint()
            )
        } else {
            kill_confirmation_title(confirmation.selection())
        };
        let description = kill_confirmation_description(confirmation.selection());
        div()
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::SCRIM)
            .child(
                div()
                    .id("kill-session-dialog")
                    .track_focus(&self.kill_focus)
                    .w(px(460.0))
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::OUTLINE)
                    .bg(theme::RAISED)
                    .shadow_lg()
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key.eq_ignore_ascii_case("escape") && !event.is_held {
                            this.cancel_session_kill(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(theme::LINE)
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::TEXT)
                            .child(title),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_4()
                            .text_sm()
                            .text_color(theme::TEXT_SOFT)
                            .child(description),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .border_t_1()
                            .border_color(theme::LINE)
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("cancel-kill-session")
                                    .px_3()
                                    .py_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_sm()
                                    .text_color(theme::TEXT_SOFT)
                                    .hover(|style| style.bg(theme::HOVER))
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.cancel_session_kill(window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id("confirm-kill-session")
                                    .px_3()
                                    .py_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .bg(theme::DANGER_FILL)
                                    .hover(|style| style.bg(theme::DANGER_FILL_HOVER))
                                    .text_sm()
                                    .text_color(theme::ON_FILL)
                                    .child("Kill Session")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_session_kill(window, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn pending_session_kill_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let confirmation = self.workspace.session_kill_confirmation()?;
        if !self.quit_confirmation.is_prompting() && !self.kill_focus.is_focused(window) {
            window.focus(&self.kill_focus, cx);
        }
        Some(self.session_kill_overlay(&confirmation, cx))
    }

    fn restore_saved_tmux_sessions(
        &mut self,
        host_id: &str,
        entry_ids: Vec<String>,
        continuing: bool,
        cx: &mut Context<Self>,
    ) {
        self.diagnostic = self
            .workspace
            .restore_saved_tmux_sessions(host_id, entry_ids, continuing)
            .err()
            .map(|error| error.to_string());
        cx.notify();
    }

    fn request_dismiss_saved_tmux(
        &mut self,
        host_id: String,
        host_name: String,
        entry_id: String,
        session_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_menu = None;
        self.session_action_menu = None;
        self.saved_tmux_dismiss = Some(PendingSavedTmuxDismiss {
            host_id,
            host_name,
            entry_id,
            session_name,
            confirm_focused: false,
        });
        window.focus(&self.kill_focus, cx);
        cx.notify();
    }

    fn confirm_dismiss_saved_tmux(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pending) = self.saved_tmux_dismiss.take() {
            self.diagnostic = self
                .workspace
                .dismiss_saved_tmux_session(&pending.host_id, &pending.entry_id)
                .err()
                .map(|error| error.to_string());
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.workspace.confirm_before_quitting() {
            self.quit_confirmation = QuitConfirmationState::Confirmed;
            self.quit(cx);
            return;
        }
        self.open_quit_confirmation(window, cx);
    }

    fn request_window_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.handle_window_should_close(window, cx) {
            self.quit_confirmation = QuitConfirmationState::Confirmed;
            window.remove_window();
        }
    }

    fn handle_window_should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if should_confirm_window_close(
            self.workspace.confirm_before_quitting(),
            self.workspace.is_last_open_window(),
            self.quit_confirmation,
        ) {
            self.open_quit_confirmation(window, cx);
            return false;
        }
        self.workspace.close_window();
        true
    }

    fn open_quit_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.sidebar_menu = None;
        self.session_action_menu = None;
        self.directory_menu = None;
        self.rex_tab_menu = None;
        self.t3.dismiss_modals();
        if !self.quit_confirmation.is_prompting() {
            self.quit_confirmation = QuitConfirmationState::Prompting {
                confirm_focused: false,
            };
        }
        window.focus(&self.quit_focus, cx);
        cx.notify();
    }

    fn focus_handle_after_quit_dismiss(&self) -> FocusHandle {
        if !self.ssh_prompts.is_empty() {
            self.ssh_prompt_focus.clone()
        } else if self.workspace.herdr_lifecycle_confirmation().is_some()
            || self.saved_tmux_dismiss.is_some()
            || self.workspace.session_kill_confirmation().is_some()
            || self.rex_close.is_some()
        {
            self.kill_focus.clone()
        } else if self.t3.action_menu.is_some() {
            self.t3_menu_focus.clone()
        } else if self.t3.new_thread.is_some() {
            self.t3_new_thread_focus.clone()
        } else if self.t3.finder.is_some() {
            self.t3_finder_focus.clone()
        } else if self.sidebar_menu.is_some() || self.session_action_menu.is_some() {
            self.sidebar_menu_focus.clone()
        } else if self.settings_dialog.is_some() {
            self.settings_focus.clone()
        } else if self.kwt_trust_notice.is_some() {
            self.kwt_trust_focus.clone()
        } else if self.project_dialog.is_some() {
            self.project_focus.clone()
        } else if self.rex_rename.is_some()
            || self.renaming_session.is_some()
            || self.new_session.is_some()
        {
            self.create_focus.clone()
        } else if self.palette.is_some() {
            self.palette_focus.clone()
        } else if self.pane_find.is_open() {
            self.pane_find_focus.clone()
        } else {
            self.focus.clone()
        }
    }

    fn dismiss_quit_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quit_confirmation = QuitConfirmationState::Idle;
        let target = self.focus_handle_after_quit_dismiss();
        window.focus(&target, cx);
        cx.notify();
    }

    fn confirm_quit(&mut self, cx: &mut Context<Self>) {
        self.quit_confirmation = QuitConfirmationState::Confirmed;
        self.quit(cx);
    }

    #[allow(clippy::too_many_lines)] // Confirmation modal keeps keyboard and button handlers together.
    fn pending_quit_confirmation_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let QuitConfirmationState::Prompting { confirm_focused } = self.quit_confirmation else {
            return None;
        };
        if !self.quit_focus.is_focused(window) {
            window.focus(&self.quit_focus, cx);
        }
        let confirm = confirm_focused;
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::SCRIM)
                .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .id("quit-confirmation-dialog")
                        .track_focus(&self.quit_focus)
                        .w(px(420.0))
                        .p_5()
                        .rounded_lg()
                        .bg(theme::RAISED)
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if !event.is_held {
                                match event.keystroke.key.as_str() {
                                    "escape" => {
                                        this.dismiss_quit_confirmation(window, cx);
                                    }
                                    "tab" | "left" | "right" => {
                                        if let QuitConfirmationState::Prompting {
                                            confirm_focused,
                                        } = &mut this.quit_confirmation
                                        {
                                            *confirm_focused = !*confirm_focused;
                                        }
                                        cx.notify();
                                    }
                                    "enter" | "space" => {
                                        let confirmed = matches!(
                                            this.quit_confirmation,
                                            QuitConfirmationState::Prompting {
                                                confirm_focused: true
                                            }
                                        );
                                        if confirmed {
                                            this.confirm_quit(cx);
                                        } else {
                                            this.dismiss_quit_confirmation(window, cx);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            cx.stop_propagation();
                        }))
                        .on_key_up(cx.listener(Self::forward_terminal_key_up))
                        .child(div().text_lg().mb_3().child("Quit Ghosthub?"))
                        .child(div().text_sm().text_color(theme::TEXT_SOFT).child(
                            "Ghosthub will close its terminal presentations. Your multiplexer sessions will remain running.",
                        ))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_3()
                                .mt_5()
                                .child(
                                    div()
                                        .id("quit-confirmation-cancel")
                                        .border_1()
                                        .border_color(if confirm {
                                            theme::OUTLINE
                                        } else {
                                            theme::ACCENT
                                        })
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(theme::CONTROL)
                                        .cursor_pointer()
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.dismiss_quit_confirmation(window, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("quit-confirmation-confirm")
                                        .border_1()
                                        .border_color(if confirm {
                                            theme::DANGER
                                        } else {
                                            theme::DANGER_FILL
                                        })
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(theme::DANGER_FILL)
                                        .hover(|style| style.bg(theme::DANGER_FILL_HOVER))
                                        .text_color(theme::ON_FILL)
                                        .cursor_pointer()
                                        .child("Quit")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_quit(cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn set_continue_interrupted_agents(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let result = self.workspace.update_agents(|preferences| {
            preferences.continue_interrupted_agents = enabled;
        });
        let error = result.err().map(|error| error.to_string());
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.error.clone_from(&error);
        }
        if error.is_some() {
            self.diagnostic = error;
        }
        cx.notify();
    }

    #[allow(clippy::too_many_lines)] // Confirmation modal keeps keyboard and button handlers together.
    fn pending_saved_tmux_dismiss_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let pending = self.saved_tmux_dismiss.as_ref()?;
        if !self.quit_confirmation.is_prompting() && !self.kill_focus.is_focused(window) {
            window.focus(&self.kill_focus, cx);
        }
        let confirm = pending.confirm_focused;
        let title = format!("Dismiss “{}”?", pending.session_name);
        let body = format!(
            "kwt forgets this saved session on {}, so it can no longer be restored with its layout and agent conversations.",
            pending.host_name
        );
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::SCRIM)
                .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .id("saved-tmux-dismiss-dialog")
                        .track_focus(&self.kill_focus)
                        .w(px(420.0))
                        .p_5()
                        .rounded_lg()
                        .bg(theme::RAISED)
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if !event.is_held {
                                match event.keystroke.key.as_str() {
                                    "escape" => {
                                        this.saved_tmux_dismiss = None;
                                        window.focus(&this.focus, cx);
                                    }
                                    "tab" | "left" | "right" => {
                                        if let Some(pending) = &mut this.saved_tmux_dismiss {
                                            pending.confirm_focused = !pending.confirm_focused;
                                        }
                                    }
                                    "enter" | "space" => {
                                        let confirmed = this
                                            .saved_tmux_dismiss
                                            .as_ref()
                                            .is_some_and(|pending| pending.confirm_focused);
                                        if confirmed {
                                            this.confirm_dismiss_saved_tmux(window, cx);
                                        } else {
                                            this.saved_tmux_dismiss = None;
                                            window.focus(&this.focus, cx);
                                        }
                                    }
                                    _ => {}
                                }
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }))
                        .child(div().text_lg().mb_3().child(title))
                        .child(div().text_sm().text_color(theme::TEXT_SOFT).child(body))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_3()
                                .mt_5()
                                .child(
                                    div()
                                        .id("saved-tmux-dismiss-cancel")
                                        .border_1()
                                        .border_color(if confirm {
                                            theme::OUTLINE
                                        } else {
                                            theme::ACCENT
                                        })
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(theme::CONTROL)
                                        .cursor_pointer()
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.saved_tmux_dismiss = None;
                                            window.focus(&this.focus, cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("saved-tmux-dismiss-confirm")
                                        .border_1()
                                        .border_color(if confirm {
                                            theme::DANGER
                                        } else {
                                            theme::DANGER_FILL
                                        })
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(theme::DANGER_FILL)
                                        .hover(|style| style.bg(theme::DANGER_FILL_HOVER))
                                        .text_color(theme::ON_FILL)
                                        .cursor_pointer()
                                        .child("Dismiss Session")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.confirm_dismiss_saved_tmux(window, cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn herdr_lifecycle_overlay(
        &self,
        confirmation: &workspace::HerdrLifecycleConfirmation,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (verb, title, description) = herdr_lifecycle_copy(confirmation);
        div()
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::SCRIM)
            .child(
                div()
                    .id("herdr-lifecycle-dialog")
                    .track_focus(&self.kill_focus)
                    .w(px(460.0))
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::OUTLINE)
                    .bg(theme::RAISED)
                    .shadow_lg()
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key.eq_ignore_ascii_case("escape") && !event.is_held {
                            this.cancel_herdr_lifecycle(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(theme::LINE)
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::TEXT)
                            .child(title),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_4()
                            .text_sm()
                            .text_color(theme::TEXT_SOFT)
                            .child(description),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .border_t_1()
                            .border_color(theme::LINE)
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("cancel-herdr-lifecycle")
                                    .px_3()
                                    .py_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_sm()
                                    .text_color(theme::TEXT_SOFT)
                                    .hover(|style| style.bg(theme::HOVER))
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.cancel_herdr_lifecycle(window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id("confirm-herdr-lifecycle")
                                    .px_3()
                                    .py_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .bg(theme::DANGER_FILL)
                                    .hover(|style| style.bg(theme::DANGER_FILL_HOVER))
                                    .text_sm()
                                    .text_color(theme::ON_FILL)
                                    .child(verb)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_herdr_lifecycle(window, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn pending_herdr_lifecycle_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let confirmation = self.workspace.herdr_lifecycle_confirmation()?;
        if !self.quit_confirmation.is_prompting() && !self.kill_focus.is_focused(window) {
            window.focus(&self.kill_focus, cx);
        }
        Some(self.herdr_lifecycle_overlay(&confirmation, cx))
    }

    fn open_session_action_menu(
        &mut self,
        selection: SessionSelection,
        actions: Vec<SessionRowAction>,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_menu = None;
        self.session_action_menu = Some(SessionActionMenu {
            selection,
            actions,
            anchor_x: position.x.into(),
            anchor_y: position.y.into(),
        });
        window.focus(&self.sidebar_menu_focus, cx);
        cx.stop_propagation();
        cx.notify();
    }

    fn session_action_menu_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.session_action_menu.clone()?;
        let bounds = window.bounds();
        let (left, top) = session_action_menu_position(
            menu.anchor_x,
            menu.anchor_y,
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            menu.actions.len(),
        );
        let mut items = div()
            .id("session-action-menu")
            .track_focus(&self.sidebar_menu_focus)
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(SESSION_ACTION_MENU_WIDTH))
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme::OUTLINE)
            .bg(theme::RAISED)
            .shadow_lg()
            .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.session_action_menu = None;
                    window.focus(&this.focus, cx);
                    cx.notify();
                }
                cx.stop_propagation();
            }));
        for action in menu.actions {
            items = items.child(Self::session_action_menu_item(
                menu.selection.clone(),
                action,
                cx,
            ));
        }
        Some(
            div()
                .occlude()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    GpuiMouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.session_action_menu = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }),
                )
                .child(items)
                .into_any_element(),
        )
    }

    fn session_action_menu_item(
        selection: SessionSelection,
        action: SessionRowAction,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (id, label, color) = match &action {
            SessionRowAction::Detach => ("session-action-detach", "Detach", theme::TEXT),
            SessionRowAction::Rename => ("session-action-rename", "Rename Session…", theme::TEXT),
            SessionRowAction::KillSession => {
                ("session-action-kill", "Kill Session…", theme::DANGER)
            }
            SessionRowAction::RemoveWorktree(_) => {
                ("worktree-action-remove", "Remove Worktree", theme::DANGER)
            }
            SessionRowAction::Herdr(HerdrRowAction::Stop) => {
                ("herdr-action-stop", "Stop Session…", theme::DANGER)
            }
            SessionRowAction::Herdr(HerdrRowAction::Restart) => {
                ("herdr-action-restart", "Restart", theme::TEXT)
            }
            SessionRowAction::Herdr(HerdrRowAction::Delete) => {
                ("herdr-action-delete", "Delete Session…", theme::DANGER)
            }
            SessionRowAction::RestoreSavedTmux {
                continuing: false, ..
            } => ("saved-tmux-restore", "Restore Session", theme::TEXT),
            SessionRowAction::RestoreSavedTmux {
                continuing: true, ..
            } => (
                "saved-tmux-restore-continue",
                "Restore and Continue",
                theme::TEXT,
            ),
            SessionRowAction::DismissSavedTmux { .. } => (
                "saved-tmux-dismiss",
                "Dismiss Saved Session…",
                theme::DANGER,
            ),
        };
        div()
            .id(id)
            .mx_1()
            .h(px(26.0))
            .px_2()
            .flex()
            .items_center()
            .rounded_sm()
            .cursor_pointer()
            .text_sm()
            .text_color(color)
            .hover(|style| style.bg(theme::HOVER))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.session_action_menu = None;
                window.focus(&this.focus, cx);
                match &action {
                    SessionRowAction::Detach => this.detach_session(window, cx),
                    SessionRowAction::Rename => this.open_session_rename(&selection, window, cx),
                    SessionRowAction::KillSession => this.request_session_kill(&selection, cx),
                    SessionRowAction::RemoveWorktree(target) => {
                        this.open_remove_worktree(target.as_ref().clone(), window, cx);
                    }
                    SessionRowAction::Herdr(HerdrRowAction::Stop) => this.request_herdr_lifecycle(
                        &selection,
                        workspace::HerdrLifecycleAction::Stop,
                        cx,
                    ),
                    SessionRowAction::Herdr(HerdrRowAction::Restart) => {
                        this.restart_herdr_session(&selection, window, cx);
                    }
                    SessionRowAction::Herdr(HerdrRowAction::Delete) => this
                        .request_herdr_lifecycle(
                            &selection,
                            workspace::HerdrLifecycleAction::Delete,
                            cx,
                        ),
                    SessionRowAction::RestoreSavedTmux {
                        entry_id,
                        continuing,
                    } => {
                        this.restore_saved_tmux_sessions(
                            selection.host_id(),
                            vec![entry_id.clone()],
                            *continuing,
                            cx,
                        );
                    }
                    SessionRowAction::DismissSavedTmux {
                        entry_id,
                        host_name,
                    } => {
                        this.request_dismiss_saved_tmux(
                            selection.host_id().to_owned(),
                            host_name.clone(),
                            entry_id.clone(),
                            selection.session().to_owned(),
                            window,
                            cx,
                        );
                    }
                }
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    fn synchronize_render_state(&mut self, snapshot: &mut workspace::WorkspaceSnapshot) {
        synchronize_session_restore_on_render(
            &self.workspace,
            &mut self.session_restore,
            &mut self.diagnostic,
            snapshot,
        );
        self.observed_revision = snapshot.revision();
        self.sync_pane_find_lifecycle(snapshot);
        self.terminal_notice.synchronize(
            terminal_presentation_id(snapshot.content()),
            snapshot.notice(),
            snapshot.notice_is_transient(),
            Instant::now(),
        );
        if !matches!(snapshot.content(), WorkspaceContent::Terminal { .. }) {
            self.observed_surface_identity = None;
            self.observed_surface_generation = 0;
            self.paint_cache.clear();
        }
    }

    fn new_session_name_input(
        draft: &NewSessionDraft,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let input_text = if draft.name.is_empty() && focused {
            "▏".to_owned()
        } else if draft.name.is_empty() {
            "Session name".to_owned()
        } else {
            format!("{}▏", draft.name)
        };
        div()
            .id("new-session-name-input")
            .m_4()
            .px_3()
            .h(px(38.0))
            .flex()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(if focused {
                theme::ACCENT
            } else {
                theme::OUTLINE
            })
            .bg(theme::FIELD)
            .cursor_text()
            .text_sm()
            .text_color(if draft.name.is_empty() && !focused {
                theme::TEXT_MUTED
            } else {
                theme::TEXT
            })
            .child(
                div()
                    .mr_2()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::TEXT_MUTED)
                    .child(">_"),
            )
            .child(input_text)
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.create_focus, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    fn new_session_actions(can_create: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(theme::LINE)
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .child(
                div()
                    .id("cancel-new-session")
                    .px_3()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(theme::TEXT_SOFT)
                    .hover(|style| style.bg(theme::HOVER))
                    .child("Cancel")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.cancel_new_session(window, cx);
                    })),
            )
            .child(
                div()
                    .id("create-new-session")
                    .px_3()
                    .py_1()
                    .rounded_sm()
                    .bg(if can_create {
                        theme::ACCENT_FILL
                    } else {
                        theme::CONTROL
                    })
                    .text_sm()
                    .text_color(if can_create {
                        theme::ON_FILL
                    } else {
                        theme::TEXT_MUTED
                    })
                    .child("Create")
                    .when(can_create, |element| {
                        element
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_new_session(window, cx);
                            }))
                    }),
            )
            .into_any_element()
    }

    fn workspace_tree(
        &self,
        snapshot: &workspace::WorkspaceSnapshot,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let active = snapshot
            .active_selection()
            .cloned()
            .or_else(|| active_session_selection(snapshot.content()));
        let mut body = div()
            .id("workspace-tree-scroll")
            .flex_1()
            .min_h_0()
            .pt(px(theme::SPACE_1))
            .overflow_y_scroll()
            .overflow_x_hidden();
        let local_t3 = snapshot.local_t3_sidebar_host();
        for (host_index, host) in local_t3.into_iter().chain(snapshot.hosts()).enumerate() {
            body = body.child(self.host_tree(host_index, host, snapshot, active.as_ref(), cx));
        }

        let footer = div()
            .h(px(40.0))
            .flex_none()
            .px(px(10.0))
            .border_t_1()
            .border_color(theme::LINE)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(theme::SPACE_1))
            .child(
                div()
                    .id("sidebar-add-host")
                    .h(px(28.0))
                    .px(px(6.0))
                    .rounded(px(theme::RADIUS_SM))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .text_size(px(theme::TEXT_LABEL))
                    .line_height(px(theme::TEXT_LABEL_LINE_HEIGHT))
                    .text_color(theme::TEXT_MUTED)
                    .hover(|style| style.bg(theme::HOVER).text_color(theme::TEXT))
                    .tooltip(|_, cx| sidebar::tooltip("Add SSH host".to_owned(), cx))
                    .child(icon(Icon::Server, 15.0, theme::TEXT_SECONDARY))
                    .child("Add host")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_add_ssh_host(window, cx);
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_1))
                    .children(self.sidebar_t3_button(snapshot, cx))
                    .child(self.sidebar_options_button(cx)),
            );

        div()
            .w(px(APP_NAVIGATION_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme::CHROME)
            .child(body)
            .child(footer)
            .into_any_element()
    }

    fn host_tree(
        &self,
        host_index: usize,
        host: &HostItem,
        snapshot: &workspace::WorkspaceSnapshot,
        active: Option<&SessionSelection>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let is_selected = snapshot.selected_host() == Some(host.id());
        let retained = snapshot.retained_selections();
        let t3_only = host.id() == "local" && snapshot.local_t3_sidebar_host().is_some();
        let mut tree = div().flex().flex_col().mb_2().child(self.host_header(
            host_index,
            host,
            is_selected,
            t3_only,
            cx,
        ));
        if self.collapsed_hosts.contains(host.id()) {
            return tree.into_any_element();
        }
        let preferences = self.workspace.configured_sidebar();
        let continue_interrupted_agents = self
            .workspace
            .configured_agents()
            .continue_interrupted_agents;
        let rows = sidebar::sessions(host, active, retained, &preferences);
        for row in &rows {
            tree = tree.child(Self::flat_session_row(
                row,
                host,
                &preferences,
                continue_interrupted_agents,
                cx,
            ));
        }
        let t3_rows = self.host_t3_thread_rows(host, snapshot, &preferences, cx);
        let has_t3_rows = !t3_rows.is_empty();
        tree = tree.children(t3_rows);
        if rows.is_empty() && !has_t3_rows && host.connection() == HostConnectionState::Ready {
            tree = tree.child(
                div()
                    .px_4()
                    .py_1()
                    .text_xs()
                    .text_color(theme::TEXT_MUTED)
                    .child(if t3_only {
                        "No watched threads"
                    } else {
                        "No sessions"
                    }),
            );
        }
        for (id, diagnostic) in [
            ("retry-tmux", host.tmux_diagnostic()),
            ("retry-herdr", host.herdr_diagnostic()),
            ("retry-herdr-core", host.herdr_core_diagnostic()),
            ("retry-zellij", host.zellij_diagnostic()),
            ("retry-rex", host.rex_diagnostic()),
        ] {
            if let Some(diagnostic) = diagnostic {
                tree = tree.child(Self::capability_diagnostic_row(
                    host_index,
                    host.id(),
                    id,
                    diagnostic.message().to_owned(),
                    cx,
                ));
            }
        }
        if host.kwt_available()
            || !host.projects().is_empty()
            || !host.directory_workspaces().is_empty()
            || host.kwt_diagnostic().is_some()
        {
            tree =
                tree.child(self.project_tree(host_index, host, active, retained, &preferences, cx));
        }
        tree.into_any_element()
    }

    #[allow(clippy::too_many_lines)] // Connection controls and disclosure share one row.
    fn host_header(
        &self,
        host_index: usize,
        host: &HostItem,
        is_selected: bool,
        t3_only: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let status_color = match host.connection() {
            _ if t3_only && !host.t3_available() => theme::TEXT_MUTED,
            HostConnectionState::Ready => theme::SUCCESS,
            HostConnectionState::Connecting => theme::WARNING,
            HostConnectionState::Disconnected => theme::TEXT_MUTED,
            HostConnectionState::Unavailable => theme::DANGER,
        };
        let collapse_id = host.id().to_owned();
        let collapsed = self.collapsed_hosts.contains(host.id());
        let detail =
            (host.is_ssh() && host.endpoint() != host.name()).then(|| host.endpoint().to_owned());
        let mut host_header = div()
            .id(("host", host_index))
            .group(format!("host-{}", host.id()))
            .when(host_index > 0, |el| {
                el.mt(px(theme::SPACE_2))
                    .pt(px(theme::SPACE_1))
                    .border_t_1()
                    .border_color(theme::LINE)
            })
            .h(px(HOST_ROW_HEIGHT))
            .flex()
            .items_center()
            .gap(px(6.0))
            .pl(px(10.0))
            .pr(px(6.0))
            .hover(|style| style.bg(theme::HOVER))
            .child(icon(
                if collapsed {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronDown
                },
                12.0,
                theme::TEXT_MUTED,
            ))
            .child(
                div()
                    .size(px(6.0))
                    .flex_none()
                    .rounded_full()
                    .bg(status_color),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(px(120.0))
                    .truncate()
                    .text_size(px(theme::TEXT_LABEL))
                    .line_height(px(theme::TEXT_LABEL_LINE_HEIGHT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if is_selected {
                        theme::TEXT
                    } else {
                        theme::TEXT_SECONDARY
                    })
                    .child(host.name().to_owned()),
            )
            .when_some(detail, |el, endpoint| {
                el.child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(theme::TEXT_LABEL))
                        .line_height(px(theme::TEXT_LABEL_LINE_HEIGHT))
                        .text_color(theme::TEXT_MUTED)
                        .child(endpoint),
                )
            })
            .when(!(host.is_ssh() && host.endpoint() != host.name()), |el| {
                el.child(div().flex_1())
            });
        let menu_host_id = host.id().to_owned();
        host_header = host_header
            .cursor_pointer()
            .on_mouse_down(
                GpuiMouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if t3_only {
                        this.trigger_host_t3_refresh(&menu_host_id);
                        return;
                    }
                    this.open_sidebar_menu(
                        SidebarMenu::Host(menu_host_id.clone()),
                        event.position,
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed_hosts.remove(&collapse_id) {
                    this.collapsed_hosts.insert(collapse_id.clone());
                }
                cx.notify();
            }));
        let host_id = host.id().to_owned();
        let action = host_header_action(host.connection());
        if host.connection() != HostConnectionState::Ready {
            host_header = host_header.child(
                div()
                    .id((action.element_id(), host_index))
                    .flex_none()
                    .h(px(22.0))
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(theme::RADIUS_SM))
                    .cursor_pointer()
                    .text_size(px(theme::TEXT_CAPTION))
                    .text_color(theme::TEXT_SECONDARY)
                    .bg(theme::CONTROL)
                    .hover(|style| style.bg(theme::CONTROL_HOVER).text_color(theme::TEXT))
                    .child(action.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        match action {
                            HostHeaderAction::Cancel => this.cancel_host_connection(&host_id, cx),
                            HostHeaderAction::Connect
                            | HostHeaderAction::Refresh
                            | HostHeaderAction::Retry => this.connect_host(&host_id, cx),
                        }
                    })),
            );
        }
        host_header
            .when(!t3_only || host.t3_available(), |el| {
                el.child(Self::host_create_button(host, t3_only, cx))
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_lines)] // Declarative GPUI tree hierarchy.
    fn project_tree(
        &self,
        host_index: usize,
        host: &HostItem,
        active: Option<&SessionSelection>,
        retained: &[SessionSelection],
        preferences: &workspace::SidebarPreferences,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let can_add = host.can_add_kwt_project();
        let can_remove = host.can_remove_kwt_project();
        let mut tree = div().w_full().flex().flex_col().child({
            let mut header = div()
                .h(px(SESSION_GROUP_ROW_HEIGHT))
                .flex()
                .items_center()
                .pl(px(SESSION_GROUP_INSET))
                .pr_1()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::TEXT_MUTED)
                .child(div().flex_1().child("Projects"));
            if host.kwt_refreshing() {
                header = header.child(div().px_1().child(icon(
                    if host.kwt_mutating() {
                        Icon::Loader
                    } else {
                        Icon::RefreshCw
                    },
                    12.0,
                    theme::TEXT_MUTED,
                )));
            }
            if can_add {
                let host_id = host.id().to_owned();
                let endpoint = host.endpoint().to_owned();
                header = header.child(
                    div()
                        .id(("add-kwt-project", host_index))
                        .size(px(22.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::HOVER))
                        .child(icon(Icon::Plus, 14.0, theme::TEXT_MUTED))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_add_project(&host_id, &endpoint, window, cx);
                        })),
                );
            }
            header
        });
        if let Some(diagnostic) = host.kwt_diagnostic() {
            tree = tree.child(Self::capability_diagnostic_row(
                host_index,
                host.id(),
                "retry-kwt",
                diagnostic.message().to_owned(),
                cx,
            ));
        }
        for (project_index, project) in host.projects().iter().enumerate() {
            let project_for_remove = project.clone();
            let project_for_create = project.clone();
            let host_id = host.id().to_owned();
            let endpoint = host.endpoint().to_owned();
            let project_group = format!("project-{host_index}-{project_index}");
            let mut row = div()
                .group(project_group.clone())
                .mx(px(6.0))
                .mt(px(4.0))
                .h(px(sidebar::row_height(preferences)))
                .px(px(theme::SPACE_2))
                .rounded(px(theme::RADIUS_SM))
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .text_size(px(theme::TEXT_BODY))
                .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::TEXT_SOFT)
                .hover(|style| style.bg(theme::HOVER))
                .child(icon(Icon::Folder, 15.0, theme::TEXT_MUTED))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .child(project.name().to_owned()),
                );
            if let Some(trust) = project.config_trust().filter(|t| t.is_ignored()) {
                row = row.child(kwt_directories::kwt_trust_badge_button(
                    (
                        gpui::ElementId::named_usize("project-trust-host", host_index),
                        project_index.to_string(),
                    ),
                    kwt_directories::TrustBadgeTarget {
                        trust,
                        name: project.name().to_owned(),
                        host_id: host.id().to_owned(),
                        host_name: host.name().to_owned(),
                        path: project.path().to_owned(),
                    },
                    cx,
                ));
            }
            if can_remove {
                let create_host_id = host_id.clone();
                let create_endpoint = endpoint.clone();
                row = row.child(
                    div()
                        .id(("create-kwt-worktree", project_index))
                        .size(px(22.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(theme::RADIUS_SM))
                        .cursor_pointer()
                        .opacity(0.0)
                        .group_hover(project_group.clone(), |style| style.opacity(1.0))
                        .hover(|style| style.bg(theme::HOVER))
                        .tooltip(|_, cx| sidebar::tooltip("New worktree".to_owned(), cx))
                        .child(icon(Icon::Plus, theme::ICON_SM, theme::TEXT_MUTED))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_new_worktree(
                                &create_host_id,
                                &create_endpoint,
                                &project_for_create,
                                window,
                                cx,
                            );
                        })),
                );
            }
            if can_remove {
                row = row.child(
                    div()
                        .id(("remove-kwt-project", project_index))
                        .size(px(22.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(theme::RADIUS_SM))
                        .cursor_pointer()
                        .opacity(0.0)
                        .group_hover(project_group, |style| style.opacity(1.0))
                        .hover(|style| style.bg(theme::DANGER_SOFT))
                        .tooltip(|_, cx| sidebar::tooltip("Remove project".to_owned(), cx))
                        .child(icon(Icon::X, theme::ICON_SM, theme::TEXT_MUTED))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_remove_project(
                                &host_id,
                                &endpoint,
                                &project_for_remove,
                                window,
                                cx,
                            );
                        })),
                );
            }
            tree = tree.child(row);
            for (worktree_index, worktree) in project.worktrees().iter().enumerate() {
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
                let is_active = active
                    .is_some_and(|active| kwt_selection_matches_presentation(&selection, active));
                let is_retained = retained
                    .iter()
                    .any(|retained| kwt_selection_matches_presentation(&selection, retained));
                let endpoint_is_resolved = match worktree.tmux_attach_mode() {
                    KwtTmuxAttachMode::Direct => {
                        !host.is_ssh() || matches!(worktree.tmux_socket_name(), None | Some("kwt"))
                    }
                    KwtTmuxAttachMode::Protected => worktree
                        .tmux_socket_name()
                        .is_some_and(|name| !name.is_empty()),
                };
                let open_mode = worktree_row_open_mode(host, worktree, is_active || is_retained);
                let can_open = open_mode != WorktreeOpenMode::Disabled;
                let can_kill = can_kill_worktree(host, worktree, is_active || is_retained);
                let open_target = WorktreeOpenTarget {
                    host_id: host.id().to_owned(),
                    endpoint: host.endpoint().to_owned(),
                    repository: project.repository().to_owned(),
                    project_path: project.path().to_owned(),
                    registration_fingerprint: project.registration_fingerprint().to_owned(),
                    worktree_path: worktree.path().to_owned(),
                    generation: worktree.generation().map(str::to_owned),
                    session_name: worktree.session_name().to_owned(),
                    tmux_socket_name: worktree.tmux_socket_name().map(str::to_owned),
                    tmux_attach_mode: worktree.tmux_attach_mode(),
                };
                let repair_open_target =
                    (open_mode == WorktreeOpenMode::RepairOrOpen).then(|| open_target.clone());
                let remove_target = (!worktree.is_main()
                    && worktree.generation().is_some()
                    && endpoint_is_resolved
                    && host.connection() == HostConnectionState::Ready
                    && host.kwt_available()
                    && host.kwt_diagnostic().is_none())
                .then(|| WorktreeRemoveTarget {
                    open: open_target.clone(),
                    project_name: project.name().to_owned(),
                    branch: worktree.branch().to_owned(),
                    session_was_running: worktree.session_available(),
                    force_required: false,
                    authority: None,
                    operation_id: None,
                });
                let status = sidebar::WorktreeRowStatus::from_worktree(worktree);
                tree = tree.child(Self::worktree_row(
                    host_index,
                    project_index,
                    worktree_index,
                    worktree.branch().to_owned(),
                    &status,
                    host.tmux_agent_activity(worktree.session_name(), worktree.tmux_socket_name()),
                    selection,
                    if is_active {
                        WorktreeRowPresence::Active
                    } else if worktree.session_available() || is_retained {
                        WorktreeRowPresence::Live
                    } else {
                        WorktreeRowPresence::Idle
                    },
                    can_open,
                    can_kill,
                    repair_open_target,
                    remove_target,
                    preferences,
                    cx,
                ));
            }
        }
        tree.children(self.directory_browser_rows(
            host_index,
            host,
            active,
            retained,
            preferences,
            cx,
        ))
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn worktree_row(
        host_index: usize,
        project_index: usize,
        worktree_index: usize,
        label: String,
        status: &sidebar::WorktreeRowStatus,
        activity: Option<&workspace::AgentActivity>,
        selection: SessionSelection,
        presence: WorktreeRowPresence,
        can_open: bool,
        can_kill: bool,
        worktree_target: Option<WorktreeOpenTarget>,
        remove_target: Option<WorktreeRemoveTarget>,
        preferences: &workspace::SidebarPreferences,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let is_active = presence.is_active();
        let is_live = presence.is_live();
        let row_group = format!("worktree-actions-{host_index}-{project_index}-{worktree_index}");
        let mut actions = tmux_row_actions(is_active, can_kill);
        if let Some(target) = remove_target {
            actions.push(SessionRowAction::RemoveWorktree(Box::new(target)));
        }
        let has_actions = !actions.is_empty();
        let wt_icon = if status.pr_number.is_some() {
            Icon::GitPullRequest
        } else {
            Icon::GitBranch
        };
        let mut row = div()
            .id((
                gpui::ElementId::named_usize("worktree-host", host_index),
                format!("{project_index}-{worktree_index}"),
            ))
            .group(row_group.clone())
            .relative()
            .mx(px(6.0))
            .h(px(sidebar::row_height(preferences)))
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .pl(px(23.0))
            .pr(px(theme::SPACE_2))
            .rounded(px(theme::RADIUS_SM))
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
            .child(icon(
                wt_icon,
                15.0,
                if is_active {
                    theme::ACCENT
                } else if is_live {
                    theme::SUCCESS
                } else {
                    theme::TEXT_MUTED
                },
            ))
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
                        theme::TEXT_SOFT
                    })
                    .child(label),
            );
        if let Some(activity) = activity {
            row = row.child(sidebar::activity_badge(activity));
        }
        if let Some(cluster) = sidebar::worktree_status_cluster(status, is_active) {
            row = row.child(if has_actions {
                div()
                    .flex_none()
                    .group_hover(row_group.clone(), |style| style.opacity(0.0))
                    .child(cluster)
            } else {
                div().flex_none().child(cluster)
            });
        }
        if let Some(hint) = status.tooltip(activity) {
            row = row.tooltip(move |_, cx| sidebar::tooltip(hint.clone(), cx));
        }
        if has_actions {
            let context_selection = selection.clone();
            let context_actions = actions.clone();
            row = row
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
                            host_index,
                            format!("worktree-{project_index}-{worktree_index}"),
                            selection.clone(),
                            actions,
                            row_group,
                            cx,
                        )
                        .w(px(22.0))
                        .h(px(sidebar::row_height(preferences) - 4.0)),
                    ),
                );
        }
        row.when(can_open, |element| {
            element.on_click(cx.listener(move |this, _, window, cx| {
                if let Some(target) = &worktree_target {
                    this.select_worktree(target, window, cx);
                } else {
                    this.select_session(&selection, window, cx);
                }
            }))
        })
        .into_any_element()
    }

    fn capability_diagnostic_row(
        host_index: usize,
        host_id: &str,
        retry_id: &'static str,
        message: String,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let host_id = host_id.to_owned();
        div()
            .mx_2()
            .mb_1()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(theme::PANEL)
            .flex()
            .items_start()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_xs()
                    .text_color(theme::TEXT_SECONDARY)
                    .child(message),
            )
            .child(
                div()
                    .id((retry_id, host_index))
                    .flex_none()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(theme::ACCENT)
                    .child("Retry")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.connect_host(&host_id, cx);
                    })),
            )
            .into_any_element()
    }

    fn session_action_menu_button(
        host_index: usize,
        row_id: String,
        selection: SessionSelection,
        actions: Vec<SessionRowAction>,
        row_group: String,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id((
                gpui::ElementId::named_usize("session-menu-host", host_index),
                row_id,
            ))
            .flex_none()
            .size(px(22.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .opacity(0.0)
            .group_hover(row_group, |style| style.opacity(1.0))
            .cursor_pointer()
            .hover(|style| style.bg(theme::HOVER))
            .child(icon(Icon::Ellipsis, 14.0, theme::TEXT_SECONDARY))
            .tooltip(|_, cx| sidebar::tooltip("Session actions".to_owned(), cx))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    this.open_session_action_menu(
                        selection.clone(),
                        actions.clone(),
                        event.position(),
                        window,
                        cx,
                    );
                }),
            )
    }

    /// A window whose tmux session ended. It offers the copy kwt saved of
    /// that session once the host lists one and no longer lists the session.
    fn session_ended_element(
        hosts: &[HostItem],
        host_id: &str,
        session: &str,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let copy = hosts
            .iter()
            .find(|host| host.id() == host_id)
            .and_then(|host| {
                host.restorable_saved_tmux_sessions()
                    .into_iter()
                    .find(|entry| entry.session == session)
            });
        let mut element = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .items_center()
            .justify_center()
            .text_color(theme::TEXT_SOFT)
            .child(format!("“{session}” ended"));
        if let Some(copy) = copy {
            let button = div()
                .id("restore-ended-session")
                .px_3()
                .py_1()
                .rounded_md()
                .bg(theme::CONTROL);
            element = element.child(if copy.is_restoring {
                button.child("Restoring…")
            } else {
                let host_id = host_id.to_owned();
                button
                    .cursor_pointer()
                    .text_color(theme::TEXT)
                    .child("Restore saved copy")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.restore_saved_tmux_sessions(
                            &host_id,
                            vec![copy.id.clone()],
                            false,
                            cx,
                        );
                    }))
            });
        }
        element.into_any_element()
    }

    fn session_restore_panel(
        &self,
        hosts: &[HostItem],
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let restore = self.session_restore.as_ref()?;
        let copy = session_restore_panel_copy(restore, hosts);
        let mut actions = div().mt_1().flex().items_center().gap_2();
        if let Some(primary) = copy.primary_action {
            actions = actions.child(
                div()
                    .id("retry-session-restore")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(theme::CONTROL)
                    .hover(|style| style.bg(theme::CONTROL_HOVER))
                    .text_sm()
                    .text_color(theme::TEXT)
                    .child(primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.retry_session_restore(cx);
                    })),
            );
        }
        actions = actions.child(
            div()
                .id("dismiss-session-restore")
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .border_1()
                .border_color(theme::LINE)
                .hover(|style| style.bg(theme::HOVER).text_color(theme::TEXT))
                .text_sm()
                .text_color(theme::TEXT_SECONDARY)
                .child(copy.dismiss_label)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dismiss_session_restore(cx);
                })),
        );
        let mut panel = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .items_center()
            .justify_center()
            .px_6()
            .child(
                div()
                    .text_base()
                    .text_color(theme::TEXT)
                    .child(copy.headline),
            );
        if let Some(detail) = copy.detail {
            panel = panel.child(
                div()
                    .max_w(px(460.0))
                    .text_sm()
                    .text_color(theme::TEXT_MUTED)
                    .child(detail),
            );
        }
        Some(panel.child(actions).into_any_element())
    }

    fn no_hosts_landing_element(cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_3))
            .items_center()
            .justify_center()
            .px_6()
            .child(icon(Icon::Server, 24.0, theme::TEXT_MUTED))
            .child(
                div()
                    .text_size(px(theme::TEXT_BODY))
                    .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::TEXT)
                    .child("No terminal hosts are available."),
            )
            .child(
                div()
                    .text_center()
                    .text_size(px(theme::TEXT_LABEL))
                    .line_height(px(theme::TEXT_LABEL_LINE_HEIGHT))
                    .text_color(theme::TEXT_MUTED)
                    .child("Add an SSH host to connect to remote multiplexers."),
            )
            .child(
                div()
                    .id("empty-state-add-host")
                    .mt(px(theme::SPACE_1))
                    .h(px(30.0))
                    .px(px(theme::SPACE_3))
                    .rounded(px(theme::RADIUS_SM))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .bg(theme::ACCENT_FILL)
                    .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                    .text_size(px(theme::TEXT_LABEL))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::ON_FILL)
                    .cursor_pointer()
                    .child(icon(Icon::Plus, theme::ICON_SM, theme::ON_FILL))
                    .child("Add Host")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_add_ssh_host(window, cx);
                    })),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_lines)] // Keep ready/disconnected/unavailable landing actions together.
    fn host_landing_element(host: &HostItem, cx: &mut Context<Self>) -> gpui::AnyElement {
        let host_id = host.id().to_owned();
        let endpoint = host.endpoint().to_owned();
        let add_host_button = div()
            .id("landing-add-host")
            .h(px(30.0))
            .px(px(theme::SPACE_3))
            .rounded(px(theme::RADIUS_SM))
            .flex()
            .items_center()
            .gap(px(6.0))
            .border_1()
            .border_color(theme::LINE)
            .hover(|style| style.bg(theme::HOVER).text_color(theme::TEXT))
            .text_size(px(theme::TEXT_LABEL))
            .text_color(theme::TEXT_SECONDARY)
            .cursor_pointer()
            .child(icon(Icon::Server, theme::ICON_SM, theme::TEXT_SECONDARY))
            .child("Add Host")
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_add_ssh_host(window, cx);
            }));

        match host.connection() {
            HostConnectionState::Ready => {
                let empty = host_inventory_empty(host);
                let headline = if empty {
                    format!("No sessions on {}", host.name())
                } else {
                    host_landing_text(host).to_owned()
                };
                let subtitle = if empty {
                    "Start a new session or add another host."
                } else {
                    "Pick a session from the sidebar, or open Command Palette to jump straight in."
                };
                let mut actions = div()
                    .mt(px(theme::SPACE_1))
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_2));
                if let Some(kind) = first_creatable_session_kind(host) {
                    let create_host_id = host_id.clone();
                    let create_endpoint = endpoint.clone();
                    let primary = empty;
                    actions = actions.child(
                        div()
                            .id("landing-new-session")
                            .h(px(30.0))
                            .px(px(theme::SPACE_3))
                            .rounded(px(theme::RADIUS_SM))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .text_size(px(theme::TEXT_LABEL))
                            .font_weight(FontWeight::MEDIUM)
                            .when(primary, |el| {
                                el.bg(theme::ACCENT_FILL)
                                    .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                                    .text_color(theme::ON_FILL)
                                    .child(icon(Icon::Plus, theme::ICON_SM, theme::ON_FILL))
                            })
                            .when(!primary, |el| {
                                el.bg(theme::CONTROL)
                                    .hover(|style| style.bg(theme::CONTROL_HOVER))
                                    .text_color(theme::TEXT)
                                    .child(icon(Icon::Plus, theme::ICON_SM, theme::TEXT))
                            })
                            .child("New Session")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_new_session(
                                    &create_host_id,
                                    &create_endpoint,
                                    kind,
                                    window,
                                    cx,
                                );
                            })),
                    );
                }
                if empty {
                    actions = actions.child(add_host_button);
                } else {
                    actions = actions.child(
                        div()
                            .id("landing-open-palette")
                            .h(px(30.0))
                            .px(px(theme::SPACE_3))
                            .rounded(px(theme::RADIUS_SM))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .border_1()
                            .border_color(theme::LINE)
                            .hover(|style| style.bg(theme::HOVER).text_color(theme::TEXT))
                            .text_size(px(theme::TEXT_LABEL))
                            .text_color(theme::TEXT_SECONDARY)
                            .cursor_pointer()
                            .child(icon(Icon::Search, theme::ICON_SM, theme::TEXT_SECONDARY))
                            .child("Search Sessions")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_command_palette(window, cx);
                            })),
                    );
                }
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_2))
                    .items_center()
                    .justify_center()
                    .px_6()
                    .child(icon(Icon::Terminal, 24.0, theme::TEXT_MUTED))
                    .child(
                        div()
                            .text_size(px(theme::TEXT_BODY))
                            .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::TEXT)
                            .child(headline),
                    )
                    .child(
                        div()
                            .max_w(px(420.0))
                            .text_center()
                            .text_size(px(theme::TEXT_LABEL))
                            .line_height(px(theme::TEXT_LABEL_LINE_HEIGHT))
                            .text_color(theme::TEXT_MUTED)
                            .child(subtitle),
                    )
                    .child(actions)
                    .into_any_element()
            }
            HostConnectionState::Disconnected | HostConnectionState::Unavailable => {
                let retry = host.connection() == HostConnectionState::Unavailable;
                let primary_label = if retry { "Retry" } else { "Connect" };
                let primary_id = if retry {
                    "landing-retry-host"
                } else {
                    "landing-connect-host"
                };
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_2))
                    .items_center()
                    .justify_center()
                    .px_6()
                    .child(icon(Icon::Server, 24.0, theme::TEXT_MUTED))
                    .child(
                        div()
                            .text_size(px(theme::TEXT_BODY))
                            .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::TEXT)
                            .child(host.name().to_owned()),
                    )
                    .child(
                        div()
                            .max_w(px(440.0))
                            .text_center()
                            .text_size(px(theme::TEXT_LABEL))
                            .line_height(px(theme::TEXT_LABEL_LINE_HEIGHT))
                            .text_color(theme::TEXT_MUTED)
                            .child(host_status_text(host)),
                    )
                    .child(
                        div()
                            .mt(px(theme::SPACE_1))
                            .flex()
                            .items_center()
                            .gap(px(theme::SPACE_2))
                            .child(
                                div()
                                    .id(primary_id)
                                    .h(px(30.0))
                                    .px(px(theme::SPACE_3))
                                    .rounded(px(theme::RADIUS_SM))
                                    .flex()
                                    .items_center()
                                    .bg(theme::ACCENT_FILL)
                                    .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                                    .text_size(px(theme::TEXT_LABEL))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::ON_FILL)
                                    .cursor_pointer()
                                    .child(primary_label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.connect_host(&host_id, cx);
                                    })),
                            )
                            .child(add_host_button),
                    )
                    .into_any_element()
            }
            HostConnectionState::Connecting => div()
                .size_full()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_2))
                .items_center()
                .justify_center()
                .px_6()
                .child(icon(Icon::Loader, 24.0, theme::TEXT_MUTED))
                .child(
                    div()
                        .text_size(px(theme::TEXT_BODY))
                        .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
                        .text_color(theme::TEXT_SOFT)
                        .child(host_status_text(host)),
                )
                .child(
                    div()
                        .id("landing-cancel-connect")
                        .mt(px(theme::SPACE_1))
                        .h(px(30.0))
                        .px(px(theme::SPACE_3))
                        .rounded(px(theme::RADIUS_SM))
                        .flex()
                        .items_center()
                        .bg(theme::CONTROL)
                        .hover(|style| style.bg(theme::CONTROL_HOVER))
                        .text_size(px(theme::TEXT_LABEL))
                        .text_color(theme::TEXT)
                        .cursor_pointer()
                        .child("Cancel")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.cancel_host_connection(&host_id, cx);
                        })),
                )
                .into_any_element(),
        }
    }

    fn ready_element(
        endpoint: &str,
        sessions: &[workspace::SessionItem],
        host: Option<&HostItem>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let refresh_host_id = host.map(|host| host.id().to_owned());
        let mut list = div().flex().flex_col().gap_2().p_6().max_w(px(720.0));
        list = list
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xl()
                            .text_color(theme::TEXT)
                            .child(format!("Tmux sessions in {endpoint}")),
                    )
                    .child(
                        div()
                            .id("refresh-sessions")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(theme::CONTROL)
                            .child("Refresh")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(host_id) = &refresh_host_id {
                                    this.connect_host(host_id, cx);
                                } else {
                                    this.refresh(cx);
                                }
                            })),
                    ),
            )
            .child(div().text_sm().text_color(theme::TEXT_MUTED).mb_4().child(
                "Select an existing session. Ghosthub attaches as an ordinary tmux client.",
            ));
        if sessions.is_empty() {
            let empty = host.map_or_else(|| "No tmux sessions.".to_owned(), empty_inventory_text);
            list = list.child(div().p_4().rounded_md().bg(theme::RAISED).child(empty));
        }
        for (index, session) in sessions.iter().enumerate() {
            let name = session.name().to_owned();
            let selection =
                SessionSelection::new(host.map_or("wsl", HostItem::id), endpoint, session.name());
            let detail = if session.attached_clients() == 0 {
                "detached".to_owned()
            } else {
                format!("{} client(s)", session.attached_clients())
            };
            list = list.child(
                div()
                    .id(("session", index))
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_4()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(theme::RAISED)
                    .hover(|style| style.bg(theme::HOVER))
                    .child(name.clone())
                    .child(div().text_sm().text_color(theme::TEXT_MUTED).child(detail))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.attach(&selection, window, cx);
                    })),
            );
        }
        div()
            .size_full()
            .flex()
            .justify_center()
            .child(list)
            .into_any_element()
    }
}

fn clears_when_input_queue_is_empty(diagnostic: Option<&str>) -> bool {
    diagnostic == Some(INPUT_BUFFERED_DIAGNOSTIC)
}

fn clears_after_input_delivery(
    diagnostic: Option<&str>,
    recovered_refusal: bool,
    refusal_pending: bool,
) -> bool {
    (recovered_refusal && diagnostic == Some(INPUT_BUFFER_FULL_DIAGNOSTIC))
        || (!refusal_pending && diagnostic == Some(INPUT_BUFFERED_DIAGNOSTIC))
}

fn terminal_presentation_id(content: &WorkspaceContent) -> Option<u64> {
    match content {
        WorkspaceContent::Terminal {
            presentation_id, ..
        } => Some(*presentation_id),
        _ => None,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TreeSession {
    agent_activity: Option<workspace::AgentActivity>,
    selection: SessionSelection,
    kill_selection: SessionSelection,
    state: TreeSessionState,
    show_endpoint: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TreeHerdrSession {
    selection: SessionSelection,
    inventory: Option<workspace::HerdrSessionItem>,
    active: bool,
    access: HerdrRowAccess,
    show_endpoint: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HerdrRowAccess {
    Cached,
    OpenOnly,
    Mutable,
}

impl HerdrRowAccess {
    const fn can_open(self) -> bool {
        !matches!(self, Self::Cached)
    }

    const fn can_mutate(self) -> bool {
        matches!(self, Self::Mutable)
    }

    const fn can_restart(self) -> bool {
        matches!(self, Self::Mutable)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HostHeaderAction {
    Connect,
    Cancel,
    Refresh,
    Retry,
}

impl HostHeaderAction {
    const fn element_id(self) -> &'static str {
        match self {
            Self::Connect => "connect-host",
            Self::Cancel => "cancel-host-refresh",
            Self::Refresh => "refresh-host",
            Self::Retry => "retry-host",
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Connect => "Connect",
            Self::Cancel => "Cancel Connection",
            Self::Refresh => "Refresh",
            Self::Retry => "Retry",
        }
    }

    /// The host row's button: an icon for actions a connected host shows all
    /// the time, and the title for actions that ask for attention.
    fn label(self) -> gpui::AnyElement {
        match self {
            Self::Cancel => icon(Icon::X, 14.0, theme::TEXT_MUTED).into_any_element(),
            Self::Refresh => icon(Icon::RefreshCw, 13.0, theme::TEXT_MUTED).into_any_element(),
            Self::Connect | Self::Retry => self.title().into_any_element(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HerdrRowAction {
    Stop,
    Restart,
    Delete,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SessionRowAction {
    Detach,
    Rename,
    KillSession,
    RemoveWorktree(Box<WorktreeRemoveTarget>),
    Herdr(HerdrRowAction),
    RestoreSavedTmux { entry_id: String, continuing: bool },
    DismissSavedTmux { entry_id: String, host_name: String },
}

fn herdr_lifecycle_copy(
    confirmation: &workspace::HerdrLifecycleConfirmation,
) -> (&'static str, String, &'static str) {
    let selection = confirmation.selection();
    match confirmation.action() {
        workspace::HerdrLifecycleAction::Stop => (
            "Stop Session",
            format!(
                "Stop “{}” on {}?",
                selection.session(),
                selection.endpoint()
            ),
            "This terminates every process in the session while preserving its saved workspace layout.",
        ),
        workspace::HerdrLifecycleAction::Delete => (
            "Delete Session",
            format!(
                "Delete “{}” on {}?",
                selection.session(),
                selection.endpoint()
            ),
            "This permanently removes the stopped session and its saved workspace layout.",
        ),
    }
}

fn herdr_row_actions(session: &workspace::HerdrSessionItem) -> Vec<HerdrRowAction> {
    if session.lifecycle_action().is_some() || session.launch_pending() {
        return Vec::new();
    }
    match session.state() {
        HerdrSessionState::Running => vec![HerdrRowAction::Stop],
        HerdrSessionState::Stopped if session.is_default() => vec![HerdrRowAction::Restart],
        HerdrSessionState::Stopped => vec![HerdrRowAction::Restart, HerdrRowAction::Delete],
    }
}

fn available_herdr_row_actions(
    access: HerdrRowAccess,
    session: &workspace::HerdrSessionItem,
) -> Vec<HerdrRowAction> {
    if access.can_mutate() {
        herdr_row_actions(session)
    } else if access.can_restart() && session.state() == HerdrSessionState::Stopped {
        vec![HerdrRowAction::Restart]
    } else {
        Vec::new()
    }
}

fn tmux_row_actions(active: bool, can_kill: bool) -> Vec<SessionRowAction> {
    let mut actions = Vec::with_capacity(2);
    if active {
        actions.push(SessionRowAction::Detach);
    }
    if can_kill {
        actions.push(SessionRowAction::KillSession);
    }
    actions
}

fn herdr_session_menu_actions(
    active: bool,
    lifecycle: Vec<HerdrRowAction>,
) -> Vec<SessionRowAction> {
    let mut actions = Vec::with_capacity(lifecycle.len() + usize::from(active));
    if active {
        actions.push(SessionRowAction::Detach);
    }
    actions.extend(lifecycle.into_iter().map(SessionRowAction::Herdr));
    actions
}

fn herdr_operation_label(session: &workspace::HerdrSessionItem) -> Option<&'static str> {
    match session.lifecycle_action() {
        Some(workspace::HerdrLifecycleAction::Stop) => Some("Stopping…"),
        Some(workspace::HerdrLifecycleAction::Delete) => Some("Deleting…"),
        None if session.launch_pending() => Some("Starting…"),
        None => None,
    }
}

fn session_creation_available(host: &HostItem, kind: NewSessionKind) -> bool {
    if !host.accepts_session_actions() {
        return false;
    }
    match kind {
        NewSessionKind::Tmux => host.tmux_available() && host.tmux_diagnostic().is_none(),
        NewSessionKind::Herdr => host.herdr_available() && host.herdr_diagnostic().is_none(),
        NewSessionKind::Zellij => host.zellij_available() && host.zellij_diagnostic().is_none(),
    }
}

fn first_creatable_session_kind(host: &HostItem) -> Option<NewSessionKind> {
    [
        NewSessionKind::Tmux,
        NewSessionKind::Herdr,
        NewSessionKind::Zellij,
    ]
    .into_iter()
    .find(|kind| session_creation_available(host, *kind))
}

fn host_inventory_empty(host: &HostItem) -> bool {
    host.sessions().is_empty()
        && host.herdr_sessions().is_empty()
        && host.herdr_core_rows().is_empty()
        && host.zellij_sessions().is_empty()
        && host.rex_sessions().is_empty()
        && host.restorable_saved_tmux_sessions().is_empty()
}

fn host_landing_text(host: &HostItem) -> &'static str {
    if host_inventory_empty(host) {
        "No sessions available."
    } else {
        "Choose a session to open its terminal."
    }
}

const fn host_header_action(connection: HostConnectionState) -> HostHeaderAction {
    match connection {
        HostConnectionState::Disconnected => HostHeaderAction::Connect,
        HostConnectionState::Connecting => HostHeaderAction::Cancel,
        HostConnectionState::Ready => HostHeaderAction::Refresh,
        HostConnectionState::Unavailable => HostHeaderAction::Retry,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TreeSessionState {
    Active,
    ActiveKillable,
    Retained,
    RetainedKillable,
    Fresh,
    FreshOpenOnly,
    Cached,
}

impl TreeSessionState {
    const fn is_active(self) -> bool {
        matches!(self, Self::Active | Self::ActiveKillable)
    }

    const fn can_open(self) -> bool {
        !matches!(self, Self::Cached)
    }

    const fn can_kill(self) -> bool {
        matches!(
            self,
            Self::ActiveKillable | Self::RetainedKillable | Self::Fresh
        )
    }
}

fn active_session_selection(content: &WorkspaceContent) -> Option<SessionSelection> {
    match content {
        WorkspaceContent::Attaching {
            host_id,
            endpoint,
            session,
            kind,
        }
        | WorkspaceContent::Terminal {
            host_id,
            endpoint,
            session,
            kind,
            ..
        } => Some(match kind {
            workspace::SessionKind::Tmux => SessionSelection::new(host_id, endpoint, session),
            workspace::SessionKind::Herdr => SessionSelection::herdr(host_id, endpoint, session),
            workspace::SessionKind::HerdrCore => {
                SessionSelection::herdr_core(host_id, endpoint, session)
            }
            workspace::SessionKind::Zellij => SessionSelection::zellij(host_id, endpoint, session),
            workspace::SessionKind::Rex => return None,
        }),
        WorkspaceContent::Shell
        | WorkspaceContent::Loading
        | WorkspaceContent::Ready { .. }
        | WorkspaceContent::SessionEnded { .. }
        | WorkspaceContent::Error { .. } => None,
    }
}

fn host_owns_worktree_presentation(host: &HostItem, selection: &SessionSelection) -> bool {
    if selection.tmux_attach_mode().is_some() {
        host.kwt_owns_workspace_presentation(selection)
    } else {
        selection.host_id() == host.id()
            && selection.endpoint() == host.endpoint()
            && host.kwt_owns_tmux_session(selection.session(), selection.tmux_socket_name())
    }
}

fn kwt_selection_matches_presentation(
    selection: &SessionSelection,
    presentation: &SessionSelection,
) -> bool {
    selection == presentation
        || (selection.tmux_attach_mode() == Some(KwtTmuxAttachMode::Direct)
            && selection.tmux_socket_name() == presentation.tmux_socket_name()
            && presentation.tmux_attach_mode().is_none()
            && presentation.kind() == workspace::SessionKind::Tmux
            && selection.host_id() == presentation.host_id()
            && selection.endpoint() == presentation.endpoint()
            && selection.session() == presentation.session())
}

fn tree_sessions(
    host: &HostItem,
    active: Option<&SessionSelection>,
    retained: &[SessionSelection],
    hide_worktree_sessions: bool,
) -> Vec<TreeSession> {
    let active_for_host = active.filter(|active| {
        active.host_id() == host.id() && active.kind() == workspace::SessionKind::Tmux
    });

    let mut selections = host
        .sessions()
        .iter()
        .filter(|session| {
            !hide_worktree_sessions || !host.kwt_owns_tmux_session(session.name(), None)
        })
        .map(|session| {
            (
                SessionSelection::new(host.id(), host.endpoint(), session.name()),
                true,
            )
        })
        .collect::<Vec<_>>();
    for selection in retained
        .iter()
        .filter(|selection| {
            selection.host_id() == host.id()
                && selection.kind() == workspace::SessionKind::Tmux
                && (!hide_worktree_sessions || !host_owns_worktree_presentation(host, selection))
        })
        .chain(active_for_host.into_iter().filter(|selection| {
            !hide_worktree_sessions || !host_owns_worktree_presentation(host, selection)
        }))
    {
        if let Some((candidate, _)) = selections.iter_mut().find(|(candidate, _)| {
            candidate.host_id() == selection.host_id()
                && candidate.endpoint() == selection.endpoint()
                && candidate.session() == selection.session()
                && candidate.tmux_socket_name() == selection.tmux_socket_name()
        }) {
            // Keep the presentation's exact worktree authority in the shared session row.
            *candidate = selection.clone();
        } else {
            selections.push((selection.clone(), false));
        }
    }
    let host_accepts_actions = host.accepts_session_actions();
    selections
        .into_iter()
        .map(|(selection, discovered)| {
            let retained = retained.contains(&selection);
            let is_active = active == Some(&selection);
            let has_exact_socket = selection.tmux_socket_name().is_some();
            let can_kill = host_accepts_actions
                && (discovered || (has_exact_socket && (is_active || retained)));
            let state = match (is_active, retained, host_accepts_actions, can_kill) {
                (true, _, _, true) => TreeSessionState::ActiveKillable,
                (true, _, _, false) => TreeSessionState::Active,
                (false, true, _, true) => TreeSessionState::RetainedKillable,
                (false, true, _, false) => TreeSessionState::Retained,
                (false, false, true, true) => TreeSessionState::Fresh,
                (false, false, true, false) => TreeSessionState::FreshOpenOnly,
                (false, false, false, _) => TreeSessionState::Cached,
            };
            TreeSession {
                agent_activity: (selection.endpoint() == host.endpoint())
                    .then(|| {
                        host.tmux_agent_activity(selection.session(), selection.tmux_socket_name())
                            .cloned()
                    })
                    .flatten(),
                // A retained client can outlive its project. Keep it for opening,
                // but use the ordinary inventory target for destructive confirmation.
                kill_selection: if discovered && !host_owns_worktree_presentation(host, &selection)
                {
                    SessionSelection::new(host.id(), host.endpoint(), selection.session())
                } else {
                    selection.clone()
                },
                state,
                show_endpoint: selection.endpoint() != host.endpoint(),
                selection,
            }
        })
        .collect()
}

fn tree_herdr_sessions(
    host: &HostItem,
    active: Option<&SessionSelection>,
    retained: &[SessionSelection],
) -> Vec<TreeHerdrSession> {
    let active_for_host = active.filter(|selection| {
        selection.host_id() == host.id() && selection.kind() == workspace::SessionKind::Herdr
    });
    let mut sessions = host
        .herdr_sessions()
        .iter()
        .map(|inventory| TreeHerdrSession {
            selection: SessionSelection::herdr(host.id(), host.endpoint(), inventory.name()),
            inventory: Some(inventory.clone()),
            active: false,
            access: HerdrRowAccess::Cached,
            show_endpoint: false,
        })
        .collect::<Vec<_>>();
    for selection in retained
        .iter()
        .filter(|selection| {
            selection.host_id() == host.id() && selection.kind() == workspace::SessionKind::Herdr
        })
        .chain(active_for_host)
    {
        if !sessions
            .iter()
            .any(|candidate| candidate.selection == *selection)
        {
            sessions.push(TreeHerdrSession {
                selection: selection.clone(),
                inventory: None,
                active: false,
                access: HerdrRowAccess::Cached,
                show_endpoint: selection.endpoint() != host.endpoint(),
            });
        }
    }
    let host_can_open = host.accepts_session_actions() && host.herdr_diagnostic().is_none();
    for session in &mut sessions {
        session.active = active == Some(&session.selection);
        let retained = retained.contains(&session.selection);
        session.access = if session.inventory.is_some() && host_can_open {
            HerdrRowAccess::Mutable
        } else if session.active || retained {
            HerdrRowAccess::OpenOnly
        } else {
            HerdrRowAccess::Cached
        };
    }
    sessions
}

fn tree_zellij_sessions(
    host: &HostItem,
    active: Option<&SessionSelection>,
    retained: &[SessionSelection],
) -> Vec<TreeSession> {
    let active_for_host = active.filter(|selection| {
        selection.host_id() == host.id() && selection.kind() == workspace::SessionKind::Zellij
    });
    let mut selections = host
        .zellij_sessions()
        .iter()
        .map(|session| {
            (
                SessionSelection::zellij(host.id(), host.endpoint(), session.name()),
                true,
            )
        })
        .collect::<Vec<_>>();
    for selection in retained
        .iter()
        .filter(|selection| {
            selection.host_id() == host.id() && selection.kind() == workspace::SessionKind::Zellij
        })
        .chain(active_for_host)
    {
        if !selections
            .iter()
            .any(|(candidate, _)| candidate == selection)
        {
            selections.push((selection.clone(), false));
        }
    }
    let host_accepts_actions = host.accepts_session_actions() && host.zellij_diagnostic().is_none();
    selections
        .into_iter()
        .map(|(selection, discovered)| {
            let retained = retained.contains(&selection);
            let is_active = active == Some(&selection);
            let can_kill = discovered && host_accepts_actions;
            let state = match (is_active, retained, host_accepts_actions, can_kill) {
                (true, _, _, true) => TreeSessionState::ActiveKillable,
                (true, _, _, false) => TreeSessionState::Active,
                (false, true, _, true) => TreeSessionState::RetainedKillable,
                (false, true, _, false) => TreeSessionState::Retained,
                (false, false, true, true) => TreeSessionState::Fresh,
                (false, false, true, false) => TreeSessionState::FreshOpenOnly,
                (false, false, false, _) => TreeSessionState::Cached,
            };
            TreeSession {
                agent_activity: None,
                show_endpoint: selection.endpoint() != host.endpoint(),
                kill_selection: selection.clone(),
                selection,
                state,
            }
        })
        .collect()
}

fn kill_confirmation_title(selection: &SessionSelection) -> String {
    format!(
        "Kill “{}” on {}?",
        selection.session(),
        selection.endpoint()
    )
}

fn kill_confirmation_description(selection: &SessionSelection) -> String {
    format!(
        "This permanently terminates every window, pane, and process in this session on {}.",
        selection.endpoint()
    )
}

fn workspace_window_title_for_snapshot(snapshot: &workspace::WorkspaceSnapshot) -> String {
    if let WorkspaceContent::Terminal {
        host_id,
        endpoint,
        session,
        kind: workspace::SessionKind::HerdrCore,
        ..
    }
    | WorkspaceContent::Attaching {
        host_id,
        endpoint,
        session,
        kind: workspace::SessionKind::HerdrCore,
    } = snapshot.content()
        && let Some(row) = snapshot
            .hosts()
            .iter()
            .find(|host| host.id() == host_id)
            .and_then(|host| {
                host.herdr_core_rows()
                    .iter()
                    .find(|row| row.address == *session)
            })
    {
        return format!("{} — {endpoint} — {WINDOW_TITLE}", row.title);
    }
    workspace_window_title(snapshot.content())
}

fn workspace_window_title(content: &WorkspaceContent) -> String {
    match content {
        WorkspaceContent::Attaching {
            endpoint, session, ..
        }
        | WorkspaceContent::Terminal {
            endpoint, session, ..
        }
        | WorkspaceContent::SessionEnded {
            endpoint, session, ..
        } => format!("{session} — {endpoint} — {WINDOW_TITLE}"),
        WorkspaceContent::Ready { endpoint, .. } => format!("{endpoint} — {WINDOW_TITLE}"),
        WorkspaceContent::Shell | WorkspaceContent::Loading | WorkspaceContent::Error { .. } => {
            WINDOW_TITLE.to_owned()
        }
    }
}

const fn application_navigation_width(sidebar_visible: bool, has_hosts: bool) -> f32 {
    if sidebar_visible && has_hosts {
        APP_NAVIGATION_WIDTH
    } else {
        0.0
    }
}

fn transitioned_presentation(observed: &mut Option<u64>, current: Option<u64>) -> bool {
    if *observed == current {
        false
    } else {
        *observed = current;
        true
    }
}

fn queued_input_matches_presentation(
    input: &QueuedUiInput,
    active_presentation: Option<u64>,
) -> bool {
    active_presentation == Some(input.presentation_id)
}

fn coalesce_last_resize(
    pending: &mut VecDeque<QueuedUiInput>,
    presentation_id: u64,
    resize: TerminalResize,
) -> bool {
    let Some(last) = pending.back_mut() else {
        return false;
    };
    if last.presentation_id != presentation_id || !matches!(last.input, PendingUiInput::Resize(_)) {
        return false;
    }
    last.input = PendingUiInput::Resize(resize);
    true
}

fn coalesce_last_wheel(
    pending: &mut VecDeque<QueuedUiInput>,
    presentation_id: u64,
    batch: WheelBatch,
    accepted_after_refusal: Option<u64>,
) -> bool {
    let Some(last) = pending.back_mut() else {
        return false;
    };
    let PendingUiInput::Wheel(pending_batch) = &mut last.input else {
        return false;
    };
    if last.presentation_id != presentation_id || pending_batch.input != batch.input {
        return false;
    }
    pending_batch.remaining = pending_batch.remaining.saturating_add(batch.remaining);
    last.accepted_after_refusal = accepted_after_refusal;
    true
}

fn clear_terminal_input_state(
    pending_input: &mut VecDeque<QueuedUiInput>,
    pending_input_bytes: &mut usize,
    input_refusal: &mut InputRefusal,
) {
    pending_input.clear();
    *pending_input_bytes = 0;
    *input_refusal = InputRefusal::default();
}

impl Drop for RootView {
    /// Every way a window closes ends here, the title bar's close button
    /// included. Quitting has already closed the scene, so it is kept.
    fn drop(&mut self) {
        #[cfg(windows)]
        self.t3_views.shutdown();
        self.workspace.close_window();
    }
}

impl Focusable for RootView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RootView {
    #[allow(clippy::too_many_lines)] // Root composition keeps overlay ordering explicit.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_keyboard_bindings();
        let _scope_changed = self.sync_terminal_scope();
        let _handled = self.handle_events(cx);
        let mut snapshot = self.workspace.snapshot();
        if snapshot.rex_window().is_none() {
            self.rex_paint.clear();
            self.rex_drag = None;
            self.rex_tab_menu = None;
            if self
                .rex_rename
                .as_ref()
                .is_some_and(rex_window::RenameDraft::is_window)
            {
                self.rex_rename = None;
                window.focus(&self.focus, cx);
            }
            if self.rex_close.take().is_some() {
                window.focus(&self.focus, cx);
            }
        }
        self.sync_terminal_font(window, snapshot.appearance());
        cx.set_cursor_hide_mode(if self.workspace.hide_mouse_while_typing() {
            gpui::CursorHideMode::OnTyping
        } else {
            gpui::CursorHideMode::Never
        });
        #[cfg(windows)]
        self.sync_t3_view(window, cx);
        if std::mem::take(&mut self.resize_after_open) {
            self.resize_for_window(window);
        }
        if self.restore_focus {
            window.focus(
                if self.palette.is_some() {
                    &self.palette_focus
                } else if self.kwt_trust_notice.is_some() {
                    &self.kwt_trust_focus
                } else if self.rex_rename.is_some() {
                    &self.create_focus
                } else if self.rex_close.is_some() || self.quit_confirmation.is_prompting() {
                    &self.kill_focus
                } else if self.t3.finder.is_some() {
                    &self.t3_finder_focus
                } else if self.t3.new_thread.is_some() {
                    &self.t3_new_thread_focus
                } else if self.t3.action_menu.is_some() {
                    &self.t3_menu_focus
                } else {
                    &self.focus
                },
                cx,
            );
            self.restore_focus = false;
        }
        if !self.quit_confirmation.is_prompting()
            && !self.ssh_prompts.is_empty()
            && !self.ssh_prompt_focus.is_focused(window)
        {
            self.palette = None;
            self.directory_menu = None;
            self.t3.dismiss_modals();
            window.focus(&self.ssh_prompt_focus, cx);
        }
        self.synchronize_render_state(&mut snapshot);
        self.directory_browser.sync_hosts(snapshot.hosts());
        let title = workspace_window_title_for_snapshot(&snapshot);
        window.set_window_title(&title);
        let content = self.content_element(&snapshot, cx);
        let palette_overlay = self.command_palette_overlay(window, cx);
        let creation_overlay = self.new_session_overlay(&snapshot, window, cx);
        let rename_overlay = self.session_rename_overlay(window, cx);
        let rex_rename_overlay = self.rex_rename_overlay(window, cx);
        let rex_tab_menu_overlay = self.rex_tab_menu_overlay(window, cx);
        let project_overlay = self.project_overlay(window, cx);
        let kwt_trust_overlay = self.kwt_trust_notice_overlay(cx);
        let settings_overlay = self.settings_overlay(window, cx);
        let ssh_prompt_overlay = self.ssh_prompt_overlay(window, cx);
        let session_action_menu = self.session_action_menu_overlay(window, cx);
        let directory_menu = self.directory_menu_overlay(window, cx);
        let sidebar_menu = self.sidebar_menu_overlay(window, cx);
        let t3_finder_overlay = self.t3_finder_overlay(window, cx);
        let t3_new_thread_overlay = self.t3_new_thread_overlay(window, cx);
        let t3_action_menu_overlay = self.t3_thread_action_menu_overlay(window, cx);
        let kill_overlay = self.pending_session_kill_overlay(window, cx);
        let saved_tmux_dismiss_overlay = self.pending_saved_tmux_dismiss_overlay(window, cx);
        let herdr_lifecycle_overlay = self.pending_herdr_lifecycle_overlay(window, cx);
        let quit_confirmation_overlay = self.pending_quit_confirmation_overlay(window, cx);
        let mut root = div()
            .id("application-shell")
            .when(
                terminal_presentation_id(snapshot.content()).is_none(),
                |root| root.track_focus(&self.focus),
            )
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::CHROME)
            .text_color(theme::TEXT)
            .when(cfg!(target_os = "linux"), |root| root.font_family("Inter"))
            .on_key_down(cx.listener(Self::on_application_key_down))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                this.toggle_sidebar(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextSession, window, cx| {
                this.cycle_session(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousSession, window, cx| {
                this.cycle_session(true, window, cx);
            }))
            .child(self.title_bar(&snapshot, window, cx))
            .child(div().flex_1().min_h_0().w_full().child(content))
            .children(palette_overlay)
            .children(creation_overlay)
            .children(rename_overlay)
            .children(rex_rename_overlay)
            .children(rex_tab_menu_overlay)
            .children(project_overlay)
            .children(kwt_trust_overlay)
            .children(settings_overlay)
            .children(session_action_menu)
            .children(directory_menu)
            .children(sidebar_menu)
            .children(t3_finder_overlay)
            .children(t3_new_thread_overlay)
            .children(t3_action_menu_overlay)
            .children(kill_overlay)
            .children(saved_tmux_dismiss_overlay)
            .children(herdr_lifecycle_overlay);

        if let Some(notice) = self.terminal_notice.visible() {
            root = root.child(
                div()
                    .absolute()
                    .left_4()
                    .bottom_4()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme::faded(theme::WARNING, 40))
                    .bg(theme::WARNING_SURFACE)
                    .shadow_md()
                    .text_color(theme::WARNING)
                    .child(notice.to_owned()),
            );
        }
        if let Some(diagnostic) = &self.diagnostic {
            root = root.child(
                div()
                    .absolute()
                    .left_4()
                    .bottom_12()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme::faded(theme::DANGER, 40))
                    .bg(theme::DANGER_SURFACE)
                    .shadow_md()
                    .text_color(theme::TEXT)
                    .child(diagnostic.clone()),
            );
        }
        if let Some(presentation_id) = terminal_presentation_id(snapshot.content())
            && let Some(paste_id) = self.workspace.pending_paste_id(presentation_id)
        {
            root = root.child(
                div()
                    .absolute()
                    .left_4()
                    .right_4()
                    .bottom_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .p_4()
                    .rounded_md()
                    .border_1()
                    .border_color(theme::faded(theme::WARNING, 45))
                    .bg(theme::WARNING_SURFACE)
                    .shadow_lg()
                    .text_color(theme::TEXT)
                    .child("Paste potentially unsafe text? It may execute commands immediately.")
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .id("cancel-paste")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(theme::CONTROL)
                                    .hover(|style| style.bg(theme::CONTROL_HOVER))
                                    .text_color(theme::TEXT)
                                    .cursor_pointer()
                                    .child("Cancel")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.resolve_paste(presentation_id, paste_id, false, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id("approve-paste")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(theme::WARNING_FILL)
                                    .text_color(theme::ON_FILL)
                                    .child("Paste")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.resolve_paste(presentation_id, paste_id, true, cx);
                                    })),
                            ),
                    ),
            );
        }
        root.children(ssh_prompt_overlay)
            .children(quit_confirmation_overlay)
    }
}

fn session_action_menu_position(
    anchor_x: f32,
    anchor_y: f32,
    viewport_width: f32,
    viewport_height: f32,
    action_count: usize,
) -> (f32, f32) {
    let action_count = u16::try_from(action_count).unwrap_or(u16::MAX);
    let menu_height = f32::from(action_count) * SESSION_ACTION_MENU_ITEM_HEIGHT
        + SESSION_ACTION_MENU_VERTICAL_CHROME;
    popup_position(
        anchor_x,
        anchor_y,
        viewport_width,
        viewport_height,
        SESSION_ACTION_MENU_WIDTH,
        menu_height,
    )
}

fn popup_position(
    anchor_x: f32,
    anchor_y: f32,
    viewport_width: f32,
    viewport_height: f32,
    menu_width: f32,
    menu_height: f32,
) -> (f32, f32) {
    let max_left =
        (viewport_width - menu_width - SESSION_ACTION_MENU_MARGIN).max(SESSION_ACTION_MENU_MARGIN);
    let left = (anchor_x - menu_width).clamp(SESSION_ACTION_MENU_MARGIN, max_left);
    let max_top = (viewport_height - menu_height - SESSION_ACTION_MENU_MARGIN)
        .max(SESSION_ACTION_MENU_MARGIN);
    let below = anchor_y + SESSION_ACTION_MENU_OFFSET;
    let preferred_top = if below + menu_height > viewport_height - SESSION_ACTION_MENU_MARGIN {
        anchor_y - menu_height - SESSION_ACTION_MENU_OFFSET
    } else {
        below
    };
    let top = preferred_top.clamp(SESSION_ACTION_MENU_MARGIN, max_top);
    (left, top)
}

fn centered(text: impl Into<String>) -> gpui::AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .px_8()
        .text_color(theme::TEXT_SOFT)
        .child(
            div()
                .w_full()
                .max_w(px(640.0))
                .min_w_0()
                .text_center()
                .child(text.into()),
        )
        .into_any_element()
}

fn new_session_validation(
    snapshot: &workspace::WorkspaceSnapshot,
    draft: &NewSessionDraft,
) -> Option<String> {
    let Some(host) = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == draft.host_id.as_str())
    else {
        return Some("The selected host is no longer available.".to_owned());
    };
    if host.endpoint() != draft.endpoint {
        return Some(
            "The host endpoint changed. Close this dialog and choose the host again.".to_owned(),
        );
    }
    if !host.accepts_session_actions() {
        return Some(if host.is_ssh() {
            "Wait for the SSH host connection before creating a session.".to_owned()
        } else {
            "Reconnect the WSL host before creating a session.".to_owned()
        });
    }
    if draft.name.trim().is_empty() {
        return None;
    }
    match draft.kind {
        NewSessionKind::Tmux => {
            if !host.tmux_available() || host.tmux_diagnostic().is_some() {
                return Some("tmux is not available on this host.".to_owned());
            }
            let Ok(name) = SessionName::parse(&draft.name) else {
                return Some(
                    "Use 1–100 characters without #, periods, colons, or line breaks.".to_owned(),
                );
            };
            host.sessions()
                .iter()
                .any(|session| session.name() == name.as_str())
                .then(|| "A tmux session with this name already exists on this host.".to_owned())
        }
        NewSessionKind::Herdr => {
            if !host.herdr_available() || host.herdr_diagnostic().is_some() {
                return Some("Herdr is not available on this host.".to_owned());
            }
            let Ok(name) = workspace::HerdrSessionName::parse(&draft.name) else {
                return Some(
                    "Use 1–64 ASCII letters, numbers, periods, underscores, or hyphens.".to_owned(),
                );
            };
            host.herdr_sessions()
                .iter()
                .any(|session| session.name() == name.as_str())
                .then(|| {
                    "A Herdr session with this name already exists on this host. Restart it instead."
                        .to_owned()
                })
        }
        NewSessionKind::Zellij => {
            if !host.zellij_available() || host.zellij_diagnostic().is_some() {
                return Some("Zellij is not available on this host.".to_owned());
            }
            let name = match workspace::ZellijSessionName::parse(&draft.name) {
                Ok(name) => name,
                Err(error) => return Some(error.to_string()),
            };
            host.zellij_sessions()
                .iter()
                .any(|session| session.name() == name.as_str())
                .then(|| "A Zellij session with this name already exists on this host.".to_owned())
        }
    }
}

fn title_bar_context(snapshot: &workspace::WorkspaceSnapshot) -> Option<(Icon, String, String)> {
    if let Some(rex) = snapshot.rex_window() {
        let host = snapshot
            .hosts()
            .iter()
            .find(|h| h.id() == rex.selection.host_id());
        let host_label = host.map_or_else(
            || rex.selection.endpoint().to_owned(),
            |h| h.name().to_owned(),
        );
        let session_title = host
            .and_then(|h| h.rex_sessions().iter().find(|s| s.id == rex.session_id))
            .map_or_else(|| rex.selection.session().to_owned(), |s| s.title.clone());
        return Some((Icon::Terminal, session_title, host_label));
    }
    let (host_id, endpoint, session, kind) = match snapshot.content() {
        WorkspaceContent::Terminal {
            host_id,
            endpoint,
            session,
            kind,
            ..
        }
        | WorkspaceContent::Attaching {
            host_id,
            endpoint,
            session,
            kind,
        } => (host_id.as_str(), endpoint.as_str(), session.as_str(), *kind),
        _ => return None,
    };
    let host = snapshot.hosts().iter().find(|h| h.id() == host_id);
    let host_label = host.map_or_else(|| endpoint.to_owned(), |h| h.name().to_owned());
    if kind == workspace::SessionKind::HerdrCore
        && let Some(row) = host.and_then(|h| {
            h.herdr_core_rows()
                .iter()
                .find(|row| row.address == session)
        })
    {
        return Some((Icon::Terminal, row.title.clone(), host_label));
    }
    if let Some(active) = snapshot.active_selection()
        && let Some(worktree) = host.and_then(|h| {
            h.projects().iter().find_map(|p| {
                p.worktrees().iter().find(|wt| {
                    let selection = SessionSelection::kwt_workspace(
                        h.id(),
                        h.endpoint(),
                        wt.session_name(),
                        wt.tmux_attach_mode(),
                        wt.tmux_socket_name().map(str::to_owned),
                        wt.path(),
                        wt.generation().map(str::to_owned),
                    );
                    kwt_selection_matches_presentation(&selection, active)
                })
            })
        })
    {
        let glyph = if worktree.linked_pull_request_number().is_some() {
            Icon::GitPullRequest
        } else {
            Icon::GitBranch
        };
        return Some((glyph, worktree.branch().to_owned(), host_label));
    }
    Some((Icon::Terminal, session.to_owned(), host_label))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TitleBarLeftMode {
    AlignedToSidebar,
    CompactBrand,
    ToggleOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TitleBarSearchMode {
    FullWithKeycaps,
    LabelOnly,
    IconOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TitleBarLayout {
    left: TitleBarLeftMode,
    search: TitleBarSearchMode,
}

fn title_bar_layout(
    window_width: f32,
    sidebar_aligned: bool,
    has_update: bool,
    keycaps_width: f32,
) -> TitleBarLayout {
    let fixed_right = TITLEBAR_SETTINGS_WIDTH
        + TITLEBAR_DIVIDER_WIDTH
        + TITLEBAR_WINDOW_CONTROLS_WIDTH
        + if has_update {
            TITLEBAR_UPDATE_PILL_WIDTH
        } else {
            0.0
        };
    let left = if sidebar_aligned
        && window_width
            >= TITLEBAR_LEFT_PADDING
                + TITLEBAR_SIDEBAR_LEFT_WIDTH
                + TITLEBAR_MIN_CENTER_WIDTH
                + TITLEBAR_SEARCH_ICON_WIDTH
                + fixed_right
    {
        TitleBarLeftMode::AlignedToSidebar
    } else if window_width
        >= TITLEBAR_LEFT_PADDING
            + TITLEBAR_COMPACT_BRAND_WIDTH
            + TITLEBAR_SEARCH_ICON_WIDTH
            + fixed_right
    {
        TitleBarLeftMode::CompactBrand
    } else {
        TitleBarLeftMode::ToggleOnly
    };
    let left_width = match left {
        TitleBarLeftMode::AlignedToSidebar => TITLEBAR_SIDEBAR_LEFT_WIDTH,
        TitleBarLeftMode::CompactBrand => TITLEBAR_COMPACT_BRAND_WIDTH,
        TitleBarLeftMode::ToggleOnly => TITLEBAR_TOGGLE_ONLY_WIDTH,
    };
    let remaining = window_width - TITLEBAR_LEFT_PADDING - left_width - fixed_right;
    let search = if keycaps_width > 0.0
        && remaining >= TITLEBAR_MIN_CENTER_WIDTH + TITLEBAR_SEARCH_LABEL_WIDTH + keycaps_width
    {
        TitleBarSearchMode::FullWithKeycaps
    } else if remaining >= TITLEBAR_MIN_CENTER_WIDTH + TITLEBAR_SEARCH_LABEL_WIDTH {
        TitleBarSearchMode::LabelOnly
    } else {
        TitleBarSearchMode::IconOnly
    };
    TitleBarLayout { left, search }
}

fn keycap_badges_width(tokens: &[String]) -> f32 {
    if tokens.is_empty() {
        return 0.0;
    }
    let caps: f32 = tokens
        .iter()
        .map(|token| {
            let chars = f32::from(u16::try_from(token.chars().count()).unwrap_or(u16::MAX));
            (chars * 7.0 + 10.0).max(18.0)
        })
        .sum();
    let gaps = f32::from(u16::try_from(tokens.len().saturating_sub(1)).unwrap_or(u16::MAX)) * 3.0;
    theme::SPACE_2 + caps + gaps
}

fn keycap_tokens(chord: &workspace::KeyChord) -> Vec<String> {
    let display = chord.display();
    let mut parts: Vec<String> = display
        .split('+')
        .filter(|part| !part.is_empty())
        .map(|part| {
            if part == "Plus" {
                "+".to_owned()
            } else {
                part.to_owned()
            }
        })
        .collect();
    if display.ends_with("++") {
        parts.push("+".to_owned());
    }
    parts
}

fn keycap_badges(chord: &workspace::KeyChord) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(3.0))
        .children(keycap_tokens(chord).into_iter().map(|token| {
            div()
                .h(px(18.0))
                .min_w(px(18.0))
                .px(px(5.0))
                .rounded(px(4.0))
                .bg(theme::CONTROL)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(theme::TEXT_CAPTION))
                .line_height(px(theme::TEXT_CAPTION_LINE_HEIGHT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::TEXT_SECONDARY)
                .child(token)
        }))
}

fn window_control(id: &'static str, control: Icon, area: WindowControlArea) -> gpui::AnyElement {
    let tip = match area {
        WindowControlArea::Min => "Minimize",
        WindowControlArea::Max if control == Icon::Copy => "Restore",
        WindowControlArea::Max => "Maximize",
        WindowControlArea::Close => "Close",
        WindowControlArea::Drag => "",
    };
    let button = div()
        .id(id)
        .group(id)
        .w(px(46.0))
        .h_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(area)
        .when(!tip.is_empty(), |el| {
            el.tooltip(move |_, cx| sidebar::tooltip(tip.to_owned(), cx))
        })
        .child(
            icon(
                control,
                if matches!(control, Icon::Square | Icon::Copy) {
                    12.0
                } else {
                    15.0
                },
                theme::TEXT_SECONDARY,
            )
            .group_hover(id, |style| style.text_color(theme::ON_FILL)),
        )
        .on_click(move |_, window, _| match area {
            WindowControlArea::Min => window.minimize_window(),
            WindowControlArea::Max => window.zoom_window(),
            WindowControlArea::Close => window.remove_window(),
            WindowControlArea::Drag => {}
        });
    if area == WindowControlArea::Close {
        button
            .hover(|style| style.bg(theme::WINDOW_CLOSE))
            .into_any_element()
    } else {
        button
            .hover(|style| style.bg(theme::HOVER))
            .into_any_element()
    }
}

fn window_close_control(cx: &mut Context<RootView>) -> gpui::AnyElement {
    div()
        .id("window-close")
        .group("window-close")
        .w(px(46.0))
        .h_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(WindowControlArea::Close)
        .tooltip(|_, cx| sidebar::tooltip("Close".to_owned(), cx))
        .child(
            icon(Icon::X, 15.0, theme::TEXT_SECONDARY)
                .group_hover("window-close", |style| style.text_color(theme::ON_FILL)),
        )
        .hover(|style| style.bg(theme::WINDOW_CLOSE))
        .on_click(cx.listener(|this, _, window, cx| {
            this.request_window_close(window, cx);
        }))
        .into_any_element()
}

fn paint_run_element(run: PaintRun, cell_width: f32) -> gpui::AnyElement {
    let columns = u16::try_from(run.columns).unwrap_or(u16::MAX);
    let width = cell_width * f32::from(columns);
    let mut element = div()
        .flex_none()
        .w(px(width))
        .overflow_hidden()
        .bg(theme::content(run.background))
        .text_color(theme::content(run.foreground))
        .child(run.text);
    if run.style.contains(CellStyle::BOLD) {
        element = element.font_weight(FontWeight::BOLD);
    }
    if run.style.contains(CellStyle::ITALIC) {
        element = element.italic();
    }
    if run.style.contains(CellStyle::UNDERLINE) {
        element = element.underline();
    }
    if run.style.contains(CellStyle::STRIKE) {
        element = element.line_through();
    }
    element = match run.cursor {
        Some(CursorShape::Bar) => element
            .border_l_2()
            .border_color(theme::content(run.foreground)),
        Some(CursorShape::Underline) => element
            .border_b_2()
            .border_color(theme::content(run.foreground)),
        Some(CursorShape::Block | CursorShape::Hidden) | None => element,
    };
    element.into_any_element()
}

fn named_key(key: &str) -> Option<NamedKey> {
    match key.to_ascii_lowercase().as_str() {
        "enter" => Some(NamedKey::Enter),
        "tab" => Some(NamedKey::Tab),
        "backspace" => Some(NamedKey::Backspace),
        "escape" => Some(NamedKey::Escape),
        "up" => Some(NamedKey::ArrowUp),
        "down" => Some(NamedKey::ArrowDown),
        "left" => Some(NamedKey::ArrowLeft),
        "right" => Some(NamedKey::ArrowRight),
        "home" => Some(NamedKey::Home),
        "end" => Some(NamedKey::End),
        "pageup" => Some(NamedKey::PageUp),
        "pagedown" => Some(NamedKey::PageDown),
        "insert" => Some(NamedKey::Insert),
        "delete" => Some(NamedKey::Delete),
        "numpaddecimal" | "kpdecimal" => Some(NamedKey::KeypadDecimal),
        "numpaddivide" | "kpdivide" => Some(NamedKey::KeypadDivide),
        "numpadmultiply" | "kpmultiply" => Some(NamedKey::KeypadMultiply),
        "numpadsubtract" | "kpsubtract" => Some(NamedKey::KeypadSubtract),
        "numpadadd" | "kpadd" => Some(NamedKey::KeypadAdd),
        "numpadenter" | "kpenter" => Some(NamedKey::KeypadEnter),
        "numpadequal" | "kpequal" => Some(NamedKey::KeypadEqual),
        value if value.starts_with("numpad") => value[6..].parse().ok().map(NamedKey::KeypadDigit),
        value if value.starts_with("kp") => value[2..].parse().ok().map(NamedKey::KeypadDigit),
        value if value.len() > 1 && value.starts_with('f') => {
            value[1..].parse().ok().map(NamedKey::F)
        }
        _ => None,
    }
}

#[cfg(test)]
fn terminal_key_input(keystroke: &gpui::Keystroke, event: InputKeyEvent) -> Option<KeyInput> {
    let canonical = canonical_terminal_key(keystroke);
    terminal_key_input_with_canonical(keystroke, event, &canonical)
}

fn terminal_key_input_with_canonical(
    keystroke: &gpui::Keystroke,
    event: InputKeyEvent,
    canonical: &CanonicalTerminalKey,
) -> Option<KeyInput> {
    terminal_owned_key_input(keystroke, event, canonical)
}

fn terminal_owned_key_input(
    keystroke: &gpui::Keystroke,
    event: InputKeyEvent,
    canonical: &CanonicalTerminalKey,
) -> Option<KeyInput> {
    // GPUI's Windows backend removes the synthetic Ctrl+Alt pair generated by
    // right-Alt on AltGr layouts, while preserving genuine Ctrl+Alt chords.
    let modifiers = canonical.modifiers;
    let key_char = keystroke
        .key_char
        .as_deref()
        .filter(|text| !text.is_empty());
    let layout_logical;
    let logical_key = if keystroke.key.eq_ignore_ascii_case("space") {
        " "
    } else if let Some(unshifted) = canonical.layout.and_then(|layout| layout.unshifted) {
        layout_logical = unshifted.to_string();
        layout_logical.as_str()
    } else {
        &keystroke.key
    };
    if let Some(key) = named_key(&keystroke.key) {
        return Some(KeyInput::named(key, modifiers).with_event(event));
    }
    if let Some(text) =
        key_char.or_else(|| keystroke.key.eq_ignore_ascii_case("space").then_some(" "))
    {
        return Some(KeyInput::text_with_key(text, logical_key, modifiers).with_event(event));
    }
    ctrl_key_input(keystroke, event, canonical)
}

fn ctrl_key_input(
    keystroke: &gpui::Keystroke,
    event: InputKeyEvent,
    canonical: &CanonicalTerminalKey,
) -> Option<KeyInput> {
    if !keystroke.modifiers.control {
        return None;
    }
    if let Some(layout) = canonical.layout
        && let Some(logical) = layout.unshifted
        && let Some(produced) = if canonical.modifiers.shift {
            layout.shifted
        } else {
            layout.unshifted
        }
    {
        return Some(
            KeyInput::text_with_key(
                produced.to_string(),
                logical.to_string(),
                canonical.modifiers,
            )
            .with_event(event),
        );
    }

    let mut characters = keystroke.key.chars();
    let raw = characters.next()?;
    if characters.next().is_some() {
        return None;
    }

    let (logical, produced) = if canonical.modifiers.shift {
        (
            raw,
            if raw.is_ascii_lowercase() {
                raw.to_ascii_uppercase()
            } else {
                shifted_ascii_key(raw).unwrap_or(raw)
            },
        )
    } else {
        (raw, raw)
    };
    if !is_ascii_control_chord(produced) {
        return None;
    }

    Some(
        KeyInput::text_with_key(
            produced.to_string(),
            logical.to_string(),
            canonical.modifiers,
        )
        .with_event(event),
    )
}

const fn shifted_ascii_key(character: char) -> Option<char> {
    match character {
        '`' => Some('~'),
        '1' => Some('!'),
        '2' => Some('@'),
        '3' => Some('#'),
        '4' => Some('$'),
        '5' => Some('%'),
        '6' => Some('^'),
        '7' => Some('&'),
        '8' => Some('*'),
        '9' => Some('('),
        '0' => Some(')'),
        '-' => Some('_'),
        '=' => Some('+'),
        '[' => Some('{'),
        ']' => Some('}'),
        '\\' => Some('|'),
        ';' => Some(':'),
        '\'' => Some('"'),
        ',' => Some('<'),
        '.' => Some('>'),
        '/' => Some('?'),
        _ => None,
    }
}

fn canonical_terminal_key(keystroke: &gpui::Keystroke) -> CanonicalTerminalKey {
    canonical_terminal_key_with(keystroke, platform_layout_key)
}

fn retained_key_event(
    keyboard: &TerminalKeyboard,
    keystroke: &gpui::Keystroke,
    event: InputKeyEvent,
) -> Option<(CanonicalTerminalKey, KeyInput)> {
    retained_key_event_with(keyboard, keystroke, event, platform_layout_key)
}

fn retained_key_event_with(
    keyboard: &TerminalKeyboard,
    keystroke: &gpui::Keystroke,
    event: InputKeyEvent,
    resolve: impl FnOnce(char) -> Option<LayoutKey>,
) -> Option<(CanonicalTerminalKey, KeyInput)> {
    let canonical = canonical_terminal_key_with(keystroke, resolve);
    if !keyboard.accepts(&canonical.identity, event) {
        return None;
    }
    let input = match event {
        InputKeyEvent::Repeat => terminal_owned_key_input(keystroke, event, &canonical)
            .or_else(|| keyboard.input_for(&canonical.identity, event, canonical.modifiers)),
        InputKeyEvent::Release => {
            keyboard.input_for(&canonical.identity, event, canonical.modifiers)
        }
        InputKeyEvent::Press => None,
    }?;
    Some((canonical, input))
}

fn canonical_terminal_key_with(
    keystroke: &gpui::Keystroke,
    resolve: impl FnOnce(char) -> Option<LayoutKey>,
) -> CanonicalTerminalKey {
    let mut modifiers = input_modifiers(keystroke.modifiers);
    let layout = single_character(&keystroke.key).and_then(resolve);
    let identity = if let Some(layout) = layout {
        if layout.shift_required {
            modifiers.shift = true;
        }
        TerminalKeyIdentity::Layout(layout.virtual_key)
    } else {
        TerminalKeyIdentity::Logical(keystroke.key.clone())
    };
    CanonicalTerminalKey {
        identity,
        modifiers,
        layout,
    }
}

fn single_character(value: &str) -> Option<char> {
    let mut characters = value.chars();
    let character = characters.next()?;
    characters.next().is_none().then_some(character)
}

#[cfg(windows)]
fn platform_layout_key(character: char) -> Option<LayoutKey> {
    windows_key::resolve(character)
}

#[cfg(not(windows))]
const fn platform_layout_key(_character: char) -> Option<LayoutKey> {
    None
}

fn is_ascii_control_chord(character: char) -> bool {
    character.is_ascii()
        && matches!(
            character as u8,
            b' ' | b'2'..=b'8' | b'/' | b'?' | b'@'..=b'_' | b'`' | b'a'..=b'z'
        )
}

fn is_paste_shortcut(keystroke: &gpui::Keystroke) -> bool {
    keystroke.modifiers.control
        && keystroke.modifiers.shift
        && keystroke.key.eq_ignore_ascii_case("v")
}

fn is_copy_shortcut(keystroke: &gpui::Keystroke) -> bool {
    keystroke.modifiers.control
        && keystroke.modifiers.shift
        && keystroke.key.eq_ignore_ascii_case("c")
        && !keystroke.modifiers.alt
        && !keystroke.modifiers.platform
        && !keystroke.modifiers.function
}

const fn input_modifiers(modifiers: gpui::Modifiers) -> InputModifiers {
    InputModifiers {
        shift: modifiers.shift,
        control: modifiers.control,
        alt: modifiers.alt,
    }
}

const fn terminal_mouse_button(button: GpuiMouseButton) -> Option<MouseButton> {
    match button {
        GpuiMouseButton::Left => Some(MouseButton::Left),
        GpuiMouseButton::Middle => Some(MouseButton::Middle),
        GpuiMouseButton::Right => Some(MouseButton::Right),
        GpuiMouseButton::Navigate(_) => None,
    }
}

const fn mouse_button_index(button: MouseButton) -> usize {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

#[must_use]
pub fn terminal_cell_at(
    x: f32,
    y: f32,
    cell_width: f32,
    line_height: f32,
    size: surface::GridSize,
) -> Option<(usize, usize)> {
    terminal_cell_at_with_offset(x, y, 0.0, 0.0, cell_width, line_height, size)
}

/// Origin (top-left inside the 1 px outer frame border) of the framed main
/// workspace canvas in window coordinates. Shared by single-terminal layout,
/// Rex pane layout, pointer hit-testing, and Rex divider drags.
const fn workspace_canvas_origin(navigation_width: f32) -> (f32, f32) {
    let left_inset = if navigation_width > 0.0 {
        0.0
    } else {
        WORKSPACE_FRAME_INSET
    };
    (
        navigation_width + left_inset + WORKSPACE_FRAME_BORDER,
        APP_TITLEBAR_HEIGHT + WORKSPACE_FRAME_BORDER,
    )
}

/// Position and inner size (inside the 1 px outer frame border) of the framed
/// main workspace canvas.
fn workspace_canvas_rect(
    window_width: f32,
    window_height: f32,
    navigation_width: f32,
) -> (f32, f32, f32, f32) {
    let (x, y) = workspace_canvas_origin(navigation_width);
    let left_inset = if navigation_width > 0.0 {
        0.0
    } else {
        WORKSPACE_FRAME_INSET
    };
    let width = (window_width
        - navigation_width
        - left_inset
        - WORKSPACE_FRAME_INSET
        - 2.0 * WORKSPACE_FRAME_BORDER)
        .max(1.0);
    let height = (window_height
        - APP_TITLEBAR_HEIGHT
        - WORKSPACE_FRAME_INSET
        - 2.0 * WORKSPACE_FRAME_BORDER)
        .max(1.0);
    (x, y, width, height)
}

/// Position and usable cell-grid size for a single terminal inside the framed
/// workspace canvas after subtracting terminal-colored padding.
fn single_terminal_content_rect(
    window_width: f32,
    window_height: f32,
    navigation_width: f32,
) -> (f32, f32, f32, f32) {
    let (canvas_x, canvas_y, canvas_width, canvas_height) =
        workspace_canvas_rect(window_width, window_height, navigation_width);
    (
        canvas_x + TERMINAL_PAD_X,
        canvas_y + TERMINAL_PAD_Y,
        (canvas_width - 2.0 * TERMINAL_PAD_X).max(1.0),
        (canvas_height - 2.0 * TERMINAL_PAD_Y).max(1.0),
    )
}

fn terminal_content_origin(
    navigation_width: f32,
    rex: Option<&workspace::RexWindowSnapshot>,
) -> (f32, f32) {
    let (canvas_x, canvas_y) = workspace_canvas_origin(navigation_width);
    if let Some(rex) = rex {
        let tab_strip = rex_window::tab_strip_height(rex);
        let pane_rect = rex.panes.iter().find(|p| p.focused).map(|p| p.rect);
        (
            canvas_x + pane_rect.map_or(0.0, |r| r.x),
            canvas_y + tab_strip + pane_rect.map_or(0.0, |r| r.y + workspace::PANE_HEADER_HEIGHT),
        )
    } else {
        (canvas_x + TERMINAL_PAD_X, canvas_y + TERMINAL_PAD_Y)
    }
}

fn terminal_cell_at_with_offset(
    x: f32,
    y: f32,
    x_offset: f32,
    y_offset: f32,
    cell_width: f32,
    line_height: f32,
    size: surface::GridSize,
) -> Option<(usize, usize)> {
    let content_x = x - x_offset;
    let content_y = y - y_offset;
    if content_x < 0.0 || content_y < 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let column = (content_x / cell_width).floor() as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let row = (content_y / line_height).floor() as usize;
    (column < size.columns() && row < size.rows()).then_some((column, row))
}

#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn terminal_grid_size(
    width: f32,
    height: f32,
    cell_width: f32,
    line_height: f32,
) -> (usize, usize) {
    let content_width = width.max(1.0);
    let content_height = height.max(1.0);
    (
        (content_width / cell_width).floor().max(1.0) as usize,
        (content_height / line_height).floor().max(1.0) as usize,
    )
}

fn measure_terminal_metrics(
    window: &Window,
    appearance: &workspace::Appearance,
) -> TerminalMetrics {
    let font_size = px(f32::from(appearance.font_size()));
    let text_system = window.text_system();
    let font_id = text_system.resolve_font(&font(appearance.font_family().to_owned()));
    let cell_width =
        normalize_cell_width(text_system.advance(font_id, font_size, '0').map_or_else(
            |_| f32::from(text_system.bounding_box(font_id, font_size).size.width),
            |advance| f32::from(advance.width),
        ));
    let line_height = terminal_line_height(
        f32::from(font_size),
        f32::from(text_system.ascent(font_id, font_size)),
        f32::from(text_system.descent(font_id, font_size)),
    );
    TerminalMetrics {
        cell_width,
        line_height,
    }
}

fn normalize_cell_width(measured: f32) -> f32 {
    measured.max(1.0)
}

fn terminal_font_changed(
    previous_family: &str,
    previous_size: u16,
    current_family: &str,
    current_size: u16,
) -> bool {
    previous_family != current_family || previous_size != current_size
}

fn terminal_line_height(font_size: f32, ascent: f32, descent: f32) -> f32 {
    (ascent + descent + CELL_LINE_GAP)
        .max(font_size * 1.3)
        .ceil()
        .max(1.0)
}

#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "completed wheel lines are represented by a bounded batch count"
)]
pub fn terminal_wheel_steps(remainder: &mut f32, vertical_delta: f32, line_height: f32) -> i32 {
    if !vertical_delta.is_finite() || !line_height.is_finite() || line_height <= 0.0 {
        return 0;
    }
    let total = *remainder + vertical_delta / line_height;
    let completed = total.trunc();
    *remainder = total.fract();
    completed as i32
}

#[must_use]
pub const fn terminal_wheel_action(completed_steps: i32) -> Option<MouseAction> {
    if completed_steps > 0 {
        Some(MouseAction::WheelUp)
    } else if completed_steps < 0 {
        Some(MouseAction::WheelDown)
    } else {
        None
    }
}

/// Start the GPUI event loop and open Ghosthub's windows: each window saved
/// when the app last quit, or one new window.
///
/// # Panics
///
/// Panics if GPUI cannot create the application window.
pub fn run(status: PortStatus, workspace: Workspace) {
    gpui_platform::application()
        .with_assets(icons::Assets)
        .run(move |cx: &mut App| {
            #[cfg(target_os = "linux")]
            load_linux_fonts(cx.text_system());
            let displays: Vec<_> = cx
                .displays()
                .iter()
                .map(|display| display.bounds())
                .collect();
            for workspace in workspace.launch_windows() {
                let bounds = window_frame::initial_bounds(
                    workspace.saved_window_frame(),
                    &displays,
                    Bounds::centered(None, size(px(1100.0), px(720.0)), cx),
                );
                open_workspace_window(status.clone(), workspace, bounds, cx);
            }
            cx.activate(true);
        });
}

/// Open one window over its own scene of the shared workspace.
fn open_workspace_window(
    status: PortStatus,
    workspace: Workspace,
    bounds: Bounds<gpui::Pixels>,
    cx: &mut App,
) {
    workspace.record_window_frame(window_frame::frame_of(bounds));
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(WINDOW_TITLE.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            window_background: WindowBackgroundAppearance::Opaque,
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        },
        move |window, cx| {
            let root = cx.new(|cx| RootView::new(status, workspace, window, cx));
            let close_root = root.clone();
            window.on_window_should_close(cx, move |window, cx| {
                close_root.update(cx, |this, cx| this.handle_window_should_close(window, cx))
            });
            root
        },
    )
    .detach_and_log_err(cx);
}

impl RootView {
    /// Open another window beside this one, at an unmaximized size.
    fn open_new_window(&self, window: &Window, cx: &mut Context<Self>) {
        let fallback = Bounds::centered(None, size(px(1100.0), px(720.0)), cx);
        let bounds = window_frame::new_window_bounds(
            window.window_bounds(),
            window.is_fullscreen(),
            fallback,
        );
        open_workspace_window(
            self.status.clone(),
            self.workspace.open_window(window_frame::frame_of(bounds)),
            bounds,
            cx,
        );
    }

    /// Close every window and quit. Each window keeps its saved state, so
    /// the next launch reopens all of them.
    fn quit(&self, cx: &mut Context<Self>) {
        self.workspace.close_all_windows();
        cx.quit();
    }
}

#[cfg(target_os = "linux")]
fn load_linux_fonts(text: &gpui::TextSystem) {
    use std::borrow::Cow;

    // Register before any measurement so both layout and painting use the bundled faces.
    text.add_fonts(vec![
        Cow::Borrowed(include_bytes!("../fonts/Inter-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../fonts/Inter-Medium.ttf")),
        Cow::Borrowed(include_bytes!("../fonts/Inter-SemiBold.ttf")),
        Cow::Borrowed(include_bytes!("../fonts/Inter-Bold.ttf")),
        Cow::Borrowed(include_bytes!("../fonts/JetBrainsMono-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../fonts/JetBrainsMono-Bold.ttf")),
        Cow::Borrowed(include_bytes!("../fonts/JetBrainsMono-Italic.ttf")),
        Cow::Borrowed(include_bytes!("../fonts/JetBrainsMono-BoldItalic.ttf")),
    ])
    .expect("bundled Linux fonts must load");
}

/// The content area while a T3 Code thread view is showing. The native
/// `WebView2` child window covers this element's bounds.
#[cfg(windows)]
fn t3_webview_element(webview: std::rc::Rc<wry::WebView>) -> gpui::AnyElement {
    div()
        .size_full()
        .child(
            gpui::canvas(
                move |bounds, window, _| {
                    t3_webview::place(&webview, bounds, window.scale_factor());
                },
                |_, (), _, _| {},
            )
            .size_full(),
        )
        .into_any_element()
}

#[cfg(windows)]
impl RootView {
    fn render_t3_view_pane(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let status = self.t3_views.active_status()?;
        Some(match status {
            t3_webview::ActiveT3ViewStatus::Ready => {
                if let Some(webview) = self.t3_views.active_webview() {
                    t3_webview_element(webview)
                } else {
                    Self::t3_loading_pane()
                }
            }
            t3_webview::ActiveT3ViewStatus::Loading => Self::t3_loading_pane(),
            t3_webview::ActiveT3ViewStatus::Failed {
                host_id,
                environment_id,
                thread_id,
                message,
                recoverable,
            } => div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .px_8()
                .bg(theme::FIELD)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::TEXT)
                        .child("T3 Code unavailable"),
                )
                .child(
                    div()
                        .max_w(px(460.0))
                        .text_xs()
                        .text_color(theme::TEXT_SECONDARY)
                        .child(message),
                )
                .when(recoverable, |el| {
                    el.child(
                        div()
                            .id("t3-view-retry")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(theme::ACCENT_FILL)
                            .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                            .text_xs()
                            .text_color(theme::ON_FILL)
                            .cursor_pointer()
                            .child("Retry")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.reload_t3_thread_view(
                                    &host_id,
                                    &environment_id,
                                    &thread_id,
                                    true,
                                    false,
                                    true,
                                    cx,
                                );
                            })),
                    )
                })
                .into_any_element(),
        })
    }

    fn t3_loading_pane() -> gpui::AnyElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::FIELD)
            .child(
                div()
                    .text_xs()
                    .text_color(theme::TEXT_SECONDARY)
                    .child("Loading T3 Code thread…"),
            )
            .into_any_element()
    }

    pub(crate) fn sync_t3_appearance(&self) {
        let payload = self.workspace.resolved_t3_appearance_payload("dark");
        self.t3_views.sync_appearance(&payload);
    }

    pub(crate) fn dismiss_t3_view(&mut self) {
        self.t3.bump_open_generation();
        self.t3_pending_view = None;
        self.t3_views.hide();
        self.observed_surface_generation = u64::MAX;
    }

    /// Creates or shows the pending thread view, drains native `WebView2` events
    /// (shortcuts, `/pair` repairs, external links, in-page navigation), and
    /// hides the native child window while any GPUI overlay is open.
    fn sync_t3_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keyboard = self.workspace.configured_keyboard();
        self.t3_views.sync_keyboard(&keyboard);
        self.sync_t3_appearance();

        let (_changed, events) = self.t3_views.drain_events();
        for event in events {
            match event {
                t3_webview::T3WebViewEvent::OpenExternalUrl(url) => {
                    cx.open_url(&url);
                }
                t3_webview::T3WebViewEvent::Shortcut(action) => {
                    self.dispatch_webview_shortcut(action, window, cx);
                }
                t3_webview::T3WebViewEvent::RepairRequested {
                    host_id,
                    environment_id,
                    thread_id,
                    active_generation,
                    force_repair,
                    force_re_pair,
                } => {
                    if self.t3_views.is_active_generation(active_generation) {
                        self.reload_t3_thread_view(
                            &host_id,
                            &environment_id,
                            &thread_id,
                            force_repair,
                            force_re_pair,
                            false,
                            cx,
                        );
                    }
                }
                t3_webview::T3WebViewEvent::InPageThreadNavigated {
                    host_id,
                    environment_id,
                    thread_id,
                } => {
                    self.handle_in_page_t3_navigation(&host_id, &environment_id, &thread_id);
                }
            }
        }

        if let Some(load) = self.t3_pending_view.take() {
            if !self.t3_views.is_active_host(&load.host_id)
                || !self
                    .t3_views
                    .is_active_generation(load.expected_active_generation)
            {
                return;
            }
            let Some(root) = self.workspace.t3_view_profiles_root() else {
                self.t3_views.fail_active(
                    &load.host_id,
                    "T3 Code views are unavailable.".to_owned(),
                    true,
                );
                return;
            };
            self.t3_views.request(window, &root, load);
            return;
        }
        if !self.t3_views.is_active() {
            return;
        }
        let overlay_open = self.competing_modal_open()
            || self.palette.is_some()
            || self.t3.finder.is_some()
            || self.t3.new_thread.is_some()
            || self.t3.action_menu.is_some()
            || self.sidebar_menu.is_some()
            || self.session_action_menu.is_some();
        self.t3_views.set_visible(!overlay_open);
    }

    fn dispatch_webview_shortcut(
        &mut self,
        action: workspace::ShortcutAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use workspace::ShortcutAction;
        match action {
            ShortcutAction::CommandPalette => self.open_command_palette(window, cx),
            ShortcutAction::T3ThreadFinder => self.toggle_t3_finder(window, cx),
            ShortcutAction::ToggleSidebar => self.toggle_sidebar(window, cx),
            ShortcutAction::NextSession => self.cycle_session(false, window, cx),
            ShortcutAction::PreviousSession => self.cycle_session(true, window, cx),
            ShortcutAction::NewWindow => self.open_new_window(window, cx),
            ShortcutAction::Quit => self.request_quit(window, cx),
            ShortcutAction::SplitRight
            | ShortcutAction::SplitDown
            | ShortcutAction::Find
            | ShortcutAction::IncreaseFontSize
            | ShortcutAction::DecreaseFontSize
            | ShortcutAction::ResetFontSize => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    #[test]
    fn hyperlinks_keep_terminal_colors_and_emphasis_and_hide_with_invisible_text() {
        use super::surface_paint_rows;
        use surface::{CellStyle, Rgb};
        let mut frame = SurfaceFrame::blank(1, GridSize::new(3, 1).unwrap());
        let cell = &mut frame.row_mut(0)[0];
        *cell = surface::Cell::plain("A");
        cell.hyperlink = Some("https://example.com/docs".into());
        cell.foreground = Rgb::new(12, 34, 56);
        cell.style.insert(CellStyle::BOLD);
        let hidden = &mut frame.row_mut(0)[1];
        *hidden = surface::Cell::plain("B");
        hidden.hyperlink = Some("https://example.com/hidden".into());
        hidden.style.insert(CellStyle::HIDDEN);
        let rows = surface_paint_rows(&frame);
        assert_eq!(rows[0][0].foreground, 0x0c_2238);
        assert!(rows[0][0].style.contains(CellStyle::BOLD));
        assert!(rows[0][0].style.contains(CellStyle::UNDERLINE));
        assert!(!rows[0][1].style.contains(CellStyle::UNDERLINE));
        assert!(frame.hyperlink_at(1, 0).is_none());
    }

    #[test]
    fn dialog_text_accepts_space_with_or_without_a_character() {
        for (key, key_char, shift, expected) in [
            ("space", None, false, " "),
            ("space", None, true, " "),
            ("space", Some(" "), false, " "),
            ("e", Some("é"), false, "é"),
            ("1", Some("!"), true, "!"),
        ] {
            let keystroke = gpui::Keystroke {
                key: key.to_owned(),
                key_char: key_char.map(str::to_owned),
                modifiers: gpui::Modifiers {
                    shift,
                    ..gpui::Modifiers::default()
                },
            };
            assert_eq!(
                super::dialog_text(&keystroke),
                Some(expected),
                "{keystroke:?}"
            );
        }
    }

    #[test]
    fn dialog_text_does_not_turn_shortcuts_or_non_text_keys_into_text() {
        for modifiers in [
            gpui::Modifiers::control(),
            gpui::Modifiers {
                alt: true,
                ..gpui::Modifiers::default()
            },
            gpui::Modifiers {
                platform: true,
                ..gpui::Modifiers::default()
            },
            gpui::Modifiers {
                function: true,
                ..gpui::Modifiers::default()
            },
        ] {
            for key_char in [None, Some(" ")] {
                let keystroke = gpui::Keystroke {
                    key: "space".to_owned(),
                    key_char: key_char.map(str::to_owned),
                    modifiers,
                };
                assert_eq!(super::dialog_text(&keystroke), None, "{keystroke:?}");
            }
        }
        let keystroke = gpui::Keystroke {
            key: "capslock".to_owned(),
            key_char: None,
            modifiers: gpui::Modifiers::default(),
        };
        assert_eq!(super::dialog_text(&keystroke), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a native Linux display; run make rust-test-fonts-live"]
    fn native_linux_default_terminal_font_is_monospace() {
        let app = gpui_platform::application();
        let text = app.text_system();
        super::load_linux_fonts(&text);
        let appearance = workspace::Appearance::default();
        let mut face = gpui::font(appearance.font_family().to_owned());
        for weight in [gpui::FontWeight::NORMAL, gpui::FontWeight::BOLD] {
            face.weight = weight;
            let id = text.resolve_font(&face);
            let size = gpui::px(f32::from(appearance.font_size()));
            let cell = f32::from(text.advance(id, size, '0').expect("zero glyph").width);
            assert!(cell > 0.0);
            for ch in ['i', 'W', 'm', ' ', '|', 'é', 'λ', 'Ж'] {
                let width = f32::from(text.advance(id, size, ch).expect("terminal glyph").width);
                assert!(
                    (width - cell).abs() < 0.01,
                    "{ch:?} has width {width}, expected {cell}"
                );
            }
        }
    }

    use super::{
        APP_NAVIGATION_WIDTH, APP_TITLEBAR_HEIGHT, AppearanceField, HerdrRowAccess, HerdrRowAction,
        HostHeaderAction, INPUT_BUFFER_FULL_DIAGNOSTIC, INPUT_BUFFERED_DIAGNOSTIC, InputRefusal,
        LayoutKey, NewSessionDraft, NewSessionKind, NewWorktreeMode, PendingUiInput, ProjectDialog,
        QueuedUiInput, SessionRowAction, SettingsDialog, SettingsPane, SshField, SshHostEditor,
        TERMINAL_NOTICE_DURATION, TerminalField, TerminalKeyIdentity, TerminalKeyboard,
        TerminalPointer, TerminalResize, TransientNotice, UI_INPUT_BYTE_CAPACITY,
        UI_INPUT_CAPACITY, WheelBatch, WorktreeAuthority, WorktreeHostAccess, WorktreeOpenContext,
        WorktreeOpenMode, WorktreeOpenTarget, WorktreePresentation, WorktreeRemoveTarget,
        WorktreeSessionPresence, WorktreeSocket, activate_settings_sidebar_pane,
        active_session_selection, adjacent_appearance_field, advance_settings_focus,
        appearance_draft_is_persistable, appearance_preview_color, application_navigation_width,
        apply_new_worktree_failure, apply_worktree_removal_failure, available_herdr_row_actions,
        can_create_worktree, can_kill_directory_workspace, can_kill_worktree,
        can_open_directory_workspace, canonical_terminal_key_with, clear_terminal_input_state,
        clears_after_input_delivery, clears_when_input_queue_is_empty, coalesce_last_resize,
        coalesce_last_wheel, focused_settings_detail, has_ambiguous_worktree_source,
        herdr_row_actions, herdr_session_menu_actions, host_header_action, host_landing_text,
        input_queue_has_capacity, kill_confirmation_description, kill_confirmation_title,
        kwt_operation_failure_owns_dialog, kwt_selection_matches_presentation, named_key,
        new_session_validation, normalize_cell_width, owns_created_worktree_navigation,
        pull_request_import_selector, queued_input_matches_presentation, retained_key_event_with,
        session_action_menu_position, session_creation_available, ssh_host_subtitle,
        ssh_prompt_input_text, terminal_cell_at_with_offset, terminal_font_changed,
        terminal_key_input, terminal_key_input_with_canonical, terminal_line_height,
        terminal_wheel_steps, tmux_row_actions, transitioned_presentation, tree_herdr_sessions,
        tree_sessions, tree_zellij_sessions, visible_kwt_branch_candidates,
        visible_kwt_pull_requests, workspace_window_title, worktree_open_mode,
    };
    use model::DiagnosticKind;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use surface::{GridSize, SurfaceFrame, SurfaceStore};
    use workspace::{
        AppearanceSettingsDraft, CursorStyle, HerdrSessionItem, HerdrSessionState,
        HostConnectionState, HostDiagnostic, HostItem, KeyEvent, KeyInput, KwtBranchItem,
        KwtPullRequestItem, KwtTmuxAttachMode, Modifiers, MouseAction, MouseButton, MouseInput,
        NamedKey, ProjectItem, SessionItem, SessionSelection, SshHostDraft, TerminalSettingsDraft,
        TerminalTheme, WorkspaceContent, WorkspaceSnapshot, WorktreeItem,
    };

    #[test]
    fn terminal_notice_expires_once_per_presentation_and_message() {
        let now = Instant::now();
        let mut notice = TransientNotice::default();

        notice.synchronize(Some(7), Some("reduced color"), true, now);
        assert_eq!(notice.visible(), Some("reduced color"));
        assert!(
            !notice.expire(now + TERMINAL_NOTICE_DURATION.saturating_sub(Duration::from_millis(1)))
        );
        assert!(notice.expire(now + TERMINAL_NOTICE_DURATION));
        assert_eq!(notice.visible(), None);

        notice.synchronize(
            Some(7),
            Some("reduced color"),
            true,
            now + TERMINAL_NOTICE_DURATION,
        );
        assert_eq!(notice.visible(), None);
        notice.synchronize(None, None, false, now + TERMINAL_NOTICE_DURATION);
        notice.synchronize(
            Some(8),
            Some("reduced color"),
            true,
            now + TERMINAL_NOTICE_DURATION,
        );
        assert_eq!(notice.visible(), Some("reduced color"));
    }

    #[test]
    fn operational_failure_notice_remains_visible_until_cleared() {
        let now = Instant::now();
        let mut notice = TransientNotice::default();

        notice.synchronize(None, Some("session launch failed"), false, now);
        assert_eq!(notice.visible(), Some("session launch failed"));
        assert!(!notice.expire(now + TERMINAL_NOTICE_DURATION * 10));
        assert_eq!(notice.visible(), Some("session launch failed"));

        notice.synchronize(None, None, false, now + TERMINAL_NOTICE_DURATION * 10);
        assert_eq!(notice.visible(), None);
    }

    #[test]
    fn settings_shell_opens_the_appearance_pane_without_a_transient_host_editor() {
        let appearance = AppearanceSettingsDraft {
            theme: TerminalTheme::Custom,
            font_family: "Cascadia Mono".to_owned(),
            font_size: "14".to_owned(),
            background: "#0c0f14".to_owned(),
            foreground: "#d8dee9".to_owned(),
        };
        let terminal = TerminalSettingsDraft {
            cursor_style: CursorStyle::Block,
            allow_shell_integration_cursor: false,
            hide_mouse_while_typing: true,
            copy_on_select: false,
            allow_remote_clipboard_write: true,
            confirm_before_quitting: true,
        };
        let dialog = SettingsDialog::new(
            &[],
            appearance.clone(),
            terminal,
            vec!["Cascadia Mono".to_owned()],
        );

        #[cfg(windows)]
        assert_eq!(
            SettingsPane::ALL,
            [
                SettingsPane::Appearance,
                SettingsPane::Sidebar,
                SettingsPane::Terminal,
                SettingsPane::T3Code,
                SettingsPane::Keyboard,
                SettingsPane::Worktrees,
                SettingsPane::Agents,
                SettingsPane::Hosts,
                SettingsPane::Integrations,
                SettingsPane::Wsl,
                SettingsPane::About,
            ]
        );
        #[cfg(not(windows))]
        assert_eq!(
            SettingsPane::ALL,
            [
                SettingsPane::Appearance,
                SettingsPane::Sidebar,
                SettingsPane::Terminal,
                SettingsPane::T3Code,
                SettingsPane::Keyboard,
                SettingsPane::Worktrees,
                SettingsPane::Agents,
                SettingsPane::Hosts,
                SettingsPane::Integrations,
                SettingsPane::About,
            ]
        );
        assert_eq!(dialog.pane, SettingsPane::Appearance);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Appearance));
        assert_eq!(dialog.appearance_editor.draft, appearance);
        assert!(dialog.selected_host_id.is_none());
        assert!(dialog.host_editor.is_none());
        assert!(dialog.pending_remove.is_none());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn settings_sidebar_and_detail_fields_share_keyboard_focus_order() {
        let appearance = AppearanceSettingsDraft {
            theme: TerminalTheme::ClearDark,
            font_family: "Cascadia Mono".to_owned(),
            font_size: "14".to_owned(),
            background: "#212734".to_owned(),
            foreground: "#e6e6e6".to_owned(),
        };
        let terminal = TerminalSettingsDraft {
            cursor_style: CursorStyle::Bar,
            allow_shell_integration_cursor: false,
            hide_mouse_while_typing: true,
            copy_on_select: false,
            allow_remote_clipboard_write: true,
            confirm_before_quitting: true,
        };
        let mut dialog =
            SettingsDialog::new(&[], appearance, terminal, vec!["Cascadia Mono".to_owned()]);

        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Sidebar));
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Terminal));
        assert!(activate_settings_sidebar_pane(&mut dialog));
        assert_eq!(dialog.pane, SettingsPane::Terminal);
        assert_eq!(focused_settings_detail(&dialog), None);

        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::T3Code));
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Keyboard));
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Worktrees));
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Agents));
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Hosts));
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Integrations));
        #[cfg(windows)]
        {
            advance_settings_focus(&mut dialog, false, 1, 2);
            assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Wsl));
        }
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::About));
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, None);
        assert_eq!(dialog.terminal_editor.field, TerminalField::CursorStyle);
        assert_eq!(
            focused_settings_detail(&dialog),
            Some(SettingsPane::Terminal)
        );

        advance_settings_focus(&mut dialog, false, 1, 2);
        advance_settings_focus(&mut dialog, false, 1, 2);
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.terminal_editor.field, TerminalField::CopyOnSelect);
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(
            dialog.terminal_editor.field,
            TerminalField::RemoteClipboardWrite
        );
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(
            dialog.terminal_editor.field,
            TerminalField::ConfirmBeforeQuitting
        );
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Appearance));

        advance_settings_focus(&mut dialog, true, 1, 2);
        assert_eq!(dialog.sidebar_focus, None);
        assert_eq!(
            dialog.terminal_editor.field,
            TerminalField::ConfirmBeforeQuitting
        );
        dialog.pane = SettingsPane::Keyboard;
        dialog.sidebar_focus = Some(SettingsPane::About);
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.keyboard_editor.focus, 0);
        assert_eq!(
            focused_settings_detail(&dialog),
            Some(SettingsPane::Keyboard)
        );
        for _ in 0..super::keyboard_settings::FIELD_COUNT {
            advance_settings_focus(&mut dialog, false, 1, 2);
        }
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Appearance));
        advance_settings_focus(&mut dialog, true, 1, 2);
        assert_eq!(
            dialog.keyboard_editor.focus,
            super::keyboard_settings::FIELD_COUNT - 1
        );
        assert_eq!(
            focused_settings_detail(&dialog),
            Some(SettingsPane::Keyboard)
        );

        // Agents and Integrations panes participate in Tab focus order.
        dialog.pane = SettingsPane::Agents;
        dialog.sidebar_focus = Some(SettingsPane::About);
        advance_settings_focus(&mut dialog, false, 1, 3);
        assert_eq!(focused_settings_detail(&dialog), Some(SettingsPane::Agents));
        assert_eq!(dialog.agents_editor.focus, 0);
        advance_settings_focus(&mut dialog, false, 1, 3);
        assert_eq!(dialog.agents_editor.focus, 1);
        advance_settings_focus(&mut dialog, false, 1, 3);
        assert_eq!(dialog.agents_editor.focus, 2);
        advance_settings_focus(&mut dialog, false, 1, 3);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Appearance));

        dialog.pane = SettingsPane::Integrations;
        dialog.sidebar_focus = Some(SettingsPane::About);
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(
            focused_settings_detail(&dialog),
            Some(SettingsPane::Integrations)
        );
        advance_settings_focus(&mut dialog, false, 1, 2);
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Appearance));

        // About pane cycles through its active controls and skips detail focus when busy (0 actions).
        dialog.pane = SettingsPane::About;
        dialog.sidebar_focus = Some(SettingsPane::About);
        advance_settings_focus(&mut dialog, false, 3, 2);
        assert_eq!(focused_settings_detail(&dialog), Some(SettingsPane::About));
        assert_eq!(dialog.about_focus, 0);
        advance_settings_focus(&mut dialog, false, 3, 2);
        assert_eq!(dialog.about_focus, 1);
        advance_settings_focus(&mut dialog, false, 3, 2);
        assert_eq!(dialog.about_focus, 2);
        advance_settings_focus(&mut dialog, false, 3, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Appearance));
        advance_settings_focus(&mut dialog, true, 3, 2);
        assert_eq!(focused_settings_detail(&dialog), Some(SettingsPane::About));
        assert_eq!(dialog.about_focus, 2);
        dialog.sidebar_focus = Some(SettingsPane::About);
        advance_settings_focus(&mut dialog, false, 0, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Appearance));
    }

    #[test]
    fn worktree_patterns_and_clear_button_participate_in_settings_focus_order() {
        let mut dialog = SettingsDialog::new(
            &[],
            AppearanceSettingsDraft {
                theme: TerminalTheme::ClearDark,
                font_family: "Cascadia Mono".into(),
                font_size: "14".into(),
                background: "#212734".into(),
                foreground: "#e6e6e6".into(),
            },
            TerminalSettingsDraft {
                cursor_style: CursorStyle::Bar,
                allow_shell_integration_cursor: false,
                hide_mouse_while_typing: true,
                copy_on_select: false,
                allow_remote_clipboard_write: true,
                confirm_before_quitting: true,
            },
            Vec::new(),
        );
        dialog.pane = SettingsPane::Worktrees;
        dialog.sidebar_focus = Some(SettingsPane::About);
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(
            focused_settings_detail(&dialog),
            Some(SettingsPane::Worktrees)
        );
        assert!(!dialog.worktrees_editor.clear_focused);
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert!(dialog.worktrees_editor.clear_focused);
        advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::Appearance));
        advance_settings_focus(&mut dialog, true, 1, 2);
        assert_eq!(
            focused_settings_detail(&dialog),
            Some(SettingsPane::Worktrees)
        );
        assert!(dialog.worktrees_editor.clear_focused);
        advance_settings_focus(&mut dialog, true, 1, 2);
        assert!(!dialog.worktrees_editor.clear_focused);
        advance_settings_focus(&mut dialog, true, 1, 2);
        assert_eq!(dialog.sidebar_focus, Some(SettingsPane::About));
    }

    #[test]
    fn appearance_fields_follow_tab_order_and_preview_only_accepts_rgb_hex() {
        assert_eq!(
            adjacent_appearance_field(AppearanceField::Theme, false, false),
            AppearanceField::FontFamily
        );
        assert_eq!(
            adjacent_appearance_field(AppearanceField::Theme, true, false),
            AppearanceField::FontSize
        );
        assert_eq!(
            adjacent_appearance_field(AppearanceField::Theme, true, true),
            AppearanceField::Foreground
        );
        assert_eq!(appearance_preview_color("#102030", 0), 0x10_20_30);
        assert_eq!(appearance_preview_color("102030", 0x12_34_56), 0x12_34_56);
    }

    #[test]
    fn appearance_auto_persistence_waits_for_complete_custom_colors() {
        let mut draft = AppearanceSettingsDraft {
            theme: TerminalTheme::ClearDark,
            font_family: "Cascadia Mono".to_owned(),
            font_size: "14".to_owned(),
            background: "#12".to_owned(),
            foreground: "#d8dee9".to_owned(),
        };

        assert!(appearance_draft_is_persistable(&draft));
        draft.theme = TerminalTheme::Custom;
        assert!(!appearance_draft_is_persistable(&draft));
        draft.background = "#102030".to_owned();
        assert!(appearance_draft_is_persistable(&draft));
        draft.font_size = "0".to_owned();
        assert!(!appearance_draft_is_persistable(&draft));
    }

    #[test]
    fn monospace_advance_probe_short_circuits_proportional_fonts() {
        let mut mono_probes = 0;
        assert!(super::is_monospace_advance_set(|_| {
            mono_probes += 1;
            Some(8.4)
        }));
        assert_eq!(mono_probes, 5);

        let mut proportional_probes = 0;
        assert!(!super::is_monospace_advance_set(|character| {
            proportional_probes += 1;
            Some(if character == 'i' { 4.0 } else { 12.0 })
        }));
        assert_eq!(
            proportional_probes, 2,
            "proportional fonts should reject on 'i' vs 'W' without probing remaining glyphs"
        );

        let mut missing_probes = 0;
        assert!(!super::is_monospace_advance_set(|_| {
            missing_probes += 1;
            None
        }));
        assert_eq!(missing_probes, 1);
    }

    #[test]
    fn merge_configured_font_family_preserves_custom_entry_and_deduplicates() {
        let discovered = vec!["JetBrains Mono".to_owned(), "Cascadia Mono".to_owned()];
        assert_eq!(
            super::merge_configured_font_family(&discovered, "Berkeley Mono"),
            vec![
                "Berkeley Mono".to_owned(),
                "Cascadia Mono".to_owned(),
                "JetBrains Mono".to_owned(),
            ]
        );
        assert_eq!(
            super::merge_configured_font_family(&discovered, "cascadia mono"),
            vec!["Cascadia Mono".to_owned(), "JetBrains Mono".to_owned()]
        );
        assert_eq!(
            super::merge_configured_font_family(&discovered, "   "),
            vec!["Cascadia Mono".to_owned(), "JetBrains Mono".to_owned()]
        );
    }

    #[test]
    fn new_host_editor_and_endpoint_subtitle_preserve_optional_authority() {
        let mut editor = SshHostEditor::new(None);
        editor.draft.name = "Build host".to_owned();
        editor.draft.hostname = "build.example".to_owned();
        editor.draft.user = "user-a".to_owned();
        editor.draft.port = "2222".to_owned();

        assert_eq!(editor.original_id, None);
        assert_eq!(
            ssh_host_subtitle(&editor.draft),
            "user-a@build.example:2222"
        );
        assert_eq!(
            ssh_host_subtitle(&SshHostDraft {
                hostname: "studio.local".to_owned(),
                ..SshHostDraft::default()
            }),
            "studio.local"
        );
    }

    #[test]
    fn ssh_host_fields_follow_tab_order_in_both_directions() {
        let fields = [
            SshField::Name,
            SshField::Hostname,
            SshField::User,
            SshField::Port,
            SshField::TmuxBinary,
            SshField::SocketDirectory,
            SshField::ForwardAgent,
            SshField::Compression,
        ];

        for (index, field) in fields.iter().copied().enumerate() {
            assert_eq!(field.adjacent(false), fields[(index + 1) % fields.len()]);
            assert_eq!(
                field.adjacent(true),
                fields[(index + fields.len() - 1) % fields.len()]
            );
        }

        assert_eq!(super::cycle_ssh_forward_agent(None, false), Some(true));
        assert_eq!(
            super::cycle_ssh_forward_agent(Some(true), false),
            Some(false)
        );
        assert_eq!(super::cycle_ssh_forward_agent(Some(false), false), None);
        assert_eq!(super::cycle_ssh_forward_agent(None, true), Some(false));
        assert_eq!(
            super::cycle_ssh_forward_agent(Some(false), true),
            Some(true)
        );
        assert_eq!(super::cycle_ssh_forward_agent(Some(true), true), None);
    }

    #[test]
    fn ambiguous_existing_branch_requires_an_explicit_source() {
        let mut dialog = ProjectDialog::NewWorktree {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            repository: "github.com/acme/widget".to_owned(),
            project_name: "widget".to_owned(),
            project_path: "/code/widget".to_owned(),
            registration_fingerprint: "registration".to_owned(),
            branch: "topic".to_owned(),
            mode: NewWorktreeMode::Branch,
            selected_source: None,
            selected_pull_request: None,
            branches: vec![
                KwtBranchItem::new("topic", "topic", false),
                KwtBranchItem::new("topic", "origin/topic", true),
            ],
            pull_requests: Vec::new(),
            operation_id: Some(1),
            loading: false,
            loaded: true,
            submitting: false,
            error: None,
        };

        assert!(has_ambiguous_worktree_source(&dialog));
        if let ProjectDialog::NewWorktree {
            selected_source, ..
        } = &mut dialog
        {
            *selected_source = Some("origin/topic".to_owned());
        }
        assert!(!has_ambiguous_worktree_source(&dialog));
    }

    #[test]
    fn worktree_creation_requires_successful_branch_inventory() {
        assert!(!can_create_worktree("feature/new", false, false, false));
        assert!(!can_create_worktree("feature/new", true, true, false));
        assert!(can_create_worktree("feature/new", true, false, false));
    }

    #[test]
    fn generationless_worktrees_attach_only_to_a_live_discovered_tmux_session() {
        assert_eq!(
            worktree_open_mode(WorktreeOpenContext {
                attach_mode: KwtTmuxAttachMode::Direct,
                authority: WorktreeAuthority::Generationless,
                socket: WorktreeSocket::Default,
                session: WorktreeSessionPresence::Discovered,
                presentation: WorktreePresentation::Inactive,
                host: WorktreeHostAccess::Ready {
                    kwt_available: true,
                },
            }),
            WorktreeOpenMode::DirectTmux
        );
        assert_eq!(
            worktree_open_mode(WorktreeOpenContext {
                attach_mode: KwtTmuxAttachMode::Direct,
                authority: WorktreeAuthority::Generationless,
                socket: WorktreeSocket::Default,
                session: WorktreeSessionPresence::Absent,
                presentation: WorktreePresentation::Inactive,
                host: WorktreeHostAccess::Ready {
                    kwt_available: true,
                },
            }),
            WorktreeOpenMode::Disabled
        );
        assert_eq!(
            worktree_open_mode(WorktreeOpenContext {
                attach_mode: KwtTmuxAttachMode::Direct,
                authority: WorktreeAuthority::Generation,
                socket: WorktreeSocket::Default,
                session: WorktreeSessionPresence::Absent,
                presentation: WorktreePresentation::Inactive,
                host: WorktreeHostAccess::Ready {
                    kwt_available: true,
                },
            }),
            WorktreeOpenMode::RepairOrOpen
        );
    }

    #[test]
    fn direct_worktrees_attach_without_kwt_when_the_endpoint_is_known() {
        assert_eq!(
            worktree_open_mode(WorktreeOpenContext {
                attach_mode: KwtTmuxAttachMode::Direct,
                authority: WorktreeAuthority::Generation,
                socket: WorktreeSocket::Custom,
                session: WorktreeSessionPresence::Absent,
                presentation: WorktreePresentation::Inactive,
                host: WorktreeHostAccess::Ready {
                    kwt_available: false,
                },
            }),
            WorktreeOpenMode::DirectTmux
        );
        assert_eq!(
            worktree_open_mode(WorktreeOpenContext {
                attach_mode: KwtTmuxAttachMode::Direct,
                authority: WorktreeAuthority::Generation,
                socket: WorktreeSocket::Default,
                session: WorktreeSessionPresence::Discovered,
                presentation: WorktreePresentation::Inactive,
                host: WorktreeHostAccess::Ready {
                    kwt_available: false,
                },
            }),
            WorktreeOpenMode::DirectTmux
        );
    }

    #[test]
    fn directory_workspace_capabilities_follow_attachment_contract() {
        assert!(can_open_directory_workspace(
            false,
            KwtTmuxAttachMode::Direct,
            WorktreeSocket::Default,
            true,
            false,
        ));
        assert!(can_open_directory_workspace(
            false,
            KwtTmuxAttachMode::Direct,
            WorktreeSocket::Default,
            false,
            true,
        ));
        assert!(!can_open_directory_workspace(
            false,
            KwtTmuxAttachMode::Direct,
            WorktreeSocket::Default,
            false,
            false,
        ));
        assert!(!can_open_directory_workspace(
            false,
            KwtTmuxAttachMode::Direct,
            WorktreeSocket::Custom,
            true,
            false,
        ));
        assert!(can_open_directory_workspace(
            false,
            KwtTmuxAttachMode::Direct,
            WorktreeSocket::Custom,
            false,
            true,
        ));
        assert!(can_open_directory_workspace(
            true,
            KwtTmuxAttachMode::Direct,
            WorktreeSocket::Custom,
            false,
            false,
        ));
        assert!(!can_open_directory_workspace(
            true,
            KwtTmuxAttachMode::Protected,
            WorktreeSocket::Default,
            true,
            true,
        ));
        assert!(can_kill_directory_workspace(
            true,
            KwtTmuxAttachMode::Direct,
            WorktreeSocket::Default,
            true,
        ));
        assert!(can_kill_directory_workspace(
            true,
            KwtTmuxAttachMode::Protected,
            WorktreeSocket::Custom,
            true,
        ));
        assert!(!can_kill_directory_workspace(
            true,
            KwtTmuxAttachMode::Protected,
            WorktreeSocket::Default,
            true,
        ));
    }

    #[test]
    fn retained_worktrees_reactivate_without_current_host_or_kwt_authority() {
        for (authority, socket, attach_mode) in [
            (
                WorktreeAuthority::Generation,
                WorktreeSocket::Default,
                KwtTmuxAttachMode::Direct,
            ),
            (
                WorktreeAuthority::Generation,
                WorktreeSocket::Custom,
                KwtTmuxAttachMode::Protected,
            ),
            (
                WorktreeAuthority::Generationless,
                WorktreeSocket::Default,
                KwtTmuxAttachMode::Direct,
            ),
        ] {
            assert_eq!(
                worktree_open_mode(WorktreeOpenContext {
                    attach_mode,
                    authority,
                    socket,
                    session: WorktreeSessionPresence::Absent,
                    presentation: WorktreePresentation::ActiveOrRetained,
                    host: WorktreeHostAccess::Unavailable,
                }),
                WorktreeOpenMode::DirectTmux
            );
        }
    }

    #[test]
    fn exact_branch_sources_are_ranked_ahead_of_the_fuzzy_limit() {
        let mut branches = (0..9)
            .map(|index| {
                workspace::KwtBranchItem::new(
                    format!("topic-{index}"),
                    format!("origin/topic-{index}"),
                    true,
                )
            })
            .collect::<Vec<_>>();
        branches.extend([
            workspace::KwtBranchItem::new("topic", "topic", false),
            workspace::KwtBranchItem::new("topic", "origin/topic", true),
        ]);

        let visible = visible_kwt_branch_candidates(&branches, "topic");
        let sources = visible
            .iter()
            .map(|candidate| candidate.source())
            .collect::<Vec<_>>();

        assert_eq!(&sources[..2], &["topic", "origin/topic"]);
        assert_eq!(sources.len(), 7);
    }

    #[test]
    fn every_ambiguous_exact_branch_source_remains_selectable() {
        let branches = (0..10)
            .map(|index| {
                workspace::KwtBranchItem::new("topic", format!("remote-{index}/topic"), true)
            })
            .collect::<Vec<_>>();

        let visible = visible_kwt_branch_candidates(&branches, "topic");

        assert_eq!(visible.len(), branches.len());
    }

    #[test]
    fn protected_generation_backed_worktrees_use_kwt_attach() {
        assert_eq!(
            worktree_open_mode(WorktreeOpenContext {
                attach_mode: KwtTmuxAttachMode::Protected,
                authority: WorktreeAuthority::Generation,
                socket: WorktreeSocket::Custom,
                session: WorktreeSessionPresence::Absent,
                presentation: WorktreePresentation::Inactive,
                host: WorktreeHostAccess::Ready {
                    kwt_available: true,
                },
            }),
            WorktreeOpenMode::RepairOrOpen
        );
        assert_eq!(
            worktree_open_mode(WorktreeOpenContext {
                attach_mode: KwtTmuxAttachMode::Protected,
                authority: WorktreeAuthority::Generation,
                socket: WorktreeSocket::Custom,
                session: WorktreeSessionPresence::Absent,
                presentation: WorktreePresentation::Inactive,
                host: WorktreeHostAccess::Ready {
                    kwt_available: false,
                },
            }),
            WorktreeOpenMode::Disabled
        );
    }

    #[test]
    fn protected_worktrees_offer_fresh_named_socket_kill_capture() {
        for (connection, socket, generation, allowed) in [
            (
                HostConnectionState::Ready,
                Some("protected"),
                Some("g1"),
                true,
            ),
            (
                HostConnectionState::Unavailable,
                Some("protected"),
                Some("g1"),
                false,
            ),
            (HostConnectionState::Ready, Some("protected"), None, false),
            (HostConnectionState::Ready, None, None, false),
        ] {
            let host = HostItem::wsl("Ubuntu", None, connection, Vec::new(), None);
            let worktree = WorktreeItem::new(
                "/repos/project/topic",
                "topic",
                false,
                generation.map(str::to_owned),
                "project-topic",
                (socket.map(str::to_owned), KwtTmuxAttachMode::Protected),
                false,
            );
            assert_eq!(can_kill_worktree(&host, &worktree, false), allowed);
        }
    }

    #[test]
    fn remote_protected_worktrees_offer_kill_only_for_presented_clients() {
        let row = WorktreeItem::new(
            "/work/project/pr-17",
            "pr-17",
            false,
            Some("checkout-17".to_owned()),
            "project-pr-17",
            (Some("kwt-pr-17".to_owned()), KwtTmuxAttachMode::Protected),
            false,
        );
        for (connection, presented, actions) in [
            (
                HostConnectionState::Ready,
                true,
                vec![SessionRowAction::KillSession],
            ),
            (HostConnectionState::Ready, false, vec![]),
            (HostConnectionState::Unavailable, true, vec![]),
        ] {
            let host = HostItem::ssh(
                "ssh:studio",
                "Studio",
                "studio.example",
                connection,
                Vec::new(),
                None,
            );
            assert_eq!(
                tmux_row_actions(false, can_kill_worktree(&host, &row, presented)),
                actions
            );
        }
    }

    #[test]
    fn idle_remote_directories_require_ready_host_and_kwt() {
        for (connection, kwt, socket, can_open) in [
            (HostConnectionState::Ready, true, Some("kwt"), true),
            (HostConnectionState::Ready, true, None, true),
            (HostConnectionState::Ready, false, Some("kwt"), false),
            (HostConnectionState::Unavailable, true, Some("kwt"), false),
        ] {
            let mut host = HostItem::ssh(
                "ssh:studio",
                "Studio",
                "studio.example",
                connection,
                Vec::new(),
                None,
            );
            if kwt {
                host = host.with_kwt_inventory(Vec::new(), Vec::new());
            }
            let directory = workspace::DirectoryWorkspaceItem::new(
                "assets",
                "/assets",
                "assets-session",
                (socket.map(str::to_owned), KwtTmuxAttachMode::Direct),
                false,
            );
            assert_eq!(
                super::directory_row_can_open(&host, &directory, false),
                can_open
            );
        }
    }

    #[test]
    fn idle_remote_worktree_rows_open_through_kwt() {
        for (socket, mode, generation, expected) in [
            (
                Some("kwt"),
                KwtTmuxAttachMode::Direct,
                Some("generation"),
                WorktreeOpenMode::RepairOrOpen,
            ),
            (
                None,
                KwtTmuxAttachMode::Direct,
                Some("generation"),
                WorktreeOpenMode::RepairOrOpen,
            ),
            (
                Some("other"),
                KwtTmuxAttachMode::Direct,
                Some("generation"),
                WorktreeOpenMode::Disabled,
            ),
            (
                Some("kwt-pr-0123456789abcdef"),
                KwtTmuxAttachMode::Protected,
                Some("generation"),
                WorktreeOpenMode::RepairOrOpen,
            ),
            (
                None,
                KwtTmuxAttachMode::Protected,
                Some("generation"),
                WorktreeOpenMode::Disabled,
            ),
            (
                Some("kwt-pr-0123456789abcdef"),
                KwtTmuxAttachMode::Protected,
                None,
                WorktreeOpenMode::Disabled,
            ),
            (
                Some("kwt"),
                KwtTmuxAttachMode::Direct,
                None,
                WorktreeOpenMode::Disabled,
            ),
        ] {
            let host = HostItem::ssh(
                "ssh:studio",
                "Studio",
                "studio.example",
                HostConnectionState::Ready,
                Vec::new(),
                None,
            )
            .with_kwt_inventory(Vec::new(), Vec::new());
            let worktree = WorktreeItem::new(
                "/repos/project/topic",
                "topic",
                false,
                generation.map(str::to_owned),
                "project-topic",
                (socket.map(str::to_owned), mode),
                false,
            );
            assert_eq!(
                super::worktree_row_open_mode(&host, &worktree, false),
                expected
            );
        }
    }

    #[test]
    fn remote_generationless_worktrees_offer_kill_for_live_supported_servers() {
        for (connection, mode, socket, live, actions) in [
            (
                HostConnectionState::Ready,
                KwtTmuxAttachMode::Direct,
                Some("kwt"),
                true,
                vec![SessionRowAction::KillSession],
            ),
            (
                HostConnectionState::Ready,
                KwtTmuxAttachMode::Direct,
                None,
                true,
                vec![SessionRowAction::KillSession],
            ),
            (
                HostConnectionState::Unavailable,
                KwtTmuxAttachMode::Direct,
                Some("kwt"),
                true,
                vec![],
            ),
            (
                HostConnectionState::Ready,
                KwtTmuxAttachMode::Direct,
                Some("kwt"),
                false,
                vec![],
            ),
        ] {
            let host = HostItem::ssh(
                "ssh:studio",
                "Studio",
                "studio.example",
                connection,
                Vec::new(),
                None,
            );
            let worktree = WorktreeItem::new(
                "/repos/project/topic",
                "topic",
                false,
                None,
                "project-topic",
                (socket.map(str::to_owned), mode),
                live,
            );
            assert_eq!(
                tmux_row_actions(false, can_kill_worktree(&host, &worktree, false)),
                actions
            );
        }
    }

    #[test]
    fn pull_requests_filter_by_provider_owned_fields() {
        let pull_requests = vec![
            KwtPullRequestItem::new(
                "github:github.com/acme/widget#17",
                17,
                "https://github.com/acme/widget/pull/17",
                "Improve rendering",
                "octocat",
                "feature/rendering",
                false,
                false,
            ),
            KwtPullRequestItem::new(
                "github:github.com/acme/widget#42",
                42,
                "https://github.com/acme/widget/pull/42",
                "Fix startup",
                "hubot",
                "fix/startup",
                true,
                true,
            ),
        ];
        for query in ["17", "rendering", "octocat", "feature/rendering", "pull/17"] {
            assert_eq!(
                visible_kwt_pull_requests(&pull_requests, query),
                [&pull_requests[0]]
            );
        }
        assert_eq!(
            visible_kwt_pull_requests(&pull_requests, "42"),
            [&pull_requests[1]]
        );
        assert_eq!(
            pull_request_import_selector(&pull_requests, "Improve rendering", None),
            None,
            "filter text is not an import selector"
        );
        assert_eq!(
            pull_request_import_selector(
                &pull_requests,
                "github:github.com/acme/widget#17",
                Some("github:github.com/acme/widget#17"),
            ),
            Some("github:github.com/acme/widget#17".to_owned())
        );
        assert_eq!(
            pull_request_import_selector(&pull_requests, "#42", None),
            Some("42".to_owned())
        );
        assert_eq!(
            pull_request_import_selector(
                &pull_requests,
                " https://github.com/acme/widget/pull/17 ",
                None,
            ),
            Some("https://github.com/acme/widget/pull/17".to_owned())
        );
    }

    #[test]
    fn worktree_failures_require_the_dialogs_exact_operation_and_target() {
        let create = ProjectDialog::NewWorktree {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            repository: "github.com/acme/widget".to_owned(),
            project_name: "widget".to_owned(),
            project_path: "/code/widget".to_owned(),
            registration_fingerprint: "registration".to_owned(),
            branch: "topic".to_owned(),
            mode: NewWorktreeMode::Branch,
            selected_source: None,
            selected_pull_request: None,
            branches: Vec::new(),
            pull_requests: Vec::new(),
            operation_id: Some(7),
            loading: false,
            loaded: true,
            submitting: true,
            error: None,
        };
        assert!(kwt_operation_failure_owns_dialog(
            Some(&create),
            7,
            "/code/widget",
            None,
        ));
        assert!(kwt_operation_failure_owns_dialog(
            Some(&create),
            7,
            "/code/widget",
            Some("/work/widget/imported-pr"),
        ));
        assert!(!kwt_operation_failure_owns_dialog(
            Some(&create),
            6,
            "/code/widget",
            None,
        ));

        let remove = ProjectDialog::RemoveWorktree {
            target: WorktreeRemoveTarget {
                open: WorktreeOpenTarget {
                    host_id: "wsl".to_owned(),
                    endpoint: "Ubuntu".to_owned(),
                    repository: "github.com/acme/widget".to_owned(),
                    project_path: "/code/widget".to_owned(),
                    registration_fingerprint: "registration".to_owned(),
                    worktree_path: "/work/widget/topic".to_owned(),
                    generation: Some("11111111111111111111111111111111".to_owned()),
                    session_name: "widget-topic".to_owned(),
                    tmux_socket_name: None,
                    tmux_attach_mode: KwtTmuxAttachMode::Direct,
                },
                project_name: "widget".to_owned(),
                branch: "topic".to_owned(),
                session_was_running: false,
                force_required: false,
                authority: Some(9),
                operation_id: Some(9),
            },
            submitting: true,
            error: None,
        };
        assert!(kwt_operation_failure_owns_dialog(
            Some(&remove),
            9,
            "/code/widget",
            Some("/work/widget/topic"),
        ));
        assert!(!kwt_operation_failure_owns_dialog(
            Some(&remove),
            9,
            "/code/widget",
            Some("/work/widget/other"),
        ));

        let mut failed = remove;
        assert!(apply_worktree_removal_failure(
            &mut failed,
            9,
            "/code/widget",
            Some("/work/widget/topic"),
            "remove failed".to_owned(),
        ));
        let ProjectDialog::RemoveWorktree {
            target,
            submitting,
            error,
        } = failed
        else {
            panic!("removal dialog remains active");
        };
        assert!(!submitting);
        assert_eq!(target.authority, None);
        assert_eq!(target.operation_id, None);
        assert_eq!(error.as_deref(), Some("remove failed"));
    }

    #[test]
    fn failed_worktree_creation_keeps_loaded_branches_retryable() {
        let mut dialog = ProjectDialog::NewWorktree {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            repository: "github.com/acme/widget".to_owned(),
            project_name: "widget".to_owned(),
            project_path: "/code/widget".to_owned(),
            registration_fingerprint: "registration".to_owned(),
            branch: "testing".to_owned(),
            mode: NewWorktreeMode::Branch,
            selected_source: None,
            selected_pull_request: None,
            branches: Vec::new(),
            pull_requests: Vec::new(),
            operation_id: Some(7),
            loading: false,
            loaded: true,
            submitting: true,
            error: None,
        };

        assert!(apply_new_worktree_failure(
            &mut dialog,
            7,
            "/code/widget",
            "branch already exists".to_owned(),
        ));

        let ProjectDialog::NewWorktree {
            loaded,
            submitting,
            error,
            ..
        } = dialog
        else {
            panic!("new-worktree dialog remains active");
        };
        assert!(loaded, "successful branch inventory remains reusable");
        assert!(!submitting);
        assert_eq!(error.as_deref(), Some("branch already exists"));
        assert!(can_create_worktree("testing2", loaded, false, submitting));
    }

    #[test]
    fn delayed_worktree_creation_does_not_override_newer_navigation_or_dialogs() {
        assert!(owns_created_worktree_navigation(
            Some(7),
            7,
            true,
            Some("/code/widget"),
            "/code/widget",
        ));
        assert!(!owns_created_worktree_navigation(
            Some(7),
            7,
            false,
            None,
            "/code/widget",
        ));
        assert!(!owns_created_worktree_navigation(
            Some(7),
            7,
            true,
            Some("/code/other"),
            "/code/widget",
        ));
        assert!(!owns_created_worktree_navigation(
            Some(8),
            7,
            true,
            None,
            "/code/widget",
        ));
    }

    #[test]
    fn new_session_dialog_matches_the_shipped_name_and_duplicate_rules() {
        let snapshot = WorkspaceSnapshot::shell(
            workspace::Appearance::default(),
            vec![HostItem::wsl(
                "Ubuntu",
                None,
                HostConnectionState::Ready,
                vec![SessionItem::new("existing", 0)],
                None,
            )],
        );
        let mut draft = NewSessionDraft {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            kind: NewSessionKind::Tmux,
            name: String::new(),
        };

        assert_eq!(new_session_validation(&snapshot, &draft), None);
        draft.name = "has.period".to_owned();
        assert_eq!(
            new_session_validation(&snapshot, &draft).as_deref(),
            Some("Use 1–100 characters without #, periods, colons, or line breaks.")
        );
        draft.name = "#(touch /tmp/ghosthub-owned)".to_owned();
        assert_eq!(
            new_session_validation(&snapshot, &draft).as_deref(),
            Some("Use 1–100 characters without #, periods, colons, or line breaks.")
        );
        draft.name = "existing".to_owned();
        assert_eq!(
            new_session_validation(&snapshot, &draft).as_deref(),
            Some("A tmux session with this name already exists on this host.")
        );
        draft.name = "  release work  ".to_owned();
        assert_eq!(new_session_validation(&snapshot, &draft), None);

        let refreshing = WorkspaceSnapshot::shell(
            workspace::Appearance::default(),
            vec![HostItem::wsl(
                "Ubuntu",
                None,
                HostConnectionState::Connecting,
                vec![SessionItem::new("existing", 0)],
                None,
            )],
        );
        assert_eq!(new_session_validation(&refreshing, &draft), None);
        draft.endpoint = "Debian".to_owned();
        assert!(new_session_validation(&refreshing, &draft).is_some());

        let connecting_ssh = WorkspaceSnapshot::shell(
            workspace::Appearance::default(),
            vec![HostItem::ssh(
                "ssh:studio",
                "Studio",
                "studio.example",
                HostConnectionState::Connecting,
                vec![SessionItem::new("existing", 0)],
                None,
            )],
        );
        draft.host_id = "ssh:studio".to_owned();
        draft.endpoint = "studio.example".to_owned();
        assert_eq!(
            new_session_validation(&connecting_ssh, &draft).as_deref(),
            Some("Wait for the SSH host connection before creating a session.")
        );
    }

    #[test]
    fn remote_tmux_rows_offer_open_and_confirmed_kill() {
        let host = HostItem::ssh(
            "ssh:user-a@studio.example:",
            "Studio",
            "user-a@studio.example",
            HostConnectionState::Ready,
            vec![SessionItem::new("build", 0)],
            None,
        );

        let rows = tree_sessions(&host, None, &[], true);

        assert_eq!(rows.len(), 1);
        assert!(rows[0].state.can_open());
        assert!(rows[0].state.can_kill());
    }

    #[test]
    fn connecting_hosts_apply_transport_specific_cached_action_policy() {
        let wsl = HostItem::wsl(
            "Ubuntu",
            None,
            HostConnectionState::Connecting,
            vec![SessionItem::new("local", 0)],
            None,
        );
        let ssh = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Connecting,
            vec![SessionItem::new("remote", 0)],
            None,
        );

        let wsl_rows = tree_sessions(&wsl, None, &[], true);
        let ssh_rows = tree_sessions(&ssh, None, &[], true);

        assert!(wsl_rows[0].state.can_open());
        assert!(wsl_rows[0].state.can_kill());
        assert!(session_creation_available(&wsl, NewSessionKind::Tmux));
        assert!(!ssh_rows[0].state.can_open());
        assert!(!ssh_rows[0].state.can_kill());
        assert!(!session_creation_available(&ssh, NewSessionKind::Tmux));
    }

    #[test]
    fn remote_tmux_failure_keeps_optional_multiplexer_groups_usable() {
        let host = HostItem::ssh(
            "ssh:user-a@studio.example:",
            "Studio",
            "user-a@studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_tmux_diagnostic(workspace::HostDiagnostic::new(
            model::DiagnosticKind::ExecutableNotFound,
            "tmux is unavailable",
        ))
        .with_herdr_sessions(vec![workspace::HerdrSessionItem::new(
            "agents",
            false,
            workspace::HerdrSessionState::Running,
        )])
        .with_zellij_sessions(vec![SessionItem::new("review", 0)]);

        let herdr = tree_herdr_sessions(&host, None, &[]);
        let zellij = tree_zellij_sessions(&host, None, &[]);

        assert_eq!(host.connection(), HostConnectionState::Ready);
        assert!(host.tmux_diagnostic().is_some());
        assert!(herdr[0].access.can_open());
        assert!(zellij[0].state.can_open());
        assert!(!session_creation_available(&host, NewSessionKind::Tmux));
        assert_eq!(
            host_landing_text(&host),
            "Choose a session to open its terminal."
        );
    }

    #[test]
    fn a_refused_input_stays_visible_until_later_input_is_delivered() {
        assert!(clears_when_input_queue_is_empty(Some(
            INPUT_BUFFERED_DIAGNOSTIC
        )));
        assert!(!clears_when_input_queue_is_empty(Some(
            INPUT_BUFFER_FULL_DIAGNOSTIC
        )));

        let mut refusal = InputRefusal::default();
        let older_input = refusal.acceptance_marker();
        refusal.refuse();
        assert!(!refusal.delivered(older_input));
        assert!(refusal.is_pending());

        let later_input = refusal.acceptance_marker();
        assert!(refusal.delivered(later_input));
        assert!(!refusal.is_pending());
        assert!(!clears_after_input_delivery(
            Some("terminal exited"),
            true,
            false
        ));
        assert!(clears_after_input_delivery(
            Some(INPUT_BUFFER_FULL_DIAGNOSTIC),
            true,
            false
        ));
    }

    #[test]
    fn gpui_keypad_names_preserve_keypad_identity() {
        assert_eq!(named_key("numpad7"), Some(NamedKey::KeypadDigit(7)));
        assert_eq!(named_key("kpenter"), Some(NamedKey::KeypadEnter));
        assert_eq!(named_key("numpadadd"), Some(NamedKey::KeypadAdd));
    }

    #[test]
    fn terminal_and_attaching_states_expose_the_active_selection() {
        let size = GridSize::new(80, 24).expect("valid grid");
        let terminal = WorkspaceContent::Terminal {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "work".to_owned(),
            kind: workspace::SessionKind::Tmux,
            presentation_id: 1,
            surface: Arc::new(SurfaceStore::new(SurfaceFrame::blank(1, size))),
        };
        let attaching = WorkspaceContent::Attaching {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "other".to_owned(),
            kind: workspace::SessionKind::Tmux,
        };
        let herdr = WorkspaceContent::Attaching {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "agent".to_owned(),
            kind: workspace::SessionKind::Herdr,
        };

        assert_eq!(
            active_session_selection(&terminal),
            Some(SessionSelection::new("wsl", "Ubuntu", "work"))
        );
        assert_eq!(
            active_session_selection(&attaching),
            Some(SessionSelection::new("wsl", "Ubuntu", "other"))
        );
        assert_eq!(
            active_session_selection(&herdr),
            Some(SessionSelection::herdr("wsl", "Ubuntu", "agent"))
        );
        assert_eq!(active_session_selection(&WorkspaceContent::Shell), None);
    }

    #[test]
    fn default_kwt_selection_matches_its_normalized_tmux_presentation() {
        let worktree = SessionSelection::kwt_workspace(
            "wsl",
            "Ubuntu",
            "project-topic",
            KwtTmuxAttachMode::Direct,
            None,
            "/work/project/topic",
            Some("generation".to_owned()),
        );
        let presentation = SessionSelection::new("wsl", "Ubuntu", "project-topic");

        assert!(kwt_selection_matches_presentation(&worktree, &presentation));
        assert!(!kwt_selection_matches_presentation(
            &worktree,
            &SessionSelection::new("wsl", "Ubuntu", "other")
        ));
    }

    #[test]
    fn active_terminal_context_moves_into_the_native_window_title() {
        let size = GridSize::new(80, 24).expect("valid grid");
        let terminal = WorkspaceContent::Terminal {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "demo".to_owned(),
            kind: workspace::SessionKind::Tmux,
            presentation_id: 1,
            surface: Arc::new(SurfaceStore::new(SurfaceFrame::blank(1, size))),
        };
        let attaching = WorkspaceContent::Attaching {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "demo".to_owned(),
            kind: workspace::SessionKind::Tmux,
        };

        assert_eq!(
            workspace_window_title(&terminal),
            "demo — Ubuntu — Ghosthub"
        );
        assert_eq!(
            workspace_window_title(&attaching),
            "demo — Ubuntu — Ghosthub"
        );
        assert_eq!(workspace_window_title(&WorkspaceContent::Shell), "Ghosthub");
    }

    #[test]
    fn cached_and_active_sessions_stay_in_the_tree_while_the_host_refreshes_or_fails() {
        let size = GridSize::new(80, 24).expect("valid grid");
        let terminal = WorkspaceContent::Terminal {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "demo".to_owned(),
            kind: workspace::SessionKind::Tmux,
            presentation_id: 1,
            surface: Arc::new(SurfaceStore::new(SurfaceFrame::blank(1, size))),
        };
        for state in [
            HostConnectionState::Connecting,
            HostConnectionState::Unavailable,
        ] {
            let host = HostItem::wsl(
                "Ubuntu",
                None,
                state,
                vec![SessionItem::new("other", 0)],
                None,
            );

            let active = active_session_selection(&terminal);
            let rows = tree_sessions(&host, active.as_ref(), &[], true);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].selection.session(), "other");
            assert!(!rows[0].state.is_active());
            assert_eq!(
                rows[0].state.can_open(),
                state == HostConnectionState::Connecting
            );
            assert_eq!(
                rows[0].state.can_kill(),
                state == HostConnectionState::Connecting
            );
            assert_eq!(rows[1].selection.session(), "demo");
            assert!(rows[1].state.is_active());
            assert!(rows[1].state.can_open());
        }
    }

    #[test]
    fn project_owned_tmux_sessions_are_not_duplicated_in_the_unbound_group() {
        let host = HostItem::wsl(
            "Ubuntu",
            None,
            HostConnectionState::Ready,
            vec![
                SessionItem::new("project-main", 0),
                SessionItem::new("scratch", 0),
                SessionItem::new("custom-socket", 0),
            ],
            None,
        )
        .with_kwt_inventory(
            vec![ProjectItem::new(
                "project-id",
                "project",
                "/repos/project",
                "project-fingerprint",
                vec![
                    WorktreeItem::new(
                        "/repos/project",
                        "main",
                        true,
                        None,
                        "project-main",
                        (None, KwtTmuxAttachMode::Direct),
                        true,
                    ),
                    WorktreeItem::new(
                        "/repos/project-topic",
                        "topic",
                        false,
                        None,
                        "custom-socket",
                        (Some("project-socket".to_owned()), KwtTmuxAttachMode::Direct),
                        false,
                    ),
                ],
            )],
            Vec::new(),
        );

        let rows = tree_sessions(&host, None, &[], true);

        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|row| row.selection.session() == "scratch"));
        assert!(
            rows.iter()
                .any(|row| row.selection.session() == "custom-socket"),
            "a custom-socket worktree cannot claim a default-socket tmux row"
        );
    }

    #[test]
    fn active_protected_worktree_is_shown_only_under_its_project() {
        let host = HostItem::wsl(
            "Ubuntu",
            None,
            HostConnectionState::Ready,
            vec![
                SessionItem::new("scratch", 0),
                SessionItem::new("project-pr-17", 0),
            ],
            None,
        )
        .with_kwt_inventory(
            vec![ProjectItem::new(
                "project-id",
                "project",
                "/repos/project",
                "project-fingerprint",
                vec![WorktreeItem::new(
                    "/repos/project-pr",
                    "pr-17",
                    false,
                    Some("0123456789abcdef0123456789abcdef".to_owned()),
                    "project-pr-17",
                    (
                        Some("kwt-pr-0123456789abcdef".to_owned()),
                        KwtTmuxAttachMode::Protected,
                    ),
                    false,
                )],
            )],
            Vec::new(),
        );
        let active = SessionSelection::kwt_workspace(
            "wsl",
            "Ubuntu",
            "project-pr-17",
            KwtTmuxAttachMode::Protected,
            Some("kwt-pr-0123456789abcdef".to_owned()),
            "/repos/project-pr",
            Some("0123456789abcdef0123456789abcdef".to_owned()),
        );
        let rows = tree_sessions(&host, Some(&active), &[], true);

        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|row| row.selection.session() == "scratch"));
        let same_named_default = rows
            .iter()
            .find(|row| row.selection.session() == "project-pr-17")
            .expect("separate default-socket session stays visible");
        assert!(!same_named_default.state.is_active());

        let changed_inventory =
            HostItem::wsl("Ubuntu", None, HostConnectionState::Ready, Vec::new(), None)
                .with_kwt_inventory(
                    vec![ProjectItem::new(
                        "project-id",
                        "project",
                        "/repos/project",
                        "project-fingerprint",
                        vec![WorktreeItem::new(
                            "/repos/project-pr",
                            "pr-17",
                            false,
                            Some("0123456789abcdef0123456789abcdef".to_owned()),
                            "project-pr-17",
                            (
                                Some("kwt-pr-replacement".to_owned()),
                                KwtTmuxAttachMode::Protected,
                            ),
                            false,
                        )],
                    )],
                    Vec::new(),
                );
        let fallback_rows = tree_sessions(&changed_inventory, Some(&active), &[], true);
        assert_eq!(fallback_rows.len(), 1);
        assert_eq!(fallback_rows[0].selection, active);
        assert!(fallback_rows[0].state.is_active());
    }

    #[test]
    fn custom_socket_fallback_rows_remain_killable() {
        let host = HostItem::wsl("Ubuntu", None, HostConnectionState::Ready, Vec::new(), None);
        let selection = SessionSelection::kwt_workspace(
            "wsl",
            "Ubuntu",
            "project-topic",
            KwtTmuxAttachMode::Direct,
            Some("kwt-project".to_owned()),
            "/work/project/topic",
            Some("generation".to_owned()),
        );

        let active = tree_sessions(&host, Some(&selection), &[], true);
        let retained = tree_sessions(&host, None, std::slice::from_ref(&selection), true);

        assert!(active[0].state.can_kill());
        assert!(retained[0].state.can_kill());
        assert_eq!(active[0].kill_selection, selection);
        assert_eq!(retained[0].kill_selection, selection);
    }

    #[test]
    fn host_connection_state_selects_connect_cancel_refresh_or_retry() {
        assert_eq!(
            host_header_action(HostConnectionState::Disconnected),
            HostHeaderAction::Connect
        );
        assert_eq!(
            host_header_action(HostConnectionState::Connecting),
            HostHeaderAction::Cancel
        );
        assert_eq!(
            host_header_action(HostConnectionState::Ready),
            HostHeaderAction::Refresh
        );
        assert_eq!(
            host_header_action(HostConnectionState::Unavailable),
            HostHeaderAction::Retry
        );
    }

    #[test]
    fn retained_and_active_herdr_sessions_survive_unavailable_inventory() {
        let size = GridSize::new(80, 24).expect("valid grid");
        let active = WorkspaceContent::Terminal {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "active".to_owned(),
            kind: workspace::SessionKind::Herdr,
            presentation_id: 1,
            surface: Arc::new(SurfaceStore::new(SurfaceFrame::blank(1, size))),
        };
        let host = HostItem::wsl(
            "Ubuntu",
            None,
            HostConnectionState::Unavailable,
            Vec::new(),
            None,
        );
        let retained = vec![SessionSelection::herdr(
            "wsl",
            "Ubuntu-Previous",
            "retained",
        )];

        let active = active_session_selection(&active);
        let rows = tree_herdr_sessions(&host, active.as_ref(), &retained);

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].selection.session(), "retained");
        assert!(rows[0].show_endpoint);
        assert!(rows[0].inventory.is_none());
        assert!(rows[0].access.can_open());
        assert!(!rows[0].access.can_mutate());
        assert_eq!(rows[1].selection.session(), "active");
        assert!(rows[1].active);
        assert!(rows[1].inventory.is_none());
        assert!(rows[1].access.can_open());
        assert!(!rows[1].access.can_mutate());
    }

    #[test]
    fn unavailable_cached_herdr_sessions_are_visible_but_not_actionable() {
        let host = HostItem::wsl(
            "Ubuntu",
            None,
            HostConnectionState::Unavailable,
            Vec::new(),
            None,
        )
        .with_herdr_sessions(vec![HerdrSessionItem::new(
            "cached",
            false,
            HerdrSessionState::Stopped,
        )]);

        let rows = tree_herdr_sessions(&host, None, &[]);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].selection.session(), "cached");
        assert!(!rows[0].access.can_open());
        assert!(!rows[0].access.can_mutate());
    }

    #[test]
    fn remote_herdr_sessions_offer_state_appropriate_lifecycle_actions() {
        let host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_herdr_sessions(vec![
            HerdrSessionItem::new("review", false, HerdrSessionState::Running),
            HerdrSessionItem::new("stopped", false, HerdrSessionState::Stopped),
        ]);

        let rows = tree_herdr_sessions(&host, None, &[]);

        assert_eq!(rows.len(), 2);
        assert!(rows[0].access.can_open());
        assert!(rows[0].access.can_restart());
        assert_eq!(
            available_herdr_row_actions(
                rows[0].access,
                rows[0].inventory.as_ref().expect("inventory")
            ),
            vec![HerdrRowAction::Stop]
        );
        assert!(rows[1].access.can_restart());
        assert_eq!(
            available_herdr_row_actions(
                rows[1].access,
                rows[1].inventory.as_ref().expect("inventory")
            ),
            vec![HerdrRowAction::Restart, HerdrRowAction::Delete]
        );
    }

    #[test]
    fn remote_zellij_sessions_offer_open_and_kill() {
        let host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_zellij_sessions(vec![workspace::SessionItem::new("review", 0)]);

        let rows = tree_zellij_sessions(&host, None, &[]);

        assert_eq!(rows.len(), 1);
        assert!(rows[0].state.can_open());
        assert!(rows[0].state.can_kill());
    }

    #[test]
    fn ready_remote_hosts_offer_constructive_herdr_and_zellij_actions() {
        let host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_herdr_sessions(vec![HerdrSessionItem::new(
            "default",
            true,
            HerdrSessionState::Stopped,
        )])
        .with_zellij_sessions(Vec::new());

        assert!(session_creation_available(&host, NewSessionKind::Herdr));
        assert!(session_creation_available(&host, NewSessionKind::Zellij));
        assert!(!session_creation_available(&host, NewSessionKind::Tmux));
    }

    #[test]
    fn retained_and_active_zellij_sessions_survive_unavailable_inventory() {
        let size = GridSize::new(80, 24).expect("valid grid");
        let active = WorkspaceContent::Terminal {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "active".to_owned(),
            kind: workspace::SessionKind::Zellij,
            presentation_id: 1,
            surface: Arc::new(SurfaceStore::new(SurfaceFrame::blank(1, size))),
        };
        let host = HostItem::wsl(
            "Ubuntu",
            None,
            HostConnectionState::Unavailable,
            Vec::new(),
            None,
        );
        let retained = vec![SessionSelection::zellij(
            "wsl",
            "Ubuntu-Previous",
            "retained",
        )];

        let active = active_session_selection(&active);
        let rows = tree_zellij_sessions(&host, active.as_ref(), &retained);

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].selection.session(), "retained");
        assert!(rows[0].show_endpoint);
        assert!(rows[0].state.can_open());
        assert!(!rows[0].state.can_kill());
        assert_eq!(rows[1].selection.session(), "active");
        assert!(rows[1].state.is_active());
        assert!(rows[1].state.can_open());
        assert!(!rows[1].state.can_kill());
    }

    #[test]
    fn failed_current_zellij_inventory_exposes_cached_rows_only() {
        let host = HostItem::wsl("Ubuntu", None, HostConnectionState::Ready, Vec::new(), None)
            .with_zellij_sessions(vec![workspace::SessionItem::new("cached", 0)])
            .with_zellij_diagnostic(HostDiagnostic::new(
                DiagnosticKind::MalformedOutput,
                "invalid Zellij inventory",
            ));

        let rows = tree_zellij_sessions(&host, None, &[]);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].selection.session(), "cached");
        assert!(!rows[0].state.can_open());
        assert!(!rows[0].state.can_kill());
    }

    #[test]
    fn failed_current_herdr_inventory_exposes_cached_rows_only() {
        let host = HostItem::wsl("Ubuntu", None, HostConnectionState::Ready, Vec::new(), None)
            .with_herdr_sessions(vec![HerdrSessionItem::new(
                "cached",
                false,
                HerdrSessionState::Running,
            )])
            .with_herdr_diagnostic(HostDiagnostic::new(
                DiagnosticKind::MalformedOutput,
                "invalid Herdr inventory",
            ));

        let rows = tree_herdr_sessions(&host, None, &[]);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].access, HerdrRowAccess::Cached);
        assert!(!rows[0].access.can_open());
        assert!(!rows[0].access.can_mutate());
    }

    #[test]
    fn herdr_rows_expose_state_appropriate_lifecycle_actions() {
        let running = HerdrSessionItem::new("running", false, HerdrSessionState::Running);
        let default = HerdrSessionItem::new("default", true, HerdrSessionState::Stopped);
        let stopped = HerdrSessionItem::new("review", false, HerdrSessionState::Stopped);

        assert_eq!(herdr_row_actions(&running), vec![HerdrRowAction::Stop]);
        assert_eq!(herdr_row_actions(&default), vec![HerdrRowAction::Restart]);
        assert_eq!(
            herdr_row_actions(&stopped),
            vec![HerdrRowAction::Restart, HerdrRowAction::Delete]
        );
    }

    #[test]
    fn active_session_menus_include_detach_without_losing_backend_lifecycle() {
        assert_eq!(
            tmux_row_actions(true, true),
            vec![SessionRowAction::Detach, SessionRowAction::KillSession]
        );
        assert_eq!(
            herdr_session_menu_actions(true, vec![HerdrRowAction::Stop]),
            vec![
                SessionRowAction::Detach,
                SessionRowAction::Herdr(HerdrRowAction::Stop)
            ]
        );
        assert_eq!(
            tmux_row_actions(false, true),
            vec![SessionRowAction::KillSession]
        );
    }

    #[test]
    fn session_action_menus_open_upward_and_stay_inside_the_viewport() {
        let (left, top) = session_action_menu_position(325.0, 695.0, 1_100.0, 720.0, 4);

        assert!((left - (325.0 - super::SESSION_ACTION_MENU_WIDTH)).abs() <= f32::EPSILON);
        assert!((top - 580.0).abs() <= f32::EPSILON);
        assert!(top + 112.0 <= 716.0);

        let (left, top) = session_action_menu_position(2.0, 2.0, 100.0, 80.0, 4);
        assert!((left - 4.0).abs() <= f32::EPSILON);
        assert!((top - 4.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn kill_confirmation_names_the_exact_endpoint() {
        let selection = SessionSelection::new("wsl", "Ubuntu-24.04", "release");

        assert_eq!(
            kill_confirmation_title(&selection),
            "Kill “release” on Ubuntu-24.04?"
        );
        assert_eq!(
            kill_confirmation_description(&selection),
            "This permanently terminates every window, pane, and process in this session on Ubuntu-24.04."
        );
    }

    #[test]
    fn refreshed_endpoint_does_not_alias_an_active_session_with_the_same_name() {
        let size = GridSize::new(80, 24).expect("valid grid");
        let terminal = WorkspaceContent::Terminal {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "demo".to_owned(),
            kind: workspace::SessionKind::Tmux,
            presentation_id: 1,
            surface: Arc::new(SurfaceStore::new(SurfaceFrame::blank(1, size))),
        };
        let host = HostItem::wsl(
            "Debian",
            None,
            HostConnectionState::Ready,
            vec![SessionItem::new("demo", 0)],
            None,
        );

        let active = active_session_selection(&terminal);
        let rows = tree_sessions(&host, active.as_ref(), &[], true);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].selection.endpoint(), "Debian");
        assert!(!rows[0].state.is_active());
        assert!(!rows[0].show_endpoint);
        assert_eq!(rows[1].selection.endpoint(), "Ubuntu");
        assert!(rows[1].state.is_active());
        assert!(rows[1].show_endpoint);
    }

    #[test]
    fn retained_session_from_a_previous_default_distro_is_endpoint_qualified() {
        let host = HostItem::wsl(
            "Debian",
            None,
            HostConnectionState::Ready,
            vec![SessionItem::new("demo", 0)],
            None,
        );
        let retained = vec![SessionSelection::new("wsl", "Ubuntu", "demo")];

        let rows = tree_sessions(&host, None, &retained, true);

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].selection.endpoint(), "Debian");
        assert!(!rows[0].show_endpoint);
        assert!(rows[0].state.can_kill());
        assert_eq!(rows[1].selection.endpoint(), "Ubuntu");
        assert!(rows[1].show_endpoint);
        assert!(rows[1].state.can_open());
        assert!(!rows[1].state.can_kill());
    }

    #[test]
    fn retained_sessions_stay_in_the_tree_while_the_host_is_unavailable() {
        let host = HostItem::wsl(
            "Ubuntu",
            None,
            HostConnectionState::Unavailable,
            Vec::new(),
            None,
        );
        let retained = vec![
            SessionSelection::new("wsl", "Ubuntu", "one"),
            SessionSelection::new("wsl", "Ubuntu", "two"),
        ];

        let rows = tree_sessions(&host, None, &retained, true);

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].selection.session(), "one");
        assert_eq!(rows[1].selection.session(), "two");
        assert!(rows.iter().all(|row| !row.state.is_active()));
        assert!(rows.iter().all(|row| row.state.can_open()));
        assert!(rows.iter().all(|row| !row.state.can_kill()));
    }

    #[test]
    fn disconnected_cached_sessions_are_visible_but_cannot_start_fresh_actions() {
        let host = HostItem::wsl(
            "Ubuntu",
            None,
            HostConnectionState::Disconnected,
            vec![SessionItem::new("cached", 0)],
            None,
        );

        let rows = tree_sessions(&host, None, &[], true);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].selection.session(), "cached");
        assert!(!rows[0].state.can_open());
        assert!(!rows[0].state.can_kill());
    }

    #[test]
    fn terminal_hit_testing_accounts_for_titlebar_and_collapsible_navigation() {
        let size = GridSize::new(80, 24).expect("valid grid");

        assert!(
            (application_navigation_width(true, true) - APP_NAVIGATION_WIDTH).abs() < f32::EPSILON
        );
        assert!(application_navigation_width(false, true).abs() < f32::EPSILON);
        assert!(application_navigation_width(true, false).abs() < f32::EPSILON);
        assert_eq!(
            terminal_cell_at_with_offset(
                APP_NAVIGATION_WIDTH + 12.0,
                APP_TITLEBAR_HEIGHT + 8.0,
                APP_NAVIGATION_WIDTH,
                APP_TITLEBAR_HEIGHT,
                8.0,
                16.0,
                size
            ),
            Some((1, 0))
        );
        assert_eq!(
            terminal_cell_at_with_offset(
                APP_NAVIGATION_WIDTH - 1.0,
                APP_TITLEBAR_HEIGHT + 8.0,
                APP_NAVIGATION_WIDTH,
                APP_TITLEBAR_HEIGHT,
                8.0,
                16.0,
                size
            ),
            None
        );
        assert_eq!(
            terminal_cell_at_with_offset(
                APP_NAVIGATION_WIDTH + 12.0,
                APP_TITLEBAR_HEIGHT - 1.0,
                APP_NAVIGATION_WIDTH,
                APP_TITLEBAR_HEIGHT,
                8.0,
                16.0,
                size
            ),
            None
        );
    }

    #[test]
    fn gpui_keyboard_events_preserve_logical_keys_and_event_types() {
        let keystroke = gpui::Keystroke {
            modifiers: gpui::Modifiers {
                shift: true,
                ..gpui::Modifiers::default()
            },
            key: "1".to_owned(),
            key_char: Some("!".to_owned()),
        };

        assert_eq!(
            terminal_key_input(&keystroke, KeyEvent::Repeat),
            Some(
                KeyInput::text_with_key(
                    "!",
                    "1",
                    Modifiers {
                        shift: true,
                        ..Modifiers::default()
                    },
                )
                .with_event(KeyEvent::Repeat)
            )
        );
        assert_eq!(
            terminal_key_input(&keystroke, KeyEvent::Release),
            Some(
                KeyInput::text_with_key(
                    "!",
                    "1",
                    Modifiers {
                        shift: true,
                        ..Modifiers::default()
                    },
                )
                .with_event(KeyEvent::Release)
            )
        );
    }

    #[test]
    fn unsupported_keys_without_text_are_silent() {
        for key in ["capslock", "shift", "control", "alt", "meta", "printscreen"] {
            let keystroke = gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: key.to_owned(),
                key_char: None,
            };

            assert_eq!(terminal_key_input(&keystroke, KeyEvent::Press), None);
            assert_eq!(terminal_key_input(&keystroke, KeyEvent::Release), None);
        }
    }

    #[test]
    fn space_without_key_char_remains_printable() {
        let keystroke = gpui::Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: "space".to_owned(),
            key_char: None,
        };

        assert_eq!(
            terminal_key_input(&keystroke, KeyEvent::Press),
            Some(KeyInput::text_with_key(" ", " ", Modifiers::default()))
        );
    }

    #[test]
    fn control_chords_without_key_char_reach_the_terminal_encoder() {
        for key in ["a", "e", "2", "[", "/"] {
            let keystroke = gpui::Keystroke {
                modifiers: gpui::Modifiers::control(),
                key: key.to_owned(),
                key_char: None,
            };

            assert_eq!(
                terminal_key_input(&keystroke, KeyEvent::Press),
                Some(KeyInput::text_with_key(
                    key,
                    key,
                    Modifiers {
                        control: true,
                        ..Modifiers::default()
                    },
                ))
            );
        }
    }

    #[test]
    fn retained_ctrl_key_events_precede_sidebar_shortcut_classification() {
        let layout = LayoutKey {
            virtual_key: 0x42,
            unshifted: Some('b'),
            shifted: Some('B'),
            shift_required: false,
        };
        let press = gpui::Keystroke {
            modifiers: gpui::Modifiers::control(),
            key: "b".to_owned(),
            key_char: None,
        };
        let shortcut_shaped_event = gpui::Keystroke {
            modifiers: gpui::Modifiers {
                control: true,
                shift: true,
                ..gpui::Modifiers::default()
            },
            key: "b".to_owned(),
            key_char: None,
        };

        let press_key = canonical_terminal_key_with(&press, |_| Some(layout));
        let press_input = terminal_key_input_with_canonical(&press, KeyEvent::Press, &press_key)
            .expect("Ctrl+B is terminal input");
        let mut keyboard = TerminalKeyboard::default();
        keyboard.finish_accepted(
            &press_key.identity,
            Some(press_input.clone()),
            KeyEvent::Press,
        );

        let (repeat_key, repeat_input) =
            retained_key_event_with(&keyboard, &shortcut_shaped_event, KeyEvent::Repeat, |_| {
                Some(layout)
            })
            .expect("the retained terminal press owns its repeats");
        assert_eq!(repeat_key.identity, press_key.identity);
        assert_eq!(
            repeat_input,
            KeyInput::text_with_key(
                "B",
                "b",
                Modifiers {
                    shift: true,
                    control: true,
                    ..Modifiers::default()
                },
            )
            .with_event(KeyEvent::Repeat)
        );
        keyboard.finish_accepted(&repeat_key.identity, None, KeyEvent::Repeat);
        assert_eq!(keyboard.reserved_releases(), 1);

        let (release_key, release_input) =
            retained_key_event_with(&keyboard, &shortcut_shaped_event, KeyEvent::Release, |_| {
                Some(layout)
            })
            .expect("the retained terminal press owns its release");
        assert_eq!(release_key.identity, press_key.identity);
        assert_eq!(
            release_input,
            KeyInput::text_with_key(
                "b",
                "b",
                Modifiers {
                    shift: true,
                    control: true,
                    ..Modifiers::default()
                },
            )
            .with_event(KeyEvent::Release)
        );
        keyboard.finish_accepted(&release_key.identity, None, KeyEvent::Release);
        assert_eq!(keyboard.reserved_releases(), 0);
        assert!(
            retained_key_event_with(&keyboard, &shortcut_shaped_event, KeyEvent::Repeat, |_| {
                Some(layout)
            },)
            .is_none()
        );
    }

    #[test]
    fn shifted_control_fallback_preserves_kitty_key_parts() {
        let expected_modifiers = Modifiers {
            shift: true,
            control: true,
            ..Modifiers::default()
        };
        for (key, modifiers, produced, logical, layout) in [
            (
                "a",
                gpui::Modifiers {
                    control: true,
                    shift: true,
                    ..gpui::Modifiers::default()
                },
                "A",
                "a",
                LayoutKey {
                    virtual_key: 0x41,
                    unshifted: Some('a'),
                    shifted: Some('A'),
                    shift_required: false,
                },
            ),
            // GPUI folds Shift into Windows punctuation keys and clears the
            // modifier before delivering the keystroke.
            (
                "?",
                gpui::Modifiers::control(),
                "?",
                "/",
                LayoutKey {
                    virtual_key: 0xbf,
                    unshifted: Some('/'),
                    shifted: Some('?'),
                    shift_required: true,
                },
            ),
            (
                "_",
                gpui::Modifiers::control(),
                "_",
                "-",
                LayoutKey {
                    virtual_key: 0xbd,
                    unshifted: Some('-'),
                    shifted: Some('_'),
                    shift_required: true,
                },
            ),
            // Preserve the same result if a backend retains the modifier and
            // reports the unshifted logical key instead.
            (
                "/",
                gpui::Modifiers {
                    control: true,
                    shift: true,
                    ..gpui::Modifiers::default()
                },
                "?",
                "/",
                LayoutKey {
                    virtual_key: 0xbf,
                    unshifted: Some('/'),
                    shifted: Some('?'),
                    shift_required: false,
                },
            ),
        ] {
            let keystroke = gpui::Keystroke {
                modifiers,
                key: key.to_owned(),
                key_char: None,
            };
            let canonical = canonical_terminal_key_with(&keystroke, |_| Some(layout));

            assert_eq!(
                terminal_key_input_with_canonical(&keystroke, KeyEvent::Press, &canonical),
                Some(KeyInput::text_with_key(
                    produced,
                    logical,
                    expected_modifiers
                ))
            );
        }
    }

    #[test]
    fn no_layout_fallback_shifts_ascii_control_punctuation() {
        let modifiers = gpui::Modifiers {
            control: true,
            shift: true,
            ..gpui::Modifiers::default()
        };
        let expected_modifiers = Modifiers {
            control: true,
            shift: true,
            ..Modifiers::default()
        };
        for (logical, produced) in [("-", "_"), ("/", "?")] {
            let keystroke = gpui::Keystroke {
                modifiers,
                key: logical.to_owned(),
                key_char: None,
            };
            let canonical = canonical_terminal_key_with(&keystroke, |_| None);

            assert_eq!(canonical.layout, None);
            assert_eq!(
                terminal_key_input_with_canonical(&keystroke, KeyEvent::Press, &canonical),
                Some(KeyInput::text_with_key(
                    produced,
                    logical,
                    expected_modifiers,
                ))
            );
        }
    }

    #[test]
    fn layout_identity_pairs_non_us_shifted_press_and_release() {
        // German layouts place '+' and '*' on one key, unlike the fixed US
        // punctuation pairs. The layout resolver supplies both characters and
        // a virtual key that remains stable when Shift changes before key-up.
        let shifted = LayoutKey {
            virtual_key: 0xbb,
            unshifted: Some('+'),
            shifted: Some('*'),
            shift_required: true,
        };
        let unshifted = LayoutKey {
            shift_required: false,
            ..shifted
        };
        let press = gpui::Keystroke {
            modifiers: gpui::Modifiers::control(),
            key: "*".to_owned(),
            key_char: None,
        };
        let release = gpui::Keystroke {
            modifiers: gpui::Modifiers::control(),
            key: "+".to_owned(),
            key_char: None,
        };
        let press_key = canonical_terminal_key_with(&press, |_| Some(shifted));
        let release_key = canonical_terminal_key_with(&release, |_| Some(unshifted));

        assert_eq!(press_key.identity, release_key.identity);
        assert_eq!(press_key.identity, TerminalKeyIdentity::Layout(0xbb));
        assert_eq!(
            terminal_key_input_with_canonical(&press, KeyEvent::Press, &press_key),
            Some(KeyInput::text_with_key(
                "*",
                "+",
                Modifiers {
                    shift: true,
                    control: true,
                    ..Modifiers::default()
                }
            ))
        );

        let mut keyboard = TerminalKeyboard::default();
        let input = terminal_key_input_with_canonical(&press, KeyEvent::Press, &press_key)
            .expect("layout-resolved control key is representable");
        keyboard.finish_accepted(&press_key.identity, Some(input.clone()), KeyEvent::Press);
        assert!(keyboard.accepts(&release_key.identity, KeyEvent::Release));
        assert_eq!(
            keyboard.input_for(
                &release_key.identity,
                KeyEvent::Release,
                release_key.modifiers,
            ),
            Some(
                KeyInput::text_with_key(
                    "*",
                    "+",
                    Modifiers {
                        control: true,
                        ..Modifiers::default()
                    },
                )
                .with_event(KeyEvent::Release)
            )
        );
        keyboard.finish_accepted(&release_key.identity, None, KeyEvent::Release);
        assert_eq!(keyboard.reserved_releases(), 0);
    }

    #[test]
    fn altgr_text_keeps_virtual_key_identity_after_altgr_release() {
        let altgr_layout = LayoutKey {
            virtual_key: 0x51,
            unshifted: None,
            shifted: None,
            shift_required: false,
        };
        let plain_layout = LayoutKey {
            virtual_key: 0x51,
            unshifted: Some('q'),
            shifted: Some('Q'),
            shift_required: false,
        };
        let press = gpui::Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: "@".to_owned(),
            key_char: Some("@".to_owned()),
        };
        let release = gpui::Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: "q".to_owned(),
            key_char: None,
        };
        let press_key = canonical_terminal_key_with(&press, |_| Some(altgr_layout));
        let press_input = terminal_key_input_with_canonical(&press, KeyEvent::Press, &press_key)
            .expect("AltGr text comes from key_char");
        assert_eq!(press_key.identity, TerminalKeyIdentity::Layout(0x51));
        assert_eq!(
            press_input,
            KeyInput::text_with_key("@", "@", Modifiers::default())
        );

        let mut keyboard = TerminalKeyboard::default();
        keyboard.finish_accepted(
            &press_key.identity,
            Some(press_input.clone()),
            KeyEvent::Press,
        );
        let (release_key, release_input) =
            retained_key_event_with(&keyboard, &release, KeyEvent::Release, |_| {
                Some(plain_layout)
            })
            .expect("the virtual key still owns the release after AltGr is released");
        assert_eq!(release_key.identity, press_key.identity);
        assert_eq!(release_input, press_input.with_event(KeyEvent::Release));
        keyboard.finish_accepted(&release_key.identity, None, KeyEvent::Release);
        assert_eq!(keyboard.reserved_releases(), 0);
    }

    #[test]
    fn pressed_mouse_button_releases_at_the_last_terminal_cell() {
        let mut pointer = TerminalPointer::default();

        pointer.press(MouseButton::Left, (4, 7));
        assert_eq!(pointer.observe(Some((8, 9))), Some((8, 9)));
        assert_eq!(pointer.release_cell(MouseButton::Left, None), Some((8, 9)));
        assert_eq!(pointer.release_cell(MouseButton::Left, None), Some((8, 9)));
        pointer.finish_release(MouseButton::Left);
        assert_eq!(pointer.release_cell(MouseButton::Left, None), None);
    }

    #[test]
    fn untracked_mouse_release_is_silent() {
        let mut pointer = TerminalPointer::default();

        assert_eq!(pointer.release_cell(MouseButton::Right, Some((2, 3))), None);
        assert_eq!(pointer.release_cell(MouseButton::Right, None), None);
    }

    #[test]
    fn completed_wheel_steps_leave_only_a_fractional_remainder() {
        let mut remainder = 0.5;

        assert_eq!(terminal_wheel_steps(&mut remainder, 130.0, 1.0), 130);
        assert!((remainder - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn wheel_batches_preserve_direction_target_and_modifiers() {
        let first = WheelBatch {
            input: MouseInput {
                click_count: 0,
                action: MouseAction::WheelUp,
                column: 4,
                row: 7,
                modifiers: Modifiers::default(),
            },
            remaining: 54,
        };
        let mut pending = VecDeque::from([QueuedUiInput {
            presentation_id: 8,
            input: PendingUiInput::Wheel(first),
            bytes: 0,
            accepted_after_refusal: None,
        }]);
        let same_target = WheelBatch {
            remaining: 10,
            ..first
        };
        assert!(coalesce_last_wheel(&mut pending, 8, same_target, Some(2)));
        assert!(matches!(
            pending[0].input,
            PendingUiInput::Wheel(WheelBatch { remaining: 64, .. })
        ));

        let later_opposite_target = WheelBatch {
            input: MouseInput {
                click_count: 0,
                action: MouseAction::WheelDown,
                column: 12,
                row: 9,
                modifiers: Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
            },
            remaining: 3,
        };
        assert!(!coalesce_last_wheel(
            &mut pending,
            8,
            later_opposite_target,
            None
        ));
        pending.push_back(QueuedUiInput {
            presentation_id: 8,
            input: PendingUiInput::Wheel(later_opposite_target),
            bytes: 0,
            accepted_after_refusal: None,
        });
        assert_eq!(pending.len(), 2);
        assert!(matches!(
            pending[0].input,
            PendingUiInput::Wheel(WheelBatch {
                input: MouseInput {
                    action: MouseAction::WheelUp,
                    column: 4,
                    row: 7,
                    ..
                },
                remaining: 64,
            })
        ));
        assert!(matches!(
            pending[1].input,
            PendingUiInput::Wheel(WheelBatch {
                input: MouseInput {
                    action: MouseAction::WheelDown,
                    column: 12,
                    row: 9,
                    modifiers: Modifiers { alt: true, .. },
                    ..
                },
                remaining: 3,
            })
        ));
    }

    #[test]
    fn shared_input_queue_reserves_capacity_for_balancing_releases() {
        let mouse_release = PendingUiInput::Mouse(MouseInput {
            click_count: 0,
            action: MouseAction::Release(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: Modifiers::default(),
        });
        let key_release = PendingUiInput::Key(
            KeyInput::named(NamedKey::Enter, Modifiers::default()).with_event(KeyEvent::Release),
        );
        let key_repeat = PendingUiInput::Key(
            KeyInput::named(NamedKey::Enter, Modifiers::default()).with_event(KeyEvent::Repeat),
        );

        assert!(input_queue_has_capacity(
            &mouse_release,
            UI_INPUT_CAPACITY - 1,
            0,
            0,
            1,
        ));
        assert!(!input_queue_has_capacity(
            &mouse_release,
            UI_INPUT_CAPACITY,
            0,
            0,
            1,
        ));
        assert!(input_queue_has_capacity(
            &key_release,
            UI_INPUT_CAPACITY - 1,
            UI_INPUT_BYTE_CAPACITY,
            1,
            1,
        ));
        assert!(!input_queue_has_capacity(
            &key_repeat,
            UI_INPUT_CAPACITY - 4,
            0,
            0,
            1,
        ));
        assert!(input_queue_has_capacity(
            &key_repeat,
            UI_INPUT_CAPACITY - 5,
            0,
            0,
            1,
        ));
    }

    #[test]
    fn resize_stays_behind_older_input_and_coalesces_in_place() {
        let mut pending = VecDeque::from([QueuedUiInput {
            presentation_id: 7,
            input: PendingUiInput::Key(KeyInput::named(NamedKey::Enter, Modifiers::default())),
            bytes: 0,
            accepted_after_refusal: None,
        }]);
        let first = TerminalResize {
            columns: 80,
            rows: 24,
            pixel_width: 800,
            pixel_height: 480,
        };
        let latest = TerminalResize {
            columns: 120,
            rows: 40,
            pixel_width: 1_200,
            pixel_height: 800,
        };

        assert!(!coalesce_last_resize(&mut pending, 7, first));
        pending.push_back(QueuedUiInput {
            presentation_id: 7,
            input: PendingUiInput::Resize(first),
            bytes: 0,
            accepted_after_refusal: None,
        });
        assert!(coalesce_last_resize(&mut pending, 7, latest));
        assert!(matches!(pending[0].input, PendingUiInput::Key(_)));
        assert!(matches!(pending[1].input, PendingUiInput::Resize(value) if value == latest));
        assert!(input_queue_has_capacity(
            &PendingUiInput::Resize(latest),
            UI_INPUT_CAPACITY,
            UI_INPUT_BYTE_CAPACITY,
            0,
            0,
        ));
    }

    #[test]
    fn accepted_key_press_reserves_capacity_until_release_is_accepted() {
        let mut keyboard = TerminalKeyboard::default();
        let press = KeyInput::text_with_key("!", "1", Modifiers::default());
        let a = TerminalKeyIdentity::Layout(0x41);
        let b = TerminalKeyIdentity::Layout(0x42);
        let release_without_text = gpui::Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: "a".to_owned(),
            key_char: None,
        };

        assert!(keyboard.accepts(&a, KeyEvent::Press));
        assert!(!keyboard.accepts(&a, KeyEvent::Repeat));
        assert!(!keyboard.accepts(&a, KeyEvent::Release));
        assert_eq!(keyboard.reservations_after_press(&a), 1);
        keyboard.finish_accepted(&a, Some(press.clone()), KeyEvent::Press);
        assert_eq!(keyboard.reserved_releases(), 1);
        assert_eq!(keyboard.reservations_after_press(&a), 1);
        assert!(keyboard.accepts(&a, KeyEvent::Repeat));
        assert!(keyboard.accepts(&a, KeyEvent::Release));
        assert!(!keyboard.accepts(&b, KeyEvent::Repeat));
        assert!(!keyboard.accepts(&b, KeyEvent::Release));
        let release_modifiers = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        assert_eq!(
            keyboard.input_for(&a, KeyEvent::Release, release_modifiers),
            Some(
                KeyInput::text_with_key("!", "1", release_modifiers).with_event(KeyEvent::Release)
            )
        );
        assert_eq!(
            terminal_key_input(&release_without_text, KeyEvent::Release),
            None
        );

        keyboard.finish_accepted(&a, None, KeyEvent::Repeat);
        assert_eq!(keyboard.reserved_releases(), 1);
        keyboard.finish_accepted(&a, None, KeyEvent::Release);
        assert_eq!(keyboard.reserved_releases(), 0);
        assert!(!keyboard.accepts(&a, KeyEvent::Repeat));
        assert!(!keyboard.accepts(&a, KeyEvent::Release));
    }

    #[test]
    fn measured_fractional_cell_width_is_not_rounded() {
        assert!((normalize_cell_width(8.25) - 8.25).abs() < f32::EPSILON);
        assert!((normalize_cell_width(0.5) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn terminal_line_height_keeps_readable_leading() {
        assert!((terminal_line_height(14.0, 10.0, 3.0) - 19.0).abs() < f32::EPSILON);
        assert!((terminal_line_height(14.0, 12.0, 4.0) - 20.0).abs() < f32::EPSILON);
    }

    #[test]
    fn terminal_font_changes_require_fresh_metrics() {
        assert!(!terminal_font_changed(
            "Cascadia Mono",
            14,
            "Cascadia Mono",
            14
        ));
        assert!(terminal_font_changed(
            "Cascadia Mono",
            14,
            "Iosevka Term",
            14
        ));
        assert!(terminal_font_changed(
            "Cascadia Mono",
            14,
            "Cascadia Mono",
            16
        ));
    }

    #[test]
    fn presentation_transition_clears_all_terminal_input_state() {
        let mut observed = Some(7);
        let mut pending_input = VecDeque::from([QueuedUiInput {
            presentation_id: 7,
            input: PendingUiInput::Key(KeyInput::Named {
                key: NamedKey::Enter,
                modifiers: Modifiers::default(),
                event: KeyEvent::Press,
            }),
            bytes: 0,
            accepted_after_refusal: None,
        }]);
        let mut pending_input_bytes = 64;
        let mut refusal = InputRefusal::default();
        refusal.refuse();

        assert!(transitioned_presentation(&mut observed, None));
        clear_terminal_input_state(&mut pending_input, &mut pending_input_bytes, &mut refusal);

        assert_eq!(observed, None);
        assert!(pending_input.is_empty());
        assert_eq!(pending_input_bytes, 0);
        assert!(!refusal.is_pending());

        pending_input.push_back(QueuedUiInput {
            presentation_id: 7,
            input: PendingUiInput::Key(KeyInput::Named {
                key: NamedKey::Enter,
                modifiers: Modifiers::default(),
                event: KeyEvent::Press,
            }),
            bytes: 0,
            accepted_after_refusal: None,
        });
        pending_input_bytes = 64;
        refusal.refuse();
        assert!(transitioned_presentation(&mut observed, Some(8)));
        clear_terminal_input_state(&mut pending_input, &mut pending_input_bytes, &mut refusal);

        assert_eq!(observed, Some(8));
        assert!(pending_input.is_empty());
        assert_eq!(pending_input_bytes, 0);
        assert!(!refusal.is_pending());
        assert!(!transitioned_presentation(&mut observed, Some(8)));
    }

    #[test]
    fn queued_terminal_input_is_bound_to_its_originating_presentation() {
        let input = QueuedUiInput {
            presentation_id: 7,
            input: PendingUiInput::Key(KeyInput::named(NamedKey::Enter, Modifiers::default())),
            bytes: 0,
            accepted_after_refusal: None,
        };

        assert!(queued_input_matches_presentation(&input, Some(7)));
        assert!(!queued_input_matches_presentation(&input, Some(8)));
        assert!(!queued_input_matches_presentation(&input, None));
    }

    #[test]
    fn focused_ssh_password_field_has_a_visible_caret() {
        assert_eq!(ssh_prompt_input_text("", false), "Password or passphrase");
        assert_eq!(ssh_prompt_input_text("", true), "▏");
        assert_eq!(ssh_prompt_input_text("secret", false), "••••••");
        assert_eq!(ssh_prompt_input_text("secret", true), "••••••▏");
    }

    #[test]
    fn rex_terminal_pointer_mapping_accounts_for_visible_tab_strip() {
        let size = surface::GridSize::new(80, 20).expect("grid");
        let pane_surface = Arc::new(surface::SurfaceStore::new(surface::SurfaceFrame::blank(
            0, size,
        )));
        let rex = workspace::RexWindowSnapshot {
            selection: SessionSelection::rex("ssh:box", "build-box", "session:studio"),
            session_id: "session:studio".into(),
            title: "Studio".into(),
            raw_label: "Studio".into(),
            windows: vec![workspace::RexWindowTab {
                id: "window:work".into(),
                title: "Work".into(),
                raw_label: "Work".into(),
                is_active: true,
            }],
            active_window_id: Some("window:work".into()),
            has_view: true,
            read_only: false,
            panes: vec![workspace::RexPaneSnapshot {
                id: "block:a".into(),
                title: "Editor".into(),
                presentation_id: 1,
                surface: pane_surface,
                rect: workspace::RexRect {
                    x: 100.0,
                    y: 40.0,
                    width: 640.0,
                    height: 386.0,
                },
                focused: true,
                connecting: false,
                error: None,
            }],
            dividers: Vec::new(),
            error: None,
        };
        let (x_offset, y_offset) = super::terminal_content_origin(260.0, Some(&rex));
        let (canvas_x, canvas_y) = super::workspace_canvas_origin(260.0);
        let expected_x = canvas_x + 100.0;
        let expected_y =
            canvas_y + workspace::WINDOW_TAB_STRIP_HEIGHT + 40.0 + workspace::PANE_HEADER_HEIGHT;
        assert!((x_offset - expected_x).abs() < f32::EPSILON);
        assert!((y_offset - expected_y).abs() < f32::EPSILON);

        // Pointer in the pane header / tab strip region maps to None.
        assert_eq!(
            terminal_cell_at_with_offset(
                expected_x + 4.0,
                expected_y - 1.0,
                x_offset,
                y_offset,
                8.0,
                18.0,
                size
            ),
            None
        );
        // First cell (0, 0) starts right below titlebar + frame border + tab strip + pane y + pane header.
        assert_eq!(
            terminal_cell_at_with_offset(
                expected_x + 4.0,
                expected_y + 1.0,
                x_offset,
                y_offset,
                8.0,
                18.0,
                size
            ),
            Some((0, 0))
        );
        // Bottom row (row 19) stays clickable without being rejected.
        assert_eq!(
            terminal_cell_at_with_offset(
                364.0,
                expected_y + 19.0 * 18.0 + 1.0,
                x_offset,
                y_offset,
                8.0,
                18.0,
                size
            ),
            Some((0, 19))
        );
    }

    #[test]
    fn session_restore_panel_copy_reflects_waiting_disconnected_attaching_and_expired() {
        let ws = super::Workspace::preview(workspace::WorkspaceSnapshot::shell(
            workspace::Appearance::default(),
            Vec::new(),
        ));
        let rex_sel = SessionSelection::rex("ssh:studio", "studio", "session:alpha");
        let pending = workspace::PendingSessionRestore::for_selection(&rex_sel)
            .expect("restorable rex selection");
        let disconnected_host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio",
            HostConnectionState::Disconnected,
            Vec::new(),
            None,
        );
        let ready_host = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        )
        .with_rex_sessions(vec![workspace::RexSession {
            id: "session:alpha".to_owned(),
            title: "Alpha".to_owned(),
            raw_label: "Alpha".to_owned(),
            detail: "1 window".to_owned(),
            window_ids: vec!["window:1".to_owned()],
        }]);

        let disconnected_copy = super::session_restore_panel_copy(
            &super::SessionRestoreUi::Pending(ws.retry_pending_restore(&pending)),
            std::slice::from_ref(&disconnected_host),
        );
        assert_eq!(disconnected_copy.headline, "Restore “session:alpha”");
        assert_eq!(
            disconnected_copy.detail.as_deref(),
            Some("Studio is disconnected.")
        );
        assert_eq!(disconnected_copy.primary_action, Some("Connect"));
        assert_eq!(disconnected_copy.dismiss_label, "Cancel");

        let ready_copy = super::session_restore_panel_copy(
            &super::SessionRestoreUi::Pending(ws.retry_pending_restore(&pending)),
            std::slice::from_ref(&ready_host),
        );
        assert_eq!(ready_copy.headline, "Restoring “Alpha”…");
        assert_eq!(ready_copy.detail.as_deref(), Some("Studio · Rex"));
        assert_eq!(ready_copy.primary_action, Some("Retry"));
        assert_eq!(ready_copy.dismiss_label, "Cancel");

        let attaching_copy = super::session_restore_panel_copy(
            &super::SessionRestoreUi::Attaching(
                ws.begin_attaching_restore(ws.retry_pending_restore(&pending), rex_sel),
            ),
            std::slice::from_ref(&ready_host),
        );
        assert_eq!(attaching_copy.headline, "Restoring “Alpha”…");
        assert_eq!(attaching_copy.primary_action, None);
        assert_eq!(attaching_copy.dismiss_label, "Cancel");

        let failed_copy = super::session_restore_panel_copy(
            &super::SessionRestoreUi::Expired(
                ws.retry_pending_restore(&pending)
                    .into_expired(workspace::RestoreExpiryReason::Failed),
            ),
            std::slice::from_ref(&ready_host),
        );
        assert_eq!(failed_copy.headline, "Couldn’t restore “Alpha”");
        assert_eq!(
            failed_copy.detail.as_deref(),
            Some("Unable to attach on Studio.")
        );
        assert_eq!(failed_copy.primary_action, Some("Retry"));
        assert_eq!(failed_copy.dismiss_label, "Dismiss");

        let expired_state = super::SessionRestoreUi::Expired(
            pending.into_expired(workspace::RestoreExpiryReason::MissingReads),
        );
        assert!(super::session_restore_holds_saved_selection(Some(
            &expired_state
        )));
        assert!(!super::session_restore_holds_saved_selection(None));
        let expired_copy =
            super::session_restore_panel_copy(&expired_state, std::slice::from_ref(&ready_host));
        assert_eq!(expired_copy.headline, "Couldn’t restore “Alpha”");
        assert_eq!(
            expired_copy.detail.as_deref(),
            Some("Not running on Studio.")
        );
        assert_eq!(expired_copy.primary_action, Some("Retry"));
        assert_eq!(expired_copy.dismiss_label, "Dismiss");

        ws.close();
    }

    fn unique_ui_test_state_dir(label: &str) -> std::path::PathBuf {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "ghosthub-ui-{label}-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("create temp state dir");
        dir
    }

    fn rex_test_snapshot(
        selection: &SessionSelection,
        has_view: bool,
        error: Option<String>,
    ) -> workspace::RexWindowSnapshot {
        workspace::RexWindowSnapshot {
            selection: selection.clone(),
            session_id: selection.session().to_owned(),
            title: "Alpha".to_owned(),
            raw_label: "Alpha".to_owned(),
            windows: Vec::new(),
            active_window_id: None,
            has_view,
            read_only: false,
            panes: Vec::new(),
            dividers: Vec::new(),
            error,
        }
    }

    #[test]
    fn render_sync_preserves_expired_restore_and_dismiss_clears_even_on_error() {
        let state_root = unique_ui_test_state_dir("expired-dismiss");
        let saved = SessionSelection::herdr("ssh:studio", "studio", "agent");
        let studio = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        );
        let base_snapshot = || {
            workspace::WorkspaceSnapshot::shell(
                workspace::Appearance::default(),
                vec![studio.clone()],
            )
        };

        let first = super::Workspace::persisted_restore_test_fixture(&state_root, base_snapshot());
        first.remember_open_session(Some(&saved));
        first.close();

        // Relaunch into empty Shell content with an Expired restore: render sync
        // must leave the persisted selection intact in SQLite across quit.
        let second = super::Workspace::persisted_restore_test_fixture(&state_root, base_snapshot());
        let pending = second
            .saved_session_restore()
            .expect("saved session loaded on relaunch");
        let mut restore = Some(super::SessionRestoreUi::Expired(
            pending.into_expired(workspace::RestoreExpiryReason::MissingReads),
        ));
        let mut diagnostic = None;
        let mut empty_snapshot = second.snapshot();
        super::synchronize_session_restore_on_render(
            &second,
            &mut restore,
            &mut diagnostic,
            &mut empty_snapshot,
        );
        assert!(matches!(restore, Some(super::SessionRestoreUi::Expired(_))));
        second.close();

        let third = super::Workspace::persisted_restore_test_fixture(&state_root, base_snapshot());
        let reloaded = third
            .saved_session_restore()
            .expect("expired restore must survive render sync and quit");
        assert_eq!(
            (reloaded.host_id(), reloaded.session()),
            ("ssh:studio", "agent")
        );

        // Dismissing while local discovery is in an Error state must still clear
        // the saved row immediately so the next launch starts clean.
        third.set_test_content(WorkspaceContent::Error {
            message: "WSL discovery unavailable".to_owned(),
        });
        let mut restore = Some(super::SessionRestoreUi::Expired(
            reloaded.into_expired(workspace::RestoreExpiryReason::Failed),
        ));
        assert!(super::dismiss_session_restore_state(&third, &mut restore));
        assert!(restore.is_none());
        let mut error_snapshot = third.snapshot();
        super::synchronize_session_restore_on_render(
            &third,
            &mut restore,
            &mut diagnostic,
            &mut error_snapshot,
        );
        third.close();

        let fourth = super::Workspace::persisted_restore_test_fixture(&state_root, base_snapshot());
        assert!(
            fourth.saved_session_restore().is_none(),
            "dismissed restore must stay cleared even when discovery was in Error"
        );
        fourth.close();
        let _ = std::fs::remove_dir_all(&state_root);
    }

    #[test]
    fn rex_pre_layout_restore_stays_attaching_and_expires_on_error() {
        let studio = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        );
        let rex_sel = SessionSelection::rex("ssh:studio", "studio", "session:alpha");
        let ws = super::Workspace::preview(workspace::WorkspaceSnapshot::shell(
            workspace::Appearance::default(),
            vec![studio],
        ));
        ws.select_host("ssh:studio").expect("select studio");
        let pending = workspace::PendingSessionRestore::for_selection(&rex_sel)
            .expect("restorable rex selection");
        let mut restore = Some(super::SessionRestoreUi::Attaching(
            ws.begin_attaching_restore(ws.retry_pending_restore(&pending), rex_sel.clone()),
        ));
        let mut diagnostic = None;

        // While waiting for the first Rex layout, restore stays Attaching.
        let mut waiting_snapshot = ws
            .snapshot()
            .with_rex_window(Some(rex_test_snapshot(&rex_sel, false, None)));
        assert!(!super::reconcile_restore_state_for_snapshot(
            &ws,
            &mut restore,
            &mut diagnostic,
            &mut waiting_snapshot,
            true,
        ));
        assert!(matches!(
            restore,
            Some(super::SessionRestoreUi::Attaching(_))
        ));

        // If Rex errors before providing a layout, transition out of Attaching
        // into Expired(Failed) bound to the post-detach navigation generation.
        let mut errored_snapshot = ws.snapshot().with_rex_window(Some(rex_test_snapshot(
            &rex_sel,
            false,
            Some("Rex did not send a session layout.".to_owned()),
        )));
        assert!(super::reconcile_restore_state_for_snapshot(
            &ws,
            &mut restore,
            &mut diagnostic,
            &mut errored_snapshot,
            true,
        ));
        assert_eq!(
            diagnostic.as_deref(),
            Some("Rex did not send a session layout.")
        );
        assert!(matches!(
            restore,
            Some(super::SessionRestoreUi::Expired(ref expired))
                if expired.reason() == workspace::RestoreExpiryReason::Failed
        ));
        if let Some(super::SessionRestoreUi::Expired(mut expired)) = restore {
            assert!(
                ws.expired_restore_is_current(&mut expired),
                "expired Rex restore must remain bound to the post-detach navigation generation"
            );
        }

        // Once Rex delivers a live view without error, Attaching clears cleanly.
        let mut restore = Some(super::SessionRestoreUi::Attaching(
            ws.begin_attaching_restore(ws.retry_pending_restore(&pending), rex_sel.clone()),
        ));
        let mut live_snapshot = ws
            .snapshot()
            .with_rex_window(Some(rex_test_snapshot(&rex_sel, true, None)));
        assert!(super::reconcile_restore_state_for_snapshot(
            &ws,
            &mut restore,
            &mut diagnostic,
            &mut live_snapshot,
            true,
        ));
        assert!(restore.is_none());
        ws.close();
    }

    #[test]
    fn render_sync_checks_host_and_navigation_guards_before_accepting_completion() {
        let studio = HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        );
        let build = HostItem::ssh(
            "ssh:build",
            "Build",
            "build",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        );
        let rex_sel = SessionSelection::rex("ssh:studio", "studio", "session:alpha");
        let ws = super::Workspace::preview(workspace::WorkspaceSnapshot::shell(
            workspace::Appearance::default(),
            vec![studio, build],
        ));
        ws.select_host("ssh:studio").expect("select studio");
        let pending = workspace::PendingSessionRestore::for_selection(&rex_sel)
            .expect("restorable rex selection");
        let mut diagnostic = None;

        // 1) Host switch supersedes an Attaching restore even if a Terminal snapshot
        //    arrives on the same frame, detaching while navigation generation matches.
        let mut restore = Some(super::SessionRestoreUi::Attaching(
            ws.begin_attaching_restore(ws.retry_pending_restore(&pending), rex_sel.clone()),
        ));
        let surface = std::sync::Arc::new(surface::SurfaceStore::new(
            surface::SurfaceFrame::blank(1, surface::GridSize::new(80, 24).expect("grid size")),
        ));
        ws.set_test_content(WorkspaceContent::Terminal {
            host_id: "ssh:studio".to_owned(),
            endpoint: "studio".to_owned(),
            session: "session:alpha".to_owned(),
            kind: workspace::SessionKind::Rex,
            presentation_id: 1,
            surface: std::sync::Arc::clone(&surface),
        });
        ws.select_host("ssh:build").expect("switch to build host");
        let mut switched_snapshot = ws.snapshot();
        super::synchronize_session_restore_on_render(
            &ws,
            &mut restore,
            &mut diagnostic,
            &mut switched_snapshot,
        );
        assert!(restore.is_none());
        assert!(
            !matches!(ws.snapshot().content(), WorkspaceContent::Terminal { .. }),
            "host switch must detach stale terminal even if it opened before the next poll"
        );

        // 2) Newer user navigation supersedes an Attaching restore WITHOUT detaching.
        ws.select_host("ssh:studio").expect("reselect studio");
        let mut restore = Some(super::SessionRestoreUi::Attaching(
            ws.begin_attaching_restore(ws.retry_pending_restore(&pending), rex_sel),
        ));
        let _newer_nav = ws.test_begin_navigation();
        ws.set_test_content(WorkspaceContent::Terminal {
            host_id: "ssh:build".to_owned(),
            endpoint: "build".to_owned(),
            session: "manual".to_owned(),
            kind: workspace::SessionKind::Tmux,
            presentation_id: 2,
            surface,
        });
        let mut newer_snapshot = ws.snapshot();
        super::synchronize_session_restore_on_render(
            &ws,
            &mut restore,
            &mut diagnostic,
            &mut newer_snapshot,
        );
        assert!(restore.is_none());
        assert!(
            matches!(
                ws.snapshot().content(),
                WorkspaceContent::Terminal {
                    presentation_id: 2,
                    ..
                }
            ),
            "newer user navigation must not be detached by superseded restore"
        );
        ws.close();
    }

    #[cfg(target_os = "linux")]
    fn headless_root_view_for_test(
        workspace: super::Workspace,
        cx: &mut gpui::Context<super::RootView>,
    ) -> super::RootView {
        let appearance = workspace.snapshot().appearance().clone();
        let session_restore = workspace
            .saved_session_restore()
            .map(super::SessionRestoreUi::Pending);
        super::RootView {
            status: model::PortStatus::new("linux"),
            workspace,
            focus: cx.focus_handle(),
            create_focus: cx.focus_handle(),
            project_focus: cx.focus_handle(),
            settings_focus: cx.focus_handle(),
            palette_focus: cx.focus_handle(),
            pane_find_focus: cx.focus_handle(),
            pane_find: super::pane_find::Controller::default(),
            palette: None,
            observed_keyboard: None,
            keyboard_bindings: Vec::new(),
            hooks_focus: cx.focus_handle(),
            host_settings_scroll: gpui::ScrollHandle::new(),
            ssh_prompt_focus: cx.focus_handle(),
            kill_focus: cx.focus_handle(),
            quit_focus: cx.focus_handle(),
            diagnostic: None,
            terminal_notice: super::TransientNotice::default(),
            observed_presentation_id: None,
            observed_revision: u64::MAX,
            observed_surface_generation: u64::MAX,
            observed_surface_identity: None,
            paint_cache: super::SurfacePaintCache::default(),
            rex_paint: std::collections::HashMap::new(),
            rex_dimensions: (800.0, 600.0),
            rex_close: None,
            rex_rename: None,
            rex_tab_menu: None,
            saved_tmux_dismiss: None,
            quit_confirmation: super::QuitConfirmationState::Idle,
            resize_after_open: false,
            session_restore,
            rex_drag: None,
            terminal_metrics: super::TerminalMetrics {
                cell_width: 8.0,
                line_height: 18.0,
            },
            measured_font: (appearance.font_family().to_owned(), appearance.font_size()),
            pending_input: std::collections::VecDeque::new(),
            pending_input_bytes: 0,
            input_refusal: super::InputRefusal::default(),
            wheel_remainder: 0.0,
            keyboard: super::TerminalKeyboard::default(),
            pointer: super::TerminalPointer::default(),
            links: super::terminal_links::TerminalLinks::default(),
            sidebar_visible: true,
            collapsed_hosts: std::collections::HashSet::new(),
            sidebar_menu: None,
            sidebar_menu_selected: None,
            sidebar_menu_focus: cx.focus_handle(),
            sidebar_preview_revision: 0,
            new_session: None,
            renaming_session: None,
            project_dialog: None,
            kwt_trust_notice: None,
            kwt_trust_focus: cx.focus_handle(),
            directory_browser: super::kwt_directories::BrowserState::default(),
            directory_menu: None,
            settings_dialog: None,
            cached_monospace_fonts: None,
            ssh_prompts: std::collections::VecDeque::new(),
            pending_worktree_navigation: None,
            session_action_menu: None,
            t3: super::t3_ui::T3UiState::default(),
            t3_finder_focus: cx.focus_handle(),
            t3_new_thread_focus: cx.focus_handle(),
            t3_menu_focus: cx.focus_handle(),
            restore_focus: false,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn root_view_synchronize_render_state_preserves_expired_restore_and_dismiss_clears_it() {
        fn make_workspace(root: &std::path::Path) -> super::Workspace {
            let studio = HostItem::ssh(
                "ssh:studio",
                "Studio",
                "studio",
                HostConnectionState::Ready,
                Vec::new(),
                None,
            );
            super::Workspace::persisted_restore_test_fixture(
                root,
                workspace::WorkspaceSnapshot::shell(workspace::Appearance::default(), vec![studio]),
            )
        }

        let state_root = unique_ui_test_state_dir("root-view-expired");
        let saved = SessionSelection::herdr("ssh:studio", "studio", "agent");

        let seed = make_workspace(&state_root);
        seed.remember_open_session(Some(&saved));
        seed.close();

        let state_root_for_app = state_root.clone();
        gpui_platform::headless().run(move |cx: &mut gpui::App| {
            use gpui::AppContext as _;
            let ws = make_workspace(&state_root_for_app);
            let entity = cx.new(|cx| headless_root_view_for_test(ws, cx));
            entity.update(cx, |view, _cx| {
                let Some(super::SessionRestoreUi::Pending(pending)) = view.session_restore.take()
                else {
                    panic!("expected saved pending restore on launch");
                };
                view.session_restore = Some(super::SessionRestoreUi::Expired(
                    pending.into_expired(workspace::RestoreExpiryReason::TimedOut),
                ));
                let mut snapshot = view.workspace.snapshot();
                view.synchronize_render_state(&mut snapshot);
                assert!(matches!(
                    view.session_restore,
                    Some(super::SessionRestoreUi::Expired(_))
                ));
            });

            // Reopen a fresh workspace handle against the same SQLite store:
            // the saved selection must still be intact after render sync.
            let verify_preserved = make_workspace(&state_root_for_app);
            let preserved = verify_preserved
                .saved_session_restore()
                .expect("RootView::synchronize_render_state must preserve Expired selection");
            assert_eq!(
                (preserved.host_id(), preserved.session()),
                ("ssh:studio", "agent")
            );
            verify_preserved.close();

            // Dismissing on an Error snapshot must clear the persisted selection.
            entity.update(cx, |view, cx| {
                view.workspace.set_test_content(WorkspaceContent::Error {
                    message: "Discovery unavailable".to_owned(),
                });
                view.dismiss_session_restore(cx);
                assert!(view.session_restore.is_none());
            });
            // Schedule quit on the foreground executor so calloop stops on its
            // first tick after `Application::headless().run` enters the loop.
            cx.spawn(async |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });

        let after_dismiss = make_workspace(&state_root);
        assert!(
            after_dismiss.saved_session_restore().is_none(),
            "RootView::dismiss_session_restore must clear the persisted row"
        );
        after_dismiss.close();
        let _ = std::fs::remove_dir_all(&state_root);
    }

    #[test]
    fn framed_terminal_geometry_aligns_grid_and_pointer_edges() {
        let (x, y, width, height) =
            super::single_terminal_content_rect(1280.0, 800.0, APP_NAVIGATION_WIDTH);
        let (origin_x, origin_y) = super::terminal_content_origin(APP_NAVIGATION_WIDTH, None);
        assert!((x - origin_x).abs() < f32::EPSILON);
        assert!((y - origin_y).abs() < f32::EPSILON);
        // 1280 - 264 (sidebar) - 8 (right inset) - 2 (frame border) - 28 (X padding) = 978
        // 800 - 42 (title bar) - 8 (bottom inset) - 2 (frame border) - 24 (Y padding) = 724
        assert!((x - 279.0).abs() < f32::EPSILON);
        assert!((y - 55.0).abs() < f32::EPSILON);
        assert!((width - 978.0).abs() < f32::EPSILON);
        assert!((height - 724.0).abs() < f32::EPSILON);

        let (cols, rows) = super::terminal_grid_size(width, height, 8.0, 18.0);
        assert_eq!((cols, rows), (122, 40));
        let size = GridSize::new(cols, rows).expect("valid framed grid");
        // Padding outside the content rectangle never maps to a cell.
        assert_eq!(
            terminal_cell_at_with_offset(x - 1.0, y + 1.0, x, y, 8.0, 18.0, size),
            None
        );
        assert_eq!(
            terminal_cell_at_with_offset(x + 1.0, y - 1.0, x, y, 8.0, 18.0, size),
            None
        );
        // Top-left and bottom-right cells hit cleanly inside the padded frame,
        // and pointers in the trailing right/bottom padding map to None.
        assert_eq!(
            terminal_cell_at_with_offset(x + 0.5, y + 0.5, x, y, 8.0, 18.0, size),
            Some((0, 0))
        );
        assert_eq!(
            terminal_cell_at_with_offset(x + 121.5 * 8.0, y + 39.5 * 18.0, x, y, 8.0, 18.0, size),
            Some((121, 39))
        );
        assert_eq!(
            terminal_cell_at_with_offset(x + 122.0 * 8.0, y + 39.5 * 18.0, x, y, 8.0, 18.0, size),
            None
        );
        assert_eq!(
            terminal_cell_at_with_offset(x + 121.5 * 8.0, y + 40.0 * 18.0, x, y, 8.0, 18.0, size),
            None
        );
    }

    #[test]
    fn host_landing_counts_rex_and_herdr_core_sessions() {
        let empty = HostItem::ssh(
            "ssh:box",
            "Box",
            "box.example",
            HostConnectionState::Ready,
            Vec::new(),
            None,
        );
        assert_eq!(super::host_landing_text(&empty), "No sessions available.");

        let with_rex = empty.clone().with_rex_sessions(vec![workspace::RexSession {
            id: "session:work".to_owned(),
            title: "work".to_owned(),
            raw_label: "work".to_owned(),
            detail: "1 win".to_owned(),
            window_ids: vec!["win:1".to_owned()],
        }]);
        assert_eq!(
            super::host_landing_text(&with_rex),
            "Choose a session to open its terminal."
        );

        let with_herdr_core = empty.with_herdr_core_rows(vec![workspace::HerdrCoreRow {
            address: "tab:1".to_owned(),
            title: "Atlas / shell".to_owned(),
            detail: None,
            is_tab: true,
        }]);
        assert_eq!(
            super::host_landing_text(&with_herdr_core),
            "Choose a session to open its terminal."
        );
    }

    #[test]
    fn title_bar_layout_keeps_window_controls_visible_at_narrow_widths() {
        use super::{TitleBarLeftMode, TitleBarSearchMode};

        let keycaps =
            super::keycap_badges_width(&["Ctrl".to_owned(), "Shift".to_owned(), "P".to_owned()]);
        for width in [480.0_f32, 600.0, 640.0, 780.0, 900.0, 1280.0] {
            for sidebar_aligned in [false, true] {
                for has_update in [false, true] {
                    let layout =
                        super::title_bar_layout(width, sidebar_aligned, has_update, keycaps);
                    let left_w = match layout.left {
                        TitleBarLeftMode::AlignedToSidebar => super::TITLEBAR_SIDEBAR_LEFT_WIDTH,
                        TitleBarLeftMode::CompactBrand => super::TITLEBAR_COMPACT_BRAND_WIDTH,
                        TitleBarLeftMode::ToggleOnly => super::TITLEBAR_TOGGLE_ONLY_WIDTH,
                    };
                    let search_w = match layout.search {
                        TitleBarSearchMode::FullWithKeycaps => {
                            super::TITLEBAR_SEARCH_LABEL_WIDTH + keycaps
                        }
                        TitleBarSearchMode::LabelOnly => super::TITLEBAR_SEARCH_LABEL_WIDTH,
                        TitleBarSearchMode::IconOnly => super::TITLEBAR_SEARCH_ICON_WIDTH,
                    };
                    let update_w = if has_update {
                        super::TITLEBAR_UPDATE_PILL_WIDTH
                    } else {
                        0.0
                    };
                    let consumed = super::TITLEBAR_LEFT_PADDING
                        + left_w
                        + search_w
                        + update_w
                        + super::TITLEBAR_SETTINGS_WIDTH
                        + super::TITLEBAR_DIVIDER_WIDTH
                        + super::TITLEBAR_WINDOW_CONTROLS_WIDTH;
                    assert!(
                        consumed <= width,
                        "title bar overflow at width={width}, sidebar={sidebar_aligned}, update={has_update}: consumed={consumed} ({layout:?})"
                    );
                }
            }
        }

        // Standard desktop width keeps sidebar alignment and full shortcut keycaps.
        let wide = super::title_bar_layout(1280.0, true, true, keycaps);
        assert_eq!(wide.left, TitleBarLeftMode::AlignedToSidebar);
        assert_eq!(wide.search, TitleBarSearchMode::FullWithKeycaps);

        // At 600 px with sidebar and Update notice, left shrinks so window controls stay onscreen.
        let narrow_with_update = super::title_bar_layout(600.0, true, true, keycaps);
        assert_eq!(narrow_with_update.left, TitleBarLeftMode::CompactBrand);
        assert_ne!(
            narrow_with_update.search,
            TitleBarSearchMode::FullWithKeycaps
        );
    }

    #[test]
    fn keycap_tokens_split_configured_shortcuts_including_plus() {
        let palette = workspace::KeyChord::parse("ctrl+shift+p").expect("palette chord");
        assert_eq!(super::keycap_tokens(&palette), vec!["Ctrl", "Shift", "P"]);
        let plus = workspace::KeyChord::parse("ctrl+plus").expect("plus chord");
        assert_eq!(super::keycap_tokens(&plus), vec!["Ctrl", "+"]);
    }

    #[test]
    fn window_close_confirms_only_for_last_unconfirmed_window_when_enabled() {
        use super::QuitConfirmationState;
        assert!(super::should_confirm_window_close(
            true,
            true,
            QuitConfirmationState::Idle
        ));
        assert!(super::should_confirm_window_close(
            true,
            true,
            QuitConfirmationState::Prompting {
                confirm_focused: false
            }
        ));
        assert!(!super::should_confirm_window_close(
            true,
            false,
            QuitConfirmationState::Idle
        ));
        assert!(!super::should_confirm_window_close(
            false,
            true,
            QuitConfirmationState::Idle
        ));
        assert!(!super::should_confirm_window_close(
            true,
            true,
            QuitConfirmationState::Confirmed
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn quit_dismiss_restores_focus_to_topmost_open_dialog() {
        gpui_platform::headless().run(move |cx: &mut gpui::App| {
            use gpui::AppContext as _;
            let ws = super::Workspace::preview(workspace::WorkspaceSnapshot::shell(
                workspace::Appearance::default(),
                Vec::new(),
            ));
            let entity = cx.new(|cx| headless_root_view_for_test(ws, cx));
            entity.update(cx, |view, _cx| {
                assert_eq!(view.focus_handle_after_quit_dismiss(), view.focus);

                view.new_session = Some(super::NewSessionDraft {
                    host_id: "local".to_owned(),
                    endpoint: "Local".to_owned(),
                    kind: super::NewSessionKind::Tmux,
                    name: String::new(),
                });
                assert_eq!(view.focus_handle_after_quit_dismiss(), view.create_focus);

                view.project_dialog = Some(super::ProjectDialog::Add {
                    host_id: "local".to_owned(),
                    endpoint: "Local".to_owned(),
                    kind: super::AddProjectKind::Project,
                    path: String::new(),
                    picked_path: false,
                    operation_id: None,
                    submitting: false,
                    error: None,
                });
                assert_eq!(view.focus_handle_after_quit_dismiss(), view.project_focus);

                view.saved_tmux_dismiss = Some(super::PendingSavedTmuxDismiss {
                    host_id: "local".to_owned(),
                    host_name: "Local".to_owned(),
                    entry_id: "entry-1".to_owned(),
                    session_name: "work".to_owned(),
                    confirm_focused: false,
                });
                assert_eq!(view.focus_handle_after_quit_dismiss(), view.kill_focus);

                view.saved_tmux_dismiss = None;
                view.project_dialog = None;
                view.new_session = None;
                assert_eq!(view.focus_handle_after_quit_dismiss(), view.focus);
            });
            cx.spawn(async |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}
