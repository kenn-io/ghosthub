//! The tmux session the window showed when the app quit, kept in the
//! persistence store so the next launch can reopen it.
//!
//! The saved record is attach-only: reopening resolves it against fresh
//! published inventory and opens only a session that inventory lists as
//! running. Nothing is created, and a host or endpoint never changes.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use store::{CoalescedWrite, PersistedBackend, SceneSelectionRecord};

use crate::{HostConnectionState, HostItem, KwtState, SessionKind, SessionSelection, Workspace};

/// The app has one window; this is its row in the store.
const SCENE_KEY: &str = "main";
/// A host that comes back after this long must not take the window over.
const RESTORE_WINDOW: Duration = Duration::from_mins(10);
/// Finished inventory reads without the session before reopening gives up.
const MISSING_READ_LIMIT: u64 = 3;

/// What the window showed, in terms that survive a relaunch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SavedSession {
    host_id: String,
    endpoint: String,
    session: String,
    socket: Option<String>,
    target: Target,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Target {
    /// A tmux session on the host's default server.
    Plain,
    /// The tmux session of a kwt worktree.
    Worktree {
        path: String,
        generation: Option<String>,
    },
    /// The tmux session of a registered kwt directory.
    Directory { path: String },
}

impl SavedSession {
    /// The descriptor for a selection, or `None` when reopening it later
    /// would need more than an inventory check: other backends, protected
    /// worktrees, and sessions on tmux servers other than the default.
    fn of(selection: &SessionSelection, hosts: &[HostItem]) -> Option<Self> {
        if selection.kind() != SessionKind::Tmux {
            return None;
        }
        let target = match (selection.tmux_attach_mode(), selection.worktree_path()) {
            (None, _) if selection.tmux_socket_name().is_none() => Target::Plain,
            (Some(host::KwtTmuxAttachMode::Direct), Some(path))
                if selection.tmux_socket_name().is_none() =>
            {
                let directory = selection.worktree_generation().is_none()
                    && hosts
                        .iter()
                        .find(|host| host.id == selection.host_id())
                        .is_some_and(|host| {
                            host.directory_workspaces
                                .iter()
                                .any(|workspace| workspace.path == path)
                        });
                if directory {
                    Target::Directory {
                        path: path.to_owned(),
                    }
                } else {
                    Target::Worktree {
                        path: path.to_owned(),
                        generation: selection.worktree_generation().map(str::to_owned),
                    }
                }
            }
            _ => return None,
        };
        Some(Self {
            host_id: selection.host_id().to_owned(),
            endpoint: selection.endpoint().to_owned(),
            session: selection.session().to_owned(),
            socket: selection.tmux_socket_name().map(str::to_owned),
            target,
        })
    }

    /// Whether this plain session is the one a reopen of `saved` opened.
    /// Reopening attaches a worktree or directory session as a plain
    /// session, so the saved worktree or directory must not be replaced by
    /// it, or the next launch would match the session by name alone.
    pub(crate) fn reopened_from(&self, saved: &Self) -> bool {
        self.target == Target::Plain
            && saved.target != Target::Plain
            && self.host_id == saved.host_id
            && self.endpoint == saved.endpoint
            && self.session == saved.session
            && self.socket == saved.socket
    }

    fn from_record(record: SceneSelectionRecord) -> Option<Self> {
        if record.backend != PersistedBackend::Tmux {
            return None;
        }
        let target = match (record.worktree_path, record.directory_path) {
            _ if record.socket_name.is_some() => return None,
            (Some(path), None) => Target::Worktree {
                path,
                generation: record.worktree_generation,
            },
            (None, Some(path)) => Target::Directory { path },
            (None, None) => Target::Plain,
            (Some(_), Some(_)) => return None,
        };
        Some(Self {
            host_id: record.host_id,
            endpoint: record.endpoint,
            session: record.session_name,
            socket: record.socket_name,
            target,
        })
    }

    fn record(&self) -> SceneSelectionRecord {
        let (worktree_path, worktree_generation, directory_path) = match &self.target {
            Target::Plain => (None, None, None),
            Target::Worktree { path, generation } => (Some(path.clone()), generation.clone(), None),
            Target::Directory { path } => (None, None, Some(path.clone())),
        };
        SceneSelectionRecord {
            scene_key: SCENE_KEY.to_owned(),
            host_id: self.host_id.clone(),
            endpoint: self.endpoint.clone(),
            backend: PersistedBackend::Tmux,
            session_name: self.session.clone(),
            socket_name: self.socket.clone(),
            worktree_path,
            worktree_generation,
            directory_path,
            updated_at_ms: now_ms(),
        }
    }

