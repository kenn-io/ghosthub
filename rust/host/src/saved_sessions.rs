//! Wire protocol types and parsers for `kwt session` saved tmux snapshots,
//! restores, dismissals, and kill-forget commands.

use std::fmt::Write as _;

use serde::{Deserialize, Deserializer};

/// kwt is written in Go, which encodes a list it never filled as `null`.
fn null_as_empty<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

/// A tmux socket recorded alongside a saved tmux session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct SavedTmuxSocket {
    pub path: String,
    /// The name passed to `tmux -L`, or `None` for a socket found by path.
    #[serde(default)]
    pub name: Option<String>,
}

/// A tmux session kwt saved from a server that has since stopped (for example
/// after a host reboot).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct SavedTmuxSession {
    pub id: String,
    pub socket: SavedTmuxSocket,
    pub session: String,
    #[serde(default)]
    pub windows: usize,
    #[serde(default)]
    pub panes: usize,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub agents: Vec<String>,
    /// Agent labels for panes that were mid-turn when the server stopped.
    #[serde(default, deserialize_with = "null_as_empty")]
    pub interrupted: Vec<String>,
    /// True when a live tmux session already has this name.
    #[serde(default)]
    pub name_taken: bool,
    /// True when this session belongs to a kwt worktree or directory workspace
    /// (restored via `kwt open`, not the standalone sidebar row).
    #[serde(default)]
    pub worktree: bool,
    /// Unix timestamp in milliseconds; newest wins when multiple saved copies
    /// share a session name.
    #[serde(default)]
    pub saved_at: i64,
    /// UI projection flag indicating Ghosthub is currently restoring this entry.
    #[serde(skip)]
    pub is_restoring: bool,
}

impl SavedTmuxSession {
    /// Ghosthub lists and attaches tmux sessions on the default server and on
    /// kwt's standard `kwt` server only, so it offers to restore only those.
    #[must_use]
    pub fn is_on_ghosthub_server(&self) -> bool {
        matches!(self.socket.name.as_deref(), Some("default" | "kwt"))
    }

    /// The session ran on the default tmux server.
    #[must_use]
    pub fn is_on_default_server(&self) -> bool {
        self.socket.name.as_deref() == Some("default")
    }

    /// Socket name used by Ghosthub selections (`None` for the default server).
    #[must_use]
    pub fn tmux_socket_name(&self) -> Option<&str> {
        match self.socket.name.as_deref() {
            Some("default") | None => None,
            Some(name) => Some(name),
        }
    }

    /// Whether any pane in this saved session had an interrupted coding agent.
    #[must_use]
    pub const fn has_interrupted_agents(&self) -> bool {
        !self.interrupted.is_empty()
    }
}

/// One pane entry inside a `kwt session restore --json` report.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct TmuxRestorePane {
    pub window: usize,
    pub pane: usize,
    #[serde(default)]
    pub agent: Option<String>,
    pub status: String,
    #[serde(default)]
    pub note: Option<String>,
    /// True when the agent resumed with kwt's continue prompt.
    #[serde(default)]
    pub continued: Option<bool>,
}

/// One session entry inside a `kwt session restore --json` report.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct TmuxRestoreEntry {
    pub id: String,
    #[serde(default)]
    pub session: Option<String>,
    pub outcome: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub notes: Vec<String>,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub panes: Vec<TmuxRestorePane>,
}

/// Structured result of `kwt session restore --json`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct TmuxRestoreReport {
    /// Required: a response without it is an error from kwt, not a report.
    #[serde(deserialize_with = "null_as_empty")]
    pub entries: Vec<TmuxRestoreEntry>,
}

impl TmuxRestoreReport {
    /// Whether the report says what happened to every requested session.
    pub(crate) fn covers(&self, ids: &[String]) -> bool {
        ids.iter()
            .all(|id| self.entries.iter().any(|entry| &entry.id == id))
    }

