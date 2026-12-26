//! Find in the active pane of a tmux session, one request at a time per
//! window.
//!
//! A query stays in memory. It never enters a log, a diagnostic, saved
//! state, or a `WorkspaceEvent`.

use std::collections::VecDeque;
use std::sync::{Arc, MutexGuard};

use host::{CancellationToken, TmuxFindError, TmuxFindMutation, TmuxFindPane, TmuxFindState};

use super::{
    SessionKind, Workspace, WorkspaceContent, WorkspaceError, WorkspaceEvent, WorkspaceSnapshot,
    lock_live_navigation, scene,
};
use crate::pane_split::SplitTarget;

/// Which match to step to. tmux searches backward, so the next match is the
/// older one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaneFindDirection {
    Next,
    Previous,
}

/// What the Find bar shows for its query.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PaneFindResult {
    #[default]
    Idle,
    Match {
        total: Option<u64>,
    },
    NoMatch,
}

impl From<TmuxFindState> for PaneFindResult {
    fn from(state: TmuxFindState) -> Self {
        match state {
            TmuxFindState::Match { total } => Self::Match { total },
            TmuxFindState::NoMatch => Self::NoMatch,
        }
    }
}

/// A window's Find requests. One worker runs them in order: panes to take
/// out of copy mode, then the newest search, then steps.
#[derive(Default)]
pub(crate) struct PaneFindQueue {
    running: bool,
    /// Counts the times Find ended. A search or step that was running when
    /// Find ended reports nothing, and that search ends its own pane.
    ended: u64,
    /// Stops the search or step that is running.
    cancel: Option<CancellationToken>,
    ends: VecDeque<Searched>,
    search: Option<Search>,
    steps: VecDeque<Step>,
    /// The pane this window's search left in copy mode.
    searched: Option<Searched>,
}

#[derive(Clone)]
struct Searched {
    target: SplitTarget,
    pane: TmuxFindPane,
}

struct Search {
    presentation_id: u64,
    generation: u64,
    target: SplitTarget,
    query: String,
}

struct Step {
    presentation_id: u64,
    generation: u64,
    direction: PaneFindDirection,
}

impl PaneFindQueue {
    /// Replace any search that has not finished, with the steps meant for it.
    fn search(&mut self, search: Search) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        self.steps.clear();
        self.search = Some(search);
    }

    /// Drop what has not finished and take the searched pane out of copy
    /// mode. That needs no attached client, so it also works after the
    /// window switched session, detached, or closed.
    fn end(&mut self) {
        self.ended += 1;
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        self.search = None;
        self.steps.clear();
        self.ends.extend(self.searched.take());
    }
}

/// What the worker asks of tmux. Tests replace it.
trait FindBackend {
    fn find(
        &self,
        target: &SplitTarget,
        pane: &mut Option<TmuxFindPane>,
        mutation: &TmuxFindMutation,
        cancellation: &CancellationToken,
    ) -> Result<TmuxFindState, TmuxFindError>;

    fn end(&self, target: &SplitTarget, pane: &TmuxFindPane);
}

struct Tmux;

impl FindBackend for Tmux {
    fn find(
        &self,
        target: &SplitTarget,
        pane: &mut Option<TmuxFindPane>,
        mutation: &TmuxFindMutation,
        cancellation: &CancellationToken,
    ) -> Result<TmuxFindState, TmuxFindError> {
        match target {
            SplitTarget::LocalTmux {
                host,
                endpoint,
                runtime,
                socket_name,
                identity,
                client,
                ..
            } => host.find_in_tmux_pane(
                endpoint,
                runtime,
                socket_name.as_deref(),
                identity,
                client,
                pane,
                mutation,
                cancellation,
            ),
            SplitTarget::RemoteTmux {
                host,
                snapshot,
                socket_name,
                identity,
                client,
                ..
            } => host.find_in_tmux_pane(
                snapshot,
                socket_name.as_deref(),
                identity,
                client,
                pane,
                mutation,
                cancellation,
            ),
            SplitTarget::LocalHerdr { .. } | SplitTarget::RemoteHerdr { .. } => {
                Err(TmuxFindError::TARGET_CHANGED)
            }
        }
    }