    /// Find the saved session in a host's published inventory.
    ///
    /// A running session always reopens as an ordinary tmux selection on the
    /// default server. That attach captures the session's identity from
    /// inventory and fails if the session is gone, so reopening never falls
    /// through to the kwt open path that can create a session.
    fn resolve(&self, host: &HostItem) -> Resolution {
        let direct = host::KwtTmuxAttachMode::Direct;
        let still_registered = match &self.target {
            Target::Plain => true,
            Target::Worktree { .. } | Target::Directory { .. } if !host.kwt_available() => {
                return if host.kwt_state == KwtState::Unavailable {
                    Resolution::Missing
                } else {
                    Resolution::Unknown
                };
            }
            // A worktree replaced under the same session name has a new
            // generation and does not match.
            Target::Worktree { path, generation } => host
                .projects
                .iter()
                .flat_map(|project| &project.worktrees)
                .any(|worktree| {
                    worktree.path == *path
                        && worktree.generation == *generation
                        && worktree.session_name == self.session
                        && worktree.tmux_socket_name.is_none()
                        && worktree.tmux_attach_mode == direct
                }),
            Target::Directory { path } => host.directory_workspaces.iter().any(|workspace| {
                workspace.path == *path
                    && workspace.session_name == self.session
                    && workspace.tmux_socket_name.is_none()
                    && workspace.tmux_attach_mode == direct
            }),
        };
        let running = host
            .sessions
            .iter()
            .any(|session| session.name() == self.session);
        if still_registered && running {
            Resolution::Running(SessionSelection::new(
                &host.id,
                &host.endpoint,
                &self.session,
            ))
        } else {
            Resolution::Missing
        }
    }
}

enum Resolution {
    Running(SessionSelection),
    Missing,
    /// The host has not listed kwt workspaces yet.
    Unknown,
}

