use session::{SessionIdentity, TmuxClientIdentity};

use crate::HostError;
use model::DiagnosticKind;

pub(crate) const CLIENT_PROBE_FORMAT: &str = "#{pid}|#{client_pid}|#{client_created}|#{client_tty}|#{session_id}|#{session_created}|#{pane_id}";

/// Direction for splitting the active pane of a tmux, Herdr, or Rex session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaneSplitDirection {
    Right,
    Down,
}

impl PaneSplitDirection {
    #[must_use]
    pub const fn tmux_flag(self) -> &'static str {
        match self {
            Self::Right => "-h",
            Self::Down => "-v",
        }
    }

    #[must_use]
    pub const fn herdr_direction(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Down => "down",
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Right => "Split Right",
            Self::Down => "Split Down",
        }
    }
}

pub(crate) fn is_valid_tmux_session_id(session_id: &str) -> bool {
    session_id
        .strip_prefix('$')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn is_valid_tmux_pane_id(pane_id: &str) -> bool {
    pane_id
        .strip_prefix('%')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn is_valid_tmux_client_tty(client_tty: &str) -> bool {
    client_tty.starts_with('/')
        && !client_tty.chars().any(|ch| {
            ch.is_control()
                || ch.is_whitespace()
                || matches!(ch, ',' | '{' | '}' | '#' | '\'' | '"' | ';' | '|')
        })
}

pub(crate) fn validate_client_identity(
    expected_client: &TmuxClientIdentity,
) -> Result<(), HostError> {
    if expected_client.client_pid() == 0 || !is_valid_tmux_client_tty(expected_client.client_tty())
    {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            "Invalid tmux client identifier",
        ));
    }
    Ok(())
}

pub(crate) fn validate_split_identities(
    expected_session: &SessionIdentity,
    expected_client: &TmuxClientIdentity,
) -> Result<(), HostError> {
    if expected_session.server_pid() == 0
        || !is_valid_tmux_session_id(expected_session.session_id())
    {
        return Err(HostError::new(
            DiagnosticKind::MalformedOutput,
            "Invalid tmux session identifier for pane split",
        ));
    }
    validate_client_identity(expected_client)
}

fn parse_attached_client_record(
    bytes: &[u8],
    expected_client: &TmuxClientIdentity,
) -> Result<Option<(SessionIdentity, String)>, HostError> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        HostError::new(
            DiagnosticKind::MalformedOutput,
            "tmux client probe was not valid UTF-8",
        )
    })?;
    let expected_pid = expected_client.client_pid().to_string();
    let expected_created_at = expected_client.client_created_at().to_string();
    let mut matched: Option<(SessionIdentity, String)> = None;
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
        ] = fields[..]
        else {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux client probe had the wrong number of fields",
            ));
        };
        // Other programs' connections (for example control-mode clients over
        // pipes, which have no terminal device) are not Ghosthub's to judge.
        if client_pid != expected_pid
            || client_created_at != expected_created_at
            || client_tty != expected_client.client_tty()
        {
            continue;
        }
        if matched.is_some() {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux client probe was ambiguous",
            ));
        }
        let Some(server_pid) = server_pid.parse::<u32>().ok().filter(|pid| *pid > 0) else {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux client probe had an invalid server PID",
            ));
        };
        if !is_valid_tmux_session_id(session_id) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux client probe had an invalid session ID",
            ));
        }
        let Ok(session_created_at) = session_created_at.parse::<u64>() else {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux client probe had an invalid session creation time",
            ));
        };
        if !is_valid_tmux_pane_id(pane_id) {
            return Err(HostError::new(
                DiagnosticKind::MalformedOutput,
                "tmux client probe had an invalid pane ID",
            ));
        }
        matched = Some((
            SessionIdentity::new(server_pid, session_id, session_created_at),
            pane_id.to_owned(),
        ));
    }
    Ok(matched)
}

/// Find the live session identity currently shown by the exact attached tmux
/// client, returning `Ok(None)` when the client is not present.
pub(crate) fn parse_attached_client_session(
    bytes: &[u8],
    expected_client: &TmuxClientIdentity,
) -> Result<Option<SessionIdentity>, HostError> {
    Ok(parse_attached_client_record(bytes, expected_client)?.map(|(session, _)| session))
}

/// Find the live active pane ID for the exact attached tmux client, rejecting
/// missing, replaced, or switched-session clients.
pub(crate) fn parse_attached_client_pane(
    bytes: &[u8],
    expected_session: &SessionIdentity,
    expected_client: &TmuxClientIdentity,
) -> Result<String, HostError> {
    let Some((live_session, pane_id)) = parse_attached_client_record(bytes, expected_client)?
    else {
        return Err(HostError::new(
            DiagnosticKind::Transport,
            "The attached tmux client is unavailable.",
        ));
    };
    if &live_session != expected_session {
        return Err(HostError::new(
            DiagnosticKind::Transport,
            "The attached tmux session changed.",
        ));
    }
    Ok(pane_id)
}

