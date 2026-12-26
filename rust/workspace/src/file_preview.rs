//! Terminal link routing (`model::link_policy::decide`) and background file
//! preview fetching into per-preview private `0700` folders.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

use host::{
    CancellationToken, DEFAULT_MAXIMUM_FILE_BYTES, FilePreviewFailure, FilePreviewFailureReason,
    LocalEndpoint, PreviewCache, PreviewCacheEntry, PreviewWorkingDirectory, TerminalGridPoint,
    TmuxPreviewClient,
};
use model::link_policy::{FileTarget, LinkDecision, LinkHost, LinkKind, Refusal, decide};

use super::{
    AttachRequest, AttachTarget, RemoteSessionIdentity, Runtime, RuntimeHost, RuntimeRemoteHost,
    Workspace, WorkspaceContent,
};

/// Result of routing one terminal link click through the shared link policy.
#[derive(Debug)]
pub enum TerminalLinkAction {
    /// Open this validated URL externally (browser / mail client / local handler).
    OpenExternally(String),
    /// Fetch and display this file from the session's own host in a native viewer.
    Preview(TerminalFilePreview),
    /// Refuse the click without opening anything externally or touching local files.
    Refused(Refusal),
}

/// Current state of one file preview transfer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TerminalFilePreviewState {
    Loading,
    Ready {
        path: PathBuf,
        candidate: String,
        byte_count: u64,
    },
    Failed(String),
}

struct PreviewSlot {
    state: TerminalFilePreviewState,
    cache_entry: Option<PreviewCacheEntry>,
    active_folder: Option<PathBuf>,
    closed: bool,
    worker_finished: bool,
}

struct PreviewHandleInner {
    title: String,
    subtitle: String,
    host_name: String,
    display_path: String,
    cancellation: CancellationToken,
    slot: Mutex<PreviewSlot>,
    settled: Condvar,
}

/// Single-owner handle to one native file preview. Dropping it cancels any
/// in-flight fetch and deletes its private `0700` cache folder.
pub struct TerminalFilePreview {
    inner: Arc<PreviewHandleInner>,
}

impl std::fmt::Debug for TerminalFilePreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalFilePreview")
            .field("title", &self.inner.title)
            .field("subtitle", &self.inner.subtitle)
            .field("state", &self.state())
            .finish()
    }
}

