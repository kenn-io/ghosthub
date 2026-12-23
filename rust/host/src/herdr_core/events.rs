//! Live change subscription over `herdr-core connect`.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{EVENTS_MARKER, EVENTS_REQUEST};
use crate::command_process::{self, CommandContainment};
use crate::{CancellationToken, RemoteTmuxError};

const MAX_LINE: u64 = 1024 * 1024;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Events that can add, remove, move, or rename a Herdr Core terminal or tab.
/// High-frequency status/size/foreground events move nothing.
const RELEVANT_EVENTS: [&str; 7] = [
    "doc",
    "created",
    "restarted",
    "finished",
    "removed",
    "labels",
    "title",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Changed,
}

pub struct EventStream {
    containment: CommandContainment,
    child: Child,
    events: Receiver<Result<Event, String>>,
}

impl EventStream {
    /// Start `herdr-core connect` and subscribe to change events.
    ///
    /// # Errors
    ///
    /// Returns a process, transport, or subscription startup failure.
    #[allow(
        clippy::too_many_lines,
        reason = "Startup, pipe draining, and JSON-RPC subscription share teardown."
    )]
    pub fn start(
        plan: &session::HerdrCorePlan,
        cancellation: &CancellationToken,
    ) -> Result<Self, RemoteTmuxError> {
        let io_error = |error: std::io::Error| RemoteTmuxError::transport(error.to_string());
        let mut command = Command::new(plan.program());
        command
            .args(plan.args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command_process::prepare(&mut command);
        let mut child = command.spawn().map_err(io_error)?;
        let containment = match CommandContainment::attach(&mut child) {
            Ok(containment) => containment,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io_error(error));
            }
        };
        let (writer, events) = sync_channel(16);
        let mut stream = Self {
            containment,
            child,
            events,
        };
        let mut input = stream
            .child
            .stdin
            .take()
            .ok_or_else(|| RemoteTmuxError::transport("Herdr Core input unavailable"))?;
        let output = stream
            .child
            .stdout
            .take()
            .ok_or_else(|| RemoteTmuxError::transport("Herdr Core output unavailable"))?;
        let errors = stream
            .child
            .stderr
            .take()
            .ok_or_else(|| RemoteTmuxError::transport("Herdr Core errors unavailable"))?;

        let error_text = Arc::new(Mutex::new(Vec::new()));
        let capture = Arc::clone(&error_text);
        let stderr = thread::Builder::new()
            .name("herdr-core-errors".into())
            .spawn(move || {
                let mut reader = BufReader::new(errors);
                let mut bytes = [0; 1024];
                while let Ok(count @ 1..) = reader.read(&mut bytes) {
                    let mut text = capture
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let remaining = 4096_usize.saturating_sub(text.len());
                    text.extend_from_slice(&bytes[..count.min(remaining)]);
                }
            })
            .map_err(io_error)?;

        // Write the subscribe request immediately; keep stdin open until the
        // child or stream shuts down so `herdr-core connect` stays connected.
        let (stop_stdin_tx, stop_stdin_rx) = sync_channel::<()>(1);
        thread::Builder::new()
            .name("herdr-core-input".into())
            .spawn(move || {
                let mut request = EVENTS_REQUEST.as_bytes().to_vec();
                request.push(b'\n');
                if input.write_all(&request).is_ok() {
                    let _ = input.flush();
                    let _ = stop_stdin_rx.recv();
                }
            })
            .map_err(io_error)?;

        let (ready, startup) = sync_channel(1);
        let output_errors = Arc::clone(&error_text);
        thread::Builder::new()
            .name("herdr-core-output".into())
            .spawn(move || {
                let _keep_stdin = stop_stdin_tx;
                let mut output = BufReader::new(output);
                let mut saw_marker = false;
                let mut subscribed = false;
                let mut ready = Some(ready);
                loop {
                    let mut line = Vec::new();
                    match output
                        .by_ref()
                        .take(MAX_LINE + 1)
                        .read_until(b'\n', &mut line)
                    {
                        Ok(0) => break,
                        Ok(_) if line.len() as u64 > MAX_LINE => {
                            let _ = writer.send(Err("Cannot update this Herdr tab.".into()));
                            return;
                        }
                        Ok(_) => {
                            let trimmed = line.strip_suffix(b"\n").unwrap_or(&line);
                            let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
                            if trimmed.is_empty() {
                                continue;
                            }
                            if !saw_marker {
                                if trimmed == EVENTS_MARKER.as_bytes() {
                                    saw_marker = true;
                                }
                                continue;
                            }
                            let Ok(message) = serde_json::from_slice::<RpcMessage>(trimmed) else {
                                let _ = writer.send(Err("Cannot update this Herdr tab.".into()));
                                return;
                            };
                            if !subscribed {
                                if let Some(error) = message.error {
                                    let _ = writer.send(Err(error.message));
                                    return;
                                }
                                if message.result.is_none() {
                                    let _ = writer.send(Err("Herdr refused tab updates.".into()));
                                    return;
                                }
                                subscribed = true;
                                if let Some(signal) = ready.take()
                                    && signal.send(()).is_err()
                                {
                                    return;
                                }
                                // A listing that started before subscription could miss changes.
                                if writer.send(Ok(Event::Changed)).is_err() {
                                    return;
                                }
                                continue;
                            }
                            let relevant = match message.method.as_deref() {
                                Some("missed") => true,
                                Some("event") => message
                                    .params
                                    .and_then(|p| p.event_type)
                                    .is_some_and(|kind| RELEVANT_EVENTS.contains(&kind.as_str())),
                                _ => false,
                            };
                            if relevant && writer.send(Ok(Event::Changed)).is_err() {
                                return;
                            }
                        }
                        Err(error) => {
                            let _ = writer.send(Err(error.to_string()));
                            return;
                        }
                    }
                }
                if subscribed {
                    let _ = writer.send(Err(connection_error(&output_errors)));
                }
            })
            .map_err(io_error)?;

        stream.wait_for_start(&startup, &stderr, &error_text, cancellation)?;
        Ok(stream)
    }

    fn wait_for_start(
        &mut self,
        startup: &Receiver<()>,
        stderr: &JoinHandle<()>,
        errors: &Mutex<Vec<u8>>,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        let started = Instant::now();
        while !cancellation.is_cancelled() && started.elapsed() < STARTUP_TIMEOUT {
            match startup.recv_timeout(POLL_INTERVAL) {
                Ok(()) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {}
            }
            if let Some(Err(error)) = self.next() {
                return Err(RemoteTmuxError::transport(error));
            }
            if let Some(status) = self
                .child
                .try_wait()
                .map_err(|error| RemoteTmuxError::transport(error.to_string()))?
                && stderr.is_finished()
            {
                return Err(RemoteTmuxError::ssh_exit(
                    status.code(),
                    connection_error(errors),
                ));
            }
            if cancellation.wait_cancelled(POLL_INTERVAL) {
                break;
            }
        }
        if cancellation.is_cancelled() {
            Err(RemoteTmuxError::transport(
                "Herdr Core connection cancelled.",
            ))
        } else {
            Err(RemoteTmuxError::timeout(
                "Herdr Core did not start. Try reconnecting.",
            ))
        }
    }

    #[must_use]
    pub fn next(&self) -> Option<Result<Event, String>> {
        self.events.try_recv().ok()
    }
}

