//! Local and remote host resolution and session inventory.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub use model::DiagnosticKind as HostErrorKind;

mod agent_hooks;
mod command_process;
pub use agent_hooks::{AgentHookAction, AgentHookStatus, ForeignAgentHook};
pub mod exe_dev;
mod file_preview;
mod find;
mod herdr;
pub mod herdr_core;
mod image_paste;
mod kwt;
mod local;
mod remote;
mod rename;
pub mod rex;
mod saved_sessions;
mod split;
mod ssh;
pub mod t3;
pub mod update;
#[cfg(windows)]
mod windows_system;
mod zellij;

pub use file_preview::{
    DEFAULT_MAXIMUM_FILE_BYTES, FETCH_TIMEOUT, FetchedPreviewFile, FilePreviewFailure,
    FilePreviewFailureReason, MAXIMUM_PREAMBLE_BYTES, PreviewCache, PreviewCacheEntry,
    PreviewHeader, PreviewPayloadReceiver, PreviewWorkingDirectory, STALE_PREVIEW_AGE,
    TerminalGridPoint, TmuxPreviewClient,
};
pub use find::{TmuxFindError, TmuxFindMutation, TmuxFindPane, TmuxFindState};
pub use kwt::{
    KwtBranchCandidate, KwtBundle, KwtConfigTrust, KwtDirectoryEntry, KwtDirectoryListing,
    KwtDirectoryWorkspace, KwtDirectoryWorkspaceOpen, KwtImportedWorkspace, KwtInventory,
    KwtProject, KwtProjectInventory, KwtProjectPathIssue, KwtProtectedWorktreeOpen, KwtPullRequest,
    KwtPullRequestImport, KwtPullRequestImportRequest, KwtPullRequestState, KwtTmuxAttachMode,
    KwtWorktree, KwtWorktreeCreate, KwtWorktreeOpen, KwtWorktreePullRequest, config_trust_command,
    kwt_command_failure_message, local_config_trust_command, normalize_posix_path,
    posix_path_contains,
};
pub use local::{
    AdmissionAttacher, AttachTerm, CreationReceipt, HerdrCoreInventory, HerdrInventory, HostError,
    HostSnapshot, KwtHostSnapshot, LinuxRuntimeIdentity, LiveSessionTarget, LocalConfig,
    LocalEndpoint, LocalExecutable, LocalHost, SystemWslPresence, WslExecutable, WslPresence,
    ZellijInventory,
};
pub use remote::{
    RemoteKwtTarget, RemoteSessionInventory, RemoteTmuxConfig, RemoteTmuxError, RemoteTmuxHost,
    RemoteTmuxServer, RemoteTmuxSnapshot, SshExecutable,
};
pub use saved_sessions::{
    SavedTmuxSession, SavedTmuxSocket, TmuxRestoreEntry, TmuxRestorePane, TmuxRestoreReport,
};
pub use split::PaneSplitDirection;
pub use ssh::{
    KwtSshExecutable, KwtSshLeaseClient, KwtSshResolver, SshError, SshExecutionProjection,
    SshHostKeyDetails, SshLease, SshLeaseEvent, SshLeaseMode, SshLeasePrompt, SshLeaseResult,
    SshPromptDetails, SshPromptKind, SshResolvedTarget, SshRouteOptions, SshRouteSnapshot,
    SshTarget, mux_session_refused,
};

#[derive(Clone, Debug, Eq, PartialEq)]
struct CommandPrefix {
    program: OsString,
    arguments: Vec<OsString>,
    environment: Vec<(OsString, OsString)>,
}

impl CommandPrefix {
    fn new(program: impl Into<OsString>, arguments: Vec<OsString>) -> Self {
        Self {
            program: program.into(),
            arguments,
            environment: Vec::new(),
        }
    }

    fn native(program: impl Into<OsString>) -> Self {
        Self::new(program, Vec::new())
    }

