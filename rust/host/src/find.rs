//! Active-pane scrollback Find commands for POSIX tmux 3.4+ sessions.
//!
//! Queries stay in memory only and never enter logs, diagnostics, or error
//! messages. Every mutation is fenced to the exact attached tmux client,
//! session, and active pane via `after-refresh-client`.

use std::fmt;

use session::{
    SessionIdentity, TmuxClientIdentity, tmux_supports_copy_mode_option_terminator,
    tmux_supports_exact_client_guard, tmux_supports_search_count,
};

use crate::split::{
    is_valid_tmux_pane_id, is_valid_tmux_session_id, tmux_quote, validate_split_identities,
};

pub(crate) const FIND_CLIENT_PROBE_FORMAT: &str = "#{pid}|#{client_pid}|#{client_created}|#{client_tty}|#{session_id}|#{session_created}|#{pane_id}|#{version}";

/// One active-pane Find command to execute inside tmux copy mode.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TmuxFindMutation {
    Search(String),
    Next,
    Previous,
    Cancel,
}

/// Observable match state returned by tmux copy mode after a Find mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TmuxFindState {
    Match { total: Option<u64> },
    NoMatch,
}

/// Classification of a tmux Find failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TmuxFindFailureKind {
    TargetChanged,
    UnsupportedVersion,
    Transport,
    Command,
    MalformedState,
}

/// Sanitized tmux Find error whose message never includes the search query or
/// raw tmux output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TmuxFindError {
    kind: TmuxFindFailureKind,
    message: &'static str,
}

impl TmuxFindError {
    #[must_use]
    pub const fn target_changed() -> Self {
        Self {
            kind: TmuxFindFailureKind::TargetChanged,
            message: "The attached tmux session changed.",
        }
    }

    #[must_use]
    pub const fn unsupported_version() -> Self {
        Self {
            kind: TmuxFindFailureKind::UnsupportedVersion,
            message: "Find requires tmux 3.4 or newer on this host.",
        }
    }

    #[must_use]
    pub const fn transport() -> Self {
        Self {
            kind: TmuxFindFailureKind::Transport,
            message: "Find lost its connection to tmux.",
        }
    }

    #[must_use]
    pub const fn command() -> Self {
        Self {
            kind: TmuxFindFailureKind::Command,
            message: "tmux could not search this pane.",
        }
    }

    #[must_use]
    pub const fn malformed_state() -> Self {
        Self {
            kind: TmuxFindFailureKind::MalformedState,
            message: "tmux returned an invalid Find result.",
        }
    }

    #[must_use]
    pub const fn kind(&self) -> TmuxFindFailureKind {
        self.kind
    }

    #[must_use]
    pub const fn message(&self) -> &'static str {
        self.message
    }
}

impl fmt::Display for TmuxFindError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message)
    }
}

impl std::error::Error for TmuxFindError {}

pub(crate) const fn classify_find_host_error(kind: model::DiagnosticKind) -> TmuxFindError {
    match kind {
        model::DiagnosticKind::Timeout | model::DiagnosticKind::Transport => {
            TmuxFindError::transport()
        }
        _ => TmuxFindError::command(),
    }
}

pub(crate) fn validate_find_inputs(
    session_name: &str,
    expected_session: &SessionIdentity,
    expected_client: &TmuxClientIdentity,
    mutation: &TmuxFindMutation,
) -> Result<(), TmuxFindError> {
    if session_name.is_empty() || session_name.chars().any(char::is_control) {
        return Err(TmuxFindError::command());
    }
    validate_split_identities(expected_session, expected_client)
        .map_err(|_| TmuxFindError::target_changed())?;
    if let TmuxFindMutation::Search(query) = mutation
        && (query.is_empty() || query.chars().any(char::is_control))
    {
        return Err(TmuxFindError::command());
    }
    Ok(())
}