    fn end(&self, target: &SplitTarget, pane: &TmuxFindPane) {
        match target {
            SplitTarget::LocalTmux {
                host,
                endpoint,
                socket_name,
                identity,
                ..
            } => host.end_tmux_pane_find(endpoint, socket_name.as_deref(), identity, pane),
            SplitTarget::RemoteTmux {
                host,
                snapshot,
                socket_name,
                identity,
                ..
            } => host.end_tmux_pane_find(snapshot, socket_name.as_deref(), identity, pane),
            SplitTarget::LocalHerdr { .. } | SplitTarget::RemoteHerdr { .. } => {}
        }
    }
}

impl WorkspaceSnapshot {
    /// Whether the active view supports active-pane Find (POSIX tmux 3.4+).
    #[must_use]
    pub fn supports_pane_find(&self) -> bool {
        self.rex_window().is_none()
            && matches!(
                self.content(),
                WorkspaceContent::Terminal {
                    kind: SessionKind::Tmux,
                    ..
                }
            )
            && self.tmux_client_guard
    }
}

impl Workspace {
    /// Search the active pane of the tmux session `presentation_id` shows.
    /// A newer search replaces one that has not finished. The result arrives
    /// as `WorkspaceEvent::PaneFindFinished` carrying `generation`.
    ///
    /// # Errors
    /// Returns an error if the window no longer shows that tmux session, or
    /// the Find worker cannot start.
    pub fn search_active_pane(
        &self,
        presentation_id: u64,
        generation: u64,
        query: String,
    ) -> Result<(), WorkspaceError> {
        let _navigation = lock_live_navigation(&self.scene)?;
        let target = self.capture_find_target(presentation_id)?;
        queue(&self.scene).search(Search {
            presentation_id,
            generation,
            target,
            query,
        });
        start_worker(&self.scene)
    }

    /// Step to the next or previous match of the last search.
    ///
    /// # Errors
    /// Returns an error if the Find worker cannot start.
    pub fn navigate_pane_find(
        &self,
        presentation_id: u64,
        generation: u64,
        direction: PaneFindDirection,
    ) -> Result<(), WorkspaceError> {
        queue(&self.scene).steps.push_back(Step {
            presentation_id,
            generation,
            direction,
        });
        start_worker(&self.scene)
    }

    /// End this window's search and take its pane out of copy mode.
    pub fn end_pane_find(&self) {
        end_scene_find(&self.scene);
    }

    pub(crate) fn capture_find_target(
        &self,
        presentation_id: u64,
    ) -> Result<SplitTarget, WorkspaceError> {
        let changed = || WorkspaceError::new(TmuxFindError::TARGET_CHANGED.message());
        let content = self
            .scene
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let WorkspaceContent::Terminal {
            session,
            kind: SessionKind::Tmux,
            presentation_id: shown,
            ..
        } = content
        else {
            return Err(changed());
        };
        if shown != presentation_id {
            return Err(changed());
        }
        // Find addresses the same attached tmux client a pane split does.
        self.capture_remote_split_target(presentation_id, &session)
            .and_then(|remote| remote.map_or_else(|| self.capture_local_split_target(), Ok))
            .ok()
            .filter(|target| {
                matches!(
                    target,
                    SplitTarget::LocalTmux { .. } | SplitTarget::RemoteTmux { .. }
                )
            })
            .ok_or_else(changed)
    }
}

/// End `scene`'s search. A closing window calls this too. Nothing waits for
/// the pane to leave copy mode, so quitting can leave it there.
pub(crate) fn end_scene_find(scene: &Arc<scene::Scene>) {
    queue(scene).end();
    // Nothing reports a worker that could not start; the next request
    // starts one and finds the pane still queued.
    let _ = start_worker(scene);
}

fn queue(scene: &scene::Scene) -> MutexGuard<'_, PaneFindQueue> {
    scene
        .pane_finds
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn start_worker(scene: &Arc<scene::Scene>) -> Result<(), WorkspaceError> {
    {
        let mut queue = queue(scene);
        let idle = queue.ends.is_empty() && queue.search.is_none() && queue.steps.is_empty();
        if queue.running || idle {
            return Ok(());
        }
        queue.running = true;
    }
    let worker_scene = Arc::clone(scene);
    scene
        .runtime
        .refresh_runtime
        .spawn(
            "ghosthub-pane-find",
            Box::new(move || drain(&worker_scene, &Tmux)),
        )
        .map_err(|error| {
            let mut queue = queue(scene);
            queue.running = false;
            queue.search = None;
            queue.steps.clear();
            WorkspaceError::new(format!("Could not start Find: {error}"))
        })
}