impl TerminalFilePreview {
    /// Short filename suitable for a window title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.inner.title
    }

    /// Host-qualified path suitable for a subtitle.
    #[must_use]
    pub fn subtitle(&self) -> &str {
        &self.inner.subtitle
    }

    #[must_use]
    pub fn host_name(&self) -> &str {
        &self.inner.host_name
    }

    #[must_use]
    pub fn display_path(&self) -> &str {
        &self.inner.display_path
    }

    #[must_use]
    pub fn state(&self) -> TerminalFilePreviewState {
        self.inner
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .clone()
    }

    /// Blocks until the preview leaves `Loading` or `timeout` elapses.
    #[must_use]
    pub fn wait_until_settled(&self, timeout: Duration) -> Option<TerminalFilePreviewState> {
        let guard = self
            .inner
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (guard, _) = self
            .inner
            .settled
            .wait_timeout_while(guard, timeout, |slot| {
                matches!(slot.state, TerminalFilePreviewState::Loading) && !slot.closed
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (!matches!(guard.state, TerminalFilePreviewState::Loading)).then(|| guard.state.clone())
    }

    /// Cancels any in-flight transfer and deletes the private preview folder.
    pub fn close(&self) {
        self.inner.cancellation.cancel();
        let (entry_to_drop, folder_to_remove) = {
            let mut slot = self
                .inner
                .slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.closed = true;
            self.inner.settled.notify_all();
            (slot.cache_entry.take(), slot.active_folder.take())
        };
        drop(entry_to_drop);
        if let Some(folder) = folder_to_remove {
            let _ignored = std::fs::remove_dir_all(&folder);
        }
    }

    fn new(
        title: String,
        subtitle: String,
        host_name: String,
        display_path: String,
    ) -> (Self, Arc<PreviewHandleInner>) {
        let inner = Arc::new(PreviewHandleInner {
            title,
            subtitle,
            host_name,
            display_path,
            cancellation: CancellationToken::new(),
            slot: Mutex::new(PreviewSlot {
                state: TerminalFilePreviewState::Loading,
                cache_entry: None,
                active_folder: None,
                closed: false,
                worker_finished: false,
            }),
            settled: Condvar::new(),
        });
        (
            Self {
                inner: Arc::clone(&inner),
            },
            inner,
        )
    }
}

impl Drop for TerminalFilePreview {
    fn drop(&mut self) {
        self.close();
    }
}

enum PreviewSource {
    Local {
        host: RuntimeHost,
        endpoint: LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
        host_name: String,
        working_directory: PreviewWorkingDirectory,
    },
    Remote {
        host: RuntimeRemoteHost,
        lease: host::SshLease,
        host_name: String,
        working_directory: PreviewWorkingDirectory,
    },
}

impl PreviewSource {
    fn link_host(&self) -> LinkHost {
        match self {
            Self::Local {
                endpoint: LocalEndpoint::Native,
                ..
            } => LinkHost::Local,
            // WSL runs a separate Linux guest namespace and shares SSH's
            // clipboard/paste trust posture: only http, https, and mailto open
            // externally on Windows, and file targets resolve inside the pinned
            // WSL distro rather than against Windows-local paths.
            Self::Local {
                endpoint: LocalEndpoint::Wsl { .. },
                ..
            }
            | Self::Remote { .. } => LinkHost::Remote,
        }
    }

    fn host_name(&self) -> &str {
        match self {
            Self::Local { host_name, .. } | Self::Remote { host_name, .. } => host_name,
        }
    }
}

impl Workspace {
    /// Route a Ctrl-clicked terminal link for `presentation_id` through
    /// `model::link_policy::decide` for that attachment's host.
    ///
    /// Remote sessions may open only `http`, `https`, and `mailto` externally.
    /// File targets never resolve against local files; they fetch read-only
    /// from the session's host into a private `0700` folder deleted when the
    /// returned [`TerminalFilePreview`] closes.
    #[must_use]
    pub fn route_terminal_link(
        &self,
        presentation_id: u64,
        input: &str,
        kind: LinkKind,
        clicked_cell: Option<TerminalGridPoint>,
    ) -> TerminalLinkAction {
        self.route_terminal_link_with_limit(
            presentation_id,
            input,
            kind,
            clicked_cell,
            DEFAULT_MAXIMUM_FILE_BYTES,
        )
    }

    /// Link policy host classification for `presentation_id`, used for hover
    /// affordances without starting a preview transfer.
    #[must_use]
    pub fn link_host_for_presentation(&self, presentation_id: u64) -> Option<LinkHost> {
        if self.scene.closed.load(Ordering::Acquire) {
            return None;
        }
        self.capture_preview_source(presentation_id)
            .map(|source| source.link_host())
    }

    pub(crate) fn route_terminal_link_with_limit(
        &self,
        presentation_id: u64,
        input: &str,
        kind: LinkKind,
        clicked_cell: Option<TerminalGridPoint>,
        maximum_file_bytes: u64,
    ) -> TerminalLinkAction {
        if self.scene.closed.load(Ordering::Acquire) {
            return TerminalLinkAction::Refused(Refusal::Invalid);
        }
        let Some(source) = self.capture_preview_source(presentation_id) else {
            return TerminalLinkAction::Refused(Refusal::Invalid);
        };
        match decide(input, kind, source.link_host()) {
            LinkDecision::OpenExternally(url) => TerminalLinkAction::OpenExternally(url),
            LinkDecision::Refuse(refusal) => TerminalLinkAction::Refused(refusal),
            LinkDecision::Preview(target) => TerminalLinkAction::Preview(self.start_file_preview(
                target,
                source,
                clicked_cell,
                maximum_file_bytes,
            )),
        }
    }

    fn capture_preview_source(&self, presentation_id: u64) -> Option<PreviewSource> {
        if let Some((host_id, endpoint, host, lease)) =
            crate::rex::preview_source(&self.scene, presentation_id)
        {
            let host_name = host_display_name(&self.scene.runtime, &host_id, &endpoint);
            return Some(PreviewSource::Remote {
                host,
                lease,
                host_name,
                working_directory: PreviewWorkingDirectory::Unavailable,
            });
        }

        if let Some(target) = crate::herdr_tab::preview_source(&self.scene, presentation_id) {
            return Some(match target {
                crate::herdr_tab::PreviewTarget::Local {
                    host,
                    endpoint,
                    runtime,
                } => {
                    let host_name = match &endpoint {
                        LocalEndpoint::Native => "Local".to_owned(),
                        LocalEndpoint::Wsl { distro } => format!("WSL ({distro})"),
                    };
                    PreviewSource::Local {
                        host,
                        endpoint,
                        runtime,
                        host_name,
                        working_directory: PreviewWorkingDirectory::Unavailable,
                    }
                }
                crate::herdr_tab::PreviewTarget::Remote {
                    host_id,
                    endpoint,
                    host,
                    lease,
                } => {
                    let host_name = host_display_name(&self.scene.runtime, &host_id, &endpoint);
                    PreviewSource::Remote {
                        host,
                        lease,
                        host_name,
                        working_directory: PreviewWorkingDirectory::Unavailable,
                    }
                }
            });
        }

        if let Some(remote) = self.capture_remote_preview_source(presentation_id) {
            return Some(remote);
        }

        self.capture_local_preview_source(presentation_id)
    }

    fn capture_remote_preview_source(&self, presentation_id: u64) -> Option<PreviewSource> {
        let remote_active = self
            .scene
            .remote_active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = remote_active
            .as_ref()
            .filter(|active| active.presentation_id == presentation_id)?;
        let host_id = active.key.host_id.clone();
        let endpoint = active.key.endpoint.clone();
        let route_identity = active.key.route_identity.clone();
        let session_identity = active.key.session_identity.clone();
        let retained_host = active.host.clone();
        let lease = active.lease.clone();
        let attached_client = active.attached_tmux_client.clone();
        drop(remote_active);

        let (host, tmux_binary) = {
            let entries = self
                .scene
                .runtime
                .remote_hosts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let context = entries
                .get(&host_id)
                .and_then(|entry| entry.context.as_ref())
                .filter(|context| context.snapshot.route_identity() == route_identity);
            let host = retained_host.or_else(|| context.map(|ctx| ctx.host.clone()))?;
            let tmux_binary = context
                .and_then(|ctx| ctx.snapshot.tmux_binary().map(str::to_owned))
                .or_else(|| {
                    let configured = host.config_tmux_binary();
                    (!configured.is_empty()).then(|| configured.to_owned())
                });
            (host, tmux_binary)
        };

        let host_name = host_display_name(&self.scene.runtime, &host_id, &endpoint);
        let working_directory =
            remote_working_directory(&session_identity, attached_client, tmux_binary, &host);

        Some(PreviewSource::Remote {
            host,
            lease,
            host_name,
            working_directory,
        })
    }

    fn capture_local_preview_source(&self, presentation_id: u64) -> Option<PreviewSource> {
        let navigation = crate::scene::lock_live_navigation(&self.scene).ok()?;
        let attachment = self
            .scene
            .attachment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = self
            .scene
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let WorkspaceContent::Terminal {
            host_id,
            endpoint,
            session,
            kind,
            presentation_id: active_id,
            ..
        } = &*state
        else {
            return None;
        };
        if *active_id != presentation_id {
            return None;
        }
        let request = attachment.active()?.request.clone();
        if request.host_id != *host_id
            || request.endpoint.name() != endpoint.as_str()
            || request.name != *session
            || request.target.kind() != *kind
        {
            return None;
        }
        drop(state);
        drop(attachment);
        drop(navigation);

        let host_name = match &request.endpoint {
            LocalEndpoint::Native => "Local".to_owned(),
            LocalEndpoint::Wsl { distro } => format!("WSL ({distro})"),
        };
        let working_directory = local_working_directory(&request);
        Some(PreviewSource::Local {
            host: request.host,
            endpoint: request.endpoint,
            runtime: request.runtime,
            host_name,
            working_directory,
        })
    }

    fn start_file_preview(
        &self,
        target: FileTarget,
        source: PreviewSource,
        clicked_cell: Option<TerminalGridPoint>,
        maximum_file_bytes: u64,
    ) -> TerminalFilePreview {
        let display_path = target.display_path();
        let title = file_title(&display_path);
        let host_name = source.host_name().to_owned();
        let subtitle = format!("{host_name}: {display_path}");
        let (preview, inner) =
            TerminalFilePreview::new(title, subtitle, host_name.clone(), display_path.clone());

        let cache = PreviewCache::new(preview_cache_root(&self.scene.runtime));
        let should_sweep = !self
            .scene
            .runtime
            .preview_cache_swept
            .swap(true, Ordering::AcqRel);
        let worker_inner = Arc::clone(&inner);
        if let Err(error) = self.scene.runtime.refresh_runtime.spawn(
            "ghosthub-file-preview",
            Box::new(move || {
                if should_sweep {
                    cache.sweep(SystemTime::now());
                }
                run_file_preview_fetch(
                    &worker_inner,
                    &cache,
                    &target,
                    source,
                    clicked_cell,
                    maximum_file_bytes,
                );
            }),
        ) {
            {
                let mut slot = inner
                    .slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                slot.worker_finished = true;
                inner.settled.notify_all();
            }
            finish_failed(
                &inner,
                FilePreviewFailure::new(
                    FilePreviewFailureReason::Connection(error.to_string()),
                    display_path,
                    host_name,
                )
                .to_string(),
            );
        }
        preview
    }
}

struct PreviewWorkerGuard<'a> {
    inner: &'a Arc<PreviewHandleInner>,
    folder: Option<PathBuf>,
}