    fn with_env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.environment.push((key.into(), value.into()));
        self
    }

    fn program(&self) -> &OsStr {
        &self.program
    }

    #[cfg(test)]
    fn arguments(&self) -> &[OsString] {
        &self.arguments
    }

    fn environment(&self) -> &[(OsString, OsString)] {
        &self.environment
    }

    fn with_arguments(&self, arguments: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
        let mut resolved = self.arguments.clone();
        resolved.extend(arguments);
        resolved
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandOutput {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamingCommandOutput {
    pub status: i32,
    pub stderr: Vec<u8>,
    pub stdout_aborted: bool,
}

type CancelCallback = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct CancelCallbacks {
    next_id: u64,
    entries: Vec<(u64, CancelCallback)>,
}

#[derive(Default)]
struct CancellationState {
    cancelled: AtomicBool,
    mutex: Mutex<CancelCallbacks>,
    wake: Condvar,
}

impl std::fmt::Debug for CancellationState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancellationState")
            .field("cancelled", &self.cancelled.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

pub(crate) struct CancellationGuard {
    state: Arc<CancellationState>,
    id: u64,
}

impl Drop for CancellationGuard {
    fn drop(&mut self) {
        let mut callbacks = self
            .state
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        callbacks.entries.retain(|(id, _)| *id != self.id);
    }
}

#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<CancellationState>);

impl CancellationToken {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        let pending = {
            let mut callbacks = self
                .0
                .mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.0.cancelled.store(true, Ordering::Release);
            self.0.wake.notify_all();
            std::mem::take(&mut callbacks.entries)
        };
        for (_, callback) in pending {
            callback();
        }
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    /// Registers a one-shot callback invoked when this token cancels (or
    /// immediately if already cancelled). Dropping the returned guard
    /// unregisters the callback if it has not yet fired.
    pub(crate) fn on_cancel(
        &self,
        callback: impl FnOnce() + Send + 'static,
    ) -> Option<CancellationGuard> {
        let mut callbacks = self
            .0
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_cancelled() {
            drop(callbacks);
            callback();
            return None;
        }
        callbacks.next_id = callbacks.next_id.wrapping_add(1);
        let id = callbacks.next_id;
        callbacks.entries.push((id, Box::new(callback)));
        Some(CancellationGuard {
            state: Arc::clone(&self.0),
            id,
        })
    }

    pub(crate) fn run_if_active<T>(&self, operation: impl FnOnce() -> T) -> Option<T> {
        let _guard = self
            .0
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_cancelled() {
            None
        } else {
            Some(operation())
        }
    }

    /// Wait until cancellation or the timeout expires.
    ///
    /// Returns `true` when cancellation woke the wait.
    #[must_use]
    pub fn wait_cancelled(&self, timeout: Duration) -> bool {
        if self.is_cancelled() {
            return true;
        }
        let guard = self
            .0
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _wait = self
            .0
            .wake
            .wait_timeout_while(guard, timeout, |_| !self.is_cancelled())
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.is_cancelled()
    }
}

pub trait CommandRunner: Send + Sync {
    /// Run one executable with exact argv and capture all output.
    ///
    /// # Errors
    ///
    /// Returns the platform spawn or wait error.
    fn run(
        &self,
        program: &OsStr,
        args: &[OsString],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> io::Result<CommandOutput>;

    /// Run one executable with exact argv and explicit process environment overrides.
    ///
    /// # Errors
    ///
    /// Returns the platform spawn or wait error.
    fn run_with_env(
        &self,
        program: &OsStr,
        args: &[OsString],
        environment: &[(OsString, OsString)],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> io::Result<CommandOutput> {
        let _ = environment;
        self.run(program, args, cancellation, timeout)
    }

    /// Run one executable with exact argv and finite binary standard input.
    ///
    /// Implementations that do not support input may retain the default for
    /// empty payloads. KWT helper installation is the only production caller
    /// that currently requires a non-empty payload.
    ///
    /// # Errors
    ///
    /// Returns the platform spawn, input, or wait error. The default rejects
    /// non-empty input as unsupported.
    fn run_with_input(
        &self,
        program: &OsStr,
        args: &[OsString],
        input: &[u8],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> io::Result<CommandOutput> {
        if input.is_empty() {
            self.run(program, args, cancellation, timeout)
        } else {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "command runner does not accept standard input",
            ))
        }
    }

    /// Run one executable with exact argv and stream standard output chunks
    /// directly to `stdout_sink` without buffering the whole stream in memory.
    /// Returning `false` from `stdout_sink` stops the transfer and terminates
    /// the command immediately.
    ///
    /// # Errors
    ///
    /// Returns the platform spawn, timeout, cancellation, or wait error.
    fn run_streaming_stdout(
        &self,
        program: &OsStr,
        args: &[OsString],
        cancellation: &CancellationToken,
        timeout: Duration,
        stdout_sink: &mut dyn FnMut(&[u8]) -> bool,
    ) -> io::Result<StreamingCommandOutput> {
        let output = self.run(program, args, cancellation, timeout)?;
        let stdout_aborted = !output.stdout.is_empty() && !stdout_sink(&output.stdout);
        Ok(StreamingCommandOutput {
            status: output.status,
            stderr: output.stderr,
            stdout_aborted,
        })
    }
}

impl<R: CommandRunner + ?Sized> CommandRunner for Arc<R> {
    fn run(
        &self,
        program: &OsStr,
        args: &[OsString],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> io::Result<CommandOutput> {
        (**self).run(program, args, cancellation, timeout)
    }

    fn run_with_env(
        &self,
        program: &OsStr,
        args: &[OsString],
        environment: &[(OsString, OsString)],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> io::Result<CommandOutput> {
        (**self).run_with_env(program, args, environment, cancellation, timeout)
    }

    fn run_with_input(
        &self,
        program: &OsStr,
        args: &[OsString],
        input: &[u8],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> io::Result<CommandOutput> {
        (**self).run_with_input(program, args, input, cancellation, timeout)
    }

    fn run_streaming_stdout(
        &self,
        program: &OsStr,
        args: &[OsString],
        cancellation: &CancellationToken,
        timeout: Duration,
        stdout_sink: &mut dyn FnMut(&[u8]) -> bool,
    ) -> io::Result<StreamingCommandOutput> {
        (**self).run_streaming_stdout(program, args, cancellation, timeout, stdout_sink)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StdCommandRunner;

const OUTPUT_CHUNK_BYTES: usize = 16 * 1024;
const OUTPUT_CHANNEL_DEPTH: usize = 16;
const MAX_CAPTURE_BYTES: usize = 8 * 1024 * 1024;
const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
enum OutputStream {
    Stdout,
    Stderr,
}

enum ReaderEvent {
    Chunk(OutputStream, Vec<u8>),
    Done(OutputStream, io::Result<()>),
}

#[derive(Default)]
struct CapturedOutput {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_done: bool,
    stderr_done: bool,
    reader_error: Option<io::Error>,
}

impl CommandRunner for StdCommandRunner {
    fn run(
        &self,
        program: &OsStr,
        args: &[OsString],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> io::Result<CommandOutput> {
        run_command(
            Command::new(program),
            args,
            &[],
            None,
            cancellation,
            timeout,
        )
    }

    fn run_with_env(
        &self,
        program: &OsStr,
        args: &[OsString],
        environment: &[(OsString, OsString)],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> io::Result<CommandOutput> {
        run_command(
            Command::new(program),
            args,
            environment,
            None,
            cancellation,
            timeout,
        )
    }

    fn run_with_input(
        &self,
        program: &OsStr,
        args: &[OsString],
        input: &[u8],
        cancellation: &CancellationToken,
        timeout: Duration,
    ) -> io::Result<CommandOutput> {
        run_command(
            Command::new(program),
            args,
            &[],
            Some(input),
            cancellation,
            timeout,
        )
    }

    fn run_streaming_stdout(
        &self,
        program: &OsStr,
        args: &[OsString],
        cancellation: &CancellationToken,
        timeout: Duration,
        stdout_sink: &mut dyn FnMut(&[u8]) -> bool,
    ) -> io::Result<StreamingCommandOutput> {
        run_command_streaming_stdout(
            Command::new(program),
            args,
            cancellation,
            timeout,
            MAX_CAPTURE_BYTES,
            stdout_sink,
        )
    }
}

#[allow(clippy::too_many_lines)]
fn run_command_streaming_stdout(
    mut command: Command,
    args: &[OsString],
    cancellation: &CancellationToken,
    timeout: Duration,
    max_capture_bytes: usize,
    stdout_sink: &mut dyn FnMut(&[u8]) -> bool,
) -> io::Result<StreamingCommandOutput> {
    command_process::prepare(&mut command);
    command.stdin(Stdio::null());
    let mut child = command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut containment = match command_process::CommandContainment::attach(&mut child) {
        Ok(containment) => containment,
        Err(error) => {
            let _ignored = child.kill();
            let _ignored = child.wait();
            return Err(error);
        }
    };
    let stdout = child.stdout.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "child stdout was not captured")
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "child stderr was not captured")
    })?;
    let (sender, receiver) = sync_channel(OUTPUT_CHANNEL_DEPTH);
    let stdout = spawn_reader(stdout, OutputStream::Stdout, sender.clone());
    let stderr = spawn_reader(stderr, OutputStream::Stderr, sender);
    let mut captured = CapturedOutput::default();
    let mut stdout_aborted = false;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match drain_streaming(
            &receiver,
            &mut captured,
            cancellation,
            deadline,
            max_capture_bytes,
            stdout_sink,
        ) {
            Ok(true) => {}
            Ok(false) => {
                terminate_command(&mut child, &mut containment);
                finish_or_detach_streaming_readers(
                    receiver,
                    &mut captured,
                    Instant::now() + OUTPUT_DRAIN_TIMEOUT,
                    stdout,
                    stderr,
                );
                return Ok(StreamingCommandOutput {
                    status: -1,
                    stderr: captured.stderr,
                    stdout_aborted: true,
                });
            }
            Err(error) => {
                terminate_command(&mut child, &mut containment);
                finish_or_detach_streaming_readers(
                    receiver,
                    &mut captured,
                    Instant::now() + OUTPUT_DRAIN_TIMEOUT,
                    stdout,
                    stderr,
                );
                return Err(error);
            }
        }
        if cancellation.is_cancelled() {
            terminate_command(&mut child, &mut containment);
            finish_or_detach_streaming_readers(
                receiver,
                &mut captured,
                Instant::now() + OUTPUT_DRAIN_TIMEOUT,
                stdout,
                stderr,
            );
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "command cancelled",
            ));
        }
        if Instant::now() >= deadline {
            terminate_command(&mut child, &mut containment);
            finish_or_detach_streaming_readers(
                receiver,
                &mut captured,
                Instant::now() + OUTPUT_DRAIN_TIMEOUT,
                stdout,
                stderr,
            );
            return Err(io::Error::new(io::ErrorKind::TimedOut, "command timed out"));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                terminate_command(&mut child, &mut containment);
                finish_or_detach_streaming_readers(
                    receiver,
                    &mut captured,
                    Instant::now() + OUTPUT_DRAIN_TIMEOUT,
                    stdout,
                    stderr,
                );
                return Err(error);
            }
        }
        thread::sleep(Duration::from_millis(10));
    };
    containment.terminate();
    match finish_streaming_readers(
        &receiver,
        &mut captured,
        cancellation,
        Instant::now() + OUTPUT_DRAIN_TIMEOUT,
        max_capture_bytes,
        stdout_sink,
    ) {
        Ok(true) => {}
        Ok(false) => {
            stdout_aborted = true;
        }
        Err(error) => {
            drop(receiver);
            drop(stdout);
            drop(stderr);
            return Err(error);
        }
    }
    join_readers(stdout, stderr)?;
    if !stdout_aborted && let Some(error) = captured.reader_error {
        return Err(error);
    }
    Ok(StreamingCommandOutput {
        status: status.code().unwrap_or(-1),
        stderr: captured.stderr,
        stdout_aborted,
    })
}

fn finish_or_detach_streaming_readers(
    receiver: Receiver<ReaderEvent>,
    captured: &mut CapturedOutput,
    deadline: Instant,
    stdout: thread::JoinHandle<()>,
    stderr: thread::JoinHandle<()>,
) {
    if discard_streaming_readers(&receiver, captured, deadline) {
        let _ignored = join_readers(stdout, stderr);
    }
    // Dropping `receiver` unblocks any reader waiting on the bounded channel,
    // and dropping unfinished handles detaches those threads without hanging.
    drop(receiver);
}

fn discard_streaming_readers(
    receiver: &Receiver<ReaderEvent>,
    captured: &mut CapturedOutput,
    deadline: Instant,
) -> bool {
    while !captured.stdout_done || !captured.stderr_done {
        if Instant::now() >= deadline {
            return false;
        }
        match receiver.recv_timeout(Duration::from_millis(10)) {
            Ok(ReaderEvent::Done(OutputStream::Stdout, result)) => {
                captured.stdout_done = true;
                record_reader_result(captured, result);
            }
            Ok(ReaderEvent::Done(OutputStream::Stderr, result)) => {
                captured.stderr_done = true;
                record_reader_result(captured, result);
            }
            Ok(ReaderEvent::Chunk(_, _)) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return true,
        }
    }
    true
}

fn drain_streaming(
    receiver: &Receiver<ReaderEvent>,
    captured: &mut CapturedOutput,
    cancellation: &CancellationToken,
    deadline: Instant,
    max_capture_bytes: usize,
    stdout_sink: &mut dyn FnMut(&[u8]) -> bool,
) -> io::Result<bool> {
    loop {
        if cancellation.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "command cancelled",
            ));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "command timed out"));
        }
        match receiver.try_recv() {
            Ok(event) => {
                if !capture_streaming_event(captured, event, max_capture_bytes, stdout_sink)? {
                    return Ok(false);
                }
            }
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => return Ok(true),
        }
    }
}

