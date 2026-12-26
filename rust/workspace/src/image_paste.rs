use std::sync::Arc;
use std::sync::atomic::Ordering;

use host::CancellationToken;
use input::KeyInput;

use super::{
    AttachRequest, AttachTarget, RemoteSessionIdentity, RuntimeHost, RuntimeRemoteHost,
    SessionKind, Workspace, WorkspaceContent, WorkspaceError, WorkspaceEvent, WorkspaceSnapshot,
    lock_live_navigation, scene,
};
use crate::pane_split::SplitTarget;

#[derive(Default)]
pub(crate) struct ImagePasteSlot {
    next_id: u64,
    active: Option<ActiveImagePaste>,
}

struct ActiveImagePaste {
    id: u64,
    cancellation: CancellationToken,
}

impl ImagePasteSlot {
    fn replace(&mut self) -> (u64, CancellationToken, Option<CancellationToken>) {
        let previous = self.active.take().map(|active| active.cancellation);
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        let cancellation = CancellationToken::new();
        self.active = Some(ActiveImagePaste {
            id,
            cancellation: cancellation.clone(),
        });
        (id, cancellation, previous)
    }

    fn is_active(&self, id: u64) -> bool {
        self.active.as_ref().is_some_and(|active| active.id == id)
    }

    fn take_if_active(&mut self, id: u64) -> bool {
        if self.is_active(id) {
            self.active = None;
            true
        } else {
            false
        }
    }

    fn clear_if(&mut self, id: u64) {
        if self.is_active(id) {
            self.active = None;
        }
    }
}

pub(crate) fn cancel_scene(scene: &scene::Scene) {
    let previous = scene
        .image_paste
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .active
        .take();
    if let Some(active) = previous {
        active.cancellation.cancel();
    }
}

#[derive(Clone)]
enum ImagePasteTarget {
    Local {
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
    },
    Remote {
        host: RuntimeRemoteHost,
        lease: host::SshLease,
    },
}

impl WorkspaceSnapshot {
    /// Whether the active content supports staging clipboard images into a
    /// POSIX tmux session.
    #[must_use]
    pub fn supports_tmux_image_paste(&self) -> bool {
        if self.rex_window().is_some() {
            return false;
        }
        matches!(
            self.content(),
            WorkspaceContent::Terminal {
                kind: SessionKind::Tmux,
                ..
            }
        )
    }
}

impl Workspace {
    /// Stage PNG clipboard bytes into `~/.ghosthub/paste-images/` on the
    /// active tmux session's host (local Linux/WSL or SSH) off the UI thread,
    /// and paste the confirmed path into `presentation_id` once staging
    /// completes.
    ///
    /// Starting a new image paste cancels any in-flight image paste for this
    /// scene; navigating away or closing the scene cancels the upload and
    /// suppresses delivery and late errors.
    ///
    /// # Errors
    /// Returns an error if the PNG payload is empty, the scene is closed, the
    /// active presentation changed or is not a tmux session, or the background
    /// upload worker cannot be scheduled.
    pub fn paste_tmux_image(
        &self,
        presentation_id: u64,
        png_bytes: Vec<u8>,
    ) -> Result<(), WorkspaceError> {
        if png_bytes.is_empty() {
            return Err(WorkspaceError::new(
                "Ghosthub could not paste the clipboard image into the session. Clipboard image is empty.",
            ));
        }
        self.paste_tmux_image_from(presentation_id, move || Ok(Some(png_bytes)))
    }

    /// Convert and stage a clipboard image on the active tmux session's host
    /// off the UI thread. `prepare_png` runs on the background worker so image
    /// decoding/PNG encoding never blocks UI input, navigation, or
    /// cancellation. Returning `Ok(None)` from `prepare_png` ends cleanly
    /// without staging or showing an error.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, the active presentation changed
    /// or is not a tmux session, the active remote connection is dead, or the
    /// background worker cannot be scheduled.
    pub fn paste_tmux_image_from<P>(
        &self,
        presentation_id: u64,
        prepare_png: P,
    ) -> Result<(), WorkspaceError>
    where
        P: FnOnce() -> Result<Option<Vec<u8>>, String> + Send + 'static,
    {
        // Without an attached client to ask, the path goes to the active pane.
        let pane = self.capture_find_target(presentation_id).ok();
        self.paste_tmux_image_with_hooks(
            presentation_id,
            prepare_png,
            move |target, png_bytes, cancellation| {
                stage_for_pane(
                    || active_pane(pane.as_ref()?, cancellation),
                    || execute_stage(target, png_bytes, cancellation),
                )
            },
            deliver_pasted_path_to_worker,
        )
    }

