//! Rex inventory and its KWT session-control protocol.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
mod channel;
pub use channel::Channel;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Terminal {
    pub block_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub window_id: Option<String>,
    #[serde(default)]
    pub session_label: String,
    #[serde(default)]
    pub window_label: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub focused: bool,
}

/// One sidebar row per Rex session: title is the session label (or session ID
/// when unnamed), detail is the window count (`0 windows`, `1 window`, ...).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub raw_label: String,
    pub detail: String,
    pub window_ids: Vec<String>,
}

/// A newly created Rex window and its owning session from `kwt rex new`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreatedWindow {
    pub session_id: String,
    pub window_id: String,
}

/// Outcome of a one-shot `kwt rex kill --json SESSION_ID` invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KillOutcome {
    /// Exit 0: Rex confirmed `session.destroy`.
    Killed,
    /// Exit 3: The session was already absent on Rex.
    AlreadyGone,
    /// Exit 4: `session.destroy` was dispatched, but the control connection
    /// dropped or timed out before a reply arrived.
    Uncertain(String),
}

/// A missing or stopped Rex server is an ordinary empty inventory.
///
/// # Errors
/// Rejects malformed inventory and ambiguous session, window, or block identities.
pub fn parse_inventory(bytes: &[u8]) -> Result<Vec<Session>, String> {
    #[derive(Deserialize)]
    struct ListingWindow {
        window_id: String,
    }
    #[derive(Deserialize)]
    struct ListingSession {
        session_id: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        windows: Vec<ListingWindow>,
    }
    #[derive(Deserialize)]
    struct Listing {
        status: String,
        #[serde(default)]
        sessions: Vec<ListingSession>,
        #[serde(default)]
        terminals: Vec<Terminal>,
    }
    let listing: Listing = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    match listing.status.as_str() {
        "not_installed" | "not_running" => return Ok(Vec::new()),
        "running" => {}
        _ => return Err("Cannot read the Rex server status.".to_owned()),
    }
    let mut blocks = BTreeSet::new();
    let mut window_session: BTreeMap<String, String> = BTreeMap::new();
    for terminal in listing.terminals {
        let Some(window_id) = terminal.window_id.as_deref() else {
            return Err("Cannot read the Rex terminal identity.".to_owned());
        };
        let Some(session_id) = terminal.session_id.as_deref() else {
            return Err("Cannot read the Rex terminal identity.".to_owned());
        };
        if !valid_id(&terminal.block_id, "block")
            || !valid_id(window_id, "window")
            || !valid_id(session_id, "session")
            || !blocks.insert(terminal.block_id)
        {
            return Err("Cannot read the Rex terminal identity.".to_owned());
        }
        if let Some(existing) = window_session.get(window_id)
            && existing != session_id
        {
            return Err("A Rex window belongs to more than one session.".to_owned());
        }
        window_session.insert(window_id.to_owned(), session_id.to_owned());
    }
    let mut seen_sessions = BTreeSet::new();
    let mut seen_windows = BTreeSet::new();
    let mut rows = Vec::with_capacity(listing.sessions.len());
    for session in listing.sessions {
        if !valid_id(&session.session_id, "session")
            || !seen_sessions.insert(session.session_id.clone())
        {
            return Err("Cannot read the Rex session identity.".to_owned());
        }
        let mut window_ids = Vec::with_capacity(session.windows.len());
        for window in session.windows {
            if !valid_id(&window.window_id, "window")
                || !seen_windows.insert(window.window_id.clone())
            {
                return Err("Cannot read the Rex window identity.".to_owned());
            }
            if let Some(terminal_session) = window_session.get(&window.window_id)
                && terminal_session != &session.session_id
            {
                return Err("A Rex window belongs to more than one session.".to_owned());
            }
            window_ids.push(window.window_id);
        }
        let raw_label = session
            .label
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        let title = session_title(&raw_label, &session.session_id);
        let detail = window_count_detail(window_ids.len());
        rows.push(Session {
            id: session.session_id,
            title,
            raw_label,
            detail,
            window_ids,
        });
    }
    Ok(rows)
}