/// Extract the live active pane ID and tmux server version for the exact
/// attached client, rejecting missing, replaced, or switched-session clients.
pub(crate) fn parse_attached_client_pane_and_version(
    bytes: &[u8],
    expected_session: &SessionIdentity,
    expected_client: &TmuxClientIdentity,
) -> Result<(String, String), TmuxFindError> {
    let text = std::str::from_utf8(bytes).map_err(|_| TmuxFindError::malformed_state())?;
    let expected_pid = expected_client.client_pid().to_string();
    let expected_created_at = expected_client.client_created_at().to_string();
    let mut matched: Option<(SessionIdentity, String, String)> = None;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('|').collect();
        let [
            server_pid,
            client_pid,
            client_created_at,
            client_tty,
            session_id,
            session_created_at,
            pane_id,
            version,
        ] = fields[..]
        else {
            return Err(TmuxFindError::malformed_state());
        };
        // Ignore unrelated clients (such as control-mode connections without a
        // terminal device).
        if client_pid != expected_pid
            || client_created_at != expected_created_at
            || client_tty != expected_client.client_tty()
        {
            continue;
        }
        if matched.is_some() {
            return Err(TmuxFindError::malformed_state());
        }
        let Some(server_pid) = server_pid.parse::<u32>().ok().filter(|pid| *pid > 0) else {
            return Err(TmuxFindError::malformed_state());
        };
        if !is_valid_tmux_session_id(session_id) || !is_valid_tmux_pane_id(pane_id) {
            return Err(TmuxFindError::malformed_state());
        }
        let Ok(session_created_at) = session_created_at.parse::<u64>() else {
            return Err(TmuxFindError::malformed_state());
        };
        matched = Some((
            SessionIdentity::new(server_pid, session_id, session_created_at),
            pane_id.to_owned(),
            version.trim().to_owned(),
        ));
    }
    let Some((live_session, pane_id, version)) = matched else {
        return Err(TmuxFindError::target_changed());
    };
    if &live_session != expected_session {
        return Err(TmuxFindError::target_changed());
    }
    if !tmux_supports_exact_client_guard(&version) {
        return Err(TmuxFindError::unsupported_version());
    }
    Ok((pane_id, version))
}

pub(crate) fn random_find_marker(prefix: &str) -> Result<String, TmuxFindError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| TmuxFindError::command())?;
    Ok(format!("{prefix}{:032x}", u128::from_ne_bytes(bytes)))
}

pub(crate) struct GuardedFindCommand {
    pub guard_marker: String,
    pub state_marker: String,
    pub arguments: Vec<String>,
    pub cleanup_arguments: [String; 3],
    pub includes_count: bool,
}

pub(crate) fn build_guarded_find_command(
    expected_session: &SessionIdentity,
    expected_client: &TmuxClientIdentity,
    pane_id: &str,
    version: &str,
    mutation: &TmuxFindMutation,
) -> Result<GuardedFindCommand, TmuxFindError> {
    let hook_index = crate::split::random_hook_index().map_err(|_| TmuxFindError::command())?;
    let guard_marker = random_find_marker("GHOSTHUB_TMUX_FIND_MISMATCH_")?;
    let state_marker = random_find_marker("GHOSTHUB_TMUX_FIND_STATE_")?;
    let action = find_action_command(mutation, pane_id, version, &state_marker);
    let arguments = crate::split::guarded_client_arguments(
        expected_session,
        expected_client,
        pane_id,
        &action,
        &guard_marker,
        hook_index,
    );
    Ok(GuardedFindCommand {
        guard_marker,
        state_marker,
        arguments,
        cleanup_arguments: crate::split::cleanup_hook_arguments(hook_index),
        includes_count: tmux_supports_search_count(version),
    })
}

pub(crate) fn decode_find_output(
    output: &crate::CommandOutput,
    mutation: &TmuxFindMutation,
    guard_marker: &str,
    state_marker: &str,
    includes_count: bool,
    ssh_transport: bool,
) -> Result<Option<TmuxFindState>, TmuxFindError> {
    if crate::split::output_indicates_client_mismatch(&output.stdout, &output.stderr, guard_marker)
    {
        return Err(TmuxFindError::target_changed());
    }
    if ssh_transport && output.status == 255 {
        return Err(TmuxFindError::transport());
    }
    if output.status != 0 {
        return Err(TmuxFindError::command());
    }
    if *mutation == TmuxFindMutation::Cancel {
        return Ok(None);
    }
    parse_find_state(&output.stdout, state_marker, includes_count)
        .map(Some)
        .ok_or_else(TmuxFindError::malformed_state)
}