fn finish_streaming_readers(
    receiver: &Receiver<ReaderEvent>,
    captured: &mut CapturedOutput,
    cancellation: &CancellationToken,
    deadline: Instant,
    max_capture_bytes: usize,
    stdout_sink: &mut dyn FnMut(&[u8]) -> bool,
) -> io::Result<bool> {
    let mut cancelled = false;
    let mut aborted = false;
    while !captured.stdout_done || !captured.stderr_done {
        if cancellation.is_cancelled() {
            cancelled = true;
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "command output collection timed out",
            ));
        }
        match receiver.recv_timeout(Duration::from_millis(10)) {
            Ok(event) => {
                if aborted || cancelled {
                    match event {
                        ReaderEvent::Chunk(_, _) => {}
                        ReaderEvent::Done(OutputStream::Stdout, result) => {
                            captured.stdout_done = true;
                            record_reader_result(captured, result);
                        }
                        ReaderEvent::Done(OutputStream::Stderr, result) => {
                            captured.stderr_done = true;
                            record_reader_result(captured, result);
                        }
                    }
                } else if !capture_streaming_event(captured, event, max_capture_bytes, stdout_sink)?
                {
                    aborted = true;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "command output readers disconnected",
                ));
            }
        }
    }
    if cancelled {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "command output collection cancelled",
        ))
    } else {
        Ok(!aborted)
    }
}