pub(crate) fn random_hook_index() -> Result<u32, HostError> {
    let mut bytes = [0_u8; 4];
    getrandom::fill(&mut bytes).map_err(|error| {
        HostError::new(
            DiagnosticKind::Transport,
            format!("generate tmux split hook index: {error}"),
        )
    })?;
    let span = 1_000_000_001_u32;
    Ok(1_000_000_000 + (u32::from_ne_bytes(bytes) % span))
}

pub(crate) fn random_mismatch_marker() -> Result<String, HostError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| {
        HostError::new(
            DiagnosticKind::Transport,
            format!("generate tmux split mismatch marker: {error}"),
        )
    })?;
    Ok(format!(
        "GHOSTHUB_TMUX_SPLIT_MISMATCH_{:032x}",
        u128::from_ne_bytes(bytes)
    ))
}

pub(crate) fn tmux_quote(argument: &str) -> String {
    crate::remote::shell_quoted_argument(argument)
}

/// Build an atomic tmux command queue that verifies the attached client's
/// stable identity, displayed session identity, and active pane in the
/// client's own `after-refresh-client` hook context before running `action`.
pub(crate) fn guarded_client_arguments(
    expected_session: &SessionIdentity,
    expected_client: &TmuxClientIdentity,
    pane_id: &str,
    action: &str,
    marker: &str,
    hook_index: u32,
) -> Vec<String> {
    let hook_name = format!("after-refresh-client[{hook_index}]");
    // Nested conditionals expand `client_tty` only for the client whose PID
    // and creation time already match. tmux does not short-circuit `&&`, and
    // reading `client_tty` from a connection that has not identified itself
    // yet (such as a concurrent `tmux list-sessions`) crashes the server.
    let client_condition = format!(
        "#{{?#{{==:#{{client_pid}},{}}},#{{?#{{==:#{{client_created}},{}}},#{{==:#{{client_tty}},{}}},}},}}",
        expected_client.client_pid(),
        expected_client.client_created_at(),
        expected_client.client_tty(),
    );
    let exact_client = format!("#{{==:#{{L:#{{?{client_condition},1,}}}},1}}");
    let session_condition = crate::local::tmux_identity_condition(expected_session);
    let condition = format!(
        "#{{&&:{session_condition},#{{&&:{exact_client},#{{==:#{{pane_id}},{pane_id}}}}}}}"
    );
    let mismatch_action = format!("display-message -p {marker}");
    let guarded_action = format!(
        "if-shell -F {} {} {}",
        tmux_quote(&condition),
        tmux_quote(action),
        tmux_quote(&mismatch_action),
    );
    let remove_hook = format!("set-hook -gu {hook_name}");
    let marker_condition = format!("#{{==:#{{hook_argument_0}},{marker}}}");
    let hook_body = format!(
        "if-shell -F {} {} ''",
        tmux_quote(&marker_condition),
        tmux_quote(&format!("{remove_hook} ; {guarded_action}")),
    );
    vec![
        "set-hook".into(),
        "-g".into(),
        hook_name.clone(),
        hook_body,
        ";".into(),
        "refresh-client".into(),
        "-t".into(),
        expected_client.client_tty().to_owned(),
        marker.into(),
        ";".into(),
        "set-hook".into(),
        "-gu".into(),
        hook_name,
    ]
}

pub(crate) fn guarded_split_arguments(
    expected_session: &SessionIdentity,
    expected_client: &TmuxClientIdentity,
    pane_id: &str,
    direction: PaneSplitDirection,
    marker: &str,
    hook_index: u32,
) -> Vec<String> {
    let action = format!("split-window {} -t {pane_id}", direction.tmux_flag());
    guarded_client_arguments(
        expected_session,
        expected_client,
        pane_id,
        &action,
        marker,
        hook_index,
    )
}

pub(crate) fn cleanup_hook_arguments(hook_index: u32) -> [String; 3] {
    [
        "set-hook".into(),
        "-gu".into(),
        format!("after-refresh-client[{hook_index}]"),
    ]
}

pub(crate) fn output_indicates_client_mismatch(stdout: &[u8], stderr: &[u8], marker: &str) -> bool {
    let stdout_text = String::from_utf8_lossy(stdout);
    if stdout_text.lines().any(|line| line.trim() == marker) {
        return true;
    }
    let stderr_text = String::from_utf8_lossy(stderr);
    stderr_text.lines().any(|line| line.trim() == marker)
        || stderr_text
            .trim()
            .to_ascii_lowercase()
            .starts_with("can't find client:")
}

