use super::*;
use sha2::{Digest, Sha256};

mod protected;
mod pull_request;
mod removal;

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
#[allow(clippy::too_many_lines)] // One live round trip covers new and retained local clients.
fn local_worktree_open_replaces_and_retains_the_remote_presentation() {
    let Some(fixture) = Fixture::isolated(
        "native_ssh::kwt::local_worktree_open_replaces_and_retains_the_remote_presentation",
    ) else {
        return;
    };
    let local = fixture.local_session("anchor");
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == local.host_id() && host.kwt_available() && !host.kwt_refreshing()
        })
    });
    let path = fixture.root.join("local-project");
    create_project(&path);
    fixture.kwt(
        &fixture.account_home,
        &[
            "config",
            "set",
            "worktree.basedir",
            fixture.root.to_str().unwrap(),
        ],
    );
    fixture
        .workspace
        .add_kwt_project(local.host_id(), local.endpoint(), path.to_str().unwrap())
        .unwrap();
    wait_mutation(&fixture).unwrap();
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == local.host_id() && !host.kwt_mutating() && !host.projects().is_empty()
        })
    });
    let snapshot = fixture.workspace.snapshot();
    let host = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == local.host_id())
        .unwrap();
    let project = &host.projects()[0];
    let operation = fixture
        .workspace
        .create_kwt_worktree(
            local.host_id(),
            local.endpoint(),
            project.repository(),
            project.path(),
            project.registration_fingerprint(),
            "feature",
            None,
            true,
        )
        .unwrap();
    let WorkspaceEvent::KwtWorktreeCreated { target, .. } =
        wait_worktree_event(&fixture, operation)
    else {
        panic!("worktree creation failed")
    };
    fixture.connect();
    fixture.attach("review", "before-local-worktree");
    // The first open launches a client; the second must reuse that client.
    let mut local_presentation = None;
    for attempt in 0..2 {
        fixture.workspace.select_host(local.host_id()).unwrap();
        fixture
            .workspace
            .open_kwt_worktree(
                local.host_id(),
                local.endpoint(),
                project.repository(),
                project.path(),
                project.registration_fingerprint(),
                target.worktree_path(),
                target.generation(),
                target.session_name(),
                target.tmux_socket_name(),
                target.tmux_attach_mode(),
            )
            .unwrap();
        fixture.tmux_shell(target.session_name(), &format!("local-open-{attempt}"));
        let current = fixture.workspace.snapshot();
        let WorkspaceContent::Terminal {
            presentation_id, ..
        } = current.content()
        else {
            panic!("local terminal did not open")
        };
        if let Some(first) = local_presentation {
            assert_eq!(*presentation_id, first, "local client was not retained");
        }
        local_presentation = Some(*presentation_id);
        let selected = current.active_selection().unwrap();
        assert_eq!(selected.host_id(), local.host_id());
        assert_eq!(selected.session(), target.session_name());
        fixture.workspace.select_host(&fixture.host_id).unwrap();
        fixture.attach("review", &format!("returned-from-local-{attempt}"));
        assert!(
            fixture
                .terminal_text()
                .contains("remote-review:before-local-worktree")
        );
    }
    fixture.workspace.close();
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
#[allow(clippy::too_many_lines)] // One registration through new, existing, and selected-source creation.
fn creates_remote_worktrees_from_new_and_existing_branches() {
    let Some(fixture) = Fixture::isolated(
        "native_ssh::kwt::creates_remote_worktrees_from_new_and_existing_branches",
    ) else {
        return;
    };
    let project_path = fixture.root.join("orbit 'one'");
    create_project(&project_path);
    let output = Command::new("git")
        .current_dir(&project_path)
        .args(["branch", "existing"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&project_path)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    git(&[
        "remote",
        "add",
        "upstream",
        "https://example.com/upstream/orbit.git",
    ]);
    git(&["update-ref", "refs/remotes/origin/review", "HEAD"]);
    git(&["switch", "-c", "source-seed"]);
    std::fs::write(
        project_path.join("source.txt"),
        "selected upstream branch\n",
    )
    .unwrap();
    git(&["add", "source.txt"]);
    git(&["commit", "-m", "Selected source"]);
    git(&["update-ref", "refs/remotes/upstream/review", "HEAD"]);
    git(&["switch", "main"]);
    git(&["branch", "-D", "source-seed"]);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let path = project_path.to_str().unwrap();
    fixture
        .workspace
        .add_kwt_project(&fixture.host_id, &fixture.endpoint, path)
        .unwrap();
    wait_mutation(&fixture).unwrap();
    let snapshot = fixture.workspace.snapshot();
    let project = &snapshot
        .hosts()
        .iter()
        .find(|h| h.id() == fixture.host_id)
        .unwrap()
        .projects()[0];
    let listing = fixture
        .workspace
        .load_kwt_branches(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            path,
            project.registration_fingerprint(),
        )
        .unwrap();
    let event = wait_worktree_event(&fixture, listing);
    let WorkspaceEvent::KwtBranchesLoaded { branches, .. } = event else {
        panic!("unexpected worktree result")
    };
    assert!(
        branches
            .iter()
            .any(|branch| branch.name() == "existing" && branch.source() == "existing")
    );
    assert!(
        branches
            .iter()
            .any(|branch| branch.name() == "review"
                && branch.source() == "refs/remotes/upstream/review"),
        "{branches:?}"
    );
    for (branch, source, creates_branch) in [
        ("feature/new", None, true),
        ("existing", Some("existing"), false),
        ("review", Some("refs/remotes/upstream/review"), false),
    ] {
        let operation = fixture
            .workspace
            .create_kwt_worktree(
                &fixture.host_id,
                &fixture.endpoint,
                project.repository(),
                path,
                project.registration_fingerprint(),
                branch,
                source,
                creates_branch,
            )
            .unwrap();
        let event = wait_worktree_event(&fixture, operation);
        let WorkspaceEvent::KwtWorktreeCreated { target, .. } = event else {
            panic!("unexpected worktree result")
        };
        let output = Command::new("git")
            .args(["-C", target.worktree_path(), "branch", "--show-current"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), branch);
        if branch == "review" {
            assert_eq!(
                std::fs::read_to_string(Path::new(target.worktree_path()).join("source.txt"))
                    .unwrap(),
                "selected upstream branch\n"
            );
        }
        fixture
            .workspace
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
            .unwrap();
        fixture.tmux_shell(target.session_name(), "created-worktree-opened");
        fixture.workspace.detach();
        wait_kwt_ready(&fixture);
    }
    remote_kwt(&[
        "projects",
        "remove",
        path,
        "--expected-repository",
        project.repository(),
        "--expected-registration",
        project.registration_fingerprint(),
        "--json",
    ]);
    remote_kwt(&["projects", "add", path, "--json"]);
    let operation = fixture
        .workspace
        .create_kwt_worktree(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            path,
            project.registration_fingerprint(),
            "stale",
            None,
            true,
        )
        .unwrap();
    let event = wait_worktree_event(&fixture, operation);
    assert!(
        matches!(event, WorkspaceEvent::KwtWorktreeOperationFailed { message, .. } if message.contains("project changed"))
    );
    let output = Command::new("git")
        .current_dir(project_path)
        .args(["show-ref", "--verify", "refs/heads/stale"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    fixture.workspace.close();
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
#[allow(clippy::too_many_lines)] // Exercise dialog cancellation and owner close on a blocked real SSH probe.
fn cancels_remote_worktree_operations_before_they_mutate() {
    use std::os::unix::fs::PermissionsExt;
    let Some(fixture) =
        Fixture::isolated("native_ssh::kwt::cancels_remote_worktree_operations_before_they_mutate")
    else {
        return;
    };
    let project_path = fixture.root.join("orbit");
    create_project(&project_path);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let path = project_path.to_str().unwrap();
    fixture
        .workspace
        .add_kwt_project(&fixture.host_id, &fixture.endpoint, path)
        .unwrap();
    wait_mutation(&fixture).unwrap();
    let snapshot = fixture.workspace.snapshot();
    let project = &snapshot
        .hosts()
        .iter()
        .find(|h| h.id() == fixture.host_id)
        .unwrap()
        .projects()[0];
    let bin = fixture.root.join("kwt-probe");
    std::fs::create_dir(&bin).unwrap();
    let probe = bin.join("sha256sum");
    std::fs::write(&probe, "#!/bin/sh\nif [ ! -e \"$HOME/probe-claimed\" ]; then\n : > \"$HOME/probe-claimed\"\n while [ ! -e \"$HOME/probe-release\" ]; do sleep .02; done\nfi\nexec /usr/bin/sha256sum \"$@\"\n").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let profile = fixture.root.join("home/.profile");
    let contents = std::fs::read_to_string(&profile).unwrap_or_default();
    std::fs::write(
        &profile,
        format!("{contents}\nexport PATH='{}':\"$PATH\"\n", bin.display()),
    )
    .unwrap();
    let listing = fixture
        .workspace
        .load_kwt_branches(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            path,
            project.registration_fingerprint(),
        )
        .unwrap();
    fixture.wait(|_| fixture.root.join("home/probe-claimed").exists());
    let other = fixture.open_scene();
    assert!(!other.workspace.cancel_kwt_worktree_listing(listing));
    assert!(fixture.workspace.cancel_kwt_worktree_listing(listing));
    let replacement = other
        .workspace
        .load_kwt_branches(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            path,
            project.registration_fingerprint(),
        )
        .unwrap();
    assert!(matches!(
        wait_worktree_event(&other, replacement),
        WorkspaceEvent::KwtBranchesLoaded { .. }
    ));
    // The first cancelled request must settle before arming a fresh blocked probe.
    assert!(matches!(
        wait_worktree_event(&fixture, listing),
        WorkspaceEvent::KwtWorktreeOperationFailed { .. }
    ));
    std::fs::write(fixture.root.join("home/probe-release"), "").unwrap();
    // A different filename keeps the abandoned remote shell from owning this gate.
    std::fs::write(&probe, "#!/bin/sh\n: > \"$HOME/create-probe-started\"\nwhile [ ! -e \"$HOME/create-probe-release\" ]; do sleep .02; done\nexec /usr/bin/sha256sum \"$@\"\n").unwrap();
    fixture
        .workspace
        .create_kwt_worktree(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            path,
            project.registration_fingerprint(),
            "cancelled",
            None,
            true,
        )
        .unwrap();
    fixture.wait(|_| fixture.root.join("home/create-probe-started").exists());
    fixture.workspace.close();
    other.wait(|snapshot| {
        snapshot
            .hosts()
            .iter()
            .any(|host| host.id() == fixture.host_id && !host.kwt_mutating())
    });
    std::fs::write(fixture.root.join("home/create-probe-release"), "").unwrap();
    let output = Command::new("git")
        .current_dir(&project_path)
        .args(["show-ref", "--verify", "refs/heads/cancelled"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    other.attach("review", "after-cancelled-creation");
    other.workspace.close();
}

fn wait_worktree_event(fixture: &Fixture, operation: u64) -> WorkspaceEvent {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        for event in fixture.workspace.drain_events().0 {
            match &event {
                WorkspaceEvent::KwtBranchesLoaded { operation_id, .. }
                | WorkspaceEvent::KwtPullRequestsLoaded { operation_id, .. }
                | WorkspaceEvent::KwtWorktreeRemoved { operation_id, .. }
                | WorkspaceEvent::KwtWorktreeOperationFailed { operation_id, .. }
                    if *operation_id == operation =>
                {
                    return event;
                }
                WorkspaceEvent::KwtWorktreeRemovalReady { authority, .. }
                    if *authority == operation =>
                {
                    return event;
                }
                WorkspaceEvent::KwtWorktreeCreated {
                    navigation_generation,
                    ..
                } if *navigation_generation == operation => return event,
                WorkspaceEvent::Error(message) => panic!("{message}"),
                _ => {}
            }
        }
        assert!(
            Instant::now() < deadline,
            "KWT worktree operation did not settle"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "requires the pinned KWT helper and isolated OpenSSH; run make rust-test-ssh-live"]
#[allow(clippy::too_many_lines)] // One real project through registration, restart, attachment, and removal.
fn registers_refreshes_and_removes_a_remote_project() {
    let Some(fixture) =
        Fixture::isolated("native_ssh::kwt::registers_refreshes_and_removes_a_remote_project")
    else {
        return;
    };
    let project_path = fixture.root.join("orbit 'one'");
    create_project(&project_path);
    fixture.connect();
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id && host.kwt_available() && !host.kwt_refreshing()
        })
    });
    let path = project_path.to_str().unwrap();
    fixture
        .workspace
        .add_kwt_project(&fixture.host_id, &fixture.endpoint, path)
        .unwrap();
    wait_mutation(&fixture).unwrap();
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id
                && !host.kwt_mutating()
                && host.projects().iter().any(|project| project.path() == path)
        })
    });
    remote_kwt_in(path, &["add", "--branch", "feature", "--no-launch"]);
    fixture.workspace.close();
    let fixture = Fixture::new(fixture.root.clone());
    fixture.connect();
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id
                && !host.kwt_refreshing()
                && host.projects().iter().any(|project| project.path() == path)
        })
    });
    let snapshot = fixture.workspace.snapshot();
    let project = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap()
        .projects()
        .iter()
        .find(|project| project.path() == path)
        .unwrap();
    let worktree = project
        .worktrees()
        .iter()
        .find(|item| item.branch() == "feature")
        .unwrap();
    let name = worktree.session_name();
    start_workspace_session(
        &fixture,
        false,
        name,
        worktree.path(),
        worktree.generation(),
    );
    fixture.connect();
    wait_kwt_ready(&fixture);
    let refreshed = fixture.workspace.snapshot();
    let worktree = refreshed
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap()
        .projects()[0]
        .worktrees()
        .iter()
        .find(|item| item.branch() == "feature")
        .unwrap();
    assert!(worktree.tmux_socket_name().is_none(), "{worktree:?}");
    let selection = SessionSelection::kwt_workspace(
        &fixture.host_id,
        &fixture.endpoint,
        name,
        worktree.tmux_attach_mode(),
        worktree.tmux_socket_name().map(str::to_owned),
        worktree.path(),
        worktree.generation().map(str::to_owned),
    );
    fixture.workspace.switch_session(&selection).unwrap();
    fixture.tmux_shell(name, "project-row");
    for (mode, socket) in [
        (
            host::KwtTmuxAttachMode::Direct,
            Some("dedicated".to_owned()),
        ),
        (host::KwtTmuxAttachMode::Protected, None),
    ] {
        let unsupported = SessionSelection::kwt_workspace(
            &fixture.host_id,
            &fixture.endpoint,
            name,
            mode,
            socket,
            worktree.path(),
            worktree.generation().map(str::to_owned),
        );
        assert!(fixture.workspace.switch_session(&unsupported).is_err());
    }
    fixture.tmux_shell(name, "wrong-socket-rejected");

    // A separate controller changes the registration after confirmation was captured.
    remote_kwt(&[
        "projects",
        "remove",
        path,
        "--expected-repository",
        project.repository(),
        "--expected-registration",
        project.registration_fingerprint(),
        "--json",
    ]);
    remote_kwt(&["projects", "add", path, "--json"]);
    fixture
        .workspace
        .remove_kwt_project(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            path,
            project.registration_fingerprint(),
        )
        .unwrap();
    assert!(
        wait_mutation(&fixture)
            .unwrap_err()
            .contains("registration changed")
    );
    fixture.connect();
    wait_kwt_ready(&fixture);
    let snapshot = fixture.workspace.snapshot();
    let project = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap()
        .projects()
        .iter()
        .find(|project| project.path() == path)
        .unwrap();
    fixture
        .workspace
        .remove_kwt_project(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            path,
            project.registration_fingerprint(),
        )
        .unwrap();
    wait_mutation(&fixture).unwrap();
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id && !host.kwt_mutating() && host.projects().is_empty()
        })
    });
    assert!(project_path.join(".git").is_dir());
    fixture.tmux_shell(name, "after-project-removal");
    fixture.workspace.close();
}