fn capture_streaming_event(
    captured: &mut CapturedOutput,
    event: ReaderEvent,
    max_capture_bytes: usize,
    stdout_sink: &mut dyn FnMut(&[u8]) -> bool,
) -> io::Result<bool> {
    match event {
        ReaderEvent::Chunk(OutputStream::Stdout, chunk) => Ok(stdout_sink(&chunk)),
        ReaderEvent::Chunk(OutputStream::Stderr, chunk) => {
            append_capped_with_limit(&mut captured.stderr, &chunk, max_capture_bytes)?;
            Ok(true)
        }
        ReaderEvent::Done(OutputStream::Stdout, result) => {
            captured.stdout_done = true;
            record_reader_result(captured, result);
            Ok(true)
        }
        ReaderEvent::Done(OutputStream::Stderr, result) => {
            captured.stderr_done = true;
            record_reader_result(captured, result);
            Ok(true)
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run_command(
    mut command: Command,
    args: &[OsString],
    environment: &[(OsString, OsString)],
    input: Option<&[u8]>,
    cancellation: &CancellationToken,
    timeout: Duration,
) -> io::Result<CommandOutput> {
    command_process::prepare(&mut command);
    command.envs(environment.iter().map(|(key, value)| (key, value)));
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    // A hidden Windows OpenSSH process can wait on inherited console input
    // after the remote command has exited. Background probes need EOF.
    #[cfg(windows)]
    if input.is_none() {
        command.stdin(Stdio::null());
    }
    let mut child = command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut containment = match command_process::CommandContainment::attach(&mut child) {
        Ok(containment) => containment,
        Err(error) => {
            let _ignored = child.kill();
            let _ignored = child.wait();
            return Err(error);
        }
    };
    let stdin = input
        .map(|input| {
            let mut stdin = child.stdin.take().ok_or_else(|| {
                io::Error::new(io::ErrorKind::BrokenPipe, "child stdin was not captured")
            })?;
            let input = input.to_vec();
            Ok::<_, io::Error>(thread::spawn(move || {
                let result = stdin.write_all(&input);
                drop(stdin);
                result
            }))
        })
        .transpose()?;
    let stdout = child.stdout.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "child stdout was not captured")
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "child stderr was not captured")
    })?;
    let (sender, receiver) = sync_channel(OUTPUT_CHANNEL_DEPTH);
    let stdout = spawn_reader(stdout, OutputStream::Stdout, sender.clone());
    let stderr = spawn_reader(stderr, OutputStream::Stderr, sender);
    let mut captured = CapturedOutput::default();
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Err(error) = drain_available(&receiver, &mut captured) {
            terminate_command(&mut child, &mut containment);
            finish_or_detach_readers(
                &receiver,
                &mut captured,
                &CancellationToken::new(),
                Instant::now() + OUTPUT_DRAIN_TIMEOUT,
                stdout,
                stderr,
            );
            finish_or_detach_writer(stdin);
            return Err(error);
        }
        if cancellation.is_cancelled() {
            terminate_command(&mut child, &mut containment);
            finish_or_detach_readers(
                &receiver,
                &mut captured,
                &CancellationToken::new(),
                Instant::now() + OUTPUT_DRAIN_TIMEOUT,
                stdout,
                stderr,
            );
            finish_or_detach_writer(stdin);
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "command cancelled",
            ));
        }
        if Instant::now() >= deadline {
            terminate_command(&mut child, &mut containment);
            finish_or_detach_readers(
                &receiver,
                &mut captured,
                &CancellationToken::new(),
                Instant::now() + OUTPUT_DRAIN_TIMEOUT,
                stdout,
                stderr,
            );
            finish_or_detach_writer(stdin);
            return Err(io::Error::new(io::ErrorKind::TimedOut, "command timed out"));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                terminate_command(&mut child, &mut containment);
                finish_or_detach_readers(
                    &receiver,
                    &mut captured,
                    &CancellationToken::new(),
                    Instant::now() + OUTPUT_DRAIN_TIMEOUT,
                    stdout,
                    stderr,
                );
                finish_or_detach_writer(stdin);
                return Err(error);
            }
        }
        thread::sleep(Duration::from_millis(10));
    };
    containment.terminate();
    finish_readers(
        &receiver,
        &mut captured,
        cancellation,
        Instant::now() + OUTPUT_DRAIN_TIMEOUT,
    )?;
    join_readers(stdout, stderr)?;
    if let Some(stdin) = stdin {
        let write_result = stdin
            .join()
            .map_err(|_| io::Error::other("command input writer panicked"))?;
        if let Err(error) = write_result
            && (error.kind() != io::ErrorKind::BrokenPipe || status.success())
        {
            return Err(error);
        }
    }
    if let Some(error) = captured.reader_error {
        return Err(error);
    }
    Ok(CommandOutput {
        status: status.code().unwrap_or(-1),
        stdout: captured.stdout,
        stderr: captured.stderr,
    })
}