fn connection_error(errors: &Mutex<Vec<u8>>) -> String {
    let errors = errors
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = String::from_utf8_lossy(&errors);
    if text.trim().is_empty() {
        "The Herdr Core connection closed.".to_owned()
    } else {
        text.trim().to_owned()
    }
}

impl Drop for EventStream {
    fn drop(&mut self) {
        self.containment.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Deserialize)]
struct RpcMessage {
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<RpcParams>,
    #[serde(default)]
    result: Option<serde_json::Value>,
    #[serde(default)]
    error: Option<RpcError>,
}

#[derive(Deserialize)]
struct RpcParams {
    #[serde(default, rename = "type")]
    event_type: Option<String>,
}

#[derive(Deserialize)]
struct RpcError {
    message: String,
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn event_stream_skips_banner_subscribes_and_filters_relevant_events() {
        let script = r#"
            printf '%s\n' 'Welcome banner' 'GHOSTHUB_HC_EVENTS'
            read -r req
            case "$req" in
              *'"method":"events.subscribe"'*)
                printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"ok":true}}'
                printf '%s\n' '{"jsonrpc":"2.0","method":"event","params":{"type":"status"}}'
                printf '%s\n' '{"jsonrpc":"2.0","method":"event","params":{"type":"doc"}}'
                printf '%s\n' '{"jsonrpc":"2.0","method":"missed","params":{}}'
                ;;
              *)
                printf '%s\n' '{"jsonrpc":"2.0","id":1,"error":{"message":"unexpected"}}'
                ;;
            esac
            read -r _
        "#;
        let plan = session::HerdrCorePlan::attach_only("/bin/sh", vec!["-c".into(), script.into()]);
        let stream = EventStream::start(&plan, &CancellationToken::new()).expect("event stream");
        // Initial subscribe triggers Changed, plus "doc" and "missed" ("status" ignored).
        assert_eq!(
            stream
                .events
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            Event::Changed
        );
        assert_eq!(
            stream
                .events
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            Event::Changed
        );
        assert_eq!(
            stream
                .events
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            Event::Changed
        );
        let pid = stream.child.id();
        drop(stream);
        let status = Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(!status.success(), "herdr-core event stream survived drop");
    }

    #[test]
    fn event_stream_reports_subscription_refusal() {
        let script = r#"
            printf '%s\n' 'GHOSTHUB_HC_EVENTS'
            read -r _
            printf '%s\n' '{"jsonrpc":"2.0","id":1,"error":{"message":"denied"}}'
        "#;
        let plan = session::HerdrCorePlan::attach_only("/bin/sh", vec!["-c".into(), script.into()]);
        let Err(err) = EventStream::start(&plan, &CancellationToken::new()) else {
            panic!("refused subscription must fail");
        };
        assert_eq!(err.to_string(), "denied");
    }
}