fn start_workspace_session(
    fixture: &Fixture,
    kwt_socket: bool,
    name: &str,
    path: &str,
    generation: Option<&str>,
) {
    workspace_tmux(
        fixture,
        kwt_socket,
        &["new-session", "-d", "-s", name, "/bin/sh"],
    );
    workspace_tmux(
        fixture,
        kwt_socket,
        &[
            "set-option",
            "-t",
            name,
            "@kwt-workspace-id",
            &format!("{:x}", Sha256::digest(path.as_bytes())),
        ],
    );
    if let Some(generation) = generation {
        workspace_tmux(
            fixture,
            kwt_socket,
            &[
                "set-option",
                "-t",
                name,
                "@kwt-workspace-generation",
                generation,
            ],
        );
    }
}

pub(super) fn workspace_tmux(fixture: &Fixture, kwt_socket: bool, args: &[&str]) -> String {
    if !kwt_socket {
        return fixture.tmux(args);
    }
    let output = Command::new("/usr/bin/tmux")
        .env_remove("TMUX_TMPDIR")
        .args(["-L", "kwt"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn opens_and_kills_workspaces_on_the_kwt_socket() {
    let Some(fixture) =
        Fixture::isolated("native_ssh::kwt::opens_and_kills_workspaces_on_the_kwt_socket")
    else {
        return;
    };
    workspace_session_lifecycle(&fixture, true);
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn kills_only_confirmed_default_socket_workspace_sessions() {
    let Some(fixture) = Fixture::isolated(
        "native_ssh::kwt::kills_only_confirmed_default_socket_workspace_sessions",
    ) else {
        return;
    };
    workspace_session_lifecycle(&fixture, false);
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn opens_and_kills_kwt_sessions_when_default_inventory_fails() {
    let Some(fixture) = Fixture::isolated(
        "native_ssh::kwt::opens_and_kills_kwt_sessions_when_default_inventory_fails",
    ) else {
        return;
    };
    fixture.connect();
    wait_kwt_ready(&fixture);
    let directory = fixture.root.join("assets");
    std::fs::create_dir(&directory).unwrap();
    remote_kwt(&["workspace", "add", directory.to_str().unwrap()]);
    fixture.connect();
    // Host readiness precedes the asynchronous KWT refresh; the previous empty
    // inventory is still marked available until that refresh starts.
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id
                && host
                    .directory_workspaces()
                    .iter()
                    .any(|row| Path::new(row.path()) == directory)
        })
    });
    let snapshot = fixture.workspace.snapshot();
    let row = &snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap()
        .directory_workspaces()[0];
    start_workspace_session(&fixture, true, row.session_name(), row.path(), None);

    // A real filesystem error breaks only the configured default socket.
    // The executable and canonical KWT server remain healthy.
    let socket_directory = fixture.root.join("tmux");
    std::fs::rename(&socket_directory, fixture.root.join("tmux-saved")).unwrap();
    std::fs::write(&socket_directory, "not a directory").unwrap();
    fixture.connect();
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id
                && host
                    .directory_workspaces()
                    .iter()
                    .any(|row| Path::new(row.path()) == directory && row.session_available())
        })
    });
    let snapshot = fixture.workspace.snapshot();
    let host = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap();
    assert!(host.tmux_diagnostic().is_some(), "{host:?}");
    assert!(host.kwt_diagnostic().is_none(), "{host:?}");
    let row = &host.directory_workspaces()[0];
    assert!(row.session_available(), "{row:?}");
    assert_eq!(row.tmux_socket_name(), Some("kwt"));
    let selection = SessionSelection::kwt_workspace(
        &fixture.host_id,
        &fixture.endpoint,
        row.session_name(),
        row.tmux_attach_mode(),
        row.tmux_socket_name().map(str::to_owned),
        row.path(),
        None,
    );
    // This session has never had a retained client to mask skipped discovery.
    fixture.workspace.switch_session(&selection).unwrap();
    fixture.tmux_shell(selection.session(), "default-inventory-failed");
    fixture.workspace.request_session_kill(&selection).unwrap();
    fixture.wait(|_| fixture.workspace.session_kill_confirmation().is_some());
    fixture.workspace.confirm_session_kill().unwrap();
    fixture.wait(|snapshot| {
        let output = Command::new("/usr/bin/tmux")
            .env_remove("TMUX_TMPDIR")
            .args([
                "-L",
                "kwt",
                "has-session",
                "-t",
                &format!("={}", selection.session()),
            ])
            .output()
            .unwrap();
        !output.status.success()
            && snapshot.hosts().iter().any(|host| {
                host.id() == fixture.host_id
                    && host.directory_workspaces().iter().any(|row| {
                        row.session_name() == selection.session() && !row.session_available()
                    })
            })
    });
    assert!(directory.is_dir());
    fixture.workspace.close();
}

