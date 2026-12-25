use super::*;
use host::{CommandOutput, CommandRunner};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PROJECTS: &str = r#"[{"repository":"github.com/acme/widget","name":"widget","path":"/code/widget","registration_fingerprint":"registration"}]"#;
const WORKTREES: &str = r#"[{"repository":"github.com/acme/widget","branch":"pr-17","path":"/work/widget/pr-17","commit_hash":"abc","is_main":false,"generation":"checkout-17","session_name":"widget-pr-17","tmux_socket_name":"kwt-pr-17","tmux_attach_mode":"protected"}]"#;

fn receipt() -> Value {
    let repository = json!({"provider":"github", "identity":"github.com/acme/widget",
        "host":"github.com", "owner":"acme", "name":"widget"});
    let branch = json!({"branch":"main", "repository":repository, "is_fork":false});
    json!({
        "status":"created",
        "project":{"identity":"github.com/acme/widget", "name":"widget", "path":"/code/widget"},
        "workspace":{"id":"pr-17", "repository":"github.com/acme/widget", "branch":"pr-17",
            "path":"/work/widget/pr-17", "generation":"checkout-17", "state":"ready",
            "session_name":"widget-pr-17", "tmux_socket_name":"kwt-pr-17", "tmux_attach_mode":"protected"},
        "pull_request":{"id":"github:github.com/acme/widget#17", "provider":"github", "repository":repository,
            "number":17, "url":"https://github.com/acme/widget/pull/17", "title":"Improve rendering",
            "author":"octocat", "source":branch, "target":branch, "draft":false, "state":"open",
            "head_sha":"0123456789abcdef0123456789abcdef01234567", "imported":true}
    })
}