    /// One line per session that did not come back cleanly and per pane note,
    /// in kwt's wording. Empty when every session was restored cleanly.
    #[must_use]
    pub fn problems(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for entry in &self.entries {
            let name = entry.session.as_deref().unwrap_or(entry.id.as_str());
            if entry.outcome != "restored" {
                let mut line = format!("{name}: {}", entry.outcome);
                if let Some(reason) = entry.reason.as_deref().filter(|text| !text.is_empty()) {
                    let _ = write!(line, " ({reason})");
                }
                lines.push(line);
            }
            for note in &entry.notes {
                lines.push(format!("{name}: {note}"));
            }
            for pane in &entry.panes {
                if pane.note.is_some() || pane.status == "failed" || pane.status == "waiting" {
                    let status = if pane.status == "none" {
                        "not started"
                    } else {
                        pane.status.as_str()
                    };
                    let detail = match pane.agent.as_deref() {
                        Some(agent) if !agent.is_empty() => format!("{agent} {status}"),
                        _ => status.to_owned(),
                    };
                    let mut line = format!(
                        "{name}, window {} pane {}: {detail}",
                        pane.window, pane.pane
                    );
                    if let Some(note) = pane.note.as_deref() {
                        let _ = write!(line, " ({note})");
                    }
                    lines.push(line);
                }
            }
        }
        lines
    }
}

/// Decode `kwt session snapshot --json` output, keeping only entries belonging
/// to Ghosthub-supported servers (`default` and `kwt`).
///
/// # Errors
/// Returns a parse error string if stdout is not valid JSON matching the
/// `{"entries": [...]}` envelope.
pub fn parse_saved_sessions(bytes: &[u8]) -> Result<Vec<SavedTmuxSession>, String> {
    #[derive(Deserialize)]
    struct Listing {
        #[serde(default, deserialize_with = "null_as_empty")]
        entries: Vec<SavedTmuxSession>,
    }
    let listing: Listing = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    Ok(listing
        .entries
        .into_iter()
        .filter(SavedTmuxSession::is_on_ghosthub_server)
        .collect())
}

/// Decode `kwt session restore --json` output.
///
/// # Errors
/// Returns a parse error string if stdout is not valid JSON.
pub fn parse_restore_report(bytes: &[u8]) -> Result<TmuxRestoreReport, String> {
    serde_json::from_slice(bytes).map_err(|error| error.to_string())
}

/// Validate one opaque saved-session ID before passing it as a positional
/// argument to `kwt session restore` or `kwt session dismiss`.
///
/// # Errors
/// Rejects empty IDs, flag-like arguments starting with `-`, whitespace, or
/// control characters.
pub fn validate_saved_entry_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.starts_with('-')
        || id
            .chars()
            .any(|ch| ch.is_ascii_control() || ch.is_whitespace())
    {
        return Err(format!("invalid saved tmux session id: {id:?}"));
    }
    Ok(())
}