#[allow(clippy::too_many_lines)] // Both workspace kinds through discovery, switching, and confirmed kills.
fn workspace_session_lifecycle(fixture: &Fixture, kwt_socket: bool) {
    if kwt_socket {
        use std::os::unix::fs::PermissionsExt;
        let wrapper = fixture.root.join("tmux-probe");
        std::fs::write(&wrapper, "#!/bin/sh\nif [ -e \"$HOME/fail-tmux\" ] && [ \"$1\" = -V ]; then echo 'tmux probe unavailable' >&2; exit 42; fi\nif [ -e \"$HOME/fail-kwt\" ] && [ \"$1\" = -L ] && [ \"$2\" = kwt ] && [ \"$5\" = list-sessions ]; then echo 'kwt server inventory unavailable' >&2; exit 42; fi\nexec /usr/bin/tmux \"$@\"\n").unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut draft = fixture.workspace.configured_ssh_hosts()[0].draft().clone();
        wrapper.to_str().unwrap().clone_into(&mut draft.tmux_binary);
        fixture
            .workspace
            .save_ssh_host(Some(&fixture.host_id), &draft)
            .unwrap();
    }
    let project_path = fixture.root.join("orbit");
    create_project(&project_path);
    let directory = fixture.root.join("assets");
    std::fs::create_dir(&directory).unwrap();
    fixture.connect();
    wait_kwt_ready(fixture);
    fixture
        .workspace
        .add_kwt_project(
            &fixture.host_id,
            &fixture.endpoint,
            project_path.to_str().unwrap(),
        )
        .unwrap();
    wait_mutation(fixture).unwrap();
    remote_kwt_in(
        project_path.to_str().unwrap(),
        &["add", "--branch", "feature", "--no-launch"],
    );
    remote_kwt(&["workspace", "add", directory.to_str().unwrap()]);
    fixture.connect();
    wait_kwt_inventory(fixture, |host| {
        !host.directory_workspaces().is_empty()
            && host.projects().first().is_some_and(|project| {
                project
                    .worktrees()
                    .iter()
                    .any(|item| item.branch() == "feature")
            })
    });
    let selections = |snapshot: &WorkspaceSnapshot| {
        let host = snapshot
            .hosts()
            .iter()
            .find(|host| host.id() == fixture.host_id)
            .unwrap();
        let worktree = host.projects()[0]
            .worktrees()
            .iter()
            .find(|item| item.branch() == "feature")
            .unwrap();
        let directory = &host.directory_workspaces()[0];
        [
            SessionSelection::kwt_workspace(
                &fixture.host_id,
                &fixture.endpoint,
                worktree.session_name(),
                worktree.tmux_attach_mode(),
                worktree.tmux_socket_name().map(str::to_owned),
                worktree.path(),
                worktree.generation().map(str::to_owned),
            ),
            SessionSelection::kwt_workspace(
                &fixture.host_id,
                &fixture.endpoint,
                directory.session_name(),
                directory.tmux_attach_mode(),
                directory.tmux_socket_name().map(str::to_owned),
                directory.path(),
                None,
            ),
        ]
    };
    let snapshot = fixture.workspace.snapshot();
    for selection in &selections(&snapshot) {
        start_workspace_session(
            fixture,
            kwt_socket,
            selection.session(),
            selection.worktree_path().unwrap(),
            selection.worktree_generation(),
        );
    }
    fixture.connect();
    wait_kwt_ready(fixture);
    let snapshot = fixture.workspace.snapshot();
    for selection in &selections(&snapshot) {
        assert_eq!(selection.tmux_socket_name(), kwt_socket.then_some("kwt"));
        if kwt_socket {
            // A same-name session on the ordinary server must never receive this client or kill.
            fixture.tmux(&["new-session", "-d", "-s", selection.session(), "/bin/sh"]);
        }
        fixture.workspace.switch_session(selection).unwrap();
        fixture.tmux_shell(selection.session(), "workspace-before-kill");
        assert_eq!(
            workspace_tmux(
                fixture,
                kwt_socket,
                &[
                    "display-message",
                    "-p",
                    "-t",
                    selection.session(),
                    "#{session_attached}"
                ]
            ),
            "1"
        );
        fixture.attach("review", "switch-away");
        fixture.connect();
        wait_kwt_ready(fixture);
        fixture.workspace.switch_session(selection).unwrap();
        fixture.tmux_shell(selection.session(), "retained-after-refresh");
        assert_eq!(
            workspace_tmux(
                fixture,
                kwt_socket,
                &[
                    "display-message",
                    "-p",
                    "-t",
                    selection.session(),
                    "#{session_attached}"
                ]
            ),
            "1"
        );
        if kwt_socket && selection.worktree_generation().is_some() {
            for fault in ["fail-kwt", "fail-tmux"] {
                let marker = fixture.root.join("home").join(fault);
                std::fs::write(&marker, "").unwrap();
                fixture.attach("review", "before-failed-probe");
                fixture.connect();
                fixture.wait(|snapshot| {
                    snapshot.hosts().iter().any(|host| {
                        host.id() == fixture.host_id
                            && host.kwt_diagnostic().is_some()
                            && !host.kwt_refreshing()
                    })
                });
                assert!(
                    fixture
                        .workspace
                        .snapshot()
                        .retained_selections()
                        .iter()
                        .any(|retained| retained.session() == selection.session()
                            && retained.tmux_socket_name() == Some("kwt"))
                );
                if fault == "fail-kwt" {
                    fixture.tmux_shell("review", "ordinary-server-still-usable");
                }
                fixture.workspace.switch_session(selection).unwrap();
                fixture.tmux_shell(selection.session(), "retained-without-inventory");
                std::fs::remove_file(marker).unwrap();
                fixture.connect();
                wait_kwt_ready(fixture);
            }
            let project = &snapshot
                .hosts()
                .iter()
                .find(|host| host.id() == fixture.host_id)
                .unwrap()
                .projects()[0];
            fixture
                .workspace
                .remove_kwt_project(
                    &fixture.host_id,
                    &fixture.endpoint,
                    project.repository(),
                    project.path(),
                    project.registration_fingerprint(),
                )
                .unwrap();
            wait_mutation(fixture).unwrap();
            fixture.attach("review", "unregistered-project");
        }
        let live_selection = fixture
            .workspace
            .snapshot()
            .active_selection()
            .filter(|active| active.session() == selection.session())
            .cloned()
            .or_else(|| {
                fixture
                    .workspace
                    .snapshot()
                    .retained_selections()
                    .iter()
                    .find(|retained| retained.session() == selection.session())
                    .cloned()
            })
            .unwrap();
        fixture.workspace.switch_session(&live_selection).unwrap();
        fixture.tmux_shell(selection.session(), "live-client");
        for (mode, socket) in [
            (
                host::KwtTmuxAttachMode::Direct,
                Some("dedicated".to_owned()),
            ),
            (host::KwtTmuxAttachMode::Protected, None),
        ] {
            let unsupported = SessionSelection::kwt_workspace(
                &fixture.host_id,
                &fixture.endpoint,
                selection.session(),
                mode,
                socket,
                selection.worktree_path().unwrap(),
                selection.worktree_generation().map(str::to_owned),
            );
            assert!(
                fixture
                    .workspace
                    .request_session_kill(&unsupported)
                    .is_err()
            );
        }
        fixture
            .workspace
            .request_session_kill(&live_selection)
            .unwrap();
        fixture.wait(|_| fixture.workspace.session_kill_confirmation().is_some());
        fixture.workspace.cancel_session_kill();
        assert!(fixture.workspace.confirm_session_kill().is_err());
        fixture.tmux_shell(selection.session(), "workspace-kill-cancelled");
        fixture
            .workspace
            .request_session_kill(&live_selection)
            .unwrap();
        fixture.wait(|_| fixture.workspace.session_kill_confirmation().is_some());
        fixture.workspace.confirm_session_kill().unwrap();
        fixture.wait(|snapshot| {
            let output = Command::new("/usr/bin/tmux")
                .env(
                    "TMUX_TMPDIR",
                    if kwt_socket {
                        PathBuf::from("/tmp")
                    } else {
                        fixture.root.join("tmux")
                    },
                )
                .args(if kwt_socket {
                    vec!["-L", "kwt"]
                } else {
                    vec![]
                })
                .args(["has-session", "-t", &format!("={}", selection.session())])
                .output()
                .unwrap();
            let host = snapshot
                .hosts()
                .iter()
                .find(|host| host.id() == fixture.host_id)
                .unwrap();
            !output.status.success()
                && host
                    .projects()
                    .iter()
                    .flat_map(workspace::ProjectItem::worktrees)
                    .all(|row| {
                        row.session_name() != selection.session() || !row.session_available()
                    })
                && host.directory_workspaces().iter().all(|row| {
                    row.session_name() != selection.session() || !row.session_available()
                })
        });
        if kwt_socket {
            fixture.tmux(&["has-session", "-t", &format!("={}", selection.session())]);
        }
        assert!(Path::new(selection.worktree_path().unwrap()).is_dir());
    }
    fixture.attach("review", "unrelated-session-survives");
    fixture.workspace.close();
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn removing_host_cancels_in_flight_helper_provisioning() {
    let Some(fixture) =
        Fixture::isolated("native_ssh::kwt::removing_host_cancels_in_flight_helper_provisioning")
    else {
        return;
    };
    cancel_provisioning_on_host_change(&fixture, false);
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn retargeting_host_cancels_in_flight_helper_provisioning() {
    let Some(fixture) = Fixture::isolated(
        "native_ssh::kwt::retargeting_host_cancels_in_flight_helper_provisioning",
    ) else {
        return;
    };
    cancel_provisioning_on_host_change(&fixture, true);
}

fn cancel_provisioning_on_host_change(fixture: &Fixture, retarget: bool) {
    use std::os::unix::fs::PermissionsExt;
    let bin = fixture.root.join("kwt-probe");
    std::fs::create_dir(&bin).unwrap();
    let probe = bin.join("uname");
    std::fs::write(&probe, "#!/bin/sh\nif [ \"$1\" = -s ]; then\n  : > \"$HOME/kwt-probe-started\"\n  while [ ! -e \"$HOME/kwt-probe-release\" ]; do sleep .02; done\nfi\nexec /usr/bin/uname \"$@\"\n").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let profile = fixture.root.join("home/.profile");
    let contents = std::fs::read_to_string(&profile).unwrap_or_default();
    std::fs::write(
        profile,
        format!("{contents}\nexport PATH='{}':\"$PATH\"\n", bin.display()),
    )
    .unwrap();
    fixture.connect();
    fixture.wait(|_| fixture.root.join("home/kwt-probe-started").exists());
    assert_eq!(
        fixture.daemon_status(&fixture.controller_home)["active_leases"],
        1
    );
    assert!(!managed_helper().exists());
    if retarget {
        let mut draft = fixture.workspace.configured_ssh_hosts()[0].draft().clone();
        "other.example".clone_into(&mut draft.hostname);
        fixture
            .workspace
            .save_ssh_host(Some(&fixture.host_id), &draft)
            .unwrap();
    } else {
        fixture.workspace.remove_ssh_host(&fixture.host_id).unwrap();
    }
    // The task owns the final lease while its SSH probe is blocked. Its
    // release proves cancellation settled before we let that probe proceed.
    let deadline = Instant::now() + Duration::from_secs(10);
    while fixture.daemon_status(&fixture.controller_home)["active_leases"] != 0 {
        assert!(
            Instant::now() < deadline,
            "removed host still owns a provisioning lease"
        );
        thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(fixture.root.join("home/kwt-probe-release"), "").unwrap();
    assert!(
        !managed_helper().exists(),
        "cancelled provisioning activated a helper"
    );
    assert!(
        fixture
            .workspace
            .snapshot()
            .hosts()
            .iter()
            .all(|host| host.id() != fixture.host_id)
    );
    fixture.workspace.close();
}

#[track_caller]
pub(super) fn wait_kwt_ready(fixture: &Fixture) {
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id
                && host.kwt_available()
                && !host.kwt_refreshing()
                && host.kwt_diagnostic().is_none()
        })
    });
}

