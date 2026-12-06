//! The tmux session the window showed when the app quit, kept in the
//! persistence store so the next launch can reopen it.
//!
//! The saved record is attach-only: reopening resolves it against fresh
//! published inventory and opens only a session that inventory lists as
//! running. Nothing is created, and a host or endpoint never changes.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use store::{CoalescedWrite, PersistedBackend, SceneSelectionRecord};

use crate::{HostConnectionState, HostItem, SessionKind, SessionSelection, Workspace};

/// A host that comes back after this long must not take the window over.
const RESTORE_WINDOW: Duration = Duration::from_mins(10);
/// Finished inventory reads without the session before reopening gives up.
const MISSING_READ_LIMIT: u64 = 3;

/// What the window showed, in terms that survive a relaunch: a tmux
/// session on a host's default server, by name. A kwt worktree or directory
/// session is saved the same way, so a later launch reopens the running
/// session with that name, not a particular worktree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SavedSession {
    host_id: String,
    endpoint: String,
    session: String,
}

impl SavedSession {
    /// The descriptor for a selection, or `None` when reopening it later
    /// would need more than an inventory check: other backends, protected
    /// worktrees, and sessions on tmux servers other than the default.
    fn of(selection: &SessionSelection) -> Option<Self> {
        let default_server = selection.kind() == SessionKind::Tmux
            && selection.tmux_socket_name().is_none()
            && selection.tmux_attach_mode() != Some(host::KwtTmuxAttachMode::Protected);
        default_server.then(|| Self {
            host_id: selection.host_id().to_owned(),
            endpoint: selection.endpoint().to_owned(),
            session: selection.session().to_owned(),
        })
    }

    fn from_record(record: SceneSelectionRecord) -> Option<Self> {
        (record.backend == PersistedBackend::Tmux && record.socket_name.is_none()).then_some(Self {
            host_id: record.host_id,
            endpoint: record.endpoint,
            session: record.session_name,
        })
    }

    fn record(&self, scene_key: String) -> SceneSelectionRecord {
        SceneSelectionRecord {
            scene_key,
            host_id: self.host_id.clone(),
            endpoint: self.endpoint.clone(),
            backend: PersistedBackend::Tmux,
            session_name: self.session.clone(),
            socket_name: None,
            worktree_path: None,
            worktree_generation: None,
            directory_path: None,
            updated_at_ms: now_ms(),
        }
    }

    /// The selection to open when the host's published inventory lists the
    /// session as running. It is an ordinary tmux selection: that attach
    /// takes the session's identity from inventory and fails if the session
    /// is gone, so reopening never reaches a path that can create one.
    fn resolve(&self, host: &HostItem) -> Option<SessionSelection> {
        host.sessions
            .iter()
            .any(|session| session.name() == self.session)
            .then(|| SessionSelection::new(&host.id, &host.endpoint, &self.session))
    }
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

/// What to do with a pending reopen after looking at the latest inventory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RestoreStep {
    /// The host has not shown the session yet.
    Wait,
    /// The session is running; open this selection.
    Open(SessionSelection),
    /// Stop waiting: the session is gone, the host changed, or it took too
    /// long.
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

    #[must_use]
    pub fn host_id(&self) -> &str {
        &self.saved.host_id
    }

    #[must_use]
    pub fn session(&self) -> &str {
        &self.saved.session
    }

    /// Check the latest published hosts.
    pub fn step(&mut self, hosts: &[HostItem], now: Instant) -> RestoreStep {
        if now >= self.deadline {
            return RestoreStep::GiveUp;
        }
        let Some(host) = hosts.iter().find(|host| host.id == self.saved.host_id) else {
            return RestoreStep::GiveUp;
        };
        let new_reads = self
            .seen_reads
            .map_or(0, |seen| host.inventory_reads.saturating_sub(seen));
        self.seen_reads = Some(host.inventory_reads);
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
            RestoreStep::GiveUp
        } else {
            RestoreStep::Wait
        }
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

    /// Whether the person has left the reopen alone since launch. Any
    /// navigation cancels it, and so does selecting a host other than the
    /// saved one, so a host that connects later cannot replace the host the
    /// person is looking at. Selecting or connecting the saved host keeps it.
    pub fn session_restore_is_current(&self, pending: &mut PendingSessionRestore) -> bool {
        if !self.navigation_intent_is_current(pending.navigation_generation) {
            return false;
        }
        let selected = self.selected_host();
        if selected.as_deref() == Some(pending.saved.host_id.as_str()) {
            pending.selected_host = selected;
            return true;
        }
        selected == pending.selected_host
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
    use crate::SessionItem;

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
    fn reopening_gives_up_after_three_reads_without_the_session() {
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
        assert_eq!(pending.step(&[host], Instant::now()), RestoreStep::GiveUp);
    }

    #[test]
    fn a_session_that_appears_late_or_elsewhere_is_not_opened() {
        let selection = SessionSelection::new("ssh:studio", "studio", "work");
        let host = ssh_host(&["work"]);

        let mut late = pending_for(&selection);
        assert_eq!(
            late.step(std::slice::from_ref(&host), Instant::now() + RESTORE_WINDOW),
            RestoreStep::GiveUp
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
    fn sessions_that_need_more_than_an_inventory_check_are_not_saved() {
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
            SessionSelection::herdr("ssh:studio", "studio", "work"),
            SessionSelection::zellij("ssh:studio", "studio", "work"),
            SessionSelection::rex("ssh:studio", "studio", "window-1"),
            SessionSelection::kwt_workspace(
                "ssh:studio",
                "studio",
                "pr-12",
                host::KwtTmuxAttachMode::Protected,
                Some("kwt-pr-12".to_owned()),
                "/src/app-pr-12",
                Some("gen-1".to_owned()),
            ),
            on_named_server("/src/app-work", Some("gen-1")),
            on_named_server("/src/notes", None),
        ] {
            assert_eq!(SavedSession::of(&selection), None, "{selection:?}");
        }
    }
}
