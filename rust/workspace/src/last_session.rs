//! The session a window showed when the app quit, kept in the persistence
//! store so the next launch can reopen it.
//!
//! Every saved record is attach-only: reopening resolves it against fresh
//! published inventory and opens only a session that inventory (and, for
//! protected pull-request worktrees, an exact protected-socket probe) confirms
//! is running. Nothing is created, and a host or endpoint never changes.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use store::{CoalescedWrite, PersistedBackend, SceneSelectionRecord};

use crate::{
    HerdrSessionState, HostConnectionState, HostItem, SessionKind, SessionSelection, Workspace,
};

/// A host that comes back after this long must not take the window over.
const RESTORE_WINDOW: Duration = Duration::from_mins(10);
/// Finished inventory reads without the session before reopening gives up.
const MISSING_READ_LIMIT: u64 = 3;

#[derive(Clone, Debug, Eq, PartialEq)]
enum SavedSessionKind {
    Tmux,
    Herdr,
    Zellij,
    Rex,
    ProtectedWorktree {
        socket_name: String,
        worktree_path: String,
        worktree_generation: String,
    },
}

/// What the window showed, in attach-only terms that survive a relaunch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SavedSession {
    host_id: String,
    endpoint: String,
    session: String,
    kind: SavedSessionKind,
}

fn nonblank(value: &str) -> bool {
    !value.trim().is_empty()
}

fn valid_protected_socket(value: &str) -> bool {
    nonblank(value)
        && !value.contains('/')
        && !value.contains("..")
        && !value.chars().any(char::is_control)
}

impl SavedSession {
    /// The attach-only descriptor for a selection, or `None` when reopening it
    /// is unsupported (such as a non-protected named tmux server or an
    /// unattachable Zellij name).
    pub(crate) fn of(selection: &SessionSelection) -> Option<Self> {
        let host_id = selection.host_id();
        let endpoint = selection.endpoint();
        let session = selection.session();
        if !nonblank(host_id) || !nonblank(endpoint) || !nonblank(session) {
            return None;
        }
        let kind = match selection.kind() {
            SessionKind::Tmux => {
                if selection.tmux_attach_mode() == Some(host::KwtTmuxAttachMode::Protected) {
                    let socket_name = selection.tmux_socket_name()?;
                    let worktree_path = selection.worktree_path()?;
                    let worktree_generation = selection.worktree_generation()?;
                    if !valid_protected_socket(socket_name)
                        || !nonblank(worktree_path)
                        || !nonblank(worktree_generation)
                    {
                        return None;
                    }
                    SavedSessionKind::ProtectedWorktree {
                        socket_name: socket_name.to_owned(),
                        worktree_path: worktree_path.to_owned(),
                        worktree_generation: worktree_generation.to_owned(),
                    }
                } else if selection.tmux_socket_name().is_none() {
                    SavedSessionKind::Tmux
                } else {
                    return None;
                }
            }
            SessionKind::Herdr => SavedSessionKind::Herdr,
            SessionKind::HerdrCore => return None,
            SessionKind::Zellij => {
                if session::ZellijSessionRecord::discovered(session)
                    .attach_name()
                    .is_err()
                {
                    return None;
                }
                SavedSessionKind::Zellij
            }
            SessionKind::Rex => {
                if !host::rex::valid_id(session, "session") {
                    return None;
                }
                SavedSessionKind::Rex
            }
        };
        Some(Self {
            host_id: host_id.to_owned(),
            endpoint: endpoint.to_owned(),
            session: session.to_owned(),
            kind,
        })
    }

    fn from_record(record: SceneSelectionRecord) -> Option<Self> {
        if !nonblank(&record.host_id)
            || !nonblank(&record.endpoint)
            || !nonblank(&record.session_name)
            || record.directory_path.is_some()
        {
            return None;
        }
        let kind = match record.backend {
            PersistedBackend::Tmux => match (
                record.socket_name,
                record.worktree_path,
                record.worktree_generation,
            ) {
                (None, None, None) => SavedSessionKind::Tmux,
                (Some(socket_name), Some(worktree_path), Some(worktree_generation))
                    if valid_protected_socket(&socket_name)
                        && nonblank(&worktree_path)
                        && nonblank(&worktree_generation) =>
                {
                    SavedSessionKind::ProtectedWorktree {
                        socket_name,
                        worktree_path,
                        worktree_generation,
                    }
                }
                _ => return None,
            },
            PersistedBackend::Herdr => {
                if record.socket_name.is_some()
                    || record.worktree_path.is_some()
                    || record.worktree_generation.is_some()
                {
                    return None;
                }
                SavedSessionKind::Herdr
            }
            PersistedBackend::Zellij => {
                if record.socket_name.is_some()
                    || record.worktree_path.is_some()
                    || record.worktree_generation.is_some()
                    || session::ZellijSessionRecord::discovered(&record.session_name)
                        .attach_name()
                        .is_err()
                {
                    return None;
                }
                SavedSessionKind::Zellij
            }
            PersistedBackend::Rex => {
                if record.socket_name.is_some()
                    || record.worktree_path.is_some()
                    || record.worktree_generation.is_some()
                    || !host::rex::valid_id(&record.session_name, "session")
                {
                    return None;
                }
                SavedSessionKind::Rex
            }
        };
        Some(Self {
            host_id: record.host_id,
            endpoint: record.endpoint,
            session: record.session_name,
            kind,
        })
    }

