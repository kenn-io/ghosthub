use std::time::{Duration, Instant};

use crate::{Arc, CancellationToken, Ordering, Runtime, Scene, Workspace, lock_live_navigation};

const INTERVALS: [u64; 6] = [1, 2, 4, 8, 16, 30];

#[derive(Default)]
pub(crate) struct Retry {
    enabled: bool,
    interval: usize,
    next: Option<Instant>,
    started: Option<Instant>,
}

impl Retry {
    pub(crate) fn enable(&mut self) {
        self.enabled = true;
        self.interval = 0;
        self.next = None;
        self.started = None;
    }

    pub(crate) fn pause(&mut self) -> bool {
        let waiting = self.next.take().is_some();
        self.enabled = false;
        self.started = None;
        waiting
    }

    pub(crate) fn schedule(&mut self, now: Instant) {
        if self.enabled && self.next.is_none() {
            self.next =
                Some(self.started.unwrap_or(now) + Duration::from_secs(INTERVALS[self.interval]));
            self.interval = (self.interval + 1).min(INTERVALS.len() - 1);
        }
    }

    pub(crate) fn connected(&mut self) {
        self.next = None;
        self.started = None;
    }

    pub(crate) fn restored(&mut self) {
        self.interval = 0;
        self.connected();
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn interval(&self) -> Duration {
        Duration::from_secs(INTERVALS[self.interval])
    }

    fn due(&self, now: Instant) -> bool {
        self.enabled && self.next.is_some_and(|next| next <= now)
    }

    pub(crate) fn start(&mut self, now: Instant) -> bool {
        if !self.due(now) {
            return false;
        }
        self.next = None;
        self.started = Some(now);
        true
    }
}

/// The caller holds publication. An existing connection attempt will schedule any next retry.
pub(crate) fn schedule(scene: &Scene, host_id: &str) {
    if let Some(entry) = scene
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut(host_id)
        && entry.cancellation.is_none()
    {
        entry.reconnect.schedule(Instant::now());
    }
}

/// Wait outside publication, navigation and session locks for tmux to acknowledge its client.
pub(crate) fn confirm_restoration(
    scene: &Scene,
    request: &crate::RemoteTmuxAttachRequest,
    receipt: &host::CreationReceipt,
    presentation_id: u64,
    navigation_generation: u64,
    cancellation: &CancellationToken,
) {
    // Navigating away cancels the attach but retains the published terminal,
    // so keep waiting for its client identity independently of `cancellation`.
    // The identity lands only on a presentation that still exists; a dead
    // lease or the deadline ends the wait.
    let Ok(attached) = request.host.wait_for_creation_identity(
        &request.snapshot,
        receipt,
        &CancellationToken::new(),
        Duration::from_secs(15),
    ) else {
        return;
    };
    if attached.session() != request.session.identity() {
        return;
    }
    let _publication = scene
        .runtime
        .remote_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Ok(_navigation) = lock_live_navigation(scene) else {
        return;
    };
    crate::scene::set_remote_tmux_client(scene, presentation_id, attached.client().cloned());
    crate::saved_sessions::confirm_ended_window_attached(scene, navigation_generation);
    if cancellation.is_cancelled()
        || scene.navigation_generation.load(Ordering::Acquire) != navigation_generation
    {
        return;
    }
    let mut entries = scene
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(entry) = entries.get_mut(&request.host_id)
        && entry.generation == request.connection_generation
        && scene
            .remote_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|active| {
                active.connection_generation == request.connection_generation
                    && active.navigation_generation == navigation_generation
            })
    {
        entry.reconnect.restored();
    }
}

