//! The window a plain tmux session ended in. It stays on that session
//! until the person opens something, so it can offer the copy kwt saved.

use std::sync::Arc;

use crate::{
    Scene, Workspace, WorkspaceContent, current_remote_context, is_local_host_id, saved_sessions,
    scene,
};

/// Whether tmux's last word to its client was that the session or its
/// server ended, as opposed to a detach or a client that was killed. tmux
/// prints the reason last, after leaving the alternate screen on the same
/// line; over SSH a closing banner follows it.
pub(crate) fn tmux_session_ended(output_tail: &str) -> bool {
    output_tail
        .split(['\r', '\n'])
        .map(str::trim)
        .rfind(|line| !line.is_empty() && !is_ssh_closing_banner(line))
        .is_some_and(|line| {
            [
                "[exited]",
                "[server exited]",
                "[server exited unexpectedly]",
            ]
            .iter()
            .any(|reason| line.ends_with(reason))
        })
}

fn is_ssh_closing_banner(line: &str) -> bool {
    (line.starts_with("Connection to ") || line.starts_with("Shared connection to "))
        && line.ends_with(" closed.")
}

pub(crate) fn show(scene: &Scene, host_id: &str, endpoint: &str, session: &str) {
    scene::set_scene_state(
        scene,
        WorkspaceContent::SessionEnded {
            host_id: host_id.to_owned(),
            endpoint: endpoint.to_owned(),
            session: session.to_owned(),
        },
    );
}

/// Read the host's sessions and saved copies again. kwt records a stopped
/// server's sessions as saved copies when it next lists them, and a copy is
/// offered only once the session list no longer shows its name.
pub(crate) fn refresh_host(scene: &Arc<Scene>, host_id: &str) {
    if is_local_host_id(host_id) {
        // Refreshing the local host lists its saved copies too.
        let _ = Workspace {
            scene: Arc::clone(scene),
        }
        .refresh_reanchored();
        return;
    }
    let Some((snapshot, generation)) = ({
        let entries = scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.get(host_id).and_then(|entry| {
            current_remote_context(entry)
                .map(|context| (context.snapshot.clone(), entry.generation))
        })
    }) else {
        return;
    };
    let task_scene = Arc::clone(scene);
    let host_id = host_id.to_owned();
    let _ = scene.runtime.refresh_runtime.spawn(
        "ghosthub-ended-session-refresh",
        Box::new(move || {
            // Publishing a new inventory generation would invalidate an in-flight open.
            let _operation = task_scene
                .runtime
                .session_operations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            saved_sessions::refresh_remote_inventory(&task_scene, &host_id, generation, &snapshot);
            saved_sessions::refresh_remote(&task_scene, &host_id);
        }),
    );
}

/// A removed host has nothing left to restore.
pub(crate) fn forget_host(scene: &Scene, host_id: &str) {
    forget(scene, |ended_host, _, _| ended_host == host_id);
}

/// A session the person killed did not end on its own, and its saved copy
/// is deleted with it. Its client can exit before the kill is recorded.
pub(crate) fn forget_remote_session(scene: &Scene, host_id: &str, session: &str) {
    forget(scene, |ended_host, _, ended_session| {
        ended_host == host_id && ended_session == session
    });
}

/// As [`forget_remote_session`], for a kill on this machine.
pub(crate) fn forget_local_session(scene: &Scene, endpoint: &str, session: &str) {
    forget(scene, |ended_host, ended_endpoint, ended_session| {
        is_local_host_id(ended_host) && ended_endpoint == endpoint && ended_session == session
    });
}

fn forget(scene: &Scene, matches: impl Fn(&str, &str, &str) -> bool) {
    let inventory = scene
        .runtime
        .inventory_state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    // Checked and replaced under one lock, so a view opened meanwhile stays.
    let mut state = scene
        .state
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !matches!(
        &*state,
        WorkspaceContent::SessionEnded { host_id, endpoint, session }
            if matches(host_id, endpoint, session)
    ) {
        return;
    }
    *state = inventory;
    drop(state);
    scene::bump_scene_revision(scene);
}

#[cfg(test)]
mod tests {
    use super::{show, tmux_session_ended};
    use crate::{Appearance, Workspace, WorkspaceContent, WorkspaceSnapshot};

    #[test]
    fn killing_a_session_clears_the_notice_that_it_ended() {
        let workspace = Workspace::preview(WorkspaceSnapshot::ready(
            Appearance::default(),
            "Ubuntu",
            Vec::new(),
        ));
        let snapshot = host::HostSnapshot::test_fixture("Ubuntu", "boot-id", 42, Vec::new());
        let identity = session::SessionIdentity::new(100, "$1", 200);
        let kill = |name: &str, socket_name: Option<&str>| {
            workspace.finish_killed_presentation(
                snapshot.endpoint(),
                snapshot.runtime(),
                &identity,
                name,
                socket_name,
            );
        };
        let notice_shown = || {
            matches!(
                workspace.snapshot().content(),
                WorkspaceContent::SessionEnded { session, .. } if session == "work"
            )
        };
        // The killed session's client can exit before the kill is recorded.
        show(&workspace.scene, "local", "Ubuntu", "work");

        // Another session, or one of that name on another tmux server.
        kill("scratch", None);
        kill("work", Some("kwt"));
        assert!(notice_shown());

        kill("work", None);
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::Ready { .. }
        ));
    }

    #[test]
    fn only_tmux_reporting_the_session_or_server_gone_counts_as_ended() {
        // The reason follows the alternate-screen exit on one line.
        assert!(tmux_session_ended(
            "[work] 0:zsh* \"host\" 15:28\x1b(B\x1b[m\x1b[H\x1b[2J\x1b[?1049l\x1b[?2031l[exited]\r\n"
        ));
        assert!(tmux_session_ended("\x1b[?1049l[server exited]\r\n"));
        assert!(tmux_session_ended("[server exited unexpectedly]\r\n"));
        // Over SSH, with and without a shared connection.
        assert!(tmux_session_ended(
            "\x1b[?1049l[exited]\r\nConnection to studio.example closed.\r\n"
        ));
        assert!(tmux_session_ended(
            "\x1b[?1049l[exited]\r\nShared connection to studio.example closed.\r\n"
        ));

        assert!(!tmux_session_ended(
            "\x1b[?1049l[detached (from session work)]\r\n"
        ));
        assert!(!tmux_session_ended(
            "\x1b[?1049l[detached (from session work)]\r\nConnection to studio.example closed.\r\n"
        ));
        // Only the last line counts: earlier output can say anything.
        assert!(!tmux_session_ended(
            "[exited]\r\n[detached (from session work)]\r\n"
        ));
        // A client that was killed says nothing.
        assert!(!tmux_session_ended("$ make test\r\nok\r\n"));
        assert!(!tmux_session_ended(""));
    }
}