    fn record(&self, scene_key: String) -> SceneSelectionRecord {
        let (backend, socket_name, worktree_path, worktree_generation) = match &self.kind {
            SavedSessionKind::Tmux => (PersistedBackend::Tmux, None, None, None),
            SavedSessionKind::Herdr => (PersistedBackend::Herdr, None, None, None),
            SavedSessionKind::Zellij => (PersistedBackend::Zellij, None, None, None),
            SavedSessionKind::Rex => (PersistedBackend::Rex, None, None, None),
            SavedSessionKind::ProtectedWorktree {
                socket_name,
                worktree_path,
                worktree_generation,
            } => (
                PersistedBackend::Tmux,
                Some(socket_name.clone()),
                Some(worktree_path.clone()),
                Some(worktree_generation.clone()),
            ),
        };
        SceneSelectionRecord {
            scene_key,
            host_id: self.host_id.clone(),
            endpoint: self.endpoint.clone(),
            backend,
            session_name: self.session.clone(),
            socket_name,
            worktree_path,
            worktree_generation,
            directory_path: None,
            updated_at_ms: now_ms(),
        }
    }

    /// The per-backend inventory read counter this descriptor waits on.
    const fn host_reads(&self, host: &HostItem) -> u64 {
        match &self.kind {
            SavedSessionKind::Tmux | SavedSessionKind::Herdr | SavedSessionKind::Zellij => {
                host.inventory_reads
            }
            SavedSessionKind::Rex => host.rex_inventory_reads,
            SavedSessionKind::ProtectedWorktree { .. } => host.kwt_inventory_reads,
        }
    }

    const fn session_kind(&self) -> SessionKind {
        match &self.kind {
            SavedSessionKind::Tmux | SavedSessionKind::ProtectedWorktree { .. } => {
                SessionKind::Tmux
            }
            SavedSessionKind::Herdr => SessionKind::Herdr,
            SavedSessionKind::Zellij => SessionKind::Zellij,
            SavedSessionKind::Rex => SessionKind::Rex,
        }
    }

    const fn is_protected_worktree(&self) -> bool {
        matches!(self.kind, SavedSessionKind::ProtectedWorktree { .. })
    }