/// One host attempt serves every scene awaiting that host. No timer owns a scene or lease.
pub(crate) fn tick(scenes: &[Arc<Scene>], now: Instant) {
    let Some(first) = scenes.first() else {
        return;
    };
    let _publication = first
        .runtime
        .remote_publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let hosts: Vec<_> = first
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|(_, entry)| {
            entry.cancellation.is_none()
                && entry
                    .attachment_attempts
                    .iter()
                    .all(|attempt| attempt.cancellation.is_cancelled())
                && entry.reconnect.enabled
        })
        .map(|(id, _)| id.clone())
        .collect();
    for host_id in hosts {
        let mut owner = None;
        for scene in scenes {
            let Ok(navigation) = lock_live_navigation(scene) else {
                continue;
            };
            let pending = scene
                .interrupted_tmux
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pending.as_ref().is_some_and(|pending| {
                pending.key.host_id == host_id
                    && pending.navigation_generation
                        == scene.navigation_generation.load(crate::Ordering::Acquire)
            }) {
                drop(pending);
                owner = Some((scene, navigation));
                break;
            }
        }
        let start = if let Some(entry) = first
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&host_id)
        {
            if owner.is_some() {
                entry.reconnect.schedule(now);
                entry.reconnect.due(now)
            } else {
                entry.reconnect.next = None;
                false
            }
        } else {
            false
        };
        if start && let Some((scene, _navigation)) = owner {
            let workspace = Workspace {
                scene: Arc::clone(scene),
            };
            if let Err(error) = workspace.start_remote_connection(&host_id, Some(now)) {
                workspace.push_operation_error(error.to_string());
            }
        }
    }
}