/// Validate a tmux socket name passed to `kwt session forget --socket-name`.
///
/// # Errors
/// Rejects empty names, path separators, flag-like names, or control characters.
pub fn validate_forget_socket_name(socket_name: &str) -> Result<(), String> {
    if socket_name.is_empty()
        || socket_name.starts_with('-')
        || socket_name.contains('/')
        || socket_name.contains('\\')
        || socket_name
            .chars()
            .any(|ch| ch.is_ascii_control() || ch.is_whitespace())
    {
        return Err(format!("invalid tmux socket name: {socket_name:?}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_saved_sessions_and_filters_to_ghosthub_servers() {
        let json = br#"{
            "entries": [
                {
                    "id": "snap-1",
                    "socket": { "path": "/tmp/tmux-1000/default", "name": "default" },
                    "session": "work",
                    "windows": 2,
                    "panes": 3,
                    "agents": ["claude"],
                    "interrupted": ["claude"],
                    "name_taken": false,
                    "worktree": false,
                    "saved_at": 1700000100000
                },
                {
                    "id": "snap-2",
                    "socket": { "path": "/tmp/tmux-1000/kwt", "name": "kwt" },
                    "session": "repo-topic",
                    "windows": 1,
                    "panes": 1,
                    "agents": [],
                    "interrupted": [],
                    "name_taken": false,
                    "worktree": true,
                    "saved_at": 1700000200000
                },
                {
                    "id": "snap-3",
                    "socket": { "path": "/tmp/tmux-1000/custom", "name": "custom" },
                    "session": "ignored",
                    "saved_at": 1700000300000
                }
            ]
        }"#;

        let entries = parse_saved_sessions(json).expect("valid saved session listing");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "snap-1");
        assert_eq!(entries[0].tmux_socket_name(), None);
        assert!(entries[0].has_interrupted_agents());
        assert_eq!(entries[1].id, "snap-2");
        assert_eq!(entries[1].tmux_socket_name(), Some("kwt"));
        assert!(entries[1].worktree);
    }

    #[test]
    fn formats_restore_report_problems_matching_swift() {
        let json = br#"{
            "entries": [
                {
                    "id": "snap-ok",
                    "session": "clean",
                    "outcome": "restored",
                    "panes": [
                        { "window": 0, "pane": 0, "agent": "claude", "status": "resumed", "continued": true }
                    ]
                },
                {
                    "id": "snap-warn",
                    "session": "dev",
                    "outcome": "partially restored",
                    "reason": "one pane failed",
                    "notes": ["another window restored it without continuing its agents"],
                    "panes": [
                        { "window": 1, "pane": 2, "agent": "codex", "status": "failed", "note": "session not found" },
                        { "window": 1, "pane": 3, "status": "none", "note": "missing cwd" }
                    ]
                }
            ]
        }"#;

        let report = parse_restore_report(json).expect("valid restore report");
        assert_eq!(
            report.problems(),
            vec![
                "dev: partially restored (one pane failed)",
                "dev: another window restored it without continuing its agents",
                "dev, window 1 pane 2: codex failed (session not found)",
                "dev, window 1 pane 3: not started (missing cwd)",
            ]
        );
    }

    #[test]
    fn lists_kwt_never_filled_decode_as_empty() {
        let listing = br#"{"entries":[{
            "id": "snap-1",
            "socket": { "path": "/tmp/tmux-1000/default", "name": "default" },
            "session": "work",
            "agents": null,
            "interrupted": null
        }]}"#;
        let entries = parse_saved_sessions(listing).expect("null lists are empty lists");
        assert_eq!(entries.len(), 1);
        assert!(entries[0].agents.is_empty());
        assert!(!entries[0].has_interrupted_agents());
        assert!(
            parse_saved_sessions(br#"{"entries":null}"#)
                .expect("no saved sessions")
                .is_empty()
        );

        let report = br#"{"entries":[
            {"id":"snap-1","session":"work","outcome":"restored","notes":null,"panes":null}
        ]}"#;
        let report = parse_restore_report(report).expect("null lists are empty lists");
        assert!(report.problems().is_empty());
    }

    #[test]
    fn a_response_without_a_session_list_is_not_a_restore_report() {
        assert!(
            parse_restore_report(br#"{"error":{"message":"saved state is unreadable"}}"#).is_err()
        );
        assert!(parse_restore_report(b"{}").is_err());
    }

    #[test]
    fn rejects_flag_like_or_malformed_entry_ids_and_socket_names() {
        assert!(validate_saved_entry_id("snap_01-abc").is_ok());
        assert!(validate_saved_entry_id("--all").is_err());
        assert!(validate_saved_entry_id("").is_err());
        assert!(validate_saved_entry_id("id with space").is_err());

        assert!(validate_forget_socket_name("default").is_ok());
        assert!(validate_forget_socket_name("kwt").is_ok());
        assert!(validate_forget_socket_name("-L").is_err());
        assert!(validate_forget_socket_name("../tmp").is_err());
    }
}