    const fn backend_label(&self) -> &'static str {
        match &self.kind {
            SavedSessionKind::Tmux => "tmux",
            SavedSessionKind::Herdr => "Herdr",
            SavedSessionKind::Zellij => "Zellij",
            SavedSessionKind::Rex => "Rex",
            SavedSessionKind::ProtectedWorktree { .. } => "Protected PR",
        }
    }

    fn display_name<'a>(&'a self, hosts: &'a [HostItem]) -> &'a str {
        if matches!(self.kind, SavedSessionKind::Rex)
            && let Some(title) = hosts
                .iter()
                .find(|host| host.id == self.host_id)
                .and_then(|host| {
                    host.rex_sessions
                        .iter()
                        .find(|session| session.id == self.session)
                })
                .map(|session| session.title.as_str())
                .filter(|title| !title.is_empty())
        {
            return title;
        }
        &self.session
    }

    fn backend_diagnostic<'a>(&self, host: &'a HostItem) -> Option<&'a str> {
        match &self.kind {
            SavedSessionKind::Tmux => host.tmux_diagnostic().map(crate::HostDiagnostic::message),
            SavedSessionKind::Herdr => host.herdr_diagnostic().map(crate::HostDiagnostic::message),
            SavedSessionKind::Zellij => {
                host.zellij_diagnostic().map(crate::HostDiagnostic::message)
            }
            SavedSessionKind::Rex => host.rex_diagnostic().map(crate::HostDiagnostic::message),
            SavedSessionKind::ProtectedWorktree { .. } => {
                host.kwt_diagnostic().map(crate::HostDiagnostic::message)
            }
        }
    }

    /// The selection to open when the host's published inventory lists the
    /// session as running/available. Reopening always enters an attach-only
    /// path and never creates a missing session.
    fn resolve(&self, host: &HostItem) -> Option<SessionSelection> {
        match &self.kind {
            SavedSessionKind::Tmux => host
                .sessions
                .iter()
                .any(|session| session.name() == self.session)
                .then(|| SessionSelection::new(&host.id, &host.endpoint, &self.session)),
            SavedSessionKind::Herdr => (host.herdr_available
                && host.herdr_diagnostic.is_none()
                && host.herdr_sessions.iter().any(|session| {
                    session.name() == self.session
                        && session.state() == HerdrSessionState::Running
                        && !session.launch_pending()
                        && session.lifecycle_action().is_none()
                }))
            .then(|| SessionSelection::herdr(&host.id, &host.endpoint, &self.session)),
            SavedSessionKind::Zellij => (host.zellij_available
                && host.zellij_diagnostic.is_none()
                && host
                    .zellij_sessions
                    .iter()
                    .any(|session| session.name() == self.session))
            .then(|| SessionSelection::zellij(&host.id, &host.endpoint, &self.session)),
            SavedSessionKind::Rex => (host.rex_diagnostic.is_none()
                && host.rex_helper.is_some()
                && host
                    .rex_sessions
                    .iter()
                    .any(|session| session.id == self.session))
            .then(|| SessionSelection::rex(&host.id, &host.endpoint, &self.session)),
            SavedSessionKind::ProtectedWorktree {
                socket_name,
                worktree_path,
                worktree_generation,
            } => {
                if !host.kwt_available() || host.kwt_diagnostic.is_some() {
                    return None;
                }
                let matched = host.projects.iter().any(|project| {
                    project.worktrees().iter().any(|worktree| {
                        worktree.path() == worktree_path
                            && worktree.generation() == Some(worktree_generation.as_str())
                            && worktree.session_name() == self.session
                            && worktree.tmux_socket_name() == Some(socket_name.as_str())
                            && worktree.tmux_attach_mode() == host::KwtTmuxAttachMode::Protected
                    })
                });
                matched.then(|| {
                    SessionSelection::kwt_workspace(
                        &host.id,
                        &host.endpoint,
                        &self.session,
                        host::KwtTmuxAttachMode::Protected,
                        Some(socket_name.clone()),
                        worktree_path,
                        Some(worktree_generation.clone()),
                    )
                })
            }
        }
    }
}

/// Why automatic restoration stopped waiting and fell back to explicit retry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreExpiryReason {
    /// Ten minutes elapsed without the session appearing in fresh inventory.
    TimedOut,
    /// Three inventory reads finished without listing the session.
    MissingReads,
    /// An attach-only open found the session is not currently running.
    NotRunning,
    /// An attach-only open failed before the session could be presented.
    Failed,
}

/// The saved session waiting for its host's inventory after launch.
#[derive(Debug)]
pub struct PendingSessionRestore {
    saved: SavedSession,
    navigation_generation: u64,
    /// The host selected when last checked. Selecting a host other than the
    /// saved one cancels the reopen, because selecting a host does not
    /// count as navigation.
    selected_host: Option<String>,
    deadline: Instant,
    /// The host's read count when last checked; reads before the first
    /// check are not counted.
    seen_reads: Option<u64>,
    missing_reads: u64,
}

/// A saved session whose attach-only launch is currently in flight.
#[derive(Debug)]
pub struct AttachingSessionRestore {
    saved: SavedSession,
    selection: SessionSelection,
    navigation_generation: u64,
    selected_host: Option<String>,
}

/// A saved session whose automatic wait expired. It never steals focus when
/// the host returns later, but stays available for an explicit user retry
/// until the user navigates away or dismisses it.
#[derive(Debug)]
pub struct ExpiredSessionRestore {
    saved: SavedSession,
    reason: RestoreExpiryReason,
    navigation_generation: u64,
    selected_host: Option<String>,
}

/// What to do with a pending reopen after looking at the latest inventory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RestoreStep {
    /// The host has not shown the session yet.
    Wait,
    /// The session is listed in fresh inventory; open this selection via
    /// attach-only restoration.
    Open(SessionSelection),
    /// Automatic waiting expired after 3 failed/missing reads or 10 minutes.
    /// Return to navigation with an explicit retry.
    Expired(RestoreExpiryReason),
    /// The host was removed or its endpoint changed; drop the restore.
    GiveUp,
}

impl PendingSessionRestore {
    fn new(
        saved: SavedSession,
        navigation_generation: u64,
        selected_host: Option<String>,
        now: Instant,
    ) -> Self {
        Self {
            saved,
            navigation_generation,
            selected_host,
            deadline: now + RESTORE_WINDOW,
            seen_reads: None,
            missing_reads: 0,
        }
    }

    /// Start an in-memory pending restore from a restorable selection.
    #[must_use]
    pub fn for_selection(selection: &SessionSelection) -> Option<Self> {
        Some(Self::new(
            SavedSession::of(selection)?,
            0,
            None,
            Instant::now(),
        ))
    }