impl Drop for PreviewWorkerGuard<'_> {
    fn drop(&mut self) {
        let (closed, entry_to_drop) = {
            let mut slot = self
                .inner
                .slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.worker_finished = true;
            let entry = if slot.closed {
                slot.active_folder = None;
                slot.cache_entry.take()
            } else {
                None
            };
            self.inner.settled.notify_all();
            (slot.closed, entry)
        };
        drop(entry_to_drop);
        if closed && let Some(folder) = self.folder.take() {
            let _ignored = std::fs::remove_dir_all(&folder);
        }
    }
}

fn run_file_preview_fetch(
    inner: &Arc<PreviewHandleInner>,
    cache: &PreviewCache,
    target: &FileTarget,
    source: PreviewSource,
    clicked_cell: Option<TerminalGridPoint>,
    maximum_file_bytes: u64,
) {
    let mut worker_guard = PreviewWorkerGuard {
        inner,
        folder: None,
    };
    if inner.cancellation.is_cancelled() {
        return;
    }
    let (entry, file) = match cache.make_entry() {
        Ok(pair) => pair,
        Err(reason) => {
            finish_failed(
                inner,
                FilePreviewFailure::new(reason, target.display_path(), source.host_name())
                    .to_string(),
            );
            return;
        }
    };
    let folder = entry.folder().to_path_buf();
    {
        let mut slot = inner
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.closed || inner.cancellation.is_cancelled() {
            drop(slot);
            drop(file);
            drop(entry);
            return;
        }
        slot.active_folder = Some(folder.clone());
        slot.cache_entry = Some(entry);
    }
    worker_guard.folder = Some(folder.clone());

    let fetch_result = match source {
        PreviewSource::Local {
            host,
            endpoint,
            runtime,
            host_name,
            working_directory,
        } => host.fetch_preview_file(
            &endpoint,
            &runtime,
            target,
            &working_directory,
            clicked_cell,
            &host_name,
            file,
            maximum_file_bytes,
            &inner.cancellation,
        ),
        PreviewSource::Remote {
            host,
            lease,
            host_name,
            working_directory,
        } => host.fetch_preview_file(
            &lease,
            target,
            &working_directory,
            clicked_cell,
            &host_name,
            file,
            maximum_file_bytes,
            &inner.cancellation,
        ),
    };
    // `file` was moved into `fetch_preview_file` and dropped before returning,
    // so renaming or deleting the cache entry works on Windows as well as Unix.
    match fetch_result {
        Ok(fetched) => publish_fetched_preview(inner, fetched),
        Err(failure) => {
            let entry = {
                let mut slot = inner
                    .slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                slot.active_folder = None;
                slot.cache_entry.take()
            };
            drop(entry);
            let _ignored = std::fs::remove_dir_all(&folder);
            if matches!(failure.reason, FilePreviewFailureReason::Cancelled) {
                return;
            }
            finish_failed(inner, failure.to_string());
        }
    }
}