    fn paste_tmux_image_with_hooks<P, F, D>(
        &self,
        presentation_id: u64,
        prepare_png: P,
        run: F,
        deliver: D,
    ) -> Result<(), WorkspaceError>
    where
        P: FnOnce() -> Result<Option<Vec<u8>>, String> + Send + 'static,
        F: FnOnce(ImagePasteTarget, &[u8], &CancellationToken) -> Result<String, String>
            + Send
            + 'static,
        D: FnOnce(&scene::Scene, String) -> bool + Send + 'static,
    {
        let _navigation = lock_live_navigation(&self.scene)?;
        if !self.accepts_terminal_input(Some(presentation_id)) {
            return Err(WorkspaceError::stale_input(
                "The terminal presentation changed.",
            ));
        }
        let WorkspaceContent::Terminal {
            host_id,
            kind: SessionKind::Tmux,
            presentation_id: active_presentation,
            ..
        } = self
            .scene
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        else {
            return Err(WorkspaceError::new(
                "Image paste is available only in tmux sessions.",
            ));
        };
        if active_presentation != presentation_id {
            return Err(WorkspaceError::stale_input(
                "The terminal presentation changed.",
            ));
        }

        let navigation_generation = self.scene.navigation_generation.load(Ordering::Acquire);
        let target = self.capture_image_paste_target(presentation_id, &host_id)?;

        let (paste_id, cancellation, previous) = self
            .scene
            .image_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace();
        if let Some(previous) = previous {
            previous.cancel();
        }

        let task_scene = Arc::clone(&self.scene);
        if let Err(error) = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-image-paste",
            Box::new(move || {
                run_image_paste_job(
                    &task_scene,
                    paste_id,
                    navigation_generation,
                    presentation_id,
                    &cancellation,
                    target,
                    prepare_png,
                    run,
                    deliver,
                );
            }),
        ) {
            self.scene
                .image_paste
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear_if(paste_id);
            return Err(WorkspaceError::new(format!(
                "Ghosthub could not paste the clipboard image into the session. {error}"
            )));
        }
        Ok(())
    }

    fn capture_image_paste_target(
        &self,
        presentation_id: u64,
        host_id: &str,
    ) -> Result<ImagePasteTarget, WorkspaceError> {
        if let Some(remote) = self.capture_remote_image_paste_target(presentation_id, host_id)? {
            return Ok(remote);
        }
        self.capture_local_image_paste_target(host_id)
    }

    fn capture_remote_image_paste_target(
        &self,
        presentation_id: u64,
        host_id: &str,
    ) -> Result<Option<ImagePasteTarget>, WorkspaceError> {
        let remote_active = self
            .scene
            .remote_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(active) = remote_active
            .as_ref()
            .filter(|active| active.presentation_id == presentation_id)
        else {
            return Ok(None);
        };
        if active.key.host_id != host_id {
            return Err(WorkspaceError::stale_input(
                "The terminal presentation changed.",
            ));
        }
        let session_identity = active.key.session_identity.clone();
        let retained_host = active.host.clone();
        let lease = active.lease.clone();
        drop(remote_active);

        match session_identity {
            RemoteSessionIdentity::Tmux(_)
            | RemoteSessionIdentity::KwtTmux(_)
            | RemoteSessionIdentity::ProtectedWorktree { .. } => {}
            RemoteSessionIdentity::Herdr { .. }
            | RemoteSessionIdentity::HerdrCore(_)
            | RemoteSessionIdentity::Zellij(_) => {
                return Err(WorkspaceError::new(
                    "Image paste is available only in tmux sessions.",
                ));
            }
        }

        lease.ensure_live().map_err(|_| {
            WorkspaceError::new("Remote host connection is unavailable. Reconnect and try again.")
        })?;
        let host = retained_host.ok_or_else(|| {
            WorkspaceError::new("Remote host connection changed. Reconnect and try again.")
        })?;
        Ok(Some(ImagePasteTarget::Remote { host, lease }))
    }

    fn capture_local_image_paste_target(
        &self,
        host_id: &str,
    ) -> Result<ImagePasteTarget, WorkspaceError> {
        let attachment = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = attachment
            .active()
            .ok_or_else(|| WorkspaceError::stale_input("The terminal presentation changed."))?;
        let request = active.request.clone();
        drop(attachment);

        if request.endpoint.host_id() != host_id {
            return Err(WorkspaceError::stale_input(
                "The terminal presentation changed.",
            ));
        }
        local_image_paste_target_from_request(request)
    }
}

fn local_image_paste_target_from_request(
    request: AttachRequest,
) -> Result<ImagePasteTarget, WorkspaceError> {
    match request.target {
        AttachTarget::Tmux(_)
        | AttachTarget::DiscoveredWorktree { .. }
        | AttachTarget::Worktree { .. }
        | AttachTarget::DirectoryWorkspace { .. }
        | AttachTarget::ProtectedWorktree { .. } => Ok(ImagePasteTarget::Local {
            host: request.host,
            endpoint: request.endpoint,
            runtime: request.runtime,
        }),
        AttachTarget::Herdr { .. }
        | AttachTarget::HerdrCore { .. }
        | AttachTarget::Zellij { .. } => Err(WorkspaceError::new(
            "Image paste is available only in tmux sessions.",
        )),
    }
}