    #[must_use]
    pub fn host_id(&self) -> &str {
        &self.saved.host_id
    }

    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.saved.endpoint
    }

    #[must_use]
    pub fn session(&self) -> &str {
        &self.saved.session
    }

    #[must_use]
    pub const fn kind(&self) -> SessionKind {
        self.saved.session_kind()
    }

    #[must_use]
    pub const fn is_protected_worktree(&self) -> bool {
        self.saved.is_protected_worktree()
    }

    #[must_use]
    pub const fn backend_label(&self) -> &'static str {
        self.saved.backend_label()
    }

    #[must_use]
    pub fn display_name<'a>(&'a self, hosts: &'a [HostItem]) -> &'a str {
        self.saved.display_name(hosts)
    }

    #[must_use]
    pub fn backend_diagnostic<'a>(&self, host: &'a HostItem) -> Option<&'a str> {
        self.saved.backend_diagnostic(host)
    }

    /// Transition this pending wait into an expired state that no longer
    /// auto-opens, preserving the descriptor for an explicit user retry.
    #[must_use]
    pub fn into_expired(self, reason: RestoreExpiryReason) -> ExpiredSessionRestore {
        ExpiredSessionRestore {
            saved: self.saved,
            reason,
            navigation_generation: self.navigation_generation,
            selected_host: self.selected_host,
        }
    }

    /// Check the latest published hosts.
    pub fn step(&mut self, hosts: &[HostItem], now: Instant) -> RestoreStep {
        if now >= self.deadline {
            return RestoreStep::Expired(RestoreExpiryReason::TimedOut);
        }
        let Some(host) = hosts.iter().find(|host| host.id == self.saved.host_id) else {
            return RestoreStep::GiveUp;
        };
        let reads = self.saved.host_reads(host);
        let new_reads = self.seen_reads.map_or(0, |seen| reads.saturating_sub(seen));
        self.seen_reads = Some(reads);
        match host.connection {
            HostConnectionState::Ready if host.endpoint != self.saved.endpoint => {
                return RestoreStep::GiveUp;
            }
            HostConnectionState::Ready => match self.saved.resolve(host) {
                Some(selection) => return RestoreStep::Open(selection),
                None => self.missing_reads += new_reads,
            },
            HostConnectionState::Unavailable => self.missing_reads += new_reads,
            HostConnectionState::Connecting | HostConnectionState::Disconnected => {}
        }
        if self.missing_reads >= MISSING_READ_LIMIT {
            RestoreStep::Expired(RestoreExpiryReason::MissingReads)
        } else {
            RestoreStep::Wait
        }
    }
}

impl AttachingSessionRestore {
    #[must_use]
    pub fn host_id(&self) -> &str {
        &self.saved.host_id
    }

    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.saved.endpoint
    }

    #[must_use]
    pub fn session(&self) -> &str {
        &self.saved.session
    }

    #[must_use]
    pub const fn navigation_generation(&self) -> u64 {
        self.navigation_generation
    }

    #[must_use]
    pub const fn backend_label(&self) -> &'static str {
        self.saved.backend_label()
    }

    #[must_use]
    pub fn display_name<'a>(&'a self, hosts: &'a [HostItem]) -> &'a str {
        self.saved.display_name(hosts)
    }

    #[must_use]
    pub fn matches_selection(&self, selection: &SessionSelection) -> bool {
        self.selection == *selection
    }

    #[must_use]
    pub fn into_expired(self, reason: RestoreExpiryReason) -> ExpiredSessionRestore {
        ExpiredSessionRestore {
            saved: self.saved,
            reason,
            navigation_generation: self.navigation_generation,
            selected_host: self.selected_host,
        }
    }
}

impl ExpiredSessionRestore {
    #[must_use]
    pub fn host_id(&self) -> &str {
        &self.saved.host_id
    }

    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.saved.endpoint
    }

    #[must_use]
    pub fn session(&self) -> &str {
        &self.saved.session
    }

    #[must_use]
    pub const fn kind(&self) -> SessionKind {
        self.saved.session_kind()
    }

    #[must_use]
    pub const fn is_protected_worktree(&self) -> bool {
        self.saved.is_protected_worktree()
    }

    #[must_use]
    pub const fn backend_label(&self) -> &'static str {
        self.saved.backend_label()
    }

    #[must_use]
    pub const fn reason(&self) -> RestoreExpiryReason {
        self.reason
    }

    #[must_use]
    pub fn display_name<'a>(&'a self, hosts: &'a [HostItem]) -> &'a str {
        self.saved.display_name(hosts)
    }

    #[must_use]
    pub fn backend_diagnostic<'a>(&self, host: &'a HostItem) -> Option<&'a str> {
        self.saved.backend_diagnostic(host)
    }
}