fn finish_or_detach_writer(writer: Option<thread::JoinHandle<io::Result<()>>>) {
    if let Some(writer) = writer
        && writer.is_finished()
    {
        let _ignored = writer.join();
    }
    // A writer still blocked in the platform pipe is detached. Process-group
    // termination closes the read side and lets it settle without blocking
    // cancellation or the refresh runtime.
}

fn finish_or_detach_readers(
    receiver: &Receiver<ReaderEvent>,
    captured: &mut CapturedOutput,
    cancellation: &CancellationToken,
    deadline: Instant,
    stdout: thread::JoinHandle<()>,
    stderr: thread::JoinHandle<()>,
) {
    if finish_readers(receiver, captured, cancellation, deadline).is_ok() {
        let _ignored = join_readers(stdout, stderr);
    }
    // Dropping unfinished handles detaches only the bounded reader threads.
    // Their senders unblock as soon as this function's receiver is dropped.
}

fn spawn_reader(
    reader: impl Read + Send + 'static,
    stream: OutputStream,
    sender: SyncSender<ReaderEvent>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || read_chunks(reader, stream, &sender))
}

fn read_chunks(mut reader: impl Read, stream: OutputStream, sender: &SyncSender<ReaderEvent>) {
    let result = loop {
        let mut chunk = vec![0; OUTPUT_CHUNK_BYTES];
        match reader.read(&mut chunk) {
            Ok(0) => break Ok(()),
            Ok(read) => {
                chunk.truncate(read);
                if sender.send(ReaderEvent::Chunk(stream, chunk)).is_err() {
                    return;
                }
            }
            Err(error) => break Err(error),
        }
    };
    let _ignored = sender.send(ReaderEvent::Done(stream, result));
}