/// Waits for a settled KWT inventory that satisfies `condition`.
///
/// A reconnect publishes `Ready` before it schedules the KWT refresh, and the
/// host keeps its previous inventory until that refresh lands. In that window
/// `wait_kwt_ready` already holds against the old inventory, so a test that
/// changed KWT state on the host must wait for the inventory it expects.
#[track_caller]
pub(super) fn wait_kwt_inventory(
    fixture: &Fixture,
    condition: impl Fn(&workspace::HostItem) -> bool,
) {
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id
                && host.kwt_available()
                && !host.kwt_refreshing()
                && host.kwt_diagnostic().is_none()
                && condition(host)
        })
    });
}

fn wait_mutation(fixture: &Fixture) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        for event in fixture.workspace.drain_events().0 {
            match event {
                WorkspaceEvent::KwtProjectMutationFinished { .. } => return Ok(()),
                WorkspaceEvent::KwtProjectMutationFailed { message, .. } => return Err(message),
                WorkspaceEvent::Error(message) => panic!("{message}"),
                _ => {}
            }
        }
        assert!(
            Instant::now() < deadline,
            "KWT project operation did not settle"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn managed_helper() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap())
        .join(".ghosthub/helpers/kwt")
        .join(env!("GHOSTHUB_KWT_REVISION"))
        .join("kwt")
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn repairs_the_remote_helper_and_scopes_failure_away_from_terminals() {
    let Some(fixture) = Fixture::isolated(
        "native_ssh::kwt::repairs_the_remote_helper_and_scopes_failure_away_from_terminals",
    ) else {
        return;
    };
    let helper = managed_helper();
    assert!(!helper.exists());
    fixture.connect();
    wait_kwt_ready(&fixture);
    let expected = std::fs::read(&helper).unwrap();
    assert_eq!(
        expected,
        super::super::bundled_remote_kwt()
            .into_iter()
            .find(|(target, _)| *target
                == if cfg!(target_arch = "aarch64") {
                    host::RemoteKwtTarget::LinuxArm64
                } else {
                    host::RemoteKwtTarget::LinuxAmd64
                })
            .unwrap()
            .1
            .bytes()
    );

    let corrupt = helper.with_extension("corrupt");
    std::fs::write(&corrupt, b"#!/bin/sh\nexit 99\n").unwrap();
    std::fs::rename(corrupt, &helper).unwrap();
    fixture.connect();
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id && host.kwt_available() && !host.kwt_refreshing()
        }) && std::fs::read(&helper).is_ok_and(|bytes| bytes == expected)
    });
    assert_eq!(std::fs::read(&helper).unwrap(), expected);

    let project_path = fixture.root.join("orbit");
    create_project(&project_path);
    fixture
        .workspace
        .add_kwt_project(
            &fixture.host_id,
            &fixture.endpoint,
            project_path.to_str().unwrap(),
        )
        .unwrap();
    wait_mutation(&fixture).unwrap();
    let directory = helper.parent().unwrap();
    let saved = directory.with_extension("saved");
    std::fs::rename(directory, &saved).unwrap();
    std::fs::write(directory, b"fixture blocks helper directory").unwrap();
    fixture.connect();
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id
                && !host.kwt_refreshing()
                && host.kwt_diagnostic().is_some()
        })
    });
    assert!(
        fixture
            .workspace
            .snapshot()
            .hosts()
            .iter()
            .find(|host| host.id() == fixture.host_id)
            .unwrap()
            .projects()
            .iter()
            .any(|project| project.path() == project_path.to_str().unwrap())
    );
    fixture.attach("review", "helper-unavailable");
    std::fs::remove_file(directory).unwrap();
    std::fs::rename(saved, directory).unwrap();
    fixture.connect();
    wait_kwt_ready(&fixture);
    fixture
        .workspace
        .add_kwt_project(&fixture.host_id, &fixture.endpoint, "/does-not-exist")
        .unwrap();
    assert!(wait_mutation(&fixture).is_err());
    fixture.attach("notes 'one'", "after-rejected-add");
    fixture.workspace.close();
}