impl Workspace {
    /// The session this window showed when the app last quit, waiting to be
    /// reopened. Reads the database, so call it before the window opens.
    #[must_use]
    pub fn saved_session_restore(&self) -> Option<PendingSessionRestore> {
        if !self.scene.window.restore_on_launch() {
            self.scene.window.set_last_session(None);
            return None;
        }
        let store = self.scene.runtime.window_state.store()?;
        let key = self.scene.window.key();
        let saved = store
            .load_scene_selections()
            .ok()
            .and_then(|records| records.into_iter().find(|record| record.scene_key == key))
            .and_then(SavedSession::from_record);
        self.scene.window.set_last_session(saved.clone());
        Some(self.pending_restore_of(saved?))
    }

    fn pending_restore_of(&self, saved: SavedSession) -> PendingSessionRestore {
        PendingSessionRestore::new(
            saved,
            self.scene
                .navigation_generation
                .load(std::sync::atomic::Ordering::Acquire),
            self.selected_host(),
            Instant::now(),
        )
    }

    /// Capture the in-flight attach-only restoration right after calling
    /// [`Workspace::attach_restored`], binding it to the navigation generation
    /// that call established.
    #[must_use]
    pub fn begin_attaching_restore(
        &self,
        pending: PendingSessionRestore,
        selection: SessionSelection,
    ) -> AttachingSessionRestore {
        AttachingSessionRestore {
            saved: pending.saved,
            selection,
            navigation_generation: self
                .scene
                .navigation_generation
                .load(std::sync::atomic::Ordering::Acquire),
            selected_host: self.selected_host(),
        }
    }

    /// Expire an in-flight attach-only restoration bound to the current
    /// navigation generation (for example after detaching an errored Rex view).
    #[must_use]
    pub fn expire_attaching_restore(
        &self,
        attaching: AttachingSessionRestore,
        reason: RestoreExpiryReason,
    ) -> ExpiredSessionRestore {
        ExpiredSessionRestore {
            saved: attaching.saved,
            navigation_generation: self
                .scene
                .navigation_generation
                .load(std::sync::atomic::Ordering::Acquire),
            selected_host: self.selected_host(),
            reason,
        }
    }

    /// Start a fresh attach-only restoration attempt after an explicit user
    /// retry on an expired restore. Resets the 10-minute deadline and 3-read
    /// budget and binds to the current navigation state.
    #[must_use]
    pub fn retry_session_restore(&self, expired: &ExpiredSessionRestore) -> PendingSessionRestore {
        self.pending_restore_of(expired.saved.clone())
    }

    /// Reset the wait budget for an explicit user retry while still waiting.
    #[must_use]
    pub fn retry_pending_restore(&self, pending: &PendingSessionRestore) -> PendingSessionRestore {
        self.pending_restore_of(pending.saved.clone())
    }

    /// Whether the person has left the reopen alone since launch. Any
    /// navigation cancels it, and so does selecting a host other than the
    /// saved one, so a host that connects later cannot replace the host the
    /// person is looking at. Selecting or connecting the saved host keeps it.
    pub fn session_restore_is_current(&self, pending: &mut PendingSessionRestore) -> bool {
        self.restore_guard_is_current(
            &pending.saved.host_id,
            pending.navigation_generation,
            &mut pending.selected_host,
        )
    }

    /// Whether an in-flight attach-only restoration is still current (no newer
    /// navigation or host switch has superseded it).
    pub fn attaching_restore_is_current(&self, attaching: &mut AttachingSessionRestore) -> bool {
        self.restore_guard_is_current(
            &attaching.saved.host_id,
            attaching.navigation_generation,
            &mut attaching.selected_host,
        )
    }

    /// Whether an expired restore notice should stay visible for explicit
    /// retry. User navigation or switching to another host clears it.
    pub fn expired_restore_is_current(&self, expired: &mut ExpiredSessionRestore) -> bool {
        self.restore_guard_is_current(
            &expired.saved.host_id,
            expired.navigation_generation,
            &mut expired.selected_host,
        )
    }

    fn restore_guard_is_current(
        &self,
        saved_host_id: &str,
        navigation_generation: u64,
        selected_host: &mut Option<String>,
    ) -> bool {
        if !self.navigation_intent_is_current(navigation_generation) {
            return false;
        }
        let selected = self.selected_host();
        if selected.as_deref() == Some(saved_host_id) {
            *selected_host = selected;
            return true;
        }
        selected == *selected_host
    }