fn publish_fetched_preview(inner: &Arc<PreviewHandleInner>, fetched: host::FetchedPreviewFile) {
    let entry = {
        let mut slot = inner
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.closed || inner.cancellation.is_cancelled() {
            return;
        }
        slot.cache_entry.take()
    };
    let Some(mut entry) = entry else {
        return;
    };
    match entry.finish(&fetched.candidate) {
        Ok(path) => {
            let mut slot = inner
                .slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.closed || inner.cancellation.is_cancelled() {
                drop(slot);
                drop(entry);
                return;
            }
            slot.state = TerminalFilePreviewState::Ready {
                path,
                candidate: fetched.candidate,
                byte_count: fetched.byte_count,
            };
            slot.cache_entry = Some(entry);
            inner.settled.notify_all();
        }
        Err(reason) => {
            drop(entry);
            let mut slot = inner
                .slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.active_folder = None;
            drop(slot);
            finish_failed(
                inner,
                FilePreviewFailure::new(
                    reason,
                    inner.display_path.clone(),
                    inner.host_name.clone(),
                )
                .to_string(),
            );
        }
    }
}

fn finish_failed(inner: &PreviewHandleInner, message: String) {
    let mut slot = inner
        .slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot.closed {
        return;
    }
    slot.state = TerminalFilePreviewState::Failed(message);
    inner.settled.notify_all();
}

fn host_display_name(runtime: &Runtime, host_id: &str, fallback: &str) -> String {
    runtime
        .hosts
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|host| host.id() == host_id)
        .map_or_else(|| fallback.to_owned(), |host| host.name().to_owned())
}

fn preview_cache_root(runtime: &Runtime) -> PathBuf {
    let state_root = runtime
        .settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|settings| Path::new(&settings.roots.state).join("previews"));
    state_root.unwrap_or_else(|| {
        std::env::temp_dir().join(format!("ghosthub-previews-{}", std::process::id()))
    })
}

fn file_title(display_path: &str) -> String {
    let trimmed = display_path.trim_end_matches('/');
    let component = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if component.is_empty() {
        display_path.to_owned()
    } else {
        component.to_owned()
    }
}

fn remote_working_directory(
    session_identity: &RemoteSessionIdentity,
    attached_client: Option<session::AttachedTmuxClient>,
    tmux_binary: Option<String>,
    host: &RuntimeRemoteHost,
) -> PreviewWorkingDirectory {
    let socket_name = match session_identity {
        RemoteSessionIdentity::Tmux(_) => None,
        RemoteSessionIdentity::KwtTmux(_) => Some("kwt".to_owned()),
        RemoteSessionIdentity::ProtectedWorktree { selection, .. } => {
            selection.tmux_socket_name().map(str::to_owned)
        }
        RemoteSessionIdentity::Herdr { .. }
        | RemoteSessionIdentity::HerdrCore(_)
        | RemoteSessionIdentity::Zellij(_) => {
            return PreviewWorkingDirectory::Unavailable;
        }
    };
    let Some(tmux_path) = tmux_binary else {
        return PreviewWorkingDirectory::Unavailable;
    };
    let Some(attached) = attached_client else {
        return PreviewWorkingDirectory::Unavailable;
    };
    let (session, Some(client)) = attached.into_parts() else {
        return PreviewWorkingDirectory::Unavailable;
    };
    let tmux_tmpdir = if socket_name.is_none() {
        host.socket_directory().map(str::to_owned)
    } else {
        None
    };
    PreviewWorkingDirectory::TmuxClient(TmuxPreviewClient {
        tmux_path,
        socket_name,
        tmux_tmpdir,
        client_tty: client.client_tty().to_owned(),
        server_pid: session.server_pid(),
        session_id: session.session_id().to_owned(),
    })
}