fn drain_available(
    receiver: &Receiver<ReaderEvent>,
    captured: &mut CapturedOutput,
) -> io::Result<()> {
    loop {
        match receiver.try_recv() {
            Ok(event) => capture_event(captured, event)?,
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => return Ok(()),
        }
    }
}

fn finish_readers(
    receiver: &Receiver<ReaderEvent>,
    captured: &mut CapturedOutput,
    cancellation: &CancellationToken,
    deadline: Instant,
) -> io::Result<()> {
    let mut cancelled = false;
    while !captured.stdout_done || !captured.stderr_done {
        if cancellation.is_cancelled() {
            cancelled = true;
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "command output collection timed out",
            ));
        }
        match receiver.recv_timeout(Duration::from_millis(10)) {
            Ok(event) => capture_event(captured, event)?,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "command output readers disconnected",
                ));
            }
        }
    }
    if cancelled {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "command output collection cancelled",
        ))
    } else {
        Ok(())
    }
}

fn capture_event(captured: &mut CapturedOutput, event: ReaderEvent) -> io::Result<()> {
    match event {
        ReaderEvent::Chunk(OutputStream::Stdout, chunk) => {
            append_capped(&mut captured.stdout, &chunk)?;
        }
        ReaderEvent::Chunk(OutputStream::Stderr, chunk) => {
            append_capped(&mut captured.stderr, &chunk)?;
        }
        ReaderEvent::Done(OutputStream::Stdout, result) => {
            captured.stdout_done = true;
            record_reader_result(captured, result);
        }
        ReaderEvent::Done(OutputStream::Stderr, result) => {
            captured.stderr_done = true;
            record_reader_result(captured, result);
        }
    }
    Ok(())
}

fn append_capped(output: &mut Vec<u8>, chunk: &[u8]) -> io::Result<()> {
    append_capped_with_limit(output, chunk, MAX_CAPTURE_BYTES)
}

fn append_capped_with_limit(output: &mut Vec<u8>, chunk: &[u8], limit: usize) -> io::Result<()> {
    if output.len().saturating_add(chunk.len()) > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "command output exceeded capture limit",
        ));
    }
    output.extend_from_slice(chunk);
    Ok(())
}

fn record_reader_result(captured: &mut CapturedOutput, result: io::Result<()>) {
    if let Err(error) = result
        && captured.reader_error.is_none()
    {
        captured.reader_error = Some(error);
    }
}

fn terminate_command(
    child: &mut std::process::Child,
    containment: &mut command_process::CommandContainment,
) {
    containment.terminate();
    let _ignored = child.kill();
    let _ignored = child.wait();
}