type Reply = (&'static str, io::Result<CommandOutput>);

#[allow(clippy::unnecessary_wraps)] // Scripted replies mix command results and transport failures.
fn output(status: i32, body: &str) -> io::Result<CommandOutput> {
    Ok(CommandOutput {
        status,
        stdout: body.as_bytes().to_vec(),
        stderr: Vec::new(),
    })
}

struct Runner {
    replies: Mutex<VecDeque<Reply>>,
    before_mutation_returns: Mutex<Option<crate::RefreshTask>>,
}

impl CommandRunner for Runner {
    fn run(
        &self,
        _: &OsStr,
        args: &[OsString],
        _: &host::CancellationToken,
        _: Duration,
    ) -> io::Result<CommandOutput> {
        let command = args.last().unwrap().to_str().unwrap();
        let marker = command
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .find(|word| word.starts_with("GHOSTHUB_KWT_") && word.contains("_BEGIN_"))
            .unwrap();
        let end = marker.replace("_BEGIN_", "_END_");
        let reply = if marker.starts_with("GHOSTHUB_KWT_TARGET_") {
            output(0, "Linux\nx86_64\n/home/fixture\n")?
        } else if marker.starts_with("GHOSTHUB_KWT_READY_") {
            output(0, "")?
        } else {
            assert!(marker.starts_with("GHOSTHUB_KWT_COMMAND_"));
            let (expected, result) = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected command or replay");
            assert!(command.contains(expected), "expected {expected}: {command}");
            if expected == "--expected-registration"
                && let Some(hook) = self.before_mutation_returns.lock().unwrap().take()
            {
                hook();
            }
            result?
        };
        Ok(CommandOutput {
            status: 0,
            stdout: [
                format!("{marker}\n").as_bytes(),
                &reply.stdout,
                format!("{end}_STATUS_{}\n{end}\n", reply.status).as_bytes(),
            ]
            .concat(),
            stderr: format!("{marker}\n{end}\n").into_bytes(),
        })
    }
}

// The real lease client owns a live disposable controller. A snapshot with no
// controller would reject the operation before reaching any command assertions.
fn lease() -> host::SshLease {
    let target = host::SshTarget::new("studio.example", None, None).unwrap();
    let logical = json!({"hostname":"studio.example", "user":null, "port":null});
    let route = json!({"logical_target":logical, "targets":[{
        "logical_target":logical, "effective_target":logical, "display_target":"studio.example",
        "host_key_alias":null, "strict_host_key_checking":"ask",
        "projection":{"arguments":["-F","/dev/null"], "private_config":[]}}],
        "route_identity":"a".repeat(64), "projection_policy":"kwt.openssh.projection.v2",
        "observed_at":"2026-08-15T12:00:00Z"});
    let route =
        host::SshRouteSnapshot::parse(&serde_json::to_vec(&route).unwrap(), &target).unwrap();
    let complete = json!({"operation_id":"op-1", "sequence":1, "kind":"complete", "result":{
        "lease_id":"lease-1", "route_identity":"a".repeat(64), "generation":7, "mode":"multiplexed",
        "arguments":["-S","control-path", "-o","ProxyCommand=/usr/bin/false"]}});
    host::KwtSshLeaseClient::test_with_command(
        "/bin/sh",
        vec![
            "-c".into(),
            format!("printf '%s\\n' '{complete}'; read -r reply").into(),
        ],
    )
    .acquire(
        &route,
        &host::CancellationToken::new(),
        |_| Err(host::SshError::prompt_cancelled()),
        |_| {},
    )
    .unwrap()
}

fn fixture(
    replies: Vec<Reply>,
) -> (
    crate::Workspace,
    Arc<crate::tests::ManualRefreshRuntime>,
    Arc<Runner>,
) {
    let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
    let workspace = crate::tests::remote_cadence_workspace(
        None,
        Arc::new(crate::SystemLocalDiscovery::new()),
        refresh.clone(),
        vec![(
            host::RemoteKwtTarget::LinuxAmd64,
            host::KwtBundle::new("a".repeat(40), "b".repeat(64), vec![1_u8]).unwrap(),
        )],
    );
    let runner = Arc::new(Runner {
        replies: Mutex::new(replies.into()),
        before_mutation_returns: Mutex::new(None),
    });
    let config = host::RemoteTmuxConfig::new(
        "ssh:studio",
        "Studio",
        host::SshTarget::new("studio.example", None, None).unwrap(),
        "/usr/bin/tmux",
        None,
    )
    .unwrap()
    .with_kwt_bundles(workspace.scene.runtime.remote_kwt_bundles.clone());
    let host = host::RemoteTmuxHost::new(
        config,
        &host::KwtSshExecutable::from_absolute("/fixture/controller").unwrap(),
        &host::SshExecutable::from_absolute("/bin/sh").unwrap(),
        std::path::Path::new("/fixture/controller-home"),
        Arc::clone(&runner) as crate::SharedCommandRunner,
    );
    let inventory = host::KwtInventory::parse(PROJECTS.as_bytes(), b"[]", b"[]").unwrap();
    let mut entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
    let entry = entries.get_mut("ssh:studio").unwrap();
    entry.native_host = Some(host.clone());
    let context = entry.context.as_mut().unwrap();
    context.host = host;
    context.snapshot = context.snapshot.clone().with_test_lease(lease());
    entry.kwt.inventory = Some(inventory.clone());
    drop(entries);
    update_host(&workspace.scene, "ssh:studio", |host| {
        scene::apply_kwt_inventory(host, &inventory);
    });
    (workspace, refresh, runner)
}

#[test]
fn removal_check_interrupts_only_background_refresh() {
    let (workspace, scheduler, _) = fixture(vec![]);
    let scene = &workspace.scene;
    let generation = "0123456789abcdef0123456789abcdef";
    let worktrees = WORKTREES.replace("checkout-17", generation);
    let inventory =
        host::KwtInventory::parse(PROJECTS.as_bytes(), worktrees.as_bytes(), b"[]").unwrap();
    let publication = scene.runtime.remote_publication.lock().unwrap();
    let read = reserve(scene, &publication, "ssh:studio", Kind::Refresh, None).unwrap();
    drop(publication);
    assert!(publish(scene, &read, |state, host| {
        scene::apply_kwt_inventory(host, &inventory);
        state.inventory = Some(inventory);
    }));
    workspace
        .request_kwt_worktree_removal(
            "ssh:studio",
            "studio.example",
            "github.com/acme/widget",
            "/code/widget",
            "registration",
            "/work/widget/pr-17",
            generation,
            "widget-pr-17",
            Some("kwt-pr-17"),
            host::KwtTmuxAttachMode::Protected,
        )
        .unwrap();
    assert!(read.cancellation.is_cancelled());
    finish(scene, &read);
    assert!(
        workspace
            .add_kwt_project("ssh:studio", "studio.example", "/projects/orbit")
            .is_err()
    );
    workspace.cancel_kwt_worktree_removal();
    scheduler.run_next_work();
}

#[test]
fn cancelling_removal_restores_interrupted_refresh() {
    let generation = "0123456789abcdef0123456789abcdef";
    let selected = WORKTREES.replace("checkout-17", generation);
    let sibling = WORKTREES.replace("17", "18");
    let both = format!(
        "{},{}",
        selected.trim_end_matches(']'),
        sibling.trim_start_matches('[')
    );
    let (workspace, scheduler, _) = fixture(vec![
        ("projects", output(0, PROJECTS)),
        ("--global", output(0, &both)),
        ("workspace", output(0, "[]")),
        ("projects", output(0, PROJECTS)),
        ("--global", output(0, &selected)),
        ("workspace", output(0, "[]")),
    ]);
    super::super::start(&workspace.scene, "ssh:studio");
    scheduler.run_next_work();
    assert_eq!(
        workspace.snapshot().hosts()[0].projects()[0]
            .worktrees()
            .len(),
        2
    );

    super::super::start(&workspace.scene, "ssh:studio");
    workspace
        .request_kwt_worktree_removal(
            "ssh:studio",
            "studio.example",
            "github.com/acme/widget",
            "/code/widget",
            "registration",
            "/work/widget/pr-17",
            generation,
            "widget-pr-17",
            Some("kwt-pr-17"),
            host::KwtTmuxAttachMode::Protected,
        )
        .unwrap();
    workspace.cancel_kwt_worktree_removal();
    scheduler.run_next_work(); // Interrupted refresh.
    scheduler.run_next_work(); // Cancelled removal check.
    if !scheduler.work.lock().unwrap().is_empty() {
        scheduler.run_next_work();
    }
    assert_eq!(
        workspace.snapshot().hosts()[0].projects()[0]
            .worktrees()
            .len(),
        1
    );
}

#[test]
fn dialog_listing_interrupts_background_refresh() {
    let (workspace, scheduler, _) = fixture(vec![]);
    super::super::start(&workspace.scene, "ssh:studio");
    let id = start_worktree(
        &workspace.scene,
        "ssh:studio",
        "studio.example",
        "github.com/acme/widget",
        "/code/widget",
        "registration",
        KwtWorktreeOperation::Branches,
    )
    .unwrap();
    assert!(
        workspace
            .add_kwt_project("ssh:studio", "studio.example", "/projects/orbit")
            .is_err()
    );
    assert!(workspace.cancel_kwt_worktree_listing(id));
    scheduler.run_next_work(); // Interrupted refresh.
    scheduler.run_next_work(); // Cancelled listing.
}

fn start(workspace: &crate::Workspace, operation: KwtWorktreeOperation) {
    start_worktree(
        &workspace.scene,
        "ssh:studio",
        "studio.example",
        "github.com/acme/widget",
        "/code/widget",
        "registration",
        operation,
    )
    .unwrap();
}

fn result(workspace: &crate::Workspace, runner: &Runner) -> WorkspaceEvent {
    assert!(
        runner.replies.lock().unwrap().is_empty(),
        "all expected commands must execute"
    );
    assert!(!workspace.snapshot().hosts()[0].kwt_mutating());
    let mut events = workspace.drain_events().0;
    assert_eq!(events.len(), 1);
    events.remove(0)
}

fn import(replies: Vec<Reply>) -> (crate::Workspace, WorkspaceEvent) {
    let (workspace, refresh, runner) = fixture(replies);
    start(
        &workspace,
        KwtWorktreeOperation::ImportPullRequest {
            selector: "17".to_owned(),
            navigation_generation: 42,
        },
    );
    refresh.run_next_work();
    let event = result(&workspace, &runner);
    (workspace, event)
}

fn replies(import: io::Result<CommandOutput>, projects: io::Result<CommandOutput>) -> Vec<Reply> {
    vec![
        ("projects", output(0, PROJECTS)),
        ("--global", output(0, "[]")),
        ("workspace", output(0, "[]")),
        ("--expected-registration", import),
        ("projects", projects),
        ("--global", output(0, WORKTREES)),
        ("workspace", output(0, "[]")),
    ]
}

fn failure(event: WorkspaceEvent) -> String {
    match event {
        WorkspaceEvent::KwtWorktreeOperationFailed {
            operation_id: 42,
            message,
            ..
        } => message,
        _ => panic!("expected dialog failure"),
    }
}

#[test]
fn import_reconciles_uncertain_results_without_replay_or_opening() {
    for result in [
        Err(io::Error::new(io::ErrorKind::TimedOut, "import timed out")),
        output(0, "truncated"),
    ] {
        let (workspace, event) = import(replies(result, output(0, PROJECTS)));
        assert!(failure(event).contains("Inventory has been refreshed"));
        let snapshot = workspace.snapshot();
        let host = &snapshot.hosts()[0];
        assert_eq!(
            host.projects()[0].worktrees()[0].path(),
            "/work/widget/pr-17"
        );
        assert!(host.kwt_diagnostic().is_none());
        assert!(host.can_remove_kwt_project());
        workspace.close();
    }
}

#[test]
fn import_distinguishes_committed_and_uncertain_results_when_inventory_fails() {
    for (result, expected) in [
        (output(0, &receipt().to_string()), "import completed"),
        (
            Err(io::Error::new(io::ErrorKind::TimedOut, "import timed out")),
            "import may have completed",
        ),
    ] {
        let mut commands = replies(result, output(1, "inventory unavailable"));
        commands.truncate(5);
        let (workspace, event) = import(commands);
        assert!(failure(event).contains(expected));
        assert!(workspace.snapshot().hosts()[0].kwt_diagnostic().is_some());
        workspace.close();
    }
}

#[test]
fn import_opens_only_the_exact_receipt_confirmed_by_fresh_inventory() {
    let (workspace, event) = import(replies(
        output(0, &receipt().to_string()),
        output(0, PROJECTS),
    ));
    assert!(
        matches!(event, WorkspaceEvent::KwtWorktreeCreated { target, navigation_generation:42, .. }
        if target.worktree_path == "/work/widget/pr-17" && target.session_name == "widget-pr-17")
    );
    workspace.close();
    for (pointer, replacement) in [
        ("/project/identity", json!("github.com/acme/other")),
        ("/project/path", json!("/other")),
        ("/workspace/repository", json!("github.com/acme/other")),
        ("/workspace/path", json!("/other")),
        ("/workspace/generation", json!("replacement")),
        ("/workspace/generation", Value::Null),
        ("/workspace/session_name", json!("other")),
        ("/workspace/tmux_socket_name", json!("kwt-pr-other")),
        ("/workspace/tmux_socket_name", Value::Null),
        ("/workspace/tmux_attach_mode", json!("direct")),
    ] {
        let mut response = receipt();
        *response.pointer_mut(pointer).unwrap() = replacement;
        let (workspace, event) = import(replies(
            output(0, &response.to_string()),
            output(0, PROJECTS),
        ));
        failure(event);
        assert!(
            workspace.snapshot().hosts()[0].kwt_diagnostic().is_none(),
            "{pointer}"
        );
        workspace.close();
    }
    let (workspace, event) = import(replies(
        output(0, &receipt().to_string()),
        output(0, &PROJECTS.replace("registration\"", "replacement\"")),
    ));
    failure(event);
    workspace.close();
    // A valid protected receipt cannot open inventory that has changed server
    // or attachment mode since the import completed.
    for worktrees in [
        WORKTREES.replace("protected", "direct"),
        WORKTREES.replace("\"kwt-pr-17\"", "null"),
    ] {
        let mut commands = replies(output(0, &receipt().to_string()), output(0, PROJECTS));
        commands[5].1 = output(0, &worktrees);
        let (workspace, event) = import(commands);
        failure(event);
        workspace.close();
    }
}

#[test]
#[allow(clippy::too_many_lines)] // Keep creation, concurrent publication, and the UI handoff together.
fn worktree_open_survives_concurrent_inventory_and_reconnect() {
    for import in [false, true] {
        let mut commands = replies(output(0, &receipt().to_string()), output(0, PROJECTS));
        if !import {
            commands[3].1 = output(0, "");
            commands[5].1 = output(
                0,
                &WORKTREES
                    .replace("protected", "direct")
                    .replace("kwt-pr-17", "kwt"),
            );
        }
        let (workspace, refresh, runner) = fixture(commands);
        let other = workspace.open_scene();
        let due = arm_retry(&other);
        let recovery_scene = Arc::downgrade(&other.scene);
        *runner.before_mutation_returns.lock().unwrap() = Some(Box::new(move || {
            // The mutation succeeded remotely; its response has not arrived yet.
            let other = crate::Workspace {
                scene: recovery_scene.upgrade().unwrap(),
            };
            let (generation, snapshot) = {
                let entries = other.scene.runtime.remote_hosts.lock().unwrap();
                let entry = &entries["ssh:studio"];
                (
                    entry.generation,
                    entry.context.as_ref().unwrap().snapshot.clone(),
                )
            };
            let mut sessions = snapshot.sessions().to_vec();
            sessions.push(session::DiscoveredSession::new(
                "another-window",
                session::SessionIdentity::new(42, "$3", 102),
                0,
            ));
            scene::publish_remote_inventory(
                &other.scene,
                "ssh:studio",
                generation,
                &snapshot,
                &host::CancellationToken::new(),
                host::RemoteSessionInventory::test_fixture(
                    Some("/usr/bin/tmux".to_owned()),
                    sessions,
                    host::HerdrInventory::Unavailable,
                    host::ZellijInventory::Unavailable,
                ),
            )
            .expect("another window publishes session inventory on the same connection");
            retry(&other, due);
        }));
        if import {
            workspace
                .import_kwt_pull_request(
                    "ssh:studio",
                    "studio.example",
                    "github.com/acme/widget",
                    "/code/widget",
                    "registration",
                    "17",
                )
                .unwrap();
        } else {
            workspace
                .create_kwt_worktree(
                    "ssh:studio",
                    "studio.example",
                    "github.com/acme/widget",
                    "/code/widget",
                    "registration",
                    "pr-17",
                    None,
                    true,
                )
                .unwrap();
        }
        refresh.run_next_work();
        retry(&other, due);
        // Consume exactly as the UI does: keep the event alive through opening.
        let event = result(&workspace, &runner);
        if let WorkspaceEvent::KwtWorktreeOperationFailed { message, .. } = &event {
            panic!("worktree operation failed: {message}");
        }
        let WorkspaceEvent::KwtWorktreeCreated { target, .. } = &event else {
            panic!("expected completed worktree");
        };
        workspace
            .open_kwt_worktree(
                target.host_id(),
                target.endpoint(),
                target.repository(),
                target.project_path(),
                target.registration_fingerprint(),
                target.worktree_path(),
                target.generation(),
                target.session_name(),
                target.tmux_socket_name(),
                target.tmux_attach_mode(),
            )
            .expect("reconnect must preserve automatic opening");
        drop(event);
        let attachment = refresh
            .work
            .lock()
            .unwrap()
            .pop_front()
            .expect("queued attachment");
        retry(&other, due);
        assert!(
            refresh.work.lock().unwrap().is_empty(),
            "the real attachment must keep reconnect waiting after event consumption"
        );
        workspace.detach();
        retry(&other, due);
        let connections = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        assert_eq!(
            connections.len(),
            1,
            "cancelling navigation releases the due reconnect"
        );
        drop(attachment);
        drop(connections);
        other.close();
        workspace.close();
    }
}

fn arm_retry(workspace: &crate::Workspace) -> Instant {
    let now = Instant::now();
    let mut entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
    let entry = entries.get_mut("ssh:studio").unwrap();
    entry.reconnect.enable();
    entry.reconnect.schedule(now);
    now + Duration::from_secs(1)
}

fn retry(workspace: &crate::Workspace, due: Instant) {
    let _publication = workspace.scene.runtime.remote_publication.lock().unwrap();
    let _navigation = scene::lock_live_navigation(&workspace.scene).unwrap();
    workspace
        .start_remote_connection("ssh:studio", Some(due))
        .unwrap();
}

#[test]
fn abandoned_created_worktrees_do_not_block_another_windows_reconnect() {
    for abandon in ["discard", "navigate", "close", "navigate-before-completion"] {
        let (workspace, refresh, runner) = fixture(replies(
            output(0, &receipt().to_string()),
            output(0, PROJECTS),
        ));
        let other = workspace.open_scene();
        workspace
            .import_kwt_pull_request(
                "ssh:studio",
                "studio.example",
                "github.com/acme/widget",
                "/code/widget",
                "registration",
                "17",
            )
            .unwrap();
        if abandon == "navigate-before-completion" {
            workspace.detach();
        }
        refresh.run_next_work();
        let event = result(&workspace, &runner);
        let due = arm_retry(&other);
        match abandon {
            "discard" => drop(event),
            "navigate" => workspace.detach(),
            "close" => workspace.close(),
            "navigate-before-completion" => {}
            _ => unreachable!(),
        }
        retry(&other, due);
        let connections = refresh.work.lock().unwrap().drain(..).collect::<Vec<_>>();
        assert_eq!(
            connections.len(),
            1,
            "{abandon} must release the due reconnect"
        );
        drop(connections);
        other.close();
        workspace.close();
    }
}

#[test]
fn remote_pull_request_import_annotates_exact_worktree_metadata() {
    let (workspace, refresh, runner) = fixture(replies(
        output(0, &receipt().to_string()),
        output(0, PROJECTS),
    ));
    workspace
        .import_kwt_pull_request(
            "ssh:studio",
            "studio.example",
            "github.com/acme/widget",
            "/code/widget",
            "registration",
            "17",
        )
        .unwrap();
    refresh.run_next_work();
    let event = result(&workspace, &runner);
    assert!(matches!(event, WorkspaceEvent::KwtWorktreeCreated { .. }));
    let snapshot = workspace.snapshot();
    let worktree = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == "ssh:studio")
        .expect("studio host")
        .projects()[0]
        .worktrees()
        .iter()
        .find(|worktree| worktree.path() == "/work/widget/pr-17")
        .expect("imported PR worktree");
    assert_eq!(worktree.generation(), Some("checkout-17"));
    assert_eq!(worktree.linked_pull_request_number(), Some(17));
    assert_eq!(worktree.pull_request_title(), Some("Improve rendering"));
    assert_eq!(
        worktree.pull_request_state(),
        Some(crate::KwtPullRequestState::Open)
    );
    assert_eq!(
        worktree.pull_request_url(),
        Some("https://github.com/acme/widget/pull/17")
    );
    drop(event);
    workspace.close();
}