#[must_use]
pub fn session_title(label: &str, session_id: &str) -> String {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        session_id.to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[must_use]
pub fn window_count_detail(count: usize) -> String {
    if count == 1 {
        "1 window".to_owned()
    } else {
        format!("{count} windows")
    }
}

/// Parse `kwt rex new` JSON output into the created session and window IDs.
///
/// # Errors
/// Rejects non-zero exits, missing helper, or malformed JSON / IDs.
pub fn parse_new_window(
    status: i32,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<CreatedWindow, String> {
    #[derive(Deserialize)]
    struct Created {
        session_id: String,
        window_id: String,
    }
    if status == 127 {
        return Err("Rex is unavailable on this host.".to_owned());
    }
    if status != 0 {
        return Err(command_failure_message(
            "Cannot create a Rex window",
            status,
            stderr,
        ));
    }
    let created: Created = serde_json::from_slice(stdout)
        .map_err(|_| "Cannot read the new Rex window response.".to_owned())?;
    if !valid_id(&created.session_id, "session") || !valid_id(&created.window_id, "window") {
        return Err("Cannot read the new Rex window identity.".to_owned());
    }
    Ok(CreatedWindow {
        session_id: created.session_id,
        window_id: created.window_id,
    })
}

/// Parse `kwt rex rename --json` output into the effective label stored by Rex.
///
/// # Errors
/// Rejects missing targets (exit 3), missing helper (exit 127), or malformed JSON.
pub fn parse_rename(status: i32, stdout: &[u8], stderr: &[u8]) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Renamed {
        label: String,
    }
    if status == 127 {
        return Err("Rex is unavailable on this host.".to_owned());
    }
    if status == 3 {
        return Err("That Rex session or window is no longer available.".to_owned());
    }
    if status != 0 {
        return Err(command_failure_message(
            "Cannot rename in Rex",
            status,
            stderr,
        ));
    }
    let renamed: Renamed = serde_json::from_slice(stdout)
        .map_err(|_| "Cannot read the Rex rename response.".to_owned())?;
    Ok(renamed.label)
}

/// Parse `kwt rex close --json`. Returns `Ok(true)` when closed, `Ok(false)`
/// when already gone (exit 3).
///
/// # Errors
/// Rejects missing helper (exit 127) and other non-zero exit codes.
pub fn parse_close_window(status: i32, stderr: &[u8]) -> Result<bool, String> {
    match status {
        0 => Ok(true),
        3 => Ok(false),
        127 => Err("Rex is unavailable on this host.".to_owned()),
        _ => Err(command_failure_message(
            "Cannot close the Rex window",
            status,
            stderr,
        )),
    }
}

/// Parse `kwt rex kill --json SESSION_ID`.
///
/// # Errors
/// Rejects missing helper (exit 127) and other command failures.
pub fn parse_kill_session(status: i32, stderr: &[u8]) -> Result<KillOutcome, String> {
    match status {
        0 => Ok(KillOutcome::Killed),
        3 => Ok(KillOutcome::AlreadyGone),
        4 => {
            let detail = String::from_utf8_lossy(stderr).trim().to_owned();
            Ok(KillOutcome::Uncertain(if detail.is_empty() {
                "The Rex connection dropped before confirming the session was killed.".to_owned()
            } else {
                detail
            }))
        }
        127 => Err("Rex is unavailable on this host.".to_owned()),
        _ => Err(command_failure_message(
            "Cannot kill the Rex session",
            status,
            stderr,
        )),
    }
}

fn command_failure_message(prefix: &str, status: i32, stderr: &[u8]) -> String {
    let detail = String::from_utf8_lossy(stderr).trim().to_owned();
    if detail.is_empty() {
        format!("{prefix} (exit {status}).")
    } else {
        detail
    }
}

#[must_use]
pub fn valid_id(value: &str, kind: &str) -> bool {
    value
        .strip_prefix(kind)
        .and_then(|s| s.strip_prefix(':'))
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
}

/// Tab label for one Rex window inside an open session's window strip.
/// Rex names an unnamed window `Window <8 hex>`, so such a window takes its
/// focused pane's name, falling back to Rex's window label or `"Window"`.
#[must_use]
pub fn window_title(label: &str, pane: &str) -> String {
    let label = label.trim();
    let automatic = label.strip_prefix("Window ").is_some_and(|id| {
        id.len() == 8
            && id
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    });
    if !label.is_empty() && !automatic {
        label.to_owned()
    } else if !pane.trim().is_empty() {
        pane.trim().to_owned()
    } else if !label.is_empty() {
        label.to_owned()
    } else {
        "Window".to_owned()
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Layout {
    Pane { block_id: String },
    Split { split: Box<Split> },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Split {
    pub split_id: String,
    pub direction: Direction,
    pub ratio: f64,
    pub before: Layout,
    pub after: Layout,
}

impl Layout {
    #[must_use]
    pub fn panes(&self) -> Vec<&str> {
        match self {
            Self::Pane { block_id } => vec![block_id],
            Self::Split { split } => {
                let mut ids = split.before.panes();
                ids.extend(split.after.panes());
                ids
            }
        }
    }

    fn validate(&self, ids: &mut BTreeSet<String>) -> bool {
        match self {
            Self::Pane { block_id } => valid_id(block_id, "block") && ids.insert(block_id.clone()),
            Self::Split { split } => {
                valid_id(&split.split_id, "split")
                    && ids.insert(split.split_id.clone())
                    && split.ratio > 0.0
                    && split.ratio < 1.0
                    && split.before.validate(ids)
                    && split.after.validate(ids)
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Layer {
    pub kind: String,
    pub layout: Option<Layout>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct WindowView {
    pub window_id: String,
    #[serde(default)]
    pub label: Option<String>,
    pub focused_block_id: Option<String>,
    pub zoomed_block_id: Option<String>,
    pub layers: Vec<Layer>,
}

impl WindowView {
    #[must_use]
    pub fn layout(&self) -> Option<&Layout> {
        self.layers
            .iter()
            .find(|l| l.kind == "tiled")
            .and_then(|l| l.layout.as_ref())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct View {
    pub revision: u64,
    pub label: Option<String>,
    pub session_id: String,
    #[serde(default)]
    pub active_window_id: Option<String>,
    #[serde(default)]
    pub windows: Vec<WindowView>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct PaneTitle {
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ControlError {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ControlResult {
    pub revision: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Message {
    View {
        view: View,
        #[serde(default)]
        terminals: BTreeMap<String, PaneTitle>,
    },
    Reply {
        id: u64,
        result: Option<ControlResult>,
        error: Option<ControlError>,
    },
    Ended,
}

impl Message {
    /// # Errors
    /// Rejects malformed control lines or unusable split trees.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let message: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if let Self::View { view, .. } = &message {
            let mut ids = BTreeSet::new();
            if !valid_id(&view.session_id, "session")
                || !view
                    .active_window_id
                    .as_deref()
                    .is_none_or(|id| valid_id(id, "window"))
                || !view.windows.iter().all(|w| {
                    valid_id(&w.window_id, "window")
                        && ids.insert(w.window_id.clone())
                        && w.layout().is_none_or(|layout| layout.validate(&mut ids))
                        && [&w.focused_block_id, &w.zoomed_block_id]
                            .into_iter()
                            .flatten()
                            .all(|id| valid_id(id, "block"))
                })
            {
                return Err("Cannot read the Rex window layout.".to_owned());
            }
        }
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_lists_sessions_including_windowless_and_keeps_window_ids() {
        let listing = br#"{"status":"running","sessions":[
          {"session_id":"session:studio","label":"Studio","windows":[
            {"window_id":"window:work","label":"Work"},
            {"window_id":"window:logs","label":"Window 0123abcd"}
          ]},
          {"session_id":"session:empty","label":"","windows":[]}
        ],"terminals":[
          {"block_id":"block:one","session_id":"session:studio","window_id":"window:work","session_label":"Studio","window_label":"Work","name":"Editor"},
          {"block_id":"block:two","session_id":"session:studio","window_id":"window:work","name":"Tests","focused":true},
          {"block_id":"block:three","session_id":"session:studio","window_id":"window:logs","window_label":"Window 0123abcd","name":"Logs"}
        ]}"#;
        let sessions = parse_inventory(listing).unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(
            (
                &*sessions[0].id,
                &*sessions[0].title,
                &*sessions[0].raw_label,
                &*sessions[0].detail,
                sessions[0].window_ids.as_slice(),
            ),
            (
                "session:studio",
                "Studio",
                "Studio",
                "2 windows",
                &["window:work".to_owned(), "window:logs".to_owned()][..],
            )
        );
        assert_eq!(
            (
                &*sessions[1].id,
                &*sessions[1].title,
                &*sessions[1].raw_label,
                &*sessions[1].detail,
            ),
            ("session:empty", "session:empty", "", "0 windows")
        );
        assert!(
            parse_inventory(br#"{"status":"not_running","sessions":[],"terminals":[]}"#)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn inventory_rejects_duplicate_or_unusable_identities_and_cross_session_windows() {
        let terminal =
            r#"{"block_id":"block:one","session_id":"session:studio","window_id":"window:work"}"#;
        let duplicate_block = format!(
            r#"{{"status":"running","sessions":[{{"session_id":"session:studio","windows":[{{"window_id":"window:work"}}]}}],"terminals":[{terminal},{terminal}]}}"#
        );
        assert!(parse_inventory(duplicate_block.as_bytes()).is_err());

        let duplicate_session = br#"{"status":"running","sessions":[
          {"session_id":"session:studio","windows":[]},
          {"session_id":"session:studio","windows":[]}
        ],"terminals":[]}"#;
        assert!(parse_inventory(duplicate_session).is_err());

        let mismatched_window = br#"{"status":"running","sessions":[
          {"session_id":"session:a","windows":[{"window_id":"window:work"}]}
        ],"terminals":[
          {"block_id":"block:one","session_id":"session:b","window_id":"window:work"}
        ]}"#;
        assert!(parse_inventory(mismatched_window).is_err());

        for address in [
            "--help",
            "block:",
            "window:one",
            "block:a\nb",
            "block:one;exit",
        ] {
            assert!(!valid_id(address, "block"), "{address}");
        }
    }

    #[test]
    fn window_title_prefers_explicit_label_then_focused_pane_then_automatic_label() {
        assert_eq!(window_title("Work", "zsh"), "Work");
        assert_eq!(window_title("Window 0123abcd", "Tests"), "Tests");
        assert_eq!(window_title("Window 0123abcd", ""), "Window 0123abcd");
        assert_eq!(window_title("", ""), "Window");
    }

    #[test]
    fn lifecycle_parsers_handle_exit_codes_and_json_payloads() {
        assert_eq!(parse_kill_session(0, b"").unwrap(), KillOutcome::Killed);
        assert_eq!(
            parse_kill_session(3, b"not found").unwrap(),
            KillOutcome::AlreadyGone
        );
        assert_eq!(
            parse_kill_session(4, b"connection dropped after dispatch").unwrap(),
            KillOutcome::Uncertain("connection dropped after dispatch".to_owned())
        );
        assert!(parse_kill_session(127, b"").is_err());
        assert!(parse_kill_session(1, b"boom").is_err());

        assert_eq!(
            parse_rename(0, br#"{"label":"--alpha"}"#, b"").unwrap(),
            "--alpha"
        );
        assert!(parse_rename(3, b"", b"missing").is_err());
        assert!(parse_rename(0, b"not json", b"").is_err());

        assert!(parse_close_window(0, b"").unwrap());
        assert!(!parse_close_window(3, b"gone").unwrap());
        assert!(parse_close_window(127, b"").is_err());

        assert_eq!(
            parse_new_window(
                0,
                br#"{"session_id":"session:s1","window_id":"window:w1"}"#,
                b""
            )
            .unwrap(),
            CreatedWindow {
                session_id: "session:s1".to_owned(),
                window_id: "window:w1".to_owned(),
            }
        );
        assert!(
            parse_new_window(
                0,
                br#"{"session_id":"--flag","window_id":"window:w1"}"#,
                b""
            )
            .is_err()
        );
    }

    #[test]
    fn control_preserves_nested_layout_focus_zoom_and_windowless_views() {
        let message = Message::parse(br#"{"type":"view","view":{"revision":9,"session_id":"session:studio","active_window_id":"window:work","windows":[{
            "window_id":"window:work","focused_block_id":"block:tests","zoomed_block_id":"block:tests","layers":[{
              "kind":"tiled","layout":{"split":{"split_id":"split:main","direction":"horizontal","ratio":0.65,
                 "before":{"block_id":"block:editor"},"after":{"block_id":"block:tests"}}}}
            ]},{
              "window_id":"window:other","focused_block_id":"block:float","zoomed_block_id":"block:float",
              "layers":[
                {"kind":"tiled","layout":{"block_id":"block:logs"}},
                {"kind":"floating","layout":{"block_id":"block:float"}}
              ]
            }]},"terminals":{"block:tests":{"name":"Tests"}}}"#).unwrap();
        let Message::View { view, terminals } = message else {
            panic!("expected a view")
        };
        assert_eq!(view.active_window_id.as_deref(), Some("window:work"));
        assert_eq!(
            view.windows[0].layout().unwrap().panes(),
            ["block:editor", "block:tests"]
        );
        assert_eq!(
            view.windows[0].focused_block_id.as_deref(),
            Some("block:tests")
        );
        assert_eq!(
            view.windows[0].zoomed_block_id.as_deref(),
            Some("block:tests")
        );
        assert_eq!(terminals["block:tests"].name, "Tests");
        assert_eq!(view.windows[1].layout().unwrap().panes(), ["block:logs"]);

        // Windowless Rex sessions omit `windows` from `session.view`.
        let empty = Message::parse(
            br#"{"type":"view","view":{"revision":10,"session_id":"session:studio","label":"Studio"}}"#,
        )
        .unwrap();
        let Message::View { view, .. } = empty else {
            panic!("expected a view")
        };
        assert!(view.windows.is_empty());
        assert!(view.active_window_id.is_none());
    }

    #[test]
    fn control_rejects_ambiguous_trees_and_invalid_geometry() {
        let view = r#"{"type":"view","view":{"revision":1,"session_id":"session:s","windows":[{"window_id":"window:w","layers":[{"kind":"tiled","layout":{"split":{"split_id":"split:s","direction":"horizontal","ratio":0.5,"before":{"block_id":"block:a"},"after":{"block_id":"block:b"}}}}]}]}}"#;
        assert!(Message::parse(view.replace("block:b", "block:a").as_bytes()).is_err());
        assert!(Message::parse(view.replace("0.5", "1.5").as_bytes()).is_err());
        assert!(Message::parse(view.replace("horizontal", "diagonal").as_bytes()).is_err());
        assert!(
            Message::parse(
                br#"{"type":"view","view":{"revision":1,"session_id":"session:s","active_window_id":"--bad","windows":[]}}"#
            )
            .is_err()
        );
        assert!(Message::parse(br#"{"type":"reply"}"#).is_err());
    }
}
