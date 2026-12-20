use std::ffi::{OsStr, OsString};
use std::io;
use std::sync::{Arc, Mutex};

use super::*;
use crate::remote::{RemoteTmuxConfig, tests::controller_lease};
use crate::{CommandPrefix, HerdrInventory, KwtWorktreeCreate, SshTarget, ZellijInventory};

struct KwtRunner {
    mutation: CommandOutput,
    deadlines: Mutex<Vec<Duration>>,
    client_probes: Mutex<usize>,
    workspace_commands: Mutex<Vec<String>>,
}

impl CommandRunner for KwtRunner {
    #[allow(clippy::too_many_lines)]
    fn run(
        &self,
        _program: &OsStr,
        args: &[OsString],
        _cancellation: &CancellationToken,
        timeout: Duration,
    ) -> io::Result<CommandOutput> {
        let command = args.last().unwrap().to_str().unwrap();
        let marker = command
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .find(|word| word.starts_with("GHOSTHUB_KWT_") && word.contains("_BEGIN_"))
            .expect("framed KWT command");
        let end = marker.replace("_BEGIN_", "_END_");
        let (status, stdout, stderr) = if marker.starts_with("GHOSTHUB_KWT_TARGET_") {
            (
                0,
                b"Linux\nx86_64\n/home/fixture\n".as_slice(),
                b"".as_slice(),
            )
        } else if marker.starts_with("GHOSTHUB_KWT_READY_") {
            (0, b"".as_slice(), b"".as_slice())
        } else if marker.starts_with("GHOSTHUB_KWT_CLIENT_") {
            if command.contains("if test -s") {
                assert!(
                    command.contains("/tmp/.ghosthub-kwt-client-0123456789abcdef0123456789abcdef")
                );
                (0, b"7\n".as_slice(), b"".as_slice())
            } else {
                assert!(command.contains("list-clients") && command.contains("kwt-pr-fixture"));
                assert!(!command.contains("TMUX_TMPDIR="));
                let mut count = self.client_probes.lock().unwrap();
                let first = *count == 0;
                *count += 1;
                if first {
                    (
                        self.mutation.status,
                        self.mutation.stdout.as_slice(),
                        self.mutation.stderr.as_slice(),
                    )
                } else {
                    (
                        0,
                        b"8|40|$1|90|95|/dev/pts/1|3.6\n7|42|$3|99|101|/dev/pts/2|3.6\n".as_slice(),
                        b"".as_slice(),
                    )
                }
            }
        } else if marker.starts_with("GHOSTHUB_KWT_RESTORE_") {
            assert!(command.contains("restore") && command.contains("--json"));
            (
                self.mutation.status,
                self.mutation.stdout.as_slice(),
                self.mutation.stderr.as_slice(),
            )
        } else if marker.starts_with("GHOSTHUB_KWT_SESSION_") {
            assert!(command.contains("-L") && command.contains("kwt-pr-fixture"));
            assert!(command.contains("list-sessions"));
            assert!(!command.contains("TMUX_TMPDIR="));
            (
                self.mutation.status,
                self.mutation.stdout.as_slice(),
                self.mutation.stderr.as_slice(),
            )
        } else {
            assert!(marker.starts_with("GHOSTHUB_KWT_COMMAND_"));
            self.deadlines.lock().unwrap().push(timeout);
            if command.contains("'workspace'") {
                let decoded = command.replace("'\\\\''", "'");
                self.workspace_commands
                    .lock()
                    .unwrap()
                    .push(decoded.clone());
                if decoded.contains("'workspace' 'remove'") {
                    assert!(
                        decoded.contains("'--if-path'") && decoded.contains("'--'"),
                        "workspace remove must carry --if-path and -- guards: {decoded}"
                    );
                    (0, b"".as_slice(), b"".as_slice())
                } else {
                    (
                        self.mutation.status,
                        self.mutation.stdout.as_slice(),
                        self.mutation.stderr.as_slice(),
                    )
                }
            } else if command.contains("--no-launch")
                || command.contains("--expected-registration")
                || command.contains("'rex'")
            {
                (
                    self.mutation.status,
                    self.mutation.stdout.as_slice(),
                    self.mutation.stderr.as_slice(),
                )
            } else {
                assert!(command.contains("--json"));
                if command.contains("branches") {
                    (0, b"[]\n".as_slice(), b"".as_slice())
                } else {
                    assert!(
                        command.contains("pr")
                            && command.contains("list")
                            && command.contains("--state")
                    );
                    (0, b"{\"pull_requests\":[]}\n".as_slice(), b"".as_slice())
                }
            }
        };
        Ok(CommandOutput {
            status: 0,
            stdout: [
                format!("{marker}\n").as_bytes(),
                stdout,
                format!("{end}_STATUS_{status}\n{end}\n").as_bytes(),
            ]
            .concat(),
            stderr: [
                format!("{marker}\n").as_bytes(),
                stderr,
                format!("{end}\n").as_bytes(),
            ]
            .concat(),
        })
    }
}