fn create_project(project_path: &Path) {
    std::fs::create_dir(project_path).unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Fixture"],
        vec!["config", "user.email", "fixture@example.com"],
        vec![
            "remote",
            "add",
            "origin",
            "https://example.com/team/orbit.git",
        ],
        vec!["commit", "--allow-empty", "-m", "Initial"],
    ] {
        let output = Command::new("git")
            .current_dir(project_path)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
}

fn remote_kwt(args: &[&str]) -> Vec<u8> {
    remote_kwt_in("/", args)
}

fn remote_kwt_in(directory: &str, args: &[&str]) -> Vec<u8> {
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    let command = std::iter::once(managed_helper().to_str().unwrap().to_owned())
        .chain(args.iter().map(|arg| (*arg).to_owned()))
        .map(|arg| quote(&arg))
        .collect::<Vec<_>>()
        .join(" ");
    let command = format!("cd {} && {}", quote(directory), command);
    let output = Command::new("ssh")
        .args(["studio.example", &command])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    output.stdout
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn a_successful_registration_survives_failed_reconciliation() {
    use std::os::unix::fs::PermissionsExt;
    let Some(fixture) = Fixture::isolated(
        "native_ssh::kwt::a_successful_registration_survives_failed_reconciliation",
    ) else {
        return;
    };
    fixture.connect();
    wait_kwt_ready(&fixture);
    let project_path = fixture.root.join("orbit");
    create_project(&project_path);
    let bin = fixture.root.join("kwt-probe");
    std::fs::create_dir(&bin).unwrap();
    let probe = bin.join("sha256sum");
    std::fs::write(&probe, "#!/bin/sh\n[ ! -e \"$HOME/deny-kwt-probe\" ] || exit 1\n: > \"$HOME/deny-kwt-probe\"\nexec /usr/bin/sha256sum \"$@\"\n").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let profile = fixture.root.join("home/.profile");
    let contents = std::fs::read_to_string(&profile).unwrap_or_default();
    std::fs::write(
        profile,
        format!("{contents}\nexport PATH='{}':\"$PATH\"\n", bin.display()),
    )
    .unwrap();
    fixture
        .workspace
        .add_kwt_project(
            &fixture.host_id,
            &fixture.endpoint,
            project_path.to_str().unwrap(),
        )
        .unwrap();
    wait_mutation(&fixture).unwrap();
    let snapshot = fixture.workspace.snapshot();
    let host = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap();
    assert!(host.kwt_diagnostic().is_some());
    assert!(
        host.projects()
            .iter()
            .any(|project| project.path() == project_path.to_str().unwrap())
    );
    assert!(!host.kwt_mutating());
    fixture.attach("review", "registration-committed");
    std::fs::remove_file(probe).unwrap();
    fixture.connect();
    wait_kwt_ready(&fixture);
    assert!(
        fixture
            .workspace
            .snapshot()
            .hosts()
            .iter()
            .find(|host| host.id() == fixture.host_id)
            .unwrap()
            .projects()
            .iter()
            .any(|project| project.path() == project_path.to_str().unwrap())
    );
    fixture.workspace.close();
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
#[allow(clippy::too_many_lines)] // Exercise one registered directory through the public navigation and kill actions.
fn opens_idle_directories_and_reuses_the_attached_client() {
    let Some(fixture) =
        Fixture::isolated("native_ssh::kwt::opens_idle_directories_and_reuses_the_attached_client")
    else {
        return;
    };
    let directory = fixture.root.join("assets 'one'");
    std::fs::create_dir(&directory).unwrap();
    fixture.connect();
    wait_kwt_ready(&fixture);
    remote_kwt(&["workspace", "add", directory.to_str().unwrap()]);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let selection = || {
        let snapshot = fixture.workspace.snapshot();
        let host = snapshot
            .hosts()
            .iter()
            .find(|host| host.id() == fixture.host_id)
            .unwrap();
        let row = &host.directory_workspaces()[0];
        SessionSelection::kwt_workspace(
            &fixture.host_id,
            &fixture.endpoint,
            row.session_name(),
            row.tmux_attach_mode(),
            row.tmux_socket_name().map(str::to_owned),
            row.path(),
            None,
        )
    };
    let initial = selection();
    fixture.workspace.switch_session(&initial).unwrap();
    fixture.tmux_shell(initial.session(), "idle-directory-opened");
    fixture.hyperlink_probe();
    fixture
        .workspace
        .send_key(KeyInput::text(
            "printf 'directory-%s\\n' \"$PWD\"",
            Modifiers::default(),
        ))
        .unwrap();
    fixture
        .workspace
        .send_key(KeyInput::named(NamedKey::Enter, Modifiers::default()))
        .unwrap();
    fixture.wait(|_| {
        fixture
            .terminal_text()
            .contains(&format!("directory-{}", directory.display()))
    });
    assert_eq!(selection().tmux_socket_name(), Some("kwt"));
    let client = workspace_tmux(&fixture, true, &["list-clients", "-F", "#{client_pid}"]);
    assert!(!client.is_empty());
    fixture.attach("review", "other-session");
    fixture.workspace.switch_session(&selection()).unwrap();
    fixture.tmux_shell(initial.session(), "retained-directory-returned");
    assert_eq!(
        workspace_tmux(&fixture, true, &["list-clients", "-F", "#{client_pid}"]),
        client
    );
    fixture.workspace.detach();
    workspace_tmux(&fixture, true, &["has-session", "-t", initial.session()]);
    fixture.workspace.switch_session(&selection()).unwrap();
    fixture.tmux_shell(initial.session(), "directory-reattached");
    fixture
        .workspace
        .request_session_kill(&selection())
        .unwrap();
    fixture.wait(|_| fixture.workspace.session_kill_confirmation().is_some());
    fixture.workspace.confirm_session_kill().unwrap();
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id
                && host.directory_workspaces().iter().any(|row| {
                    row.path() == directory.to_str().unwrap() && !row.session_available()
                })
        })
    });
    let idle = selection();
    fixture.workspace.switch_session(&idle).unwrap();
    fixture.tmux_shell(initial.session(), "killed-directory-reopened");
    fixture.workspace.detach();
    // Keep the app's captured row while removing the authoritative registration.
    workspace_tmux(&fixture, true, &["kill-session", "-t", initial.session()]);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let stale = selection();
    remote_kwt(&["workspace", "remove", "assets 'one'"]);
    fixture.workspace.switch_session(&stale).unwrap();
    fixture.wait_for_error("directory workspace identity changed");
    assert!(directory.is_dir());
    assert!(fixture.workspace.snapshot().active_selection().is_none());
    fixture.workspace.close();
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn opens_idle_worktrees_and_reuses_the_attached_client() {
    let Some(fixture) =
        Fixture::isolated("native_ssh::kwt::opens_idle_worktrees_and_reuses_the_attached_client")
    else {
        return;
    };
    let project_path = fixture.root.join("orbit 'one'");
    create_project(&project_path);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let path = project_path.to_str().unwrap();
    fixture
        .workspace
        .add_kwt_project(&fixture.host_id, &fixture.endpoint, path)
        .unwrap();
    wait_mutation(&fixture).unwrap();
    remote_kwt_in(path, &["add", "--branch", "feature", "--no-launch"]);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let snapshot = fixture.workspace.snapshot();
    let host = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap();
    let project = &host.projects()[0];
    let worktree = project
        .worktrees()
        .iter()
        .find(|item| item.branch() == "feature")
        .unwrap();
    assert!(!worktree.session_available());
    let open = || {
        fixture.workspace.open_kwt_worktree(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            project.path(),
            project.registration_fingerprint(),
            worktree.path(),
            worktree.generation(),
            worktree.session_name(),
            worktree.tmux_socket_name(),
            worktree.tmux_attach_mode(),
        )
    };
    open().unwrap();
    fixture.tmux_shell(worktree.session_name(), "idle-worktree-opened");
    fixture.hyperlink_probe();
    let client = workspace_tmux(&fixture, true, &["list-clients", "-F", "#{client_pid}"]);
    assert!(!client.is_empty());
    open().unwrap();
    fixture.tmux_shell(worktree.session_name(), "same-client-reopened");
    assert_eq!(
        workspace_tmux(&fixture, true, &["list-clients", "-F", "#{client_pid}"]),
        client
    );
    fixture.attach("review", "other-session");
    open().unwrap();
    fixture.tmux_shell(worktree.session_name(), "retained-worktree-returned");
    assert_eq!(
        workspace_tmux(&fixture, true, &["list-clients", "-F", "#{client_pid}"]),
        client
    );
    fixture.workspace.detach();
    workspace_tmux(
        &fixture,
        true,
        &["has-session", "-t", worktree.session_name()],
    );
    workspace_tmux(
        &fixture,
        true,
        &["kill-session", "-t", worktree.session_name()],
    );
    fixture.connect();
    wait_kwt_ready(&fixture);
    open().unwrap();
    fixture.tmux_shell(worktree.session_name(), "killed-worktree-reopened");
    fixture.workspace.detach();
    // A changed registration must reject the captured row before starting a client.
    remote_kwt(&[
        "projects",
        "remove",
        path,
        "--expected-repository",
        project.repository(),
        "--expected-registration",
        project.registration_fingerprint(),
        "--json",
    ]);
    remote_kwt(&["projects", "add", path, "--json"]);
    open().unwrap();
    fixture.wait_for_error("worktree identity changed");
    fixture.workspace.close();
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn reconnect_restores_the_worktree_client_on_the_kwt_server() {
    let Some(fixture) = Fixture::isolated(
        "native_ssh::kwt::reconnect_restores_the_worktree_client_on_the_kwt_server",
    ) else {
        return;
    };
    let project_path = fixture.root.join("orbit");
    create_project(&project_path);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let path = project_path.to_str().unwrap();
    remote_kwt(&["projects", "add", path, "--json"]);
    remote_kwt_in(path, &["add", "--branch", "feature", "--no-launch"]);
    fixture.connect();
    fixture.wait(|snapshot| {
        snapshot.hosts().iter().any(|host| {
            host.id() == fixture.host_id
                && host.projects().iter().any(|project| {
                    project.path() == path
                        && project
                            .worktrees()
                            .iter()
                            .any(|worktree| worktree.branch() == "feature")
                })
        })
    });
    let snapshot = fixture.workspace.snapshot();
    let project = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap()
        .projects()
        .iter()
        .find(|project| project.path() == path)
        .unwrap();
    let worktree = project
        .worktrees()
        .iter()
        .find(|worktree| worktree.branch() == "feature")
        .unwrap();
    fixture
        .workspace
        .open_kwt_worktree(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            project.path(),
            project.registration_fingerprint(),
            worktree.path(),
            worktree.generation(),
            worktree.session_name(),
            worktree.tmux_socket_name(),
            worktree.tmux_attach_mode(),
        )
        .unwrap();
    fixture.tmux_shell(worktree.session_name(), "kwt-before-loss");
    fixture.tmux(&[
        "new-session",
        "-d",
        "-s",
        worktree.session_name(),
        "/bin/sh",
    ]);
    fixture.interrupt_ssh();
    fixture.connect();
    fixture.tmux_shell(worktree.session_name(), "kwt-after-reconnect");
    assert!(fixture.terminal_text().contains("kwt-before-loss"));
    assert_eq!(
        fixture
            .workspace
            .snapshot()
            .active_selection()
            .unwrap()
            .tmux_socket_name(),
        Some("kwt")
    );
    assert!(
        fixture
            .tmux(&[
                "list-clients",
                "-t",
                &format!("={}", worktree.session_name()),
                "-F",
                "#{client_pid}"
            ])
            .is_empty()
    );
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
fn opens_idle_worktree_with_destroy_unattached() {
    let Some(fixture) =
        Fixture::isolated("native_ssh::kwt::opens_idle_worktree_with_destroy_unattached")
    else {
        return;
    };
    std::fs::write(
        fixture.root.join("home/.tmux.conf"),
        "set -g destroy-unattached on\n",
    )
    .unwrap();
    let project_path = fixture.root.join("orbit");
    create_project(&project_path);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let path = project_path.to_str().unwrap();
    remote_kwt(&["projects", "add", path, "--json"]);
    remote_kwt_in(path, &["add", "--branch", "feature", "--no-launch"]);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let snapshot = fixture.workspace.snapshot();
    let host = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap();
    let project = &host.projects()[0];
    let worktree = project
        .worktrees()
        .iter()
        .find(|row| row.branch() == "feature")
        .unwrap();
    fixture
        .workspace
        .open_kwt_worktree(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            project.path(),
            project.registration_fingerprint(),
            worktree.path(),
            worktree.generation(),
            worktree.session_name(),
            worktree.tmux_socket_name(),
            worktree.tmux_attach_mode(),
        )
        .unwrap();
    fixture.tmux_shell(worktree.session_name(), "destroy-unattached-open");
    assert_eq!(
        workspace_tmux(
            &fixture,
            true,
            &[
                "show-options",
                "-Av",
                "-t",
                worktree.session_name(),
                "destroy-unattached"
            ]
        )
        .trim(),
        "on"
    );
    fixture.workspace.detach();
    fixture.wait(|_| {
        !Command::new("/usr/bin/tmux")
            .env_remove("TMUX_TMPDIR")
            .args(["-L", "kwt", "has-session", "-t", worktree.session_name()])
            .output()
            .unwrap()
            .status
            .success()
    });
    fixture.workspace.close();
}

#[test]
#[ignore = "requires pinned helpers and isolated OpenSSH; run make rust-test-ssh-live"]
#[allow(clippy::too_many_lines)] // Follow the legacy session through kill, migration, and client reuse.
fn kwt_open_preserves_an_existing_default_server_worktree() {
    let Some(fixture) = Fixture::isolated(
        "native_ssh::kwt::kwt_open_preserves_an_existing_default_server_worktree",
    ) else {
        return;
    };
    let project_path = fixture.root.join("orbit");
    create_project(&project_path);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let path = project_path.to_str().unwrap();
    remote_kwt(&["projects", "add", path, "--json"]);
    remote_kwt_in(path, &["add", "--branch", "legacy", "--no-launch"]);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let snapshot = fixture.workspace.snapshot();
    let host = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap();
    let worktree = host.projects()[0]
        .worktrees()
        .iter()
        .find(|item| item.branch() == "legacy")
        .unwrap();
    start_workspace_session(
        &fixture,
        false,
        worktree.session_name(),
        worktree.path(),
        worktree.generation(),
    );
    let before = fixture.tmux(&[
        "display-message",
        "-p",
        "-t",
        worktree.session_name(),
        "#{pid}|#{session_id}|#{session_created}",
    ]);
    fixture.connect();
    wait_kwt_ready(&fixture);
    let snapshot = fixture.workspace.snapshot();
    let host = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap();
    let project = &host.projects()[0];
    let worktree = project
        .worktrees()
        .iter()
        .find(|item| item.branch() == "legacy")
        .unwrap();
    assert_eq!(worktree.tmux_socket_name(), None);
    fixture
        .workspace
        .open_kwt_worktree(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            project.path(),
            project.registration_fingerprint(),
            worktree.path(),
            worktree.generation(),
            worktree.session_name(),
            worktree.tmux_socket_name(),
            worktree.tmux_attach_mode(),
        )
        .unwrap();
    fixture.tmux_shell(worktree.session_name(), "default-worktree-open");
    assert_eq!(
        fixture.tmux(&[
            "display-message",
            "-p",
            "-t",
            worktree.session_name(),
            "#{pid}|#{session_id}|#{session_created}"
        ]),
        before
    );
    let selection = fixture
        .workspace
        .snapshot()
        .active_selection()
        .unwrap()
        .clone();
    fixture.workspace.request_session_kill(&selection).unwrap();
    fixture.wait(|_| fixture.workspace.session_kill_confirmation().is_some());
    fixture.workspace.confirm_session_kill().unwrap();
    fixture.wait(|snapshot| {
        snapshot.active_selection().is_none()
            && snapshot
                .hosts()
                .iter()
                .find(|host| host.id() == fixture.host_id)
                .unwrap()
                .projects()[0]
                .worktrees()
                .iter()
                .find(|row| row.branch() == "legacy")
                .is_some_and(|row| !row.session_available())
    });
    fixture
        .workspace
        .open_kwt_worktree(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            project.path(),
            project.registration_fingerprint(),
            worktree.path(),
            worktree.generation(),
            worktree.session_name(),
            worktree.tmux_socket_name(),
            worktree.tmux_attach_mode(),
        )
        .unwrap();
    fixture.tmux_shell(worktree.session_name(), "legacy-reopened-on-kwt");
    let snapshot = fixture.workspace.snapshot();
    let row = snapshot
        .hosts()
        .iter()
        .find(|host| host.id() == fixture.host_id)
        .unwrap()
        .projects()[0]
        .worktrees()
        .iter()
        .find(|row| row.branch() == "legacy")
        .unwrap();
    assert_eq!(row.tmux_socket_name(), Some("kwt"));
    assert!(row.session_available());
    let client = workspace_tmux(&fixture, true, &["list-clients", "-F", "#{client_pid}"]);
    fixture.attach("review", "legacy-retained");
    fixture
        .workspace
        .open_kwt_worktree(
            &fixture.host_id,
            &fixture.endpoint,
            project.repository(),
            project.path(),
            project.registration_fingerprint(),
            row.path(),
            row.generation(),
            row.session_name(),
            row.tmux_socket_name(),
            row.tmux_attach_mode(),
        )
        .unwrap();
    fixture.tmux_shell(row.session_name(), "legacy-client-reused");
    assert_eq!(
        workspace_tmux(&fixture, true, &["list-clients", "-F", "#{client_pid}"]),
        client
    );
    fixture.workspace.close();
}