fn local_working_directory(request: &AttachRequest) -> PreviewWorkingDirectory {
    let socket_name = match &request.target {
        AttachTarget::Tmux(_) | AttachTarget::DiscoveredWorktree { .. } => None,
        AttachTarget::Worktree {
            tmux_socket_name, ..
        }
        | AttachTarget::DirectoryWorkspace {
            tmux_socket_name, ..
        } => tmux_socket_name.clone(),
        AttachTarget::ProtectedWorktree {
            tmux_socket_name, ..
        } => Some(tmux_socket_name.clone()),
        AttachTarget::Herdr { .. }
        | AttachTarget::HerdrCore { .. }
        | AttachTarget::Zellij { .. } => {
            return PreviewWorkingDirectory::Unavailable;
        }
    };
    let Some(attached) = request.attached_tmux_client.clone() else {
        return PreviewWorkingDirectory::Unavailable;
    };
    let (session, Some(client)) = attached.into_parts() else {
        return PreviewWorkingDirectory::Unavailable;
    };
    let tmux_tmpdir = if socket_name.is_none() {
        request.host.socket_directory().map(str::to_owned)
    } else {
        None
    };
    PreviewWorkingDirectory::TmuxClient(TmuxPreviewClient {
        tmux_path: request.host.tmux_binary().to_owned(),
        socket_name,
        tmux_tmpdir,
        client_tty: client.client_tty().to_owned(),
        server_pid: session.server_pid(),
        session_id: session.session_id().to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::sync::Mutex;

    use super::*;
    use crate::{
        ActiveAttachment, AttachTerm, RefreshRuntime, RemoteActive, RemotePresentationKey,
        SessionKind, SessionSelection, SystemLocalDiscovery, ThreadRefreshRuntime,
    };
    use surface::{GridSize, SurfaceFrame, SurfaceStore};

    #[derive(Default)]
    struct RecordingRunner {
        calls: Mutex<Vec<(OsString, Vec<OsString>)>>,
        status: i32,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    }

    impl host::CommandRunner for RecordingRunner {
        fn run(
            &self,
            program: &OsStr,
            args: &[OsString],
            _cancellation: &CancellationToken,
            _timeout: Duration,
        ) -> io::Result<host::CommandOutput> {
            self.calls
                .lock()
                .expect("calls")
                .push((program.to_owned(), args.to_vec()));
            Ok(host::CommandOutput {
                status: self.status,
                stdout: self.stdout.clone(),
                stderr: self.stderr.clone(),
            })
        }
    }

    fn seed_remote_workspace<R: host::CommandRunner + 'static>(
        presentation_id: u64,
        runner: Arc<R>,
    ) -> Workspace {
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            Arc::new(ThreadRefreshRuntime) as Arc<dyn RefreshRuntime>,
        );
        let surface = Arc::new(SurfaceStore::new(SurfaceFrame::blank(
            0,
            GridSize::new(80, 24).expect("valid grid"),
        )));
        *workspace.scene.state.write().expect("state") = WorkspaceContent::Terminal {
            host_id: "ssh:host-a".to_owned(),
            endpoint: "host-a.example".to_owned(),
            session: "work".to_owned(),
            kind: SessionKind::Tmux,
            presentation_id,
            surface,
        };
        let config = host::RemoteTmuxConfig::new(
            "ssh:host-a",
            "host-a",
            host::SshTarget::new("host-a.example", Some("user-a".to_owned()), None)
                .expect("target"),
            "/usr/bin/tmux",
            None,
        )
        .expect("remote config");
        let exe = std::env::current_exe().expect("test executable");
        let controller = host::KwtSshExecutable::from_absolute(&exe).expect("controller");
        let ssh = host::SshExecutable::from_absolute(&exe).expect("ssh");
        let remote_host = host::RemoteTmuxHost::new(
            config,
            &controller,
            &ssh,
            &std::env::temp_dir(),
            runner as crate::SharedCommandRunner,
        );
        let identity = session::SessionIdentity::new(42, "$1", 1_700_000_000);
        *workspace.scene.remote_active.lock().expect("remote active") = Some(RemoteActive {
            navigation_generation: 1,
            connection_generation: 1,
            key: RemotePresentationKey {
                host_id: "ssh:host-a".to_owned(),
                endpoint: "host-a.example".to_owned(),
                route_identity: "route-1".to_owned(),
                lease_generation: 1,
                session_identity: RemoteSessionIdentity::Tmux(identity),
            },
            selection: SessionSelection::new("ssh:host-a", "host-a.example", "work"),
            worker_generation: 1,
            host: Some(remote_host),
            lease: host::SshLease::test_live_fixture("route-1", 1),
            presentation_id,
            term: AttachTerm::Xterm256Color,
            retainable: true,
            identity_mismatch_marker: None,
            attached_tmux_client: None,
        });
        workspace
    }

    #[test]
    fn remote_file_link_never_opens_local_file_and_routes_only_through_ssh() {
        let local_secret = tempfile::NamedTempFile::new().expect("temp local file");
        std::fs::write(local_secret.path(), b"local-secret-contents").expect("write local file");
        let normalized = local_secret.path().to_string_lossy().replace('\\', "/");
        let local_uri = format!("file:///{}", normalized.trim_start_matches('/'));

        // Fake SSH runner reports exit 66 (file does not exist on remote host).
        let runner = Arc::new(RecordingRunner {
            calls: Mutex::new(Vec::new()),
            status: 66,
            stdout: Vec::new(),
            stderr: Vec::new(),
        });
        let workspace = seed_remote_workspace(11, Arc::clone(&runner));

        let action = workspace.route_terminal_link(11, &local_uri, LinkKind::Osc8, None);
        let TerminalLinkAction::Preview(preview) = action else {
            panic!("remote file: URI must route to host preview, not external opener");
        };
        let settled = preview
            .wait_until_settled(Duration::from_secs(5))
            .expect("preview settled");

        let TerminalFilePreviewState::Failed(message) = settled else {
            panic!(
                "remote file link must fail when absent on remote instead of reading local file: {settled:?}"
            );
        };
        assert!(
            message.contains("does not exist"),
            "expected not-found remote failure, got: {message}"
        );
        let calls = runner.calls.lock().expect("calls");
        assert_eq!(
            calls.len(),
            1,
            "file preview must execute through the remote SSH runner"
        );
        assert!(
            calls[0].1.iter().any(|arg| arg == "host-a.example"),
            "SSH runner must target the remote host"
        );
        drop(preview);
        workspace.close();
    }

    #[test]
    fn remote_sessions_allow_only_http_https_mailto_and_refuse_other_schemes() {
        let runner = Arc::new(RecordingRunner::default());
        let workspace = seed_remote_workspace(12, Arc::clone(&runner));

        for url in [
            "https://example.com/docs",
            "http://example.com/page",
            "mailto:user-a@example.com",
        ] {
            match workspace.route_terminal_link(12, url, LinkKind::Osc8, None) {
                TerminalLinkAction::OpenExternally(opened) => assert_eq!(opened, url),
                other => panic!("expected external open for {url}, got {other:?}"),
            }
        }

        for blocked in [
            "vscode://file/etc/hosts",
            "ssh://host-b.example/",
            "ftp://host-a.example/a.tar",
        ] {
            match workspace.route_terminal_link(12, blocked, LinkKind::Osc8, None) {
                TerminalLinkAction::Refused(Refusal::Scheme) => {}
                other => panic!("expected scheme refusal for {blocked}, got {other:?}"),
            }
        }

        // Stale presentation ID is always refused.
        assert!(matches!(
            workspace.route_terminal_link(999, "https://example.com/", LinkKind::Osc8, None),
            TerminalLinkAction::Refused(Refusal::Invalid)
        ));
        assert!(
            runner.calls.lock().expect("calls").is_empty(),
            "refused or external links must not invoke SSH"
        );
        workspace.close();
    }

    #[test]
    fn remote_herdr_tab_pane_enforces_link_policy_and_previews_through_its_host() {
        let runner = Arc::new(RecordingRunner {
            calls: Mutex::new(Vec::new()),
            status: 66,
            stdout: Vec::new(),
            stderr: Vec::new(),
        });
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            Arc::new(ThreadRefreshRuntime) as Arc<dyn RefreshRuntime>,
        );
        let config = host::RemoteTmuxConfig::new(
            "ssh:host-a",
            "host-a",
            host::SshTarget::new("host-a.example", Some("user-a".to_owned()), None)
                .expect("target"),
            "/usr/bin/tmux",
            None,
        )
        .expect("remote config");
        let exe = std::env::current_exe().expect("test executable");
        let controller = host::KwtSshExecutable::from_absolute(&exe).expect("controller");
        let ssh = host::SshExecutable::from_absolute(&exe).expect("ssh");
        let remote_host = host::RemoteTmuxHost::new(
            config,
            &controller,
            &ssh,
            &std::env::temp_dir(),
            Arc::clone(&runner) as crate::SharedCommandRunner,
        );
        let snapshot = host::RemoteTmuxSnapshot::test_fixture(
            "host-a.example",
            "route-1",
            1,
            Vec::new(),
            host::HerdrInventory::Unavailable,
            host::ZellijInventory::Unavailable,
        )
        .with_test_lease(host::SshLease::test_live_fixture("route-1", 1));
        crate::herdr_tab::seed_remote_tab_for_test(
            &workspace.scene,
            "ssh:host-a",
            "host-a.example",
            remote_host,
            snapshot,
            31,
        );

        assert_eq!(
            workspace.link_host_for_presentation(31),
            Some(LinkHost::Remote)
        );
        assert!(matches!(
            workspace.route_terminal_link(31, "https://example.com/herdr", LinkKind::Osc8, None),
            TerminalLinkAction::OpenExternally(ref url) if url == "https://example.com/herdr"
        ));
        assert!(matches!(
            workspace.route_terminal_link(31, "vscode://file/etc/hosts", LinkKind::Osc8, None),
            TerminalLinkAction::Refused(Refusal::Scheme)
        ));
        assert!(
            runner.calls.lock().expect("calls").is_empty(),
            "external and refused links must not invoke SSH"
        );

        let local_secret = tempfile::NamedTempFile::new().expect("temp local file");
        std::fs::write(local_secret.path(), b"local-secret-contents").expect("write local file");
        let normalized = local_secret.path().to_string_lossy().replace('\\', "/");
        let local_uri = format!("file:///{}", normalized.trim_start_matches('/'));
        let TerminalLinkAction::Preview(preview) =
            workspace.route_terminal_link(31, &local_uri, LinkKind::Osc8, None)
        else {
            panic!("remote Herdr tab file: URI must route to host preview");
        };
        let settled = preview
            .wait_until_settled(Duration::from_secs(5))
            .expect("preview settled");
        let TerminalFilePreviewState::Failed(message) = settled else {
            panic!("expected remote missing-file failure, got {settled:?}");
        };
        assert!(
            message.contains("does not exist"),
            "expected not-found remote failure, got: {message}"
        );
        let calls = runner.calls.lock().expect("calls");
        assert_eq!(
            calls.len(),
            1,
            "Herdr tab file preview must run through its SSH host"
        );
        assert!(
            calls[0].1.iter().any(|arg| arg == "host-a.example"),
            "SSH runner must target the Herdr tab's remote host: {:?}",
            calls[0].1
        );
        drop(preview);
        workspace.close();
    }

    struct WslProbeAndFetchRunner {
        calls: Mutex<Vec<(OsString, Vec<OsString>)>>,
    }

    impl host::CommandRunner for WslProbeAndFetchRunner {
        fn run(
            &self,
            program: &OsStr,
            args: &[OsString],
            _cancellation: &CancellationToken,
            _timeout: Duration,
        ) -> io::Result<host::CommandOutput> {
            self.calls
                .lock()
                .expect("calls")
                .push((program.to_owned(), args.to_vec()));
            if args
                .iter()
                .any(|arg| arg == "/proc/sys/kernel/random/boot_id")
            {
                return Ok(host::CommandOutput {
                    status: 0,
                    stdout: b"Linux version 6.6.0-microsoft-standard-WSL2\n11111111-2222-3333-4444-555555555555\n1 (systemd) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 42\n"
                        .to_vec(),
                    stderr: Vec::new(),
                });
            }
            Ok(host::CommandOutput {
                status: 66,
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        }
    }

    fn seed_wsl_workspace(presentation_id: u64, runner: Arc<WslProbeAndFetchRunner>) -> Workspace {
        let workspace = Workspace::application_with_services(
            config::TerminalAppearance::default(),
            None,
            Arc::new(SystemLocalDiscovery::new()),
            Arc::new(ThreadRefreshRuntime) as Arc<dyn RefreshRuntime>,
        );
        let surface = Arc::new(SurfaceStore::new(SurfaceFrame::blank(
            0,
            GridSize::new(80, 24).expect("valid grid"),
        )));
        *workspace.scene.state.write().expect("state") = WorkspaceContent::Terminal {
            host_id: "wsl".to_owned(),
            endpoint: "Ubuntu".to_owned(),
            session: "work".to_owned(),
            kind: SessionKind::Tmux,
            presentation_id,
            surface,
        };
        let identity = session::SessionIdentity::new(77, "$1", 1_700_000_000);
        let snapshot = host::HostSnapshot::test_fixture(
            "Ubuntu",
            "11111111-2222-3333-4444-555555555555",
            42,
            vec![session::DiscoveredSession::new("work", identity.clone(), 1)],
        );
        let request = AttachRequest {
            host_id: "wsl".to_owned(),
            host: host::LocalHost::wsl(
                host::LocalConfig::with_distro("Ubuntu").expect("wsl config"),
                runner as crate::SharedCommandRunner,
                host::WslExecutable::from_absolute(r"C:\Windows\System32\wsl.exe")
                    .expect("wsl exe"),
            ),
            endpoint: snapshot.endpoint().clone(),
            runtime: snapshot.runtime().clone(),
            target: AttachTarget::Tmux(identity),
            attached_tmux_client: None,
            exact_worktree_attach: false,
            attach_only: false,
            name: "work".to_owned(),
            inventory_generation: 1,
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
        workspace
    }

    #[test]
    fn wsl_sessions_treat_links_as_remote_and_resolve_files_in_wsl_namespace() {
        let runner = Arc::new(WslProbeAndFetchRunner {
            calls: Mutex::new(Vec::new()),
        });
        let workspace = seed_wsl_workspace(21, Arc::clone(&runner));

        assert_eq!(
            workspace.link_host_for_presentation(21),
            Some(LinkHost::Remote)
        );
        assert!(matches!(
            workspace.route_terminal_link(
                21,
                "vscode://file/C:/Windows/win.ini",
                LinkKind::Osc8,
                None
            ),
            TerminalLinkAction::Refused(Refusal::Scheme)
        ));
        assert!(matches!(
            workspace.route_terminal_link(21, "https://example.com/", LinkKind::Osc8, None),
            TerminalLinkAction::OpenExternally(_)
        ));
        // File links in WSL route through wsl.exe --distribution Ubuntu --exec
        // (WSL Linux namespace), never reading Windows-local paths directly.
        let action =
            workspace.route_terminal_link(21, "file:///home/user-a/plot.png", LinkKind::Osc8, None);
        let TerminalLinkAction::Preview(preview) = action else {
            panic!("expected WSL file preview");
        };
        let settled = preview
            .wait_until_settled(Duration::from_secs(5))
            .expect("preview settled");
        let TerminalFilePreviewState::Failed(message) = settled else {
            panic!("expected missing-file WSL failure, got {settled:?}");
        };
        assert!(
            message.contains("does not exist"),
            "expected remote missing-file result, got: {message}"
        );
        let calls = runner.calls.lock().expect("calls");
        let fetch_call = calls
            .iter()
            .find(|(_, args)| args.iter().any(|arg| arg == "/bin/sh"))
            .expect("WSL preview must run the fetch shell command after runtime identity probes");
        assert!(
            fetch_call.0.to_string_lossy().ends_with("wsl.exe"),
            "expected wsl.exe invocation, got {:?}",
            fetch_call.0
        );
        assert!(
            fetch_call
                .1
                .windows(3)
                .any(|w| w[0] == "--distribution" && w[1] == "Ubuntu" && w[2] == "--exec"),
            "WSL fetch must pin --distribution Ubuntu --exec: {:?}",
            fetch_call.1
        );
        drop(preview);
        workspace.close();
    }

    #[test]
    fn local_preview_source_rejects_mismatched_active_attachment() {
        let runner = Arc::new(WslProbeAndFetchRunner {
            calls: Mutex::new(Vec::new()),
        });
        let workspace = seed_wsl_workspace(22, Arc::clone(&runner));

        // Simulate the displayed terminal belonging to another session while
        // the active attachment still references `"work"`.
        if let WorkspaceContent::Terminal { session, .. } =
            &mut *workspace.scene.state.write().expect("state")
        {
            "other".clone_into(session);
        }

        assert_eq!(workspace.link_host_for_presentation(22), None);
        assert!(matches!(
            workspace.route_terminal_link(22, "file:///home/user-a/plot.png", LinkKind::Osc8, None),
            TerminalLinkAction::Refused(Refusal::Invalid)
        ));
        assert!(
            runner.calls.lock().expect("calls").is_empty(),
            "mismatched active attachment must fail closed without invoking host runner"
        );
        workspace.close();
    }

    struct BlockingFetchRunner {
        started: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl host::CommandRunner for BlockingFetchRunner {
        fn run(
            &self,
            _program: &OsStr,
            _args: &[OsString],
            _cancellation: &CancellationToken,
            _timeout: Duration,
        ) -> io::Result<host::CommandOutput> {
            Err(io::Error::other("unexpected non-streaming run"))
        }

        fn run_streaming_stdout(
            &self,
            _program: &OsStr,
            _args: &[OsString],
            cancellation: &CancellationToken,
            _timeout: Duration,
            _stdout_sink: &mut dyn FnMut(&[u8]) -> bool,
        ) -> io::Result<host::StreamingCommandOutput> {
            if let Some(tx) = self.started.lock().expect("started").take() {
                let _ignored = tx.send(());
            }
            if let Some(rx) = self.release.lock().expect("release").take() {
                let _ignored = rx.recv_timeout(Duration::from_secs(10));
            }
            if cancellation.is_cancelled() {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "fetch cancelled",
                ))
            } else {
                Ok(host::StreamingCommandOutput {
                    status: 0,
                    stderr: Vec::new(),
                    stdout_aborted: false,
                })
            }
        }
    }

    #[test]
    fn closing_preview_during_blocked_fetch_cancels_and_removes_cache_folder() {
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let runner = Arc::new(BlockingFetchRunner {
            started: Mutex::new(Some(started_tx)),
            release: Mutex::new(Some(release_rx)),
        });
        let workspace = seed_remote_workspace(25, runner);

        let action =
            workspace.route_terminal_link(25, "file:///tmp/in-flight.png", LinkKind::Osc8, None);
        let TerminalLinkAction::Preview(preview) = action else {
            panic!("expected file preview");
        };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker entered fetch");

        let folder = preview
            .inner
            .slot
            .lock()
            .expect("slot")
            .active_folder
            .clone()
            .expect("unfinished fetch must register its cache folder");
        assert!(folder.is_dir(), "preview folder must exist while blocked");
        assert!(
            folder.join("download").is_file(),
            "download file must exist while blocked"
        );

        preview.close();
        assert!(
            preview.inner.cancellation.is_cancelled(),
            "close must cancel the in-flight fetch"
        );
        #[cfg(unix)]
        assert!(
            !folder.exists(),
            "close must remove the unfinished preview folder immediately on Unix even before the worker unblocks"
        );

        let _ignored = release_tx.send(());
        let guard = preview.inner.slot.lock().expect("slot");
        let (guard, _) = preview
            .inner
            .settled
            .wait_timeout_while(guard, Duration::from_secs(5), |slot| !slot.worker_finished)
            .expect("wait for preview worker");
        assert!(
            guard.worker_finished,
            "preview worker must finish after cancel"
        );
        drop(guard);

        assert!(
            !folder.exists(),
            "preview folder must be removed once the cancelled fetch unwinds"
        );
        drop(preview);
        workspace.close();
    }
}