struct WorkerGuard<'a> {
    scene: &'a scene::Scene,
    armed: bool,
}

impl Drop for WorkerGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut queue = queue(self.scene);
            queue.running = false;
            queue.cancel = None;
        }
    }
}

enum Work {
    End(Searched),
    Search(Search),
    Step(Step, Searched),
}

fn drain(scene: &Arc<scene::Scene>, backend: &impl FindBackend) {
    let mut guard = WorkerGuard { scene, armed: true };
    loop {
        let (work, cancel, ended) = {
            let mut queue = queue(scene);
            queue.cancel = None;
            let work = if let Some(searched) = queue.ends.pop_front() {
                Work::End(searched)
            } else if let Some(search) = queue.search.take() {
                Work::Search(search)
            } else if let Some(step) = queue.steps.pop_front() {
                // A step addresses the pane the search left in copy mode.
                let Some(searched) = queue.searched.clone() else {
                    continue;
                };
                Work::Step(step, searched)
            } else {
                queue.running = false;
                guard.armed = false;
                break;
            };
            let cancel = CancellationToken::new();
            if !matches!(work, Work::End(_)) {
                queue.cancel = Some(cancel.clone());
            }
            (work, cancel, queue.ended)
        };
        let (presentation_id, generation, result) = match work {
            Work::End(searched) => {
                backend.end(&searched.target, &searched.pane);
                continue;
            }
            Work::Search(search) => {
                let mut pane = None;
                let mutation = TmuxFindMutation::Search(search.query);
                let result = backend.find(&search.target, &mut pane, &mutation, &cancel);
                if let Some(pane) = pane {
                    let searched = Searched {
                        target: search.target,
                        pane,
                    };
                    let mut queue = queue(scene);
                    if queue.ended != ended {
                        queue.ends.push_back(searched);
                    } else if let Some(previous) = queue.searched.replace(searched.clone())
                        && previous.pane != searched.pane
                    {
                        queue.ends.push_back(previous);
                    }
                }
                (search.presentation_id, search.generation, result)
            }
            Work::Step(step, searched) => {
                let mutation = match step.direction {
                    PaneFindDirection::Next => TmuxFindMutation::Next,
                    PaneFindDirection::Previous => TmuxFindMutation::Previous,
                };
                let mut pane = Some(searched.pane);
                let result = backend.find(&searched.target, &mut pane, &mutation, &cancel);
                (step.presentation_id, step.generation, result)
            }
        };
        // A replaced or ended request reports nothing.
        if cancel.is_cancelled() || queue(scene).ended != ended {
            continue;
        }
        scene::push_operation_event(
            scene,
            WorkspaceEvent::PaneFindFinished {
                presentation_id,
                generation,
                result: result
                    .map(PaneFindResult::from)
                    .map_err(|error| error.message().to_owned()),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::mpsc;

    use super::*;
    use crate::{Appearance, HostItem};

    fn workspace() -> Workspace {
        Workspace::preview(WorkspaceSnapshot::shell(Appearance::default(), Vec::new()))
    }

    fn target() -> SplitTarget {
        let snapshot = host::HostSnapshot::test_fixture("Ubuntu", "boot-id", 42, Vec::new());
        SplitTarget::LocalTmux {
            host: host::LocalHost::wsl(
                host::LocalConfig::with_distro("Ubuntu").expect("valid WSL config"),
                Arc::new(host::StdCommandRunner) as crate::SharedCommandRunner,
                host::WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe")
                    .expect("absolute WSL path"),
            ),
            endpoint: snapshot.endpoint().clone(),
            runtime: snapshot.runtime().clone(),
            socket_name: None,
            session_name: "work".into(),
            identity: session::SessionIdentity::new(42, "$1", 100),
            client: session::TmuxClientIdentity::new(99, 101, "/dev/pts/1"),
        }
    }

    fn search(generation: u64, query: &str) -> Search {
        Search {
            presentation_id: 7,
            generation,
            target: target(),
            query: query.into(),
        }
    }

    fn step(generation: u64, direction: PaneFindDirection) -> Step {
        Step {
            presentation_id: 7,
            generation,
            direction,
        }
    }

    #[derive(Debug, Eq, PartialEq)]
    enum Call {
        Find(TmuxFindMutation, TmuxFindPane),
        End(TmuxFindPane),
    }

    /// Stands in for tmux. A search finds matches in `active_pane`.
    struct FakeTmux {
        active_pane: Mutex<&'static str>,
        calls: Mutex<Vec<Call>>,
        /// Reports that a search started, then holds it until told to go on.
        hold_search: Option<(mpsc::Sender<()>, Mutex<mpsc::Receiver<()>>)>,
    }

    impl FakeTmux {
        fn new() -> Self {
            Self {
                active_pane: Mutex::new("%0"),
                calls: Mutex::new(Vec::new()),
                hold_search: None,
            }
        }

        fn calls(&self) -> Vec<Call> {
            std::mem::take(&mut self.calls.lock().expect("calls"))
        }
    }

    impl FindBackend for FakeTmux {
        fn find(
            &self,
            _: &SplitTarget,
            pane: &mut Option<TmuxFindPane>,
            mutation: &TmuxFindMutation,
            _: &CancellationToken,
        ) -> Result<TmuxFindState, TmuxFindError> {
            if matches!(mutation, TmuxFindMutation::Search(_)) {
                *pane = Some(TmuxFindPane::test_fixture(
                    &self.active_pane.lock().expect("pane"),
                ));
                if let Some((started, go_on)) = &self.hold_search {
                    started.send(()).expect("test waits for the search");
                    go_on
                        .lock()
                        .expect("receiver")
                        .recv()
                        .expect("test lets the search go on");
                }
            }
            self.calls.lock().expect("calls").push(Call::Find(
                mutation.clone(),
                pane.clone().expect("a searched pane"),
            ));
            Ok(TmuxFindState::Match { total: Some(2) })
        }

        fn end(&self, _: &SplitTarget, pane: &TmuxFindPane) {
            self.calls
                .lock()
                .expect("calls")
                .push(Call::End(pane.clone()));
        }
    }

    fn pane(id: &str) -> TmuxFindPane {
        TmuxFindPane::test_fixture(id)
    }

    fn finished_generations(workspace: &Workspace) -> Vec<u64> {
        let (events, _) = workspace.drain_events();
        events
            .into_iter()
            .map(|event| match event {
                WorkspaceEvent::PaneFindFinished {
                    presentation_id: 7,
                    generation,
                    result: Ok(PaneFindResult::Match { total: Some(2) }),
                } => generation,
                _ => panic!("expected only matching Find results"),
            })
            .collect()
    }

    #[test]
    fn find_is_offered_only_for_tmux_sessions_with_a_known_client() {
        let showing = |kind: SessionKind, client_known: bool| {
            let mut snapshot = WorkspaceSnapshot::shell(Appearance::default(), Vec::new());
            snapshot.content = WorkspaceContent::Terminal {
                host_id: "local".into(),
                endpoint: "Linux".into(),
                session: "work".into(),
                kind,
                presentation_id: 1,
                surface: Arc::new(crate::SurfaceStore::new(surface::SurfaceFrame::blank(
                    1,
                    crate::GridSize::new(80, 24).expect("valid grid"),
                ))),
            };
            snapshot.tmux_client_guard = client_known;
            snapshot.supports_pane_find()
        };
        assert!(showing(SessionKind::Tmux, true));
        assert!(!showing(SessionKind::Tmux, false));
        assert!(!showing(SessionKind::Herdr, true));
        assert!(!showing(SessionKind::Zellij, true));
        assert!(!showing(SessionKind::Rex, true));
        assert!(
            !WorkspaceSnapshot::shell(Appearance::default(), Vec::<HostItem>::new())
                .supports_pane_find()
        );
    }

    #[test]
    fn a_window_that_shows_no_tmux_session_refuses_to_search() {
        let workspace = workspace();
        assert!(workspace.search_active_pane(1, 1, "needle".into()).is_err());
        assert!(queue(&workspace.scene).search.is_none());
    }

    #[test]
    fn steps_follow_the_search_and_ending_takes_its_pane_out_of_copy_mode() {
        let workspace = workspace();
        let tmux = FakeTmux::new();
        queue(&workspace.scene).search(search(1, "needle"));
        queue(&workspace.scene)
            .steps
            .push_back(step(1, PaneFindDirection::Next));
        queue(&workspace.scene)
            .steps
            .push_back(step(1, PaneFindDirection::Previous));
        drain(&workspace.scene, &tmux);
        assert_eq!(
            tmux.calls(),
            [
                Call::Find(TmuxFindMutation::Search("needle".into()), pane("%0")),
                Call::Find(TmuxFindMutation::Next, pane("%0")),
                Call::Find(TmuxFindMutation::Previous, pane("%0")),
            ]
        );
        assert_eq!(finished_generations(&workspace), [1, 1, 1]);

        queue(&workspace.scene).end();
        drain(&workspace.scene, &tmux);
        assert_eq!(tmux.calls(), [Call::End(pane("%0"))]);

        // Nothing is left to end, and a late step has no search to follow.
        queue(&workspace.scene).end();
        queue(&workspace.scene)
            .steps
            .push_back(step(1, PaneFindDirection::Next));
        drain(&workspace.scene, &tmux);
        assert_eq!(tmux.calls(), []);
        assert_eq!(finished_generations(&workspace), [] as [u64; 0]);
    }

    #[test]
    fn a_newer_query_replaces_one_that_has_not_run_and_the_steps_meant_for_it() {
        let workspace = workspace();
        let tmux = FakeTmux::new();
        queue(&workspace.scene).search(search(1, "old"));
        queue(&workspace.scene)
            .steps
            .push_back(step(1, PaneFindDirection::Next));
        queue(&workspace.scene).search(search(2, "new"));
        drain(&workspace.scene, &tmux);
        assert_eq!(
            tmux.calls(),
            [Call::Find(
                TmuxFindMutation::Search("new".into()),
                pane("%0")
            )]
        );
        assert_eq!(finished_generations(&workspace), [2]);
    }

    #[test]
    fn searching_another_pane_takes_the_first_one_out_of_copy_mode() {
        let workspace = workspace();
        let tmux = FakeTmux::new();
        queue(&workspace.scene).search(search(1, "needle"));
        drain(&workspace.scene, &tmux);
        tmux.calls();

        *tmux.active_pane.lock().expect("pane") = "%1";
        queue(&workspace.scene).search(search(2, "needle"));
        drain(&workspace.scene, &tmux);
        assert_eq!(
            tmux.calls(),
            [
                Call::Find(TmuxFindMutation::Search("needle".into()), pane("%1")),
                Call::End(pane("%0")),
            ]
        );

        queue(&workspace.scene).end();
        drain(&workspace.scene, &tmux);
        assert_eq!(tmux.calls(), [Call::End(pane("%1"))]);
    }

    #[test]
    fn find_that_ends_while_its_search_runs_still_takes_that_pane_out_of_copy_mode() {
        let workspace = workspace();
        let (started, search_started) = mpsc::channel();
        let (go_on, held) = mpsc::channel();
        let tmux = Arc::new(FakeTmux {
            hold_search: Some((started, Mutex::new(held))),
            ..FakeTmux::new()
        });
        queue(&workspace.scene).search(search(1, "needle"));
        let worker = std::thread::spawn({
            let scene = Arc::clone(&workspace.scene);
            let tmux = Arc::clone(&tmux);
            move || drain(&scene, &*tmux)
        });

        // Escape arrives after tmux took the search and before it answered.
        search_started.recv().expect("the search starts");
        queue(&workspace.scene).end();
        go_on.send(()).expect("the search goes on");
        worker.join().expect("worker");

        assert_eq!(
            tmux.calls(),
            [
                Call::Find(TmuxFindMutation::Search("needle".into()), pane("%0")),
                Call::End(pane("%0")),
            ]
        );
        // The closed bar hears nothing about the search it gave up on.
        assert_eq!(finished_generations(&workspace), [] as [u64; 0]);
    }
}