/// Stage an image and return its path only if the pane that was active before
/// the upload still is. An upload can take seconds, and tmux types the path
/// into whichever pane is active when it ends.
fn stage_for_pane(
    active_pane: impl Fn() -> Option<(session::SessionIdentity, String)>,
    stage: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    let pasted_into = active_pane();
    let path = stage()?;
    if pasted_into.is_some() && active_pane() != pasted_into {
        return Err("The active pane changed during the upload. Paste the image again.".to_owned());
    }
    Ok(path)
}

fn active_pane(
    target: &SplitTarget,
    cancellation: &CancellationToken,
) -> Option<(session::SessionIdentity, String)> {
    match target {
        SplitTarget::LocalTmux {
            host,
            endpoint,
            runtime,
            socket_name,
            client,
            ..
        } => host
            .attached_client_pane(
                endpoint,
                runtime,
                socket_name.as_deref(),
                client,
                cancellation,
            )
            .ok()
            .flatten(),
        SplitTarget::RemoteTmux {
            host,
            snapshot,
            socket_name,
            client,
            ..
        } => host
            .attached_client_pane(snapshot, socket_name.as_deref(), client, cancellation)
            .ok()
            .flatten(),
        SplitTarget::LocalHerdr { .. } | SplitTarget::RemoteHerdr { .. } => None,
    }
}

fn execute_stage(
    target: ImagePasteTarget,
    png_bytes: &[u8],
    cancellation: &CancellationToken,
) -> Result<String, String> {
    match target {
        ImagePasteTarget::Local {
            host,
            endpoint,
            runtime,
        } => host
            .stage_pasted_image(&endpoint, &runtime, png_bytes, cancellation)
            .map_err(|error| error.to_string()),
        ImagePasteTarget::Remote { host, lease } => host
            .stage_pasted_image(&lease, png_bytes, cancellation)
            .map_err(|error| error.to_string()),
    }
}

fn deliver_pasted_path_to_worker(scene: &scene::Scene, path: String) -> bool {
    let worker = scene
        .worker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    worker
        .active()
        .is_some_and(|active| active.send_key(KeyInput::paste(path)).is_ok())
}

fn presentation_still_current(
    scene: &scene::Scene,
    paste_id: u64,
    navigation_generation: u64,
    presentation_id: u64,
    cancellation: &CancellationToken,
) -> bool {
    if cancellation.is_cancelled()
        || scene.closed.load(Ordering::Acquire)
        || scene.navigation_generation.load(Ordering::Acquire) != navigation_generation
        || !crate::rex::accepts_input(scene, Some(presentation_id))
    {
        return false;
    }
    let state_matches = matches!(
        &*scene
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        WorkspaceContent::Terminal {
            kind: SessionKind::Tmux,
            presentation_id: active_presentation,
            ..
        } if *active_presentation == presentation_id
    );
    if !state_matches {
        return false;
    }
    scene
        .image_paste
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_active(paste_id)
}

#[allow(clippy::too_many_arguments)]
fn run_image_paste_job<P, F, D>(
    scene: &Arc<scene::Scene>,
    paste_id: u64,
    navigation_generation: u64,
    presentation_id: u64,
    cancellation: &CancellationToken,
    target: ImagePasteTarget,
    prepare_png: P,
    run: F,
    deliver: D,
) where
    P: FnOnce() -> Result<Option<Vec<u8>>, String>,
    F: FnOnce(ImagePasteTarget, &[u8], &CancellationToken) -> Result<String, String>,
    D: FnOnce(&scene::Scene, String) -> bool,
{
    if !presentation_still_current(
        scene,
        paste_id,
        navigation_generation,
        presentation_id,
        cancellation,
    ) {
        scene
            .image_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear_if(paste_id);
        return;
    }

    let png_bytes = match prepare_png() {
        Ok(Some(bytes)) if !bytes.is_empty() => bytes,
        Ok(_) => {
            scene
                .image_paste
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear_if(paste_id);
            return;
        }
        Err(message) => {
            finish_image_paste(
                scene,
                paste_id,
                navigation_generation,
                presentation_id,
                cancellation,
                Err(message),
                deliver,
            );
            return;
        }
    };

    if !presentation_still_current(
        scene,
        paste_id,
        navigation_generation,
        presentation_id,
        cancellation,
    ) {
        scene
            .image_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear_if(paste_id);
        return;
    }

    let result = run(target, &png_bytes, cancellation);
    finish_image_paste(
        scene,
        paste_id,
        navigation_generation,
        presentation_id,
        cancellation,
        result,
        deliver,
    );
}