/// Build the tmux action command sequence executed inside the atomic
/// `after-refresh-client` guard for one Find mutation.
pub(crate) fn find_action_command(
    mutation: &TmuxFindMutation,
    pane_id: &str,
    version: &str,
    state_marker: &str,
) -> String {
    let mut commands: Vec<Vec<String>> = match mutation {
        TmuxFindMutation::Search(query) => {
            let mut search = vec![
                "send-keys".into(),
                "-t".into(),
                pane_id.into(),
                "-X".into(),
                "search-backward-text".into(),
            ];
            if tmux_supports_copy_mode_option_terminator(version) {
                search.push("--".into());
            }
            search.push(query.clone());
            vec![
                vec!["copy-mode".into(), "-t".into(), pane_id.into()],
                vec![
                    "send-keys".into(),
                    "-t".into(),
                    pane_id.into(),
                    "-X".into(),
                    "history-bottom".into(),
                ],
                search,
            ]
        }
        TmuxFindMutation::Next => vec![vec![
            "send-keys".into(),
            "-t".into(),
            pane_id.into(),
            "-X".into(),
            "search-again".into(),
        ]],
        TmuxFindMutation::Previous => vec![vec![
            "send-keys".into(),
            "-t".into(),
            pane_id.into(),
            "-X".into(),
            "search-reverse".into(),
        ]],
        TmuxFindMutation::Cancel => vec![vec![
            "send-keys".into(),
            "-t".into(),
            pane_id.into(),
            "-X".into(),
            "cancel".into(),
        ]],
    };
    if *mutation != TmuxFindMutation::Cancel {
        let mut format = format!("{state_marker}|#{{search_present}}");
        if tmux_supports_search_count(version) {
            format.push_str("|#{search_count}|#{search_count_partial}");
        }
        commands.push(vec![
            "display-message".into(),
            "-p".into(),
            "-t".into(),
            pane_id.into(),
            format,
        ]);
    }
    commands
        .into_iter()
        .map(|command| {
            command
                .iter()
                .map(|arg| tmux_quote(arg))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join(" ; ")
}

/// Parse the marked `display-message` line emitted by tmux after a Find
/// search or navigation mutation.
pub(crate) fn parse_find_state(
    stdout: &[u8],
    marker: &str,
    includes_count: bool,
) -> Option<TmuxFindState> {
    let text = std::str::from_utf8(stdout).ok()?;
    let prefix = format!("{marker}|");
    let line = text
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .rfind(|line| line.starts_with(&prefix))?;
    let fields: Vec<&str> = line.split('|').collect();
    let expected_len = if includes_count { 4 } else { 2 };
    if fields.len() != expected_len || fields[0] != marker {
        return None;
    }
    match fields[1] {
        "0" => Some(TmuxFindState::NoMatch),
        "1" => {
            if !includes_count {
                return Some(TmuxFindState::Match { total: None });
            }
            if fields[3] != "0" {
                return Some(TmuxFindState::Match { total: None });
            }
            let total = fields[2].parse::<u64>().ok()?;
            Some(TmuxFindState::Match { total: Some(total) })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_marked_state_for_3_4_and_3_5_plus() {
        assert_eq!(
            parse_find_state(
                b"noise\nGHOSTHUB_TMUX_FIND_STATE_abc|1|5|0\nwarning\n",
                "GHOSTHUB_TMUX_FIND_STATE_abc",
                true,
            ),
            Some(TmuxFindState::Match { total: Some(5) })
        );
        assert_eq!(
            parse_find_state(
                b"GHOSTHUB_TMUX_FIND_STATE_abc|0||\n",
                "GHOSTHUB_TMUX_FIND_STATE_abc",
                true,
            ),
            Some(TmuxFindState::NoMatch)
        );
        assert_eq!(
            parse_find_state(
                b"GHOSTHUB_TMUX_FIND_STATE_abc|1|5|1\n",
                "GHOSTHUB_TMUX_FIND_STATE_abc",
                true,
            ),
            Some(TmuxFindState::Match { total: None })
        );
        assert_eq!(
            parse_find_state(
                b"GHOSTHUB_TMUX_FIND_STATE_abc|1\n",
                "GHOSTHUB_TMUX_FIND_STATE_abc",
                false,
            ),
            Some(TmuxFindState::Match { total: None })
        );
        assert_eq!(
            parse_find_state(
                b"GHOSTHUB_TMUX_FIND_STATE_abc|0\n",
                "GHOSTHUB_TMUX_FIND_STATE_abc",
                false,
            ),
            Some(TmuxFindState::NoMatch)
        );
    }

    #[test]
    fn rejects_malformed_find_state_lines() {
        for raw in [
            &b""[..],
            b"GHOSTHUB_TMUX_FIND_STATE_other|1|5|0",
            b"GHOSTHUB_TMUX_FIND_STATE_abc|x|5|0",
            b"GHOSTHUB_TMUX_FIND_STATE_abc|1|5|0|extra",
            b"GHOSTHUB_TMUX_FIND_STATE_abc|1|nan|0",
        ] {
            assert_eq!(
                parse_find_state(raw, "GHOSTHUB_TMUX_FIND_STATE_abc", true),
                None
            );
        }
    }

    #[test]
    fn versioned_search_rendering_follows_tmux_boundaries() {
        let v34 = find_action_command(&TmuxFindMutation::Search("-foo".into()), "%9", "3.4", "S");
        assert!(v34.contains("'search-backward-text' '-foo'"));
        assert!(!v34.contains("'search-backward-text' '--' '-foo'"));
        assert!(v34.contains("#{search_present}"));
        assert!(!v34.contains("#{search_count}"));

        let v35 = find_action_command(&TmuxFindMutation::Search("-foo".into()), "%9", "3.5a", "S");
        assert!(v35.contains("'search-backward-text' '-foo'"));
        assert!(!v35.contains("'search-backward-text' '--' '-foo'"));
        assert!(v35.contains("#{search_count}"));
        assert!(v35.contains("#{search_count_partial}"));

        let v36 = find_action_command(&TmuxFindMutation::Search("-foo".into()), "%9", "3.6", "S");
        assert!(v36.contains("'search-backward-text' '--' '-foo'"));
        assert!(v36.contains("#{search_count}"));
        assert!(!v36.contains("#{search_match}"));

        let cancel = find_action_command(&TmuxFindMutation::Cancel, "%9", "3.6", "S");
        assert_eq!(cancel, "'send-keys' '-t' '%9' '-X' 'cancel'");
    }

    #[test]
    fn client_probe_rejects_old_tmux_and_switched_session() {
        let session = SessionIdentity::new(42, "$1", 1_700_000_000);
        let client = TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7");

        let ok = b"42|99|1700000001|/dev/pts/7|$1|1700000000|%5|3.5a\n";
        assert_eq!(
            parse_attached_client_pane_and_version(ok, &session, &client).unwrap(),
            ("%5".to_owned(), "3.5a".to_owned())
        );

        let old = b"42|99|1700000001|/dev/pts/7|$1|1700000000|%5|3.3a\n";
        assert_eq!(
            parse_attached_client_pane_and_version(old, &session, &client)
                .unwrap_err()
                .kind(),
            TmuxFindFailureKind::UnsupportedVersion
        );

        let switched = b"42|99|1700000001|/dev/pts/7|$2|1700000010|%8|3.6\n";
        assert_eq!(
            parse_attached_client_pane_and_version(switched, &session, &client)
                .unwrap_err()
                .kind(),
            TmuxFindFailureKind::TargetChanged
        );
    }

    #[test]
    fn errors_never_disclose_queries() {
        let session = SessionIdentity::new(42, "$1", 1_700_000_000);
        let client = TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7");
        let secret = "private-query-\nsecret";
        let err = validate_find_inputs(
            "work",
            &session,
            &client,
            &TmuxFindMutation::Search(secret.into()),
        )
        .unwrap_err();
        assert!(!err.to_string().contains("private-query"));
        assert!(!err.to_string().contains("secret"));
    }
}