    fn selected_host(&self) -> Option<String> {
        self.scene
            .selected_host
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Remember the session the window shows, or that it shows none.
    /// Returns at once; repeated calls with the same session write nothing.
    pub fn remember_open_session(&self, selection: Option<&SessionSelection>) {
        if self.scene.closed.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let Some(store) = self.scene.runtime.window_state.store() else {
            return;
        };
        let saved = selection.and_then(SavedSession::of);
        if !self.scene.window.set_last_session(saved.clone()) {
            return;
        }
        let scene_key = self.scene.window.key();
        let write = saved.map_or_else(
            || CoalescedWrite::ClearSceneSelection {
                scene_key: scene_key.clone(),
            },
            |saved| CoalescedWrite::SceneSelection(saved.record(scene_key.clone())),
        );
        // A closed store means the last window is closing.
        let _ = store.submit_coalesced(write);
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::{PendingSessionRestore, SavedSession, SessionSelection, Workspace};

    /// A pending reopen of `selection`, as if it were saved and read back.
    pub(crate) fn pending_restore(selection: &SessionSelection) -> PendingSessionRestore {
        let saved = SavedSession::of(selection).expect("restorable");
        let saved = SavedSession::from_record(saved.record("main".to_owned())).expect("round trip");
        PendingSessionRestore::new(saved, 0, None, std::time::Instant::now())
    }

    /// A pending reopen of `selection` made when `workspace` launched.
    pub(crate) fn launch_restore(
        workspace: &Workspace,
        selection: &SessionSelection,
    ) -> PendingSessionRestore {
        workspace.pending_restore_of(SavedSession::of(selection).expect("restorable"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DiagnosticKind, HerdrSessionItem, HostDiagnostic, KwtState, ProjectItem, SessionItem,
        WorktreeItem,
    };

    fn ssh_host(sessions: &[&str]) -> HostItem {
        HostItem::ssh(
            "ssh:studio",
            "Studio",
            "studio",
            HostConnectionState::Ready,
            sessions
                .iter()
                .map(|name| SessionItem::new(*name, 0))
                .collect(),
            None,
        )
    }

    use super::tests_support::pending_restore as pending_for;

    fn read(host: &mut HostItem) {
        host.inventory_reads += 1;
    }

    fn read_kwt(host: &mut HostItem) {
        host.kwt_inventory_reads += 1;
    }

    fn read_rex(host: &mut HostItem) {
        host.rex_inventory_reads += 1;
    }

    fn rex_session(id: &str, title: &str) -> host::rex::Session {
        host::rex::Session {
            id: id.to_owned(),
            title: title.to_owned(),
            raw_label: title.to_owned(),
            detail: "1 window".to_owned(),
            window_ids: vec!["window:main".to_owned()],
        }
    }

    fn protected_selection() -> SessionSelection {
        SessionSelection::kwt_workspace(
            "ssh:studio",
            "studio",
            "widget-pr-17",
            host::KwtTmuxAttachMode::Protected,
            Some("kwt-pr-a1b2".to_owned()),
            "/worktrees/pr-17",
            Some("11111111111111111111111111111111".to_owned()),
        )
    }

    #[test]
    fn a_running_session_reopens_once_its_host_lists_it() {
        let selection = SessionSelection::new("ssh:studio", "studio", "work");
        let mut host = ssh_host(&["work"]);
        let mut pending = pending_for(&selection);

        host.connection = HostConnectionState::Connecting;
        host.sessions.clear();
        assert_eq!(
            pending.step(&[host.clone()], Instant::now()),
            RestoreStep::Wait
        );

        host.connection = HostConnectionState::Ready;
        host.sessions = vec![SessionItem::new("work", 0)];
        read(&mut host);
        assert_eq!(
            pending.step(&[host], Instant::now()),
            RestoreStep::Open(selection)
        );
    }

    #[test]
    fn reopening_expires_after_three_reads_without_the_session() {
        let selection = SessionSelection::new("ssh:studio", "studio", "work");
        let mut host = ssh_host(&["work"]);
        let mut pending = pending_for(&selection);
        host.sessions = vec![SessionItem::new("other", 0)];

        // Redrawing without a new read does not count against it.
        read(&mut host);
        for _ in 0..5 {
            assert_eq!(
                pending.step(&[host.clone()], Instant::now()),
                RestoreStep::Wait
            );
        }
        read(&mut host);
        for _ in 0..5 {
            assert_eq!(
                pending.step(std::slice::from_ref(&host), Instant::now()),
                RestoreStep::Wait
            );
        }
        host.connection = HostConnectionState::Unavailable;
        read(&mut host);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );
        host.connection = HostConnectionState::Ready;
        read(&mut host);
        assert_eq!(
            pending.step(&[host], Instant::now()),
            RestoreStep::Expired(RestoreExpiryReason::MissingReads)
        );
    }

    #[test]
    fn a_session_that_appears_late_expires_and_moved_or_removed_host_gives_up() {
        let selection = SessionSelection::new("ssh:studio", "studio", "work");
        let host = ssh_host(&["work"]);

        let mut late = pending_for(&selection);
        assert_eq!(
            late.step(std::slice::from_ref(&host), Instant::now() + RESTORE_WINDOW),
            RestoreStep::Expired(RestoreExpiryReason::TimedOut)
        );

        let mut moved = pending_for(&selection);
        let mut other_endpoint = host.clone();
        other_endpoint.endpoint = "studio-2".to_owned();
        assert_eq!(
            moved.step(&[other_endpoint], Instant::now()),
            RestoreStep::GiveUp
        );

        let mut removed = pending_for(&selection);
        assert_eq!(removed.step(&[], Instant::now()), RestoreStep::GiveUp);
    }

    #[test]
    fn a_worktree_session_reopens_as_its_running_tmux_session() {
        let worktree = SessionSelection::kwt_workspace(
            "ssh:studio",
            "studio",
            "app-feature",
            host::KwtTmuxAttachMode::Direct,
            None,
            "/src/app-feature",
            Some("gen-2".to_owned()),
        );
        let mut host = ssh_host(&[]);
        let mut pending = pending_for(&worktree);

        // It waits for the session itself, whatever kwt lists.
        read(&mut host);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );
        host.sessions = vec![SessionItem::new("app-feature", 0)];
        read(&mut host);
        assert_eq!(
            pending.step(&[host], Instant::now()),
            RestoreStep::Open(SessionSelection::new("ssh:studio", "studio", "app-feature"))
        );
    }

    #[test]
    fn herdr_restore_opens_only_when_running_and_not_mutating() {
        let selection = SessionSelection::herdr("ssh:studio", "studio", "agent");
        let mut host = ssh_host(&[]).with_herdr_sessions(vec![HerdrSessionItem::new(
            "agent",
            false,
            HerdrSessionState::Stopped,
        )]);
        let mut pending = pending_for(&selection);

        // Stopped Herdr sessions must never be auto-restarted on relaunch.
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );
        read(&mut host);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );

        // Running with a Herdr diagnostic stays pending rather than trusting stale cache.
        host.herdr_sessions = vec![HerdrSessionItem::new(
            "agent",
            false,
            HerdrSessionState::Running,
        )];
        host.herdr_diagnostic = Some(HostDiagnostic::new(
            DiagnosticKind::Transport,
            "herdr failed",
        ));
        read(&mut host);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );

