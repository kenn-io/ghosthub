//! Application workflow and capability boundary for GPUI.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, RwLock, TryLockError, Weak};
use std::thread;
use std::time::{Duration, Instant};

pub use config::{
    AgentPreferences, CursorStyle, ExeAccountIdentity, ExeTagFilter, KeyChord, KeyboardPreferences,
    ShortcutAction, SidebarT3ThreadVisibility, T3AppearanceColorScheme, T3AppearancePreferences,
    T3ChatWidth, T3CodePreferences, T3DesktopClientSettingsReader, T3DiffColorScheme, T3DiffLayout,
    T3ResolvedAppearancePayload, TerminalTheme,
};
use config::{ApplicationConfig, Roots, SshHostSettings, TerminalAppearance};
use host::{
    AdmissionAttacher, AttachTerm, CancellationToken, CommandRunner, HerdrCoreInventory,
    HerdrInventory, HostError, HostSnapshot, KwtInventory, KwtPullRequestImportRequest,
    KwtSshExecutable, LiveSessionTarget, LocalConfig, LocalExecutable, LocalHost,
    RemoteSessionInventory, RemoteTmuxConfig, RemoteTmuxHost, RemoteTmuxSnapshot, SshExecutable,
    SshLeasePrompt, SshPromptKind, SshTarget, StdCommandRunner, WslExecutable, ZellijInventory,
};
pub use host::{
    AgentHookAction, AgentHookStatus, ForeignAgentHook, KwtPullRequestState, KwtTmuxAttachMode,
    KwtWorktreePullRequest, PaneSplitDirection, SavedTmuxSession, SavedTmuxSocket,
    TmuxRestoreEntry, TmuxRestorePane, TmuxRestoreReport,
};
pub use input::{KeyEvent, KeyInput, Modifiers, MouseAction, MouseButton, MouseInput, NamedKey};
use model::DiagnosticKind;
use session::HerdrLaunchTarget;
pub use session::{
    AgentActivity, AgentState, HerdrLifecycleAction, HerdrSessionName, HerdrSessionNameError,
    HerdrSessionState, SessionName, SessionNameError, ZellijSessionName, ZellijSessionNameError,
};
use surface::{CursorShape, GridSize, PixelSize, Rgb, SurfaceStore};
use terminal::{
    ClipboardPolicy, ClipboardReadRequest as TerminalClipboardRead, ClipboardTarget, DefaultColors,
    TerminalEvent, TerminalStartup, TerminalWorker, WorkerError,
};

mod agent_attention;
mod agent_hooks;
pub use agent_hooks::{AgentHookOverviewPhase, needs_install as agent_hooks_need_install};
mod ended_session;
mod file_preview;
mod integrations;
pub use integrations::{ExeAccountDraft, ExeAccountStatus};
mod last_session;
mod local_settings;
pub use local_settings::{LocalSettingsDraft, WslSettingsDraft};
mod window_state;
pub use file_preview::{TerminalFilePreview, TerminalFilePreviewState, TerminalLinkAction};
pub use host::{
    DEFAULT_MAXIMUM_FILE_BYTES, FetchedPreviewFile, FilePreviewFailure, FilePreviewFailureReason,
    TerminalGridPoint,
};
pub use last_session::{
    AttachingSessionRestore, ExpiredSessionRestore, PendingSessionRestore, RestoreExpiryReason,
    RestoreStep,
};
pub use model::link_policy::{FileBase, FileTarget, LinkDecision, LinkHost, LinkKind, Refusal};
pub use window_state::WindowFrame;
mod font_zoom;
mod herdr_tab;
mod image_paste;
mod keyboard;
mod kwt_directory;
mod pane_find;
mod pane_split;
pub use font_zoom::TerminalFontZoom;
pub use pane_find::{PaneFindDirection, PaneFindResult};
mod pump;
mod remote_attention;
mod remote_herdr;
mod remote_kwt;
mod rex;
mod saved_sessions;
pub use host::herdr_core::Row as HerdrCoreRow;
pub use host::rex::Session as RexSession;
pub use host::t3::{
    T3DiscoveryResult, T3PreparedEndpoint, T3SessionCookie, T3SessionCookieStore, T3ViewLease,
    T3WatchlistStore,
};
pub use model::t3::{
    T3HostCatalog, T3ModelSelection, T3NavigationAction, T3ProjectSummary, T3ServerSearchHit,
    T3ServerSearchResult, T3ThreadFinderItem, T3ThreadFinderModel, T3ThreadFinderSection,
    T3ThreadNavigationPolicy, T3ThreadSelection, T3ThreadSummary, WatchedT3Thread,
};
pub use rex::{
    PANE_HEADER_HEIGHT, RexDivider, RexPaneSnapshot, RexRect, RexWindowSnapshot, RexWindowTab,
    WINDOW_TAB_STRIP_HEIGHT,
};
pub use t3::t3_host_key;
mod remote_recovery;
mod remote_workspace;
mod remote_zellij;
mod runtime;
mod scene;
mod session_rename;
mod sidebar;
mod t3;
mod update;

pub use host::rex::Direction as RexDirection;
pub use host::update::{UpdatePackage, UpdatePackageFormat};
pub use host::{
    KwtConfigTrust, KwtDirectoryEntry, KwtDirectoryListing, normalize_posix_path,
    posix_path_contains,
};
pub use session_rename::{SessionRenameRequest, can_rename_session};
pub use sidebar::session_order_id;
pub use t3::project_sidebar_t3_threads;
pub use update::{AppUpdateState, UpdateOffer};

pub use config::{BackendLabel, SidebarPreferences, SidebarRowHeight, SidebarSort};

use pump::start_event_pump;
#[cfg(test)]
use runtime::reserve_refresh;
use runtime::{
    Runtime, SceneId, ZellijKillKey, ZellijKillReservation, ZellijKillState, begin_snapshot_write,
    cadence_fallback_scene, cancel_refresh, cancel_scene_remote_attachments,
    cancel_superseded_remote_constructive_navigation, capture_kwt_worktree_removal_context,
    capture_remote_herdr_attach_request, capture_remote_herdr_core_attach_request,
    capture_remote_herdr_create_request, capture_remote_herdr_restart_request,
    capture_remote_tmux_attach_request, capture_remote_tmux_create_request,
    capture_remote_zellij_attach_request, capture_remote_zellij_create_request,
    clear_pending_remote_constructive, clear_remote_attachment_registration,
    clear_remote_constructive_registration, current_inventory_session_name,
    equivalent_tmux_presentation_key, finish_herdr_launch, finish_herdr_lifecycle_state,
    finish_pending_creation, for_each_scene, herdr_operation_pending_for_selection,
    invalidate_kwt_inventory, live_scenes, next_operation_id, next_presentation_id, next_scene_id,
    pending_remote_constructive_snapshot, publish_herdr_lifecycle_uncertain, publish_refresh,
    read_scene_revision_consistent, recapture_remote_herdr_attach_request,
    recapture_remote_herdr_core_attach_request, recapture_remote_herdr_create_request,
    recapture_remote_tmux_attach_request, recapture_remote_tmux_create_request,
    recapture_remote_zellij_attach_request, recapture_remote_zellij_create_request,
    reconcile_herdr_lifecycle_fences, refresh_is_in_flight, register_remote_attachment,
    register_remote_constructive, register_scene, release_zellij_kill,
    remember_pending_kwt_creation, remote_constructive_is_current, remote_host_for_connection,
    remove_killed_zellij_session, require_current_kwt_selection, require_host_session_actions,
    reserve_constructive_inventory, reserve_refresh_if_current, reserve_zellij_kill, scene_by_id,
    set_herdr_core_inventory, set_herdr_inventory, set_remote_herdr_launch_pending,
    set_remote_host_snapshot, set_remote_host_state, set_zellij_inventory,
    settle_remote_constructive_task, unregister_scene, with_current_remote_constructive,
    zellij_kill_is_current,
};
#[cfg(test)]
use scene::begin_refresh;
use scene::{
    NavigationFence, Scene, activate_retained_presentation, attach_scene, begin_refresh_if_current,
    begin_scene_navigation, bump_scene_revision, cancel_owned_kwt_listing, cancel_pending_paste,
    capture_attach_request, capture_create_request, capture_herdr_create_request,
    capture_herdr_lifecycle, capture_herdr_restart_request, capture_kill_request,
    capture_kwt_removal_authority, capture_kwt_worktree_request, capture_zellij_create_request,
    clear_pending_paste, clear_terminal_notice, detach_scene_locked, drop_matching_confirmations,
    drop_matching_kill_confirmations, expire_refresh, fail_refresh_start, fail_retained_retry,
    failed_attachment_context, fallback_owns_request, finish_kwt_project_mutation,
    finish_kwt_worktree_operation, invalidate_pending_herdr_lifecycle, invalidate_pending_kill,
    invalidate_pending_kill_with_intent, join_runtime, lock_live_navigation, presentation_is_open,
    publish_discovered_host, publish_herdr_lifecycle_response, publish_pending_kill,
    publish_remote_connection, publish_remote_worker_with_host,
    publish_restored_retained_presentation, publish_terminfo_retry_boundary,
    purge_queued_clipboard_writes, reconcile_herdr_lifecycle_inventory,
    reconcile_presentation_session_names, reconcile_remote_presentations,
    reinsert_retained_presentation, release_scene, reopen_closed_retained_presentation,
    request_ssh_prompt, reserve_kwt_project_mutation, reserve_kwt_worktree_operation,
    restore_attach_fallback, restore_attach_fallback_locked,
    restore_inventory_after_creation_failure, restore_pending_kwt_removal,
    restore_scene_inventory_state, retire_clipboard_writes, run_attach, run_attach_over_remote,
    run_create, run_herdr_create, run_kwt_project_mutation, run_kwt_worktree_operation,
    run_remote_herdr_attach, run_remote_herdr_core_attach, run_remote_herdr_create,
    run_remote_tmux_attach, run_remote_tmux_create, run_remote_zellij_attach,
    run_remote_zellij_create, run_retained_retry, run_zellij_create, schedule_inventory_refresh,
    schedule_kwt_refresh, set_local_host_unavailable, set_scene_state, set_terminal_notice,
    start_initial_kwt_refresh, start_kwt_refresh, take_pending_kwt_removal,
};

const REDUCED_COLOR_NOTICE: &str =
    "Using TERM=xterm because xterm-256color terminfo is unavailable on this host";
const TMUX_CREATE_DISCOVERY_ATTEMPTS: usize = 5;
const TMUX_CREATE_DISCOVERY_DELAY: Duration = Duration::from_millis(40);
const HERDR_STARTUP_BACKOFF: [Duration; 8] = [
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
    Duration::from_secs(1),
    Duration::from_secs(1),
    Duration::from_secs(1),
];
const WORKTREE_CLIENT_STARTUP_BACKOFF: [Duration; 10] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(3),
    Duration::from_secs(3),
];
const CREATE_IDENTITY_TIMEOUT: Duration = Duration::from_secs(5);
const SSH_PROMPT_TIMEOUT: Duration = Duration::from_mins(5);
const CREATE_IDENTITY_MIN_COLUMNS: usize = 120;
const INVENTORY_REFRESH_INTERVAL: Duration = Duration::from_secs(10);
const EVENT_PUMP_INTERVAL: Duration = Duration::from_millis(33);
const KWT_REFRESH_INTERVAL: Duration = Duration::from_mins(1);
const KWT_REFRESH_BUDGET: Duration = Duration::from_secs(30);
const PENDING_KWT_CREATION_REFRESH_LIMIT: u8 = 3;
const PENDING_KWT_CREATION_LIFETIME: Duration = Duration::from_mins(3);

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // Independent terminal preferences.
pub struct Appearance {
    theme: TerminalTheme,
    font_family: String,
    font_size: u16,
    background: u32,
    foreground: u32,
    cursor_style: CursorStyle,
    allow_shell_integration_cursor: bool,
    hide_mouse_while_typing: bool,
    copy_on_select: bool,
    allow_remote_clipboard_write: bool,
    confirm_before_quitting: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // Independent terminal preferences.
pub struct TerminalSettingsDraft {
    pub cursor_style: CursorStyle,
    pub allow_shell_integration_cursor: bool,
    pub hide_mouse_while_typing: bool,
    pub copy_on_select: bool,
    pub allow_remote_clipboard_write: bool,
    pub confirm_before_quitting: bool,
}

impl From<&TerminalAppearance> for TerminalSettingsDraft {
    fn from(value: &TerminalAppearance) -> Self {
        Self {
            cursor_style: value.cursor_style(),
            allow_shell_integration_cursor: value.allow_shell_integration_cursor(),
            hide_mouse_while_typing: value.hide_mouse_while_typing(),
            copy_on_select: value.copy_on_select(),
            allow_remote_clipboard_write: value.allow_remote_clipboard_write(),
            confirm_before_quitting: value.confirm_before_quitting(),
        }
    }
}

impl From<&Appearance> for TerminalSettingsDraft {
    fn from(value: &Appearance) -> Self {
        Self {
            cursor_style: value.cursor_style(),
            allow_shell_integration_cursor: value.allow_shell_integration_cursor(),
            hide_mouse_while_typing: value.hide_mouse_while_typing(),
            copy_on_select: value.copy_on_select(),
            allow_remote_clipboard_write: value.allow_remote_clipboard_write(),
            confirm_before_quitting: value.confirm_before_quitting(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppearanceSettingsDraft {
    pub theme: TerminalTheme,
    pub font_family: String,
    pub font_size: String,
    pub background: String,
    pub foreground: String,
}

impl From<&TerminalAppearance> for AppearanceSettingsDraft {
    fn from(value: &TerminalAppearance) -> Self {
        Self {
            theme: value.theme(),
            font_family: value.font_family().to_owned(),
            font_size: value.font_size().to_string(),
            background: format!("#{:06x}", value.background()),
            foreground: format!("#{:06x}", value.foreground()),
        }
    }
}

impl From<&Appearance> for AppearanceSettingsDraft {
    fn from(value: &Appearance) -> Self {
        Self {
            theme: value.theme(),
            font_family: value.font_family().to_owned(),
            font_size: value.font_size().to_string(),
            background: format!("#{:06x}", value.background()),
            foreground: format!("#{:06x}", value.foreground()),
        }
    }
}

impl Appearance {
    #[must_use]
    pub const fn theme(&self) -> TerminalTheme {
        self.theme
    }

    #[must_use]
    pub fn font_family(&self) -> &str {
        &self.font_family
    }

    #[must_use]
    pub const fn font_size(&self) -> u16 {
        self.font_size
    }

    #[must_use]
    pub const fn background(&self) -> u32 {
        self.background
    }

    #[must_use]
    pub const fn foreground(&self) -> u32 {
        self.foreground
    }

    #[must_use]
    pub const fn cursor_style(&self) -> CursorStyle {
        self.cursor_style
    }

    #[must_use]
    pub const fn allow_shell_integration_cursor(&self) -> bool {
        self.allow_shell_integration_cursor
    }

    #[must_use]
    pub const fn hide_mouse_while_typing(&self) -> bool {
        self.hide_mouse_while_typing
    }

    #[must_use]
    pub const fn copy_on_select(&self) -> bool {
        self.copy_on_select
    }

    #[must_use]
    pub const fn allow_remote_clipboard_write(&self) -> bool {
        self.allow_remote_clipboard_write
    }

    #[must_use]
    pub const fn confirm_before_quitting(&self) -> bool {
        self.confirm_before_quitting
    }
}

impl From<TerminalAppearance> for Appearance {
    fn from(value: TerminalAppearance) -> Self {
        Self {
            theme: value.theme(),
            font_family: value.font_family().to_owned(),
            font_size: value.font_size(),
            background: value.background(),
            foreground: value.foreground(),
            cursor_style: value.cursor_style(),
            allow_shell_integration_cursor: value.allow_shell_integration_cursor(),
            hide_mouse_while_typing: value.hide_mouse_while_typing(),
            copy_on_select: value.copy_on_select(),
            allow_remote_clipboard_write: value.allow_remote_clipboard_write(),
            confirm_before_quitting: value.confirm_before_quitting(),
        }
    }
}

impl Default for Appearance {
    fn default() -> Self {
        TerminalAppearance::default().into()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionItem {
    name: String,
    attached_clients: u32,
    agent_activity: Option<session::AgentActivity>,
}

impl SessionItem {
    #[must_use]
    pub fn new(name: impl Into<String>, attached_clients: u32) -> Self {
        Self {
            name: name.into(),
            attached_clients,
            agent_activity: None,
        }
    }

    #[must_use]
    pub fn with_agent_activity(mut self, activity: AgentActivity) -> Self {
        self.agent_activity = Some(activity);
        self
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub const fn attached_clients(&self) -> u32 {
        self.attached_clients
    }

    #[must_use]
    pub fn from_discovered(session: &session::DiscoveredSession) -> Self {
        Self {
            name: session.name().to_owned(),
            attached_clients: session.attached_clients(),
            agent_activity: session.agent_activity().cloned(),
        }
    }

    #[must_use]
    pub const fn agent_activity(&self) -> Option<&session::AgentActivity> {
        self.agent_activity.as_ref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionSelection {
    host_id: String,
    endpoint: String,
    session: String,
    kind: SessionKind,
    tmux_socket_name: Option<String>,
    tmux_attach_mode: Option<host::KwtTmuxAttachMode>,
    worktree_path: Option<String>,
    worktree_generation: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionKind {
    Tmux,
    Herdr,
    HerdrCore,
    Zellij,
    Rex,
}

impl SessionSelection {
    fn remote_tmux_server(&self) -> Result<host::RemoteTmuxServer, WorkspaceError> {
        if self.tmux_attach_mode() != Some(host::KwtTmuxAttachMode::Protected) {
            match self.tmux_socket_name() {
                None => return Ok(host::RemoteTmuxServer::Default),
                Some("kwt") => return Ok(host::RemoteTmuxServer::Kwt),
                Some(_) => {}
            }
        }
        Err(WorkspaceError::new(
            "Protected workspaces and custom remote tmux sockets cannot be opened yet",
        ))
    }

    fn remote_client(&self) -> Self {
        if self.tmux_attach_mode() == Some(host::KwtTmuxAttachMode::Protected) {
            return self.clone();
        }
        let mut selection = self.clone();
        selection.tmux_attach_mode = None;
        selection.worktree_path = None;
        selection.worktree_generation = None;
        selection
    }

    fn for_kind(
        host_id: impl Into<String>,
        endpoint: impl Into<String>,
        session: impl Into<String>,
        kind: SessionKind,
    ) -> Self {
        match kind {
            SessionKind::Tmux => Self::new(host_id, endpoint, session),
            SessionKind::Herdr => Self::herdr(host_id, endpoint, session),
            SessionKind::HerdrCore => Self::herdr_core(host_id, endpoint, session),
            SessionKind::Zellij => Self::zellij(host_id, endpoint, session),
            SessionKind::Rex => Self::rex(host_id, endpoint, session),
        }
    }

    #[must_use]
    pub fn new(
        host_id: impl Into<String>,
        endpoint: impl Into<String>,
        session: impl Into<String>,
    ) -> Self {
        Self {
            host_id: host_id.into(),
            endpoint: endpoint.into(),
            session: session.into(),
            kind: SessionKind::Tmux,
            tmux_socket_name: None,
            tmux_attach_mode: None,
            worktree_path: None,
            worktree_generation: None,
        }
    }

    #[must_use]
    pub fn kwt_workspace(
        host_id: impl Into<String>,
        endpoint: impl Into<String>,
        session: impl Into<String>,
        tmux_attach_mode: host::KwtTmuxAttachMode,
        socket_name: Option<String>,
        path: impl Into<String>,
        generation: Option<String>,
    ) -> Self {
        Self {
            host_id: host_id.into(),
            endpoint: endpoint.into(),
            session: session.into(),
            kind: SessionKind::Tmux,
            tmux_socket_name: socket_name,
            tmux_attach_mode: Some(tmux_attach_mode),
            worktree_path: Some(path.into()),
            worktree_generation: generation,
        }
    }

    #[must_use]
    pub fn herdr(
        host_id: impl Into<String>,
        endpoint: impl Into<String>,
        session: impl Into<String>,
    ) -> Self {
        Self {
            host_id: host_id.into(),
            endpoint: endpoint.into(),
            session: session.into(),
            kind: SessionKind::Herdr,
            tmux_socket_name: None,
            tmux_attach_mode: None,
            worktree_path: None,
            worktree_generation: None,
        }
    }

    #[must_use]
    pub fn herdr_core(
        host_id: impl Into<String>,
        endpoint: impl Into<String>,
        address: impl Into<String>,
    ) -> Self {
        let mut selection = Self::new(host_id, endpoint, address);
        selection.kind = SessionKind::HerdrCore;
        selection
    }

    #[must_use]
    pub fn rex(
        host_id: impl Into<String>,
        endpoint: impl Into<String>,
        window: impl Into<String>,
    ) -> Self {
        let mut selection = Self::new(host_id, endpoint, window);
        selection.kind = SessionKind::Rex;
        selection
    }

    #[must_use]
    pub fn zellij(
        host_id: impl Into<String>,
        endpoint: impl Into<String>,
        session: impl Into<String>,
    ) -> Self {
        Self {
            host_id: host_id.into(),
            endpoint: endpoint.into(),
            session: session.into(),
            kind: SessionKind::Zellij,
            tmux_socket_name: None,
            tmux_attach_mode: None,
            worktree_path: None,
            worktree_generation: None,
        }
    }

    #[must_use]
    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    #[must_use]
    pub fn session(&self) -> &str {
        &self.session
    }

    #[must_use]
    pub const fn kind(&self) -> SessionKind {
        self.kind
    }

    #[must_use]
    pub fn tmux_socket_name(&self) -> Option<&str> {
        self.tmux_socket_name.as_deref()
    }

    #[must_use]
    pub const fn tmux_attach_mode(&self) -> Option<host::KwtTmuxAttachMode> {
        self.tmux_attach_mode
    }

    #[must_use]
    pub fn worktree_path(&self) -> Option<&str> {
        self.worktree_path.as_deref()
    }

    #[must_use]
    pub fn worktree_generation(&self) -> Option<&str> {
        self.worktree_generation.as_deref()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostConnectionState {
    Disconnected,
    Connecting,
    Ready,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RefreshPresentation {
    Connecting,
    PreserveReady,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostDiagnostic {
    kind: DiagnosticKind,
    message: String,
}

impl HostDiagnostic {
    #[must_use]
    pub fn new(kind: DiagnosticKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    #[must_use]
    pub const fn kind(&self) -> DiagnosticKind {
        self.kind
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

#[allow(clippy::struct_excessive_bools)] // Independent per-backend availability.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostItem {
    id: String,
    name: String,
    endpoint: String,
    route_identity: Option<String>,
    connection_generation: Option<u64>,
    socket_directory: Option<String>,
    connection: HostConnectionState,
    sessions: Vec<SessionItem>,
    diagnostic: Option<HostDiagnostic>,
    tmux_available: bool,
    tmux_diagnostic: Option<HostDiagnostic>,
    herdr_available: bool,
    /// This host's Herdr can split the focused pane (0.8.0+).
    herdr_pane_split: bool,
    herdr_sessions: Vec<HerdrSessionItem>,
    herdr_diagnostic: Option<HostDiagnostic>,
    herdr_core_available: bool,
    herdr_core_rows: Vec<HerdrCoreRow>,
    herdr_core_diagnostic: Option<HostDiagnostic>,
    zellij_available: bool,
    zellij_sessions: Vec<SessionItem>,
    zellij_diagnostic: Option<HostDiagnostic>,
    projects: Vec<ProjectItem>,
    directory_workspaces: Vec<DirectoryWorkspaceItem>,
    kwt_state: KwtState,
    kwt_diagnostic: Option<HostDiagnostic>,
    kwt_tmux_diagnostic: Option<HostDiagnostic>,
    kwt_sessions: Vec<SessionItem>,
    rex_sessions: Vec<host::rex::Session>,
    rex_helper: Option<String>,
    rex_diagnostic: Option<HostDiagnostic>,
    saved_tmux_sessions: Vec<host::SavedTmuxSession>,
    t3_available: bool,
    t3_environment_id: Option<String>,
    t3_server_origin: Option<String>,
    t3_threads: Vec<T3ThreadSummary>,
    t3_projects: Vec<T3ProjectSummary>,
    t3_diagnostic: Option<HostDiagnostic>,
    /// How many tmux inventory reads of this host have finished, whether
    /// they listed sessions or failed.
    inventory_reads: u64,
    /// How many KWT project/worktree inventory reads of this host have
    /// finished, whether they listed projects or failed.
    kwt_inventory_reads: u64,
    /// How many Rex session inventory reads of this host have finished,
    /// whether they listed sessions or failed.
    rex_inventory_reads: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KwtState {
    Uninitialized,
    Unavailable,
    Ready,
    Refreshing { available: bool },
    Mutating,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectItem {
    repository: String,
    name: String,
    path: String,
    registration_fingerprint: String,
    config_trust: Option<host::KwtConfigTrust>,
    worktrees: Vec<WorktreeItem>,
}

impl ProjectItem {
    #[must_use]
    pub fn new(
        repository: impl Into<String>,
        name: impl Into<String>,
        path: impl Into<String>,
        registration_fingerprint: impl Into<String>,
        worktrees: Vec<WorktreeItem>,
    ) -> Self {
        Self {
            repository: repository.into(),
            name: name.into(),
            path: path.into(),
            registration_fingerprint: registration_fingerprint.into(),
            config_trust: None,
            worktrees,
        }
    }

    #[must_use]
    pub const fn with_config_trust(mut self, trust: Option<host::KwtConfigTrust>) -> Self {
        self.config_trust = trust;
        self
    }

    #[must_use]
    pub const fn config_trust(&self) -> Option<host::KwtConfigTrust> {
        self.config_trust
    }

    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub fn registration_fingerprint(&self) -> &str {
        &self.registration_fingerprint
    }

    #[must_use]
    pub fn worktrees(&self) -> &[WorktreeItem] {
        &self.worktrees
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorktreeItem {
    path: String,
    branch: String,
    is_main: bool,
    generation: Option<String>,
    session_name: String,
    tmux_socket_name: Option<String>,
    tmux_attach_mode: host::KwtTmuxAttachMode,
    session_available: bool,
    pull_request: Option<Box<host::KwtWorktreePullRequest>>,
}

impl WorktreeItem {
    #[must_use]
    pub fn new(
        path: impl Into<String>,
        branch: impl Into<String>,
        is_main: bool,
        generation: Option<String>,
        session_name: impl Into<String>,
        tmux_endpoint: (Option<String>, host::KwtTmuxAttachMode),
        session_available: bool,
    ) -> Self {
        let (tmux_socket_name, tmux_attach_mode) = tmux_endpoint;
        Self {
            path: path.into(),
            branch: branch.into(),
            is_main,
            generation,
            session_name: session_name.into(),
            tmux_socket_name,
            tmux_attach_mode,
            session_available,
            pull_request: None,
        }
    }

    #[must_use]
    pub fn with_pull_request(mut self, pull_request: host::KwtWorktreePullRequest) -> Self {
        self.pull_request = Some(Box::new(pull_request));
        self
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub fn branch(&self) -> &str {
        &self.branch
    }

    #[must_use]
    pub const fn is_main(&self) -> bool {
        self.is_main
    }

    #[must_use]
    pub fn generation(&self) -> Option<&str> {
        self.generation.as_deref()
    }

    #[must_use]
    pub fn session_name(&self) -> &str {
        &self.session_name
    }

    #[must_use]
    pub fn tmux_socket_name(&self) -> Option<&str> {
        self.tmux_socket_name.as_deref()
    }

    #[must_use]
    pub const fn tmux_attach_mode(&self) -> host::KwtTmuxAttachMode {
        self.tmux_attach_mode
    }

    #[must_use]
    pub const fn session_available(&self) -> bool {
        self.session_available
    }

    #[must_use]
    pub fn linked_pull_request_number(&self) -> Option<u64> {
        self.pull_request.as_deref().map(|pr| pr.number)
    }

    #[must_use]
    pub fn pull_request_title(&self) -> Option<&str> {
        self.pull_request.as_deref().map(|pr| pr.title.as_str())
    }

    #[must_use]
    pub fn pull_request_state(&self) -> Option<host::KwtPullRequestState> {
        self.pull_request.as_deref().and_then(|pr| pr.state)
    }

    #[must_use]
    pub fn pull_request_url(&self) -> Option<&str> {
        self.pull_request.as_deref().map(|pr| pr.url.as_str())
    }

    #[must_use]
    pub fn pull_request(&self) -> Option<&host::KwtWorktreePullRequest> {
        self.pull_request.as_deref()
    }

    pub(crate) fn annotate_pull_request(&mut self, pull_request: &host::KwtPullRequest) {
        self.pull_request = Some(Box::new(host::KwtWorktreePullRequest::from_pull_request(
            pull_request,
        )));
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectoryWorkspaceItem {
    name: String,
    path: String,
    session_name: String,
    tmux_socket_name: Option<String>,
    tmux_attach_mode: host::KwtTmuxAttachMode,
    session_available: bool,
    config_trust: Option<host::KwtConfigTrust>,
}

impl DirectoryWorkspaceItem {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        path: impl Into<String>,
        session_name: impl Into<String>,
        tmux_endpoint: (Option<String>, host::KwtTmuxAttachMode),
        session_available: bool,
    ) -> Self {
        let (tmux_socket_name, tmux_attach_mode) = tmux_endpoint;
        Self {
            name: name.into(),
            path: path.into(),
            session_name: session_name.into(),
            tmux_socket_name,
            tmux_attach_mode,
            session_available,
            config_trust: None,
        }
    }

    #[must_use]
    pub const fn with_config_trust(mut self, trust: Option<host::KwtConfigTrust>) -> Self {
        self.config_trust = trust;
        self
    }

    #[must_use]
    pub const fn config_trust(&self) -> Option<host::KwtConfigTrust> {
        self.config_trust
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub fn session_name(&self) -> &str {
        &self.session_name
    }

    #[must_use]
    pub fn tmux_socket_name(&self) -> Option<&str> {
        self.tmux_socket_name.as_deref()
    }

    #[must_use]
    pub const fn tmux_attach_mode(&self) -> host::KwtTmuxAttachMode {
        self.tmux_attach_mode
    }

    #[must_use]
    pub const fn session_available(&self) -> bool {
        self.session_available
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HerdrSessionItem {
    name: String,
    is_default: bool,
    state: HerdrSessionState,
    lifecycle_action: Option<HerdrLifecycleAction>,
    launch_pending: bool,
}

impl HerdrSessionItem {
    #[must_use]
    pub fn new(name: impl Into<String>, is_default: bool, state: HerdrSessionState) -> Self {
        Self {
            name: name.into(),
            is_default,
            state,
            lifecycle_action: None,
            launch_pending: false,
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub const fn is_default(&self) -> bool {
        self.is_default
    }

    #[must_use]
    pub const fn state(&self) -> HerdrSessionState {
        self.state
    }

    #[must_use]
    pub const fn lifecycle_action(&self) -> Option<HerdrLifecycleAction> {
        self.lifecycle_action
    }

    #[must_use]
    pub const fn launch_pending(&self) -> bool {
        self.launch_pending
    }
}

impl HostItem {
    #[must_use]
    pub fn wsl(
        endpoint: impl Into<String>,
        socket_directory: Option<String>,
        connection: HostConnectionState,
        sessions: Vec<SessionItem>,
        diagnostic: Option<HostDiagnostic>,
    ) -> Self {
        Self::local(
            &host::LocalEndpoint::Wsl {
                distro: endpoint.into(),
            },
            socket_directory,
            connection,
            sessions,
            diagnostic,
        )
    }

    fn local(
        endpoint: &host::LocalEndpoint,
        socket_directory: Option<String>,
        connection: HostConnectionState,
        sessions: Vec<SessionItem>,
        diagnostic: Option<HostDiagnostic>,
    ) -> Self {
        Self {
            id: endpoint.host_id().to_owned(),
            name: match endpoint {
                host::LocalEndpoint::Native => "Local",
                host::LocalEndpoint::Wsl { .. } => "WSL",
            }
            .to_owned(),
            endpoint: endpoint.name().to_owned(),
            route_identity: None,
            connection_generation: None,
            socket_directory,
            connection,
            sessions,
            diagnostic,
            tmux_available: true,
            tmux_diagnostic: None,
            herdr_available: false,
            herdr_pane_split: false,
            herdr_sessions: Vec::new(),
            herdr_diagnostic: None,
            herdr_core_available: false,
            herdr_core_rows: Vec::new(),
            herdr_core_diagnostic: None,
            zellij_available: false,
            zellij_sessions: Vec::new(),
            zellij_diagnostic: None,
            projects: Vec::new(),
            directory_workspaces: Vec::new(),
            kwt_state: KwtState::Uninitialized,
            kwt_diagnostic: None,
            kwt_tmux_diagnostic: None,
            kwt_sessions: Vec::new(),
            rex_sessions: Vec::new(),
            rex_helper: None,
            rex_diagnostic: None,
            saved_tmux_sessions: Vec::new(),
            t3_available: false,
            t3_environment_id: None,
            t3_server_origin: None,
            t3_threads: Vec::new(),
            t3_projects: Vec::new(),
            t3_diagnostic: None,
            inventory_reads: 0,
            kwt_inventory_reads: 0,
            rex_inventory_reads: 0,
        }
    }

    #[must_use]
    pub fn ssh(
        id: impl Into<String>,
        name: impl Into<String>,
        endpoint: impl Into<String>,
        connection: HostConnectionState,
        sessions: Vec<SessionItem>,
        diagnostic: Option<HostDiagnostic>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            endpoint: endpoint.into(),
            route_identity: None,
            connection_generation: None,
            socket_directory: None,
            connection,
            sessions,
            diagnostic,
            tmux_available: false,
            tmux_diagnostic: None,
            herdr_available: false,
            herdr_pane_split: false,
            herdr_sessions: Vec::new(),
            herdr_diagnostic: None,
            herdr_core_available: false,
            herdr_core_rows: Vec::new(),
            herdr_core_diagnostic: None,
            zellij_available: false,
            zellij_sessions: Vec::new(),
            zellij_diagnostic: None,
            projects: Vec::new(),
            directory_workspaces: Vec::new(),
            kwt_state: KwtState::Uninitialized,
            kwt_diagnostic: None,
            kwt_tmux_diagnostic: None,
            kwt_sessions: Vec::new(),
            rex_sessions: Vec::new(),
            rex_helper: None,
            rex_diagnostic: None,
            saved_tmux_sessions: Vec::new(),
            t3_available: false,
            t3_environment_id: None,
            t3_server_origin: None,
            t3_threads: Vec::new(),
            t3_projects: Vec::new(),
            t3_diagnostic: None,
            inventory_reads: 0,
            kwt_inventory_reads: 0,
            rex_inventory_reads: 0,
        }
    }

    #[must_use]
    pub fn is_ssh(&self) -> bool {
        self.id.starts_with("ssh:")
    }

    #[must_use]
    pub fn with_route_identity(mut self, route_identity: impl Into<String>) -> Self {
        self.route_identity = Some(route_identity.into());
        self
    }

    #[must_use]
    pub const fn with_connection_generation(mut self, generation: u64) -> Self {
        self.connection_generation = Some(generation);
        self
    }

    #[must_use]
    pub fn with_tmux_diagnostic(mut self, diagnostic: HostDiagnostic) -> Self {
        self.tmux_available = false;
        self.tmux_diagnostic = Some(diagnostic);
        self
    }

    #[must_use]
    pub fn with_herdr_sessions(mut self, sessions: Vec<HerdrSessionItem>) -> Self {
        self.herdr_available = true;
        self.herdr_sessions = sessions;
        self
    }

    #[must_use]
    pub fn with_herdr_diagnostic(mut self, diagnostic: HostDiagnostic) -> Self {
        self.herdr_diagnostic = Some(diagnostic);
        self
    }

    #[must_use]
    pub fn with_herdr_core_rows(mut self, rows: Vec<HerdrCoreRow>) -> Self {
        self.herdr_core_available = true;
        self.herdr_core_rows = rows;
        self
    }

    #[must_use]
    pub fn with_herdr_core_diagnostic(mut self, diagnostic: HostDiagnostic) -> Self {
        self.herdr_core_diagnostic = Some(diagnostic);
        self
    }

    #[must_use]
    pub fn with_zellij_sessions(mut self, sessions: Vec<SessionItem>) -> Self {
        self.zellij_available = true;
        self.zellij_sessions = sessions;
        self
    }

    #[must_use]
    pub fn with_zellij_diagnostic(mut self, diagnostic: HostDiagnostic) -> Self {
        self.zellij_diagnostic = Some(diagnostic);
        self
    }

    #[must_use]
    pub fn with_saved_tmux_sessions(mut self, sessions: Vec<host::SavedTmuxSession>) -> Self {
        self.saved_tmux_sessions = sessions;
        self
    }

    #[must_use]
    pub fn with_rex_sessions(mut self, sessions: Vec<RexSession>) -> Self {
        self.rex_sessions = sessions;
        self
    }

    pub(crate) fn set_t3_inventory(
        &mut self,
        available: bool,
        environment_id: Option<String>,
        server_origin: Option<String>,
        threads: Vec<T3ThreadSummary>,
        projects: Vec<T3ProjectSummary>,
        diagnostic: Option<HostDiagnostic>,
    ) {
        self.t3_available = available;
        self.t3_environment_id = environment_id;
        self.t3_server_origin = server_origin;
        self.t3_threads = threads;
        self.t3_projects = projects;
        self.t3_diagnostic = diagnostic;
    }

    #[must_use]
    pub const fn t3_available(&self) -> bool {
        self.t3_available
    }

    #[must_use]
    pub fn t3_environment_id(&self) -> Option<&str> {
        self.t3_environment_id.as_deref()
    }

    #[must_use]
    pub fn t3_server_origin(&self) -> Option<&str> {
        self.t3_server_origin.as_deref()
    }

    #[must_use]
    pub fn t3_threads(&self) -> &[T3ThreadSummary] {
        &self.t3_threads
    }

    #[must_use]
    pub fn t3_projects(&self) -> &[T3ProjectSummary] {
        &self.t3_projects
    }

    #[must_use]
    pub fn t3_diagnostic(&self) -> Option<&HostDiagnostic> {
        self.t3_diagnostic.as_ref()
    }

    #[must_use]
    pub fn sidebar_t3_threads(
        &self,
        watched: &[WatchedT3Thread],
        visibility: SidebarT3ThreadVisibility,
    ) -> Vec<T3ThreadSummary> {
        t3::project_sidebar_t3_threads(self, watched, visibility)
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Current verified SSH connection route identity for remote hosts.
    #[must_use]
    pub fn route_identity(&self) -> Option<&str> {
        self.route_identity.as_deref()
    }

    /// Monotonic lease generation for the current remote SSH connection.
    #[must_use]
    pub const fn connection_generation(&self) -> Option<u64> {
        self.connection_generation
    }

    #[must_use]
    pub fn socket_directory(&self) -> Option<&str> {
        self.socket_directory.as_deref()
    }

    #[must_use]
    pub const fn connection(&self) -> HostConnectionState {
        self.connection
    }

    /// Whether cached session inventory may authorize a new host action.
    ///
    /// Local refreshes retain their admitted local runtime and may continue to
    /// use cached inventory. SSH refreshes are a connection boundary and must
    /// finish before another action can use the replacement lease.
    #[must_use]
    pub fn accepts_session_actions(&self) -> bool {
        match self.connection {
            HostConnectionState::Ready => true,
            HostConnectionState::Connecting => !self.is_ssh(),
            HostConnectionState::Disconnected | HostConnectionState::Unavailable => false,
        }
    }

    #[must_use]
    pub fn sessions(&self) -> &[SessionItem] {
        &self.sessions
    }

    /// Live hook data is scoped to the current host and exact tmux server.
    #[must_use]
    pub fn tmux_agent_activity(&self, name: &str, socket: Option<&str>) -> Option<&AgentActivity> {
        if !self.accepts_session_actions() {
            return None;
        }
        let sessions = match socket {
            None if self.tmux_diagnostic.is_none() => &self.sessions,
            Some("kwt") if self.is_ssh() && self.kwt_tmux_diagnostic.is_none() => {
                &self.kwt_sessions
            }
            _ => return None,
        };
        sessions
            .iter()
            .find(|session| session.name() == name)?
            .agent_activity()
    }

    #[must_use]
    pub const fn diagnostic(&self) -> Option<&HostDiagnostic> {
        self.diagnostic.as_ref()
    }

    #[must_use]
    pub const fn tmux_available(&self) -> bool {
        self.tmux_available
    }

    #[must_use]
    pub const fn tmux_diagnostic(&self) -> Option<&HostDiagnostic> {
        self.tmux_diagnostic.as_ref()
    }

    #[must_use]
    pub const fn herdr_available(&self) -> bool {
        self.herdr_available
    }

    #[must_use]
    pub const fn herdr_pane_split(&self) -> bool {
        self.herdr_pane_split
    }

    #[must_use]
    pub fn herdr_sessions(&self) -> &[HerdrSessionItem] {
        &self.herdr_sessions
    }

    #[must_use]
    pub const fn herdr_diagnostic(&self) -> Option<&HostDiagnostic> {
        self.herdr_diagnostic.as_ref()
    }

    #[must_use]
    pub const fn herdr_core_available(&self) -> bool {
        self.herdr_core_available
    }

    #[must_use]
    pub fn herdr_core_rows(&self) -> &[HerdrCoreRow] {
        &self.herdr_core_rows
    }

    #[must_use]
    pub const fn herdr_core_diagnostic(&self) -> Option<&HostDiagnostic> {
        self.herdr_core_diagnostic.as_ref()
    }

    #[must_use]
    pub const fn zellij_available(&self) -> bool {
        self.zellij_available
    }

    #[must_use]
    pub fn zellij_sessions(&self) -> &[SessionItem] {
        &self.zellij_sessions
    }

    #[must_use]
    pub const fn zellij_diagnostic(&self) -> Option<&HostDiagnostic> {
        self.zellij_diagnostic.as_ref()
    }

    #[must_use]
    pub fn rex_sessions(&self) -> &[host::rex::Session] {
        &self.rex_sessions
    }

    #[must_use]
    pub fn rex_diagnostic(&self) -> Option<&HostDiagnostic> {
        self.rex_diagnostic.as_ref()
    }

    /// Raw saved tmux sessions returned by `kwt session snapshot --json`.
    #[must_use]
    pub fn saved_tmux_sessions(&self) -> &[host::SavedTmuxSession] {
        &self.saved_tmux_sessions
    }

    /// Restorable standalone saved tmux sessions on the default server (the
    /// newest per name, excluding worktrees, `name_taken`, and live names).
    #[must_use]
    pub fn restorable_saved_tmux_sessions(&self) -> Vec<host::SavedTmuxSession> {
        saved_sessions::project_restorable(self, &self.saved_tmux_sessions, None)
    }

    #[must_use]
    pub fn projects(&self) -> &[ProjectItem] {
        &self.projects
    }

    #[must_use]
    pub fn directory_workspaces(&self) -> &[DirectoryWorkspaceItem] {
        &self.directory_workspaces
    }

    #[must_use]
    pub const fn kwt_refreshing(&self) -> bool {
        matches!(
            self.kwt_state,
            KwtState::Refreshing { .. } | KwtState::Mutating
        )
    }

    #[must_use]
    pub const fn kwt_initialized(&self) -> bool {
        !matches!(self.kwt_state, KwtState::Uninitialized)
    }

    #[must_use]
    pub const fn kwt_available(&self) -> bool {
        matches!(
            self.kwt_state,
            KwtState::Ready | KwtState::Refreshing { available: true } | KwtState::Mutating
        )
    }

    #[must_use]
    pub const fn kwt_mutating(&self) -> bool {
        matches!(self.kwt_state, KwtState::Mutating)
    }

    #[must_use]
    pub fn can_add_kwt_project(&self) -> bool {
        self.connection == HostConnectionState::Ready
            && !self.kwt_mutating()
            && (self.kwt_available() || self.kwt_diagnostic.is_some())
    }

    #[must_use]
    pub fn can_remove_kwt_project(&self) -> bool {
        self.connection == HostConnectionState::Ready
            && !self.kwt_mutating()
            && self.kwt_available()
            && self.kwt_diagnostic.is_none()
    }

    #[must_use]
    pub fn kwt_diagnostic(&self) -> Option<&HostDiagnostic> {
        self.kwt_diagnostic
            .as_ref()
            .or(self.kwt_tmux_diagnostic.as_ref())
    }

    #[must_use]
    pub fn with_kwt_inventory(
        mut self,
        projects: Vec<ProjectItem>,
        directory_workspaces: Vec<DirectoryWorkspaceItem>,
    ) -> Self {
        self.projects = projects;
        self.directory_workspaces = directory_workspaces;
        self.kwt_state = KwtState::Ready;
        self
    }

    #[must_use]
    pub fn kwt_owns_tmux_session(&self, name: &str, socket: Option<&str>) -> bool {
        self.projects.iter().any(|project| {
            project.worktrees.iter().any(|worktree| {
                worktree.tmux_attach_mode == host::KwtTmuxAttachMode::Direct
                    && worktree.tmux_socket_name.as_deref() == socket
                    && worktree.session_name == name
            })
        }) || self.directory_workspaces.iter().any(|workspace| {
            workspace.tmux_attach_mode == host::KwtTmuxAttachMode::Direct
                && workspace.tmux_socket_name.as_deref() == socket
                && workspace.session_name == name
        })
    }

    #[must_use]
    pub fn kwt_owns_workspace_presentation(&self, selection: &SessionSelection) -> bool {
        let (Some(mode), Some(worktree_path)) =
            (selection.tmux_attach_mode(), selection.worktree_path())
        else {
            return false;
        };
        selection.kind() == SessionKind::Tmux
            && selection.host_id() == self.id
            && selection.endpoint() == self.endpoint
            && (self.projects.iter().any(|project| {
                project.worktrees.iter().any(|worktree| {
                    worktree.session_name == selection.session()
                        && worktree.tmux_socket_name.as_deref() == selection.tmux_socket_name()
                        && worktree.tmux_attach_mode == mode
                        && worktree.path == worktree_path
                        && worktree.generation.as_deref() == selection.worktree_generation()
                })
            }) || self.directory_workspaces.iter().any(|workspace| {
                workspace.session_name == selection.session()
                    && workspace.tmux_socket_name.as_deref() == selection.tmux_socket_name()
                    && workspace.tmux_attach_mode == mode
                    && workspace.path == worktree_path
                    && selection.worktree_generation().is_none()
            }))
    }
}

#[derive(Clone)]
pub enum WorkspaceContent {
    Shell,
    Loading,
    Ready {
        endpoint: String,
        sessions: Vec<SessionItem>,
    },
    Attaching {
        host_id: String,
        endpoint: String,
        session: String,
        kind: SessionKind,
    },
    Terminal {
        host_id: String,
        endpoint: String,
        session: String,
        kind: SessionKind,
        presentation_id: u64,
        surface: Arc<SurfaceStore>,
    },
    /// The plain tmux session this window showed ended. The window stays
    /// here until the person opens something, so it can offer the copy kwt
    /// saved of that session.
    SessionEnded {
        host_id: String,
        endpoint: String,
        session: String,
    },
    Error {
        message: String,
    },
}

#[derive(Clone)]
pub struct WorkspaceSnapshot {
    revision: u64,
    appearance: Appearance,
    content: WorkspaceContent,
    hosts: Vec<HostItem>,
    selected_host: Option<String>,
    notice: Option<WorkspaceNotice>,
    active_selection: Option<SessionSelection>,
    retained_selections: Vec<SessionSelection>,
    rex_window: Option<RexWindowSnapshot>,
    /// The active tmux attachment can verify its exact client, so
    /// client-guarded commands such as pane splits are available.
    tmux_client_guard: bool,
    local_t3: Option<Box<HostItem>>,
    t3_watched_threads: Vec<WatchedT3Thread>,
    unwatched_t3_attention_count: usize,
}

impl WorkspaceSnapshot {
    #[must_use]
    pub fn ready(
        appearance: Appearance,
        endpoint: impl Into<String>,
        sessions: Vec<SessionItem>,
    ) -> Self {
        Self {
            revision: 0,
            appearance,
            content: WorkspaceContent::Ready {
                endpoint: endpoint.into(),
                sessions,
            },
            hosts: Vec::new(),
            selected_host: None,
            notice: None,
            active_selection: None,
            retained_selections: Vec::new(),
            rex_window: None,
            tmux_client_guard: false,
            local_t3: None,
            t3_watched_threads: Vec::new(),
            unwatched_t3_attention_count: 0,
        }
    }

    #[must_use]
    pub fn shell(appearance: Appearance, hosts: Vec<HostItem>) -> Self {
        let selected_host = hosts.first().map(|host| host.id.clone());
        Self {
            revision: 0,
            appearance,
            content: WorkspaceContent::Shell,
            hosts,
            selected_host,
            notice: None,
            active_selection: None,
            retained_selections: Vec::new(),
            rex_window: None,
            tmux_client_guard: false,
            local_t3: None,
            t3_watched_threads: Vec::new(),
            unwatched_t3_attention_count: 0,
        }
    }

    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub const fn appearance(&self) -> &Appearance {
        &self.appearance
    }

    #[must_use]
    pub const fn content(&self) -> &WorkspaceContent {
        &self.content
    }

    #[must_use]
    pub fn hosts(&self) -> &[HostItem] {
        &self.hosts
    }

    /// Terminal hosts always have a sidebar group. The separate desktop
    /// discovery target only needs one when it has a server or saved threads.
    #[must_use]
    pub fn has_sidebar_hosts(&self) -> bool {
        !self.hosts.is_empty() || self.local_t3_sidebar_host().is_some()
    }

    #[must_use]
    pub fn local_t3_sidebar_host(&self) -> Option<&HostItem> {
        self.local_t3.as_deref().filter(|host| {
            host.t3_available()
                || self
                    .t3_watched_threads
                    .iter()
                    .any(|entry| entry.host_key == "local")
        })
    }

    /// The native T3 service is independent of an optional WSL terminal host.
    /// Keep it out of terminal selection, session creation and host settings.
    pub fn t3_hosts(&self) -> impl Iterator<Item = &HostItem> {
        self.local_t3
            .iter()
            .map(Box::as_ref)
            .chain(self.hosts.iter().filter(|host| host.id() != "wsl"))
    }

    #[must_use]
    pub fn selected_host(&self) -> Option<&str> {
        self.selected_host.as_deref()
    }

    #[must_use]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_ref().map(|notice| notice.message.as_str())
    }

    #[must_use]
    pub fn notice_is_transient(&self) -> bool {
        self.notice.as_ref().is_some_and(|notice| notice.transient)
    }

    #[must_use]
    pub fn retained_selections(&self) -> &[SessionSelection] {
        &self.retained_selections
    }

    #[must_use]
    pub fn rex_window(&self) -> Option<&RexWindowSnapshot> {
        self.rex_window.as_ref()
    }

    #[must_use]
    pub fn t3_watched_threads(&self) -> &[WatchedT3Thread] {
        &self.t3_watched_threads
    }

    #[must_use]
    pub const fn unwatched_t3_attention_count(&self) -> usize {
        self.unwatched_t3_attention_count
    }

    #[must_use]
    pub const fn active_selection(&self) -> Option<&SessionSelection> {
        self.active_selection.as_ref()
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn with_content(mut self, content: WorkspaceContent) -> Self {
        self.content = content;
        self
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn with_active_selection(mut self, selection: Option<SessionSelection>) -> Self {
        self.active_selection = selection;
        self
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn with_rex_window(mut self, rex_window: Option<RexWindowSnapshot>) -> Self {
        self.rex_window = rex_window;
        self
    }
}

#[derive(Clone)]
struct WorkspaceNotice {
    message: String,
    transient: bool,
}

pub struct ClipboardRead {
    inner: TerminalClipboardRead,
    /// The worker the request came from; a response outliving it is
    /// discarded rather than typed into whatever session navigation
    /// installed since.
    worker_generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SshHostDraft {
    pub name: String,
    pub hostname: String,
    pub user: String,
    pub port: String,
    pub tmux_binary: String,
    pub socket_directory: String,
    pub forward_agent: Option<bool>,
    pub compression: bool,
}

impl Default for SshHostDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            hostname: String::new(),
            user: String::new(),
            port: String::new(),
            tmux_binary: String::new(),
            socket_directory: String::new(),
            forward_agent: None,
            compression: true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfiguredSshHost {
    id: String,
    draft: SshHostDraft,
}

impl ConfiguredSshHost {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub const fn draft(&self) -> &SshHostDraft {
        &self.draft
    }
}

impl From<&SshHostSettings> for SshHostDraft {
    fn from(host: &SshHostSettings) -> Self {
        Self {
            name: host.name().to_owned(),
            hostname: host.hostname().to_owned(),
            user: host.user().unwrap_or_default().to_owned(),
            port: host
                .port()
                .map_or_else(String::new, |port| port.to_string()),
            tmux_binary: host.tmux_binary().to_owned(),
            socket_directory: host.socket_directory().unwrap_or_default().to_owned(),
            forward_agent: host.forward_agent(),
            compression: host.compression(),
        }
    }
}

#[derive(Clone)]
pub struct SshPromptRequest {
    host_id: String,
    generation: u64,
    connecting_host: bool,
    prompt: SshLeasePrompt,
    response: Arc<Mutex<Option<SyncSender<Option<String>>>>>,
}

impl SshPromptRequest {
    #[must_use]
    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub const fn kind(&self) -> SshPromptKind {
        self.prompt.kind()
    }

    #[must_use]
    pub fn message(&self) -> &str {
        self.prompt.message()
    }

    #[must_use]
    pub fn display_target(&self) -> &str {
        self.prompt.details().display_target()
    }

    #[must_use]
    pub const fn host_key(&self) -> Option<&host::SshHostKeyDetails> {
        self.prompt.details().host_key()
    }

    #[must_use]
    pub const fn sensitive(&self) -> bool {
        self.prompt.sensitive()
    }

    pub fn respond(&self, value: Option<String>) {
        if let Some(response) = self
            .response
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ignored = response.send(value);
        }
    }
}

impl ClipboardRead {
    #[must_use]
    pub fn respond(&self, text: &str) -> Vec<u8> {
        self.inner.respond(text)
    }

    /// The originating worker generation, passed back with the response.
    #[must_use]
    pub const fn worker_generation(&self) -> u64 {
        self.worker_generation
    }
}

/// Keeps automatic reconnect waiting through a created worktree's UI handoff.
/// Keep this value alive until opening finishes or the result is discarded.
pub struct KwtWorktreeOpening {
    cancellation: CancellationToken,
}

impl Drop for KwtWorktreeOpening {
    fn drop(&mut self) {
        // Events can be dropped under publication locks; cancellation must not reenter them.
        self.cancellation.cancel();
    }
}

/// Where the person was when they asked to restore one saved tmux session.
/// The restored session opens only if they have not asked for another one,
/// opened something else, or selected another host since.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SavedRestoreIntent {
    id: u64,
    navigation_generation: u64,
    selected_host: Option<String>,
    local_reconfigure_generation: Option<u64>,
}

pub enum WorkspaceEvent {
    /// kwt rebuilt the one saved tmux session this scene asked for. The view
    /// opens it while `Workspace::saved_restore_intent_is_current` holds.
    SavedTmuxSessionRestored {
        selection: SessionSelection,
        intent: SavedRestoreIntent,
    },
    /// Attach-only relaunch probed a protected PR worktree's exact tmux socket
    /// and found no running session, so nothing was created.
    ProtectedRestoreAbsent {
        selection: SessionSelection,
    },
    AgentHooksFinished {
        host_id: String,
        operation_id: u64,
        action: AgentHookAction,
        result: Result<Vec<AgentHookStatus>, String>,
    },
    SessionRenamed {
        operation_id: u64,
        selection: SessionSelection,
        name: String,
        result: Result<(), String>,
    },
    PaneFindFinished {
        presentation_id: u64,
        generation: u64,
        result: Result<PaneFindResult, String>,
    },
    ClipboardWrite {
        text: String,
        primary: bool,
    },
    ClipboardRead(ClipboardRead),
    ConfirmPaste,
    SshPrompt(SshPromptRequest),
    SshPromptDismissed {
        host_id: String,
        generation: u64,
    },
    KwtProjectMutationFinished {
        operation_id: u64,
        host_id: String,
        action: KwtProjectAction,
    },
    KwtProjectMutationFailed {
        operation_id: u64,
        host_id: String,
        action: KwtProjectAction,
        message: String,
    },
    KwtDirectoryBrowsed {
        operation_id: u64,
        host_id: String,
        endpoint: String,
        path: String,
        route_identity: Option<String>,
        /// `None` indicates the browse was cancelled (e.g. by a reconnect) before completing.
        result: Option<Result<KwtDirectoryListing, String>>,
    },
    KwtBranchesLoaded {
        operation_id: u64,
        project_path: String,
        branches: Vec<KwtBranchItem>,
    },
    KwtPullRequestsLoaded {
        operation_id: u64,
        project_path: String,
        pull_requests: Vec<KwtPullRequestItem>,
    },
    KwtWorktreeRemovalReady {
        project_path: String,
        worktree_path: String,
        authority: u64,
        session_was_running: bool,
        force_required: bool,
    },
    KwtWorktreeCreated {
        target: KwtWorktreeTarget,
        navigation_generation: u64,
        opening: Option<KwtWorktreeOpening>,
    },
    KwtWorktreeRemoved {
        operation_id: u64,
        project_path: String,
        worktree_path: String,
    },
    KwtWorktreeCreationPending {
        project_path: String,
        message: String,
        navigation_generation: u64,
    },
    KwtWorktreeCreationExpired {
        project_path: String,
        message: String,
        navigation_generation: u64,
    },
    KwtWorktreeOperationFailed {
        operation_id: u64,
        project_path: String,
        worktree_path: Option<String>,
        message: String,
    },
    /// The saved session is awaiting recovery; its current status is in the snapshot notice.
    RemoteSessionInterrupted(String),
    Error(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KwtBranchItem {
    name: String,
    source: String,
    remote: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KwtPullRequestItem {
    id: String,
    number: u64,
    url: String,
    title: String,
    author: String,
    source_branch: String,
    draft: bool,
    imported: bool,
}

impl KwtPullRequestItem {
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<String>,
        number: u64,
        url: impl Into<String>,
        title: impl Into<String>,
        author: impl Into<String>,
        source_branch: impl Into<String>,
        draft: bool,
        imported: bool,
    ) -> Self {
        Self {
            id: id.into(),
            number,
            url: url.into(),
            title: title.into(),
            author: author.into(),
            source_branch: source_branch.into(),
            draft,
            imported,
        }
    }

    fn from_host(value: &host::KwtPullRequest) -> Self {
        Self::new(
            value.id(),
            value.number(),
            value.url(),
            value.title(),
            value.author(),
            value.source_branch(),
            value.draft(),
            value.imported(),
        )
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
    #[must_use]
    pub const fn number(&self) -> u64 {
        self.number
    }
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }
    #[must_use]
    pub fn author(&self) -> &str {
        &self.author
    }
    #[must_use]
    pub fn source_branch(&self) -> &str {
        &self.source_branch
    }
    #[must_use]
    pub const fn draft(&self) -> bool {
        self.draft
    }
    #[must_use]
    pub const fn imported(&self) -> bool {
        self.imported
    }
}

impl KwtBranchItem {
    #[must_use]
    pub fn new(name: impl Into<String>, source: impl Into<String>, remote: bool) -> Self {
        Self {
            name: name.into(),
            source: source.into(),
            remote,
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub const fn is_remote(&self) -> bool {
        self.remote
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KwtWorktreeTarget {
    host_id: String,
    endpoint: String,
    repository: String,
    project_path: String,
    registration_fingerprint: String,
    worktree_path: String,
    generation: Option<String>,
    session_name: String,
    tmux_socket_name: Option<String>,
    tmux_attach_mode: host::KwtTmuxAttachMode,
}

impl KwtWorktreeTarget {
    #[must_use]
    pub fn host_id(&self) -> &str {
        &self.host_id
    }
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }
    #[must_use]
    pub fn project_path(&self) -> &str {
        &self.project_path
    }
    #[must_use]
    pub fn registration_fingerprint(&self) -> &str {
        &self.registration_fingerprint
    }
    #[must_use]
    pub fn worktree_path(&self) -> &str {
        &self.worktree_path
    }
    #[must_use]
    pub fn generation(&self) -> Option<&str> {
        self.generation.as_deref()
    }
    #[must_use]
    pub fn session_name(&self) -> &str {
        &self.session_name
    }
    #[must_use]
    pub fn tmux_socket_name(&self) -> Option<&str> {
        self.tmux_socket_name.as_deref()
    }
    #[must_use]
    pub const fn tmux_attach_mode(&self) -> host::KwtTmuxAttachMode {
        self.tmux_attach_mode
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KwtProjectAction {
    Add,
    Remove,
    AddDirectory,
    RemoveDirectory,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionKillConfirmation {
    selection: SessionSelection,
    display_title: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HerdrLifecycleConfirmation {
    selection: SessionSelection,
    action: HerdrLifecycleAction,
}

impl HerdrLifecycleConfirmation {
    #[must_use]
    pub const fn selection(&self) -> &SessionSelection {
        &self.selection
    }

    #[must_use]
    pub const fn action(&self) -> HerdrLifecycleAction {
        self.action
    }
}

impl SessionKillConfirmation {
    #[must_use]
    pub const fn selection(&self) -> &SessionSelection {
        &self.selection
    }

    #[must_use]
    pub fn display_name(&self) -> &str {
        self.display_title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| self.selection.session())
    }
}

const MAX_EVENTS_PER_DRAIN: usize = 32;
/// Per-scene inbox capacity: a few frames of backlog at the drain budget.
/// Overflow sheds the oldest entry; addressed requests are cancelled, never
/// silently discarded.
const SCENE_INBOX_LIMIT: usize = 4 * MAX_EVENTS_PER_DRAIN;
const RETAINED_EVENT_RESERVE: usize = 8;
const ACTIVE_EVENT_BUDGET: usize = MAX_EVENTS_PER_DRAIN - RETAINED_EVENT_RESERVE;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceError {
    message: String,
    backpressure: bool,
    stale_input: bool,
}

impl WorkspaceError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            backpressure: false,
            stale_input: false,
        }
    }

    fn stale_input(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            backpressure: false,
            stale_input: true,
        }
    }

    /// Whether this refusal means the input outlived its terminal — an
    /// expected race outcome the sender drops silently, never a fault that
    /// should clear queued input or surface a diagnostic.
    #[must_use]
    pub const fn is_stale_input(&self) -> bool {
        self.stale_input
    }

    fn from_worker(error: &terminal::WorkerError) -> Self {
        Self {
            message: error.to_string(),
            backpressure: error.is_backpressure(),
            stale_input: false,
        }
    }

    #[must_use]
    pub const fn is_backpressure(&self) -> bool {
        self.backpressure
    }
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for WorkspaceError {}

/// Whether a literal path (without trimming trailing spaces) is absolute in
/// either the POSIX/WSL or Windows namespace.
fn is_literal_absolute_project_path(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with(r"\\") || path.starts_with("//") {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// Whether a directory workspace path contains `$` outside a Windows-to-WSL UNC prefix.
///
/// KWT expands environment variables in stored workspace paths, so literal `$` in the
/// resolved POSIX path is unsupported. Local Windows paths using `\\wsl$\<distro>\...`
/// (or `//wsl$/<distro>/...`) strip that prefix during resolution before KWT receives them.
#[must_use]
pub fn directory_path_has_unsupported_dollar(path: &str, remote: bool) -> bool {
    let remainder = if remote {
        path
    } else {
        let bytes = path.as_bytes();
        if bytes.len() >= 7
            && (bytes.starts_with(b"\\\\") || bytes.starts_with(b"//"))
            && bytes[2..5].eq_ignore_ascii_case(b"wsl")
            && bytes[5] == b'$'
            && matches!(bytes[6], b'\\' | b'/')
        {
            &path[7..]
        } else {
            path
        }
    };
    remainder.contains('$')
}

/// Whether a user-entered project path is absolute in either the WSL or
/// Windows namespace. Windows paths are resolved inside the selected distro
/// before KWT receives them.
#[must_use]
pub fn is_absolute_project_path_input(path: &str) -> bool {
    is_literal_absolute_project_path(path.trim())
}

/// Validate the portable Git ref subset accepted by the worktree creation UI.
/// KWT and Git remain authoritative; this rejects only inputs that Git is
/// guaranteed to reject or interpret ambiguously.
#[must_use]
#[allow(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "Git's reserved .lock suffix is intentionally case-sensitive"
)]
pub fn is_valid_git_branch_name(value: &str) -> bool {
    if value.is_empty()
        || value.trim() != value
        || value.starts_with('-')
        || value == "@"
        || value.starts_with('/')
        || value.ends_with('/')
        || value.contains("//")
        || value.contains("..")
        || value.contains("@{")
        || value.ends_with('.')
        || value.ends_with(".lock")
        || value
            .chars()
            .any(|character| character.is_control() || " ~^:?*[\\".contains(character))
    {
        return false;
    }
    value.split('/').all(|component| {
        !component.is_empty()
            && !component.starts_with('.')
            && !component.ends_with('.')
            && !component.ends_with(".lock")
    })
}

fn is_canonical_kwt_generation(generation: &str) -> bool {
    generation.len() == 32 && generation.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub struct LocalHostSpec {
    config: LocalConfig,
    executable: Option<LocalExecutable>,
    diagnostic: Option<HostDiagnostic>,
}

impl LocalHostSpec {
    #[must_use]
    pub fn native(config: LocalConfig) -> Self {
        Self {
            config,
            executable: Some(LocalExecutable::Native),
            diagnostic: None,
        }
    }

    fn endpoint(&self) -> host::LocalEndpoint {
        if self
            .executable
            .as_ref()
            .is_some_and(LocalExecutable::is_native)
        {
            host::LocalEndpoint::Native
        } else {
            host::LocalEndpoint::Wsl {
                distro: self.config.distro().unwrap_or("Default distro").to_owned(),
            }
        }
    }

    #[must_use]
    pub fn available(config: LocalConfig, executable: WslExecutable) -> Self {
        Self {
            config,
            executable: Some(LocalExecutable::Wsl(executable)),
            diagnostic: None,
        }
    }

    #[must_use]
    pub fn unavailable(config: LocalConfig, error: &HostError) -> Self {
        Self {
            config,
            executable: None,
            diagnostic: Some(HostDiagnostic::new(error.kind(), error.to_string())),
        }
    }

    #[must_use]
    pub const fn is_available(&self) -> bool {
        self.executable.is_some()
    }

    fn host_item(&self) -> HostItem {
        HostItem::local(
            &self.endpoint(),
            self.config.socket_directory().map(str::to_owned),
            if self.diagnostic.is_some() {
                HostConnectionState::Unavailable
            } else {
                HostConnectionState::Disconnected
            },
            Vec::new(),
            self.diagnostic.clone(),
        )
    }
}

type SharedCommandRunner = Arc<dyn CommandRunner>;
type RuntimeHost = LocalHost<SharedCommandRunner>;
type RuntimeRemoteHost = RemoteTmuxHost<SharedCommandRunner>;

#[derive(Clone)]
pub struct RemoteHostSpec {
    config: RemoteTmuxConfig,
    controller: Option<KwtSshExecutable>,
    ssh: Option<SshExecutable>,
    diagnostic: Option<HostDiagnostic>,
}

impl RemoteHostSpec {
    #[must_use]
    pub fn available(
        config: RemoteTmuxConfig,
        controller: KwtSshExecutable,
        ssh: SshExecutable,
    ) -> Self {
        Self {
            config,
            controller: Some(controller),
            ssh: Some(ssh),
            diagnostic: None,
        }
    }

    #[must_use]
    pub fn unavailable(
        config: RemoteTmuxConfig,
        kind: DiagnosticKind,
        message: impl Into<String>,
    ) -> Self {
        Self {
            config,
            controller: None,
            ssh: None,
            diagnostic: Some(HostDiagnostic::new(kind, message)),
        }
    }

    fn host_item(&self) -> HostItem {
        HostItem::ssh(
            self.config.id(),
            self.config.name(),
            self.config.endpoint(),
            if self.diagnostic.is_some() {
                HostConnectionState::Unavailable
            } else {
                HostConnectionState::Disconnected
            },
            Vec::new(),
            self.diagnostic.clone(),
        )
    }

    fn runtime_host(
        &self,
        kwt_home: &Path,
        runner: SharedCommandRunner,
    ) -> Option<RuntimeRemoteHost> {
        Some(RemoteTmuxHost::new(
            self.config.clone(),
            self.controller.as_ref()?,
            self.ssh.as_ref()?,
            kwt_home,
            runner,
        ))
    }
}

struct RemoteHostContext {
    generation: u64,
    host: RuntimeRemoteHost,
    snapshot: RemoteTmuxSnapshot,
}

struct RemoteEntry {
    reconnect: remote_recovery::retry::Retry,
    kwt: remote_kwt::State,
    rex_refresh: Option<rex::Refresh>,
    config: RemoteTmuxConfig,
    native_host: Option<RuntimeRemoteHost>,
    context: Option<RemoteHostContext>,
    cancellation: Option<CancellationToken>,
    constructive_cancellation: Option<RemoteConstructiveState>,
    /// In-flight attach attempts against this host, at most one per scene.
    /// Supersede and cancel fences act per scene; only connection-authority
    /// changes cancel every scene's attempt at once.
    attachment_attempts: Vec<RemoteAttachmentAttempt>,
    renames: Vec<session_rename::Reservation>,
    /// Rejected lifecycle recoveries awaiting this host's in-flight reconnect.
    session_recoveries: Vec<remote_recovery::Recovery>,
    generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RemoteConstructiveTarget {
    Tmux {
        route_identity: String,
        executable: String,
        name: String,
    },
    Herdr {
        route_identity: String,
        executable: String,
        name: String,
        precondition: HerdrLaunchPrecondition,
    },
    Zellij {
        route_identity: String,
        executable: String,
        name: String,
    },
}

enum RemoteConstructiveState {
    Active {
        /// Scene that initiated the constructive operation; navigation in
        /// other scenes never cancels it.
        scene: SceneId,
        navigation_generation: u64,
        cancellation: CancellationToken,
        launched: Arc<AtomicBool>,
        target: RemoteConstructiveTarget,
    },
    PendingReconciliation(RemoteConstructiveTarget),
}

struct RemoteAttachmentAttempt {
    /// Scene that initiated the attempt; supersede and navigation fences
    /// compare against it so scenes never cancel each other's attempts.
    scene: SceneId,
    navigation_generation: u64,
    cancellation: CancellationToken,
}

struct RemoteActive {
    /// Navigation that installed or reselected this presentation.
    navigation_generation: u64,
    /// Connection that launched this client; inventory reconciliation must not advance it.
    connection_generation: u64,
    key: RemotePresentationKey,
    selection: SessionSelection,
    worker_generation: u64,
    /// Host configuration that launched this client, retained alongside its lease
    /// so image paste stays bound to the active terminal across refreshes.
    host: Option<RuntimeRemoteHost>,
    lease: host::SshLease,
    presentation_id: u64,
    term: AttachTerm,
    retainable: bool,
    identity_mismatch_marker: Option<String>,
    attached_tmux_client: Option<session::AttachedTmuxClient>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RemoteSessionIdentity {
    Tmux(session::SessionIdentity),
    KwtTmux(session::SessionIdentity),
    ProtectedWorktree {
        selection: SessionSelection,
        identity: session::SessionIdentity,
    },
    Herdr {
        name: String,
        is_default: bool,
        session_directory: String,
        socket_path: String,
    },
    HerdrCore(String),
    Zellij(String),
}

impl RemoteSessionIdentity {
    fn tmux(server: host::RemoteTmuxServer, identity: session::SessionIdentity) -> Self {
        match server {
            host::RemoteTmuxServer::Default => Self::Tmux(identity),
            host::RemoteTmuxServer::Kwt => Self::KwtTmux(identity),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RemotePresentationKey {
    host_id: String,
    endpoint: String,
    route_identity: String,
    lease_generation: u64,
    session_identity: RemoteSessionIdentity,
}

struct RemoteRetainedPresentation {
    active: RemoteActive,
    worker: TerminalWorker,
}

struct RemoteRetainedPresentations {
    entries: Vec<RemoteRetainedPresentation>,
}

struct RemoteRetainedDrain {
    emitted: Vec<WorkspaceEvent>,
    processed: usize,
    changed: bool,
}

struct RemotePublishError {
    error: WorkspaceError,
    worker: TerminalWorker,
}

struct RemotePublicationFence<'a> {
    host_id: &'a str,
    connection_generation: u64,
    snapshot: &'a RemoteTmuxSnapshot,
    cancellation: &'a CancellationToken,
}

#[derive(Clone, Copy)]
struct RemoteInventory<'a> {
    tmux: Option<&'a [session::DiscoveredSession]>,
    kwt_tmux: Option<&'a [session::DiscoveredSession]>,
    herdr: Option<&'a [session::HerdrSessionRecord]>,
    herdr_core: Option<&'a [HerdrCoreRow]>,
    zellij: Option<&'a [session::ZellijSessionRecord]>,
}

impl<'a> From<&'a RemoteTmuxSnapshot> for RemoteInventory<'a> {
    fn from(snapshot: &'a RemoteTmuxSnapshot) -> Self {
        Self {
            tmux: snapshot
                .tmux_diagnostic()
                .is_none()
                .then(|| snapshot.sessions()),
            kwt_tmux: snapshot
                .kwt_tmux_diagnostic()
                .is_none()
                .then(|| snapshot.sessions_on(host::RemoteTmuxServer::Kwt)),
            herdr: match snapshot.herdr() {
                HerdrInventory::Available { sessions, .. } => Some(sessions),
                HerdrInventory::Unavailable => Some(&[]),
                HerdrInventory::Failed(_) => None,
            },
            herdr_core: match snapshot.herdr_core() {
                HerdrCoreInventory::Available { listing, .. } => Some(&listing.rows),
                HerdrCoreInventory::Unavailable => Some(&[]),
                HerdrCoreInventory::Failed(_) => None,
            },
            zellij: match snapshot.zellij() {
                ZellijInventory::Available { sessions, .. } => Some(sessions),
                ZellijInventory::Unavailable => Some(&[]),
                ZellijInventory::Failed(_) => None,
            },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RemoteReconcile {
    Found(SessionKind, String),
    Unknown,
    Stale,
}

impl RemotePresentationKey {
    fn selection(&self, kind: SessionKind, name: impl Into<String>) -> SessionSelection {
        if let RemoteSessionIdentity::ProtectedWorktree { selection, .. } = &self.session_identity {
            return selection.clone();
        }
        let mut selection = SessionSelection::for_kind(&self.host_id, &self.endpoint, name, kind);
        if matches!(self.session_identity, RemoteSessionIdentity::KwtTmux(_)) {
            selection.tmux_socket_name = Some("kwt".to_owned());
        }
        selection
    }

    fn reconcile(
        &mut self,
        endpoint: &str,
        route_identity: &str,
        lease_generation: u64,
        inventory: Option<RemoteInventory<'_>>,
    ) -> RemoteReconcile {
        if self.endpoint != endpoint || self.route_identity != route_identity {
            return RemoteReconcile::Stale;
        }
        let Some(inventory) = inventory else {
            return RemoteReconcile::Stale;
        };
        let (kind, name) = match &self.session_identity {
            RemoteSessionIdentity::ProtectedWorktree { .. } => {
                // Ordinary server inventory says nothing about this workspace-specific server.
                // Its retained client reports exit; each new launch verifies KWT provenance.
                self.lease_generation = lease_generation;
                return RemoteReconcile::Unknown;
            }
            RemoteSessionIdentity::Tmux(identity) | RemoteSessionIdentity::KwtTmux(identity) => {
                let sessions = if matches!(self.session_identity, RemoteSessionIdentity::KwtTmux(_))
                {
                    inventory.kwt_tmux
                } else {
                    inventory.tmux
                };
                let Some(sessions) = sessions else {
                    self.lease_generation = lease_generation;
                    return RemoteReconcile::Unknown;
                };
                let Some(session) = sessions
                    .iter()
                    .find(|session| session.identity() == identity)
                else {
                    return RemoteReconcile::Stale;
                };
                (SessionKind::Tmux, session.name().to_owned())
            }
            RemoteSessionIdentity::Herdr {
                name,
                is_default,
                session_directory,
                socket_path,
            } => {
                let Some(sessions) = inventory.herdr else {
                    self.lease_generation = lease_generation;
                    return RemoteReconcile::Unknown;
                };
                let Some(session) = sessions.iter().find(|session| {
                    session.name() == name
                        && session.is_default() == *is_default
                        && session.session_directory() == session_directory
                        && session.socket_path() == socket_path
                        && session.state() == HerdrSessionState::Running
                }) else {
                    return RemoteReconcile::Stale;
                };
                (SessionKind::Herdr, session.name().to_owned())
            }
            RemoteSessionIdentity::HerdrCore(address) => {
                let Some(rows) = inventory.herdr_core else {
                    self.lease_generation = lease_generation;
                    return RemoteReconcile::Unknown;
                };
                let Some(row) = rows
                    .iter()
                    .find(|row| !row.is_tab && row.address == *address)
                else {
                    return RemoteReconcile::Stale;
                };
                (SessionKind::HerdrCore, row.address.clone())
            }
            RemoteSessionIdentity::Zellij(name) => {
                let Some(sessions) = inventory.zellij else {
                    self.lease_generation = lease_generation;
                    return RemoteReconcile::Unknown;
                };
                let Some(session) = sessions.iter().find(|session| session.name() == name) else {
                    return RemoteReconcile::Stale;
                };
                (SessionKind::Zellij, session.name().to_owned())
            }
        };
        self.lease_generation = lease_generation;
        RemoteReconcile::Found(kind, name)
    }
}

const fn retain_remote_session(kind: SessionKind) -> bool {
    matches!(kind, SessionKind::Tmux)
}

impl RemoteRetainedPresentations {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Whether any retained remote worker still needs pump service.
    fn has_workers(&self) -> bool {
        !self.entries.is_empty()
    }

    fn insert(&mut self, presentation: RemoteRetainedPresentation) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.active.key == presentation.active.key)
        {
            self.entries.remove(index);
        }
        self.entries.push(presentation);
    }

    fn take(&mut self, key: &RemotePresentationKey) -> Option<RemoteRetainedPresentation> {
        let index = self
            .entries
            .iter()
            .position(|entry| &entry.active.key == key)?;
        Some(self.entries.remove(index))
    }

    fn take_for_selection(
        &mut self,
        selection: &SessionSelection,
    ) -> Option<RemoteRetainedPresentation> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.active.selection == selection.remote_client())?;
        Some(self.entries.remove(index))
    }

    fn selections(&self) -> Vec<SessionSelection> {
        self.entries
            .iter()
            .map(|entry| entry.active.selection.clone())
            .collect()
    }

    fn remove_host(&mut self, host_id: &str) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|entry| entry.active.selection.host_id() != host_id);
        self.entries.len() != before
    }

    fn reconcile(
        &mut self,
        host_id: &str,
        endpoint: &str,
        route_identity: &str,
        lease_generation: u64,
        inventory: Option<RemoteInventory<'_>>,
    ) -> Vec<RemoteRetainedPresentation> {
        let mut stale = Vec::new();
        let mut index = 0;
        while index < self.entries.len() {
            if self.entries[index].active.key.host_id != host_id {
                index += 1;
                continue;
            }
            let resolved = self.entries[index].active.key.reconcile(
                endpoint,
                route_identity,
                lease_generation,
                inventory,
            );
            match resolved {
                RemoteReconcile::Found(kind, name) => {
                    self.entries[index].active.selection =
                        self.entries[index].active.key.selection(kind, name);
                    index += 1;
                }
                RemoteReconcile::Unknown => index += 1,
                RemoteReconcile::Stale => stale.push(self.entries.remove(index)),
            }
        }
        stale
    }

    fn drain_events(&mut self, budget: usize) -> RemoteRetainedDrain {
        let mut emitted = Vec::new();
        let mut processed = 0;
        let mut changed = false;
        let mut index = 0;
        while index < self.entries.len() && processed < budget {
            match self.entries[index].worker.try_event() {
                Ok(Some(
                    TerminalEvent::ClipboardWrite { .. } | TerminalEvent::ClipboardRead(_),
                )) => {
                    processed += 1;
                    index += 1;
                }
                Ok(Some(TerminalEvent::ConfirmPaste(id))) => {
                    processed += 1;
                    let _cancelled = self.entries[index].worker.resolve_paste(id, false);
                    index += 1;
                }
                Ok(Some(TerminalEvent::Error(error))) => {
                    processed += 1;
                    emitted.push(WorkspaceEvent::Error(error));
                    index += 1;
                }
                Ok(Some(TerminalEvent::Exited { code, output_tail })) => {
                    processed += 1;
                    changed = true;
                    let identity_mismatch_marker =
                        self.entries[index].active.identity_mismatch_marker.clone();
                    self.entries.remove(index);
                    if let Some(error) = classify_remote_terminal_exit(
                        code,
                        &output_tail,
                        identity_mismatch_marker.as_deref(),
                    ) {
                        emitted.push(WorkspaceEvent::Error(error));
                    }
                }
                Err(error) => {
                    processed += 1;
                    changed = true;
                    self.entries.remove(index);
                    emitted.push(WorkspaceEvent::Error(error.to_string()));
                }
                Ok(None) => index += 1,
            }
        }
        RemoteRetainedDrain {
            emitted,
            processed,
            changed,
        }
    }
}

struct SettingsState {
    config: ApplicationConfig,
    roots: Roots,
}

struct HostContext {
    host: RuntimeHost,
    snapshot: HostSnapshot,
}

trait LocalDiscovery: Send + Sync {
    fn discover(
        &self,
        config: LocalConfig,
        executable: LocalExecutable,
        existing_host: Option<RuntimeHost>,
        cancellation: &CancellationToken,
    ) -> Result<HostContext, HostError>;
}

struct SystemLocalDiscovery {
    runner: SharedCommandRunner,
}

impl SystemLocalDiscovery {
    fn new() -> Self {
        Self {
            runner: Arc::new(StdCommandRunner),
        }
    }
}

impl LocalDiscovery for SystemLocalDiscovery {
    fn discover(
        &self,
        config: LocalConfig,
        executable: LocalExecutable,
        existing_host: Option<RuntimeHost>,
        cancellation: &CancellationToken,
    ) -> Result<HostContext, HostError> {
        let host = existing_host.unwrap_or_else(|| {
            LocalHost::with_executable(config, Arc::clone(&self.runner), executable)
        });
        host.discover_with_cancel(&PtyAdmissionAttacher::new(), cancellation)
            .map(|snapshot| HostContext { host, snapshot })
    }
}

type RefreshTask = Box<dyn FnOnce() + Send + 'static>;

/// One pump pass; returns whether the pump should keep running.
type PumpTask = Box<dyn FnMut() -> bool + Send + 'static>;

trait RefreshRuntime: Send + Sync {
    fn spawn(&self, name: &str, task: RefreshTask) -> std::io::Result<()>;
    fn spawn_after(
        &self,
        name: &str,
        delay: Duration,
        cancellation: CancellationToken,
        task: RefreshTask,
    ) -> std::io::Result<()>;
    /// Drive the runtime event pump. The production runtime runs `tick` on
    /// a background thread every `interval` until it returns `false`; the
    /// manual test runtime records the pump and never runs it, keeping
    /// tests on the synchronous `pump_once` entry point.
    fn start_pump(&self, name: &str, interval: Duration, tick: PumpTask) -> std::io::Result<()>;
}

struct ThreadRefreshRuntime;

impl RefreshRuntime for ThreadRefreshRuntime {
    fn spawn(&self, name: &str, task: RefreshTask) -> std::io::Result<()> {
        thread::Builder::new()
            .name(name.to_owned())
            .spawn(task)
            .map(|_| ())
    }

    fn spawn_after(
        &self,
        name: &str,
        delay: Duration,
        cancellation: CancellationToken,
        task: RefreshTask,
    ) -> std::io::Result<()> {
        self.spawn(
            name,
            Box::new(move || {
                if !cancellation.wait_cancelled(delay) {
                    task();
                }
            }),
        )
    }

    fn start_pump(
        &self,
        name: &str,
        interval: Duration,
        mut tick: PumpTask,
    ) -> std::io::Result<()> {
        thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                loop {
                    thread::sleep(interval);
                    if !tick() {
                        break;
                    }
                }
            })
            .map(|_| ())
    }
}

struct Published<T> {
    value: T,
    generation: u64,
}

impl<T> Published<T> {
    const fn new(value: T, generation: u64) -> Self {
        Self { value, generation }
    }

    fn map<U>(&self, capture: impl FnOnce(&T, u64) -> U) -> U {
        capture(&self.value, self.generation)
    }
}

struct PendingPaste {
    id: u64,
    worker_generation: u64,
}

enum KillCaptureRequest {
    Tmux {
        selection: SessionSelection,
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
    },
    RemoteTmux(Box<RemoteTmuxAttachRequest>),
    RemoteZellij(Box<RemoteZellijAttachRequest>),
    RemoteRex(PendingKill),
    Zellij(PendingKill),
}

#[derive(Clone)]
struct PendingKill {
    generation: u64,
    selection: SessionSelection,
    target: KillTarget,
}

/// Target of one scene's in-flight asynchronous kill identity capture,
/// recorded before the capture task starts. A destructive mutation that
/// completes mid-capture matches the intent and advances the scene's kill
/// fence, so the capture's late publication fails its generation check
/// instead of resurrecting a dialog for a dead target.
struct KillCaptureIntent {
    generation: u64,
    selection: SessionSelection,
}

/// Target of one scene's in-flight asynchronous KWT removal identity
/// capture, with the same role as `KillCaptureIntent` for worktree
/// removals.
struct KwtRemovalCaptureIntent {
    authority: u64,
    endpoint: host::LocalEndpoint,
    repository: String,
    project_path: String,
    registration_fingerprint: String,
    worktree_path: String,
    generation: String,
}

/// Execute one reserved, confirmed Zellij kill under the operation lane.
fn run_confirmed_zellij_kill(workspace: &Workspace, pending: &PendingKill) {
    let KillTarget::Zellij {
        host,
        endpoint,
        runtime,
        executable,
        name,
        revision,
        ..
    } = &pending.target
    else {
        return;
    };
    let key = &zellij_kill_key(endpoint, runtime, name);
    let revision = *revision;
    // Rechecked under the lane: a kill of the same target completing while
    // this one was queued advanced the revision, and killing again would
    // hit a same-name replacement.
    if !zellij_kill_is_current(&workspace.scene.runtime, key, revision) {
        release_zellij_kill(&workspace.scene.runtime, key, false);
        workspace.push_operation_error(
            "the Zellij session was killed while this confirmation waited".to_owned(),
        );
        return;
    }
    let mut suppressed = Vec::new();
    let result = host.kill_zellij_session(
        endpoint,
        runtime,
        executable,
        name,
        &CancellationToken::new(),
        || {
            suppressed = workspace.close_zellij_presentations(endpoint, runtime, name);
        },
    );
    match result {
        Ok(()) => {
            workspace.finish_zellij_presentation(endpoint, runtime, name);
            // Inventory removal precedes the revision advance: a request
            // captured in between finds no session to authorize, and one
            // captured before binds the old revision and reserves stale.
            remove_killed_zellij_session(&workspace.scene.runtime, endpoint, runtime, name);
            release_zellij_kill(&workspace.scene.runtime, key, true);
        }
        Err(error) => {
            workspace.restore_suppressed_zellij_presentations(suppressed);
            release_zellij_kill(&workspace.scene.runtime, key, false);
            workspace.push_operation_error(error.to_string());
        }
    }
}

fn zellij_kill_key(
    endpoint: &host::LocalEndpoint,
    runtime: &host::LinuxRuntimeIdentity,
    name: &str,
) -> ZellijKillKey {
    (
        endpoint.name().to_owned(),
        format!(
            "{}:{}",
            runtime.kernel_boot_id(),
            runtime.init_start_ticks()
        ),
        name.to_owned(),
    )
}

#[derive(Clone)]
enum KillTarget {
    Tmux {
        host: RuntimeHost,
        target: Arc<LiveSessionTarget>,
    },
    RemoteTmux(Box<RemoteTmuxAttachRequest>),
    RemoteZellij(Box<RemoteZellijAttachRequest>),
    RemoteRex(Box<rex::RemoteRexKillTarget>),
    Zellij {
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
        executable: String,
        name: String,
        /// The reservation revision this confirmation was created against;
        /// see [`reserve_zellij_kill`].
        revision: u64,
    },
}

#[derive(Clone)]
enum PendingHerdrLifecycle {
    Local(Box<LocalHerdrLifecycle>),
    Remote(Box<remote_herdr::RemoteHerdrLifecycle>),
}

impl PendingHerdrLifecycle {
    fn generation(&self) -> u64 {
        match self {
            Self::Local(pending) => pending.generation,
            Self::Remote(pending) => pending.generation,
        }
    }

    fn operation_id(&self) -> u64 {
        match self {
            Self::Local(pending) => pending.operation_id,
            Self::Remote(pending) => pending.operation_id,
        }
    }

    fn selection(&self) -> &SessionSelection {
        match self {
            Self::Local(pending) => &pending.selection,
            Self::Remote(pending) => &pending.request.selection,
        }
    }

    fn action(&self) -> HerdrLifecycleAction {
        match self {
            Self::Local(pending) => pending.action,
            Self::Remote(pending) => pending.action,
        }
    }
}

#[derive(Clone)]
struct LocalHerdrLifecycle {
    /// Confirmation fence value from the owning scene's
    /// `herdr_lifecycle_generation`; only meaningful inside that scene.
    generation: u64,
    /// Runtime-unique id identifying this operation in the runtime-wide
    /// in-flight registry, where per-scene fence values could collide.
    operation_id: u64,
    selection: SessionSelection,
    action: HerdrLifecycleAction,
    host: RuntimeHost,
    endpoint: host::LocalEndpoint,
    runtime: host::LinuxRuntimeIdentity,
    executable: String,
    record: session::HerdrSessionRecord,
}

impl LocalHerdrLifecycle {
    fn key(&self) -> HerdrOperationKey {
        HerdrOperationKey {
            endpoint: self.endpoint.clone(),
            runtime: self.runtime.clone(),
            name: self.record.name().to_owned(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct HerdrOperationKey {
    endpoint: host::LocalEndpoint,
    runtime: host::LinuxRuntimeIdentity,
    name: String,
}

struct InFlightHerdrLifecycle {
    operation_id: u64,
    key: HerdrOperationKey,
    action: HerdrLifecycleAction,
    reconcile_after_generation: Option<u64>,
    recovery: Option<DelayedHerdrRecovery>,
}

struct DelayedHerdrRecovery {
    executable: String,
    record: session::HerdrSessionRecord,
    presentations: Vec<SuppressedHerdrPresentation>,
}

#[derive(Default)]
struct HerdrLifecycleReconciliation {
    changed: bool,
    recoveries: Vec<SuppressedHerdrPresentation>,
}

#[derive(Default)]
struct HerdrLifecycleState {
    in_flight: Vec<InFlightHerdrLifecycle>,
    launches: Vec<HerdrOperationKey>,
    remote: Vec<remote_herdr::RemoteHerdrLifecycle>,
}

impl HerdrLifecycleState {
    fn reserve_launch(&mut self, key: &HerdrOperationKey) -> bool {
        if self.launches.contains(key) || self.in_flight_action(key).is_some() {
            return false;
        }
        self.launches.push(key.clone());
        true
    }

    fn finish_launch(&mut self, key: &HerdrOperationKey) -> bool {
        let previous_len = self.launches.len();
        self.launches.retain(|candidate| candidate != key);
        self.launches.len() != previous_len
    }

    fn launch_pending(&self, key: &HerdrOperationKey) -> bool {
        self.launches.contains(key)
    }

    fn in_flight_action(&self, key: &HerdrOperationKey) -> Option<HerdrLifecycleAction> {
        self.in_flight
            .iter()
            .find(|operation| &operation.key == key)
            .map(|operation| operation.action)
    }

    fn start(&mut self, pending: &LocalHerdrLifecycle) -> bool {
        let key = pending.key();
        if self.in_flight_action(&key).is_some() {
            return false;
        }
        self.in_flight.push(InFlightHerdrLifecycle {
            operation_id: pending.operation_id,
            key,
            action: pending.action,
            reconcile_after_generation: None,
            recovery: None,
        });
        true
    }

    fn finish(&mut self, operation_id: u64) -> bool {
        let previous_len = self.in_flight.len() + self.remote.len();
        self.in_flight
            .retain(|operation| operation.operation_id != operation_id);
        self.remote
            .retain(|operation| operation.operation_id != operation_id);
        self.in_flight.len() + self.remote.len() != previous_len
    }

    fn mark_uncertain(
        &mut self,
        pending: &LocalHerdrLifecycle,
        reconcile_after_generation: u64,
        presentations: Vec<SuppressedHerdrPresentation>,
    ) -> bool {
        let Some(operation) = self
            .in_flight
            .iter_mut()
            .find(|operation| operation.operation_id == pending.operation_id)
        else {
            return false;
        };
        operation.reconcile_after_generation = Some(reconcile_after_generation);
        operation.recovery = (!presentations.is_empty()).then(|| DelayedHerdrRecovery {
            executable: pending.executable.clone(),
            record: pending.record.clone(),
            presentations,
        });
        true
    }

    fn reconcile(
        &mut self,
        snapshot: &HostSnapshot,
        publication_generation: u64,
        release_recoveries: bool,
    ) -> HerdrLifecycleReconciliation {
        let mut result = HerdrLifecycleReconciliation::default();
        let mut remaining = Vec::with_capacity(self.in_flight.len());
        for mut operation in self.in_flight.drain(..) {
            let Some(reconcile_after_generation) = operation.reconcile_after_generation else {
                remaining.push(operation);
                continue;
            };
            if publication_generation <= reconcile_after_generation {
                remaining.push(operation);
                continue;
            }
            if operation.key.endpoint != *snapshot.endpoint() {
                remaining.push(operation);
                continue;
            }
            if !matches!(snapshot.herdr(), HerdrInventory::Available { .. }) {
                remaining.push(operation);
                continue;
            }
            if operation.key.runtime != *snapshot.runtime() {
                result.changed = true;
                continue;
            }
            let recoverable = operation.recovery.as_ref().is_some_and(|recovery| {
                herdr_record_is_still_running(
                    snapshot,
                    &operation.key.endpoint,
                    &operation.key.runtime,
                    &recovery.executable,
                    &recovery.record,
                )
            });
            if recoverable && !release_recoveries {
                remaining.push(operation);
                continue;
            }
            if recoverable && let Some(recovery) = operation.recovery.take() {
                result.recoveries.extend(recovery.presentations);
            }
            result.changed = true;
        }
        self.in_flight = remaining;
        result
    }
}

fn with_herdr_launch_fence<T, E>(
    lifecycle: &Mutex<HerdrLifecycleState>,
    key: &HerdrOperationKey,
    blocked: impl FnOnce() -> E,
    launch: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let lifecycle = lifecycle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if lifecycle.in_flight_action(key).is_some() {
        return Err(blocked());
    }
    launch()
}

#[derive(Clone)]
struct AttachRequest {
    host_id: String,
    host: RuntimeHost,
    endpoint: host::LocalEndpoint,
    runtime: host::LinuxRuntimeIdentity,
    target: AttachTarget,
    attached_tmux_client: Option<session::AttachedTmuxClient>,
    exact_worktree_attach: bool,
    /// When set, protected worktree opens probe their exact tmux socket first
    /// and never create a missing session.
    attach_only: bool,
    name: String,
    inventory_generation: u64,
}

impl AttachRequest {
    fn herdr_operation_key(&self) -> Option<HerdrOperationKey> {
        (self.target.kind() == SessionKind::Herdr).then(|| HerdrOperationKey {
            endpoint: self.endpoint.clone(),
            runtime: self.runtime.clone(),
            name: self.name.clone(),
        })
    }
}

fn normalize_attached_kwt_target(
    active: &mut ActiveAttachment<AttachRequest>,
    snapshot: &HostSnapshot,
    attached_name: &str,
) -> bool {
    if !matches!(
        active.request.target,
        AttachTarget::Worktree {
            tmux_socket_name: None,
            ..
        } | AttachTarget::DirectoryWorkspace {
            tmux_socket_name: None,
            ..
        }
    ) {
        return false;
    }
    let Some(identity) = snapshot
        .sessions()
        .iter()
        .find(|session| session.name() == attached_name)
        .map(|session| session.identity().clone())
    else {
        return false;
    };
    let previous_key = active.request.presentation_key();
    active.request.target = AttachTarget::Tmux(identity);
    if let Some(fallback) = &mut active.fallback
        && fallback.target == previous_key
    {
        fallback.target = active.request.presentation_key();
    }
    true
}

fn kwt_tmux_presentation_key(
    request: &AttachRequest,
    snapshot: &HostSnapshot,
) -> Option<PresentationKey> {
    let identity = match &request.target {
        AttachTarget::Worktree {
            session_name,
            tmux_socket_name: None,
            ..
        } => snapshot
            .sessions()
            .iter()
            .find(|session| session.name() == session_name)?
            .identity()
            .clone(),
        AttachTarget::DiscoveredWorktree { identity, .. } => identity.clone(),
        _ => return None,
    };
    Some(PresentationKey {
        host_id: request.host_id.clone(),
        endpoint: request.endpoint.name().to_owned(),
        socket_directory: request.host.socket_directory().map(str::to_owned),
        runtime: request.runtime.clone(),
        target: AttachTarget::Tmux(identity),
    })
}

fn attach_target_matches_killed_tmux(
    target: &AttachTarget,
    identity: &session::SessionIdentity,
    name: Option<&str>,
    socket_name: Option<&str>,
) -> bool {
    match target {
        AttachTarget::Tmux(target_identity)
        | AttachTarget::DiscoveredWorktree {
            identity: target_identity,
            ..
        } => target_identity == identity,
        AttachTarget::Worktree {
            session_name,
            tmux_socket_name,
            ..
        } => {
            tmux_socket_name.as_deref() == socket_name
                && name.is_some_and(|name| session_name == name)
        }
        AttachTarget::DirectoryWorkspace {
            session_name,
            tmux_socket_name,
            ..
        } => {
            tmux_socket_name.as_deref() == socket_name
                && name.is_some_and(|name| session_name == name)
        }
        AttachTarget::ProtectedWorktree {
            session_name,
            tmux_socket_name,
            ..
        } => {
            name.is_some_and(|name| session_name == name)
                && socket_name.is_some_and(|socket| tmux_socket_name == socket)
        }
        AttachTarget::Herdr { .. }
        | AttachTarget::HerdrCore { .. }
        | AttachTarget::Zellij { .. } => false,
    }
}

fn request_matches_killed_tmux(
    request: &AttachRequest,
    endpoint: &host::LocalEndpoint,
    runtime: &host::LinuxRuntimeIdentity,
    identity: &session::SessionIdentity,
    name: Option<&str>,
    socket_name: Option<&str>,
) -> bool {
    request.endpoint == *endpoint
        && request.runtime == *runtime
        && attach_target_matches_killed_tmux(&request.target, identity, name, socket_name)
}

fn presentation_key_matches_killed_tmux(
    key: &PresentationKey,
    endpoint: &host::LocalEndpoint,
    runtime: &host::LinuxRuntimeIdentity,
    identity: &session::SessionIdentity,
    name: Option<&str>,
    socket_name: Option<&str>,
) -> bool {
    key.endpoint == endpoint.name()
        && key.runtime == *runtime
        && attach_target_matches_killed_tmux(&key.target, identity, name, socket_name)
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum AttachTarget {
    Tmux(session::SessionIdentity),
    Worktree {
        repository: String,
        registration_fingerprint: String,
        path: String,
        generation: String,
        session_name: String,
        tmux_socket_name: Option<String>,
    },
    DiscoveredWorktree {
        repository: String,
        registration_fingerprint: String,
        path: String,
        generation: Option<String>,
        session_name: String,
        identity: session::SessionIdentity,
    },
    DirectoryWorkspace {
        path: String,
        session_name: String,
        tmux_socket_name: Option<String>,
    },
    ProtectedWorktree {
        repository: String,
        project_path: String,
        registration_fingerprint: String,
        path: String,
        generation: String,
        session_name: String,
        tmux_socket_name: String,
    },
    Herdr {
        executable: String,
        is_default: bool,
        session_directory: String,
        socket_path: String,
    },
    HerdrCore {
        executable: String,
        address: String,
    },
    Zellij {
        executable: String,
        name: String,
    },
}

impl AttachTarget {
    fn herdr_matches(&self, record: &session::HerdrSessionRecord) -> bool {
        matches!(
            self,
            Self::Herdr {
                is_default,
                session_directory,
                socket_path,
                ..
            } if *is_default == record.is_default()
                && session_directory == record.session_directory()
                && socket_path == record.socket_path()
        )
    }

    const fn kind(&self) -> SessionKind {
        match self {
            Self::Tmux(_)
            | Self::Worktree { .. }
            | Self::DiscoveredWorktree { .. }
            | Self::DirectoryWorkspace { .. }
            | Self::ProtectedWorktree { .. } => SessionKind::Tmux,
            Self::Herdr { .. } => SessionKind::Herdr,
            Self::HerdrCore { .. } => SessionKind::HerdrCore,
            Self::Zellij { .. } => SessionKind::Zellij,
        }
    }
}

#[derive(Clone)]
struct CreateRequest {
    host_id: String,
    host: RuntimeHost,
    endpoint: host::LocalEndpoint,
    runtime: host::LinuxRuntimeIdentity,
    name: SessionName,
}

#[derive(Clone)]
struct HerdrCreateRequest {
    host_id: String,
    host: RuntimeHost,
    endpoint: host::LocalEndpoint,
    runtime: host::LinuxRuntimeIdentity,
    executable: String,
    term: AttachTerm,
    name: HerdrLaunchTarget,
    precondition: HerdrLaunchPrecondition,
}

#[derive(Clone)]
struct ZellijCreateRequest {
    host_id: String,
    host: RuntimeHost,
    endpoint: host::LocalEndpoint,
    runtime: host::LinuxRuntimeIdentity,
    executable: String,
    term: AttachTerm,
    name: ZellijSessionName,
}

#[derive(Clone)]
struct RemoteHerdrCreateRequest {
    host_id: String,
    connection_generation: u64,
    host: RuntimeRemoteHost,
    snapshot: RemoteTmuxSnapshot,
    executable: String,
    name: HerdrLaunchTarget,
    precondition: HerdrLaunchPrecondition,
}

#[derive(Clone)]
struct RemoteTmuxCreateRequest {
    host_id: String,
    connection_generation: u64,
    host: RuntimeRemoteHost,
    snapshot: RemoteTmuxSnapshot,
    executable: String,
    name: SessionName,
}

#[derive(Clone)]
struct RemoteZellijCreateRequest {
    host_id: String,
    connection_generation: u64,
    host: RuntimeRemoteHost,
    snapshot: RemoteTmuxSnapshot,
    executable: String,
    name: ZellijSessionName,
}

#[derive(Clone)]
struct RemoteZellijAttachRequest {
    host_id: String,
    connection_generation: u64,
    selection: SessionSelection,
    host: RuntimeRemoteHost,
    snapshot: RemoteTmuxSnapshot,
    executable: String,
    name: String,
    kill_revision: u64,
}

#[derive(Clone)]
struct RemoteTmuxAttachRequest {
    host_id: String,
    connection_generation: u64,
    selection: SessionSelection,
    host: RuntimeRemoteHost,
    snapshot: RemoteTmuxSnapshot,
    session: session::DiscoveredSession,
}

#[derive(Clone)]
struct RemoteHerdrAttachRequest {
    host_id: String,
    connection_generation: u64,
    selection: SessionSelection,
    host: RuntimeRemoteHost,
    snapshot: RemoteTmuxSnapshot,
    executable: String,
    session: session::HerdrSessionRecord,
}

#[derive(Clone)]
struct RemoteHerdrCoreAttachRequest {
    host_id: String,
    connection_generation: u64,
    selection: SessionSelection,
    host: RuntimeRemoteHost,
    snapshot: RemoteTmuxSnapshot,
    executable: String,
    address: String,
}

impl HerdrCreateRequest {
    fn operation_key(&self) -> HerdrOperationKey {
        HerdrOperationKey {
            endpoint: self.endpoint.clone(),
            runtime: self.runtime.clone(),
            name: self.name.as_str().to_owned(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum HerdrLaunchPrecondition {
    Absent,
    Stopped(session::HerdrSessionRecord),
}

impl HerdrLaunchPrecondition {
    const fn is_default(&self) -> bool {
        match self {
            Self::Absent => false,
            Self::Stopped(record) => record.is_default(),
        }
    }
}

impl RemoteHerdrCreateRequest {
    fn constructive_target(&self) -> RemoteConstructiveTarget {
        RemoteConstructiveTarget::Herdr {
            route_identity: self.snapshot.route_identity().to_owned(),
            executable: self.executable.clone(),
            name: self.name.as_str().to_owned(),
            precondition: self.precondition.clone(),
        }
    }
}

impl RemoteTmuxCreateRequest {
    fn constructive_target(&self) -> RemoteConstructiveTarget {
        RemoteConstructiveTarget::Tmux {
            route_identity: self.snapshot.route_identity().to_owned(),
            executable: self.executable.clone(),
            name: self.name.as_str().to_owned(),
        }
    }
}

impl RemoteZellijCreateRequest {
    fn constructive_target(&self) -> RemoteConstructiveTarget {
        RemoteConstructiveTarget::Zellij {
            route_identity: self.snapshot.route_identity().to_owned(),
            executable: self.executable.clone(),
            name: self.name.as_str().to_owned(),
        }
    }
}

struct PendingCreation {
    navigation_generation: u64,
    previous: Option<PresentationKey>,
    cancellation: CancellationToken,
    herdr_operation: Option<HerdrOperationKey>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PresentationKey {
    host_id: String,
    endpoint: String,
    socket_directory: Option<String>,
    runtime: host::LinuxRuntimeIdentity,
    target: AttachTarget,
}

struct SuppressedHerdrPresentation {
    /// The scene whose presentation was suppressed: a delayed recovery is
    /// restored only through this still-live scene — its stored navigation
    /// generation is meaningless against any other scene's — and is
    /// discarded when the owner has closed.
    scene_id: SceneId,
    active_selection: Option<SessionSelection>,
    retained: Option<ClosedRetainedPresentation>,
    /// Revoked restarting registrations of the doomed session; see
    /// [`SuppressedZellijPresentation::restarts`].
    restarts: Vec<RetainedRestart>,
    navigation_generation: u64,
}

struct SuppressedZellijPresentation {
    /// The scene whose presentation was suppressed; restoration goes only
    /// through this still-live scene, and a closed owner's suppression is
    /// dropped.
    scene_id: SceneId,
    active_selection: Option<SessionSelection>,
    retained: Option<ClosedRetainedPresentation>,
    /// Revoked restarting registrations of the doomed session: without
    /// revocation a queued retry would relaunch after the kill and attach
    /// to a same-name replacement. Restored, with fresh retries, when the
    /// kill fails.
    restarts: Vec<RetainedRestart>,
    navigation_generation: u64,
}

struct ClosedRetainedPresentation {
    key: PresentationKey,
    attachment: ActiveAttachment<AttachRequest>,
    presentation_id: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FallbackAuthority {
    presentation: PresentationKey,
    target: PresentationKey,
    navigation_generation: u64,
}

impl AttachRequest {
    fn presentation_key(&self) -> PresentationKey {
        PresentationKey {
            host_id: self.host_id.clone(),
            endpoint: self.endpoint.name().to_owned(),
            socket_directory: self.host.socket_directory().map(str::to_owned),
            runtime: self.runtime.clone(),
            target: self.target.clone(),
        }
    }

    fn selection(&self) -> SessionSelection {
        if let AttachTarget::ProtectedWorktree {
            path,
            generation,
            tmux_socket_name,
            ..
        } = &self.target
        {
            return SessionSelection::kwt_workspace(
                &self.host_id,
                self.endpoint.name(),
                &self.name,
                host::KwtTmuxAttachMode::Protected,
                Some(tmux_socket_name.clone()),
                path,
                Some(generation.clone()),
            );
        }
        if let AttachTarget::Worktree {
            path,
            generation,
            tmux_socket_name,
            ..
        } = &self.target
        {
            return SessionSelection::kwt_workspace(
                &self.host_id,
                self.endpoint.name(),
                &self.name,
                host::KwtTmuxAttachMode::Direct,
                tmux_socket_name.clone(),
                path,
                Some(generation.clone()),
            );
        }
        if let AttachTarget::DiscoveredWorktree {
            path,
            generation,
            session_name,
            ..
        } = &self.target
        {
            return SessionSelection::kwt_workspace(
                &self.host_id,
                self.endpoint.name(),
                session_name,
                host::KwtTmuxAttachMode::Direct,
                None,
                path,
                generation.clone(),
            );
        }
        if let AttachTarget::DirectoryWorkspace {
            path,
            tmux_socket_name,
            ..
        } = &self.target
        {
            return SessionSelection::kwt_workspace(
                &self.host_id,
                self.endpoint.name(),
                &self.name,
                host::KwtTmuxAttachMode::Direct,
                tmux_socket_name.clone(),
                path,
                None,
            );
        }
        SessionSelection::for_kind(
            &self.host_id,
            self.endpoint.name(),
            &self.name,
            self.target.kind(),
        )
    }
}

enum AttachFreshError {
    Host(WorkspaceError),
    SessionChanged {
        error: WorkspaceError,
        snapshot: Box<HostSnapshot>,
    },
    /// The scene closed between discovery and the fenced launch; the
    /// retry ends silently without spawning anything.
    SceneClosed,
    /// Attach-only restoration probed a protected PR worktree socket and found
    /// no running session, so `kwt pr attach` was not invoked.
    ProtectedRestoreAbsent,
}

struct ActiveAttachment<T> {
    request: T,
    term: AttachTerm,
    generation: u64,
    fallback: Option<FallbackAuthority>,
}

struct AttachmentState<T> {
    generation: u64,
    active: Option<ActiveAttachment<T>>,
}

impl<T> AttachmentState<T> {
    const fn new() -> Self {
        Self {
            generation: 0,
            active: None,
        }
    }

    #[cfg(test)]
    fn reserve(&mut self, request: T, term: AttachTerm) -> Option<u64> {
        self.reserve_with_fallback(request, term, None)
    }

    fn reserve_with_fallback(
        &mut self,
        request: T,
        term: AttachTerm,
        fallback: Option<FallbackAuthority>,
    ) -> Option<u64> {
        if self.active.is_some() {
            return None;
        }
        self.generation = self
            .generation
            .checked_add(1)
            .expect("attachment generation exhausted");
        self.active = Some(ActiveAttachment {
            request,
            term,
            generation: self.generation,
            fallback,
        });
        Some(self.generation)
    }

    fn active(&self) -> Option<&ActiveAttachment<T>> {
        self.active.as_ref()
    }

    fn active_mut(&mut self) -> Option<&mut ActiveAttachment<T>> {
        self.active.as_mut()
    }

    fn is_current(&self, generation: u64) -> bool {
        self.generation == generation
            && self
                .active
                .as_ref()
                .is_some_and(|active| active.generation == generation)
    }

    fn promote_if_current(&mut self, generation: u64, term: AttachTerm) -> bool {
        if !self.is_current(generation) {
            return false;
        }
        if let Some(active) = &mut self.active {
            active.term = term;
        }
        true
    }

    fn fallback_if_current(&self, generation: u64) -> Option<FallbackAuthority> {
        self.is_current(generation)
            .then(|| {
                self.active
                    .as_ref()
                    .and_then(|active| active.fallback.clone())
            })
            .flatten()
    }

    fn confirm_if_current(&mut self, generation: u64) -> bool {
        if !self.is_current(generation) {
            return false;
        }
        if let Some(active) = &mut self.active {
            active.fallback = None;
        }
        true
    }

    fn clear_if_current(&mut self, generation: u64) -> bool {
        if !self.is_current(generation) {
            return false;
        }
        self.invalidate();
        true
    }

    fn invalidate(&mut self) {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("attachment generation exhausted");
        self.active = None;
    }

    fn take_active(&mut self) -> Option<ActiveAttachment<T>> {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("attachment generation exhausted");
        self.active.take()
    }
}

struct WorkerState<T> {
    generation: u64,
    worker: Option<T>,
}

impl<T> WorkerState<T> {
    const fn new() -> Self {
        Self {
            generation: 0,
            worker: None,
        }
    }

    fn publish(&mut self, worker: T) -> u64 {
        self.replace(worker).0
    }

    fn replace(&mut self, worker: T) -> (u64, Option<T>) {
        self.advance_generation();
        let previous = self.worker.replace(worker);
        (self.generation, previous)
    }

    fn active(&self) -> Option<&T> {
        self.worker.as_ref()
    }

    fn active_with_generation(&self) -> Option<(&T, u64)> {
        self.worker.as_ref().map(|worker| (worker, self.generation))
    }

    fn invalidate(&mut self) -> Option<T> {
        self.advance_generation();
        self.worker.take()
    }

    fn invalidate_if_generation(&mut self, generation: u64) -> Option<T> {
        if self.generation != generation {
            return None;
        }
        self.invalidate()
    }

    const fn generation(&self) -> u64 {
        self.generation
    }

    fn advance_generation(&mut self) {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("worker generation exhausted");
    }
}

struct RetainedPresentation<T> {
    key: PresentationKey,
    selection: SessionSelection,
    attachment: ActiveAttachment<AttachRequest>,
    worker: T,
    presentation_id: u64,
}

struct RetainedRestart {
    key: PresentationKey,
    selection: SessionSelection,
    attachment: ActiveAttachment<AttachRequest>,
    presentation_id: u64,
}

struct RetainedRetry {
    key: PresentationKey,
    request: AttachRequest,
}

struct RetainedDrain {
    emitted: Vec<WorkspaceEvent>,
    retries: Vec<RetainedRetry>,
    processed: usize,
    changed: bool,
}

struct RetainedPresentations<T> {
    entries: Vec<RetainedPresentation<T>>,
    restarting: Vec<RetainedRestart>,
}

impl<T> RetainedPresentations<T> {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
            restarting: Vec::new(),
        }
    }

    /// Whether any retained worker or pending restart still needs pump
    /// service.
    fn has_workers(&self) -> bool {
        !self.entries.is_empty() || !self.restarting.is_empty()
    }

    fn insert(&mut self, presentation: RetainedPresentation<T>) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.key == presentation.key)
        {
            self.entries.remove(index);
        }
        self.entries.push(presentation);
    }

    fn take(&mut self, key: &PresentationKey) -> Option<RetainedPresentation<T>> {
        let index = self.entries.iter().position(|entry| &entry.key == key)?;
        Some(self.entries.remove(index))
    }

    fn remove_matching(&mut self, mut matches: impl FnMut(&PresentationKey) -> bool) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| !matches(&entry.key));
        let mut changed = self.entries.len() != before;
        let restart_before = self.restarting.len();
        self.restarting.retain(|entry| !matches(&entry.key));
        changed |= self.restarting.len() != restart_before;
        changed
    }

    fn take_matching(
        &mut self,
        mut matches: impl FnMut(&PresentationKey) -> bool,
    ) -> Vec<RetainedPresentation<T>> {
        let mut removed = Vec::new();
        let mut index = 0;
        while index < self.entries.len() {
            if matches(&self.entries[index].key) {
                removed.push(self.entries.remove(index));
            } else {
                index += 1;
            }
        }
        removed
    }

    fn contains(&self, key: &PresentationKey) -> bool {
        self.entries.iter().any(|entry| &entry.key == key)
            || self.restarting.iter().any(|entry| &entry.key == key)
    }

    fn has_restart(&self, key: &PresentationKey) -> bool {
        self.restarting.iter().any(|entry| &entry.key == key)
    }

    /// Revoke restarting registrations of a doomed session so a queued
    /// retry cannot relaunch after the destructive mutation; the revoked
    /// entries ride in the suppression for restoration on failure.
    fn take_restarting_matching(
        &mut self,
        mut matches: impl FnMut(&PresentationKey) -> bool,
    ) -> Vec<RetainedRestart> {
        let mut removed = Vec::new();
        let mut index = 0;
        while index < self.restarting.len() {
            if matches(&self.restarting[index].key) {
                removed.push(self.restarting.remove(index));
            } else {
                index += 1;
            }
        }
        removed
    }

    fn key_for_selection(&self, selection: &SessionSelection) -> Option<PresentationKey> {
        self.entries
            .iter()
            .find(|entry| &entry.selection == selection)
            .map(|entry| entry.key.clone())
            .or_else(|| {
                self.restarting
                    .iter()
                    .find(|entry| &entry.selection == selection)
                    .map(|entry| entry.key.clone())
            })
    }

    fn selections(&self) -> Vec<SessionSelection> {
        self.entries
            .iter()
            .map(|entry| entry.selection.clone())
            .chain(self.restarting.iter().map(|entry| entry.selection.clone()))
            .collect()
    }

    fn reconcile_session_names(
        &mut self,
        snapshot: &HostSnapshot,
        socket_directory: Option<&str>,
    ) -> bool {
        let mut changed = false;
        for presentation in &mut self.entries {
            if let Some(name) =
                refreshed_session_name(&presentation.key, snapshot, socket_directory)
                && name != presentation.attachment.request.name
            {
                name.clone_into(&mut presentation.attachment.request.name);
                presentation.selection = presentation.attachment.request.selection();
                changed = true;
            }
        }
        for presentation in &mut self.restarting {
            if let Some(name) =
                refreshed_session_name(&presentation.key, snapshot, socket_directory)
                && name != presentation.attachment.request.name
            {
                name.clone_into(&mut presentation.attachment.request.name);
                presentation.selection = presentation.attachment.request.selection();
                changed = true;
            }
        }
        changed
    }

    fn finish_restart(
        &mut self,
        key: &PresentationKey,
        worker: T,
        original_name: &str,
        resolved_request: &AttachRequest,
    ) -> bool {
        let Some(index) = self.restarting.iter().position(|entry| &entry.key == key) else {
            return false;
        };
        let mut restart = self.restarting.remove(index);
        if restart.attachment.request.name == original_name {
            restart.selection = resolved_request.selection();
            resolved_request
                .name
                .clone_into(&mut restart.attachment.request.name);
        }
        if resolved_request.attached_tmux_client.is_some() {
            restart
                .attachment
                .request
                .attached_tmux_client
                .clone_from(&resolved_request.attached_tmux_client);
        }
        self.insert(RetainedPresentation {
            key: restart.key,
            selection: restart.selection,
            attachment: restart.attachment,
            worker,
            presentation_id: restart.presentation_id,
        });
        true
    }

    fn fail_restart(&mut self, key: &PresentationKey) -> Option<RetainedRestart> {
        let index = self.restarting.iter().position(|entry| &entry.key == key)?;
        Some(self.restarting.remove(index))
    }

    fn handle_exit(
        &mut self,
        index: usize,
        code: u32,
        output_tail: &str,
        confirmed: bool,
        emitted: &mut Vec<WorkspaceEvent>,
        retries: &mut Vec<RetainedRetry>,
    ) {
        let term = self.entries[index].attachment.term;
        let (retry, diagnostic) = classify_terminal_exit_event(code, output_tail, term, confirmed);
        if retry {
            let presentation = self.entries.remove(index);
            let RetainedPresentation {
                key,
                selection,
                mut attachment,
                worker: _,
                presentation_id,
            } = presentation;
            attachment.term = AttachTerm::Xterm;
            retries.push(RetainedRetry {
                key: key.clone(),
                request: attachment.request.clone(),
            });
            self.restarting.push(RetainedRestart {
                key,
                selection,
                attachment,
                presentation_id,
            });
        } else {
            self.entries.remove(index);
            if let Some(diagnostic) = diagnostic {
                emitted.push(WorkspaceEvent::Error(diagnostic));
            }
        }
    }
}

fn refreshed_session_name(
    key: &PresentationKey,
    snapshot: &HostSnapshot,
    socket_directory: Option<&str>,
) -> Option<String> {
    (is_local_host_id(&key.host_id)
        && key.endpoint == snapshot.endpoint().name()
        && key.socket_directory.as_deref() == socket_directory
        && key.runtime == *snapshot.runtime())
    .then(|| match &key.target {
        AttachTarget::Tmux(identity) | AttachTarget::DiscoveredWorktree { identity, .. } => {
            snapshot
                .sessions()
                .iter()
                .find(|session| session.identity() == identity)
                .map(|session| session.name().to_owned())
        }
        AttachTarget::Worktree { session_name, .. }
        | AttachTarget::DirectoryWorkspace { session_name, .. }
        | AttachTarget::ProtectedWorktree { session_name, .. } => Some(session_name.clone()),
        AttachTarget::Herdr {
            executable,
            is_default,
            session_directory,
            socket_path,
        } => match snapshot.herdr() {
            HerdrInventory::Available {
                executable: current_executable,
                sessions,
                ..
            } if current_executable == executable => sessions
                .iter()
                .find(|session| {
                    session.is_default() == *is_default
                        && session.session_directory() == session_directory
                        && session.socket_path() == socket_path
                })
                .map(|session| session.name().to_owned()),
            _ => None,
        },
        AttachTarget::HerdrCore {
            executable,
            address,
        } => match snapshot.herdr_core() {
            HerdrCoreInventory::Available {
                executable: current_executable,
                listing,
            } if current_executable == executable => listing
                .rows
                .iter()
                .find(|row| !row.is_tab && row.address == *address)
                .map(|row| row.address.clone()),
            _ => None,
        },
        AttachTarget::Zellij { executable, name } => match snapshot.zellij() {
            ZellijInventory::Available {
                executable: current_executable,
                sessions,
            } if current_executable == executable => sessions
                .iter()
                .find(|session| session.name() == name)
                .map(|session| session.name().to_owned()),
            _ => None,
        },
    })
    .flatten()
}

impl RetainedPresentations<TerminalWorker> {
    fn drain_events(&mut self, budget: usize) -> RetainedDrain {
        let mut emitted = Vec::new();
        let mut retries = Vec::new();
        let mut processed = 0;
        let mut changed = false;
        let mut index = 0;
        while index < self.entries.len() && processed < budget {
            let confirmed = self.entries[index].worker.is_confirmed_live();
            match self.entries[index].worker.try_event() {
                Ok(Some(
                    TerminalEvent::ClipboardWrite { .. } | TerminalEvent::ClipboardRead(_),
                )) => {
                    processed += 1;
                    index += 1;
                }
                Ok(Some(TerminalEvent::ConfirmPaste(id))) => {
                    processed += 1;
                    let _cancelled = self.entries[index].worker.resolve_paste(id, false);
                    index += 1;
                }
                Ok(Some(TerminalEvent::Error(error))) => {
                    processed += 1;
                    emitted.push(WorkspaceEvent::Error(error));
                    index += 1;
                }
                Ok(Some(TerminalEvent::Exited { code, output_tail })) => {
                    processed += 1;
                    changed = true;
                    self.handle_exit(
                        index,
                        code,
                        &output_tail,
                        confirmed,
                        &mut emitted,
                        &mut retries,
                    );
                }
                Err(error) => {
                    processed += 1;
                    self.entries.remove(index);
                    changed = true;
                    emitted.push(WorkspaceEvent::Error(error.to_string()));
                }
                Ok(None) => index += 1,
            }
        }
        RetainedDrain {
            emitted,
            retries,
            processed,
            changed,
        }
    }
}

fn claim_terminal_exit<A, W>(
    attachment: &mut AttachmentState<A>,
    worker: &mut WorkerState<W>,
    attachment_generation: u64,
    worker_generation: u64,
    retry_term: bool,
) -> bool {
    if !attachment.is_current(attachment_generation) || worker.generation() != worker_generation {
        return false;
    }
    worker.invalidate();
    if !retry_term {
        attachment.invalidate();
    }
    true
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TerminalGeometry {
    grid: GridSize,
    pixels: PixelSize,
    sequence: u64,
}

pub(crate) struct CursorDefault(AtomicU8);

impl CursorDefault {
    pub(crate) const fn new(style: CursorStyle) -> Self {
        Self(AtomicU8::new(cursor_style_code(style)))
    }

    fn load(&self) -> CursorShape {
        match self.0.load(Ordering::Acquire) {
            0 => CursorShape::Block,
            1 => CursorShape::Bar,
            2 => CursorShape::Underline,
            _ => unreachable!("cursor default contains an invalid shape"),
        }
    }

    fn store(&self, style: CursorStyle) {
        self.0.store(cursor_style_code(style), Ordering::Release);
    }
}

const fn cursor_style_code(style: CursorStyle) -> u8 {
    match style {
        CursorStyle::Block => 0,
        CursorStyle::Bar => 1,
        CursorStyle::Underline => 2,
    }
}

pub(crate) fn publish_worker_at_latest_geometry<T, E>(
    geometry: &Mutex<TerminalGeometry>,
    workers: &Mutex<WorkerState<T>>,
    worker: T,
    initial_geometry: TerminalGeometry,
    resize: impl FnOnce(&T, TerminalGeometry) -> Result<(), E>,
    reconcile: impl FnOnce(&T),
) -> Result<u64, E> {
    let geometry = geometry
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let latest_geometry = *geometry;
    let mut workers = workers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if latest_geometry != initial_geometry {
        resize(&worker, latest_geometry)?;
    }
    let generation = workers.publish(worker);
    reconcile(
        workers
            .active()
            .expect("worker was published before reconciliation"),
    );
    Ok(generation)
}

pub(crate) fn resize_terminal_worker(
    worker: &TerminalWorker,
    geometry: TerminalGeometry,
) -> Result<(), WorkerError> {
    worker.resize_with_metadata(geometry.grid, geometry.sequence, geometry.pixels)
}

struct PtyAdmissionAttacher {
    size: GridSize,
}

impl PtyAdmissionAttacher {
    fn new() -> Self {
        Self {
            size: GridSize::new(80, 24).expect("admission grid is valid"),
        }
    }
}

impl AdmissionAttacher for PtyAdmissionAttacher {
    type Client = TerminalWorker;

    fn attach(&self, plan: &session::AdmissionPlan) -> Result<Self::Client, String> {
        TerminalWorker::admission(plan, self.size).map_err(|error| error.to_string())
    }
}

#[derive(Clone)]
pub struct Workspace {
    scene: Arc<Scene>,
}

fn optional_trimmed(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn remote_config(settings: &SshHostSettings) -> Result<RemoteTmuxConfig, WorkspaceError> {
    let target = SshTarget::new(
        settings.hostname(),
        settings.user().map(str::to_owned),
        settings.port(),
    )
    .map_err(|error| WorkspaceError::new(error.to_string()))?;
    RemoteTmuxConfig::new(
        settings.id(),
        settings.name(),
        target,
        settings.tmux_binary(),
        settings.socket_directory().map(str::to_owned),
    )
    .map(|config| {
        config.with_route_options(host::SshRouteOptions::new(
            Some(settings.compression()),
            settings.forward_agent(),
        ))
    })
    .map_err(|error| WorkspaceError::new(error.to_string()))
}

fn remote_connection_matches(left: &RemoteTmuxConfig, right: &RemoteTmuxConfig) -> bool {
    left.id() == right.id()
        && left.target() == right.target()
        && left.route_options() == right.route_options()
        && left.tmux_binary() == right.tmux_binary()
        && left.socket_directory() == right.socket_directory()
}

fn remote_constructive_target_is_present(
    snapshot: &RemoteTmuxSnapshot,
    target: &RemoteConstructiveTarget,
) -> bool {
    match target {
        RemoteConstructiveTarget::Tmux {
            route_identity,
            executable,
            name,
        } => {
            snapshot.route_identity() == route_identity
                && snapshot.tmux_binary() == Some(executable.as_str())
                && snapshot
                    .sessions()
                    .iter()
                    .any(|session| session.name() == name)
        }
        RemoteConstructiveTarget::Herdr {
            route_identity,
            executable,
            name,
            precondition,
        } => {
            snapshot.route_identity() == route_identity
                && matches!(
                    snapshot.herdr(),
                    HerdrInventory::Available {
                        executable: current_executable,
                        sessions,
                        ..
                    } if current_executable == executable
                        && sessions.iter().any(|session| {
                            herdr_launch_result_matches(precondition, name, session)
                        })
                )
        }
        RemoteConstructiveTarget::Zellij {
            route_identity,
            executable,
            name,
        } => {
            snapshot.route_identity() == route_identity
                && matches!(
                    snapshot.zellij(),
                    ZellijInventory::Available {
                        executable: current_executable,
                        sessions,
                    } if current_executable == executable
                        && sessions.iter().any(|session| session.name() == name)
                )
        }
    }
}

/// Local settings read for one discovery, and the generation they belong to.
struct LocalRefreshInput {
    config: LocalConfig,
    executable: Option<LocalExecutable>,
    reconfigure_generation: u64,
}

impl Workspace {
    #[must_use]
    pub fn startup_error(appearance: TerminalAppearance, message: impl Into<String>) -> Self {
        Self::preview(WorkspaceSnapshot {
            revision: 0,
            appearance: appearance.into(),
            content: WorkspaceContent::Error {
                message: message.into(),
            },
            hosts: Vec::new(),
            selected_host: None,
            notice: None,
            active_selection: None,
            retained_selections: Vec::new(),
            rex_window: None,
            tmux_client_guard: false,
            local_t3: None,
            t3_watched_threads: Vec::new(),
            unwatched_t3_attention_count: 0,
        })
    }

    #[must_use]
    pub fn preview(snapshot: WorkspaceSnapshot) -> Self {
        Self::preview_with_window_state(snapshot, window_state::WindowState::disabled())
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[allow(clippy::missing_panics_doc)]
    #[must_use]
    pub fn persisted_restore_test_fixture(state_root: &Path, snapshot: WorkspaceSnapshot) -> Self {
        Self::preview_with_window_state(
            snapshot,
            window_state::WindowState::under(state_root.to_str().expect("utf-8 test state root")),
        )
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn set_test_content(&self, content: WorkspaceContent) {
        set_scene_state(&self.scene, content);
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn test_begin_navigation(&self) -> u64 {
        self.begin_navigation()
    }

    fn preview_with_window_state(
        snapshot: WorkspaceSnapshot,
        window_state: window_state::WindowState,
    ) -> Self {
        let presentation_generation = match &snapshot.content {
            WorkspaceContent::Terminal {
                presentation_id, ..
            } => *presentation_id,
            _ => 0,
        };
        Self {
            scene: attach_scene(
                Arc::new(Runtime {
                    self_weak: std::sync::OnceLock::new(),
                    cursor_default: CursorDefault::new(snapshot.appearance.cursor_style()),
                    appearance: RwLock::new(snapshot.appearance),
                    host_scoped_inventory: false,
                    local_config: RwLock::new(None),
                    local_executable: Mutex::new(None),
                    hosts: RwLock::new(snapshot.hosts),
                    inventory_state: Mutex::new(snapshot.content.clone()),
                    revision: AtomicU64::new(snapshot.revision),
                    snapshot_writers: AtomicUsize::new(0),
                    remote_publication: Mutex::new(()),
                    presentation_generation: AtomicU64::new(presentation_generation),
                    operation_sequence: AtomicU64::new(0),
                    host: Mutex::new(None),
                    remote_hosts: Mutex::new(HashMap::new()),
                    rex_connections: rex::Connections::default(),
                    rex_kills: rex::KillCoordinator::default(),
                    saved_tmux_restores: Arc::new(
                        saved_sessions::SavedTmuxRestoreCoordinator::new(),
                    ),
                    t3: t3::State::disabled(),
                    remote_runner: Arc::new(StdCommandRunner),
                    remote_controller: None,
                    ssh_executable: None,
                    remote_kwt_bundles: Vec::new(),
                    settings_mutation: Mutex::new(()),
                    settings: Mutex::new(None),
                    discovery_cancel: Mutex::new(None),
                    event_drain: Mutex::new(()),
                    zellij_kills: Mutex::new(ZellijKillState::default()),
                    protected_tmux_kills: Mutex::new(HashMap::new()),
                    pump_started: AtomicBool::new(false),
                    pump_scheduling: Mutex::new(()),
                    herdr_lifecycle: Mutex::new(HerdrLifecycleState::default()),
                    session_operations: Mutex::new(()),
                    remote_constructive_in_flight: AtomicBool::new(false),
                    refresh_generation: AtomicU64::new(0),
                    local_reconfigure_generation: AtomicU64::new(0),
                    refresh_finished: AtomicU64::new(0),
                    refresh_publication: Mutex::new(()),
                    inventory_cadence_started: AtomicBool::new(false),
                    attention_polls: Mutex::new(remote_attention::Polls::default()),
                    agent_attention: Mutex::new(agent_attention::State::default()),
                    agent_hooks: Mutex::new(agent_hooks::State::default()),
                    integrations: Mutex::new(integrations::State::default()),
                    app_update: Mutex::new(update::State::default()),
                    kwt_cadence_started: AtomicBool::new(false),
                    kwt_refresh_generation: AtomicU64::new(0),
                    kwt_discovery_cancel: Mutex::new(None),
                    kwt_publication: Mutex::new(()),
                    kwt_mutation_in_flight: AtomicBool::new(false),
                    kwt_worktree_listing: Mutex::new(None),
                    kwt_directory_browses: Mutex::new(Vec::new()),
                    pending_kwt_creations: Mutex::new(Vec::new()),
                    discovery: Arc::new(SystemLocalDiscovery::new()),
                    refresh_runtime: Arc::new(ThreadRefreshRuntime),
                    scene_sequence: AtomicU64::new(0),
                    scenes: Mutex::new(Vec::new()),
                    window_state,
                    preview_cache_swept: AtomicBool::new(false),
                }),
                snapshot.content,
                snapshot.selected_host,
                snapshot.notice,
            ),
        }
    }

    /// Open an additional, independent scene over this workspace's shared
    /// runtime.
    ///
    /// The new scene observes the same hosts and inventory but keeps its own
    /// selection, content, presentations, geometry, notices, confirmations,
    /// and event queue. This is the constructor a non-GPUI client (such as
    /// the web UI) uses to join an existing runtime. Registration and the
    /// initial inventory projection are handshaked against concurrent
    /// publications, so a scene opened during a broadcast is never staler
    /// than the runtime's stored inventory.
    #[must_use]
    pub fn open_scene(&self) -> Self {
        Self {
            scene: join_runtime(Arc::clone(&self.scene.runtime)),
        }
    }

    #[must_use]
    pub fn application(appearance: TerminalAppearance, wsl: Option<LocalHostSpec>) -> Self {
        Self::application_with_services(
            appearance,
            wsl,
            Arc::new(SystemLocalDiscovery::new()),
            Arc::new(ThreadRefreshRuntime),
        )
    }

    /// Build the application workspace with disconnected configured SSH hosts.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn application_with_remote_hosts(
        appearance: TerminalAppearance,
        wsl: Option<LocalHostSpec>,
        remote_specs: Vec<RemoteHostSpec>,
        settings: ApplicationConfig,
        roots: Roots,
        controller: Option<KwtSshExecutable>,
        ssh: Option<SshExecutable>,
        remote_kwt_bundles: Vec<(host::RemoteKwtTarget, host::KwtBundle)>,
    ) -> Self {
        let (mut runtime, mut selected_host) = Self::application_runtime(
            appearance,
            wsl,
            Arc::new(SystemLocalDiscovery::new()),
            Arc::new(ThreadRefreshRuntime),
        );
        runtime.remote_controller = controller;
        runtime.ssh_executable = ssh;
        runtime.remote_kwt_bundles = remote_kwt_bundles;
        let ssh_kwt_home = Path::new(&roots.state).join("ssh/kwt");
        runtime.window_state = window_state::WindowState::under(&roots.state);
        runtime.t3 = t3::State::under(&roots.state);
        *runtime
            .settings
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(SettingsState {
            config: settings,
            roots,
        });
        let runner = Arc::clone(&runtime.remote_runner);
        {
            let entries = runtime
                .remote_hosts
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let hosts = runtime
                .hosts
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for mut spec in remote_specs {
                spec.config = spec
                    .config
                    .with_kwt_bundles(runtime.remote_kwt_bundles.clone());
                let item = spec.host_item();
                if spec.diagnostic.is_none() {
                    entries.insert(
                        item.id().to_owned(),
                        RemoteEntry {
                            reconnect: remote_recovery::retry::Retry::default(),
                            kwt: remote_kwt::State::default(),
                            rex_refresh: None,
                            config: spec.config.clone(),
                            native_host: spec.runtime_host(&ssh_kwt_home, Arc::clone(&runner)),
                            context: None,
                            cancellation: None,
                            constructive_cancellation: None,
                            attachment_attempts: Vec::new(),
                            renames: Vec::new(),
                            session_recoveries: Vec::new(),
                            generation: 0,
                        },
                    );
                }
                hosts.push(item);
            }
            if selected_host.is_none() {
                selected_host = hosts.first().map(|host| host.id().to_owned());
            }
        }
        let runtime = Arc::new(runtime);
        t3::start_watchlist_loader(&runtime);
        Self {
            scene: attach_scene(runtime, WorkspaceContent::Shell, selected_host, None),
        }
    }

    fn application_with_services(
        appearance: TerminalAppearance,
        wsl: Option<LocalHostSpec>,
        discovery: Arc<dyn LocalDiscovery>,
        refresh_runtime: Arc<dyn RefreshRuntime>,
    ) -> Self {
        let (runtime, selected_host) =
            Self::application_runtime(appearance, wsl, discovery, refresh_runtime);
        let runtime = Arc::new(runtime);
        t3::start_watchlist_loader(&runtime);
        Self {
            scene: attach_scene(runtime, WorkspaceContent::Shell, selected_host, None),
        }
    }

    fn application_runtime(
        appearance: TerminalAppearance,
        wsl: Option<LocalHostSpec>,
        discovery: Arc<dyn LocalDiscovery>,
        refresh_runtime: Arc<dyn RefreshRuntime>,
    ) -> (Runtime, Option<String>) {
        let hosts = wsl
            .as_ref()
            .map(LocalHostSpec::host_item)
            .into_iter()
            .collect();
        let selected_host = wsl
            .as_ref()
            .map(|spec| spec.endpoint().host_id().to_owned());
        let local_config = wsl.as_ref().map(|spec| spec.config.clone());
        let local_executable = wsl.and_then(|spec| spec.executable);
        (
            Runtime {
                self_weak: std::sync::OnceLock::new(),
                cursor_default: CursorDefault::new(appearance.cursor_style()),
                appearance: RwLock::new(appearance.into()),
                host_scoped_inventory: true,
                local_config: RwLock::new(local_config),
                local_executable: Mutex::new(local_executable),
                hosts: RwLock::new(hosts),
                inventory_state: Mutex::new(WorkspaceContent::Shell),
                revision: AtomicU64::new(0),
                snapshot_writers: AtomicUsize::new(0),
                remote_publication: Mutex::new(()),
                presentation_generation: AtomicU64::new(0),
                operation_sequence: AtomicU64::new(0),
                host: Mutex::new(None),
                remote_hosts: Mutex::new(HashMap::new()),
                rex_connections: rex::Connections::default(),
                rex_kills: rex::KillCoordinator::default(),
                saved_tmux_restores: Arc::new(saved_sessions::SavedTmuxRestoreCoordinator::new()),
                t3: t3::State::disabled(),
                remote_runner: Arc::new(StdCommandRunner),
                remote_controller: None,
                ssh_executable: None,
                remote_kwt_bundles: Vec::new(),
                settings_mutation: Mutex::new(()),
                settings: Mutex::new(None),
                discovery_cancel: Mutex::new(None),
                event_drain: Mutex::new(()),
                zellij_kills: Mutex::new(ZellijKillState::default()),
                protected_tmux_kills: Mutex::new(HashMap::new()),
                pump_started: AtomicBool::new(false),
                pump_scheduling: Mutex::new(()),
                herdr_lifecycle: Mutex::new(HerdrLifecycleState::default()),
                session_operations: Mutex::new(()),
                remote_constructive_in_flight: AtomicBool::new(false),
                refresh_generation: AtomicU64::new(0),
                local_reconfigure_generation: AtomicU64::new(0),
                refresh_finished: AtomicU64::new(0),
                refresh_publication: Mutex::new(()),
                inventory_cadence_started: AtomicBool::new(false),
                attention_polls: Mutex::new(remote_attention::Polls::default()),
                agent_attention: Mutex::new(agent_attention::State::default()),
                agent_hooks: Mutex::new(agent_hooks::State::default()),
                integrations: Mutex::new(integrations::State::default()),
                app_update: Mutex::new(update::State::default()),
                kwt_cadence_started: AtomicBool::new(false),
                kwt_refresh_generation: AtomicU64::new(0),
                kwt_discovery_cancel: Mutex::new(None),
                kwt_publication: Mutex::new(()),
                kwt_mutation_in_flight: AtomicBool::new(false),
                kwt_worktree_listing: Mutex::new(None),
                kwt_directory_browses: Mutex::new(Vec::new()),
                pending_kwt_creations: Mutex::new(Vec::new()),
                discovery,
                refresh_runtime,
                scene_sequence: AtomicU64::new(0),
                scenes: Mutex::new(Vec::new()),
                window_state: window_state::WindowState::disabled(),
                preview_cache_swept: AtomicBool::new(false),
            },
            selected_host,
        )
    }

    #[must_use]
    pub fn start_wsl(config: LocalConfig, appearance: TerminalAppearance) -> Self {
        let workspace = Self {
            scene: attach_scene(
                Arc::new(Runtime {
                    self_weak: std::sync::OnceLock::new(),
                    cursor_default: CursorDefault::new(appearance.cursor_style()),
                    appearance: RwLock::new(appearance.into()),
                    host_scoped_inventory: false,
                    local_config: RwLock::new(Some(config.clone())),
                    local_executable: Mutex::new(None),
                    hosts: RwLock::new(vec![HostItem::wsl(
                        config.distro().unwrap_or("Default distro"),
                        config.socket_directory().map(str::to_owned),
                        HostConnectionState::Connecting,
                        Vec::new(),
                        None,
                    )]),
                    inventory_state: Mutex::new(WorkspaceContent::Loading),
                    revision: AtomicU64::new(0),
                    snapshot_writers: AtomicUsize::new(0),
                    remote_publication: Mutex::new(()),
                    presentation_generation: AtomicU64::new(0),
                    operation_sequence: AtomicU64::new(0),
                    host: Mutex::new(None),
                    remote_hosts: Mutex::new(HashMap::new()),
                    rex_connections: rex::Connections::default(),
                    rex_kills: rex::KillCoordinator::default(),
                    saved_tmux_restores: Arc::new(
                        saved_sessions::SavedTmuxRestoreCoordinator::new(),
                    ),
                    t3: t3::State::disabled(),
                    remote_runner: Arc::new(StdCommandRunner),
                    remote_controller: None,
                    ssh_executable: None,
                    remote_kwt_bundles: Vec::new(),
                    settings_mutation: Mutex::new(()),
                    settings: Mutex::new(None),
                    discovery_cancel: Mutex::new(None),
                    event_drain: Mutex::new(()),
                    zellij_kills: Mutex::new(ZellijKillState::default()),
                    protected_tmux_kills: Mutex::new(HashMap::new()),
                    pump_started: AtomicBool::new(false),
                    pump_scheduling: Mutex::new(()),
                    herdr_lifecycle: Mutex::new(HerdrLifecycleState::default()),
                    session_operations: Mutex::new(()),
                    remote_constructive_in_flight: AtomicBool::new(false),
                    refresh_generation: AtomicU64::new(0),
                    local_reconfigure_generation: AtomicU64::new(0),
                    refresh_finished: AtomicU64::new(0),
                    refresh_publication: Mutex::new(()),
                    inventory_cadence_started: AtomicBool::new(false),
                    attention_polls: Mutex::new(remote_attention::Polls::default()),
                    agent_attention: Mutex::new(agent_attention::State::default()),
                    agent_hooks: Mutex::new(agent_hooks::State::default()),
                    integrations: Mutex::new(integrations::State::default()),
                    app_update: Mutex::new(update::State::default()),
                    kwt_cadence_started: AtomicBool::new(false),
                    kwt_refresh_generation: AtomicU64::new(0),
                    kwt_discovery_cancel: Mutex::new(None),
                    kwt_publication: Mutex::new(()),
                    kwt_mutation_in_flight: AtomicBool::new(false),
                    kwt_worktree_listing: Mutex::new(None),
                    kwt_directory_browses: Mutex::new(Vec::new()),
                    pending_kwt_creations: Mutex::new(Vec::new()),
                    discovery: Arc::new(SystemLocalDiscovery::new()),
                    refresh_runtime: Arc::new(ThreadRefreshRuntime),
                    scene_sequence: AtomicU64::new(0),
                    scenes: Mutex::new(Vec::new()),
                    window_state: window_state::WindowState::disabled(),
                    preview_cache_swept: AtomicBool::new(false),
                }),
                WorkspaceContent::Loading,
                Some("wsl".to_owned()),
                None,
            ),
        };
        workspace.start_refresh(
            LocalRefreshInput {
                config,
                executable: None,
                reconfigure_generation: 0,
            },
            RefreshPresentation::Connecting,
        );
        workspace
    }

    /// Start discovery for enabled hosts after the application has painted.
    ///
    /// # Errors
    ///
    /// Returns an error when this scene has closed; refresh failures are
    /// reported through workspace events instead.
    pub fn connect_enabled_hosts(&self) -> Result<(), WorkspaceError> {
        // Same close fence as refresh: startup discovery is constructive
        // shared work no closed scene may initiate.
        let _navigation = lock_live_navigation(&self.scene)?;
        if let Some(input) = self.capture_local_refresh_input()
            && input.executable.is_some()
        {
            self.start_refresh(input, RefreshPresentation::Connecting);
        }
        Ok(())
    }

    #[must_use]
    pub fn configured_ssh_hosts(&self) -> Vec<ConfiguredSshHost> {
        self.scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or_default(|settings| {
                settings
                    .config
                    .ssh_hosts()
                    .iter()
                    .map(|host| ConfiguredSshHost {
                        id: host.id(),
                        draft: host.into(),
                    })
                    .collect()
            })
    }

    #[must_use]
    pub fn configured_appearance(&self) -> AppearanceSettingsDraft {
        self.scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or_else(
                || {
                    let appearance = self
                        .scene
                        .runtime
                        .appearance
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    AppearanceSettingsDraft::from(&*appearance)
                },
                |settings| AppearanceSettingsDraft::from(settings.config.terminal()),
            )
    }

    #[must_use]
    pub fn configured_terminal_settings(&self) -> TerminalSettingsDraft {
        self.scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or_else(
                || {
                    let appearance = self
                        .scene
                        .runtime
                        .appearance
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    TerminalSettingsDraft::from(&*appearance)
                },
                |settings| TerminalSettingsDraft::from(settings.config.terminal()),
            )
    }

    #[must_use]
    pub fn hide_mouse_while_typing(&self) -> bool {
        self.scene
            .runtime
            .appearance
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hide_mouse_while_typing()
    }

    #[must_use]
    pub fn confirm_before_quitting(&self) -> bool {
        self.scene
            .runtime
            .appearance
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .confirm_before_quitting()
    }

    /// Persist terminal interaction settings and publish them to every live
    /// worker.
    ///
    /// # Errors
    ///
    /// Returns an error when this scene has closed, or settings storage is
    /// unavailable or cannot be written.
    pub fn save_terminal_settings(
        &self,
        draft: &TerminalSettingsDraft,
    ) -> Result<(), WorkspaceError> {
        // Same mutation-then-fence discipline as the other settings
        // mutators: persistence and publication are one serialized
        // transition, refused for a closed scene.
        let _mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _navigation = lock_live_navigation(&self.scene)?;
        let appearance = {
            let mut settings = self
                .scene
                .runtime
                .settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let settings = settings
                .as_mut()
                .ok_or_else(|| WorkspaceError::new("Terminal settings storage is unavailable"))?;
            let appearance = settings
                .config
                .terminal()
                .clone()
                .with_terminal_preferences(
                    draft.cursor_style,
                    draft.allow_shell_integration_cursor,
                    draft.hide_mouse_while_typing,
                )
                .with_remote_clipboard_write(draft.allow_remote_clipboard_write)
                .with_copy_on_select(draft.copy_on_select)
                .with_confirm_before_quitting(draft.confirm_before_quitting);
            let roots = settings.roots.clone();
            settings
                .config
                .replace_terminal_appearance(&roots, appearance.clone())
                .map_err(|error| WorkspaceError::new(error.to_string()))?;
            appearance
        };
        self.scene.runtime.cursor_default.store(draft.cursor_style);
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        *self
            .scene
            .runtime
            .appearance
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = appearance.into();
        update_default_cursor_shapes(
            &self.scene,
            current_default_cursor_shape(&self.scene.runtime),
        );
        update_remote_clipboard_policies(
            &self.scene,
            current_remote_clipboard_policy(&self.scene.runtime),
        );
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// Persist terminal appearance settings and publish them to the running
    /// workspace. Existing clients keep their negotiated terminal palette;
    /// the UI and newly opened clients use the saved values immediately.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid values, unavailable settings storage, or
    /// an I/O failure.
    pub fn save_appearance(&self, draft: &AppearanceSettingsDraft) -> Result<(), WorkspaceError> {
        // Persistence and publication happen under one runtime-owned
        // mutation lock, acquired before the scene fence, so concurrent
        // saves publish in persistence order and a closed scene's retained
        // handle mutates nothing.
        let _mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _navigation = lock_live_navigation(&self.scene)?;
        let font_size = draft
            .font_size
            .trim()
            .parse::<u16>()
            .map_err(|_| WorkspaceError::new("Font size must be a number from 1 to 65535"))?;
        let appearance = {
            let mut settings = self
                .scene
                .runtime
                .settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let settings = settings
                .as_mut()
                .ok_or_else(|| WorkspaceError::new("Appearance settings storage is unavailable"))?;
            let appearance = TerminalAppearance::themed(
                draft.theme,
                draft.font_family.trim(),
                font_size,
                draft.background.trim(),
                draft.foreground.trim(),
                settings.config.terminal().allow_remote_clipboard_write(),
            )
            .map_err(|error| WorkspaceError::new(error.to_string()))?
            .with_terminal_preferences(
                settings.config.terminal().cursor_style(),
                settings.config.terminal().allow_shell_integration_cursor(),
                settings.config.terminal().hide_mouse_while_typing(),
            )
            .with_copy_on_select(settings.config.terminal().copy_on_select())
            .with_confirm_before_quitting(settings.config.terminal().confirm_before_quitting());
            let roots = settings.roots.clone();
            settings
                .config
                .replace_terminal_appearance(&roots, appearance.clone())
                .map_err(|error| WorkspaceError::new(error.to_string()))?;
            appearance
        };
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        *self
            .scene
            .runtime
            .appearance
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = appearance.into();
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// Persist a new or edited SSH host and publish its disconnected row.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid fields, duplicate endpoints, unavailable
    /// settings storage, or an I/O failure.
    pub fn save_ssh_host(
        &self,
        original_id: Option<&str>,
        draft: &SshHostDraft,
    ) -> Result<String, WorkspaceError> {
        // Same mutation-then-fence discipline as save_appearance: the
        // persistence and the runtime publication of this host are one
        // serialized transition, refused for a closed scene.
        let mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation = lock_live_navigation(&self.scene)?;
        let port =
            if draft.port.trim().is_empty() {
                None
            } else {
                Some(
                    draft.port.trim().parse::<u16>().map_err(|_| {
                        WorkspaceError::new("Port must be a number from 1 to 65535")
                    })?,
                )
            };
        let host = SshHostSettings::new(
            draft.name.trim(),
            draft.hostname.trim(),
            optional_trimmed(&draft.user),
            port,
            draft.tmux_binary.trim(),
            optional_trimmed(&draft.socket_directory),
        )
        .map_err(|error| WorkspaceError::new(error.to_string()))?
        .with_forward_agent(draft.forward_agent)
        .with_compression(draft.compression);
        let id = host.id();
        let ssh_kwt_home = {
            let mut settings = self
                .scene
                .runtime
                .settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let settings = settings
                .as_mut()
                .ok_or_else(|| WorkspaceError::new("SSH settings storage is unavailable"))?;
            let mut hosts = settings.config.ssh_hosts().to_vec();
            if let Some(original_id) = original_id {
                let index = hosts
                    .iter()
                    .position(|candidate| candidate.id() == original_id)
                    .ok_or_else(|| WorkspaceError::new("SSH host changed; reopen Settings"))?;
                hosts[index] = host.clone();
            } else {
                hosts.push(host.clone());
            }
            let roots = settings.roots.clone();
            settings
                .config
                .replace_ssh_hosts(&roots, hosts)
                .map_err(|error| WorkspaceError::new(error.to_string()))?;
            Path::new(&roots.state).join("ssh/kwt")
        };
        let retired_t3_host =
            self.publish_saved_ssh_host(&navigation, original_id, &host, &ssh_kwt_home)?;
        drop(navigation);
        drop(mutation);
        if let Some(retired) = retired_t3_host {
            retired.finish(true);
        }
        Ok(id)
    }

    /// Remove one configured SSH host after disconnecting its local clients.
    ///
    /// # Errors
    ///
    /// Returns an error if the host changed or configuration cannot be saved.
    pub fn remove_ssh_host(&self, id: &str) -> Result<(), WorkspaceError> {
        // The mutation lock is acquired before this scene's navigation
        // fence, and the removal loop takes other scenes' navigation locks
        // only under it, so two scenes' settings mutations serialize
        // instead of deadlocking across navigation locks.
        let mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation = lock_live_navigation(&self.scene)?;
        {
            let mut settings = self
                .scene
                .runtime
                .settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let settings = settings
                .as_mut()
                .ok_or_else(|| WorkspaceError::new("SSH settings storage is unavailable"))?;
            let mut hosts = settings.config.ssh_hosts().to_vec();
            let previous_len = hosts.len();
            hosts.retain(|host| host.id() != id);
            if hosts.len() == previous_len {
                return Err(WorkspaceError::new("SSH host changed; reopen Settings"));
            }
            let roots = settings.roots.clone();
            settings
                .config
                .replace_ssh_hosts(&roots, hosts)
                .map_err(|error| WorkspaceError::new(error.to_string()))?;
        }
        let retired_t3_host = self.remove_ssh_host_runtime(&navigation, id, None);
        drop(navigation);
        drop(mutation);
        if let Some(retired) = retired_t3_host {
            retired.finish(true);
        }
        Ok(())
    }

    /// Select one current host without starting a connection.
    ///
    /// # Errors
    ///
    /// Returns an error when the host is no longer configured.
    pub fn select_host(&self, id: &str) -> Result<(), WorkspaceError> {
        // The host-list read guard is held through the selection write, so
        // a concurrent removal cannot delete the host between the
        // existence check and the write — removal's reconciliation either
        // sees this selection and re-points it, or this selection fails
        // here. The snapshot-write guard keeps the selection and revision
        // bump one published transition.
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let hosts = self
            .scene
            .runtime
            .hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !hosts.iter().any(|host| host.id() == id) {
            return Err(WorkspaceError::new("host is no longer configured"));
        }
        *self
            .scene
            .selected_host
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(id.to_owned());
        drop(hosts);
        bump_scene_revision(&self.scene);
        Ok(())
    }

    /// Explicitly connect or refresh one host.
    ///
    /// # Errors
    ///
    /// Returns an error when the host no longer exists or its background task
    /// cannot be scheduled.
    pub fn connect_host(&self, id: &str) -> Result<(), WorkspaceError> {
        // Lock order: `remote_publication` strictly before any scene
        // navigation lock. The publication side (publish_remote_connection
        // and its reconciliation) holds the publication lock while taking
        // every scene's navigation lock, so taking them here in the other
        // order deadlocks a connect against a concurrent publication. One
        // guard spans the whole method; the capture and cleanup sections
        // below run under it.
        let _publication = self
            .scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Connecting is a constructive entry: a retained handle of a closed
        // scene must not mutate shared host state or publish connection
        // outcomes to surviving scenes.
        let _navigation = lock_live_navigation(&self.scene)?;
        self.select_host(id)?;
        if is_local_host_id(id) {
            // The connect fence above already holds the navigation guard.
            return self.refresh_locked();
        }
        self.start_remote_connection(id, None)
    }

    // The caller holds publication and navigation, in that order. A retry time
    // requests automatic recovery; None is an explicit connection request.
    #[allow(
        clippy::too_many_lines,
        reason = "the runtime/scene split lengthens shared-state paths without adding logic"
    )]
    fn start_remote_connection(
        &self,
        id: &str,
        retry_at: Option<Instant>,
    ) -> Result<(), WorkspaceError> {
        let interactive = retry_at.is_none();
        let generation = self
            .scene
            .runtime
            .operation_sequence
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        let cancellation = CancellationToken::new();
        let native_host = {
            let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
            let native_host = {
                let mut entries = self
                    .scene
                    .runtime
                    .remote_hosts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let entry = entries
                    .get_mut(id)
                    .ok_or_else(|| WorkspaceError::new("SSH host is unavailable in this build"))?;
                if let Some(now) = retry_at {
                    // Creation, attachment, and KWT reservations use this same lock.
                    // An active operation must finish before automatic reconnect.
                    if entry.cancellation.is_some()
                        || entry
                            .attachment_attempts
                            .iter()
                            .any(|attempt| !attempt.cancellation.is_cancelled())
                        || matches!(
                            entry.constructive_cancellation,
                            Some(RemoteConstructiveState::Active { .. })
                        )
                        || entry
                            .renames
                            .iter()
                            .any(|operation| !operation.cancellation.is_cancelled())
                        || agent_hooks::install_active(&self.scene.runtime, id)
                        || entry.kwt.blocks_reconnect()
                        || !entry.reconnect.start(now)
                    {
                        return Ok(());
                    }
                } else {
                    entry.reconnect.enable();
                }
                cancel_remote_constructive(entry);
                cancel_remote_attachment(entry);
                agent_attention::clear_host(&self.scene.runtime, id);
                agent_hooks::cancel_host(&self.scene.runtime, id);
                remote_kwt::cancel_for_reconnect(entry);
                kwt_directory::cancel_host(&self.scene.runtime, id);
                rex::cancel(entry);
                self.scene.runtime.saved_tmux_restores.cancel_listing(id);
                if let Some(previous) = entry.cancellation.replace(cancellation.clone()) {
                    previous.cancel();
                }
                entry.generation = generation;
                entry.native_host.clone()
            };
            set_remote_host_state(
                &self.scene.runtime,
                id,
                HostConnectionState::Connecting,
                None,
                None,
            );
            native_host
        };
        let scene = Arc::clone(&self.scene);
        let host_id = id.to_owned();
        if let Err(error) = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-ssh-connect",
            Box::new(move || {
                let prompt_scene = Arc::clone(&scene);
                let prompt_host = host_id.clone();
                let prompt_cancel = cancellation.clone();
                let result = remote_recovery::retry::attempt(
                    &scene.runtime,
                    &cancellation,
                    interactive,
                    || {
                        remote_host_for_connection(native_host).and_then(|host| {
                            host.connect(
                                &cancellation,
                                move |prompt| {
                                    if !interactive {
                                        return Err(host::SshError::interaction_required());
                                    }
                                    request_ssh_prompt(
                                        &prompt_scene,
                                        &prompt_host,
                                        generation,
                                        prompt,
                                        &prompt_cancel,
                                        true,
                                    )
                                },
                                |_| {},
                            )
                            .map(|snapshot| (host, snapshot))
                        })
                    },
                );
                publish_remote_connection(&scene, &host_id, generation, result);
            }),
        ) {
            let (stale_context, released_t3_tunnel) = {
                let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
                let stale_context = self
                    .scene
                    .runtime
                    .remote_hosts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_mut(id)
                    .filter(|entry| entry.generation == generation)
                    .map(|entry| {
                        entry.cancellation.take();
                        entry.reconnect.pause();
                        entry.session_recoveries.clear();
                        entry.context.take()
                    });
                let released_t3_tunnel = if stale_context.is_some() {
                    set_remote_host_state(
                        &self.scene.runtime,
                        id,
                        HostConnectionState::Disconnected,
                        None,
                        None,
                    );
                    self.scene.runtime.t3.begin_disconnect_host(id)
                } else {
                    None
                };
                (stale_context.flatten(), released_t3_tunnel)
            };
            drop(stale_context);
            if let Some(released) = released_t3_tunnel {
                released.finish();
            }
            return Err(WorkspaceError::new(format!(
                "start SSH connection: {error}"
            )));
        }
        Ok(())
    }

    #[must_use]
    pub fn cancel_host_connection(&self, id: &str) -> bool {
        self.cancel_host_connection_scoped(id, None)
    }

    pub fn cancel_ssh_prompt(&self, request: &SshPromptRequest) {
        if request.connecting_host {
            self.cancel_host_connection_scoped(request.host_id(), Some(request.generation));
        }
        request.respond(None);
    }

    fn cancel_host_connection_scoped(&self, id: &str, generation: Option<u64>) -> bool {
        let cancelled = {
            // Publication before the fence, matching connect_host; a retained
            // handle of a closed scene cannot cancel work active scenes use or
            // publish shared disconnected state, so the cancellation is
            // rejected rather than performed.
            let _publication = self
                .scene
                .runtime
                .remote_publication
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Ok(_navigation) = lock_live_navigation(&self.scene) else {
                return false;
            };
            if is_local_host_id(id) {
                return cancel_refresh(&self.scene.runtime);
            }
            let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
            let cancelled = {
                let mut entries = self
                    .scene
                    .runtime
                    .remote_hosts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                entries.get_mut(id).and_then(|entry| {
                    if generation.is_some_and(|generation| {
                        entry.generation != generation || entry.cancellation.is_none()
                    }) {
                        return None;
                    }
                    let waiting = entry.reconnect.pause();
                    let cancellation = entry.cancellation.take();
                    if cancellation.is_none() && !waiting {
                        return None;
                    }
                    entry.session_recoveries.clear();
                    entry.generation = entry.generation.wrapping_add(1).max(1);
                    Some((cancellation, entry.context.take()))
                })
            };
            let released_t3_tunnel = if cancelled.is_some() {
                set_remote_host_state(
                    &self.scene.runtime,
                    id,
                    HostConnectionState::Disconnected,
                    None,
                    None,
                );
                self.scene.runtime.t3.begin_disconnect_host(id)
            } else {
                None
            };
            cancelled.map(|(cancellation, stale_context)| {
                (cancellation, stale_context, released_t3_tunnel)
            })
        };
        if let Some((cancellation, stale_context, released_t3_tunnel)) = cancelled {
            if let Some(cancellation) = cancellation {
                cancellation.cancel();
            }
            drop(stale_context);
            if let Some(released) = released_t3_tunnel {
                released.finish();
            }
            true
        } else {
            false
        }
    }

    #[must_use]
    pub fn ssh_prompt_is_current(&self, host_id: &str, generation: u64) -> bool {
        if integrations::prompt_is_current(&self.scene.runtime, host_id, generation) {
            return true;
        }
        let rex_generation = rex::prompt_connection_generation(&self.scene, host_id, generation)
            .or_else(|| herdr_tab::prompt_connection_generation(&self.scene, host_id, generation));
        self.scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(host_id)
            .is_some_and(|entry| {
                (entry.generation == generation && entry.cancellation.is_some())
                    || rex_generation == Some(entry.generation)
                    || entry.attachment_attempts.iter().any(|attempt| {
                        attempt.scene == self.scene.id
                            && attempt.navigation_generation == generation
                            && !attempt.cancellation.is_cancelled()
                    })
            })
    }

    fn update_ssh_host_metadata(
        &self,
        original_id: Option<&str>,
        config: &RemoteTmuxConfig,
    ) -> bool {
        if original_id != Some(config.id()) {
            return false;
        }
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        {
            let mut entries = self
                .scene
                .runtime
                .remote_hosts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(entry) = entries
                .get_mut(config.id())
                .filter(|entry| remote_connection_matches(&entry.config, config))
            else {
                return false;
            };
            entry.config = config.clone();
        }
        if let Some(item) = self
            .scene
            .runtime
            .hosts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
            .find(|item| item.id() == config.id())
        {
            config.name().clone_into(&mut item.name);
            item.endpoint = config.endpoint();
        }
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        true
    }

    fn publish_saved_ssh_host(
        &self,
        navigation: &NavigationFence<'_>,
        original_id: Option<&str>,
        settings: &SshHostSettings,
        kwt_home: &Path,
    ) -> Result<Option<host::t3::RetiredT3Host>, WorkspaceError> {
        debug_assert!(
            navigation.fences(&self.scene),
            "the fence must belong to the initiating scene"
        );
        let config = remote_config(settings)?
            .with_kwt_bundles(self.scene.runtime.remote_kwt_bundles.clone());
        let new_id = config.id().to_owned();
        if self.update_ssh_host_metadata(original_id, &config) {
            return Ok(None);
        }
        // One writer guard spans the removal and the re-add: selections
        // re-pointed at the renamed id and the renamed host's list entry
        // publish to snapshot readers as a single transition, never a
        // dangling selection.
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let retired_t3_host =
            original_id.and_then(|id| self.remove_ssh_host_runtime(navigation, id, Some(&new_id)));
        let missing_dependency_message = if self.scene.runtime.remote_controller.is_none() {
            Some("This build does not contain the pinned KWT SSH controller")
        } else if self.scene.runtime.ssh_executable.is_none() {
            Some(if cfg!(windows) {
                "OpenSSH Client is unavailable. Install the Windows OpenSSH Client optional feature."
            } else {
                "OpenSSH is unavailable on this host"
            })
        } else {
            None
        };
        let dependencies_available = missing_dependency_message.is_none();
        let item = HostItem::ssh(
            config.id(),
            config.name(),
            config.endpoint(),
            if dependencies_available {
                HostConnectionState::Disconnected
            } else {
                HostConnectionState::Unavailable
            },
            Vec::new(),
            missing_dependency_message
                .map(|message| HostDiagnostic::new(DiagnosticKind::ExecutableNotFound, message)),
        );
        let runtime = self
            .scene
            .runtime
            .remote_controller
            .as_ref()
            .zip(self.scene.runtime.ssh_executable.as_ref())
            .map(|(controller, ssh)| {
                RemoteTmuxHost::new(
                    config.clone(),
                    controller,
                    ssh,
                    kwt_home,
                    Arc::clone(&self.scene.runtime.remote_runner),
                )
            });
        if dependencies_available {
            self.scene
                .runtime
                .remote_hosts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    settings.id(),
                    RemoteEntry {
                        reconnect: remote_recovery::retry::Retry::default(),
                        kwt: remote_kwt::State::default(),
                        rex_refresh: None,
                        config,
                        native_host: runtime,
                        context: None,
                        cancellation: None,
                        constructive_cancellation: None,
                        attachment_attempts: Vec::new(),
                        renames: Vec::new(),
                        session_recoveries: Vec::new(),
                        generation: 0,
                    },
                );
        }
        self.scene
            .runtime
            .hosts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(item);
        // The removal loop above already re-pointed every scene that had
        // the original id selected at the renamed id; re-asserting it here
        // from a pre-captured flag could overwrite a selection made since.
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        Ok(retired_t3_host)
    }

    /// Tear down runtime and per-scene state for one host id. On a host
    /// edit that changes the id, `successor` re-points selections that
    /// followed the old id at the renamed host instead of an arbitrary
    /// remaining one. The caller passes its held navigation fence for the
    /// initiating scene: the removal loop detaches that scene through the
    /// already-locked path, so the guard in the signature is what makes an
    /// unfenced call — which would race concurrent navigation — impossible
    /// rather than merely undocumented.
    ///
    /// Callers must additionally hold `runtime.settings_mutation` before
    /// taking their fence: this is the only path that holds one scene's
    /// navigation lock while acquiring other scenes' navigation locks, so
    /// two invocations initiated from different scenes would deadlock
    /// against each other without that outer serialization.
    fn remove_ssh_host_runtime(
        &self,
        navigation: &NavigationFence<'_>,
        id: &str,
        successor: Option<&str>,
    ) -> Option<host::t3::RetiredT3Host> {
        debug_assert!(
            navigation.fences(&self.scene),
            "the fence must belong to the initiating scene"
        );
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        agent_attention::clear_host(&self.scene.runtime, id);
        agent_hooks::cancel_host(&self.scene.runtime, id);
        kwt_directory::cancel_host(&self.scene.runtime, id);
        let removed = {
            let mut entries = self
                .scene
                .runtime
                .remote_hosts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = entries.get(id) {
                remote_kwt::cancel(entry);
                rex::cancel(entry);
                self.scene.runtime.saved_tmux_restores.cancel_listing(id);
            }
            entries.remove(id)
        };
        if let Some(mut entry) = removed {
            if let Some(cancellation) = entry.cancellation.take() {
                cancellation.cancel();
            }
            cancel_remote_constructive(&mut entry);
            cancel_remote_attachment(&mut entry);
        }
        let retired_t3_host = self.scene.runtime.t3.clear_host_and_begin_retire(id);
        self.scene
            .runtime
            .hosts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|host| host.id() != id);
        let replacement = successor.map(str::to_owned).or_else(|| {
            self.scene
                .runtime
                .hosts
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .first()
                .map(|host| host.id().to_owned())
        });
        // Every live scene may hold presentations or a selection tied to
        // the removed host, not just the scene the removal was initiated
        // from.
        for scene in live_scenes(&self.scene.runtime) {
            let workspace = Self {
                scene: Arc::clone(&scene),
            };
            // Each scene's active check, conditional detach, and retained
            // cleanup happen under that scene's navigation lock, so a
            // concurrent session switch cannot slip a new presentation in
            // after the check (and be wrongly detached) or land on the
            // removed host after the pass (and keep its client alive).
            // The initiating scene's fence is already held by the caller;
            // the raw lock is deliberate for the others — a scene mid-
            // close still gets its removed-host state cleaned up.
            let _navigation = if Arc::ptr_eq(&scene, &self.scene) {
                None
            } else {
                Some(
                    scene
                        .navigation
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                )
            };
            let active_matches = scene
                .remote_active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .is_some_and(|active| active.selection.host_id() == id);
            if active_matches || rex::is_on_host(&scene, id) || herdr_tab::is_on_host(&scene, id) {
                workspace.detach_locked();
            }
            remote_recovery::forget_tmux_host(&scene, id);
            ended_session::forget_host(&scene, id);
            scene
                .remote_retained
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove_host(id);
            {
                // Compared and replaced under one write guard: a selection
                // of a surviving host that lands concurrently is never
                // overwritten by the replacement.
                let mut selected = scene
                    .selected_host
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if selected.as_deref() == Some(id) {
                    selected.clone_from(&replacement);
                }
            }
            bump_scene_revision(&scene);
        }
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        retired_t3_host
    }

    /// Refresh the current local inventory without requiring an app restart.
    ///
    /// # Errors
    ///
    /// Returns an error when this scene has closed, and for preview
    /// workspaces, which have no host config.
    pub fn refresh(&self) -> Result<(), WorkspaceError> {
        // Refreshing reserves generations, cancels in-flight shared
        // refreshes, and publishes results: a retained handle of a closed
        // scene must not initiate it.
        let _navigation = lock_live_navigation(&self.scene)?;
        self.refresh_locked()
    }

    /// Refresh with the live-navigation fence already held by the caller.
    fn refresh_locked(&self) -> Result<(), WorkspaceError> {
        let input = self.capture_local_refresh_input().ok_or_else(|| {
            WorkspaceError::new("preview workspace cannot refresh the local host")
        })?;
        let presentation = if self.host_is_ready() {
            RefreshPresentation::PreserveReady
        } else {
            RefreshPresentation::Connecting
        };
        self.start_refresh(input, presentation);
        start_kwt_refresh(&self.scene, true);
        Ok(())
    }

    /// Register one explicit absolute checkout on a local or SSH host through the pinned KWT helper.
    ///
    /// The command and subsequent inventory read run on the background refresh
    /// runtime. Ghosthub never scans the host or edits KWT configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when the host selection is stale, KWT is unavailable,
    /// another project mutation is running, or the task cannot be scheduled.
    pub fn add_kwt_project(
        &self,
        host_id: &str,
        endpoint: &str,
        path: &str,
    ) -> Result<(), WorkspaceError> {
        self.add_kwt_project_for_route(host_id, endpoint, path, None)
            .map(|_| ())
    }

    /// Register one explicit absolute checkout, optionally requiring an exact SSH route identity.
    ///
    /// Returns the unique operation identifier emitted on the matching
    /// [`WorkspaceEvent::KwtProjectMutationFinished`] or [`WorkspaceEvent::KwtProjectMutationFailed`].
    ///
    /// # Errors
    /// Returns an error when the path, host, route identity, or KWT state is invalid.
    pub fn add_kwt_project_for_route(
        &self,
        host_id: &str,
        endpoint: &str,
        path: &str,
        expected_route_identity: Option<&str>,
    ) -> Result<u64, WorkspaceError> {
        if !is_literal_absolute_project_path(path) || path.contains('\0') {
            return Err(WorkspaceError::new(
                "Choose a project folder or enter an absolute path.",
            ));
        }
        self.start_kwt_project_mutation(
            host_id,
            endpoint,
            KwtProjectMutationRequest::Add {
                path: path.to_owned(),
                expected_route_identity: expected_route_identity.map(str::to_owned),
            },
        )
    }

    /// Register one explicit directory workspace on a local or SSH host through `kwt workspace add`.
    ///
    /// Returns the unique operation identifier emitted on the matching completion event.
    ///
    /// # Errors
    /// Returns an error for invalid paths, `$` paths, stale route identity, or unavailable KWT.
    pub fn add_kwt_directory(
        &self,
        host_id: &str,
        endpoint: &str,
        path: &str,
        expected_route_identity: Option<&str>,
    ) -> Result<u64, WorkspaceError> {
        if !is_literal_absolute_project_path(path) || path.contains('\0') {
            return Err(WorkspaceError::new(
                "Enter an absolute folder path beginning with /.",
            ));
        }
        if directory_path_has_unsupported_dollar(path, !is_local_host_id(host_id)) {
            return Err(WorkspaceError::new(
                "Folder paths with a dollar sign cannot be registered.",
            ));
        }
        self.start_kwt_project_mutation(
            host_id,
            endpoint,
            KwtProjectMutationRequest::AddDirectory {
                path: path.to_owned(),
                expected_route_identity: expected_route_identity.map(str::to_owned),
            },
        )
    }

    /// Unregister one confirmed directory workspace without deleting files or ending sessions.
    ///
    /// For SSH hosts, `expected_route_identity` is required and binds the confirmed removal
    /// to the connection identity reviewed in the confirmation dialog so an alias switch
    /// cannot unregister a matching folder on a replacement host.
    ///
    /// # Errors
    /// Returns an error when the directory identity or host route is stale or another KWT operation is active.
    pub fn remove_kwt_directory(
        &self,
        host_id: &str,
        endpoint: &str,
        name: &str,
        path: &str,
        expected_route_identity: Option<&str>,
    ) -> Result<u64, WorkspaceError> {
        self.start_kwt_project_mutation(
            host_id,
            endpoint,
            KwtProjectMutationRequest::RemoveDirectory {
                name: name.to_owned(),
                path: path.to_owned(),
                expected_route_identity: expected_route_identity.map(str::to_owned),
            },
        )
    }

    /// Return the copyable `kwt config trust` command for a project or directory path on `host_id`.
    #[must_use]
    pub fn kwt_config_trust_command(&self, host_id: &str, path: &str) -> String {
        if is_local_host_id(host_id) {
            let local = self
                .scene
                .runtime
                .local_config
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            host::local_config_trust_command(
                local.as_ref().and_then(LocalConfig::kwt_helper_root),
                local.as_ref().and_then(LocalConfig::kwt_bundle),
                path,
            )
        } else {
            let revision = self
                .scene
                .runtime
                .remote_kwt_bundles
                .first()
                .map(|(_, bundle)| bundle.revision());
            host::config_trust_command(revision, path)
        }
    }

    /// Unregister one freshly identified local or SSH project through the pinned KWT helper.
    ///
    /// This changes KWT metadata only. It never deletes a repository or
    /// worktree and never terminates a tmux session.
    ///
    /// # Errors
    ///
    /// Returns an error when the host or project identity is stale, another
    /// project mutation is running, or the task cannot be scheduled.
    pub fn remove_kwt_project(
        &self,
        host_id: &str,
        endpoint: &str,
        repository: &str,
        path: &str,
        registration_fingerprint: &str,
    ) -> Result<(), WorkspaceError> {
        self.remove_kwt_project_tracked(
            host_id,
            endpoint,
            repository,
            path,
            registration_fingerprint,
        )
        .map(|_| ())
    }

    /// Unregister one freshly identified local or SSH project and return its operation ID.
    ///
    /// # Errors
    /// Returns an error when the host or project identity is stale, another
    /// project mutation is running, or the task cannot be scheduled.
    pub fn remove_kwt_project_tracked(
        &self,
        host_id: &str,
        endpoint: &str,
        repository: &str,
        path: &str,
        registration_fingerprint: &str,
    ) -> Result<u64, WorkspaceError> {
        self.start_kwt_project_mutation(
            host_id,
            endpoint,
            KwtProjectMutationRequest::Remove {
                repository: repository.to_owned(),
                path: path.to_owned(),
                registration_fingerprint: registration_fingerprint.to_owned(),
            },
        )
    }

    /// Load branch candidates for one authoritative registered project.
    ///
    /// The read is serialized with KWT mutations and runs on the background
    /// runtime. Results arrive as a workspace event.
    ///
    /// # Errors
    ///
    /// Returns an error when the project selection is stale or another KWT
    /// operation is active.
    pub fn load_kwt_branches(
        &self,
        host_id: &str,
        endpoint: &str,
        repository: &str,
        project_path: &str,
        registration_fingerprint: &str,
    ) -> Result<u64, WorkspaceError> {
        self.start_kwt_worktree_operation(
            host_id,
            endpoint,
            repository,
            project_path,
            registration_fingerprint,
            KwtWorktreeOperation::Branches,
        )
    }

    /// Load open pull requests through KWT for one authoritative project.
    ///
    /// # Errors
    ///
    /// Returns an error when the project is stale or another KWT operation is active.
    pub fn load_kwt_pull_requests(
        &self,
        host_id: &str,
        endpoint: &str,
        repository: &str,
        project_path: &str,
        registration_fingerprint: &str,
    ) -> Result<u64, WorkspaceError> {
        self.start_kwt_worktree_operation(
            host_id,
            endpoint,
            repository,
            project_path,
            registration_fingerprint,
            KwtWorktreeOperation::PullRequests,
        )
    }

    /// Import one KWT pull request and navigate to its protected workspace.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty selector, stale project authority, or a
    /// concurrently running KWT operation.
    pub fn import_kwt_pull_request(
        &self,
        host_id: &str,
        endpoint: &str,
        repository: &str,
        project_path: &str,
        registration_fingerprint: &str,
        selector: &str,
    ) -> Result<u64, WorkspaceError> {
        let selector = selector.trim();
        if selector.is_empty() {
            return Err(WorkspaceError::new("Choose a pull request to import."));
        }
        let navigation_generation = self.begin_navigation();
        let operation_id = self.start_kwt_worktree_operation(
            host_id,
            endpoint,
            repository,
            project_path,
            registration_fingerprint,
            KwtWorktreeOperation::ImportPullRequest {
                selector: selector.to_owned(),
                navigation_generation,
            },
        )?;
        debug_assert_eq!(operation_id, navigation_generation);
        Ok(navigation_generation)
    }

    /// Create one new or existing-branch KWT worktree without launching a
    /// detached tmux session. Successful creation refreshes authoritative KWT
    /// inventory and returns the exact worktree target as an event.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid branch names, stale project identity, or
    /// an already-running KWT operation.
    #[allow(clippy::too_many_arguments)]
    pub fn create_kwt_worktree(
        &self,
        host_id: &str,
        endpoint: &str,
        repository: &str,
        project_path: &str,
        registration_fingerprint: &str,
        branch: &str,
        source: Option<&str>,
        creates_branch: bool,
    ) -> Result<u64, WorkspaceError> {
        let branch = branch.trim();
        if !is_valid_git_branch_name(branch) {
            return Err(WorkspaceError::new("Enter a valid Git branch name."));
        }
        let navigation_generation = self.begin_navigation();
        let operation_id = self.start_kwt_worktree_operation(
            host_id,
            endpoint,
            repository,
            project_path,
            registration_fingerprint,
            KwtWorktreeOperation::Create {
                branch: branch.to_owned(),
                source: source.map(str::to_owned),
                creates_branch,
                navigation_generation,
            },
        )?;
        debug_assert_eq!(operation_id, navigation_generation);
        Ok(navigation_generation)
    }

    /// Capture the exact live tmux identity, if any, before presenting a
    /// worktree-removal confirmation.
    ///
    /// # Errors
    ///
    /// Returns an error for stale inventory or when the background identity
    /// query cannot be started.
    #[allow(clippy::too_many_arguments)]
    pub fn request_kwt_worktree_removal(
        &self,
        host_id: &str,
        endpoint: &str,
        repository: &str,
        project_path: &str,
        registration_fingerprint: &str,
        worktree_path: &str,
        generation: &str,
        session_name: &str,
        tmux_socket_name: Option<&str>,
        tmux_attach_mode: host::KwtTmuxAttachMode,
    ) -> Result<u64, WorkspaceError> {
        if !is_local_host_id(host_id) {
            return remote_kwt::removal::request(
                &self.scene,
                KwtWorktreeTarget {
                    host_id: host_id.to_owned(),
                    endpoint: endpoint.to_owned(),
                    repository: repository.to_owned(),
                    project_path: project_path.to_owned(),
                    registration_fingerprint: registration_fingerprint.to_owned(),
                    worktree_path: worktree_path.to_owned(),
                    generation: Some(generation.to_owned()),
                    session_name: session_name.to_owned(),
                    tmux_socket_name: tmux_socket_name.map(str::to_owned),
                    tmux_attach_mode,
                },
            );
        }
        // Same closed-scene fence as the other destructive confirmations,
        // held from authority creation through the identity-query
        // scheduling: a retained handle of a closed scene arms nothing.
        let _navigation = lock_live_navigation(&self.scene)?;
        if !is_canonical_kwt_generation(generation) {
            return Err(WorkspaceError::new(
                "Refresh KWT inventory before removing this worktree.",
            ));
        }
        let (host, resolved_endpoint, runtime, socket_name, resolved_attach_mode) =
            capture_kwt_worktree_removal_context(
                &self.scene.runtime,
                host_id,
                endpoint,
                repository,
                project_path,
                registration_fingerprint,
                worktree_path,
                generation,
                session_name,
                tmux_socket_name,
                tmux_attach_mode,
            )?;
        let mut pending = self
            .scene
            .pending_kwt_removal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let authority = self
            .scene
            .kwt_removal_generation
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        pending.take();
        // Record the capture's target before the task starts so a removal
        // of the same worktree completing mid-capture can fence the late
        // publication. Minting the authority and registering the intent
        // share this slot-lock critical section, so overlapping removal
        // requests serialize and cannot overwrite each other's intents.
        *self
            .scene
            .kwt_removal_capture_intent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(KwtRemovalCaptureIntent {
            authority,
            endpoint: resolved_endpoint.clone(),
            repository: repository.to_owned(),
            project_path: project_path.to_owned(),
            registration_fingerprint: registration_fingerprint.to_owned(),
            worktree_path: worktree_path.to_owned(),
            generation: generation.to_owned(),
        });
        drop(pending);
        let capture = KwtRemovalCapture {
            host,
            authority,
            endpoint: resolved_endpoint,
            runtime,
            repository: repository.to_owned(),
            project_path: project_path.to_owned(),
            registration_fingerprint: registration_fingerprint.to_owned(),
            worktree_path: worktree_path.to_owned(),
            generation: generation.to_owned(),
            session_name: session_name.to_owned(),
            socket_name,
            tmux_attach_mode: resolved_attach_mode,
        };
        let scene = Arc::clone(&self.scene);
        self.scene
            .runtime
            .refresh_runtime
            .spawn(
                "ghosthub-kwt-removal-identity",
                Box::new(move || capture_kwt_removal_authority(&scene, capture)),
            )
            .map_err(|error| WorkspaceError::new(format!("verify worktree session: {error}")))?;
        Ok(authority)
    }

    pub fn cancel_kwt_worktree_removal(&self) {
        remote_kwt::removal::cancel(&self.scene);
        let mut pending = self
            .scene
            .pending_kwt_removal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.scene
            .kwt_removal_generation
            .fetch_add(1, Ordering::AcqRel);
        *self
            .scene
            .kwt_removal_capture_intent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        pending.take();
    }

    /// Cancel the exact branch or pull-request listing owned by a project dialog.
    ///
    /// Cancellation invalidates the listing's publication generation and
    /// releases the KWT operation lane immediately. A late task completion is
    /// fenced by the removed ownership record and cannot settle a replacement.
    #[must_use]
    pub fn cancel_kwt_worktree_listing(&self, operation_id: u64) -> bool {
        if remote_kwt::cancel_listing(&self.scene, operation_id) {
            return true;
        }
        let listing = {
            let mut active = self
                .scene
                .runtime
                .kwt_worktree_listing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if active.as_ref().is_none_or(|listing| {
                // Another scene presenting this operation id is not the
                // owning dialog and must not release the owner's listing.
                listing.operation_id != operation_id || listing.scene_id != self.scene.id
            }) {
                return false;
            }
            let Some(listing) = active.take() else {
                return false;
            };
            listing
        };
        cancel_owned_kwt_listing(&self.scene, &listing);
        // The one step scene close skips: a live dialog wants fresh KWT
        // inventory after its cancelled listing.
        start_initial_kwt_refresh(&self.scene);
        true
    }

    /// Remove one exact non-main KWT worktree while preserving its Git branch.
    ///
    /// The operation revalidates the project, worktree generation, local
    /// runtime or SSH connection, and expected tmux state off the UI thread.
    /// Ghosthub terminates a freshly confirmed exact tmux identity first; KWT then requires that
    /// workspace session to remain absent while it removes the checkout under
    /// the same lifecycle fence used by guarded open.
    /// `force` must match the captured confirmation's `force_required` value.
    /// A clean confirmation never authorizes discarding changes made afterward.
    ///
    /// # Errors
    ///
    /// Returns an error for stale inventory, main worktrees, missing durable
    /// generation, or another KWT operation already in progress.
    #[allow(clippy::too_many_arguments)]
    pub fn remove_kwt_worktree(
        &self,
        host_id: &str,
        endpoint: &str,
        repository: &str,
        project_path: &str,
        registration_fingerprint: &str,
        worktree_path: &str,
        generation: &str,
        session_name: &str,
        authority: u64,
        force: bool,
    ) -> Result<(), WorkspaceError> {
        if !is_local_host_id(host_id) {
            return remote_kwt::removal::confirm(
                &self.scene,
                host_id,
                endpoint,
                repository,
                project_path,
                registration_fingerprint,
                worktree_path,
                generation,
                session_name,
                authority,
                force,
            );
        }
        if !is_canonical_kwt_generation(generation) {
            return Err(WorkspaceError::new(
                "Refresh KWT inventory before removing this worktree.",
            ));
        }
        let pending = take_pending_kwt_removal(
            &self.scene,
            authority,
            endpoint,
            repository,
            project_path,
            registration_fingerprint,
            worktree_path,
            generation,
            session_name,
            force,
        )?;
        let result = self.start_kwt_worktree_operation(
            host_id,
            endpoint,
            repository,
            project_path,
            registration_fingerprint,
            KwtWorktreeOperation::Remove {
                worktree_path: worktree_path.to_owned(),
                generation: generation.to_owned(),
                session_name: session_name.to_owned(),
                socket_name: pending.socket_name.clone(),
                tmux_attach_mode: pending.tmux_attach_mode,
                live_target: pending.live_target.clone(),
                operation_id: authority,
                force: pending.force_required,
            },
        );
        if result.is_err() {
            restore_pending_kwt_removal(&self.scene, pending);
        }
        result.map(|_| ())
    }

    #[allow(clippy::too_many_arguments)]
    fn start_kwt_worktree_operation(
        &self,
        host_id: &str,
        endpoint: &str,
        repository: &str,
        project_path: &str,
        registration_fingerprint: &str,
        operation: KwtWorktreeOperation,
    ) -> Result<u64, WorkspaceError> {
        if !is_local_host_id(host_id) {
            return remote_kwt::start_worktree(
                &self.scene,
                host_id,
                endpoint,
                repository,
                project_path,
                registration_fingerprint,
                operation,
            );
        }
        // KWT reservations are constructive entries: held through the
        // reservation and task scheduling so a close cannot interleave — a
        // retained handle of a closed scene fails here instead of starting
        // host-side work whose events would be discarded.
        let _navigation = lock_live_navigation(&self.scene)?;
        let task = reserve_kwt_worktree_operation(
            &self.scene,
            host_id,
            endpoint,
            repository,
            project_path,
            registration_fingerprint,
            operation,
        )?;
        let operation_id = task.operation_id;
        if task.is_listing() {
            *self
                .scene
                .runtime
                .kwt_worktree_listing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(KwtWorktreeListing {
                generation: task.generation,
                operation_id,
                scene_id: self.scene.id,
                cancellation: task.cancellation.clone(),
            });
        }
        let task_scene = Arc::clone(&self.scene);
        let background_task = task.clone();
        if let Err(error) = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-kwt-worktree-operation",
            Box::new(move || run_kwt_worktree_operation(&task_scene, &background_task)),
        ) {
            finish_kwt_worktree_operation(&self.scene, &task);
            return Err(WorkspaceError::new(format!(
                "start KWT worktree operation: {error}"
            )));
        }
        Ok(operation_id)
    }

    fn start_kwt_project_mutation(
        &self,
        host_id: &str,
        endpoint: &str,
        request: KwtProjectMutationRequest,
    ) -> Result<u64, WorkspaceError> {
        if !is_local_host_id(host_id) {
            return remote_kwt::mutate(&self.scene, host_id, endpoint, request);
        }
        // Same close fence as worktree operations: reservation and
        // scheduling complete before a concurrent close proceeds, or fail
        // after it.
        let _navigation = lock_live_navigation(&self.scene)?;
        let task = reserve_kwt_project_mutation(&self.scene, host_id, endpoint, request)?;
        let operation_id = task.operation_id;
        let task_scene = Arc::clone(&self.scene);
        if let Err(error) = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-kwt-project-mutation",
            Box::new(move || run_kwt_project_mutation(&task_scene, &task)),
        ) {
            finish_kwt_project_mutation(&self.scene, None);
            return Err(WorkspaceError::new(format!(
                "start KWT project operation: {error}"
            )));
        }
        Ok(operation_id)
    }

    /// Start the runtime event pump and the application-owned inventory
    /// cadence after the first frame.
    ///
    /// The pump, the timer, and every host read execute through the
    /// background refresh runtime. Calling this method never performs
    /// discovery itself and is idempotent for the lifetime of the workspace.
    ///
    /// # Errors
    ///
    /// Returns an error when the pump or the background cadence cannot be
    /// scheduled.
    pub fn start_inventory_cadence(&self) -> Result<(), WorkspaceError> {
        start_event_pump(&self.scene.runtime)?;
        let has_remote_hosts = !self
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        let local_config_guard = self
            .scene
            .runtime
            .local_config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let has_local_config = local_config_guard.is_some();
        let local_has_kwt = local_config_guard
            .as_ref()
            .is_some_and(|config| config.kwt_bundle().is_some());
        drop(local_config_guard);
        if !has_local_config && !has_remote_hosts {
            return Ok(());
        }
        if self
            .scene
            .runtime
            .inventory_cadence_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            && let Err(error) = schedule_inventory_refresh(&self.scene)
        {
            self.scene
                .runtime
                .inventory_cadence_started
                .store(false, Ordering::Release);
            return Err(WorkspaceError::new(format!(
                "schedule inventory refresh cadence: {error}"
            )));
        }
        let remote_has_kwt = has_remote_hosts && !self.scene.runtime.remote_kwt_bundles.is_empty();
        if (local_has_kwt || remote_has_kwt)
            && self
                .scene
                .runtime
                .kwt_cadence_started
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            && let Err(error) = schedule_kwt_refresh(&self.scene)
        {
            self.scene
                .runtime
                .kwt_cadence_started
                .store(false, Ordering::Release);
            return Err(WorkspaceError::new(format!(
                "schedule KWT refresh cadence: {error}"
            )));
        }
        Ok(())
    }

    /// Enable or suspend automatic inventory reads for the visible window.
    ///
    /// This changes only an in-memory flag. It never starts discovery and is
    /// therefore safe to call from the window-activation callback.
    pub fn set_inventory_polling_enabled(&self, enabled: bool) {
        self.scene
            .inventory_polling_enabled
            .store(enabled, Ordering::Release);
    }

    /// Record whether this scene's window is currently focused. Only a focused
    /// window observes tmux's active client and acknowledges completed (`Done`)
    /// agent turns.
    pub fn set_window_focused(&self, focused: bool) {
        agent_attention::on_window_focus_changed(&self.scene, focused);
    }

    fn refresh_if_ready(&self) -> Result<bool, WorkspaceError> {
        if !self.host_is_ready() || refresh_is_in_flight(&self.scene.runtime) {
            return Ok(false);
        }
        let input = self.capture_local_refresh_input().ok_or_else(|| {
            WorkspaceError::new("preview workspace cannot refresh the local host")
        })?;
        Ok(self.start_refresh(input, RefreshPresentation::PreserveReady))
    }

    fn host_is_ready(&self) -> bool {
        self.scene
            .runtime
            .hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|host| is_local_host_id(&host.id) && host.connection == HostConnectionState::Ready)
    }

    /// Cancel the active local inventory refresh, if one is connecting.
    ///
    /// Returns `true` when an active refresh was cancelled.
    #[must_use]
    pub fn cancel_refresh(&self) -> bool {
        // A closed scene's retained handle cannot cancel the shared
        // refresh out from under live scenes; rejected, not performed.
        let Ok(_navigation) = lock_live_navigation(&self.scene) else {
            return false;
        };
        cancel_refresh(&self.scene.runtime)
    }

    /// Refresh shared inventory after a completed host-side mutation,
    /// re-anchoring on any surviving scene when the initiating scene
    /// closed before the mutation finished — the mutation succeeded, so
    /// surviving scenes must not be left with stale inventory.
    ///
    /// # Errors
    ///
    /// Returns the initiating scene's refresh error when no surviving
    /// scene could refresh either.
    pub(crate) fn refresh_reanchored(&self) -> Result<(), WorkspaceError> {
        let first = match self.refresh() {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        for scene in live_scenes(&self.scene.runtime) {
            if Arc::ptr_eq(&scene, &self.scene) {
                continue;
            }
            let survivor = Self { scene };
            if survivor.refresh().is_ok() {
                return Ok(());
            }
        }
        Err(first)
    }

    /// The active presentation's selection, and whether its tmux attachment
    /// can verify its exact client for client-guarded commands.
    fn active_presentation(&self) -> (Option<SessionSelection>, bool) {
        let remote = self
            .scene
            .remote_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|active| {
                (
                    active.selection.clone(),
                    active
                        .attached_tmux_client
                        .as_ref()
                        .is_some_and(|attached| attached.client().is_some()),
                )
            });
        remote
            .or_else(|| {
                self.scene
                    .attachment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .active()
                    .map(|active| {
                        (
                            active.request.selection(),
                            active
                                .request
                                .attached_tmux_client
                                .as_ref()
                                .is_some_and(|attached| attached.client().is_some()),
                        )
                    })
            })
            .map_or((None, false), |(selection, guard)| (Some(selection), guard))
    }

    #[must_use]
    pub fn snapshot(&self) -> WorkspaceSnapshot {
        read_scene_revision_consistent(&self.scene.runtime, &self.scene, |revision| {
            let mut hosts = self
                .scene
                .runtime
                .hosts
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let current_runtime = self
                .scene
                .runtime
                .host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .map(|published| {
                    (
                        published.value.snapshot.endpoint().clone(),
                        published.value.snapshot.runtime().clone(),
                    )
                });
            project_herdr_lifecycle(
                &mut hosts,
                current_runtime.as_ref(),
                &self.scene.runtime.herdr_lifecycle,
            );
            // Snapshot fields must be owned before crossing into the
            // attachment locks. Presentation transitions take attachment
            // before publishing state, so retaining an RwLock guard here
            // would invert that order and could deadlock the UI.
            let mut content = {
                self.scene
                    .state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            };
            let selected_host = {
                self.scene
                    .selected_host
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            };
            let notice = {
                self.scene
                    .terminal_notice
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            }
            .or_else(|| remote_recovery::notice(&self.scene));
            let (active_selection, tmux_client_guard) = self.active_presentation();
            let retained_selections = {
                let mut selections = self
                    .scene
                    .retained_presentations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .selections();
                selections.extend(
                    self.scene
                        .remote_retained
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .selections(),
                );
                selections
            };
            agent_attention::project_inventory(&self.scene.runtime, &mut hosts, &mut content);
            rex::project_inventory(&self.scene, &mut hosts);
            let mut local_t3 = t3::local_only_host(&self.scene.runtime, &hosts);
            let (t3_watched_threads, unwatched_t3_attention_count) = t3::project_inventory(
                &self.scene.runtime,
                local_t3.iter_mut().map(Box::as_mut).chain(&mut hosts),
            );
            let rex_window =
                rex::snapshot(&self.scene).or_else(|| herdr_tab::snapshot(&self.scene));
            let active_selection = rex_window
                .as_ref()
                .map(|w| w.selection.clone())
                .or(active_selection);
            WorkspaceSnapshot {
                revision,
                appearance: self.effective_appearance(),
                content,
                hosts,
                selected_host,
                notice,
                active_selection,
                retained_selections,
                rex_window,
                tmux_client_guard,
                local_t3,
                t3_watched_threads,
                unwatched_t3_attention_count,
            }
        })
    }

    /// Begin an attach-only presentation for one discovered session.
    ///
    /// # Errors
    ///
    /// Returns an error if another presentation is active or the requested
    /// session is not in the latest resolved inventory.
    pub fn attach(&self, selection: &SessionSelection) -> Result<(), WorkspaceError> {
        self.attach_with_mode(selection, false)
    }

    /// Begin an attach-only relaunch restoration for one saved session.
    ///
    /// Unlike [`Workspace::attach`], restoring a protected PR worktree probes
    /// its exact tmux socket before invoking `kwt pr attach` and refuses to
    /// create a missing session.
    ///
    /// # Errors
    ///
    /// Returns an error if another presentation is active or the requested
    /// session is not in the latest resolved inventory.
    pub fn attach_restored(&self, selection: &SessionSelection) -> Result<(), WorkspaceError> {
        self.attach_with_mode(selection, true)
    }

    /// Whether an asynchronous attachment started at `navigation_generation` is
    /// still in flight for this scene.
    #[must_use]
    pub fn has_pending_attachment(&self, navigation_generation: u64) -> bool {
        if !self.navigation_intent_is_current(navigation_generation) {
            return false;
        }
        // A Rex window that errored before delivering a layout already cleared
        // its remote attachment registration even though scene state remains
        // `Attaching` so interactive Rex opens can show their error overlay.
        if rex::snapshot(&self.scene).is_some_and(|rex| rex.error.is_some()) {
            return false;
        }
        let local_attaching = matches!(
            &*self
                .scene
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            WorkspaceContent::Attaching { .. }
        );
        if local_attaching {
            return true;
        }
        self.scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .any(|entry| {
                entry.attachment_attempts.iter().any(|attempt| {
                    attempt.scene == self.scene.id
                        && attempt.navigation_generation == navigation_generation
                        && !attempt.cancellation.is_cancelled()
                })
            })
    }

    fn attach_with_mode(
        &self,
        selection: &SessionSelection,
        attach_only: bool,
    ) -> Result<(), WorkspaceError> {
        if selection.kind() == SessionKind::Rex {
            return rex::open(self, selection);
        }
        if selection.kind() == SessionKind::HerdrCore
            && host::herdr_core::is_tab_address(selection.session())
        {
            return herdr_tab::open(self, selection);
        }
        if self.is_remote_host(selection.host_id()) {
            if self
                .scene
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .active()
                .is_some()
            {
                return Err(WorkspaceError::new(
                    "a terminal presentation is already open",
                ));
            }
            if attach_only
                && selection.tmux_attach_mode() == Some(host::KwtTmuxAttachMode::Protected)
            {
                return remote_workspace::open_protected_restore(self, selection);
            }
            return self.switch_session(selection);
        }
        let _navigation = lock_live_navigation(&self.scene)?;
        if self
            .scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
            .is_some()
        {
            return Err(WorkspaceError::new(
                "a terminal presentation is already open",
            ));
        }
        let navigation_generation = self.begin_navigation();
        let (key, mut request) = self.navigation_target(selection)?;
        if attach_only && let Some(request) = request.as_mut() {
            request.attach_only = true;
        }
        match request {
            None if self.activate_retained_presentation(&key, None)? => Ok(()),
            None => Err(WorkspaceError::new(
                "the retained terminal presentation is no longer available",
            )),
            Some(request) => self.start_attachment(request, None, navigation_generation),
        }
    }

    /// Select another presentation, retaining the current ordinary tmux client.
    ///
    /// A presentation that has already been opened is restored synchronously.
    /// The first visit still performs a fresh identity check immediately before
    /// launching its ordinary client.
    ///
    /// # Errors
    ///
    /// Returns an error if the requested session is absent from the latest
    /// inventory or the replacement attachment cannot be started.
    pub fn switch_session(&self, selection: &SessionSelection) -> Result<(), WorkspaceError> {
        if selection.kind() == SessionKind::Herdr
            && herdr_operation_pending_for_selection(&self.scene.runtime, selection)
        {
            return Err(WorkspaceError::new(
                "this Herdr session is already starting or changing lifecycle",
            ));
        }
        if selection.kind() == SessionKind::Rex {
            return rex::open(self, selection);
        }
        if selection.kind() == SessionKind::HerdrCore
            && host::herdr_core::is_tab_address(selection.session())
        {
            return herdr_tab::open(self, selection);
        }
        if self.is_remote_host(selection.host_id()) {
            if selection.tmux_attach_mode() == Some(host::KwtTmuxAttachMode::Protected) {
                return remote_workspace::open_protected_selection(self, selection);
            }
            // Keep connection capture and operation registration in one publication fence.
            let _publication = self
                .scene
                .runtime
                .remote_publication
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _navigation = lock_live_navigation(&self.scene)?;
            if selection.kind() == SessionKind::Tmux {
                runtime::require_remote_tmux_selection(&self.scene.runtime, selection)?;
            }
            let navigation_generation = self.begin_navigation();
            self.settle_local_navigation_before_remote()?;
            let current_key = self.remote_presentation_key(selection);
            let active_matches = self
                .scene
                .remote_active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .is_some_and(|active| {
                    current_key.as_ref().map_or_else(
                        || active.selection == selection.remote_client(),
                        |key| active.key == *key,
                    )
                });
            if active_matches {
                return self.refresh_active_remote_selection(selection, current_key.as_ref());
            }
            if self.activate_remote_retained(selection, current_key.as_ref())? {
                return Ok(());
            }
            if selection.kind() == SessionKind::Herdr {
                let request = capture_remote_herdr_attach_request(&self.scene.runtime, selection)?;
                return self.start_remote_herdr_attachment(request, navigation_generation);
            }
            if selection.kind() == SessionKind::HerdrCore {
                let request =
                    capture_remote_herdr_core_attach_request(&self.scene.runtime, selection)?;
                return self.start_remote_herdr_core_attachment(request, navigation_generation);
            }
            if selection.kind() == SessionKind::Zellij {
                let request = capture_remote_zellij_attach_request(&self.scene.runtime, selection)?;
                return self.start_remote_zellij_attachment(request, navigation_generation);
            }
            if current_key.is_none()
                && selection.worktree_path().is_some()
                && selection.worktree_generation().is_none()
            {
                return remote_workspace::open_directory(self, selection, navigation_generation);
            }
            let request = capture_remote_tmux_attach_request(&self.scene.runtime, selection)?;
            return self.start_remote_tmux_attachment(request, navigation_generation);
        }
        // Suppression changes the active presentation under this same fence.
        let _navigation = lock_live_navigation(&self.scene)?;
        if self
            .scene
            .remote_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            let (key, request) = self.navigation_target(selection)?;
            let navigation_generation = self.begin_navigation();
            self.scene
                .attachment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .invalidate();
            if self.activate_retained_over_remote(&key)? {
                return Ok(());
            }
            let Some(request) = request else {
                return Err(WorkspaceError::new(
                    "the retained terminal presentation is no longer available",
                ));
            };
            return self.start_attachment_over_remote(request, navigation_generation);
        }
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        self.switch_session_locked(selection)
    }

    fn is_remote_host(&self, host_id: &str) -> bool {
        self.scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(host_id)
    }

    fn remote_presentation_key(
        &self,
        selection: &SessionSelection,
    ) -> Option<RemotePresentationKey> {
        let entries = self
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let context = entries.get(selection.host_id())?.context.as_ref()?;
        if context.snapshot.endpoint() != selection.endpoint() {
            return None;
        }
        let session_identity = match selection.kind() {
            SessionKind::Tmux => RemoteSessionIdentity::tmux(
                selection.remote_tmux_server().ok()?,
                context
                    .snapshot
                    .sessions_on(selection.remote_tmux_server().ok()?)
                    .iter()
                    .find(|session| session.name() == selection.session())?
                    .identity()
                    .clone(),
            ),
            SessionKind::Herdr => {
                let session = context.snapshot.herdr().sessions().iter().find(|session| {
                    session.name() == selection.session()
                        && session.state() == HerdrSessionState::Running
                })?;
                RemoteSessionIdentity::Herdr {
                    name: session.name().to_owned(),
                    is_default: session.is_default(),
                    session_directory: session.session_directory().to_owned(),
                    socket_path: session.socket_path().to_owned(),
                }
            }
            SessionKind::HerdrCore => RemoteSessionIdentity::HerdrCore(
                context
                    .snapshot
                    .herdr_core()
                    .rows()
                    .iter()
                    .find(|row| !row.is_tab && row.address == selection.session())?
                    .address
                    .clone(),
            ),
            SessionKind::Zellij => RemoteSessionIdentity::Zellij(
                context
                    .snapshot
                    .zellij()
                    .sessions()
                    .iter()
                    .find(|session| session.name() == selection.session())?
                    .name()
                    .to_owned(),
            ),
            SessionKind::Rex => return None,
        };
        Some(RemotePresentationKey {
            host_id: selection.host_id().to_owned(),
            endpoint: selection.endpoint().to_owned(),
            route_identity: context.snapshot.route_identity().to_owned(),
            lease_generation: context.snapshot.lease_generation(),
            session_identity,
        })
    }

    fn refresh_active_remote_selection(
        &self,
        selection: &SessionSelection,
        current_key: Option<&RemotePresentationKey>,
    ) -> Result<(), WorkspaceError> {
        self.scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .invalidate();
        let surface = self
            .scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
            .map(TerminalWorker::surface_handle)
            .ok_or_else(|| WorkspaceError::new("the active remote presentation is unavailable"))?;
        let mut remote_active = self
            .scene
            .remote_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(active) = remote_active.as_mut() else {
            return Err(WorkspaceError::new(
                "the active remote presentation changed while selecting it",
            ));
        };
        active.navigation_generation = self.scene.navigation_generation.load(Ordering::Acquire);
        if current_key.is_some_and(|key| active.key == *key) && active.selection != *selection {
            active.selection = active.key.selection(selection.kind(), selection.session());
            set_scene_state(
                &self.scene,
                WorkspaceContent::Terminal {
                    host_id: selection.host_id().to_owned(),
                    endpoint: selection.endpoint().to_owned(),
                    session: selection.session().to_owned(),
                    kind: selection.kind(),
                    presentation_id: active.presentation_id,
                    surface,
                },
            );
        }
        Ok(())
    }

    fn activate_remote_retained(
        &self,
        selection: &SessionSelection,
        current_key: Option<&RemotePresentationKey>,
    ) -> Result<bool, WorkspaceError> {
        let presentation = {
            let mut retained = self
                .scene
                .remote_retained
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            current_key.and_then(|key| retained.take(key)).or_else(|| {
                current_key
                    .is_none()
                    .then(|| retained.take_for_selection(selection))
                    .flatten()
            })
        };
        let Some(mut presentation) = presentation else {
            return Ok(false);
        };
        if current_key.is_some() {
            presentation.active.selection = presentation
                .active
                .key
                .selection(selection.kind(), selection.session());
        }
        presentation.worker.set_clipboard_writes_enabled(true);
        if let Err(error) = publish_remote_worker_with_host(
            &self.scene,
            presentation.worker,
            presentation.active.key.clone(),
            &presentation.active.selection,
            presentation.active.lease.clone(),
            presentation.active.presentation_id,
            presentation.active.term,
            presentation.active.identity_mismatch_marker.clone(),
            presentation.active.attached_tmux_client.clone(),
            presentation.active.host.clone(),
            None,
        ) {
            let RemotePublishError { error, worker } = *error;
            presentation.worker = worker;
            presentation.worker.set_clipboard_writes_enabled(false);
            insert_remote_retained_presentation(
                &self.scene.runtime,
                &self.scene.remote_retained,
                presentation,
            );
            return Err(error);
        }
        Ok(true)
    }

    fn start_attachment_over_remote(
        &self,
        request: AttachRequest,
        navigation_generation: u64,
    ) -> Result<(), WorkspaceError> {
        let generation = {
            let mut attachment = self
                .scene
                .attachment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self
                .scene
                .remote_active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_none()
            {
                return Err(WorkspaceError::new(
                    "the remote terminal presentation is no longer active",
                ));
            }
            attachment
                .reserve_with_fallback(request.clone(), AttachTerm::Xterm256Color, None)
                .ok_or_else(|| WorkspaceError::new("a terminal presentation is already opening"))?
        };
        let scene = Arc::clone(&self.scene);
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-terminal-cross-host-attach".to_owned())
            .spawn(move || {
                run_attach_over_remote(
                    &scene,
                    &request,
                    AttachTerm::Xterm256Color,
                    generation,
                    navigation_generation,
                );
            })
        {
            self.scene
                .attachment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear_if_current(generation);
            return Err(WorkspaceError::new(format!("start attach task: {error}")));
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one activation's replacement, retirement, and retention read as a single swap"
    )]
    fn activate_retained_over_remote(&self, key: &PresentationKey) -> Result<bool, WorkspaceError> {
        let Some(presentation) = self
            .scene
            .retained_presentations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take(key)
        else {
            return Ok(false);
        };
        let snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let mut attachment = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(generation) =
            reserve_retained_attachment(&mut attachment, &presentation.attachment, None)
        else {
            reinsert_retained_presentation(&self.scene, presentation);
            return Err(WorkspaceError::new(
                "a terminal presentation is already opening",
            ));
        };
        let geometry = self
            .scene
            .terminal_geometry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(error) = presentation.worker.resize_with_metadata(
            geometry.grid,
            geometry.sequence,
            geometry.pixels,
        ) {
            attachment.clear_if_current(generation);
            reinsert_retained_presentation(&self.scene, presentation);
            return Err(WorkspaceError::from_worker(&error));
        }
        let mut remote_active = self
            .scene
            .remote_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(active_remote) = remote_active.as_ref() else {
            attachment.clear_if_current(generation);
            reinsert_retained_presentation(&self.scene, presentation);
            return Err(WorkspaceError::new(
                "the remote terminal presentation is no longer active",
            ));
        };
        let mut workers = self
            .scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if workers.generation() != active_remote.worker_generation {
            attachment.clear_if_current(generation);
            reinsert_retained_presentation(&self.scene, presentation);
            return Err(WorkspaceError::new(
                "the remote terminal presentation changed while switching",
            ));
        }
        let selection = presentation.attachment.request.selection();
        let term = presentation.attachment.term;
        let surface = presentation.worker.surface_handle();
        let presentation_id = presentation.presentation_id;
        presentation.worker.set_clipboard_writes_enabled(true);
        let (_, previous_worker) = workers.replace(presentation.worker);
        reconcile_active_worker_terminal_settings(&self.scene.runtime, &workers);
        let previous_remote = remote_active.take();
        clear_pending_paste(&self.scene);
        set_terminal_notice(&self.scene, term);
        set_scene_state(
            &self.scene,
            WorkspaceContent::Terminal {
                host_id: selection.host_id().to_owned(),
                endpoint: selection.endpoint().to_owned(),
                session: selection.session().to_owned(),
                kind: selection.kind(),
                presentation_id,
                surface,
            },
        );
        drop(workers);
        drop(remote_active);
        drop(geometry);
        drop(attachment);
        match (previous_worker, previous_remote) {
            (Some(worker), Some(active)) if active.retainable => {
                retire_clipboard_writes(&self.scene, &worker);
                let _cancelled = worker.cancel_paste();
                insert_remote_retained_presentation(
                    &self.scene.runtime,
                    &self.scene.remote_retained,
                    RemoteRetainedPresentation { active, worker },
                );
            }
            // A dropped previous worker retires the same way.
            (Some(worker), _) => retire_clipboard_writes(&self.scene, &worker),
            _ => {}
        }
        drop(snapshot_write);
        Ok(true)
    }

    /// Open one exact registered KWT worktree through KWT's repair-or-open
    /// path. The resulting presentation is an ordinary tmux client and is
    /// retained exactly like a directly discovered tmux presentation.
    ///
    /// # Errors
    ///
    /// Returns an error when the host, project, or durable worktree identity
    /// no longer matches current authoritative inventory.
    #[allow(clippy::too_many_arguments)]
    pub fn open_kwt_worktree(
        &self,
        host_id: &str,
        endpoint: &str,
        repository: &str,
        project_path: &str,
        registration_fingerprint: &str,
        worktree_path: &str,
        generation: Option<&str>,
        session_name: &str,
        tmux_socket_name: Option<&str>,
        tmux_attach_mode: host::KwtTmuxAttachMode,
    ) -> Result<(), WorkspaceError> {
        if self.is_remote_host(host_id) {
            return remote_workspace::open_worktree(
                self,
                host_id,
                endpoint,
                repository,
                project_path,
                registration_fingerprint,
                worktree_path,
                generation,
                session_name,
                tmux_socket_name,
                tmux_attach_mode,
            );
        }
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let _navigation = lock_live_navigation(&self.scene)?;
        let request = capture_kwt_worktree_request(
            &self.scene,
            host_id,
            endpoint,
            repository,
            project_path,
            registration_fingerprint,
            worktree_path,
            generation,
            session_name,
            tmux_socket_name,
            tmux_attach_mode,
        )?;
        let worktree_key = request.presentation_key();
        let equivalent_tmux_key = equivalent_tmux_presentation_key(&self.scene.runtime, &request);
        let key = equivalent_tmux_key
            .filter(|key| presentation_is_open(&self.scene, key))
            .unwrap_or(worktree_key);
        if self
            .scene
            .remote_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            let navigation_generation = self.begin_navigation();
            self.scene
                .attachment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .invalidate();
            if self.activate_retained_over_remote(&key)? {
                return Ok(());
            }
            return self.start_attachment_over_remote(request, navigation_generation);
        }
        if self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
            .is_some_and(|active| active.request.presentation_key() == key)
        {
            return Ok(());
        }
        let navigation_generation = self.begin_navigation();
        let already_open = self
            .scene
            .retained_presentations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&key);
        let in_flight_fallback = self.supersede_inflight_attachment()?;
        let visible_previous = self.retain_active_presentation()?;
        let previous = in_flight_fallback.or(visible_previous);
        let fallback = previous.clone().map(|presentation| FallbackAuthority {
            presentation,
            target: key.clone(),
            navigation_generation,
        });
        match self.activate_retained_presentation(&key, fallback.clone()) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => {
                if let Some(previous) = previous {
                    let _restored = self.activate_retained_presentation(&previous, None);
                }
                return Err(error);
            }
        }
        if already_open {
            if let Some(previous) = previous {
                let _restored = self.activate_retained_presentation(&previous, None);
            }
            return Err(WorkspaceError::new(
                "the retained worktree presentation is no longer available",
            ));
        }
        self.start_attachment(request, fallback, navigation_generation)
    }

    fn switch_session_locked(&self, selection: &SessionSelection) -> Result<(), WorkspaceError> {
        let same_visible_selection = matches!(
            self.scene
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            WorkspaceContent::Terminal { host_id, endpoint, session, kind, .. }
                if host_id == selection.host_id()
                    && endpoint == selection.endpoint()
                    && session == selection.session()
                    && kind == selection.kind()
        );
        let has_active_attachment = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
            .is_some();
        if same_visible_selection && !has_active_attachment {
            return Ok(());
        }
        if selection.kind() == SessionKind::Herdr
            && herdr_operation_pending_for_selection(&self.scene.runtime, selection)
        {
            return Err(WorkspaceError::new(
                "this Herdr session is already starting or changing lifecycle",
            ));
        }

        let (key, request) = self.navigation_target(selection)?;
        if self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
            .is_some_and(|active| active.request.presentation_key() == key)
        {
            return Ok(());
        }
        let navigation_generation = self.begin_navigation();
        let already_open = self
            .scene
            .retained_presentations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&key);
        let in_flight_fallback = self.supersede_inflight_attachment()?;
        let visible_previous = self.retain_active_presentation()?;
        let previous = in_flight_fallback.or(visible_previous);
        let fallback = previous.clone().map(|presentation| FallbackAuthority {
            presentation,
            target: key.clone(),
            navigation_generation,
        });
        match self.activate_retained_presentation(&key, fallback.clone()) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => {
                if let Some(previous) = previous {
                    let _restored = self.activate_retained_presentation(&previous, None);
                }
                return Err(error);
            }
        }
        if already_open {
            if let Some(previous) = previous {
                let _restored = self.activate_retained_presentation(&previous, None);
            }
            return Err(WorkspaceError::new(
                "the retained terminal presentation is no longer available",
            ));
        }
        let Some(request) = request else {
            if let Some(previous) = previous {
                let _restored = self.activate_retained_presentation(&previous, None);
            }
            return Err(WorkspaceError::new(
                "the retained terminal presentation is no longer available",
            ));
        };
        self.start_attachment(request, fallback, navigation_generation)
    }

    /// Create or attach to one exact tmux session with a consumed
    /// one-shot authority.
    ///
    /// Existing visible presentations are retained and restored if the new
    /// client cannot be established. Once the atomic client is launched,
    /// failure never reruns creation or destroys the resulting session.
    ///
    /// # Errors
    ///
    /// Returns an error when the name is invalid, the selected endpoint
    /// changed, the host has no admitted inventory, a matching session is
    /// already present, or the creation task cannot be started.
    pub fn create_session(
        &self,
        host_id: &str,
        endpoint: &str,
        name: &str,
    ) -> Result<(), WorkspaceError> {
        let _publication = self
            .scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let name =
            SessionName::parse(name).map_err(|error| WorkspaceError::new(error.to_string()))?;
        let navigation = lock_live_navigation(&self.scene)?;
        if self.is_remote_host(host_id) {
            let request =
                capture_remote_tmux_create_request(&self.scene.runtime, host_id, endpoint, name)?;
            return self.start_remote_tmux_launch(request, navigation);
        }
        let request = capture_create_request(&self.scene, host_id, endpoint, name)?;
        let navigation_generation = self.begin_navigation();
        let in_flight_fallback = self.supersede_inflight_attachment()?;
        let visible_previous = self.retain_active_presentation()?;
        let previous = in_flight_fallback.or(visible_previous);
        let cancellation = CancellationToken::new();
        *self
            .scene
            .pending_creation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(PendingCreation {
            navigation_generation,
            previous: previous.clone(),
            cancellation: cancellation.clone(),
            herdr_operation: None,
        });
        clear_terminal_notice(&self.scene);
        set_scene_state(
            &self.scene,
            WorkspaceContent::Attaching {
                host_id: request.host_id.clone(),
                endpoint: request.endpoint.name().to_owned(),
                session: request.name.as_str().to_owned(),
                kind: SessionKind::Tmux,
            },
        );

        let scene = Arc::clone(&self.scene);
        let spawn_request = request.clone();
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-terminal-create".to_owned())
            .spawn(move || {
                run_create(&scene, &spawn_request, navigation_generation, &cancellation);
            })
        {
            drop(navigation);
            restore_inventory_after_creation_failure(
                &self.scene,
                None,
                navigation_generation,
                format!("start tmux creation task: {error}"),
            );
            return Err(WorkspaceError::new(format!(
                "start tmux creation task: {error}"
            )));
        }
        Ok(())
    }

    /// Launch one new named Herdr session and attach its ordinary client.
    ///
    /// The launch authority is consumed once. Failure never repeats the
    /// constructive action automatically.
    ///
    /// # Errors
    ///
    /// Returns an error when the name is invalid, Herdr is unavailable, the
    /// endpoint changed, or the task cannot be started.
    pub fn create_herdr_session(
        &self,
        host_id: &str,
        endpoint: &str,
        name: &str,
    ) -> Result<(), WorkspaceError> {
        let name = HerdrSessionName::parse(name)
            .map_err(|error| WorkspaceError::new(error.to_string()))?;
        let _publication = self
            .scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation = lock_live_navigation(&self.scene)?;
        if self.is_remote_host(host_id) {
            let request =
                capture_remote_herdr_create_request(&self.scene.runtime, host_id, endpoint, name)?;
            return self.start_remote_herdr_launch(request, navigation);
        }
        let request = capture_herdr_create_request(&self.scene, host_id, endpoint, name)?;
        self.start_herdr_launch(&request, navigation)
    }

    /// Create one named Zellij session and attach its ordinary client.
    ///
    /// # Errors
    ///
    /// Returns an error when the name is invalid, Zellij or the selected host
    /// is unavailable, another session operation is active, or the background
    /// launch task cannot be started.
    pub fn create_zellij_session(
        &self,
        host_id: &str,
        endpoint: &str,
        name: &str,
    ) -> Result<(), WorkspaceError> {
        let name = ZellijSessionName::parse(name)
            .map_err(|error| WorkspaceError::new(error.to_string()))?;
        let _publication = self
            .scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let navigation = lock_live_navigation(&self.scene)?;
        if self.is_remote_host(host_id) {
            let request =
                capture_remote_zellij_create_request(&self.scene.runtime, host_id, endpoint, name)?;
            return self.start_remote_zellij_launch(request, navigation);
        }
        let request = capture_zellij_create_request(&self.scene, host_id, endpoint, name)?;
        let navigation_generation = self.begin_navigation();
        let in_flight_fallback = self.supersede_inflight_attachment()?;
        let visible_previous = self.retain_active_presentation()?;
        let previous = in_flight_fallback.or(visible_previous);
        let cancellation = CancellationToken::new();
        *self
            .scene
            .pending_creation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(PendingCreation {
            navigation_generation,
            previous,
            cancellation: cancellation.clone(),
            herdr_operation: None,
        });
        clear_terminal_notice(&self.scene);
        set_scene_state(
            &self.scene,
            WorkspaceContent::Attaching {
                host_id: request.host_id.clone(),
                endpoint: request.endpoint.name().to_owned(),
                session: request.name.as_str().to_owned(),
                kind: SessionKind::Zellij,
            },
        );
        let scene = Arc::clone(&self.scene);
        let spawn_request = request.clone();
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-zellij-create".to_owned())
            .spawn(move || {
                run_zellij_create(&scene, &spawn_request, navigation_generation, &cancellation);
            })
        {
            drop(navigation);
            restore_inventory_after_creation_failure(
                &self.scene,
                None,
                navigation_generation,
                format!("start Zellij creation task: {error}"),
            );
            return Err(WorkspaceError::new(format!(
                "start Zellij creation task: {error}"
            )));
        }
        Ok(())
    }

    /// Restart one stopped Herdr session and attach the launched client.
    ///
    /// Restart consumes the same one-shot constructive authority as creation,
    /// but only after the stopped record and its configuration paths are
    /// revalidated.
    ///
    /// # Errors
    ///
    /// Returns an error when the selected session is no longer stopped, the
    /// endpoint changed, or the launch task cannot be started.
    pub fn restart_herdr_session(
        &self,
        selection: &SessionSelection,
    ) -> Result<(), WorkspaceError> {
        let _publication = self
            .scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation = lock_live_navigation(&self.scene)?;
        if herdr_operation_pending_for_selection(&self.scene.runtime, selection) {
            return Err(WorkspaceError::new(
                "this Herdr session is already starting or changing lifecycle",
            ));
        }
        if self.is_remote_host(selection.host_id()) {
            let request = capture_remote_herdr_restart_request(&self.scene.runtime, selection)?;
            return self.start_remote_herdr_launch(request, navigation);
        }
        let request = capture_herdr_restart_request(&self.scene, selection)?;
        self.start_herdr_launch(&request, navigation)
    }

    fn start_remote_herdr_launch(
        &self,
        request: RemoteHerdrCreateRequest,
        navigation: NavigationFence<'_>,
    ) -> Result<(), WorkspaceError> {
        self.reserve_remote_constructive()?;
        let navigation_generation = self.begin_navigation();
        let cancellation = CancellationToken::new();
        let launched = match register_remote_constructive(
            &self.scene.runtime,
            self.scene.id,
            &request.host_id,
            request.connection_generation,
            &request.snapshot,
            navigation_generation,
            &cancellation,
            request.constructive_target(),
        ) {
            Ok(launched) => launched,
            Err(error) => {
                self.scene
                    .runtime
                    .remote_constructive_in_flight
                    .store(false, Ordering::Release);
                return Err(error);
            }
        };
        if let Err(error) = self.settle_local_navigation_before_remote() {
            cancellation.cancel();
            clear_remote_constructive_registration(&self.scene.runtime, &request.host_id);
            self.scene
                .runtime
                .remote_constructive_in_flight
                .store(false, Ordering::Release);
            return Err(error);
        }
        set_remote_herdr_launch_pending(
            &self.scene.runtime,
            &request.host_id,
            request.name.as_str(),
            true,
        );
        let pending_host_id = request.host_id.clone();
        let pending_name = request.name.as_str().to_owned();
        let scene = Arc::clone(&self.scene);
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-remote-herdr-launch".to_owned())
            .spawn(move || {
                run_remote_herdr_create(
                    &scene,
                    &request,
                    navigation_generation,
                    &cancellation,
                    &launched,
                );
            })
        {
            clear_remote_constructive_registration(&self.scene.runtime, &pending_host_id);
            self.scene
                .runtime
                .remote_constructive_in_flight
                .store(false, Ordering::Release);
            set_remote_herdr_launch_pending(
                &self.scene.runtime,
                &pending_host_id,
                &pending_name,
                false,
            );
            drop(navigation);
            return Err(WorkspaceError::new(format!(
                "start remote Herdr launch task: {error}"
            )));
        }
        drop(navigation);
        Ok(())
    }

    fn start_remote_tmux_launch(
        &self,
        request: RemoteTmuxCreateRequest,
        navigation: NavigationFence<'_>,
    ) -> Result<(), WorkspaceError> {
        self.reserve_remote_constructive()?;
        let navigation_generation = self.begin_navigation();
        let cancellation = CancellationToken::new();
        let launched = match register_remote_constructive(
            &self.scene.runtime,
            self.scene.id,
            &request.host_id,
            request.connection_generation,
            &request.snapshot,
            navigation_generation,
            &cancellation,
            request.constructive_target(),
        ) {
            Ok(launched) => launched,
            Err(error) => {
                self.scene
                    .runtime
                    .remote_constructive_in_flight
                    .store(false, Ordering::Release);
                return Err(error);
            }
        };
        if let Err(error) = self.settle_local_navigation_before_remote() {
            cancellation.cancel();
            clear_remote_constructive_registration(&self.scene.runtime, &request.host_id);
            self.scene
                .runtime
                .remote_constructive_in_flight
                .store(false, Ordering::Release);
            return Err(error);
        }
        let pending_host_id = request.host_id.clone();
        let scene = Arc::clone(&self.scene);
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-remote-tmux-launch".to_owned())
            .spawn(move || {
                run_remote_tmux_create(
                    &scene,
                    &request,
                    navigation_generation,
                    &cancellation,
                    &launched,
                );
            })
        {
            clear_remote_constructive_registration(&self.scene.runtime, &pending_host_id);
            self.scene
                .runtime
                .remote_constructive_in_flight
                .store(false, Ordering::Release);
            drop(navigation);
            return Err(WorkspaceError::new(format!(
                "start remote tmux launch task: {error}"
            )));
        }
        drop(navigation);
        Ok(())
    }

    fn start_remote_zellij_launch(
        &self,
        request: RemoteZellijCreateRequest,
        navigation: NavigationFence<'_>,
    ) -> Result<(), WorkspaceError> {
        self.reserve_remote_constructive()?;
        let navigation_generation = self.begin_navigation();
        let cancellation = CancellationToken::new();
        let launched = match register_remote_constructive(
            &self.scene.runtime,
            self.scene.id,
            &request.host_id,
            request.connection_generation,
            &request.snapshot,
            navigation_generation,
            &cancellation,
            request.constructive_target(),
        ) {
            Ok(launched) => launched,
            Err(error) => {
                self.scene
                    .runtime
                    .remote_constructive_in_flight
                    .store(false, Ordering::Release);
                return Err(error);
            }
        };
        if let Err(error) = self.settle_local_navigation_before_remote() {
            cancellation.cancel();
            clear_remote_constructive_registration(&self.scene.runtime, &request.host_id);
            self.scene
                .runtime
                .remote_constructive_in_flight
                .store(false, Ordering::Release);
            return Err(error);
        }
        let pending_host_id = request.host_id.clone();
        let scene = Arc::clone(&self.scene);
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-remote-zellij-launch".to_owned())
            .spawn(move || {
                run_remote_zellij_create(
                    &scene,
                    &request,
                    navigation_generation,
                    &cancellation,
                    &launched,
                );
            })
        {
            clear_remote_constructive_registration(&self.scene.runtime, &pending_host_id);
            self.scene
                .runtime
                .remote_constructive_in_flight
                .store(false, Ordering::Release);
            drop(navigation);
            return Err(WorkspaceError::new(format!(
                "start remote Zellij launch task: {error}"
            )));
        }
        drop(navigation);
        Ok(())
    }

    fn start_remote_herdr_core_attachment(
        &self,
        request: RemoteHerdrCoreAttachRequest,
        navigation_generation: u64,
    ) -> Result<(), WorkspaceError> {
        let cancellation = CancellationToken::new();
        register_remote_attachment(
            &self.scene.runtime,
            self.scene.id,
            &request.host_id,
            request.connection_generation,
            &request.snapshot,
            navigation_generation,
            &cancellation,
        )?;
        let scene = Arc::clone(&self.scene);
        let host_id = request.host_id.clone();
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-remote-herdr-core-attach".to_owned())
            .spawn(move || {
                run_remote_herdr_core_attach(
                    &scene,
                    &request,
                    navigation_generation,
                    &cancellation,
                );
            })
        {
            clear_remote_attachment_registration(
                &self.scene.runtime,
                &host_id,
                navigation_generation,
            );
            return Err(WorkspaceError::new(format!(
                "start remote Herdr terminal attachment task: {error}"
            )));
        }
        Ok(())
    }

    fn start_remote_zellij_attachment(
        &self,
        request: RemoteZellijAttachRequest,
        navigation_generation: u64,
    ) -> Result<(), WorkspaceError> {
        let cancellation = CancellationToken::new();
        register_remote_attachment(
            &self.scene.runtime,
            self.scene.id,
            &request.host_id,
            request.connection_generation,
            &request.snapshot,
            navigation_generation,
            &cancellation,
        )?;
        let scene = Arc::clone(&self.scene);
        let host_id = request.host_id.clone();
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-remote-zellij-attach".to_owned())
            .spawn(move || {
                run_remote_zellij_attach(&scene, &request, navigation_generation, &cancellation);
            })
        {
            clear_remote_attachment_registration(
                &self.scene.runtime,
                &host_id,
                navigation_generation,
            );
            return Err(WorkspaceError::new(format!(
                "start remote Zellij attachment task: {error}"
            )));
        }
        Ok(())
    }

    fn start_remote_tmux_attachment(
        &self,
        request: RemoteTmuxAttachRequest,
        navigation_generation: u64,
    ) -> Result<(), WorkspaceError> {
        let cancellation = CancellationToken::new();
        register_remote_attachment(
            &self.scene.runtime,
            self.scene.id,
            &request.host_id,
            request.connection_generation,
            &request.snapshot,
            navigation_generation,
            &cancellation,
        )?;
        let scene = Arc::clone(&self.scene);
        let host_id = request.host_id.clone();
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-remote-tmux-attach".to_owned())
            .spawn(move || {
                run_remote_tmux_attach(&scene, &request, navigation_generation, &cancellation);
            })
        {
            clear_remote_attachment_registration(
                &self.scene.runtime,
                &host_id,
                navigation_generation,
            );
            return Err(WorkspaceError::new(format!(
                "start remote tmux attachment task: {error}"
            )));
        }
        Ok(())
    }

    fn start_remote_herdr_attachment(
        &self,
        request: RemoteHerdrAttachRequest,
        navigation_generation: u64,
    ) -> Result<(), WorkspaceError> {
        let cancellation = CancellationToken::new();
        register_remote_attachment(
            &self.scene.runtime,
            self.scene.id,
            &request.host_id,
            request.connection_generation,
            &request.snapshot,
            navigation_generation,
            &cancellation,
        )?;
        let scene = Arc::clone(&self.scene);
        let host_id = request.host_id.clone();
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-remote-herdr-attach".to_owned())
            .spawn(move || {
                run_remote_herdr_attach(&scene, &request, navigation_generation, &cancellation);
            })
        {
            clear_remote_attachment_registration(
                &self.scene.runtime,
                &host_id,
                navigation_generation,
            );
            return Err(WorkspaceError::new(format!(
                "start remote Herdr attachment task: {error}"
            )));
        }
        Ok(())
    }

    fn reserve_remote_constructive(&self) -> Result<(), WorkspaceError> {
        self.scene
            .runtime
            .remote_constructive_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                WorkspaceError::new("another remote session is already being created or restarted")
            })?;
        Ok(())
    }

    fn start_herdr_launch(
        &self,
        request: &HerdrCreateRequest,
        navigation: NavigationFence<'_>,
    ) -> Result<(), WorkspaceError> {
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let operation_key = request.operation_key();
        if !self
            .scene
            .runtime
            .herdr_lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reserve_launch(&operation_key)
        {
            return Err(WorkspaceError::new(
                "this Herdr session is already starting or changing lifecycle",
            ));
        }
        let navigation_generation = self.begin_navigation();
        let in_flight_fallback = match self.supersede_inflight_attachment() {
            Ok(fallback) => fallback,
            Err(error) => {
                finish_herdr_launch(&self.scene.runtime, &operation_key);
                return Err(error);
            }
        };
        let visible_previous = match self.retain_active_presentation() {
            Ok(previous) => previous,
            Err(error) => {
                finish_herdr_launch(&self.scene.runtime, &operation_key);
                return Err(error);
            }
        };
        let previous = in_flight_fallback.or(visible_previous);
        let cancellation = CancellationToken::new();
        *self
            .scene
            .pending_creation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(PendingCreation {
            navigation_generation,
            previous: previous.clone(),
            cancellation: cancellation.clone(),
            herdr_operation: Some(operation_key),
        });
        clear_terminal_notice(&self.scene);
        set_scene_state(
            &self.scene,
            WorkspaceContent::Attaching {
                host_id: request.host_id.clone(),
                endpoint: request.endpoint.name().to_owned(),
                session: request.name.as_str().to_owned(),
                kind: SessionKind::Herdr,
            },
        );

        let scene = Arc::clone(&self.scene);
        let spawn_request = request.clone();
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-herdr-launch".to_owned())
            .spawn(move || {
                run_herdr_create(&scene, &spawn_request, navigation_generation, &cancellation);
            })
        {
            drop(navigation);
            restore_inventory_after_creation_failure(
                &self.scene,
                None,
                navigation_generation,
                format!("start Herdr launch task: {error}"),
            );
            return Err(WorkspaceError::new(format!(
                "start Herdr launch task: {error}"
            )));
        }
        Ok(())
    }

    fn begin_navigation(&self) -> u64 {
        begin_scene_navigation(&self.scene)
    }

    /// Invalidates any pending saved-session auto-open intent while letting the
    /// underlying restore finish in the background without stealing the view.
    pub fn invalidate_saved_restore_intent(&self) {
        self.scene
            .saved_restore_intent
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Whether a restored saved session should still open.
    #[must_use]
    pub fn saved_restore_intent_is_current(&self, intent: &SavedRestoreIntent) -> bool {
        self.scene.saved_restore_intent.load(Ordering::Acquire) == intent.id
            && self.navigation_intent_is_current(intent.navigation_generation)
            && *self
                .scene
                .selected_host
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                == intent.selected_host
            && intent
                .local_reconfigure_generation
                .is_none_or(|generation| {
                    self.scene
                        .runtime
                        .local_reconfigure_generation
                        .load(Ordering::Acquire)
                        == generation
                })
    }

    #[must_use]
    pub fn navigation_intent_is_current(&self, generation: u64) -> bool {
        self.scene.navigation_generation.load(Ordering::Acquire) == generation
    }

    fn retained_key_for_selection(&self, selection: &SessionSelection) -> Option<PresentationKey> {
        self.scene
            .retained_presentations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .key_for_selection(selection)
    }

    fn navigation_target(
        &self,
        selection: &SessionSelection,
    ) -> Result<(PresentationKey, Option<AttachRequest>), WorkspaceError> {
        let retained = self.retained_key_for_selection(selection);
        let current = capture_attach_request(&self.scene, selection);
        let equivalent = current
            .as_ref()
            .ok()
            .and_then(|request| equivalent_tmux_presentation_key(&self.scene.runtime, request))
            .filter(|key| presentation_is_open(&self.scene, key));
        choose_navigation_target(retained, equivalent, current)
    }

    fn supersede_inflight_attachment(&self) -> Result<Option<PresentationKey>, WorkspaceError> {
        let mut attachment = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let attaching = matches!(
            *self
                .scene
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            WorkspaceContent::Attaching { .. }
        );
        if !attaching {
            return Ok(None);
        }
        let active = attachment.take_active();
        drop(attachment);
        let fallback = if let Some(active) = active {
            active.fallback.map(|fallback| fallback.presentation)
        } else {
            let pending = self
                .scene
                .pending_creation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .ok_or_else(|| {
                    WorkspaceError::new("the in-flight terminal presentation is not available")
                })?;
            pending.cancellation.cancel();
            finish_pending_creation(&self.scene.runtime, &pending);
            pending.previous
        };
        clear_pending_paste(&self.scene);
        self.restore_inventory_state();
        Ok(fallback)
    }

    fn settle_local_navigation_before_remote(&self) -> Result<(), WorkspaceError> {
        let Some(fallback) = self.supersede_inflight_attachment()? else {
            return Ok(());
        };
        if self.activate_retained_presentation(&fallback, None)? {
            Ok(())
        } else {
            Err(WorkspaceError::new(
                "the previous terminal presentation is no longer available",
            ))
        }
    }

    fn retain_active_presentation(&self) -> Result<Option<PresentationKey>, WorkspaceError> {
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let mut attachment = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(active_attachment) = attachment.active() else {
            return Ok(None);
        };
        let selection = active_attachment.request.selection();
        let presentation_id = {
            let state = self
                .scene
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match &*state {
                WorkspaceContent::Terminal {
                    presentation_id, ..
                } => *presentation_id,
                _ => return Ok(None),
            }
        };
        let mut worker = self
            .scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if worker.active().is_none() {
            return Err(WorkspaceError::new(
                "the active terminal presentation is not available",
            ));
        }

        let active_attachment = attachment
            .take_active()
            .expect("active attachment was checked");
        let key = active_attachment.request.presentation_key();
        let active_worker = worker.invalidate().expect("active worker was checked");
        drop(worker);
        retire_clipboard_writes(&self.scene, &active_worker);
        let _cancelled = active_worker.cancel_paste();
        clear_pending_paste(&self.scene);
        clear_terminal_notice(&self.scene);
        insert_retained_presentation(
            &self.scene.runtime,
            &self.scene.retained_presentations,
            RetainedPresentation {
                key: key.clone(),
                selection: selection.clone(),
                attachment: active_attachment,
                worker: active_worker,
                presentation_id,
            },
        );
        self.restore_inventory_state();
        drop(attachment);
        Ok(Some(key))
    }

    fn activate_retained_presentation(
        &self,
        key: &PresentationKey,
        fallback: Option<FallbackAuthority>,
    ) -> Result<bool, WorkspaceError> {
        activate_retained_presentation(&self.scene, key, fallback)
    }

    fn start_attachment(
        &self,
        request: AttachRequest,
        fallback: Option<FallbackAuthority>,
        navigation_generation: u64,
    ) -> Result<(), WorkspaceError> {
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let generation;
        {
            let mut attachment = self
                .scene
                .attachment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut state = self
                .scene
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(
                &*state,
                WorkspaceContent::Attaching { .. } | WorkspaceContent::Terminal { .. }
            ) {
                return Err(WorkspaceError::new(
                    "a terminal presentation is already opening",
                ));
            }
            generation = attachment
                .reserve_with_fallback(request.clone(), AttachTerm::Xterm256Color, fallback)
                .ok_or_else(|| WorkspaceError::new("a terminal presentation is already opening"))?;
            clear_terminal_notice(&self.scene);
            *state = WorkspaceContent::Attaching {
                host_id: request.host_id.clone(),
                endpoint: request.endpoint.name().to_owned(),
                session: request.name.clone(),
                kind: request.target.kind(),
            };
        }
        bump_scene_revision(&self.scene);
        let scene = Arc::clone(&self.scene);
        if let Err(error) = thread::Builder::new()
            .name("ghosthub-terminal-attach".to_owned())
            .spawn(move || {
                run_attach(&scene, &request, AttachTerm::Xterm256Color, generation);
            })
        {
            let mut attachment = self
                .scene
                .attachment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((_, fallback)) =
                failed_attachment_context(&self.scene, &attachment, generation)
            {
                let fallback = fallback
                    .filter(|fallback| fallback.navigation_generation == navigation_generation);
                attachment.clear_if_current(generation);
                drop(attachment);
                self.restore_inventory_state();
                restore_attach_fallback_locked(&self.scene, fallback);
            }
            return Err(WorkspaceError::new(format!("start attach task: {error}")));
        }
        Ok(())
    }

    /// Queue a neutral input event for the active presentation.
    ///
    /// # Errors
    ///
    /// Returns an error when no terminal is active or its worker has stopped.
    pub fn send_key(&self, input: KeyInput) -> Result<(), WorkspaceError> {
        self.terminal_input(None, |worker| worker.send_key(input))
    }

    /// Queue input only if this presentation still owns the visible terminal.
    /// # Errors
    /// Rejects stale input and reports worker errors.
    pub fn send_key_to(&self, presentation: u64, input: KeyInput) -> Result<(), WorkspaceError> {
        self.terminal_input(Some(presentation), |worker| worker.send_key(input))
    }

    /// Queue a terminal-grid mouse event for the active presentation.
    ///
    /// # Errors
    ///
    /// Returns an error when no terminal is active or its worker has stopped.
    pub fn send_mouse(&self, input: MouseInput) -> Result<(), WorkspaceError> {
        self.terminal_input(None, |worker| worker.send_mouse(input))
    }

    /// Queue mouse input only if this presentation still owns the visible terminal.
    /// # Errors
    /// Rejects stale input and reports worker errors.
    pub fn send_mouse_to(
        &self,
        presentation: u64,
        input: MouseInput,
    ) -> Result<(), WorkspaceError> {
        self.terminal_input(Some(presentation), |worker| worker.send_mouse(input))
    }

    /// Copy the active terminal's selection through the scene's clipboard events.
    ///
    /// # Errors
    /// Returns an error when no terminal is active or its input queue is unavailable.
    pub fn copy_terminal_selection(&self) -> Result<(), WorkspaceError> {
        self.terminal_input(None, TerminalWorker::copy_selection)
    }

    /// Copy only from the specified presentation.
    /// # Errors
    /// Rejects stale input and reports worker errors.
    pub fn copy_terminal_selection_from(&self, presentation: u64) -> Result<(), WorkspaceError> {
        self.terminal_input(Some(presentation), TerminalWorker::copy_selection)
    }

    fn terminal_input(
        &self,
        presentation: Option<u64>,
        send: impl FnOnce(&TerminalWorker) -> Result<(), terminal::WorkerError>,
    ) -> Result<(), WorkspaceError> {
        let _navigation = lock_live_navigation(&self.scene)?;
        if !self.accepts_terminal_input(presentation) {
            return Err(WorkspaceError::stale_input(
                "The terminal presentation changed.",
            ));
        }
        let worker = self
            .scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        send(
            worker
                .active()
                .ok_or_else(|| WorkspaceError::new("no active terminal"))?,
        )
        .map_err(|error| WorkspaceError::from_worker(&error))
    }

    // The caller holds the navigation fence so the Rex focus and worker
    // cannot change between validation and queueing.
    fn accepts_terminal_input(&self, presentation: Option<u64>) -> bool {
        rex::accepts_input(&self.scene, presentation)
            && herdr_tab::accepts_input(&self.scene, presentation)
            && presentation.is_none_or(|id| {
                matches!(
                    &*self.scene.state.read().unwrap_or_else(std::sync::PoisonError::into_inner),
                    WorkspaceContent::Terminal { presentation_id, .. } if *presentation_id == id
                )
            })
    }

    /// Approve the one pending unsafe paste request.
    ///
    /// # Errors
    ///
    /// Returns an error when no paste is pending or the terminal stopped.
    pub fn approve_paste(&self) -> Result<(), WorkspaceError> {
        self.resolve_paste(None, true)
    }

    /// Identify the pending paste tied to this presentation's current worker.
    #[must_use]
    pub fn pending_paste_id(&self, presentation: u64) -> Option<u64> {
        let _navigation = lock_live_navigation(&self.scene).ok()?;
        if !self.accepts_terminal_input(Some(presentation)) {
            return None;
        }
        let pending = self
            .scene
            .pending_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let worker = self
            .scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending
            .as_ref()
            .filter(|paste| {
                paste.worker_generation == worker.generation()
                    && worker.active().and_then(TerminalWorker::pending_paste_id) == Some(paste.id)
            })
            .map(|paste| paste.id)
    }

    /// Resolve the paste whose confirmation the desktop displayed.
    /// # Errors
    /// Rejects a retired worker and reports worker errors.
    pub fn resolve_terminal_paste(
        &self,
        presentation: u64,
        paste_id: u64,
        approve: bool,
    ) -> Result<(), WorkspaceError> {
        self.resolve_paste(Some((presentation, paste_id)), approve)
    }

    fn resolve_paste(
        &self,
        target: Option<(u64, u64)>,
        approve: bool,
    ) -> Result<(), WorkspaceError> {
        // Fenced and held through the worker confirmation: closure either
        // follows a fully delivered approval or the approval fails closed —
        // the close path's paste deny can no longer interleave with an
        // approval it then cannot see.
        let _navigation = lock_live_navigation(&self.scene)?;
        if !self.accepts_terminal_input(target.map(|(presentation, _)| presentation)) {
            return Err(WorkspaceError::stale_input(
                "The terminal presentation changed.",
            ));
        }
        let mut pending = self
            .scene
            .pending_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if target.is_some_and(|(_, id)| pending.as_ref().is_none_or(|paste| paste.id != id)) {
            return Err(WorkspaceError::stale_input(
                "The paste confirmation changed.",
            ));
        }
        let paste = pending
            .as_ref()
            .ok_or_else(|| WorkspaceError::new("no paste is awaiting confirmation"))?;
        let worker = self
            .scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if paste.worker_generation != worker.generation() {
            return Err(WorkspaceError::new(
                "paste confirmation belongs to a closed terminal",
            ));
        }
        let worker = worker
            .active()
            .ok_or_else(|| WorkspaceError::new("no active terminal"))?;
        let resolved = worker
            .resolve_paste(paste.id, approve)
            .map_err(|error| WorkspaceError::from_worker(&error))?;
        pending.take();
        if resolved {
            Ok(())
        } else {
            Err(WorkspaceError::stale_input(
                "The paste confirmation changed.",
            ))
        }
    }

    pub fn cancel_paste(&self) {
        cancel_pending_paste(&self.scene);
    }

    /// Query one session's live identity before exposing destructive
    /// confirmation to the presentation layer.
    ///
    /// # Errors
    ///
    /// Returns an error when the selection is neither current inventory nor a
    /// retained exact-socket presentation, or the background query cannot be
    /// started.
    pub fn request_session_kill(&self, selection: &SessionSelection) -> Result<(), WorkspaceError> {
        // Destructive confirmations are constructive entries: a retained
        // handle of a closed scene must not re-arm a kill after the close
        // invalidated its confirmations.
        let _navigation = lock_live_navigation(&self.scene)?;
        // Intent registration shares the minting critical section: a
        // same-session kill completing before the capture starts advances
        // the fence past this generation, so the late publication is
        // refused instead of resurrecting a dialog for a dead session. The
        // Zellij arm's immediate publication clears the intent again.
        let generation = invalidate_pending_kill_with_intent(&self.scene, selection);
        invalidate_pending_herdr_lifecycle(&self.scene);
        let request = capture_kill_request(&self.scene, selection, generation)?;
        if let KillCaptureRequest::Zellij(pending) | KillCaptureRequest::RemoteRex(pending) =
            request
        {
            if !publish_pending_kill(&self.scene, pending) {
                return Err(WorkspaceError::new(
                    "Session kill request was superseded before confirmation",
                ));
            }
            return Ok(());
        }
        let workspace = self.clone();
        thread::Builder::new()
            .name("ghosthub-session-kill-identity".to_owned())
            .spawn(
                move || match scene::capture_tmux_kill(&workspace.scene, request, generation) {
                    Ok(pending) => {
                        publish_pending_kill(&workspace.scene, pending);
                    }
                    Err(error) => {
                        let pending_kill = workspace
                            .scene
                            .pending_kill
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if workspace.scene.kill_generation.load(Ordering::Acquire) != generation {
                            return;
                        }
                        workspace.push_operation_error(error.to_string());
                        drop(pending_kill);
                    }
                },
            )
            .map_err(|error| WorkspaceError::new(format!("verify tmux session: {error}")))?;
        Ok(())
    }

    #[must_use]
    pub fn session_kill_confirmation(&self) -> Option<SessionKillConfirmation> {
        let pending_kill = self
            .scene
            .pending_kill
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let generation = self.scene.kill_generation.load(Ordering::Acquire);
        pending_kill
            .as_ref()
            .filter(|pending| pending.generation == generation)
            .map(|pending| SessionKillConfirmation {
                selection: pending.selection.clone(),
                display_title: match &pending.target {
                    KillTarget::RemoteRex(target) => Some(target.session_title.clone()),
                    _ => None,
                },
            })
    }

    pub fn cancel_session_kill(&self) {
        invalidate_pending_kill(&self.scene);
    }

    /// Kill a local tmux session and keep its saved copy from being offered
    /// for restore: fenced during the kill, forgotten by kwt after it.
    fn kill_local_tmux(&self, host_id: &str, host: &RuntimeHost, target: &host::LiveSessionTarget) {
        let session_name = target.name().to_owned();
        let socket_name = target.socket_name().map(str::to_owned);
        let restores = &self.scene.runtime.saved_tmux_restores;
        restores.fence_kill(host_id, &session_name, socket_name.as_deref());
        saved_sessions::hide_fenced_entries(&self.scene, host_id);
        match host.kill_live_session(target, &CancellationToken::new()) {
            Ok(()) => {
                self.finish_session_kill(target);
                saved_sessions::spawn_forget_local(
                    &self.scene,
                    host_id.to_owned(),
                    host.clone(),
                    target,
                );
            }
            Err(error) => {
                restores.lift_kill_fence(host_id, &session_name, socket_name.as_deref());
                saved_sessions::refresh_local(&self.scene);
                self.push_operation_error(error.to_string());
            }
        }
    }

    /// Execute the identity-guarded kill approved by the user.
    ///
    /// # Errors
    ///
    /// Returns an error when no live confirmation is pending or the kill task
    /// cannot be started.
    #[allow(
        clippy::too_many_lines,
        reason = "Keep backend kill reservations and background handoff in one fenced flow."
    )]
    pub fn confirm_session_kill(&self) -> Result<(), WorkspaceError> {
        // Held through scheduling: when closure wins this race, the fence
        // refuses before any host command is queued.
        let _navigation = lock_live_navigation(&self.scene)?;
        let pending = self
            .scene
            .pending_kill
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .ok_or_else(|| WorkspaceError::new("no session kill is awaiting confirmation"))?;
        if self.scene.kill_generation.load(Ordering::Acquire) != pending.generation {
            return Err(WorkspaceError::new(
                "session kill confirmation is no longer current",
            ));
        }
        bump_scene_revision(&self.scene);
        // Zellij kills are fenced runtime-wide by target name: a second
        // confirmation for the same session is refused instead of queuing
        // behind the first, where it would kill a newly discovered
        // same-name replacement.
        let reservation = match &pending.target {
            KillTarget::Zellij {
                endpoint,
                runtime,
                name,
                revision,
                ..
            } => Some((zellij_kill_key(endpoint, runtime, name), *revision)),
            KillTarget::RemoteZellij(request) => {
                Some((remote_zellij::key(request), request.kill_revision))
            }
            _ => None,
        };
        if let Some((key, revision)) = &reservation {
            match reserve_zellij_kill(&self.scene.runtime, key.clone(), *revision) {
                ZellijKillReservation::Reserved => {}
                ZellijKillReservation::InFlight => {
                    return Err(WorkspaceError::new(
                        "a kill for this Zellij session is already in progress",
                    ));
                }
                ZellijKillReservation::Stale => {
                    return Err(WorkspaceError::new(
                        "the Zellij session was killed after this confirmation appeared",
                    ));
                }
            }
        }
        let rex_reservation = if let KillTarget::RemoteRex(target) = &pending.target {
            runtime::recapture_remote_attachment_context(
                &self.scene.runtime,
                &target.host_id,
                target.connection_generation,
                &target.snapshot,
            )?;
            if !self
                .scene
                .runtime
                .rex_kills
                .begin(&target.host_id, &target.session_id)
            {
                return Err(WorkspaceError::new(
                    "A kill for this Rex session is already in progress or completed.",
                ));
            }
            Some((target.host_id.clone(), target.session_id.clone()))
        } else {
            None
        };
        let workspace = self.clone();
        let retry = pending.clone();
        let spawn_result = thread::Builder::new()
            .name("ghosthub-session-kill".to_owned())
            .spawn(move || {
                let _operation = workspace
                    .scene
                    .runtime
                    .session_operations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match &pending.target {
                    KillTarget::Tmux { host, target } => {
                        workspace.kill_local_tmux(pending.selection.host_id(), host, target);
                    }
                    KillTarget::RemoteTmux(request) => {
                        if let Err(error) = workspace.kill_remote_tmux(request) {
                            workspace.push_operation_error(error.to_string());
                        }
                        return;
                    }
                    KillTarget::RemoteZellij(request) => {
                        remote_zellij::run(&workspace, request);
                        return;
                    }
                    KillTarget::RemoteRex(target) => {
                        rex::run_confirmed_kill(&workspace, target);
                        return;
                    }
                    KillTarget::Zellij { .. } => run_confirmed_zellij_kill(&workspace, &pending),
                }
                let _refresh_started = workspace.refresh_reanchored();
                workspace
                    .scene
                    .runtime
                    .revision
                    .fetch_add(1, Ordering::Release);
            });
        if let Err(error) = spawn_result {
            if let Some((key, _revision)) = reservation {
                release_zellij_kill(&self.scene.runtime, &key, false);
            }
            if let Some((host_id, session_id)) = rex_reservation {
                self.scene
                    .runtime
                    .rex_kills
                    .finish(&host_id, &session_id, false);
            }
            *self
                .scene
                .pending_kill
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(retry);
            bump_scene_revision(&self.scene);
            return Err(WorkspaceError::new(format!(
                "start session kill task: {error}"
            )));
        }
        Ok(())
    }

    /// Prepare a confirmed Herdr Stop or Delete action from current inventory.
    ///
    /// The host revalidates the record again immediately before mutation.
    ///
    /// # Errors
    ///
    /// Returns an error when the selected record is missing, in the wrong
    /// state, or is Herdr's non-deletable default session.
    pub fn request_herdr_lifecycle(
        &self,
        selection: &SessionSelection,
        action: HerdrLifecycleAction,
    ) -> Result<(), WorkspaceError> {
        // Same closed-scene fence as session kills.
        let _navigation = lock_live_navigation(&self.scene)?;
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let generation = invalidate_pending_herdr_lifecycle(&self.scene);
        self.cancel_session_kill();
        let pending = if self.is_remote_host(selection.host_id()) {
            PendingHerdrLifecycle::Remote(Box::new(remote_herdr::capture(
                &self.scene,
                selection,
                action,
                generation,
            )?))
        } else {
            PendingHerdrLifecycle::Local(Box::new(capture_herdr_lifecycle(
                &self.scene,
                selection,
                action,
                generation,
            )?))
        };
        let lifecycle = self
            .scene
            .runtime
            .herdr_lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut pending_slot = self
            .scene
            .pending_herdr_lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if match &pending {
            PendingHerdrLifecycle::Local(pending) => {
                lifecycle.in_flight_action(&pending.key()).is_some()
            }
            PendingHerdrLifecycle::Remote(pending) => lifecycle
                .remote
                .iter()
                .any(|other| other.request.selection == pending.request.selection),
        } {
            return Err(WorkspaceError::new(
                "a lifecycle action is already running for this Herdr session",
            ));
        }
        if matches!(&pending, PendingHerdrLifecycle::Local(pending) if lifecycle.launch_pending(&pending.key()))
        {
            return Err(WorkspaceError::new("this Herdr session is still starting"));
        }
        if self
            .scene
            .herdr_lifecycle_generation
            .load(Ordering::Acquire)
            != generation
        {
            return Err(WorkspaceError::new(
                "Herdr lifecycle request is no longer current",
            ));
        }
        *pending_slot = Some(pending);
        drop(pending_slot);
        drop(lifecycle);
        bump_scene_revision(&self.scene);
        Ok(())
    }

    #[must_use]
    pub fn herdr_lifecycle_confirmation(&self) -> Option<HerdrLifecycleConfirmation> {
        let generation = self
            .scene
            .herdr_lifecycle_generation
            .load(Ordering::Acquire);
        self.scene
            .pending_herdr_lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|pending| pending.generation() == generation)
            .map(|pending| HerdrLifecycleConfirmation {
                selection: pending.selection().clone(),
                action: pending.action(),
            })
    }

    pub fn cancel_herdr_lifecycle(&self) {
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        invalidate_pending_herdr_lifecycle(&self.scene);
    }

    /// Execute the confirmed, freshly revalidated Herdr mutation.
    ///
    /// # Errors
    ///
    /// Returns an error when no confirmation is pending or the lifecycle task
    /// cannot be started.
    pub fn confirm_herdr_lifecycle(&self) -> Result<(), WorkspaceError> {
        // Held through scheduling, mirroring confirm_session_kill.
        let _navigation = lock_live_navigation(&self.scene)?;
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let mut lifecycle = self
            .scene
            .runtime
            .herdr_lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut pending_slot = self
            .scene
            .pending_herdr_lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let pending = pending_slot.take().ok_or_else(|| {
            WorkspaceError::new("no Herdr lifecycle action is awaiting confirmation")
        })?;
        if self
            .scene
            .herdr_lifecycle_generation
            .load(Ordering::Acquire)
            != pending.generation()
        {
            return Err(WorkspaceError::new(
                "Herdr lifecycle confirmation is no longer current",
            ));
        }
        if let Err(error) = require_host_session_actions(&self.scene.runtime, pending.selection()) {
            *pending_slot = Some(pending);
            return Err(error);
        }
        let started = match &pending {
            PendingHerdrLifecycle::Local(pending) => lifecycle.start(pending),
            PendingHerdrLifecycle::Remote(pending) => {
                if lifecycle
                    .remote
                    .iter()
                    .any(|other| other.request.selection == pending.request.selection)
                {
                    false
                } else {
                    lifecycle.remote.push(pending.as_ref().clone());
                    true
                }
            }
        };
        if !started {
            return Err(WorkspaceError::new(
                "a lifecycle action is already running for this Herdr session",
            ));
        }
        drop(pending_slot);
        drop(lifecycle);
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        let workspace = self.clone();
        let retry = pending.clone();
        if let Err(error) = thread::Builder::new()
            .name(format!("ghosthub-herdr-{}", pending.action().command()))
            .spawn(move || match pending {
                PendingHerdrLifecycle::Local(pending) => run_herdr_lifecycle(&workspace, &pending),
                PendingHerdrLifecycle::Remote(pending) => remote_herdr::run(&workspace, &pending),
            })
        {
            let mut lifecycle = self
                .scene
                .runtime
                .herdr_lifecycle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut pending_slot = self
                .scene
                .pending_herdr_lifecycle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            lifecycle.finish(retry.operation_id());
            if self
                .scene
                .herdr_lifecycle_generation
                .load(Ordering::Acquire)
                == retry.generation()
                && pending_slot.is_none()
            {
                *pending_slot = Some(retry);
            }
            drop(pending_slot);
            drop(lifecycle);
            self.scene.runtime.revision.fetch_add(1, Ordering::Release);
            return Err(WorkspaceError::new(format!(
                "start Herdr lifecycle task: {error}"
            )));
        }
        Ok(())
    }

    fn push_operation_error(&self, error: String) {
        self.push_operation_event(WorkspaceEvent::Error(error));
    }

    fn push_operation_event(&self, event: WorkspaceEvent) {
        scene::push_operation_event(&self.scene, event);
    }

    fn kill_remote_tmux(&self, request: &RemoteTmuxAttachRequest) -> Result<(), WorkspaceError> {
        // This runs under the session operation lane, after any earlier attach/create.
        // A closed scene or changed connection cannot spend queued confirmation authority.
        {
            let _navigation = lock_live_navigation(&self.scene)?;
            runtime::recapture_remote_attachment_context(
                &self.scene.runtime,
                &request.host_id,
                request.connection_generation,
                &request.snapshot,
            )?;
        }
        let is_protected =
            request.selection.tmux_attach_mode() == Some(KwtTmuxAttachMode::Protected);
        let socket_name = request.selection.tmux_socket_name().map(str::to_owned);
        if !is_protected {
            self.scene.runtime.saved_tmux_restores.fence_kill(
                &request.host_id,
                request.session.name(),
                socket_name.as_deref(),
            );
            saved_sessions::hide_fenced_entries(&self.scene, &request.host_id);
        }
        let result = if is_protected {
            request.host.kill_protected_kwt_session(
                &request.snapshot,
                request
                    .selection
                    .tmux_socket_name()
                    .expect("captured protected socket"),
                &request.session,
                &CancellationToken::new(),
            )
        } else {
            request.host.kill_live_session(
                &request.snapshot,
                request.selection.remote_tmux_server()?,
                &request.session,
                &CancellationToken::new(),
            )
        };
        if let Err(error) = result {
            if !is_protected {
                self.scene.runtime.saved_tmux_restores.lift_kill_fence(
                    &request.host_id,
                    request.session.name(),
                    socket_name.as_deref(),
                );
                saved_sessions::refresh_remote(&self.scene, &request.host_id);
            }
            return Err(WorkspaceError::new(error.to_string()));
        }
        self.finish_remote_tmux_kill(request);
        if !is_protected {
            saved_sessions::spawn_forget_remote(&self.scene, request);
        }
        self.refresh_after_remote_tmux_kill(request, |host, snapshot, cancellation| {
            host.refresh(snapshot.lease(), cancellation)
        })
    }

    fn refresh_after_remote_tmux_kill(
        &self,
        request: &RemoteTmuxAttachRequest,
        mut refresh: impl FnMut(
            &RuntimeRemoteHost,
            &RemoteTmuxSnapshot,
            &CancellationToken,
        ) -> Result<RemoteSessionInventory, host::RemoteTmuxError>,
    ) -> Result<(), WorkspaceError> {
        // Refresh the same connection after success. A newer connection owns its
        // own inventory; never publish the old connection's result over it.
        while let Ok((host, snapshot)) = runtime::recapture_remote_attachment_context(
            &self.scene.runtime,
            &request.host_id,
            request.connection_generation,
            &request.snapshot,
        ) {
            let cancellation = CancellationToken::new();
            let inventory = refresh(&host, &snapshot, &cancellation).map_err(|error| {
                WorkspaceError::new(format!("Session killed, but refresh failed: {error}"))
            })?;
            if scene::publish_remote_inventory(
                &self.scene,
                &request.host_id,
                request.connection_generation,
                &snapshot,
                &cancellation,
                inventory,
            )
            .is_ok()
            {
                return Ok(());
            }
            // Retry only if the same connection still owns the inventory.
        }
        Ok(())
    }

    fn finish_remote_tmux_kill(&self, request: &RemoteTmuxAttachRequest) {
        remote_workspace::record_kill(&self.scene.runtime, request);
        let matches_key = |key: &RemotePresentationKey| {
            key.host_id == request.host_id
                && key.endpoint == request.snapshot.endpoint()
                && key.route_identity == request.snapshot.route_identity()
                && if let RemoteSessionIdentity::ProtectedWorktree {
                    selection,
                    identity,
                } = &key.session_identity
                {
                    request.selection.tmux_attach_mode() == Some(KwtTmuxAttachMode::Protected)
                        && selection.tmux_socket_name() == request.selection.tmux_socket_name()
                        && identity == request.session.identity()
                } else {
                    request.selection.remote_tmux_server().is_ok_and(|server| {
                        key.session_identity
                            == RemoteSessionIdentity::tmux(
                                server,
                                request.session.identity().clone(),
                            )
                    })
                }
        };
        drop_matching_kill_confirmations(
            &self.scene.runtime,
            |pending| {
                matches!(&pending.target, KillTarget::RemoteTmux(other)
                if other.host_id == request.host_id
                    && other.snapshot.route_identity() == request.snapshot.route_identity()
                    && other.selection.tmux_socket_name() == request.selection.tmux_socket_name()
                    && other.session.identity() == request.session.identity())
            },
            |selection| selection == &request.selection,
        );
        self.close_remote_presentations(matches_key);
        if request
            .selection
            .remote_tmux_server()
            .is_ok_and(|server| server == host::RemoteTmuxServer::Default)
        {
            for_each_scene(&self.scene.runtime, |scene| {
                ended_session::forget_remote_session(
                    scene,
                    &request.host_id,
                    request.session.name(),
                );
            });
        }
    }

    fn close_remote_presentations(
        &self,
        matches_key: impl Fn(&RemotePresentationKey) -> bool,
    ) -> Vec<(SceneId, u64)> {
        let mut closed = Vec::new();
        for_each_scene(&self.scene.runtime, |scene| {
            let _snapshot_write = begin_snapshot_write(&scene.runtime);
            let _navigation = scene
                .navigation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let active_navigation = scene
                .remote_active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .filter(|active| matches_key(&active.key))
                .map(|active| active.navigation_generation);
            if let Some(active_navigation) = active_navigation {
                // Closing this client must not cancel a newer destination waiting on the lane.
                scene::clear_active_presentation(scene);
                if scene.navigation_generation.load(Ordering::Acquire) == active_navigation {
                    closed.push((scene.id, active_navigation));
                }
            }
            let mut retained = scene
                .remote_retained
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let before = retained.entries.len();
            retained
                .entries
                .retain(|entry| !matches_key(&entry.active.key));
            if retained.entries.len() != before {
                bump_scene_revision(scene);
            }
        });
        closed
    }

    fn finish_session_kill(&self, target: &LiveSessionTarget) {
        self.finish_killed_presentation(
            target.endpoint(),
            target.runtime(),
            target.identity(),
            target.name(),
            target.socket_name(),
        );
    }

    /// Close every scene's active and retained presentations of one killed
    /// tmux session; the kill is a host-wide fact.
    fn finish_killed_presentation(
        &self,
        endpoint: &host::LocalEndpoint,
        runtime: &host::LinuxRuntimeIdentity,
        identity: &session::SessionIdentity,
        target_name: &str,
        socket_name: Option<&str>,
    ) {
        // The session is gone, so a pending kill confirmation for it in any
        // scene is stale, and an in-flight identity capture for it must not
        // publish one; unrelated confirmations stay valid.
        drop_matching_kill_confirmations(
            &self.scene.runtime,
            |pending| match &pending.target {
                KillTarget::Tmux { target, .. } => {
                    target.endpoint() == endpoint
                        && target.runtime() == runtime
                        && target.identity() == identity
                }
                KillTarget::Zellij { .. }
                | KillTarget::RemoteTmux(_)
                | KillTarget::RemoteZellij(_)
                | KillTarget::RemoteRex(_) => false,
            },
            |selection| {
                selection.kind() == SessionKind::Tmux
                    && selection.endpoint() == endpoint.name()
                    && selection.session() == target_name
                    && selection.tmux_socket_name() == socket_name
            },
        );
        for_each_scene(&self.scene.runtime, |scene| {
            Self {
                scene: Arc::clone(scene),
            }
            .finish_killed_presentation_in_scene(
                endpoint,
                runtime,
                identity,
                target_name,
                socket_name,
            );
        });
    }

    fn finish_killed_presentation_in_scene(
        &self,
        endpoint: &host::LocalEndpoint,
        runtime: &host::LinuxRuntimeIdentity,
        identity: &session::SessionIdentity,
        target_name: &str,
        socket_name: Option<&str>,
    ) {
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let _navigation = self
            .scene
            .navigation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key_matches = |request: &AttachRequest| {
            request_matches_killed_tmux(
                request,
                endpoint,
                runtime,
                identity,
                Some(target_name),
                socket_name,
            )
        };
        let active_matches = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
            .is_some_and(|active| key_matches(&active.request));
        if active_matches {
            self.detach_locked();
        } else if socket_name.is_none() {
            ended_session::forget_local_session(&self.scene, endpoint.name(), target_name);
        }
        let changed = self
            .scene
            .retained_presentations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove_matching(|key| {
                presentation_key_matches_killed_tmux(
                    key,
                    endpoint,
                    runtime,
                    identity,
                    Some(target_name),
                    socket_name,
                )
            });
        if changed {
            bump_scene_revision(&self.scene);
        }
    }

    /// Close every scene's active and retained presentations of one killed
    /// Zellij session; the kill is a host-wide fact.
    fn finish_zellij_presentation(
        &self,
        endpoint: &host::LocalEndpoint,
        runtime: &host::LinuxRuntimeIdentity,
        name: &str,
    ) {
        // As for killed tmux sessions: the killed Zellij session's pending
        // confirmations are stale in every scene, and an in-flight request
        // for it must not publish one — Zellij has no stable session
        // generations, so confirming a stale dialog could kill a same-name
        // replacement.
        drop_matching_kill_confirmations(
            &self.scene.runtime,
            |pending| {
                matches!(
                    &pending.target,
                    KillTarget::Zellij {
                        endpoint: pending_endpoint,
                        runtime: pending_runtime,
                        name: pending_name,
                        ..
                    } if pending_endpoint == endpoint
                        && pending_runtime == runtime
                        && pending_name == name
                )
            },
            |selection| {
                selection.kind() == SessionKind::Zellij
                    && selection.endpoint() == endpoint.name()
                    && selection.session() == name
            },
        );
        for_each_scene(&self.scene.runtime, |scene| {
            Self {
                scene: Arc::clone(scene),
            }
            .finish_zellij_presentation_in_scene(endpoint, runtime, name);
        });
    }

    fn finish_zellij_presentation_in_scene(
        &self,
        endpoint: &host::LocalEndpoint,
        runtime: &host::LinuxRuntimeIdentity,
        name: &str,
    ) {
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let _navigation = self
            .scene
            .navigation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let target_matches = |target: &AttachTarget| matches!(target, AttachTarget::Zellij { name: target_name, .. } if target_name == name);
        let active_matches = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
            .is_some_and(|active| {
                active.request.endpoint == *endpoint
                    && active.request.runtime == *runtime
                    && target_matches(&active.request.target)
            });
        if active_matches {
            self.detach_locked();
        }
        let changed = self
            .scene
            .retained_presentations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove_matching(|key| {
                key.endpoint == endpoint.name()
                    && key.runtime == *runtime
                    && target_matches(&key.target)
            });
        if changed {
            bump_scene_revision(&self.scene);
        }
    }

    /// Suppress every live scene's presentation of the doomed session
    /// before the destructive mutation: a client left attached in another
    /// scene would race the kill or undo it by keeping the session alive.
    fn close_zellij_presentations(
        &self,
        endpoint: &host::LocalEndpoint,
        runtime: &host::LinuxRuntimeIdentity,
        name: &str,
    ) -> Vec<SuppressedZellijPresentation> {
        live_scenes(&self.scene.runtime)
            .into_iter()
            .filter_map(|scene| {
                Self { scene }.close_zellij_presentations_in_scene(endpoint, runtime, name)
            })
            .collect()
    }

    fn close_zellij_presentations_in_scene(
        &self,
        endpoint: &host::LocalEndpoint,
        runtime: &host::LinuxRuntimeIdentity,
        name: &str,
    ) -> Option<SuppressedZellijPresentation> {
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let _navigation = self
            .scene
            .navigation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation_generation = self.scene.navigation_generation.load(Ordering::Acquire);
        let target_matches = |target: &AttachTarget| matches!(target, AttachTarget::Zellij { name: target_name, .. } if target_name == name);
        let mut attachment = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active_selection = attachment.active().and_then(|active| {
            (active.request.endpoint == *endpoint
                && active.request.runtime == *runtime
                && target_matches(&active.request.target))
            .then(|| active.request.selection())
        });
        if active_selection.is_some() {
            attachment.invalidate();
            // The suppressed worker's clipboard authority ends here, not
            // when the mutation finishes: a hidden client must not write
            // the clipboard while its session is being torn down.
            if let Some(worker) = self
                .scene
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .invalidate()
            {
                retire_clipboard_writes(&self.scene, &worker);
            }
            clear_pending_paste(&self.scene);
            clear_terminal_notice(&self.scene);
            self.restore_inventory_state();
        }
        drop(attachment);

        let (removed, restarts) = {
            let mut retained = self
                .scene
                .retained_presentations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let matches = |key: &PresentationKey| {
                key.endpoint == endpoint.name()
                    && key.runtime == *runtime
                    && target_matches(&key.target)
            };
            (
                retained.take_matching(matches),
                retained.take_restarting_matching(matches),
            )
        };
        let changed = active_selection.is_some() || !removed.is_empty() || !restarts.is_empty();
        let retained = active_selection
            .is_none()
            .then(|| removed.into_iter().next())
            .flatten()
            .map(|presentation| ClosedRetainedPresentation {
                key: presentation.key,
                attachment: presentation.attachment,
                presentation_id: presentation.presentation_id,
            });
        if changed {
            bump_scene_revision(&self.scene);
        }
        (active_selection.is_some() || retained.is_some() || !restarts.is_empty()).then_some(
            SuppressedZellijPresentation {
                scene_id: self.scene.id,
                active_selection,
                retained,
                restarts,
                navigation_generation,
            },
        )
    }

    /// Restore each suppression through its still-live owning scene after
    /// a failed kill; a closed owner's presentation dies with its scene.
    fn restore_suppressed_zellij_presentations(
        &self,
        recoveries: Vec<SuppressedZellijPresentation>,
    ) {
        for suppressed in recoveries {
            let Some(owner) = scene_by_id(&self.scene.runtime, suppressed.scene_id) else {
                continue;
            };
            Self { scene: owner }.restore_suppressed_zellij_presentation(Some(suppressed));
        }
    }

    fn restore_suppressed_zellij_presentation(
        &self,
        suppressed: Option<SuppressedZellijPresentation>,
    ) {
        let Some(suppressed) = suppressed else {
            return;
        };
        self.restore_revoked_restarts(suppressed.restarts);
        self.restore_suppressed_presentation(
            suppressed.retained,
            suppressed.active_selection,
            suppressed.navigation_generation,
            "could not restore a retained Zellij presentation after a failed kill",
            "could not restore the Zellij presentation after a failed kill",
        );
    }

    /// Hand revoked restarting registrations back to a live owner after a
    /// failed destructive operation, and re-drive each one's retry — its
    /// original retry aborted against the revocation, so without a fresh
    /// retry the registration would sit restarting forever.
    fn restore_revoked_restarts(&self, restarts: Vec<RetainedRestart>) {
        if restarts.is_empty() || self.scene.closed.load(Ordering::Acquire) {
            return;
        }
        let mut retries = Vec::with_capacity(restarts.len());
        {
            let mut retained = self
                .scene
                .retained_presentations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for restart in restarts {
                if retained.contains(&restart.key) {
                    continue;
                }
                retries.push(RetainedRetry {
                    key: restart.key.clone(),
                    request: restart.attachment.request.clone(),
                });
                retained.restarting.push(restart);
            }
        }
        for retry in retries {
            let scene = Arc::clone(&self.scene);
            let key = retry.key.clone();
            if let Err(error) = thread::Builder::new()
                .name("ghosthub-retained-restore-retry".to_owned())
                .spawn(move || scene::run_retained_retry(&scene, &retry))
            {
                scene::fail_retained_retry(&self.scene, &key, None);
                self.push_operation_error(format!("restart a restored retained client: {error}"));
            }
        }
        bump_scene_revision(&self.scene);
    }

    /// Restore one suppressed presentation after a failed destructive
    /// backend operation: reopen the suppressed retained presentation,
    /// then restore the suppressed active selection under the navigation
    /// lock and its captured navigation generation.
    ///
    /// The closed-scene fence lives here, once for every backend. A closed
    /// scene's presentation dies with it — the failed operation leaves the
    /// session alive host-side, but nothing may be resurrected in a dead
    /// scene. This early return skips the reopen entirely;
    /// `publish_restored_retained_presentation` re-checks under the
    /// retained lock, closing the race window this check alone leaves, and
    /// the active-selection branch is fenced by the navigation generation
    /// the close advanced.
    fn restore_suppressed_presentation(
        &self,
        retained: Option<ClosedRetainedPresentation>,
        active_selection: Option<SessionSelection>,
        navigation_generation: u64,
        retained_failure: &str,
        active_failure: &str,
    ) {
        if self.scene.closed.load(Ordering::Acquire) {
            return;
        }
        if let Some(retained) = retained {
            match reopen_closed_retained_presentation(&self.scene, retained) {
                Ok(presentation) => {
                    publish_restored_retained_presentation(&self.scene, presentation);
                }
                Err(error) => {
                    self.push_operation_error(format!("{retained_failure}: {error}"));
                }
            }
        }
        let Some(selection) = active_selection else {
            return;
        };
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let _navigation = self
            .scene
            .navigation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.scene.navigation_generation.load(Ordering::Acquire) != navigation_generation {
            return;
        }
        if let Err(error) = self.switch_session_locked(&selection) {
            self.push_operation_error(format!("{active_failure}: {error}"));
        }
    }

    /// Close every scene's active and retained presentations of one Herdr
    /// session that stopped or was deleted; the transition is a host-wide
    /// fact.
    fn finish_herdr_presentation(
        &self,
        endpoint: &host::LocalEndpoint,
        runtime: &host::LinuxRuntimeIdentity,
        record: &session::HerdrSessionRecord,
    ) {
        // The Herdr session's lifecycle just changed host-wide, so a pending
        // Stop or Delete confirmation for it in any scene is stale.
        drop_matching_confirmations(
            &self.scene.runtime,
            |scene| &scene.pending_herdr_lifecycle,
            |pending| {
                matches!(pending, PendingHerdrLifecycle::Local(pending) if
                    pending.endpoint == *endpoint
                        && pending.runtime == *runtime
                        && pending.record.name() == record.name()
                )
            },
        );
        for_each_scene(&self.scene.runtime, |scene| {
            Self {
                scene: Arc::clone(scene),
            }
            .finish_herdr_presentation_in_scene(endpoint, runtime, record);
        });
    }

    fn finish_herdr_presentation_in_scene(
        &self,
        endpoint: &host::LocalEndpoint,
        runtime: &host::LinuxRuntimeIdentity,
        record: &session::HerdrSessionRecord,
    ) {
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let _navigation = self
            .scene
            .navigation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key_matches = |request: &AttachRequest| {
            request.endpoint == *endpoint
                && request.runtime == *runtime
                && request.name == record.name()
                && request.target.herdr_matches(record)
        };
        let active_matches = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
            .is_some_and(|active| key_matches(&active.request));
        if active_matches {
            self.detach_locked();
        }
        let changed = self
            .scene
            .retained_presentations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove_matching(|key| {
                key.endpoint == endpoint.name()
                    && key.runtime == *runtime
                    && key.target.herdr_matches(record)
            });
        if changed {
            bump_scene_revision(&self.scene);
        }
    }

    /// Suppress every live scene's presentation of the doomed session
    /// before the destructive mutation, mirroring the Zellij pre-kill
    /// suppression.
    fn close_herdr_presentations(
        &self,
        pending: &LocalHerdrLifecycle,
    ) -> Vec<SuppressedHerdrPresentation> {
        live_scenes(&self.scene.runtime)
            .into_iter()
            .filter_map(|scene| Self { scene }.close_herdr_presentations_in_scene(pending))
            .collect()
    }

    fn close_herdr_presentations_in_scene(
        &self,
        pending: &LocalHerdrLifecycle,
    ) -> Option<SuppressedHerdrPresentation> {
        let _snapshot_write = begin_snapshot_write(&self.scene.runtime);
        let _navigation = self
            .scene
            .navigation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let navigation_generation = self.scene.navigation_generation.load(Ordering::Acquire);
        let mut attachment = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active_selection = attachment.active().and_then(|active| {
            let matches = active.request.endpoint == pending.endpoint
                && active.request.runtime == pending.runtime
                && active.request.target.herdr_matches(&pending.record);
            matches.then(|| active.request.selection())
        });
        if active_selection.is_some() {
            attachment.invalidate();
            // The suppressed worker's clipboard authority ends here, not
            // when the mutation finishes: a hidden client must not write
            // the clipboard while its session is being torn down.
            if let Some(worker) = self
                .scene
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .invalidate()
            {
                retire_clipboard_writes(&self.scene, &worker);
            }
            clear_pending_paste(&self.scene);
            clear_terminal_notice(&self.scene);
            self.restore_inventory_state();
        }
        drop(attachment);

        let (removed, restarts) = {
            let mut retained = self
                .scene
                .retained_presentations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let matches = |key: &PresentationKey| {
                key.endpoint == pending.endpoint.name()
                    && key.runtime == pending.runtime
                    && key.target.herdr_matches(&pending.record)
            };
            (
                retained.take_matching(matches),
                retained.take_restarting_matching(matches),
            )
        };
        let changed = active_selection.is_some() || !removed.is_empty() || !restarts.is_empty();
        let retained = active_selection
            .is_none()
            .then(|| removed.into_iter().next())
            .flatten()
            .map(|presentation| ClosedRetainedPresentation {
                key: presentation.key,
                attachment: presentation.attachment,
                presentation_id: presentation.presentation_id,
            });
        if changed {
            bump_scene_revision(&self.scene);
        }
        (active_selection.is_some() || retained.is_some() || !restarts.is_empty()).then_some(
            SuppressedHerdrPresentation {
                scene_id: self.scene.id,
                active_selection,
                retained,
                restarts,
                navigation_generation,
            },
        )
    }

    /// Restore each suppression through its still-live owning scene after
    /// a failed lifecycle action; the caller already holds the operation
    /// lane.
    fn restore_suppressed_herdr_presentations(&self, recoveries: Vec<SuppressedHerdrPresentation>) {
        for suppressed in recoveries {
            let Some(owner) = scene_by_id(&self.scene.runtime, suppressed.scene_id) else {
                continue;
            };
            Self { scene: owner }.restore_suppressed_herdr_presentation(Some(suppressed));
        }
    }

    fn restore_suppressed_herdr_presentation(
        &self,
        suppressed: Option<SuppressedHerdrPresentation>,
    ) {
        let Some(suppressed) = suppressed else {
            return;
        };
        self.restore_revoked_restarts(suppressed.restarts);
        self.restore_suppressed_presentation(
            suppressed.retained,
            suppressed.active_selection,
            suppressed.navigation_generation,
            "could not restore a retained Herdr presentation after a failed lifecycle action",
            "could not restore the Herdr presentation after a failed lifecycle action",
        );
    }

    /// Update the desired grid and resize an active VT/PTTY pair together.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid dimensions or a stopped terminal worker.
    pub fn resize(&self, columns: usize, rows: usize) -> Result<(), WorkspaceError> {
        self.resize_with_pixels(columns, rows, 0, 0)
    }

    /// Update the ordered grid and pixel dimensions from the presentation.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid dimensions or a stopped terminal worker.
    pub fn resize_with_pixels(
        &self,
        columns: usize,
        rows: usize,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<(), WorkspaceError> {
        let size =
            GridSize::new(columns, rows).map_err(|error| WorkspaceError::new(error.to_string()))?;
        let geometry = {
            let mut geometry = self
                .scene
                .terminal_geometry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            geometry.grid = size;
            geometry.pixels = PixelSize::new(pixel_width, pixel_height);
            geometry.sequence = geometry.sequence.saturating_add(1);
            *geometry
        };
        if let Some(worker) = self
            .scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
            && let Err(error) =
                worker.resize_with_metadata(geometry.grid, geometry.sequence, geometry.pixels)
        {
            return Err(WorkspaceError::from_worker(&error));
        }
        Ok(())
    }

    /// Complete a configured local OSC 52 read through the active worker.
    ///
    /// # Errors
    ///
    /// Returns an error when no terminal is active or its worker stopped.
    pub fn complete_clipboard_read(
        &self,
        request: &ClipboardRead,
        contents: &str,
    ) -> Result<(), WorkspaceError> {
        self.send_clipboard_response(request.worker_generation(), request.respond(contents))
    }

    /// Queue a response produced by an authorized local OSC 52 read.
    ///
    /// # Errors
    ///
    /// Returns an error when no terminal is active, its worker stopped,
    /// bounded input delivery is applying backpressure, or the response's
    /// originating worker was retired — the stale case is marked
    /// [`WorkspaceError::is_stale_input`] and should be dropped silently.
    pub fn send_clipboard_response(
        &self,
        worker_generation: u64,
        bytes: Vec<u8>,
    ) -> Result<(), WorkspaceError> {
        let worker = self
            .scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Same fencing as paste confirmation: a response bound to a worker
        // navigation retired must never be typed into its successor.
        if worker.generation() != worker_generation {
            return Err(WorkspaceError::stale_input(
                "clipboard response belongs to a closed terminal",
            ));
        }
        worker
            .active()
            .ok_or_else(|| WorkspaceError::new("no active terminal"))?
            .send_bytes(bytes)
            .map_err(|error| WorkspaceError::from_worker(&error))
    }

    pub fn detach(&self) {
        let _navigation = self
            .scene
            .navigation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.detach_locked();
    }

    fn detach_locked(&self) {
        detach_scene_locked(&self.scene);
    }

    /// Close this scene: unregister it from the runtime, tear down its
    /// presentations and workers, release its remote leases, fence its
    /// pending confirmations, and cancel every outstanding addressed
    /// request fail-closed — blocked operations it initiated fail with
    /// their established cancellation errors and are never reassigned to
    /// another scene. This is the lifecycle end of a scene opened with
    /// [`Workspace::open_scene`]; a scene never closed explicitly closes
    /// when its last handle drops. Idempotent. Other scenes are untouched
    /// and may explicitly retry the cancelled operations from scratch.
    pub fn close(&self) {
        pane_find::end_scene_find(&self.scene);
        release_scene(&self.scene);
    }

    /// Read this scene's queued events. Lane-1 work — worker polling, exit
    /// classification, and lease monitoring — happens on the runtime event
    /// pump, never here: this is a cheap read of the scene's inbox, safe to
    /// call from a UI thread at frame cadence.
    #[must_use]
    pub fn drain_events(&self) -> (Vec<WorkspaceEvent>, bool) {
        let mut inbox = self
            .scene
            .operation_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let take = inbox.len().min(MAX_EVENTS_PER_DRAIN);
        let emitted = inbox.drain(..take).map(|entry| entry.event).collect();
        (emitted, !inbox.is_empty())
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the runtime/scene split lengthens shared-state paths without adding logic"
    )]
    /// Read what a local refresh needs. The generation is read first, so a
    /// settings change that lands during or after the read makes the input stale.
    fn capture_local_refresh_input(&self) -> Option<LocalRefreshInput> {
        let runtime = &self.scene.runtime;
        let reconfigure_generation = runtime.local_reconfigure_generation.load(Ordering::Acquire);
        let config = runtime
            .local_config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        let executable = runtime
            .local_executable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        Some(LocalRefreshInput {
            config,
            executable,
            reconfigure_generation,
        })
    }

    /// Start local discovery. Returns `false` without touching the current
    /// refresh when the local settings changed after `input` was read: that
    /// change starts its own refresh.
    #[allow(clippy::too_many_lines)] // One task and the publication it owns.
    fn start_refresh(&self, input: LocalRefreshInput, presentation: RefreshPresentation) -> bool {
        let LocalRefreshInput {
            config,
            executable,
            reconfigure_generation,
        } = input;
        let scene = Arc::clone(&self.scene);
        let cancellation = CancellationToken::new();
        let Some(generation) =
            begin_refresh_if_current(&scene, reconfigure_generation, &cancellation, presentation)
        else {
            return false;
        };
        let deadline_scene = Arc::clone(&scene);
        let deadline_cancellation = cancellation.clone();
        if let Err(error) = scene.runtime.refresh_runtime.spawn_after(
            "ghosthub-local-refresh-deadline",
            refresh_budget(generation),
            deadline_cancellation.clone(),
            Box::new(move || {
                expire_refresh(&deadline_scene, generation, &deadline_cancellation);
            }),
        ) {
            fail_refresh_start(
                &scene,
                generation,
                &cancellation,
                "schedule local refresh deadline",
                &error,
            );
            return true;
        }
        let discovery = Arc::clone(&scene.runtime.discovery);
        let existing_host = scene
            .runtime
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|published| published.value.host.clone());
        let task_scene = Arc::clone(&scene);
        let task_cancellation = cancellation.clone();
        let spawn_result = scene.runtime.refresh_runtime.spawn(
            "ghosthub-local-discovery",
            Box::new(move || {
                if task_cancellation.is_cancelled() {
                    return;
                }
                let resolved = executable
                    .map_or_else(LocalExecutable::system_wsl, Ok)
                    .and_then(|executable| {
                        discovery.discover(config, executable, existing_host, &task_cancellation)
                    });
                if task_cancellation.is_cancelled() {
                    return;
                }
                let reconciliation = resolved.as_ref().ok().map(|context| {
                    (
                        context.snapshot.clone(),
                        context.host.socket_directory().map(str::to_owned),
                    )
                });
                let mut delayed_recoveries = Vec::new();
                let mut initial_hook_maintenance_host = None;
                let published = publish_refresh(&task_scene.runtime, generation, || {
                    if task_cancellation.is_cancelled() {
                        return;
                    }
                    match resolved {
                        Ok(context) => {
                            let is_first_for_epoch = task_scene
                                .runtime
                                .host
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .as_ref()
                                .is_none_or(|published| {
                                    published.value.snapshot.endpoint()
                                        != context.snapshot.endpoint()
                                        || published.value.snapshot.runtime()
                                            != context.snapshot.runtime()
                                });
                            if is_first_for_epoch {
                                initial_hook_maintenance_host =
                                    Some(context.snapshot.endpoint().host_id().to_owned());
                            }
                            delayed_recoveries =
                                publish_discovered_host(&task_scene, context, generation);
                        }
                        Err(error) => {
                            set_local_host_unavailable(
                                &task_scene.runtime,
                                error.kind(),
                                error.to_string(),
                            );
                        }
                    }
                    task_scene
                        .runtime
                        .refresh_finished
                        .store(generation, Ordering::Release);
                });
                if published && let Some((snapshot, socket_directory)) = reconciliation {
                    reconcile_presentation_session_names(
                        &task_scene.runtime,
                        generation,
                        &snapshot,
                        socket_directory.as_deref(),
                    );
                }
                task_cancellation.cancel();
                if published {
                    Self::restore_delayed_herdr_presentations(&task_scene, delayed_recoveries);
                    start_initial_kwt_refresh(&task_scene);
                    if let Some(host_id) = initial_hook_maintenance_host {
                        agent_hooks::maybe_maintain_host(&task_scene.runtime, &host_id);
                    }
                }
            }),
        );
        if let Err(error) = spawn_result {
            fail_refresh_start(
                &scene,
                generation,
                &cancellation,
                "start local discovery task",
                &error,
            );
        }
        true
    }

    fn restore_delayed_herdr_presentations(
        scene: &Arc<Scene>,
        recoveries: Vec<SuppressedHerdrPresentation>,
    ) {
        if recoveries.is_empty() {
            return;
        }
        let _operation = scene
            .runtime
            .session_operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for suppressed in recoveries {
            // The releasing refresh may run on any scene; the recovery
            // lands only on its owner. A closed owner's recovery is
            // dropped — the retained worker's Drop reaps its client.
            let Some(owner) = scene_by_id(&scene.runtime, suppressed.scene_id) else {
                continue;
            };
            let workspace = Self { scene: owner };
            workspace.restore_suppressed_herdr_presentation(Some(suppressed));
        }
    }

    fn restore_inventory_state(&self) {
        restore_scene_inventory_state(&self.scene);
    }
}

fn reserve_retained_attachment(
    state: &mut AttachmentState<AttachRequest>,
    retained: &ActiveAttachment<AttachRequest>,
    fallback: Option<FallbackAuthority>,
) -> Option<u64> {
    state.reserve_with_fallback(
        retained.request.clone(),
        retained.term,
        fallback.or_else(|| retained.fallback.clone()),
    )
}

fn is_local_host_id(id: &str) -> bool {
    matches!(id, "local" | "wsl")
}

fn require_local_host_id(host_id: &str) -> Result<(), WorkspaceError> {
    if is_local_host_id(host_id) {
        Ok(())
    } else {
        Err(WorkspaceError::new(
            "this session action requires the local host",
        ))
    }
}

fn current_remote_context(entry: &RemoteEntry) -> Option<&RemoteHostContext> {
    entry
        .context
        .as_ref()
        .filter(|context| context.generation == entry.generation)
}

fn choose_navigation_target(
    retained: Option<PresentationKey>,
    equivalent: Option<PresentationKey>,
    current: Result<AttachRequest, WorkspaceError>,
) -> Result<(PresentationKey, Option<AttachRequest>), WorkspaceError> {
    if let Some(key) = equivalent {
        return Ok((key, None));
    }
    match current {
        Ok(request) => {
            let key = request.presentation_key();
            if retained.as_ref() == Some(&key) {
                Ok((key, None))
            } else {
                Ok((key, Some(request)))
            }
        }
        Err(error) => retained.map_or(Err(error), |key| Ok((key, None))),
    }
}

struct KwtRefresh {
    host: RuntimeHost,
    endpoint: host::LocalEndpoint,
    runtime: host::LinuxRuntimeIdentity,
    cancellation: CancellationToken,
    generation: u64,
}

#[derive(Clone)]
enum KwtProjectMutationRequest {
    Add {
        path: String,
        expected_route_identity: Option<String>,
    },
    Remove {
        repository: String,
        path: String,
        registration_fingerprint: String,
    },
    AddDirectory {
        path: String,
        expected_route_identity: Option<String>,
    },
    RemoveDirectory {
        name: String,
        path: String,
        expected_route_identity: Option<String>,
    },
}

impl KwtProjectMutationRequest {
    const fn action(&self) -> KwtProjectAction {
        match self {
            Self::Add { .. } => KwtProjectAction::Add,
            Self::Remove { .. } => KwtProjectAction::Remove,
            Self::AddDirectory { .. } => KwtProjectAction::AddDirectory,
            Self::RemoveDirectory { .. } => KwtProjectAction::RemoveDirectory,
        }
    }
}

struct KwtProjectMutationTask {
    operation_id: u64,
    host: RuntimeHost,
    endpoint: host::LocalEndpoint,
    runtime: host::LinuxRuntimeIdentity,
    cancellation: CancellationToken,
    generation: u64,
    request: KwtProjectMutationRequest,
}

#[derive(Clone)]
enum KwtWorktreeOperation {
    Branches,
    PullRequests,
    ImportPullRequest {
        selector: String,
        navigation_generation: u64,
    },
    Create {
        branch: String,
        source: Option<String>,
        creates_branch: bool,
        navigation_generation: u64,
    },
    Remove {
        worktree_path: String,
        generation: String,
        session_name: String,
        socket_name: Option<String>,
        tmux_attach_mode: host::KwtTmuxAttachMode,
        live_target: Option<Arc<host::LiveSessionTarget>>,
        operation_id: u64,
        force: bool,
    },
}

#[derive(Clone)]
struct KwtWorktreeTask {
    host: RuntimeHost,
    endpoint: host::LocalEndpoint,
    runtime: host::LinuxRuntimeIdentity,
    cancellation: CancellationToken,
    generation: u64,
    operation_id: u64,
    repository: String,
    project_path: String,
    registration_fingerprint: String,
    operation: KwtWorktreeOperation,
}

struct KwtWorktreeListing {
    generation: u64,
    operation_id: u64,
    /// The scene whose dialog owns this listing: only it may cancel, and
    /// closing it cancels the listing and frees the shared KWT lane.
    scene_id: SceneId,
    cancellation: CancellationToken,
}

impl KwtWorktreeTask {
    const fn is_listing(&self) -> bool {
        matches!(
            self.operation,
            KwtWorktreeOperation::Branches | KwtWorktreeOperation::PullRequests
        )
    }
}

struct PendingKwtRemoval {
    force_required: bool,
    authority: u64,
    endpoint: host::LocalEndpoint,
    repository: String,
    project_path: String,
    registration_fingerprint: String,
    worktree_path: String,
    generation: String,
    session_name: String,
    socket_name: Option<String>,
    tmux_attach_mode: host::KwtTmuxAttachMode,
    live_target: Option<Arc<host::LiveSessionTarget>>,
}

struct KwtRemovalCapture {
    host: RuntimeHost,
    authority: u64,
    endpoint: host::LocalEndpoint,
    runtime: host::LinuxRuntimeIdentity,
    repository: String,
    project_path: String,
    registration_fingerprint: String,
    worktree_path: String,
    generation: String,
    session_name: String,
    socket_name: Option<String>,
    tmux_attach_mode: host::KwtTmuxAttachMode,
}

#[derive(Clone)]
struct PendingKwtCreation {
    /// The scene whose `NewWorktree` dialog blocks on this creation; its
    /// settlement events are delivered losslessly to exactly this scene.
    scene: SceneId,
    endpoint: host::LocalEndpoint,
    repository: String,
    project_path: String,
    registration_fingerprint: String,
    branch: String,
    navigation_generation: u64,
    baseline: Vec<KwtWorktreeIdentity>,
    refreshes_remaining: u8,
    deadline: Instant,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct KwtWorktreeIdentity {
    path: String,
    generation: Option<String>,
}

#[derive(Default)]
struct KwtWorktreeOutcome {
    refresh_kwt: bool,
    refresh_tmux: bool,
}

fn validate_kwt_worktree_operation(
    project: &ProjectItem,
    operation: &KwtWorktreeOperation,
) -> Result<(), WorkspaceError> {
    let KwtWorktreeOperation::Remove {
        worktree_path,
        generation,
        session_name,
        socket_name,
        tmux_attach_mode,
        ..
    } = operation
    else {
        return Ok(());
    };
    let worktree = project
        .worktrees
        .iter()
        .find(|worktree| {
            worktree.path == *worktree_path
                && worktree.generation.as_deref() == Some(generation)
                && worktree.session_name == *session_name
                && worktree.tmux_socket_name.as_ref() == socket_name.as_ref()
                && worktree.tmux_attach_mode == *tmux_attach_mode
        })
        .ok_or_else(|| {
            WorkspaceError::new("the selected worktree changed; refresh and choose it again")
        })?;
    if worktree.is_main {
        return Err(WorkspaceError::new(
            "the primary checkout cannot be removed",
        ));
    }
    Ok(())
}

fn kwt_pull_request_import_failure(
    kind: DiagnosticKind,
    detail: &str,
) -> (KwtWorktreeOutcome, String) {
    if kind == DiagnosticKind::Timeout {
        return (
            KwtWorktreeOutcome {
                refresh_kwt: true,
                refresh_tmux: false,
            },
            "Pull-request import timed out and may have completed. Ghosthub will refresh KWT inventory automatically."
                .to_owned(),
        );
    }
    (KwtWorktreeOutcome::default(), detail.to_owned())
}

fn remove_cached_kwt_worktree(
    host: &mut HostItem,
    repository: &str,
    project_path: &str,
    registration_fingerprint: &str,
    worktree_path: &str,
    generation: &str,
) -> bool {
    let Some(project) = host.projects.iter_mut().find(|project| {
        project.repository == repository
            && project.path == project_path
            && project.registration_fingerprint == registration_fingerprint
    }) else {
        return false;
    };
    let before = project.worktrees.len();
    project.worktrees.retain(|worktree| {
        worktree.path != worktree_path || worktree.generation.as_deref() != Some(generation)
    });
    project.worktrees.len() != before
}

fn preflight_kwt_worktree_remove(
    task: &KwtWorktreeTask,
    worktree_path: &str,
    generation: &str,
    session_name: &str,
    socket_name: Option<&str>,
    tmux_attach_mode: host::KwtTmuxAttachMode,
) -> Result<(), String> {
    if tmux_attach_mode == host::KwtTmuxAttachMode::Protected && socket_name.is_none() {
        return Err(
            "the protected worktree endpoint is unresolved; refresh and review the removal again"
                .to_owned(),
        );
    }
    let inventory = task
        .host
        .discover_kwt(&task.endpoint, &task.runtime, &task.cancellation)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "KWT is no longer available on this host".to_owned())?;
    let current = inventory.projects().iter().find_map(|project| {
        let identity_matches = project.project().repository() == task.repository
            && project.project().path() == task.project_path
            && project.project().registration_fingerprint() == task.registration_fingerprint;
        identity_matches.then(|| {
            project.worktrees().iter().find(|worktree| {
                worktree.path() == worktree_path
                    && worktree.generation() == Some(generation)
                    && worktree.session_name() == session_name
                    && worktree.tmux_socket_name() == socket_name
                    && worktree.tmux_attach_mode() == tmux_attach_mode
                    && !worktree.is_main()
            })
        })?
    });
    current
        .ok_or_else(|| {
            "the worktree changed after confirmation; refresh and review the removal again"
                .to_owned()
        })
        .map(|_| ())
}

fn capture_kwt_creation_baseline(
    task: &KwtWorktreeTask,
) -> Result<Vec<KwtWorktreeIdentity>, WorkspaceError> {
    let inventory = task
        .host
        .discover_kwt(&task.endpoint, &task.runtime, &task.cancellation)
        .map_err(|error| WorkspaceError::new(error.to_string()))?
        .ok_or_else(|| WorkspaceError::new("KWT is no longer available on this host"))?;
    let project = inventory
        .projects()
        .iter()
        .find(|project| {
            project.project().repository() == task.repository
                && project.project().path() == task.project_path
                && project.project().registration_fingerprint() == task.registration_fingerprint
        })
        .ok_or_else(|| {
            WorkspaceError::new(
                "the selected project changed; refresh it before creating a worktree",
            )
        })?;
    Ok(project
        .worktrees()
        .iter()
        .map(kwt_worktree_identity)
        .collect())
}

fn kwt_worktree_identity(worktree: &host::KwtWorktree) -> KwtWorktreeIdentity {
    KwtWorktreeIdentity {
        path: worktree.path().to_owned(),
        generation: worktree.generation().map(str::to_owned),
    }
}

fn kwt_identity_was_in_baseline(
    baseline: &[KwtWorktreeIdentity],
    worktree: &host::KwtWorktree,
) -> bool {
    baseline.iter().any(|identity| {
        identity.path == worktree.path()
            || identity
                .generation
                .as_deref()
                .is_some_and(|generation| worktree.generation() == Some(generation))
    })
}

fn pending_kwt_creation(
    scene: SceneId,
    task: &KwtWorktreeTask,
    branch: &str,
    navigation_generation: u64,
    baseline: Vec<KwtWorktreeIdentity>,
) -> PendingKwtCreation {
    PendingKwtCreation {
        scene,
        endpoint: task.endpoint.clone(),
        repository: task.repository.clone(),
        project_path: task.project_path.clone(),
        registration_fingerprint: task.registration_fingerprint.clone(),
        branch: branch.to_owned(),
        navigation_generation,
        baseline,
        refreshes_remaining: PENDING_KWT_CREATION_REFRESH_LIMIT,
        deadline: Instant::now() + PENDING_KWT_CREATION_LIFETIME,
    }
}

fn pending_kwt_creation_target(
    pending: &PendingKwtCreation,
    inventory: &KwtInventory,
) -> Option<KwtWorktreeTarget> {
    let project = inventory.projects().iter().find(|project| {
        project.project().repository() == pending.repository
            && project.project().path() == pending.project_path
            && project.project().registration_fingerprint() == pending.registration_fingerprint
    })?;
    let worktree = project.worktrees().iter().find(|worktree| {
        worktree.branch() == pending.branch
            && !kwt_identity_was_in_baseline(&pending.baseline, worktree)
    })?;
    Some(KwtWorktreeTarget {
        host_id: pending.endpoint.host_id().to_owned(),
        endpoint: pending.endpoint.name().to_owned(),
        repository: pending.repository.clone(),
        project_path: pending.project_path.clone(),
        registration_fingerprint: pending.registration_fingerprint.clone(),
        worktree_path: worktree.path().to_owned(),
        generation: worktree.generation().map(str::to_owned),
        session_name: worktree.session_name().to_owned(),
        tmux_socket_name: worktree.tmux_socket_name().map(str::to_owned),
        tmux_attach_mode: worktree.tmux_attach_mode(),
    })
}

const fn refresh_budget(generation: u64) -> Duration {
    if generation == 1 {
        Duration::from_secs(45)
    } else {
        Duration::from_secs(30)
    }
}

struct RemoteConstructiveReset<'a> {
    scene: &'a Scene,
    host_id: &'a str,
    navigation_generation: u64,
}

struct RemoteAttachmentReset<'a> {
    scene: &'a Scene,
    host_id: &'a str,
    navigation_generation: u64,
}

impl Drop for RemoteAttachmentReset<'_> {
    fn drop(&mut self) {
        clear_remote_attachment_registration(
            &self.scene.runtime,
            self.host_id,
            self.navigation_generation,
        );
    }
}

impl Drop for RemoteConstructiveReset<'_> {
    fn drop(&mut self) {
        let _pending = settle_remote_constructive_task(
            &self.scene.runtime,
            self.host_id,
            self.navigation_generation,
            false,
        );
        self.scene
            .runtime
            .remote_constructive_in_flight
            .store(false, Ordering::Release);
    }
}

fn cancel_remote_constructive(entry: &mut RemoteEntry) {
    let Some(operation) = entry.constructive_cancellation.take() else {
        return;
    };
    match operation {
        RemoteConstructiveState::Active {
            cancellation,
            launched,
            target,
            ..
        } => {
            let launched = launched.load(Ordering::Acquire);
            cancellation.cancel();
            if launched {
                entry.constructive_cancellation =
                    Some(RemoteConstructiveState::PendingReconciliation(target));
            }
        }
        pending @ RemoteConstructiveState::PendingReconciliation(_) => {
            entry.constructive_cancellation = Some(pending);
        }
    }
}

/// Cancel every scene's attach attempt on this entry. Only
/// connection-authority transitions (disconnect, reconnect, removal,
/// connection failure) may use this; scene-initiated cancellation goes
/// through `cancel_scene_remote_attachments`.
fn cancel_remote_attachment(entry: &mut RemoteEntry) {
    for operation in entry.renames.drain(..) {
        operation.cancellation.cancel();
    }
    for attempt in entry.attachment_attempts.drain(..) {
        attempt.cancellation.cancel();
    }
}

fn remote_snapshot_authority_matches(
    current: &RemoteTmuxSnapshot,
    expected: &RemoteTmuxSnapshot,
) -> bool {
    current.endpoint() == expected.endpoint()
        && current.route_identity() == expected.route_identity()
        && current.lease_generation() == expected.lease_generation()
        && current.inventory_generation() == expected.inventory_generation()
}

fn validate_remote_publication_fence(
    entry: &RemoteEntry,
    fence: &RemotePublicationFence<'_>,
) -> Result<(), WorkspaceError> {
    let context = entry
        .context
        .as_ref()
        .ok_or_else(|| WorkspaceError::new("the SSH host disconnected during the operation"))?;
    if fence.cancellation.is_cancelled()
        || entry.generation != fence.connection_generation
        || !remote_snapshot_authority_matches(&context.snapshot, fence.snapshot)
    {
        return Err(WorkspaceError::new(
            "the SSH connection changed during the operation; refresh before trying again",
        ));
    }
    Ok(())
}

fn resolve_remote_herdr_attach_target(
    inventory: &HerdrInventory,
    expected_executable: &str,
    expected: &session::HerdrSessionRecord,
) -> Result<(String, session::HerdrSessionRecord), WorkspaceError> {
    let HerdrInventory::Available {
        executable,
        sessions,
        ..
    } = inventory
    else {
        return Err(WorkspaceError::new(
            "Herdr is not available on this SSH host",
        ));
    };
    if executable != expected_executable {
        return Err(WorkspaceError::new(
            "the remote Herdr executable changed; refresh before opening the session",
        ));
    }
    let session = sessions
        .iter()
        .find(|session| session.name() == expected.name())
        .ok_or_else(|| WorkspaceError::new("Herdr session is no longer available"))?;
    if session.state() != HerdrSessionState::Running
        || session.is_default() != expected.is_default()
        || session.session_directory() != expected.session_directory()
        || session.socket_path() != expected.socket_path()
    {
        return Err(WorkspaceError::new(
            "Herdr session identity changed; refresh before opening it",
        ));
    }
    Ok((executable.clone(), session.clone()))
}

fn resolve_remote_zellij_attach_target(
    inventory: &ZellijInventory,
    expected_executable: &str,
    expected_name: &str,
) -> Result<(String, session::ZellijSessionRecord), WorkspaceError> {
    let ZellijInventory::Available {
        executable,
        sessions,
    } = inventory
    else {
        return Err(WorkspaceError::new(
            "Zellij is not available on this SSH host",
        ));
    };
    if executable != expected_executable {
        return Err(WorkspaceError::new(
            "the remote Zellij executable changed; refresh before opening the session",
        ));
    }
    let session = sessions
        .iter()
        .find(|session| session.name() == expected_name)
        .cloned()
        .ok_or_else(|| {
            WorkspaceError::new("Zellij session is no longer active; refresh before opening it")
        })?;
    Ok((executable.clone(), session))
}

fn resolve_remote_herdr_core_attach_target(
    inventory: &HerdrCoreInventory,
    expected_executable: &str,
    expected_address: &str,
) -> Result<(String, String), WorkspaceError> {
    let HerdrCoreInventory::Available {
        executable,
        listing,
    } = inventory
    else {
        return Err(WorkspaceError::new(
            "Herdr Core is not available on this SSH host",
        ));
    };
    if executable != expected_executable {
        return Err(WorkspaceError::new(
            "the remote Herdr Core executable changed; refresh before opening the terminal",
        ));
    }
    let row = listing
        .rows
        .iter()
        .find(|row| !row.is_tab && row.address == expected_address)
        .ok_or_else(|| {
            WorkspaceError::new("Herdr terminal is no longer live; refresh before opening it")
        })?;
    Ok((executable.clone(), row.address.clone()))
}

fn lock_session_operations<'a>(
    scene: &'a Scene,
    cancellation: &CancellationToken,
) -> Option<std::sync::MutexGuard<'a, ()>> {
    loop {
        match scene.runtime.session_operations.try_lock() {
            Ok(operation) => return Some(operation),
            Err(TryLockError::Poisoned(error)) => return Some(error.into_inner()),
            Err(TryLockError::WouldBlock) => {
                if cancellation.wait_cancelled(Duration::from_millis(10)) {
                    return None;
                }
            }
        }
    }
}

fn run_herdr_lifecycle(workspace: &Workspace, pending: &LocalHerdrLifecycle) {
    let _operation = workspace
        .scene
        .runtime
        .session_operations
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut suppressed = Vec::new();
    match pending.host.mutate_herdr_session(
        (&pending.endpoint, &pending.runtime),
        &pending.executable,
        &pending.record,
        pending.action,
        &CancellationToken::new(),
        || {
            reserve_constructive_inventory(&workspace.scene.runtime);
            if pending.action == HerdrLifecycleAction::Stop {
                suppressed = workspace.close_herdr_presentations(pending);
            }
        },
    ) {
        Ok(record) => {
            workspace.finish_herdr_presentation(
                &pending.endpoint,
                &pending.runtime,
                &pending.record,
            );
            if let Err(error) = publish_herdr_lifecycle_response(&workspace.scene, pending, record)
            {
                reconcile_herdr_lifecycle_failure(
                    workspace,
                    pending,
                    format!(
                        "Herdr {} succeeded, but Ghosthub could not publish the result: {error}",
                        pending.action.command()
                    ),
                    Vec::new(),
                );
            } else {
                finish_herdr_lifecycle_state(&workspace.scene.runtime, pending.operation_id);
                let _reconciled = reconcile_herdr_lifecycle_inventory(&workspace.scene, pending);
            }
        }
        Err(error) => {
            reconcile_herdr_lifecycle_failure(workspace, pending, error.to_string(), suppressed);
        }
    }
}

fn reconcile_herdr_lifecycle_failure(
    workspace: &Workspace,
    pending: &LocalHerdrLifecycle,
    operation_error: String,
    suppressed: Vec<SuppressedHerdrPresentation>,
) {
    match reconcile_herdr_lifecycle_inventory(&workspace.scene, pending) {
        Ok(snapshot) => {
            finish_herdr_lifecycle_state(&workspace.scene.runtime, pending.operation_id);
            if herdr_session_is_still_running(&snapshot, pending) {
                workspace.restore_suppressed_herdr_presentations(suppressed);
            } else {
                workspace.finish_herdr_presentation(
                    &pending.endpoint,
                    &pending.runtime,
                    &pending.record,
                );
            }
            workspace.push_operation_error(operation_error);
        }
        Err(reconciliation_error) => {
            let message = format!(
                "{operation_error}; Ghosthub could not reconcile the Herdr session: {reconciliation_error}"
            );
            publish_herdr_lifecycle_uncertain(
                &workspace.scene.runtime,
                pending,
                suppressed,
                &message,
            );
            workspace.push_operation_error(message);
        }
    }
}

fn poll_session_startup<T>(
    backend: &str,
    cancellation: &CancellationToken,
    delays: &[Duration],
    mut probe: impl FnMut() -> Result<Option<T>, WorkspaceError>,
) -> Result<Option<T>, WorkspaceError> {
    let mut delay_index = 0;
    loop {
        if cancellation.is_cancelled() {
            return Err(WorkspaceError::new(format!(
                "{backend} startup was cancelled"
            )));
        }
        if let Some(value) = probe()? {
            return Ok(Some(value));
        }
        let Some(delay) = delays.get(delay_index).copied() else {
            return Ok(None);
        };
        delay_index += 1;
        if cancellation.wait_cancelled(delay) {
            return Err(WorkspaceError::new(format!(
                "{backend} startup was cancelled"
            )));
        }
    }
}

fn validate_herdr_launch_precondition(
    precondition: &HerdrLaunchPrecondition,
    current: Option<&session::HerdrSessionRecord>,
) -> Result<(), WorkspaceError> {
    match (precondition, current) {
        (HerdrLaunchPrecondition::Absent, None) => {}
        (HerdrLaunchPrecondition::Absent, Some(_)) => {
            return Err(WorkspaceError::new(
                "a Herdr session with this name already exists; restart it instead",
            ));
        }
        (HerdrLaunchPrecondition::Stopped(expected), Some(current))
            if current.state() == HerdrSessionState::Stopped
                && current.is_default() == expected.is_default()
                && current.session_directory() == expected.session_directory()
                && current.socket_path() == expected.socket_path() => {}
        (HerdrLaunchPrecondition::Stopped(_), Some(current))
            if current.state() == HerdrSessionState::Running =>
        {
            return Err(WorkspaceError::new("Herdr session is already running"));
        }
        (HerdrLaunchPrecondition::Stopped(_), Some(_)) => {
            return Err(WorkspaceError::new(
                "Herdr session moved to a different configuration",
            ));
        }
        (HerdrLaunchPrecondition::Stopped(_), None) => {
            return Err(WorkspaceError::new("Herdr session no longer exists"));
        }
    }
    Ok(())
}

fn herdr_launch_result_matches(
    precondition: &HerdrLaunchPrecondition,
    expected_name: &str,
    current: &session::HerdrSessionRecord,
) -> bool {
    if current.name() != expected_name
        || current.is_default() != precondition.is_default()
        || current.state() != HerdrSessionState::Running
    {
        return false;
    }
    match precondition {
        HerdrLaunchPrecondition::Absent => true,
        HerdrLaunchPrecondition::Stopped(expected) => {
            current.session_directory() == expected.session_directory()
                && current.socket_path() == expected.socket_path()
        }
    }
}

fn creation_launch_geometry(geometry: TerminalGeometry) -> TerminalGeometry {
    if geometry.grid.columns() >= CREATE_IDENTITY_MIN_COLUMNS {
        return geometry;
    }
    TerminalGeometry {
        grid: GridSize::new(CREATE_IDENTITY_MIN_COLUMNS, geometry.grid.rows())
            .expect("creation identity grid is valid"),
        ..geometry
    }
}

fn created_session(
    snapshot: &HostSnapshot,
    client_identity: &session::SessionIdentity,
) -> Option<session::DiscoveredSession> {
    snapshot
        .sessions()
        .iter()
        .find(|session| session.identity() == client_identity)
        .cloned()
}

fn herdr_session_is_still_running(snapshot: &HostSnapshot, pending: &LocalHerdrLifecycle) -> bool {
    herdr_record_is_still_running(
        snapshot,
        &pending.endpoint,
        &pending.runtime,
        &pending.executable,
        &pending.record,
    )
}

fn herdr_record_is_still_running(
    snapshot: &HostSnapshot,
    endpoint: &host::LocalEndpoint,
    runtime: &host::LinuxRuntimeIdentity,
    expected_executable: &str,
    expected: &session::HerdrSessionRecord,
) -> bool {
    snapshot.endpoint() == endpoint
        && snapshot.runtime() == runtime
        && matches!(
            snapshot.herdr(),
            HerdrInventory::Available {
                executable,
                sessions,
                ..
            } if executable == expected_executable
                && sessions.iter().any(|record| {
                    record.name() == expected.name()
                        && record.state() == HerdrSessionState::Running
                        && record.is_default() == expected.is_default()
                        && record.session_directory() == expected.session_directory()
                        && record.socket_path() == expected.socket_path()
                })
        )
}

#[cfg(test)]
fn herdr_lifecycle_is_reflected(snapshot: &HostSnapshot, pending: &LocalHerdrLifecycle) -> bool {
    let HerdrInventory::Available { sessions, .. } = snapshot.herdr() else {
        return false;
    };
    let current = sessions
        .iter()
        .find(|session| session.name() == pending.record.name());
    match pending.action {
        HerdrLifecycleAction::Stop => current.is_some_and(|record| {
            record.state() == HerdrSessionState::Stopped
                && record.is_default() == pending.record.is_default()
                && record.session_directory() == pending.record.session_directory()
                && record.socket_path() == pending.record.socket_path()
        }),
        HerdrLifecycleAction::Delete => current.is_none(),
    }
}

fn kwt_attachment_failure(fresh: &HostSnapshot, error: impl fmt::Display) -> AttachFreshError {
    AttachFreshError::SessionChanged {
        error: WorkspaceError::new(error.to_string()),
        snapshot: Box::new(fresh.clone()),
    }
}

fn discover_fresh_runtime(request: &AttachRequest) -> Result<HostSnapshot, AttachFreshError> {
    let fresh = request
        .host
        .discover(&PtyAdmissionAttacher::new())
        .map_err(|error| AttachFreshError::Host(WorkspaceError::new(error.to_string())))?;
    if fresh.endpoint() != &request.endpoint || fresh.runtime() != &request.runtime {
        return Err(AttachFreshError::SessionChanged {
            error: WorkspaceError::new(
                "Local runtime changed since session discovery; refresh and try again",
            ),
            snapshot: Box::new(fresh),
        });
    }
    Ok(fresh)
}

fn resolve_retained_retry_request(
    retry: &RetainedRetry,
    fresh: &HostSnapshot,
) -> Option<AttachRequest> {
    let name = refreshed_session_name(&retry.key, fresh, retry.request.host.socket_directory())?;
    let mut request = retry.request.clone();
    name.clone_into(&mut request.name);
    Some(request)
}

fn validate_protected_worktree_inventory(
    request: &AttachRequest,
    cancellation: &CancellationToken,
) -> Result<(), WorkspaceError> {
    let AttachTarget::ProtectedWorktree {
        repository,
        project_path,
        registration_fingerprint,
        path,
        generation,
        session_name,
        tmux_socket_name,
    } = &request.target
    else {
        return Err(WorkspaceError::new(
            "protected worktree authority was missing",
        ));
    };
    let inventory = request
        .host
        .discover_kwt(&request.endpoint, &request.runtime, cancellation)
        .map_err(|error| WorkspaceError::new(error.to_string()))?
        .ok_or_else(|| WorkspaceError::new("KWT is no longer available on this host"))?;
    let exact = inventory.projects().iter().any(|project| {
        project.project().repository() == repository
            && project.project().path() == project_path
            && project.project().registration_fingerprint() == registration_fingerprint
            && project.worktrees().iter().any(|worktree| {
                worktree.path() == path
                    && worktree.generation() == Some(generation)
                    && worktree.session_name() == session_name
                    && worktree.tmux_socket_name() == Some(tmux_socket_name)
                    && worktree.tmux_attach_mode() == host::KwtTmuxAttachMode::Protected
            })
    });
    if exact {
        Ok(())
    } else {
        Err(WorkspaceError::new(
            "the protected worktree changed; refresh and choose it again",
        ))
    }
}

enum WorktreeLaunchError {
    RetryWithXterm,
    Attach(AttachFreshError),
}

impl WorktreeLaunchError {
    fn into_attach_error(self) -> AttachFreshError {
        match self {
            Self::RetryWithXterm => AttachFreshError::Host(WorkspaceError::new(
                "KWT worktree client could not use the selected terminal type",
            )),
            Self::Attach(error) => error,
        }
    }
}

#[derive(Debug)]
enum WorktreeClientStartupError {
    RetryWithXterm,
    Failed(WorkspaceError),
}

fn wait_for_worktree_client_startup(
    term: AttachTerm,
    cancellation: &CancellationToken,
    backoff: &[Duration],
    mut observe: impl FnMut() -> Result<TerminalStartup, WorkspaceError>,
    mut readiness: impl FnMut() -> Result<Option<session::AttachedTmuxClient>, WorkspaceError>,
) -> Result<session::AttachedTmuxClient, WorktreeClientStartupError> {
    let mut candidate = None;
    for delay in backoff {
        match observe().map_err(WorktreeClientStartupError::Failed)? {
            TerminalStartup::Exited { code, output_tail } => {
                return classify_kwt_startup_exit(code, &output_tail, term);
            }
            TerminalStartup::Failed(error) => {
                return Err(WorktreeClientStartupError::Failed(WorkspaceError::new(
                    format!("KWT could not open the worktree: {error}"),
                )));
            }
            TerminalStartup::Confirmed | TerminalStartup::Pending => {}
        }
        if let Some(identity) = readiness().map_err(WorktreeClientStartupError::Failed)? {
            if candidate.as_ref() == Some(&identity) {
                return Ok(identity);
            }
            candidate = Some(identity);
        } else {
            candidate = None;
        }
        if cancellation.wait_cancelled(*delay) {
            return Err(WorktreeClientStartupError::Failed(WorkspaceError::new(
                "KWT worktree startup was cancelled",
            )));
        }
    }
    match observe().map_err(WorktreeClientStartupError::Failed)? {
        TerminalStartup::Exited { code, output_tail } => {
            classify_kwt_startup_exit(code, &output_tail, term)
        }
        TerminalStartup::Failed(error) => Err(WorktreeClientStartupError::Failed(
            WorkspaceError::new(format!("KWT could not open the worktree: {error}")),
        )),
        TerminalStartup::Confirmed | TerminalStartup::Pending => {
            if let Some(identity) = readiness().map_err(WorktreeClientStartupError::Failed)?
                && candidate.as_ref() == Some(&identity)
            {
                return Ok(identity);
            }
            Err(WorktreeClientStartupError::Failed(WorkspaceError::new(
                "KWT worktree client did not establish an attached tmux client",
            )))
        }
    }
}

fn classify_kwt_startup_exit<T>(
    code: u32,
    output_tail: &str,
    term: AttachTerm,
) -> Result<T, WorktreeClientStartupError> {
    if is_exact_terminfo_startup_failure(output_tail, term) && term == AttachTerm::Xterm256Color {
        return Err(WorktreeClientStartupError::RetryWithXterm);
    }
    let message = if is_exact_terminfo_startup_failure(output_tail, term) {
        "The local host does not provide usable xterm terminfo for terminal attachment".to_owned()
    } else {
        format!(
            "KWT could not open the worktree: {}",
            classify_kwt_client_exit(code, output_tail)
        )
    };
    Err(WorktreeClientStartupError::Failed(WorkspaceError::new(
        message,
    )))
}

fn classify_kwt_client_exit(code: u32, output_tail: &str) -> String {
    host::kwt_command_failure_message(output_tail.as_bytes()).unwrap_or_else(|| {
        let output = output_tail.trim();
        if output.is_empty() {
            format!("KWT client exited with status {code}")
        } else {
            format!("KWT client exited with status {code}: {output}")
        }
    })
}

fn fresh_herdr_session(
    snapshot: &HostSnapshot,
    target: &AttachTarget,
) -> Option<session::HerdrSessionRecord> {
    let AttachTarget::Herdr {
        executable,
        is_default,
        session_directory,
        socket_path,
    } = target
    else {
        return None;
    };
    let HerdrInventory::Available {
        executable: current_executable,
        sessions,
        ..
    } = snapshot.herdr()
    else {
        return None;
    };
    (current_executable == executable)
        .then(|| {
            sessions.iter().find(|session| {
                session.is_default() == *is_default
                    && session.session_directory() == session_directory
                    && session.socket_path() == socket_path
                    && session.state() == HerdrSessionState::Running
            })
        })
        .flatten()
        .cloned()
}

fn default_colors(appearance: &Appearance) -> DefaultColors {
    DefaultColors::new(rgb(appearance.foreground()), rgb(appearance.background()))
}

pub(crate) fn current_default_colors(runtime: &Runtime) -> DefaultColors {
    let appearance = runtime
        .appearance
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    default_colors(&appearance)
}

pub(crate) fn current_default_cursor_shape(runtime: &Runtime) -> CursorShape {
    runtime.cursor_default.load()
}

pub(crate) fn current_remote_clipboard_policy(runtime: &Runtime) -> ClipboardPolicy {
    let appearance = runtime
        .appearance
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ClipboardPolicy::remote(appearance.allow_remote_clipboard_write())
}

/// Push the new default cursor shape to every live worker across every
/// scene; existing surfaces reflect the setting without a restart.
fn update_default_cursor_shapes(initiator: &Arc<Scene>, shape: CursorShape) {
    for scene in live_scenes(&initiator.runtime) {
        if let Some(worker) = scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
        {
            worker.set_default_cursor_shape(shape);
        }
        {
            let retained = scene
                .retained_presentations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for presentation in &retained.entries {
                presentation.worker.set_default_cursor_shape(shape);
            }
        }
        let remote = scene
            .remote_retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for presentation in &remote.entries {
            presentation.worker.set_default_cursor_shape(shape);
        }
    }
}

fn update_remote_clipboard_policies(initiator: &Arc<Scene>, policy: ClipboardPolicy) {
    for scene in live_scenes(&initiator.runtime) {
        if let Some(worker) = scene
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active()
        {
            worker.set_clipboard_policy(policy);
        }
        {
            let retained = scene
                .retained_presentations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for presentation in &retained.entries {
                presentation.worker.set_clipboard_policy(policy);
            }
        }
        let remote = scene
            .remote_retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for presentation in &remote.entries {
            presentation.worker.set_clipboard_policy(policy);
        }
        drop(remote);
        if !policy.allows_osc52_write() {
            purge_queued_clipboard_writes(&scene);
        }
    }
}

pub(crate) fn reconcile_worker_terminal_settings(runtime: &Runtime, worker: &TerminalWorker) {
    worker.set_default_cursor_shape(current_default_cursor_shape(runtime));
    worker.set_clipboard_policy(current_remote_clipboard_policy(runtime));
}

pub(crate) fn insert_retained_presentation(
    runtime: &Runtime,
    retained: &Mutex<crate::RetainedPresentations<TerminalWorker>>,
    presentation: RetainedPresentation<TerminalWorker>,
) {
    let mut retained = retained
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    reconcile_worker_terminal_settings(runtime, &presentation.worker);
    retained.insert(presentation);
}

pub(crate) fn insert_remote_retained_presentation(
    runtime: &Runtime,
    retained: &Mutex<crate::RemoteRetainedPresentations>,
    presentation: RemoteRetainedPresentation,
) {
    let mut retained = retained
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    reconcile_worker_terminal_settings(runtime, &presentation.worker);
    retained.insert(presentation);
}

pub(crate) fn reconcile_active_worker_terminal_settings(
    runtime: &Runtime,
    workers: &WorkerState<TerminalWorker>,
) {
    reconcile_worker_terminal_settings(
        runtime,
        workers
            .active()
            .expect("worker was published before terminal settings reconciliation"),
    );
}

fn rgb(color: u32) -> Rgb {
    Rgb::new(
        ((color >> 16) & 0xff) as u8,
        ((color >> 8) & 0xff) as u8,
        (color & 0xff) as u8,
    )
}

fn ready_content(snapshot: &HostSnapshot) -> WorkspaceContent {
    WorkspaceContent::Ready {
        endpoint: snapshot.endpoint().name().to_owned(),
        sessions: snapshot
            .sessions()
            .iter()
            .map(SessionItem::from_discovered)
            .collect(),
    }
}

fn apply_herdr_inventory(host: &mut HostItem, inventory: &HerdrInventory) {
    match inventory {
        HerdrInventory::Unavailable => {
            host.herdr_available = false;
            host.herdr_pane_split = false;
            host.herdr_sessions.clear();
            host.herdr_diagnostic = None;
        }
        HerdrInventory::Available {
            sessions,
            pane_split,
            ..
        } => {
            host.herdr_available = true;
            host.herdr_pane_split = *pane_split;
            host.herdr_sessions = sessions
                .iter()
                .map(|session| {
                    HerdrSessionItem::new(session.name(), session.is_default(), session.state())
                })
                .collect();
            host.herdr_diagnostic = None;
        }
        HerdrInventory::Failed(error) => {
            host.herdr_diagnostic = Some(HostDiagnostic::new(error.kind(), error.to_string()));
        }
    }
}

fn apply_herdr_core_inventory(host: &mut HostItem, inventory: &HerdrCoreInventory) {
    match inventory {
        HerdrCoreInventory::Unavailable => {
            host.herdr_core_available = false;
            host.herdr_core_rows.clear();
            host.herdr_core_diagnostic = None;
        }
        HerdrCoreInventory::Available { listing, .. } => {
            host.herdr_core_available = true;
            host.herdr_core_rows.clone_from(&listing.rows);
            host.herdr_core_diagnostic = None;
        }
        HerdrCoreInventory::Failed(error) => {
            host.herdr_core_diagnostic = Some(HostDiagnostic::new(error.kind(), error.to_string()));
        }
    }
}

fn apply_zellij_inventory(host: &mut HostItem, inventory: &ZellijInventory) {
    match inventory {
        ZellijInventory::Unavailable => {
            host.zellij_available = false;
            host.zellij_sessions.clear();
            host.zellij_diagnostic = None;
        }
        ZellijInventory::Available { sessions, .. } => {
            host.zellij_available = true;
            host.zellij_sessions = sessions
                .iter()
                .map(|session| SessionItem::new(session.name(), 0))
                .collect();
            host.zellij_diagnostic = None;
        }
        ZellijInventory::Failed(error) => {
            host.zellij_diagnostic = Some(HostDiagnostic::new(error.kind(), error.to_string()));
        }
    }
}

fn project_herdr_lifecycle(
    hosts: &mut [HostItem],
    current_runtime: Option<&(host::LocalEndpoint, host::LinuxRuntimeIdentity)>,
    lifecycle: &Mutex<HerdrLifecycleState>,
) {
    {
        let lifecycle = lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for operation in &lifecycle.remote {
            if let Some(host) = hosts
                .iter_mut()
                .find(|host| host.id == operation.request.host_id)
                && let Some(session) = host
                    .herdr_sessions
                    .iter_mut()
                    .find(|session| session.name == operation.request.session.name())
            {
                session.lifecycle_action = Some(operation.action);
            }
        }
    }
    let Some((endpoint, runtime)) = current_runtime else {
        return;
    };
    let lifecycle = lifecycle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(host) = hosts
        .iter_mut()
        .find(|host| is_local_host_id(&host.id) && host.endpoint == endpoint.name())
    else {
        return;
    };
    for session in &mut host.herdr_sessions {
        let key = HerdrOperationKey {
            endpoint: endpoint.clone(),
            runtime: runtime.clone(),
            name: session.name.clone(),
        };
        session.lifecycle_action = lifecycle.in_flight_action(&key);
        session.launch_pending = lifecycle.launch_pending(&key);
    }
}

fn reconcile_kwt_session_availability(host: &mut HostItem) {
    let sessions = host
        .sessions
        .iter()
        .map(SessionItem::name)
        .collect::<std::collections::HashSet<_>>();
    let kwt_sessions = host
        .kwt_sessions
        .iter()
        .map(SessionItem::name)
        .collect::<std::collections::HashSet<_>>();
    let remote = host.is_ssh();
    let available = |socket: Option<&str>, name: &str| match socket {
        None => sessions.contains(name),
        Some("kwt") if remote => kwt_sessions.contains(name),
        Some(_) => false,
    };
    for project in &mut host.projects {
        for worktree in &mut project.worktrees {
            worktree.session_available = worktree.tmux_attach_mode
                == host::KwtTmuxAttachMode::Direct
                && available(worktree.tmux_socket_name.as_deref(), &worktree.session_name);
        }
    }
    for workspace in &mut host.directory_workspaces {
        if remote
            || (workspace.tmux_attach_mode == host::KwtTmuxAttachMode::Direct
                && workspace.tmux_socket_name.is_none())
        {
            workspace.session_available = workspace.tmux_attach_mode
                == host::KwtTmuxAttachMode::Direct
                && available(
                    workspace.tmux_socket_name.as_deref(),
                    &workspace.session_name,
                );
        }
    }
}

fn classify_terminal_exit(code: u32, output_tail: &str) -> String {
    let lower = output_tail.to_ascii_lowercase();
    if is_identity_mismatch_exit(code, output_tail) {
        return "session identity changed immediately before attachment; refresh and try again"
            .to_owned();
    }
    if lower.contains("can't find session") || lower.contains("no sessions") {
        return "the tmux session no longer exists; refresh and choose another session".to_owned();
    }
    format!("tmux client exited with status {code}")
}

fn classify_remote_terminal_exit(
    code: u32,
    output_tail: &str,
    identity_mismatch_marker: Option<&str>,
) -> Option<String> {
    let has_identity_mismatch = identity_mismatch_marker.is_some_and(|marker| {
        output_tail
            .lines()
            .map(str::trim)
            .any(|line| line == marker)
    });
    if has_identity_mismatch {
        return Some(
            "session identity changed immediately before attachment; refresh and try again"
                .to_owned(),
        );
    }
    // The PTY tail mixes screen updates and session contents with client errors.
    (code != 0).then(|| format!("Remote session client exited with status {code}"))
}

fn classify_terminal_exit_event(
    code: u32,
    output_tail: &str,
    term: AttachTerm,
    client_confirmed_live: bool,
) -> (bool, Option<String>) {
    if is_identity_mismatch_exit(code, output_tail) {
        return (false, Some(classify_terminal_exit(code, output_tail)));
    }
    if code == 0 {
        return (false, None);
    }
    let startup_terminfo_failure =
        !client_confirmed_live && is_exact_terminfo_startup_failure(output_tail, term);
    let retry_term = startup_terminfo_failure && term == AttachTerm::Xterm256Color;
    if startup_terminfo_failure && term == AttachTerm::Xterm {
        return (
            false,
            Some(
                "tmux could not use either xterm-256color or xterm terminfo on the local host"
                    .to_owned(),
            ),
        );
    }
    let diagnostic = (!retry_term).then(|| classify_terminal_exit(code, output_tail));
    (retry_term, diagnostic)
}

fn is_identity_mismatch_exit(code: u32, output_tail: &str) -> bool {
    code == 0 && output_tail.trim_matches(['\r', '\n']) == session::IDENTITY_MISMATCH_MARKER
}

fn is_exact_terminfo_startup_failure(output: &str, term: AttachTerm) -> bool {
    let term_name = match term {
        AttachTerm::Xterm256Color => "xterm-256color",
        AttachTerm::Xterm => "xterm",
    };
    let line = output.trim_matches(['\r', '\n']).to_ascii_lowercase();
    [
        format!("missing or unsuitable terminal: {term_name}"),
        format!("open terminal failed: missing or unsuitable terminal: {term_name}"),
        format!("terminal entry not found: {term_name}"),
        format!("open terminal failed: terminal entry not found: {term_name}"),
    ]
    .contains(&line)
}

fn default_terminal_geometry() -> TerminalGeometry {
    TerminalGeometry {
        grid: GridSize::new(100, 30)
            .unwrap_or_else(|_| unreachable!("fixed terminal grid is valid")),
        pixels: PixelSize::default(),
        sequence: 0,
    }
}

#[cfg(test)]
mod tests;