fn join_readers(stdout: thread::JoinHandle<()>, stderr: thread::JoinHandle<()>) -> io::Result<()> {
    stdout
        .join()
        .map_err(|_| io::Error::other("command stdout reader panicked"))?;
    stderr
        .join()
        .map_err(|_| io::Error::other("command stderr reader panicked"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn background_commands_only_receive_explicit_input() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("read.cmd");
        let inherited = dir.path().join("inherited.txt");
        std::fs::write(
            &script,
            b"@echo off\r\nset line=empty\r\nset /p line=\r\necho %line%\r\n",
        )
        .unwrap();
        std::fs::write(&inherited, b"unrelated\r\n").unwrap();
        for (input, expected) in [(None, "empty"), (Some(&b"explicit\r\n"[..]), "explicit")] {
            let mut command = Command::new(&script);
            command.stdin(std::fs::File::open(&inherited).unwrap());
            let output = run_command(
                command,
                &[],
                &[],
                input,
                &CancellationToken::new(),
                Duration::from_secs(5),
            )
            .unwrap();
            assert_eq!(output.status, 0);
            assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn run_command_preserves_nonzero_stderr_when_large_stdin_hits_broken_pipe() {
        let payload = vec![b'x'; 256 * 1024];
        let output = run_command(
            Command::new("/bin/sh"),
            &[
                OsString::from("-c"),
                OsString::from("printf 'home missing\\n' >&2; exit 78"),
            ],
            &[],
            Some(&payload),
            &CancellationToken::new(),
            Duration::from_secs(5),
        )
        .expect("non-zero child exit should return captured status and stderr instead of EPIPE");
        assert_eq!(output.status, 78);
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("home missing"),
            "unexpected stderr: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_command_still_reports_broken_pipe_when_zero_exit_truncates_stdin() {
        let payload = vec![b'x'; 256 * 1024];
        let error = run_command(
            Command::new("/bin/sh"),
            &[OsString::from("-c"), OsString::from("exit 0")],
            &[],
            Some(&payload),
            &CancellationToken::new(),
            Duration::from_secs(5),
        )
        .expect_err("exit 0 before reading stdin must still report truncated write");
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn captured_output_has_a_hard_limit() {
        let mut output = vec![0; MAX_CAPTURE_BYTES - 1];

        let error = append_capped(&mut output, &[1, 2])
            .expect_err("capture beyond the fixed limit must fail");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(output.len(), MAX_CAPTURE_BYTES - 1);
    }

    #[cfg(unix)]
    #[test]
    fn run_streaming_stdout_aborts_and_terminates_when_sink_rejects() {
        struct KillOnDrop(Option<String>);
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                if let Some(pid) = self.0.take() {
                    let _ignored = Command::new("/bin/sh")
                        .args(["-c", "kill -KILL \"$1\" 2>/dev/null || true", "_", &pid])
                        .status();
                }
            }
        }

        let mut seen = Vec::new();
        let output = StdCommandRunner
            .run_streaming_stdout(
                OsStr::new("/bin/sh"),
                &[
                    OsString::from("-c"),
                    OsString::from("printf '%s\\n' \"$$\"; exec sleep 30"),
                ],
                &CancellationToken::new(),
                Duration::from_secs(10),
                &mut |chunk| {
                    seen.extend_from_slice(chunk);
                    !seen.contains(&b'\n')
                },
            )
            .expect("streaming abort returns output");
        assert!(output.stdout_aborted);

        let pid_str = String::from_utf8(seen)
            .expect("utf8 pid")
            .lines()
            .next()
            .expect("pid line")
            .trim()
            .to_owned();
        let pid: u32 = pid_str.parse().expect("numeric pid");
        assert!(pid > 0, "expected valid child pid");
        let _cleanup = KillOnDrop(Some(pid_str.clone()));

        let still_alive = Command::new("/bin/sh")
            .args(["-c", "kill -0 \"$1\" 2>/dev/null", "_", &pid_str])
            .status()
            .expect("run kill -0")
            .success();
        assert!(
            !still_alive,
            "aborted child process {pid} must be terminated before run_streaming_stdout returns"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_streaming_stdout_delivers_more_than_the_capture_limit() {
        let capture_limit = 64 * 1024;
        let size = capture_limit + OUTPUT_CHUNK_BYTES + 1;
        let mut received = 0_usize;
        let output = run_command_streaming_stdout(
            Command::new("/bin/sh"),
            &[
                OsString::from("-c"),
                OsString::from(format!("echo note >&2; head -c {size} /dev/zero")),
            ],
            &CancellationToken::new(),
            Duration::from_secs(30),
            capture_limit,
            &mut |chunk| {
                received += chunk.len();
                true
            },
        )
        .expect("streamed output is not subject to the capture limit");
        assert_eq!(output.status, 0);
        assert!(!output.stdout_aborted);
        assert_eq!(received, size);
        assert_eq!(output.stderr, b"note\n");
    }

    #[cfg(unix)]
    #[test]
    fn run_streaming_stdout_returns_promptly_when_stderr_exceeds_capture_limit() {
        // Use a small injectable limit while writing enough stderr to exceed
        // both the limit and the bounded reader channel (`OUTPUT_CHANNEL_DEPTH`
        // chunks) so queued-output cleanup is exercised without allocating MiB.
        let capture_limit = 32 * 1024;
        let stderr_chunks = OUTPUT_CHANNEL_DEPTH + 8;
        let error = run_command_streaming_stdout(
            Command::new("/bin/sh"),
            &[
                OsString::from("-c"),
                OsString::from(format!(
                    "dd if=/dev/zero bs={OUTPUT_CHUNK_BYTES} count={stderr_chunks} 1>&2 2>/dev/null; sleep 30"
                )),
            ],
            &CancellationToken::new(),
            Duration::from_secs(10),
            capture_limit,
            &mut |_| true,
        )
        .expect_err("stderr past capture limit must fail without hanging");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn finish_streaming_readers_records_done_after_abort_instead_of_broken_pipe() {
        let (sender, receiver) = sync_channel(8);
        sender
            .send(ReaderEvent::Chunk(OutputStream::Stdout, b"first".to_vec()))
            .expect("send first chunk");
        sender
            .send(ReaderEvent::Chunk(OutputStream::Stdout, b"second".to_vec()))
            .expect("send second chunk");
        sender
            .send(ReaderEvent::Done(OutputStream::Stdout, Ok(())))
            .expect("send stdout done");
        sender
            .send(ReaderEvent::Done(OutputStream::Stderr, Ok(())))
            .expect("send stderr done");
        drop(sender);

        let mut captured = CapturedOutput::default();
        let mut sink_calls = 0_usize;
        let completed = finish_streaming_readers(
            &receiver,
            &mut captured,
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(2),
            MAX_CAPTURE_BYTES,
            &mut |_| {
                sink_calls += 1;
                false
            },
        )
        .expect("abort during final drain must return Ok(false), not BrokenPipe");
        assert!(!completed);
        assert_eq!(sink_calls, 1, "sink must not be called again after abort");
        assert!(captured.stdout_done);
        assert!(captured.stderr_done);
    }

    #[test]
    fn drain_streaming_stops_on_cancellation_and_deadline_with_queued_chunks() {
        let (sender, receiver) = sync_channel(8);
        sender
            .send(ReaderEvent::Chunk(OutputStream::Stdout, b"first".to_vec()))
            .expect("send first chunk");
        sender
            .send(ReaderEvent::Chunk(OutputStream::Stdout, b"second".to_vec()))
            .expect("send second chunk");

        let cancellation = CancellationToken::new();
        let mut captured = CapturedOutput::default();
        let mut sink_calls = 0_usize;
        let err = drain_streaming(
            &receiver,
            &mut captured,
            &cancellation,
            Instant::now() + Duration::from_secs(10),
            MAX_CAPTURE_BYTES,
            &mut |_| {
                sink_calls += 1;
                cancellation.cancel();
                true
            },
        )
        .expect_err("cancellation between queued chunks must stop draining");
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(
            sink_calls, 1,
            "sink must not receive queued chunks after cancellation"
        );

        let err = drain_streaming(
            &receiver,
            &mut captured,
            &CancellationToken::new(),
            Instant::now(),
            MAX_CAPTURE_BYTES,
            &mut |_| {
                sink_calls += 1;
                true
            },
        )
        .expect_err("expired deadline with queued chunks must stop draining");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert_eq!(
            sink_calls, 1,
            "sink must not receive queued chunks past deadline"
        );
    }

    #[test]
    fn finish_streaming_readers_stops_calling_sink_after_cancellation() {
        let (sender, receiver) = sync_channel(8);
        sender
            .send(ReaderEvent::Chunk(OutputStream::Stdout, b"first".to_vec()))
            .expect("send first chunk");
        sender
            .send(ReaderEvent::Chunk(OutputStream::Stdout, b"second".to_vec()))
            .expect("send second chunk");
        sender
            .send(ReaderEvent::Done(OutputStream::Stdout, Ok(())))
            .expect("send stdout done");
        sender
            .send(ReaderEvent::Done(OutputStream::Stderr, Ok(())))
            .expect("send stderr done");
        drop(sender);

        let cancellation = CancellationToken::new();
        let mut captured = CapturedOutput::default();
        let mut sink_calls = 0_usize;
        let err = finish_streaming_readers(
            &receiver,
            &mut captured,
            &cancellation,
            Instant::now() + Duration::from_secs(2),
            MAX_CAPTURE_BYTES,
            &mut |_| {
                sink_calls += 1;
                cancellation.cancel();
                true
            },
        )
        .expect_err("cancellation during final drain must return Interrupted");
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(
            sink_calls, 1,
            "sink must not be invoked for remaining chunks after cancellation"
        );
        assert!(captured.stdout_done);
        assert!(captured.stderr_done);
    }

    #[test]
    fn cancellation_wakes_a_timed_wait() {
        let cancellation = CancellationToken::new();
        let waiting = cancellation.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || {
            sender
                .send(waiting.wait_cancelled(Duration::from_secs(30)))
                .expect("receiver remains live");
        });

        cancellation.cancel();

        assert!(
            receiver
                .recv_timeout(Duration::from_secs(1))
                .expect("wait wakes promptly")
        );
        thread.join().expect("wait thread exits");
    }

    #[test]
    fn cancellation_uses_the_waiter_mutex_for_notification() {
        let cancellation = CancellationToken::new();
        let guard = cancellation.0.mutex.lock().expect("cancellation mutex");
        let cancelling = cancellation.clone();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let child_barrier = Arc::clone(&barrier);
        let (sender, receiver) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || {
            child_barrier.wait();
            cancelling.cancel();
            sender.send(()).expect("receiver remains live");
        });

        barrier.wait();
        assert!(
            receiver.recv_timeout(Duration::from_millis(50)).is_err(),
            "cancel must synchronize with the condition-variable mutex"
        );
        drop(guard);

        receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("cancel proceeds after the waiter mutex is released");
        assert!(cancellation.is_cancelled());
        thread.join().expect("cancel thread exits");
    }
}