#[test]
fn remote_pull_request_listing_annotates_matching_generation_and_rejects_mismatch() {
    let repository = json!({"provider":"github", "identity":"github.com/acme/widget",
        "host":"github.com", "owner":"acme", "name":"widget"});
    let branch = json!({"branch":"main", "repository":repository, "is_fork":false});
    let two_worktrees = r#"[
        {"repository":"github.com/acme/widget","branch":"pr-17","path":"/work/widget/pr-17","commit_hash":"abc","is_main":false,"generation":"checkout-17","session_name":"widget-pr-17","tmux_socket_name":"kwt-pr-17","tmux_attach_mode":"protected"},
        {"repository":"github.com/acme/widget","branch":"pr-18","path":"/work/widget/pr-18","commit_hash":"def","is_main":false,"generation":"checkout-18","session_name":"widget-pr-18","tmux_socket_name":"kwt-pr-18","tmux_attach_mode":"protected"}
    ]"#;
    let pr_list = json!({
        "pull_requests": [
            {
                "id":"github:github.com/acme/widget#17", "provider":"github", "repository":repository,
                "number":17, "url":"https://github.com/acme/widget/pull/17", "title":"Improve rendering",
                "author":"octocat", "source":branch, "target":branch, "draft":false, "state":"open",
                "head_sha":"0123456789abcdef0123456789abcdef01234567", "imported":true,
                "workspace":{"id":"pr-17", "repository":"github.com/acme/widget", "branch":"pr-17",
                    "path":"/work/widget/pr-17", "generation":"checkout-17", "state":"ready",
                    "session_name":"widget-pr-17", "tmux_socket_name":"kwt-pr-17", "tmux_attach_mode":"protected"}
            },
            {
                "id":"github:github.com/acme/widget#18", "provider":"github", "repository":repository,
                "number":18, "url":"https://github.com/acme/widget/pull/18", "title":"Stale checkout",
                "author":"octocat", "source":branch, "target":branch, "draft":true, "state":"open",
                "head_sha":"fedcba9876543210fedcba9876543210fedcba98", "imported":true,
                "workspace":{"id":"pr-18", "repository":"github.com/acme/widget", "branch":"pr-18",
                    "path":"/work/widget/pr-18", "generation":"stale-gen", "state":"ready",
                    "session_name":"widget-pr-18", "tmux_socket_name":"kwt-pr-18", "tmux_attach_mode":"protected"}
            }
        ]
    });
    let (workspace, refresh, runner) = fixture(vec![
        ("projects", output(0, PROJECTS)),
        ("--global", output(0, two_worktrees)),
        ("workspace", output(0, "[]")),
        ("pr", output(0, &pr_list.to_string())),
    ]);
    // Publish both worktrees into the host snapshot before listing PRs.
    let inventory =
        host::KwtInventory::parse(PROJECTS.as_bytes(), two_worktrees.as_bytes(), b"[]").unwrap();
    {
        let mut hosts = workspace.scene.runtime.hosts.write().unwrap();
        let host = hosts.iter_mut().find(|h| h.id == "ssh:studio").unwrap();
        scene::apply_kwt_inventory(host, &inventory);
    }

    workspace
        .load_kwt_pull_requests(
            "ssh:studio",
            "studio.example",
            "github.com/acme/widget",
            "/code/widget",
            "registration",
        )
        .unwrap();
    refresh.run_next_work();
    let event = result(&workspace, &runner);
    assert!(matches!(
        event,
        WorkspaceEvent::KwtPullRequestsLoaded { .. }
    ));

    let snapshot = workspace.snapshot();
    let worktrees = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == "ssh:studio")
        .expect("studio host")
        .projects()[0]
        .worktrees();
    let matched = worktrees
        .iter()
        .find(|w| w.path() == "/work/widget/pr-17")
        .expect("pr-17 worktree");
    assert_eq!(matched.linked_pull_request_number(), Some(17));
    assert_eq!(matched.pull_request_title(), Some("Improve rendering"));
    assert_eq!(
        matched.pull_request_state(),
        Some(crate::KwtPullRequestState::Open)
    );
    let mismatched = worktrees
        .iter()
        .find(|w| w.path() == "/work/widget/pr-18")
        .expect("pr-18 worktree");
    assert_eq!(mismatched.linked_pull_request_number(), None);
    workspace.close();
}