fn finish_image_paste(
    scene: &Arc<scene::Scene>,
    paste_id: u64,
    navigation_generation: u64,
    presentation_id: u64,
    cancellation: &CancellationToken,
    result: Result<String, String>,
    deliver: impl FnOnce(&scene::Scene, String) -> bool,
) {
    let Ok(_navigation) = lock_live_navigation(scene) else {
        scene
            .image_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear_if(paste_id);
        return;
    };

    let still_current = !cancellation.is_cancelled()
        && scene.navigation_generation.load(Ordering::Acquire) == navigation_generation
        && crate::rex::accepts_input(scene, Some(presentation_id))
        && matches!(
            &*scene
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            WorkspaceContent::Terminal {
                kind: SessionKind::Tmux,
                presentation_id: active_presentation,
                ..
            } if *active_presentation == presentation_id
        );

    let active_claimed = scene
        .image_paste
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take_if_active(paste_id);

    if !still_current || !active_claimed {
        return;
    }

    match result {
        Ok(path) => {
            if !deliver(scene, path) {
                scene::push_operation_event(
                    scene,
                    WorkspaceEvent::Error(
                        "Ghosthub could not deliver the image path to the terminal.".to_owned(),
                    ),
                );
            }
        }
        Err(message) => {
            scene::push_operation_event(scene, WorkspaceEvent::Error(message));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use surface::{GridSize, SurfaceFrame, SurfaceStore};

    use super::*;
    use crate::{
        ActiveAttachment, AttachTerm, PumpTask, RefreshRuntime, RefreshTask, RemoteActive,
        RemotePresentationKey, RemoteSessionIdentity, SessionSelection, SystemLocalDiscovery,
    };

    struct ThreadRefreshRuntime {
        handles: Mutex<Vec<std::thread::JoinHandle<()>>>,
    }

    impl ThreadRefreshRuntime {
        fn new() -> Self {
            Self {
                handles: Mutex::new(Vec::new()),
            }
        }

        fn join_all(&self) {
            let handles = std::mem::take(&mut *self.handles.lock().expect("handles"));
            for handle in handles {
                handle.join().expect("join image paste worker");
            }
        }
    }

    impl RefreshRuntime for ThreadRefreshRuntime {
        fn spawn(&self, name: &str, task: RefreshTask) -> std::io::Result<()> {
            let handle = std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(task)?;
            self.handles.lock().expect("handles").push(handle);
            Ok(())
        }

        fn spawn_after(
            &self,
            _name: &str,
            _delay: Duration,
            _cancellation: CancellationToken,
            _task: RefreshTask,
        ) -> std::io::Result<()> {
            Ok(())
        }

        fn start_pump(
            &self,
            _name: &str,
            _interval: Duration,
            _tick: PumpTask,
        ) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct Gate {
        state: Mutex<(bool, bool)>,
        wake: Condvar,
    }

    impl Gate {
        fn enter_and_wait(&self) {
            let mut guard = self.state.lock().expect("gate");
            guard.0 = true;
            self.wake.notify_all();
            while !guard.1 {
                guard = self.wake.wait(guard).expect("gate wait");
            }
        }

        fn wait_entered(&self) {
            let mut guard = self.state.lock().expect("gate");
            while !guard.0 {
                guard = self.wake.wait(guard).expect("gate enter");
            }
        }

        fn release(&self) {
            let mut guard = self.state.lock().expect("gate");
            guard.1 = true;
            self.wake.notify_all();
        }
    }

    fn local_tmux_request() -> AttachRequest {
        let snapshot = host::HostSnapshot::test_fixture("Ubuntu", "boot-id", 42, Vec::new());
        let identity = session::SessionIdentity::new(500, "$1", 1_700_000_000);
        AttachRequest {
            host_id: "wsl".to_owned(),
            host: host::LocalHost::wsl(
                host::LocalConfig::with_distro("Ubuntu").expect("valid WSL config"),
                Arc::new(host::StdCommandRunner) as crate::SharedCommandRunner,
                host::WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe")
                    .expect("absolute WSL path"),
            ),
            endpoint: snapshot.endpoint().clone(),
            runtime: snapshot.runtime().clone(),
            target: AttachTarget::Tmux(identity),
            attached_tmux_client: None,
            exact_worktree_attach: false,
            attach_only: false,
            name: "agent".to_owned(),
            inventory_generation: 1,
        }
    }

    fn seed_local_terminal(
        kind: SessionKind,
        presentation_id: u64,
    ) -> (Workspace, Arc<ThreadRefreshRuntime>) {
        let refresh = Arc::new(ThreadRefreshRuntime::new());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            Arc::clone(&refresh) as Arc<dyn RefreshRuntime>,
        );
        let surface = Arc::new(SurfaceStore::new(SurfaceFrame::blank(
            0,
            GridSize::new(80, 24).expect("valid grid"),
        )));
        *workspace.scene.state.write().expect("state") = WorkspaceContent::Terminal {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "agent".to_owned(),
            kind,
            presentation_id,
            surface,
        };
        workspace
            .scene
            .navigation_generation
            .store(7, Ordering::Release);
        let request = match kind {
            SessionKind::Tmux | SessionKind::Rex => local_tmux_request(),
            SessionKind::Herdr => AttachRequest {
                target: AttachTarget::Herdr {
                    executable: "/usr/bin/herdr".to_owned(),
                    socket_path: "/tmp/herdr.sock".to_owned(),
                    is_default: false,
                    session_directory: "/tmp".to_owned(),
                },
                ..local_tmux_request()
            },
            SessionKind::HerdrCore => AttachRequest {
                target: AttachTarget::HerdrCore {
                    executable: "/usr/bin/herdr-core".to_owned(),
                    address: "t1".to_owned(),
                },
                ..local_tmux_request()
            },
            SessionKind::Zellij => AttachRequest {
                target: AttachTarget::Zellij {
                    executable: "/usr/bin/zellij".to_owned(),
                    name: "agent".to_owned(),
                },
                ..local_tmux_request()
            },
        };
        workspace
            .scene
            .attachment
            .lock()
            .expect("attachment")
            .active = Some(ActiveAttachment {
            request,
            term: AttachTerm::Xterm256Color,
            generation: 1,
            fallback: None,
        });
        (workspace, refresh)
    }

    fn test_remote_host(host_id: &str, name: &str, hostname: &str) -> RuntimeRemoteHost {
        let config = host::RemoteTmuxConfig::new(
            host_id,
            name,
            host::SshTarget::new(hostname, Some("dev".to_owned()), None).expect("target"),
            "/usr/bin/tmux",
            None,
        )
        .expect("remote config");
        let exe = std::env::current_exe().expect("test executable");
        let controller = host::KwtSshExecutable::from_absolute(&exe).expect("controller");
        let ssh = host::SshExecutable::from_absolute(&exe).expect("ssh");
        host::RemoteTmuxHost::new(
            config,
            &controller,
            &ssh,
            &std::env::temp_dir(),
            Arc::new(host::StdCommandRunner) as crate::SharedCommandRunner,
        )
    }

    fn seed_remote_terminal(
        presentation_id: u64,
        lease: host::SshLease,
        retained_host: Option<RuntimeRemoteHost>,
    ) -> (Workspace, Arc<ThreadRefreshRuntime>) {
        let refresh = Arc::new(ThreadRefreshRuntime::new());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            Arc::clone(&refresh) as Arc<dyn RefreshRuntime>,
        );
        let surface = Arc::new(SurfaceStore::new(SurfaceFrame::blank(
            0,
            GridSize::new(80, 24).expect("valid grid"),
        )));
        *workspace.scene.state.write().expect("state") = WorkspaceContent::Terminal {
            host_id: "ssh:builder".to_owned(),
            endpoint: "builder.example.test".to_owned(),
            session: "agent".to_owned(),
            kind: SessionKind::Tmux,
            presentation_id,
            surface,
        };
        workspace
            .scene
            .navigation_generation
            .store(9, Ordering::Release);
        let identity = session::SessionIdentity::new(88, "$3", 1_700_000_200);
        *workspace.scene.remote_active.lock().expect("remote active") = Some(RemoteActive {
            navigation_generation: 9,
            connection_generation: 2,
            key: RemotePresentationKey {
                host_id: "ssh:builder".to_owned(),
                endpoint: "builder.example.test".to_owned(),
                route_identity: "route-original".to_owned(),
                lease_generation: 1,
                session_identity: RemoteSessionIdentity::Tmux(identity),
            },
            selection: SessionSelection::new("ssh:builder", "builder.example.test", "agent"),
            worker_generation: 1,
            host: retained_host,
            lease,
            presentation_id,
            term: AttachTerm::Xterm256Color,
            retainable: true,
            identity_mismatch_marker: None,
            attached_tmux_client: None,
        });
        (workspace, refresh)
    }

    #[test]
    fn staged_path_is_returned_only_while_the_same_pane_is_active() {
        let staged = "/tmp/paste-images/paste-1.png";
        let paste = |before: Option<&str>, after: Option<&str>| {
            let active = std::cell::RefCell::new(before.map(str::to_owned));
            stage_for_pane(
                || {
                    let session = session::SessionIdentity::new(500, "$1", 1_700_000_000);
                    active.borrow().clone().map(|pane| (session, pane))
                },
                || {
                    active.replace(after.map(str::to_owned));
                    Ok(staged.to_owned())
                },
            )
        };

        assert_eq!(paste(Some("%1"), Some("%1")).as_deref(), Ok(staged));
        assert!(paste(Some("%1"), Some("%2")).is_err());
        assert!(paste(Some("%1"), None).is_err());
        // tmux could not name the first pane, so there is nothing to compare.
        assert_eq!(paste(None, Some("%2")).as_deref(), Ok(staged));
    }

    #[test]
    fn remote_image_paste_uses_retained_terminal_connection_after_failed_or_replaced_refresh() {
        let live_lease = host::SshLease::test_live_fixture("route-original", 1);
        let retained_host = test_remote_host("ssh:builder", "Builder", "builder.example.test");
        let (workspace, refresh) = seed_remote_terminal(41, live_lease, Some(retained_host));

        // Even with no refresh context in `runtime.remote_hosts` (as happens after a
        // failed/cancelled refresh or after a later refresh replaces `entry.context`),
        // image paste uses the active terminal's retained host config and live lease.
        assert!(
            workspace
                .scene
                .runtime
                .remote_hosts
                .lock()
                .expect("remote hosts")
                .is_empty()
        );

        let delivered = Arc::new(Mutex::new(Vec::new()));
        let delivered_worker = Arc::clone(&delivered);
        let observed_route = Arc::new(Mutex::new(None));
        let observed_route_worker = Arc::clone(&observed_route);
        workspace
            .paste_tmux_image_with_hooks(
                41,
                || Ok(Some(b"\x89PNGremote".to_vec())),
                move |target, bytes, _cancellation| {
                    assert_eq!(bytes, b"\x89PNGremote");
                    let ImagePasteTarget::Remote { lease, .. } = target else {
                        panic!("expected remote target");
                    };
                    *observed_route_worker.lock().expect("route") =
                        Some(lease.result().route_identity().to_owned());
                    Ok("/home/dev/.ghosthub/paste-images/paste-retained.png".to_owned())
                },
                move |_scene, path| {
                    delivered_worker.lock().expect("delivered").push(path);
                    true
                },
            )
            .expect("paste must succeed with retained remote connection");
        refresh.join_all();

        assert_eq!(
            observed_route.lock().expect("route").as_deref(),
            Some("route-original")
        );
        assert_eq!(
            *delivered.lock().expect("delivered"),
            vec!["/home/dev/.ghosthub/paste-images/paste-retained.png".to_owned()]
        );
        workspace.close();

        // A dead retained lease must still be rejected cleanly.
        let dead_lease = host::SshLease::test_fixture("route-original", 1);
        let retained_host = test_remote_host("ssh:builder", "Builder", "builder.example.test");
        let (dead_workspace, _) = seed_remote_terminal(42, dead_lease, Some(retained_host));
        let error = dead_workspace
            .paste_tmux_image(42, b"\x89PNGdead".to_vec())
            .expect_err("dead retained lease must fail");
        assert!(error.to_string().contains("unavailable"));
        dead_workspace.close();
    }

    #[cfg(unix)]
    #[test]
    fn reactivated_remote_retained_presentation_preserves_host_for_image_paste() {
        let refresh = Arc::new(ThreadRefreshRuntime::new());
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            Arc::clone(&refresh) as Arc<dyn RefreshRuntime>,
        );
        let selection = SessionSelection::new("ssh:builder", "builder.example.test", "agent");
        let identity = session::SessionIdentity::new(88, "$4", 1_700_000_201);
        let key = RemotePresentationKey {
            host_id: "ssh:builder".to_owned(),
            endpoint: "builder.example.test".to_owned(),
            route_identity: "route-retained".to_owned(),
            lease_generation: 3,
            session_identity: RemoteSessionIdentity::Tmux(identity.clone()),
        };
        let plan = session::AttachPlan::attach_only("/bin/cat", Vec::new(), "agent", identity);
        let worker =
            terminal::TerminalWorker::attach(&plan, GridSize::new(80, 24).expect("valid grid"))
                .expect("attach cat worker");
        let live_lease = host::SshLease::test_live_fixture("route-retained", 3);
        let retained_host = test_remote_host("ssh:builder", "Builder", "builder.example.test");
        workspace
            .scene
            .remote_retained
            .lock()
            .expect("remote retained")
            .insert(crate::RemoteRetainedPresentation {
                active: RemoteActive {
                    navigation_generation: 1,
                    connection_generation: 2,
                    key: key.clone(),
                    selection: selection.clone(),
                    worker_generation: 1,
                    host: Some(retained_host),
                    lease: live_lease,
                    presentation_id: 44,
                    term: AttachTerm::Xterm256Color,
                    retainable: true,
                    identity_mismatch_marker: None,
                    attached_tmux_client: None,
                },
                worker,
            });

        assert!(
            workspace
                .activate_remote_retained(&selection, Some(&key))
                .expect("reactivate retained remote presentation")
        );
        let observed_route = Arc::new(Mutex::new(None));
        let observed_route_worker = Arc::clone(&observed_route);
        workspace
            .paste_tmux_image_with_hooks(
                44,
                || Ok(Some(b"\x89PNGreactivated".to_vec())),
                move |target, _bytes, _cancellation| {
                    let ImagePasteTarget::Remote { lease, .. } = target else {
                        panic!("expected remote target");
                    };
                    *observed_route_worker.lock().expect("route") =
                        Some(lease.result().route_identity().to_owned());
                    Ok("/home/dev/.ghosthub/paste-images/paste-reactivated.png".to_owned())
                },
                |_scene, _path| true,
            )
            .expect("paste must reuse preserved host after retained reactivation");
        refresh.join_all();

        assert_eq!(
            observed_route.lock().expect("route").as_deref(),
            Some("route-retained")
        );
        workspace.close();
    }

    #[test]
    fn cancelled_background_conversion_skips_staging_and_delivery() {
        let (workspace, refresh) = seed_local_terminal(SessionKind::Tmux, 43);
        let gate = Arc::new(Gate::default());
        let gate_worker = Arc::clone(&gate);
        let staged = Arc::new(AtomicBool::new(false));
        let staged_worker = Arc::clone(&staged);
        let delivered = Arc::new(AtomicBool::new(false));
        let delivered_worker = Arc::clone(&delivered);

        workspace
            .paste_tmux_image_with_hooks(
                43,
                move || {
                    gate_worker.enter_and_wait();
                    Ok(Some(b"\x89PNGconverted".to_vec()))
                },
                move |_target, _bytes, _cancellation| {
                    staged_worker.store(true, Ordering::Release);
                    Ok("/home/dev/.ghosthub/paste-images/paste-never.png".to_owned())
                },
                move |_scene, _path| {
                    delivered_worker.store(true, Ordering::Release);
                    true
                },
            )
            .expect("start background conversion");

        gate.wait_entered();
        workspace.detach();
        gate.release();
        refresh.join_all();

        assert!(
            !staged.load(Ordering::Acquire),
            "cancelled conversion must never invoke host staging"
        );
        assert!(
            !delivered.load(Ordering::Acquire),
            "cancelled conversion must never deliver a path"
        );
        let (events, _) = workspace.drain_events();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, WorkspaceEvent::Error(_))),
            "cancelled conversion must not emit errors"
        );
        workspace.close();
    }

    #[test]
    fn superseding_image_paste_cancels_first_upload_and_delivers_only_latest_path() {
        let (workspace, refresh) = seed_local_terminal(SessionKind::Tmux, 11);
        assert!(workspace.snapshot().supports_tmux_image_paste());

        let delivered = Arc::new(Mutex::new(Vec::new()));
        let first_gate = Arc::new(Gate::default());
        let first_cancelled = Arc::new(Mutex::new(false));
        let first_gate_worker = Arc::clone(&first_gate);
        let first_cancelled_worker = Arc::clone(&first_cancelled);
        let delivered_first = Arc::clone(&delivered);

        workspace
            .paste_tmux_image_with_hooks(
                11,
                || Ok(Some(b"\x89PNGfirst".to_vec())),
                move |_target, _bytes, cancellation| {
                    first_gate_worker.enter_and_wait();
                    *first_cancelled_worker.lock().expect("cancelled") =
                        cancellation.is_cancelled();
                    Ok("/home/dev/.ghosthub/paste-images/paste-first.png".to_owned())
                },
                move |_scene, path| {
                    delivered_first.lock().expect("delivered").push(path);
                    true
                },
            )
            .expect("start first paste");

        first_gate.wait_entered();

        let delivered_second = Arc::clone(&delivered);
        workspace
            .paste_tmux_image_with_hooks(
                11,
                || Ok(Some(b"\x89PNGsecond".to_vec())),
                |_target, bytes, _cancellation| {
                    assert_eq!(bytes, b"\x89PNGsecond");
                    Ok("/home/dev/.ghosthub/paste-images/paste-second.png".to_owned())
                },
                move |_scene, path| {
                    delivered_second.lock().expect("delivered").push(path);
                    true
                },
            )
            .expect("start second paste");

        first_gate.release();
        refresh.join_all();

        assert!(*first_cancelled.lock().expect("cancelled"));
        assert_eq!(
            *delivered.lock().expect("delivered"),
            vec!["/home/dev/.ghosthub/paste-images/paste-second.png".to_owned()]
        );
        let (events, _) = workspace.drain_events();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, WorkspaceEvent::Error(_))),
            "superseded upload must not emit errors"
        );
        workspace.close();
    }

    #[test]
    fn detaching_during_upload_cancels_and_suppresses_delivery_and_late_errors() {
        let (workspace, refresh) = seed_local_terminal(SessionKind::Tmux, 12);

        let gate = Arc::new(Gate::default());
        let observed_cancelled = Arc::new(Mutex::new(false));
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let gate_worker = Arc::clone(&gate);
        let cancelled_worker = Arc::clone(&observed_cancelled);
        let delivered_worker = Arc::clone(&delivered);

        workspace
            .paste_tmux_image_with_hooks(
                12,
                || Ok(Some(b"\x89PNGdetach".to_vec())),
                move |_target, _bytes, cancellation| {
                    gate_worker.enter_and_wait();
                    *cancelled_worker.lock().expect("cancelled") = cancellation.is_cancelled();
                    Err("late failure".to_owned())
                },
                move |_scene, path| {
                    delivered_worker.lock().expect("delivered").push(path);
                    true
                },
            )
            .expect("start paste");

        gate.wait_entered();
        workspace.detach();
        gate.release();
        refresh.join_all();

        assert!(*observed_cancelled.lock().expect("cancelled"));
        assert!(delivered.lock().expect("delivered").is_empty());
        let (events, _) = workspace.drain_events();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, WorkspaceEvent::Error(_))),
            "detached upload must not surface late errors"
        );
        workspace.close();
    }

    #[test]
    fn staging_failure_and_delivery_failure_report_workspace_errors() {
        let (workspace, refresh) = seed_local_terminal(SessionKind::Tmux, 13);

        workspace
            .paste_tmux_image_with_hooks(
                13,
                || Ok(Some(b"\x89PNGfail".to_vec())),
                |_target, _bytes, _cancellation| {
                    Err(
                        "Ghosthub could not paste the clipboard image into the session. disk full"
                            .to_owned(),
                    )
                },
                |_scene, _path| true,
            )
            .expect("start failing upload");
        refresh.join_all();

        let (events, _) = workspace.drain_events();
        assert!(events.iter().any(|event| {
            matches!(
                event,
                WorkspaceEvent::Error(message)
                    if message == "Ghosthub could not paste the clipboard image into the session. disk full"
            )
        }));

        workspace
            .paste_tmux_image_with_hooks(
                13,
                || Ok(Some(b"\x89PNGdeliverfail".to_vec())),
                |_target, _bytes, _cancellation| {
                    Ok("/home/dev/.ghosthub/paste-images/paste-ok.png".to_owned())
                },
                |_scene, _path| false,
            )
            .expect("start paste with failing delivery");
        refresh.join_all();

        let (events, _) = workspace.drain_events();
        assert!(events.iter().any(|event| {
            matches!(
                event,
                WorkspaceEvent::Error(message)
                    if message == "Ghosthub could not deliver the image path to the terminal."
            )
        }));
        workspace.close();
    }

    #[test]
    fn non_tmux_sessions_empty_bytes_and_stale_presentations_are_rejected() {
        let (herdr_workspace, _) = seed_local_terminal(SessionKind::Herdr, 20);
        assert!(!herdr_workspace.snapshot().supports_tmux_image_paste());
        assert!(
            herdr_workspace
                .paste_tmux_image(20, b"\x89PNG".to_vec())
                .is_err()
        );
        herdr_workspace.close();

        let (zellij_workspace, _) = seed_local_terminal(SessionKind::Zellij, 21);
        assert!(!zellij_workspace.snapshot().supports_tmux_image_paste());
        assert!(
            zellij_workspace
                .paste_tmux_image(21, b"\x89PNG".to_vec())
                .is_err()
        );
        zellij_workspace.close();

        let (tmux_workspace, _) = seed_local_terminal(SessionKind::Tmux, 22);
        assert!(tmux_workspace.paste_tmux_image(22, Vec::new()).is_err());
        let stale = tmux_workspace
            .paste_tmux_image(999, b"\x89PNG".to_vec())
            .expect_err("stale presentation must fail");
        assert!(stale.is_stale_input());
        tmux_workspace.close();
    }

    #[test]
    fn closing_scene_cancels_in_flight_image_upload() {
        let (workspace, refresh) = seed_local_terminal(SessionKind::Tmux, 23);
        let gate = Arc::new(Gate::default());
        let observed_cancelled = Arc::new(Mutex::new(false));
        let gate_worker = Arc::clone(&gate);
        let cancelled_worker = Arc::clone(&observed_cancelled);

        workspace
            .paste_tmux_image_with_hooks(
                23,
                || Ok(Some(b"\x89PNGclose".to_vec())),
                move |_target, _bytes, cancellation| {
                    gate_worker.enter_and_wait();
                    *cancelled_worker.lock().expect("cancelled") = cancellation.is_cancelled();
                    Ok("/home/dev/.ghosthub/paste-images/paste-close.png".to_owned())
                },
                |_scene, _path| {
                    panic!("closed scene must never deliver staged path");
                },
            )
            .expect("start paste");

        gate.wait_entered();
        workspace.close();
        gate.release();
        refresh.join_all();
        assert!(*observed_cancelled.lock().expect("cancelled"));
    }

    #[cfg(unix)]
    #[test]
    fn worker_delivery_sends_staged_path_through_real_terminal_pty() {
        let (workspace, refresh) = seed_local_terminal(SessionKind::Tmux, 30);
        let identity = session::SessionIdentity::new(500, "$1", 1_700_000_000);
        let plan = session::AttachPlan::attach_only("/bin/cat", Vec::new(), "agent", identity);
        let worker =
            terminal::TerminalWorker::attach(&plan, GridSize::new(120, 10).expect("valid grid"))
                .expect("attach cat worker");
        let surface = worker.surface_handle();
        workspace
            .scene
            .worker
            .lock()
            .expect("worker")
            .publish(worker);

        let expected = "/home/dev/.ghosthub/paste-images/paste-live-pty.png";
        workspace
            .paste_tmux_image_with_hooks(
                30,
                || Ok(Some(b"\x89PNGpty".to_vec())),
                move |_target, _bytes, _cancellation| Ok(expected.to_owned()),
                deliver_pasted_path_to_worker,
            )
            .expect("start pty paste");
        refresh.join_all();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut saw_path = false;
        while std::time::Instant::now() < deadline {
            let frame = surface.load();
            let mut text = String::new();
            for row_index in 0..frame.size().rows() {
                for cell in frame.row(row_index) {
                    text.push_str(cell.text());
                }
                text.push('\n');
            }
            if text.contains(expected) {
                saw_path = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        workspace.close();
        assert!(saw_path, "staged path should reach the live PTY surface");
    }
}