fn fixture(
    output: CommandOutput,
) -> (
    RemoteTmuxHost<Arc<KwtRunner>>,
    RemoteTmuxSnapshot,
    Arc<KwtRunner>,
) {
    let config = RemoteTmuxConfig::new(
        "ssh:test",
        "Test",
        SshTarget::new("host-alias", None, None).unwrap(),
        "",
        None,
    )
    .unwrap()
    .with_kwt_bundles(vec![(
        RemoteKwtTarget::LinuxAmd64,
        KwtBundle::new("a".repeat(40), "b".repeat(64), vec![1_u8]).unwrap(),
    )]);
    let runner = Arc::new(KwtRunner {
        mutation: output,
        deadlines: Mutex::default(),
        client_probes: Mutex::default(),
        workspace_commands: Mutex::default(),
    });
    let host = RemoteTmuxHost::with_commands(
        config,
        CommandPrefix::native("controller"),
        CommandPrefix::native("ssh"),
        Arc::clone(&runner),
    );
    let snapshot = RemoteTmuxSnapshot {
        endpoint: "host-alias".to_owned(),
        route_identity: "a".repeat(64),
        lease_generation: 7,
        inventory_generation: 0,
        tmux_binary: None,
        tmux_diagnostic: None,
        sessions: Vec::new(),
        kwt_sessions: Vec::new(),
        kwt_tmux_diagnostic: None,
        herdr: HerdrInventory::Unavailable,
        herdr_core: crate::HerdrCoreInventory::Unavailable,
        zellij: ZellijInventory::Unavailable,
        lease: controller_lease(false),
    };
    (host, snapshot, runner)
}

fn creation() -> KwtWorktreeCreate {
    KwtWorktreeCreate::new(
        "/code/widget",
        "github.com/acme/widget",
        "registration",
        "feature/ready",
        None,
        true,
    )
}

#[test]
fn protected_session_probe_distinguishes_absence_from_failure() {
    for (status, stdout, stderr, expected_error) in [
        (
            1,
            "",
            "no server running on /tmp/tmux/kwt-pr-fixture\n",
            None,
        ),
        (0, "77|$1|1700|0|5|other\n", "", None),
        (
            1,
            "",
            "error connecting to /tmp/tmux/kwt-pr-fixture (Permission denied)\n",
            Some(DiagnosticKind::Transport),
        ),
        (
            0,
            "unreadable inventory\n",
            "",
            Some(DiagnosticKind::MalformedOutput),
        ),
    ] {
        let (mut host, mut snapshot, _) = fixture(CommandOutput {
            status,
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        });
        host.config.socket_directory = Some("/tmp/ordinary-tmux".to_owned());
        snapshot.tmux_binary = Some("/usr/bin/tmux".to_owned());
        let result = host.find_protected_kwt_session(
            &snapshot,
            "kwt-pr-fixture",
            "review",
            &CancellationToken::new(),
        );
        if let Some(kind) = expected_error {
            assert_eq!(result.unwrap_err().kind(), kind);
        } else {
            assert!(result.unwrap().is_none());
        }
    }
}

