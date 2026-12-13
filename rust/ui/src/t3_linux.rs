//! One ephemeral `WebKitGTK` process per SSH thread window. Loading GTK in a
//! helper keeps its event loop and optional system libraries out of GPUI.
use std::collections::HashSet;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::thread::{self, JoinHandle};

use workspace::{T3PreparedEndpoint, T3ViewLease, Workspace};

use super::t3_webview_policy::{PINNED_THREAD_SCRIPT, appearance_apply_script};

pub(super) struct ThreadWindow {
    host_id: String,
    lease: T3ViewLease,
    // The viewer watches for EOF when the scene closes or the host disconnects.
    _control: UnixStream,
    worker: JoinHandle<()>,
}

impl ThreadWindow {
    pub(super) fn open(
        host_id: String,
        prepared: T3PreparedEndpoint,
        url: String,
        workspace: Workspace,
        failed: impl FnOnce(String) + Send + 'static,
    ) -> io::Result<Self> {
        let lease = prepared
            .listener_lease
            .filter(|lease| lease.origin() == &prepared.origin)
            .ok_or(io::ErrorKind::NotConnected)?;
        let reservation = lease.reserve_viewer_port()?;
        let (control, input) = UnixStream::pair()?;
        let writer = control.try_clone()?;
        let id = host_id.clone();
        let worker = thread::Builder::new()
            .name("ghosthub-t3-window".into())
            .spawn(move || {
                let appearance = workspace.resolved_t3_appearance_payload("dark");
                let snapshot = workspace.snapshot();
                let Some(host) = snapshot
                    .t3_hosts()
                    .find(|host| host.id() == id && host.is_ssh())
                else {
                    return;
                };
                let session = prepared.session_cookie;
                let payload = serde_json::json!({
                    "url": url,
                    "host": host.name(),
                    "cookie": {
                        "name": session.name,
                        "value": session.value,
                        "path": session.path,
                        "secure": session.is_secure,
                    },
                    "script": format!("{PINNED_THREAD_SCRIPT}\n{}", appearance_apply_script(&appearance, false)),
                });
                drop(snapshot);
                drop(workspace);
                if let Err(error) = run(reservation, &payload, input, writer) {
                    failed(error.to_string());
                }
            })?;
        Ok(Self {
            host_id,
            lease,
            _control: control,
            worker,
        })
    }

    pub(super) fn is_active(&self, ready: &HashSet<String>) -> bool {
        ready.contains(&self.host_id) && self.lease.is_attached() && !self.worker.is_finished()
    }
}

fn run(
    reservation: OwnedFd,
    payload: &serde_json::Value,
    input: UnixStream,
    mut writer: UnixStream,
) -> io::Result<()> {
    let mut child = Command::new("/usr/bin/python3")
        .args(["-I", "-c", include_str!("t3_linux.py")])
        .stdin(Stdio::from(OwnedFd::from(input)))
        .stdout(Stdio::from(reservation))
        .spawn()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::other(
                "Opening SSH threads requires Python 3 with PyGObject and WebKitGTK 4.1.",
            ),
            _ => error,
        })?;
    let sent = writeln!(writer, "{payload}");
    if sent.is_err() {
        let _ = writer.shutdown(std::net::Shutdown::Write);
    }
    drop(writer);
    let status = child.wait()?;
    if status.code() == Some(2) {
        return Err(io::Error::other(
            "Install PyGObject and WebKitGTK 4.1 to open SSH threads.",
        ));
    }
    if !status.success() || sent.is_err() {
        return Err(io::Error::other(
            "Could not open the T3 Code window. Reopen the thread to retry.",
        ));
    }
    Ok(())
}