/// The saved session waiting for its host's inventory after launch.
#[derive(Debug)]
pub struct PendingSessionRestore {
    saved: SavedSession,
    navigation_generation: u64,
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
    fn new(saved: SavedSession, navigation_generation: u64, now: Instant) -> Self {
        Self {
            saved,
            navigation_generation,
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
                Resolution::Running(selection) => return RestoreStep::Open(selection),
                Resolution::Unknown => return RestoreStep::Wait,
                Resolution::Missing => self.missing_reads += new_reads,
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
    /// The session the window showed when the app last quit, waiting to be
    /// reopened. Reads the database, so call it before the window opens.
    #[must_use]
    pub fn saved_session_restore(&self) -> Option<PendingSessionRestore> {
        let state = &self.scene.runtime.window_state;
        let store = state.store()?;
        let saved = store
            .load_scene_selections()
            .ok()
            .and_then(|records| {
                records
                    .into_iter()
                    .find(|record| record.scene_key == SCENE_KEY)
            })
            .and_then(SavedSession::from_record);
        state.set_last_session(saved.clone());
        Some(PendingSessionRestore::new(
            saved?,
            self.scene
                .navigation_generation
                .load(std::sync::atomic::Ordering::Acquire),
            Instant::now(),
        ))
    }

    /// Whether the person has navigated since launch; any navigation cancels
    /// the reopen.
    #[must_use]
    pub fn session_restore_is_current(&self, pending: &PendingSessionRestore) -> bool {
        self.navigation_intent_is_current(pending.navigation_generation)
    }

    /// Remember the session the window shows, or that it shows none.
    /// Returns at once; repeated calls with the same session write nothing.
    pub fn remember_open_session(&self, selection: Option<&SessionSelection>) {
        if self.scene.closed.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let state = &self.scene.runtime.window_state;
        let Some(store) = state.store() else {
            return;
        };
        let saved = selection.and_then(|selection| {
            let hosts = self
                .scene
                .runtime
                .hosts
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            SavedSession::of(selection, &hosts)
        });
        if !state.set_last_session(saved.clone()) {
            return;
        }
        let write = saved.map_or_else(
            || CoalescedWrite::ClearSceneSelection {
                scene_key: SCENE_KEY.to_owned(),
            },
            |saved| CoalescedWrite::SceneSelection(saved.record()),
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
    use super::{HostItem, PendingSessionRestore, SavedSession, SessionSelection};

    /// A pending reopen of `selection`, as if it were saved and read back.
    pub(crate) fn pending_restore(
        selection: &SessionSelection,
        hosts: &[HostItem],
    ) -> PendingSessionRestore {
        let saved = SavedSession::of(selection, hosts).expect("restorable");
        let saved = SavedSession::from_record(saved.record()).expect("round trip");
        PendingSessionRestore::new(saved, 0, std::time::Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DirectoryWorkspaceItem, ProjectItem, SessionItem, WorktreeItem};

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
        let mut pending = pending_for(&selection, &[host.clone()]);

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
        let mut pending = pending_for(&selection, &[host.clone()]);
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

        let mut late = pending_for(&selection, std::slice::from_ref(&host));
        assert_eq!(
            late.step(std::slice::from_ref(&host), Instant::now() + RESTORE_WINDOW),
            RestoreStep::GiveUp
        );

        let mut moved = pending_for(&selection, std::slice::from_ref(&host));
        let mut other_endpoint = host.clone();
        other_endpoint.endpoint = "studio-2".to_owned();
        assert_eq!(
            moved.step(&[other_endpoint], Instant::now()),
            RestoreStep::GiveUp
        );

        let mut removed = pending_for(&selection, &[host]);
        assert_eq!(removed.step(&[], Instant::now()), RestoreStep::GiveUp);
    }

    #[test]
    fn a_worktree_session_reopens_only_while_kwt_lists_the_same_worktree() {
        let worktree = |generation: &str| {
            WorktreeItem::new(
                "/src/app-feature",
                "feature",
                false,
                Some(generation.to_owned()),
                "app-feature",
                (None, host::KwtTmuxAttachMode::Direct),
                true,
            )
        };
        let mut host = ssh_host(&["app-feature"]).with_kwt_inventory(
            vec![ProjectItem::new(
                "app",
                "app",
                "/src/app",
                "fingerprint",
                vec![worktree("gen-2")],
            )],
            Vec::new(),
        );
        let selection = SessionSelection::kwt_workspace(
            "ssh:studio",
            "studio",
            "app-feature",
            host::KwtTmuxAttachMode::Direct,
            None,
            "/src/app-feature",
            Some("gen-2".to_owned()),
        );
        let mut pending = pending_for(&selection, std::slice::from_ref(&host));
        let now = Instant::now();

        // Reads before kwt lists its worktrees do not count.
        host.kwt_state = KwtState::Refreshing { available: false };
        for _ in 0..3 {
            read(&mut host);
            assert_eq!(
                pending.step(std::slice::from_ref(&host), now),
                RestoreStep::Wait
            );
        }

        // A worktree replaced under the same session name is not reopened.
        host.kwt_state = KwtState::Ready;
        host.projects[0].worktrees = vec![worktree("gen-3")];
        assert_eq!(
            pending.step(std::slice::from_ref(&host), now),
            RestoreStep::Wait
        );

        // The same worktree whose session has ended is not reopened either.
        host.projects[0].worktrees = vec![worktree("gen-2")];
        host.sessions.clear();
        assert_eq!(
            pending.step(std::slice::from_ref(&host), now),
            RestoreStep::Wait
        );

        // It reopens as the plain session, whose attach checks identity.
        host.sessions = vec![SessionItem::new("app-feature", 0)];
        assert_eq!(
            pending.step(&[host], now),
            RestoreStep::Open(SessionSelection::new("ssh:studio", "studio", "app-feature"))
        );
    }

    #[test]
    fn a_reopened_worktree_session_stays_saved_as_its_worktree() {
        let host = ssh_host(&["app-feature", "other"]);
        let worktree = SessionSelection::kwt_workspace(
            "ssh:studio",
            "studio",
            "app-feature",
            host::KwtTmuxAttachMode::Direct,
            None,
            "/src/app-feature",
            Some("gen-2".to_owned()),
        );
        let saved =
            |selection: &SessionSelection| SavedSession::of(selection, std::slice::from_ref(&host));
        let state = crate::window_state::WindowState::disabled();
        assert!(state.set_last_session(saved(&worktree)));

        // The reopen shows the same session as a plain tmux session.
        let reopened = SessionSelection::new("ssh:studio", "studio", "app-feature");
        assert!(!state.set_last_session(saved(&reopened)));

        // Opening another session replaces it.
        let other = SessionSelection::new("ssh:studio", "studio", "other");
        assert!(state.set_last_session(saved(&other)));
        assert!(state.set_last_session(saved(&reopened)));
    }

    #[test]
    fn a_directory_session_is_saved_as_a_directory() {
        let host = ssh_host(&["notes"]).with_kwt_inventory(
            Vec::new(),
            vec![DirectoryWorkspaceItem::new(
                "notes",
                "/src/notes",
                "notes",
                (None, host::KwtTmuxAttachMode::Direct),
                true,
            )],
        );
        let selection = SessionSelection::kwt_workspace(
            "ssh:studio",
            "studio",
            "notes",
            host::KwtTmuxAttachMode::Direct,
            None,
            "/src/notes",
            None,
        );
        let saved = SavedSession::of(&selection, std::slice::from_ref(&host)).expect("restorable");
        assert_eq!(saved.record().directory_path.as_deref(), Some("/src/notes"));
        assert_eq!(saved.record().worktree_path, None);

        let mut pending = PendingSessionRestore::new(saved, 0, Instant::now());
        assert_eq!(
            pending.step(&[host], Instant::now()),
            RestoreStep::Open(SessionSelection::new("ssh:studio", "studio", "notes"))
        );
    }

    #[test]
    fn sessions_that_need_more_than_an_inventory_check_are_not_saved() {
        let hosts = [ssh_host(&["work"])];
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
            assert_eq!(SavedSession::of(&selection, &hosts), None, "{selection:?}");
        }
    }
}