#[test]
fn remote_restore_reports_each_session_when_kwt_exits_nonzero() {
    // kwt exits non-zero when any session fails, but still reports them all.
    let report = br#"{"entries":[
        {"id":"entry-a","session":"work","outcome":"restored"},
        {"id":"entry-b","session":"notes","outcome":"skipped","reason":"session name is in use"}
    ]}"#;
    let (host, snapshot, _runner) = fixture(CommandOutput {
        status: 1,
        stdout: report.to_vec(),
        stderr: Vec::new(),
    });
    let restored = host
        .restore_saved_tmux_sessions(
            &snapshot,
            &["entry-a".to_owned(), "entry-b".to_owned()],
            false,
            &CancellationToken::new(),
        )
        .unwrap();
    assert_eq!(
        restored.problems(),
        ["notes: skipped (session name is in use)"]
    );

    let (host, snapshot, _runner) = fixture(CommandOutput {
        status: 1,
        stdout: Vec::new(),
        stderr: b"kwt: saved state is unreadable\n".to_vec(),
    });
    let error = host
        .restore_saved_tmux_sessions(
            &snapshot,
            &["entry-a".to_owned()],
            false,
            &CancellationToken::new(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("saved state is unreadable"));

    // A failure that leaves a requested session out of the report must not
    // read as a clean restore of the others.
    let (host, snapshot, _runner) = fixture(CommandOutput {
        status: 1,
        stdout: br#"{"entries":[{"id":"entry-a","session":"work","outcome":"restored"}]}"#.to_vec(),
        stderr: b"kwt: restore stopped early\n".to_vec(),
    });
    let error = host
        .restore_saved_tmux_sessions(
            &snapshot,
            &["entry-a".to_owned(), "entry-b".to_owned()],
            false,
            &CancellationToken::new(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("restore stopped early"));

    // An ID that kwt would read as a flag never reaches the remote shell.
    // This host would answer with a clean report, so only the check on the
    // ID can refuse it.
    let (host, snapshot, _runner) = fixture(CommandOutput {
        status: 0,
        stdout: br#"{"entries":[{"id":"--all","outcome":"restored"}]}"#.to_vec(),
        stderr: Vec::new(),
    });
    let error = host
        .restore_saved_tmux_sessions(
            &snapshot,
            &["--all".to_owned()],
            false,
            &CancellationToken::new(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("invalid saved tmux session id"));
}

#[test]
fn remote_creation_uses_a_mutation_deadline_while_branch_reads_stay_short() {
    let (host, snapshot, runner) = fixture(CommandOutput {
        status: 0,
        stdout: Vec::new(),
        stderr: Vec::new(),
    });
    let cancellation = CancellationToken::new();
    host.list_kwt_branches(&snapshot, "/code/widget", &cancellation)
        .unwrap();
    host.create_kwt_worktree(&snapshot, &creation(), &cancellation)
        .unwrap();
    assert_eq!(
        *runner.deadlines.lock().unwrap(),
        [Duration::from_secs(20), Duration::from_mins(5)]
    );
}

#[test]
fn remote_creation_preserves_structured_timeouts_without_retrying_add() {
    for stderr in [false, true] {
        for (code, kind) in [
            ("inventory_timeout", DiagnosticKind::Timeout),
            ("registration_changed", DiagnosticKind::Transport),
        ] {
            let failure = format!(r#"{{"error":{{"code":"{code}","message":"creation result uncertain","retryable":true}}}}"#).into_bytes();
            let (host, snapshot, runner) = fixture(CommandOutput {
                status: 1,
                stdout: if stderr { Vec::new() } else { failure.clone() },
                stderr: if stderr { failure } else { Vec::new() },
            });
            let error = host
                .create_kwt_worktree(&snapshot, &creation(), &CancellationToken::new())
                .unwrap_err();
            assert_eq!(error.kind(), kind, "{code}, stderr={stderr}");
            assert!(error.to_string().contains("creation result uncertain"));
            assert_eq!(
                runner.deadlines.lock().unwrap().len(),
                1,
                "never replay a mutation"
            );
        }
    }
}

#[test]
fn remote_pr_provider_calls_allow_fetch_time_and_preserve_uncertain_results() {
    let (host, snapshot, runner) = fixture(CommandOutput {
        status: 1,
        stdout: br#"{"error":{"code":"inventory_timeout","message":"import uncertain","retryable":true}}"#.to_vec(),
        stderr: Vec::new(),
    });
    let cancellation = CancellationToken::new();
    host.list_kwt_pull_requests(&snapshot, "/code/widget", &cancellation)
        .unwrap();
    let error = host
        .import_kwt_pull_request(
            &snapshot,
            &crate::KwtPullRequestImportRequest::new(
                "/code/widget",
                "github.com/acme/widget",
                "registration",
                "17",
            ),
            &cancellation,
        )
        .unwrap_err();
    assert_eq!(error.kind(), DiagnosticKind::Timeout);
    assert_eq!(
        *runner.deadlines.lock().unwrap(),
        [Duration::from_mins(5), Duration::from_mins(5)],
        "never replay the import"
    );
}

#[test]
fn protected_client_readiness_waits_through_an_empty_server_exit() {
    for diagnostic in [
        "no current target",
        "server exited unexpectedly",
        "Permission denied",
    ] {
        let (mut host, mut snapshot, _) = fixture(CommandOutput {
            status: 1,
            stdout: Vec::new(),
            stderr: diagnostic.as_bytes().to_vec(),
        });
        host.config.socket_directory = Some("/tmp/ordinary-tmux".into());
        snapshot.tmux_binary = Some("/usr/bin/tmux".into());
        let plan = session::RepairOrOpenPlan::worktree(
            "ssh",
            Vec::new(),
            "review",
            "/tmp/.ghosthub-kwt-client-0123456789abcdef0123456789abcdef",
        );
        let query = || {
            host.kwt_protected_client_identity(
                &snapshot,
                &plan,
                "kwt-pr-fixture",
                &CancellationToken::new(),
            )
        };
        let first = query();
        if diagnostic == "Permission denied" {
            assert_eq!(first.unwrap_err().kind(), DiagnosticKind::Transport);
        } else {
            assert!(first.unwrap().is_none(), "{diagnostic}");
            assert_eq!(
                query().unwrap(),
                Some(session::AttachedTmuxClient::new(
                    session::SessionIdentity::new(42, "$3", 99),
                    session::TmuxClientIdentity::new(7, 101, "/dev/pts/2"),
                ))
            );
        }
    }
}

#[derive(Default)]
struct ProvisioningState {
    installed: bool,
    target_probes: usize,
    uploads: usize,
    activations: usize,
    in_flight_provisions: usize,
    max_concurrent_provisions: usize,
    upload_started: bool,
    release_upload: bool,
}

struct ConcurrentProvisioningRunner {
    state: Mutex<ProvisioningState>,
    wake: std::sync::Condvar,
    pause_first_upload: bool,
}

impl ConcurrentProvisioningRunner {
    fn new(pause_first_upload: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            wake: std::sync::Condvar::new(),
            pause_first_upload,
        })
    }

    fn framed(marker: &str, status: i32, stdout: &[u8], stderr: &[u8]) -> CommandOutput {
        let end = marker.replace("_BEGIN_", "_END_");
        CommandOutput {
            status: 0,
            stdout: [
                format!("{marker}\n").as_bytes(),
                stdout,
                format!("{end}_STATUS_{status}\n{end}\n").as_bytes(),
            ]
            .concat(),
            stderr: [
                format!("{marker}\n").as_bytes(),
                stderr,
                format!("{end}\n").as_bytes(),
            ]
            .concat(),
        }
    }

    fn marker(args: &[OsString]) -> String {
        let command = args.last().unwrap().to_str().unwrap();
        command
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .find(|word| word.starts_with("GHOSTHUB_KWT_") && word.contains("_BEGIN_"))
            .expect("framed KWT command")
            .to_owned()
    }
}

impl CommandRunner for ConcurrentProvisioningRunner {
    fn run(
        &self,
        _program: &OsStr,
        args: &[OsString],
        _cancellation: &CancellationToken,
        _timeout: Duration,
    ) -> io::Result<CommandOutput> {
        let marker = Self::marker(args);
        if marker.starts_with("GHOSTHUB_KWT_TARGET_") {
            let mut state = self.state.lock().unwrap();
            state.target_probes += 1;
            return Ok(Self::framed(
                &marker,
                0,
                b"Linux\nx86_64\n/home/fixture\n",
                b"",
            ));
        }
        if marker.starts_with("GHOSTHUB_KWT_READY_") {
            let installed = self.state.lock().unwrap().installed;
            return Ok(Self::framed(&marker, i32::from(!installed), b"", b""));
        }
        if marker.starts_with("GHOSTHUB_KWT_ACTIVATE_") {
            let mut state = self.state.lock().unwrap();
            state.activations += 1;
            state.installed = true;
            return Ok(Self::framed(&marker, 0, b"", b""));
        }
        assert!(
            marker.starts_with("GHOSTHUB_KWT_COMMAND_"),
            "unexpected marker: {marker}"
        );
        assert!(
            self.state.lock().unwrap().installed,
            "KWT command ran before helper was activated"
        );
        let command = args.last().unwrap().to_str().unwrap();
        let payload = if command.contains("'rex'") {
            br#"{"status":"not_running","terminals":[]}"#.as_slice()
        } else {
            b"[]\n".as_slice()
        };
        Ok(Self::framed(&marker, 0, payload, b""))
    }

    fn run_with_input(
        &self,
        _program: &OsStr,
        args: &[OsString],
        _input: &[u8],
        _cancellation: &CancellationToken,
        _timeout: Duration,
    ) -> io::Result<CommandOutput> {
        let marker = Self::marker(args);
        assert!(marker.starts_with("GHOSTHUB_KWT_INSTALL_"));
        {
            let mut state = self.state.lock().unwrap();
            state.uploads += 1;
            state.in_flight_provisions += 1;
            state.max_concurrent_provisions = state
                .max_concurrent_provisions
                .max(state.in_flight_provisions);
            if self.pause_first_upload && !state.upload_started {
                state.upload_started = true;
                self.wake.notify_all();
                while !state.release_upload {
                    state = self.wake.wait(state).unwrap();
                }
            }
        }
        if !self.pause_first_upload {
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut state = self.state.lock().unwrap();
        state.in_flight_provisions -= 1;
        Ok(Self::framed(&marker, 0, b"", b""))
    }
}

fn provisioning_fixture(
    pause_first_upload: bool,
) -> (
    RemoteTmuxHost<Arc<ConcurrentProvisioningRunner>>,
    RemoteTmuxSnapshot,
    Arc<ConcurrentProvisioningRunner>,
) {
    let config = RemoteTmuxConfig::new(
        "ssh:test",
        "Test",
        SshTarget::new("host-alias", None, None).unwrap(),
        "",
        None,
    )
    .unwrap()
    .with_kwt_bundles(vec![(
        RemoteKwtTarget::LinuxAmd64,
        KwtBundle::new("a".repeat(40), "b".repeat(64), vec![1_u8]).unwrap(),
    )]);
    let runner = ConcurrentProvisioningRunner::new(pause_first_upload);
    let host = RemoteTmuxHost::with_commands(
        config,
        CommandPrefix::native("controller"),
        CommandPrefix::native("ssh"),
        Arc::clone(&runner),
    );
    let snapshot = RemoteTmuxSnapshot {
        endpoint: "host-alias".to_owned(),
        route_identity: "a".repeat(64),
        lease_generation: 7,
        inventory_generation: 0,
        tmux_binary: None,
        tmux_diagnostic: None,
        sessions: Vec::new(),
        kwt_sessions: Vec::new(),
        kwt_tmux_diagnostic: None,
        herdr: HerdrInventory::Unavailable,
        herdr_core: crate::HerdrCoreInventory::Unavailable,
        zellij: ZellijInventory::Unavailable,
        lease: controller_lease(false),
    };
    (host, snapshot, runner)
}

#[test]
fn concurrent_helper_provisioning_uploads_and_activates_once() {
    let (host, snapshot, runner) = provisioning_fixture(false);
    let kwt_host = host.clone();
    let kwt_snapshot = snapshot.clone();
    let rex_host = host;
    let rex_snapshot = snapshot;
    let kwt_thread =
        std::thread::spawn(move || kwt_host.discover_kwt(&kwt_snapshot, &CancellationToken::new()));
    let rex_thread =
        std::thread::spawn(move || rex_host.discover_rex(&rex_snapshot, &CancellationToken::new()));
    kwt_thread.join().unwrap().unwrap();
    let (helper, windows) = rex_thread.join().unwrap().unwrap();
    assert!(windows.is_empty(), "{windows:?}");
    assert!(helper.ends_with("/kwt"));
    let state = runner.state.lock().unwrap();
    assert_eq!(state.uploads, 1, "concurrent callers uploaded helper twice");
    assert_eq!(
        state.activations, 1,
        "concurrent callers activated helper twice"
    );
    assert_eq!(
        state.max_concurrent_provisions, 1,
        "provisioning overlapped across callers"
    );
}

#[test]
fn cancelled_waiter_leaves_provisioning_gate_without_waiting_for_active_upload() {
    let (host, snapshot, runner) = provisioning_fixture(true);
    let first_host = host.clone();
    let first_snapshot = snapshot.clone();
    let first = std::thread::spawn(move || {
        first_host.discover_kwt(&first_snapshot, &CancellationToken::new())
    });

    // Wait until the first caller holds the gate inside upload_kwt.
    {
        let mut state = runner.state.lock().unwrap();
        while !state.upload_started {
            state = runner.wake.wait(state).unwrap();
        }
    }

    let waiter_cancel = CancellationToken::new();
    let second_cancel = waiter_cancel.clone();
    let second_host = host.clone();
    let second_snapshot = snapshot.clone();
    let second =
        std::thread::spawn(move || second_host.discover_rex(&second_snapshot, &second_cancel));

    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(
        runner.state.lock().unwrap().target_probes,
        1,
        "waiter must not probe while another caller is provisioning"
    );
    waiter_cancel.cancel();

    let cancelled = second.join().unwrap().unwrap_err();
    assert_eq!(cancelled.kind(), DiagnosticKind::Transport);
    assert_eq!(
        runner.state.lock().unwrap().uploads,
        1,
        "cancelled waiter must not upload"
    );

    {
        let mut state = runner.state.lock().unwrap();
        state.release_upload = true;
        runner.wake.notify_all();
    }
    first.join().unwrap().unwrap();

    // After the active uploader releases the gate, a fresh caller succeeds.
    host.discover_rex(&snapshot, &CancellationToken::new())
        .unwrap();
    assert_eq!(runner.state.lock().unwrap().uploads, 1);
}

#[cfg(target_os = "linux")]
#[test]
fn activation_command_preserves_an_already_matching_helper_and_repairs_a_corrupt_one() {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::process::Command;

    use sha2::{Digest, Sha256};

    let revision = "a".repeat(40);
    let script = format!("#!/bin/sh\nprintf 'kwt version {revision}\\n'\n").into_bytes();
    let digest = hex::encode(Sha256::digest(&script));
    let bundle = KwtBundle::new(&revision, &digest, script.clone()).unwrap();

    let mut nonce = [0_u8; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!("ghosthub-kwt-activate-{}", hex::encode(nonce)));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("kwt");
    let incoming = root.join("incoming");
    let run_activate = || {
        let command = activate_helper_command(
            incoming.to_str().unwrap(),
            path.to_str().unwrap(),
            RemoteKwtTarget::LinuxAmd64,
            &bundle,
        );
        let output = Command::new("/bin/sh")
            .args(["-c", &command])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    let stage_incoming = || {
        fs::write(&incoming, &script).unwrap();
        fs::set_permissions(&incoming, fs::Permissions::from_mode(0o755)).unwrap();
    };

    // 1. Missing destination: moves incoming into place.
    stage_incoming();
    let initial_inode = fs::metadata(&incoming).unwrap().ino();
    run_activate();
    assert!(!incoming.exists());
    assert_eq!(fs::metadata(&path).unwrap().ino(), initial_inode);

    // 2. Already matching destination: keeps the live inode untouched and drops incoming.
    stage_incoming();
    let redundant_inode = fs::metadata(&incoming).unwrap().ino();
    assert_ne!(redundant_inode, initial_inode);
    run_activate();
    assert!(!incoming.exists());
    assert_eq!(
        fs::metadata(&path).unwrap().ino(),
        initial_inode,
        "matching helper must not be overwritten in place"
    );

    // 3. Corrupt destination: replaces it with the staged incoming binary.
    fs::write(&path, b"#!/bin/sh\nexit 99\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    stage_incoming();
    let repaired_inode = fs::metadata(&incoming).unwrap().ino();
    run_activate();
    assert!(!incoming.exists());
    assert_eq!(fs::metadata(&path).unwrap().ino(), repaired_inode);
    assert_eq!(fs::read(&path).unwrap(), script);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn rex_plans_use_session_scoped_control_and_attach_arguments() {
    let (host, snapshot, _) = fixture(CommandOutput {
        status: 0,
        stdout: Vec::new(),
        stderr: Vec::new(),
    });
    let control = host
        .rex_control_plan(
            snapshot.lease(),
            "/home/fixture/.ghosthub/kwt",
            "session:studio",
        )
        .unwrap();
    let control_cmd = control.args().last().unwrap().to_str().unwrap();
    assert!(
        control_cmd.contains("GHOSTHUB_REX_CONTROL"),
        "{control_cmd}"
    );
    assert!(
        control_cmd.contains("rex")
            && control_cmd.contains("control")
            && control_cmd.contains("--session")
            && control_cmd.contains("session:studio"),
        "{control_cmd}"
    );
    assert!(
        host.rex_control_plan(
            snapshot.lease(),
            "/home/fixture/.ghosthub/kwt",
            "window:work"
        )
        .is_err()
    );

    let attach = host
        .rex_attach_plan(
            snapshot.lease(),
            "/home/fixture/.ghosthub/kwt",
            "session:studio",
            "block:one",
            "xterm-256color",
        )
        .unwrap();
    let attach_cmd = attach.args().last().unwrap().to_str().unwrap();
    assert!(
        attach_cmd.contains("rex")
            && attach_cmd.contains("attach")
            && attach_cmd.contains("--session")
            && attach_cmd.contains("session:studio")
            && attach_cmd.contains("block:one"),
        "{attach_cmd}"
    );
    assert!(
        host.rex_attach_plan(
            snapshot.lease(),
            "/home/fixture/.ghosthub/kwt",
            "window:work",
            "block:one",
            "xterm-256color",
        )
        .is_err()
    );
}

#[test]
fn rex_lifecycle_verbs_map_exit_codes_without_retrying_mutations() {
    let (host, snapshot, _) = fixture(CommandOutput {
        status: 0,
        stdout: br#"{"label":"--alpha"}"#.to_vec(),
        stderr: Vec::new(),
    });
    let label = host
        .rename_rex_session(
            &snapshot,
            "session:studio",
            "--alpha",
            &CancellationToken::new(),
        )
        .unwrap();
    assert_eq!(label, "--alpha");

    let (host, snapshot, _) = fixture(CommandOutput {
        status: 3,
        stdout: Vec::new(),
        stderr: b"window already closed".to_vec(),
    });
    assert!(
        !host
            .close_rex_window(
                &snapshot,
                "session:studio",
                "window:work",
                &CancellationToken::new(),
            )
            .unwrap()
    );

    let (host, snapshot, _) = fixture(CommandOutput {
        status: 4,
        stdout: Vec::new(),
        stderr: b"control socket dropped after dispatch".to_vec(),
    });
    assert_eq!(
        host.kill_rex_session(&snapshot, "session:studio", &CancellationToken::new())
            .unwrap(),
        crate::rex::KillOutcome::Uncertain("control socket dropped after dispatch".to_owned())
    );

    let (host, snapshot, _) = fixture(CommandOutput {
        status: 3,
        stdout: Vec::new(),
        stderr: b"not found".to_vec(),
    });
    assert_eq!(
        host.kill_rex_session(&snapshot, "session:studio", &CancellationToken::new())
            .unwrap(),
        crate::rex::KillOutcome::AlreadyGone
    );
}

#[test]
fn remote_directory_browse_register_and_remove_enforce_validation() {
    let (host, snapshot, runner) = fixture(CommandOutput {
        status: 0,
        stdout: br#"{"path":"/srv/code","entries":[{"name":"api","path":"/srv/code/api","project_path":"/srv/code/api"},{"name":"notes ","path":"/srv/code/notes "}],"truncated":false}"#.to_vec(),
        stderr: Vec::new(),
    });
    let listing = host
        .browse_kwt_directory(&snapshot, "/srv/code", &CancellationToken::new())
        .expect("browse remote directory");
    assert_eq!(listing.entries().len(), 2);
    assert_eq!(listing.entries()[0].project_path(), Some("/srv/code/api"));
    assert_eq!(listing.entries()[1].path(), "/srv/code/notes ");
    assert_eq!(runner.workspace_commands.lock().unwrap().len(), 1);
    assert!(
        runner.workspace_commands.lock().unwrap()[0]
            .contains("'workspace' 'browse' '--' '/srv/code'")
    );

    // Reject dollar signs in directory registration paths (kwt expands env vars on load)
    // and preserve meaningful trailing spaces in literal paths.
    assert!(
        host.register_kwt_directory(&snapshot, "/srv/$HOME/work", &CancellationToken::new())
            .is_err()
    );
    assert!(
        host.register_kwt_directory(&snapshot, "/srv/notes ", &CancellationToken::new())
            .is_ok()
    );
    {
        let commands = runner.workspace_commands.lock().unwrap();
        assert_eq!(
            commands.len(),
            2,
            "rejected dollar-sign path must not dispatch a remote workspace add"
        );
        assert!(commands[1].contains("'workspace' 'add' '--' '/srv/notes '"));
    }

    // Matching removal must run `workspace list --json` followed by one guarded `workspace remove`.
    let (host, snapshot, runner) = fixture(CommandOutput {
        status: 0,
        stdout: br#"[{"name":"notes","path":"/srv/notes"}]"#.to_vec(),
        stderr: Vec::new(),
    });
    host.remove_kwt_directory(&snapshot, "notes", "/srv/notes", &CancellationToken::new())
        .expect("matching remote directory removal");
    {
        let commands = runner.workspace_commands.lock().unwrap();
        assert_eq!(commands.len(), 2);
        assert!(commands[0].contains("'workspace' 'list' '--json'"));
        assert!(
            commands[1].contains("'workspace' 'remove' '--if-path' '/srv/notes' '--' 'notes'"),
            "unexpected remove command: {}",
            commands[1]
        );
    }

    // Mismatched path or mismatched name must list once and trigger zero removals.
    let (host, snapshot, runner) = fixture(CommandOutput {
        status: 0,
        stdout: br#"[{"name":"notes","path":"/srv/notes"}]"#.to_vec(),
        stderr: Vec::new(),
    });
    assert!(
        host.remove_kwt_directory(&snapshot, "notes", "/srv/other", &CancellationToken::new())
            .is_err()
    );
    assert!(
        host.remove_kwt_directory(&snapshot, "other", "/srv/notes", &CancellationToken::new())
            .is_err()
    );
    {
        let commands = runner.workspace_commands.lock().unwrap();
        assert_eq!(commands.len(), 2);
        assert!(
            commands
                .iter()
                .all(|command| command.contains("'workspace' 'list' '--json'")
                    && !command.contains("'workspace' 'remove'")),
            "mismatched directory removal must never dispatch workspace remove: {commands:?}"
        );
    }
}