        // Clean fresh running inventory opens the attach-only Herdr selection.
        host.herdr_diagnostic = None;
        read(&mut host);
        assert_eq!(
            pending.step(&[host], Instant::now()),
            RestoreStep::Open(selection)
        );
    }

    #[test]
    fn zellij_restore_opens_active_session_and_expires_after_three_missing_reads() {
        let selection = SessionSelection::zellij("ssh:studio", "studio", "build");
        let mut host = ssh_host(&[]).with_zellij_sessions(Vec::new());
        let mut pending = pending_for(&selection);

        // Seed initial seen_reads, then 2 missing reads, then active session appears.
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );
        read(&mut host);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );
        host.zellij_sessions = vec![SessionItem::new("build", 0)];
        read(&mut host);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Open(selection.clone())
        );

        // Absent across 3 reads expires.
        let mut absent = pending_for(&selection);
        host.zellij_sessions.clear();
        assert_eq!(
            absent.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );
        for _ in 0..2 {
            read(&mut host);
            assert_eq!(
                absent.step(std::slice::from_ref(&host), Instant::now()),
                RestoreStep::Wait
            );
        }
        read(&mut host);
        assert_eq!(
            absent.step(&[host], Instant::now()),
            RestoreStep::Expired(RestoreExpiryReason::MissingReads)
        );
    }

    #[test]
    fn rex_restore_tracks_rex_inventory_reads_independently_of_tmux_reads() {
        let selection = SessionSelection::rex("ssh:studio", "studio", "session:alpha");
        let mut host = ssh_host(&[]);
        let mut pending = pending_for(&selection);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );

        // Several tmux reads while Rex discovery is still running must not expire Rex.
        for _ in 0..5 {
            read(&mut host);
            assert_eq!(
                pending.step(std::slice::from_ref(&host), Instant::now()),
                RestoreStep::Wait
            );
        }

        // Listing without a resolved helper does not open yet.
        host.rex_sessions = vec![rex_session("session:alpha", "Alpha")];
        read_rex(&mut host);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );
        assert_eq!(pending.display_name(std::slice::from_ref(&host)), "Alpha");

        // Helper ready and no Rex diagnostic opens the session.
        host.rex_helper = Some("/home/dev/.ghosthub/helpers/kwt/test/kwt".to_owned());
        read_rex(&mut host);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Open(selection.clone())
        );

        // Three Rex reads without the session expire it.
        let mut absent = pending_for(&selection);
        host.rex_sessions.clear();
        assert_eq!(
            absent.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );
        for _ in 0..2 {
            read_rex(&mut host);
            assert_eq!(
                absent.step(std::slice::from_ref(&host), Instant::now()),
                RestoreStep::Wait
            );
        }
        read_rex(&mut host);
        assert_eq!(
            absent.step(&[host], Instant::now()),
            RestoreStep::Expired(RestoreExpiryReason::MissingReads)
        );
    }

    #[test]
    fn protected_worktree_restore_requires_exact_identity_and_tracks_kwt_reads() {
        let selection = protected_selection();
        let mut host = ssh_host(&[]);
        let mut pending = pending_for(&selection);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );

        // Tmux-only reads must not expire a protected worktree while KWT is still loading.
        for _ in 0..5 {
            read(&mut host);
            assert_eq!(
                pending.step(std::slice::from_ref(&host), Instant::now()),
                RestoreStep::Wait
            );
        }

        // Wrong generation or non-protected mode must never match.
        let wrong_generation = ProjectItem::new(
            "github.com/acme/widget",
            "widget",
            "/code/widget",
            "fp-1",
            vec![WorktreeItem::new(
                "/worktrees/pr-17",
                "pr-17",
                false,
                Some("22222222222222222222222222222222".to_owned()),
                "widget-pr-17",
                (
                    Some("kwt-pr-a1b2".to_owned()),
                    host::KwtTmuxAttachMode::Protected,
                ),
                false,
            )],
        );
        host.kwt_state = KwtState::Ready;
        host.projects = vec![wrong_generation];
        read_kwt(&mut host);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );

        let direct_same_socket = ProjectItem::new(
            "github.com/acme/widget",
            "widget",
            "/code/widget",
            "fp-1",
            vec![WorktreeItem::new(
                "/worktrees/pr-17",
                "pr-17",
                false,
                Some("11111111111111111111111111111111".to_owned()),
                "widget-pr-17",
                (
                    Some("kwt-pr-a1b2".to_owned()),
                    host::KwtTmuxAttachMode::Direct,
                ),
                false,
            )],
        );
        host.projects = vec![direct_same_socket];
        read_kwt(&mut host);
        assert_eq!(
            pending.step(std::slice::from_ref(&host), Instant::now()),
            RestoreStep::Wait
        );

        // Exact protected match opens for attach-only socket probe.
        let matching = ProjectItem::new(
            "github.com/acme/widget",
            "widget",
            "/code/widget",
            "fp-1",
            vec![WorktreeItem::new(
                "/worktrees/pr-17",
                "pr-17",
                false,
                Some("11111111111111111111111111111111".to_owned()),
                "widget-pr-17",
                (
                    Some("kwt-pr-a1b2".to_owned()),
                    host::KwtTmuxAttachMode::Protected,
                ),
                false,
            )],
        );
        host.projects = vec![matching];
        read_kwt(&mut host);
        assert_eq!(
            pending.step(&[host], Instant::now()),
            RestoreStep::Open(selection)
        );
    }

    #[test]
    fn unsupported_or_malformed_descriptors_are_not_saved_or_loaded() {
        let on_named_server = |path: &str, generation: Option<&str>| {
            SessionSelection::kwt_workspace(
                "ssh:studio",
                "studio",
                "work",
                host::KwtTmuxAttachMode::Direct,
                Some("kwt".to_owned()),
                path,
                generation.map(str::to_owned),
            )
        };
        for selection in [
            on_named_server("/src/app-work", Some("gen-1")),
            on_named_server("/src/notes", None),
            SessionSelection::herdr_core("ssh:studio", "studio", "t7"),
            SessionSelection::zellij("ssh:studio", "studio", "--bad"),
            SessionSelection::zellij("ssh:studio", "studio", "help"),
            SessionSelection::rex("ssh:studio", "studio", "window:not-a-session"),
            SessionSelection::kwt_workspace(
                "ssh:studio",
                "studio",
                "pr-12",
                host::KwtTmuxAttachMode::Protected,
                None,
                "/src/app-pr-12",
                Some("gen-1".to_owned()),
            ),
            SessionSelection::kwt_workspace(
                "ssh:studio",
                "studio",
                "pr-12",
                host::KwtTmuxAttachMode::Protected,
                Some("../escape".to_owned()),
                "/src/app-pr-12",
                Some("gen-1".to_owned()),
            ),
        ] {
            assert_eq!(SavedSession::of(&selection), None, "{selection:?}");
        }

        // All five supported kinds round-trip through SceneSelectionRecord.
        for selection in [
            SessionSelection::new("ssh:studio", "studio", "work"),
            SessionSelection::herdr("ssh:studio", "studio", "agent"),
            SessionSelection::zellij("ssh:studio", "studio", "build"),
            SessionSelection::rex("ssh:studio", "studio", "session:alpha"),
            protected_selection(),
        ] {
            let saved = SavedSession::of(&selection).expect("restorable");
            let record = saved.record("main".to_owned());
            let loaded = SavedSession::from_record(record).expect("round-trip");
            assert_eq!(loaded, saved);
        }
    }
}