/// Automatic probes are bounded and never leave an orphaned deadline after completion.
pub(crate) fn attempt<T>(
    runtime: &Runtime,
    cancellation: &CancellationToken,
    interactive: bool,
    connect: impl FnOnce() -> Result<T, host::RemoteTmuxError>,
) -> Result<T, host::RemoteTmuxError> {
    if interactive {
        return connect();
    }
    let deadline = CancellationToken::new();
    let expired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let deadline_expired = Arc::clone(&expired);
    let connection_cancel = cancellation.clone();
    runtime
        .refresh_runtime
        .spawn_after(
            "ghosthub-ssh-reconnect-deadline",
            Duration::from_secs(15),
            deadline.clone(),
            Box::new(move || {
                deadline_expired.store(true, Ordering::Release);
                connection_cancel.cancel();
            }),
        )
        .map_err(|error| host::RemoteTmuxError::transport(format!("Reconnect failed: {error}")))?;
    let result = connect();
    deadline.cancel();
    if expired.load(Ordering::Acquire) {
        Err(host::RemoteTmuxError::timeout("SSH reconnect timed out"))
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (
        Workspace,
        crate::RemoteTmuxAttachRequest,
        Arc<crate::tests::ManualRefreshRuntime>,
    ) {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let workspace = Workspace::application_with_services(
            crate::TerminalAppearance::default(),
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        let (source, request) = crate::tests::remote_kill_refresh_fixture();
        let mut entry = source
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .remove("ssh:studio")
            .unwrap();
        entry.reconnect.enable();
        workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .insert("ssh:studio".to_owned(), entry);
        *workspace.scene.runtime.hosts.write().unwrap() = source.snapshot().hosts().to_vec();
        (workspace, request, refresh)
    }

    #[test]
    fn shared_recovery_obeys_the_deadline_and_cancellation_before_spawning() {
        for cancel in [None, Some("cancel"), Some("detach"), Some("close")] {
            let (workspace, request, refresh) = fixture();
            let other = workspace.open_scene();
            for scene in [&workspace.scene, &other.scene] {
                *scene.interrupted_tmux.lock().unwrap() = Some(super::super::InterruptedTmux {
                    key: crate::RemotePresentationKey {
                        host_id: "ssh:studio".to_owned(),
                        endpoint: "studio.example".to_owned(),
                        route_identity: request.snapshot.route_identity().to_owned(),
                        lease_generation: 7,
                        session_identity: crate::RemoteSessionIdentity::Tmux(
                            request.session.identity().clone(),
                        ),
                    },
                    session_name: request.session.name().to_owned(),
                    navigation_generation: scene.navigation_generation.load(Ordering::Acquire),
                });
            }
            let scenes = [Arc::clone(&workspace.scene), Arc::clone(&other.scene)];
            let now = Instant::now();
            tick(&scenes, now);
            tick(&scenes, now + Duration::from_millis(999));
            assert!(workspace.snapshot().notice().is_some());
            assert!(
                refresh.work.lock().unwrap().is_empty(),
                "wait before connecting"
            );
            match cancel {
                Some("cancel") => assert!(workspace.cancel_host_connection("ssh:studio")),
                Some("detach") => {
                    workspace.detach();
                    other.detach();
                }
                Some("close") => {
                    workspace.close();
                    other.close();
                }
                None => {}
                _ => unreachable!(),
            }
            if matches!(cancel, Some("detach" | "close")) {
                assert!(workspace.snapshot().notice().is_none());
            }
            tick(&scenes, now + Duration::from_secs(1));
            tick(&scenes, now + Duration::from_mins(1));
            let work = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
            assert_eq!(
                work.len(),
                usize::from(cancel.is_none()),
                "two windows share one attempt; {cancel:?}"
            );
            drop(work);
        }
    }

    #[test]
    fn automatic_reservation_preserves_an_attachment_registered_after_selection() {
        let (workspace, request, refresh) = fixture();
        let other = workspace.open_scene();
        let now = Instant::now();
        let due = now + Duration::from_secs(1);
        let _publication = workspace.scene.runtime.remote_publication.lock().unwrap();
        let _navigation = lock_live_navigation(&workspace.scene).unwrap();
        {
            let mut entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
            let entry = entries.get_mut("ssh:studio").unwrap();
            entry.reconnect.schedule(now);
            assert!(entry.reconnect.due(due));
            assert!(entry.cancellation.is_none() && entry.attachment_attempts.is_empty());
        }
        // Another window registers after the scheduler selects this due host.
        let attachment = CancellationToken::new();
        let navigation_generation = workspace
            .scene
            .runtime
            .operation_sequence
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        crate::register_remote_attachment(
            &workspace.scene.runtime,
            other.scene.id,
            "ssh:studio",
            request.connection_generation,
            &request.snapshot,
            navigation_generation,
            &attachment,
        )
        .unwrap();
        workspace
            .start_remote_connection("ssh:studio", Some(due))
            .unwrap();
        assert!(
            !attachment.is_cancelled(),
            "recovery cancelled another window's selection"
        );
        assert!(
            refresh.work.lock().unwrap().is_empty(),
            "reconnect must wait for attachment"
        );

        crate::clear_remote_attachment_registration(
            &workspace.scene.runtime,
            "ssh:studio",
            navigation_generation,
        );
        workspace
            .start_remote_connection("ssh:studio", Some(due))
            .unwrap();
        let work = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        assert_eq!(
            work.len(),
            1,
            "the due retry resumes without another backoff"
        );
        assert!(
            crate::register_remote_attachment(
                &workspace.scene.runtime,
                other.scene.id,
                "ssh:studio",
                request.connection_generation,
                &request.snapshot,
                navigation_generation,
                &attachment,
            )
            .is_err(),
            "reservation invalidates requests captured before reconnect"
        );
        drop(work);
    }

    #[test]
    #[allow(clippy::too_many_lines)] // Exercise each public entry through capture, reservation, and retry.
    fn explicit_session_requests_reserve_before_due_reconnect() {
        for action in [
            "attach-tmux",
            "attach-herdr",
            "attach-zellij",
            "create-tmux",
            "create-herdr",
            "create-zellij",
            "restart-herdr",
        ] {
            let (workspace, request, refresh) = fixture();
            let other = workspace.open_scene();
            crate::scene::publish_remote_inventory(
                &workspace.scene,
                "ssh:studio",
                request.connection_generation,
                &request.snapshot,
                &CancellationToken::new(),
                host::RemoteSessionInventory::test_fixture(
                    Some("/usr/bin/tmux".to_owned()),
                    request.snapshot.sessions().to_vec(),
                    host::HerdrInventory::Available {
                        executable: "/usr/bin/herdr".to_owned(),
                        sessions: vec![
                            session::HerdrSessionRecord::new(
                                "review",
                                false,
                                session::HerdrSessionState::Running,
                                "/srv/herdr/review",
                                "/srv/herdr/review/herdr.sock",
                            ),
                            session::HerdrSessionRecord::new(
                                "paused",
                                false,
                                session::HerdrSessionState::Stopped,
                                "/srv/herdr/paused",
                                "/srv/herdr/paused/herdr.sock",
                            ),
                        ],
                        pane_split: true,
                    },
                    host::ZellijInventory::Available {
                        executable: "/usr/bin/zellij".to_owned(),
                        sessions: vec![session::ZellijSessionRecord::discovered("review")],
                    },
                ),
            )
            .unwrap();
            let now = Instant::now();
            let due = now + Duration::from_secs(1);
            workspace
                .scene
                .runtime
                .remote_hosts
                .lock()
                .unwrap()
                .get_mut("ssh:studio")
                .unwrap()
                .reconnect
                .schedule(now);
            // Stop the background client before any host command. This test observes
            // whether the public request is accepted and keeps the due retry waiting.
            let operation = workspace.scene.runtime.session_operations.lock().unwrap();
            let reconnect = other.clone();
            crate::runtime::BEFORE_REMOTE_REGISTRATION.with_borrow_mut(|hook| {
                *hook = Some(Box::new(move || {
                    // The explicit request has captured its connection but has not
                    // registered yet. Run a due retry if publication permits it.
                    if let Ok(_publication) = reconnect.scene.runtime.remote_publication.try_lock()
                    {
                        let _navigation = lock_live_navigation(&reconnect.scene).unwrap();
                        reconnect
                            .start_remote_connection("ssh:studio", Some(due))
                            .unwrap();
                    }
                }));
            });
            let result = match action {
                "attach-tmux" => workspace.switch_session(&request.selection),
                "attach-herdr" => workspace.switch_session(&crate::SessionSelection::herdr(
                    "ssh:studio",
                    "studio.example",
                    "review",
                )),
                "attach-zellij" => workspace.switch_session(&crate::SessionSelection::zellij(
                    "ssh:studio",
                    "studio.example",
                    "review",
                )),
                "create-tmux" => workspace.create_session("ssh:studio", "studio.example", "new"),
                "create-herdr" => {
                    workspace.create_herdr_session("ssh:studio", "studio.example", "new")
                }
                "create-zellij" => {
                    workspace.create_zellij_session("ssh:studio", "studio.example", "new")
                }
                "restart-herdr" => workspace.restart_herdr_session(
                    &crate::SessionSelection::herdr("ssh:studio", "studio.example", "paused"),
                ),
                _ => unreachable!(),
            };
            assert!(
                crate::runtime::BEFORE_REMOTE_REGISTRATION
                    .with_borrow_mut(Option::take)
                    .is_none(),
                "{action} must reach operation registration"
            );
            result.unwrap_or_else(|error| panic!("{action} rejected: {error}"));
            {
                let _publication = other.scene.runtime.remote_publication.lock().unwrap();
                let _navigation = lock_live_navigation(&other.scene).unwrap();
                other
                    .start_remote_connection("ssh:studio", Some(due))
                    .unwrap();
            }
            assert!(
                refresh.work.lock().unwrap().is_empty(),
                "{action} must keep reconnect waiting"
            );
            workspace.close();
            other.close();
            drop(operation);
        }
    }

    #[test]
    fn automatic_reconnect_waits_for_creation_but_allows_reconciliation() {
        for did_launch in [false, true] {
            let (workspace, request, refresh) = fixture();
            let other = workspace.open_scene();
            let now = Instant::now();
            let due = now + Duration::from_secs(1);
            let _publication = workspace.scene.runtime.remote_publication.lock().unwrap();
            let _navigation = lock_live_navigation(&workspace.scene).unwrap();
            workspace
                .scene
                .runtime
                .remote_hosts
                .lock()
                .unwrap()
                .get_mut("ssh:studio")
                .unwrap()
                .reconnect
                .schedule(now);
            let cancellation = CancellationToken::new();
            let navigation_generation = crate::runtime::next_operation_id(&workspace.scene.runtime);
            let launched = crate::register_remote_constructive(
                &workspace.scene.runtime,
                other.scene.id,
                "ssh:studio",
                request.connection_generation,
                &request.snapshot,
                navigation_generation,
                &cancellation,
                crate::RemoteConstructiveTarget::Tmux {
                    route_identity: request.snapshot.route_identity().to_owned(),
                    executable: "/usr/bin/tmux".to_owned(),
                    name: "build".to_owned(),
                },
            )
            .unwrap();
            launched.store(did_launch, Ordering::Release);
            workspace
                .start_remote_connection("ssh:studio", Some(due))
                .unwrap();
            assert!(!cancellation.is_cancelled(), "reconnect cancelled creation");
            assert!(
                refresh.work.lock().unwrap().is_empty(),
                "creation must finish first"
            );

            // An unlaunched task releases its slot; an uncertain launch needs
            // fresh inventory and must not prevent the reconnect supplying it.
            crate::settle_remote_constructive_task(
                &workspace.scene.runtime,
                "ssh:studio",
                navigation_generation,
                false,
            );
            workspace
                .start_remote_connection("ssh:studio", Some(due))
                .unwrap();
            let work = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
            assert_eq!(work.len(), 1, "settled creation must release the due retry");
            assert_eq!(
                crate::runtime::pending_remote_constructive_target(
                    &workspace.scene.runtime,
                    "ssh:studio",
                )
                .is_some(),
                did_launch,
                "reconnect must preserve uncertain creation for reconciliation",
            );
            drop(work);
        }
    }

    #[test]
    fn retries_back_off_and_explicit_retry_resets_the_wait() {
        let mut retry = Retry::default();
        let mut now = Instant::now();
        retry.enable();
        for seconds in [1, 2, 4, 8, 16, 30, 30] {
            retry.schedule(now);
            // Repeated pump passes must not postpone the same attempt.
            retry.schedule(now + Duration::from_millis(500));
            assert!(!retry.due(now + Duration::from_millis(seconds * 1000 - 1)));
            now += Duration::from_secs(seconds);
            assert!(retry.due(now));
            retry.next = None;
            retry.started = Some(now);
        }
        retry.schedule(now);
        assert!(retry.pause());
        retry.schedule(now + Duration::from_mins(1));
        assert!(!retry.due(now + Duration::from_mins(2)));
        retry.enable();
        retry.schedule(now);
        assert!(retry.due(now + Duration::from_secs(1)));
    }

    #[test]
    fn a_connection_without_a_restored_terminal_keeps_the_backoff() {
        let mut retry = Retry::default();
        let now = Instant::now();
        retry.enable();
        retry.schedule(now);
        retry.connected();
        retry.schedule(now);
        assert!(!retry.due(now + Duration::from_millis(1999)));
        assert!(retry.due(now + Duration::from_secs(2)));
        retry.connected();
        retry.schedule(now);
        assert!(!retry.due(now + Duration::from_millis(3999)));
        assert!(retry.due(now + Duration::from_secs(4)));
    }

    #[test]
    fn expired_automatic_probe_cancels_work_and_rejects_late_success() {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let workspace = Workspace::application_with_services(
            crate::TerminalAppearance::default(),
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        let cancellation = CancellationToken::new();
        let error = attempt(&workspace.scene.runtime, &cancellation, false, || {
            refresh.run_next_deadline();
            assert!(cancellation.is_cancelled());
            Ok(())
        })
        .expect_err("late completion must not publish a connection");
        assert!(error.retryable_transport());

        let cancellation = CancellationToken::new();
        attempt(&workspace.scene.runtime, &cancellation, false, || Ok(())).unwrap();
        refresh.run_next_deadline();
        assert!(
            !cancellation.is_cancelled(),
            "finished probe must retire its deadline"
        );
    }
}