pub(crate) const fn herdr_arguments(direction: PaneSplitDirection) -> [&'static str; 5] {
    [
        "pane",
        "split",
        "--direction",
        direction.herdr_direction(),
        "--focus",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_split_arguments_verify_client_session_and_pane_atomically() {
        let session = SessionIdentity::new(42, "$3", 1_700_000_000);
        let client = TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7");
        let args = guarded_split_arguments(
            &session,
            &client,
            "%12",
            PaneSplitDirection::Right,
            "MISMATCH_1",
            1_234_567_890,
        );
        assert_eq!(args[0], "set-hook");
        assert_eq!(args[2], "after-refresh-client[1234567890]");
        assert!(args[3].contains("client_pid},99"));
        assert!(args[3].contains("client_created},1700000001"));
        assert!(args[3].contains("client_tty},/dev/pts/7"));
        assert!(args[3].contains("session_id},$3"));
        assert!(args[3].contains("pane_id},%12"));
        assert!(args[3].contains("split-window -h -t %12"));
        assert_eq!(args[5], "refresh-client");
        assert_eq!(args[7], "/dev/pts/7");
        assert_eq!(args[8], "MISMATCH_1");
        assert_eq!(args[12], "after-refresh-client[1234567890]");
    }

    #[test]
    fn parse_attached_client_pane_rejects_switched_session_and_missing_client() {
        let session_a = SessionIdentity::new(42, "$1", 1_700_000_000);
        let client = TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7");

        let on_a = b"42|99|1700000001|/dev/pts/7|$1|1700000000|%5\n";
        assert_eq!(
            parse_attached_client_pane(on_a, &session_a, &client).unwrap(),
            "%5"
        );

        let switched_to_b = b"42|99|1700000001|/dev/pts/7|$2|1700000050|%8\n";
        let err = parse_attached_client_pane(switched_to_b, &session_a, &client).unwrap_err();
        assert!(err.to_string().contains("session changed"));

        let different_client = b"42|100|1700000002|/dev/pts/8|$1|1700000000|%5\n";
        let err = parse_attached_client_pane(different_client, &session_a, &client).unwrap_err();
        assert!(err.to_string().contains("client is unavailable"));
    }

    #[test]
    fn parse_attached_client_session_reports_switched_session_and_missing_client() {
        let client = TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7");
        let switched_to_b = b"42|100|1700000002|/dev/pts/8|$1|1700000000|%5\n\
42|99|1700000001|/dev/pts/7|$2|1700000050|%8\n";
        assert_eq!(
            parse_attached_client_session(switched_to_b, &client).unwrap(),
            Some(SessionIdentity::new(42, "$2", 1_700_000_050))
        );
        let different_client = b"42|100|1700000002|/dev/pts/8|$1|1700000000|%5\n";
        assert_eq!(
            parse_attached_client_session(different_client, &client).unwrap(),
            None
        );
        let wrong_tty = b"42|99|1700000001|/dev/pts/9|$2|1700000050|%8\n";
        assert_eq!(
            parse_attached_client_session(wrong_tty, &client).unwrap(),
            None
        );
        let wrong_created = b"42|99|1700000099|/dev/pts/7|$2|1700000050|%8\n";
        assert_eq!(
            parse_attached_client_session(wrong_created, &client).unwrap(),
            None
        );
    }

    #[test]
    fn parse_attached_client_pane_ignores_unrelated_clients_without_a_terminal() {
        let session = SessionIdentity::new(42, "$1", 1_700_000_000);
        let client = TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7");
        let probe = b"42|300|1700000009||$4|1700000008|%20\n\
42|99|1700000001|/dev/pts/7|$1|1700000000|%5\n";
        assert_eq!(
            parse_attached_client_pane(probe, &session, &client).unwrap(),
            "%5"
        );

        let malformed_match = b"42|99|1700000001|/dev/pts/7|$1|1700000000|5\n";
        let err = parse_attached_client_pane(malformed_match, &session, &client).unwrap_err();
        assert!(err.to_string().contains("invalid pane ID"));
    }

    #[test]
    fn tmux_identifier_validators_reject_injection_and_malformed_values() {
        assert!(is_valid_tmux_session_id("$0"));
        assert!(!is_valid_tmux_session_id("$3; kill-server"));
        assert!(is_valid_tmux_pane_id("%0"));
        assert!(!is_valid_tmux_pane_id("%1; kill-server"));
        assert!(is_valid_tmux_client_tty("/dev/pts/42"));
        assert!(!is_valid_tmux_client_tty("pts/42"));
        assert!(!is_valid_tmux_client_tty("/dev/pts/42,1}"));
        assert!(!is_valid_tmux_client_tty("/dev/pts/42'"));
    }

    #[test]
    fn herdr_split_arguments_match_cli_contract() {
        assert_eq!(
            herdr_arguments(PaneSplitDirection::Right),
            ["pane", "split", "--direction", "right", "--focus"]
        );
        assert_eq!(
            herdr_arguments(PaneSplitDirection::Down),
            ["pane", "split", "--direction", "down", "--focus"]
        );
    }
}
