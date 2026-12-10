//! Find in the active pane of a POSIX tmux 3.4+ session, through tmux copy
//! mode.
//!
//! A search or a step is fenced to the exact attached client, its session,
//! and its active pane. Ending a search needs no client: it addresses the
//! pane that was searched. A query never enters a log, a diagnostic, or an
//! error.

use std::fmt;

use model::DiagnosticKind;
use session::{SessionIdentity, TmuxClientIdentity, tmux_supports_copy_mode_option_terminator};

use crate::split::{self, tmux_quote};

/// The pane-split client probe with the server version last.
pub(crate) const FIND_CLIENT_PROBE_FORMAT: &str = "#{pid}|#{client_pid}|#{client_created}|#{client_tty}|#{session_id}|#{session_created}|#{pane_id}|#{version}";

/// One change to a pane's search.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TmuxFindMutation {
    Search(String),
    Next,
    Previous,
}

/// What tmux reports about the search after a mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TmuxFindState {
    /// tmux before 3.5, and a count tmux has not finished, give no total.
    Match {
        total: Option<u64>,
    },
    NoMatch,
}

/// Why a Find command failed. Each message is fixed text, so it can never
/// carry the query or tmux output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TmuxFindError(&'static str);

impl TmuxFindError {
    pub const TARGET_CHANGED: Self = Self("The attached tmux session changed.");
    pub const TRANSPORT: Self = Self("Find lost its connection to tmux.");
    pub const COMMAND: Self = Self("tmux could not search this pane.");
    pub const MALFORMED_STATE: Self = Self("tmux returned an invalid Find result.");

    #[must_use]
    pub const fn message(self) -> &'static str {
        self.0
    }

    pub(crate) const fn from_host(kind: DiagnosticKind) -> Self {
        match kind {
            DiagnosticKind::Timeout | DiagnosticKind::Transport => Self::TRANSPORT,
            _ => Self::COMMAND,
        }
    }
}

impl fmt::Display for TmuxFindError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for TmuxFindError {}

/// The pane a search ran in. Steps and the end of the search address it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TmuxFindPane {
    pane_id: String,
    /// tmux 3.6+ parses options in copy-mode commands, so a query that
    /// starts with a dash needs `--` before it.
    option_terminator: bool,
}

impl TmuxFindPane {
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    #[must_use]
    pub fn test_fixture(pane_id: &str) -> Self {
        Self {
            pane_id: pane_id.to_owned(),
            option_terminator: true,
        }
    }
}

/// Read the exact attached client's active pane from a client probe,
/// rejecting a missing, replaced, or switched-session client.
pub(crate) fn parse_find_pane(
    probe: &[u8],
    expected_session: &SessionIdentity,
    expected_client: &TmuxClientIdentity,
) -> Result<TmuxFindPane, TmuxFindError> {
    let text = std::str::from_utf8(probe).map_err(|_| TmuxFindError::MALFORMED_STATE)?;
    let mut clients = String::new();
    let mut version = "";
    for line in text.lines().filter(|line| !line.is_empty()) {
        let (client, server_version) = line
            .rsplit_once('|')
            .ok_or(TmuxFindError::MALFORMED_STATE)?;
        version = server_version;
        clients.push_str(client);
        clients.push('\n');
    }
    let pane_id =
        split::parse_attached_client_pane(clients.as_bytes(), expected_session, expected_client)
            .map_err(|error| match error.kind() {
                DiagnosticKind::Transport => TmuxFindError::TARGET_CHANGED,
                _ => TmuxFindError::MALFORMED_STATE,
            })?;
    Ok(TmuxFindPane {
        pane_id,
        option_terminator: tmux_supports_copy_mode_option_terminator(version),
    })
}

/// A mutation wrapped in the exact-client guard, with what reads its result.
pub(crate) struct GuardedFindCommand {
    pub arguments: Vec<String>,
    /// Removes the guard's hook when the command did not run to the end.
    pub cleanup_arguments: [String; 3],
    guard_marker: String,
    state_marker: String,
}

impl GuardedFindCommand {
    pub(crate) fn new(
        expected_session: &SessionIdentity,
        expected_client: &TmuxClientIdentity,
        pane: &TmuxFindPane,
        mutation: &TmuxFindMutation,
    ) -> Result<Self, TmuxFindError> {
        split::validate_split_identities(expected_session, expected_client)
            .map_err(|_| TmuxFindError::TARGET_CHANGED)?;
        if let TmuxFindMutation::Search(query) = mutation
            && (query.is_empty() || query.chars().any(char::is_control))
        {
            return Err(TmuxFindError::COMMAND);
        }
        let hook_index = split::random_hook_index().map_err(|_| TmuxFindError::COMMAND)?;
        let guard_marker = random_marker("GHOSTHUB_TMUX_FIND_MISMATCH_")?;
        let state_marker = random_marker("GHOSTHUB_TMUX_FIND_STATE_")?;
        let arguments = split::guarded_client_arguments(
            expected_session,
            expected_client,
            &pane.pane_id,
            &find_action(mutation, pane, &state_marker),
            &guard_marker,
            hook_index,
        );
        Ok(Self {
            arguments,
            cleanup_arguments: split::cleanup_hook_arguments(hook_index),
            guard_marker,
            state_marker,
        })
    }

    pub(crate) fn decode(
        &self,
        output: &crate::CommandOutput,
        over_ssh: bool,
    ) -> Result<TmuxFindState, TmuxFindError> {
        if split::output_indicates_client_mismatch(
            &output.stdout,
            &output.stderr,
            &self.guard_marker,
        ) {
            return Err(TmuxFindError::TARGET_CHANGED);
        }
        if over_ssh && output.status == 255 {
            return Err(TmuxFindError::TRANSPORT);
        }
        if output.status != 0 {
            return Err(TmuxFindError::COMMAND);
        }
        parse_find_state(&output.stdout, &self.state_marker).ok_or(TmuxFindError::MALFORMED_STATE)
    }
}

/// Take `pane` out of copy mode if it is still in the session that was
/// searched. This needs no attached client, so it also works after the
/// window detached, switched session, or closed.
pub(crate) fn end_find_arguments(
    expected_session: &SessionIdentity,
    pane: &TmuxFindPane,
) -> [String; 6] {
    let pane_id = &pane.pane_id;
    let searched_and_in_mode = format!(
        "#{{&&:{},#{{pane_in_mode}}}}",
        crate::local::tmux_identity_condition(expected_session)
    );
    [
        "if-shell".into(),
        "-F".into(),
        "-t".into(),
        pane_id.clone(),
        searched_and_in_mode,
        format!("send-keys -t {pane_id} -X cancel"),
    ]
}

fn random_marker(prefix: &str) -> Result<String, TmuxFindError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| TmuxFindError::COMMAND)?;
    Ok(format!("{prefix}{:032x}", u128::from_ne_bytes(bytes)))
}

/// The tmux commands for one mutation, ending with a marked line that
/// reports the search. tmux before 3.5 leaves the two count fields empty.
fn find_action(mutation: &TmuxFindMutation, pane: &TmuxFindPane, state_marker: &str) -> String {
    let pane_id = pane.pane_id.as_str();
    let quoted = |arguments: &[&str]| {
        arguments
            .iter()
            .map(|argument| tmux_quote(argument))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let copy_mode =
        |command: &[&str]| quoted(&[&["send-keys", "-t", pane_id, "-X"], command].concat());
    let mut commands = match mutation {
        TmuxFindMutation::Search(query) => {
            let search: &[&str] = if pane.option_terminator {
                &["search-backward-text", "--", query]
            } else {
                &["search-backward-text", query]
            };
            vec![
                quoted(&["copy-mode", "-t", pane_id]),
                copy_mode(&["history-bottom"]),
                copy_mode(search),
            ]
        }
        TmuxFindMutation::Next => vec![copy_mode(&["search-again"])],
        TmuxFindMutation::Previous => vec![copy_mode(&["search-reverse"])],
    };
    let state =
        format!("{state_marker}|#{{search_present}}|#{{search_count}}|#{{search_count_partial}}");
    commands.push(quoted(&["display-message", "-p", "-t", pane_id, &state]));
    commands.join(" ; ")
}

fn parse_find_state(stdout: &[u8], marker: &str) -> Option<TmuxFindState> {
    let text = std::str::from_utf8(stdout).ok()?;
    let line = text
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .rfind(|line| line.split('|').next() == Some(marker))?;
    let fields: Vec<&str> = line.split('|').collect();
    let [_, present, count, partial] = fields[..] else {
        return None;
    };
    match present {
        "0" => Some(TmuxFindState::NoMatch),
        "1" => Some(TmuxFindState::Match {
            total: (partial == "0").then(|| count.parse().ok()).flatten(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARKER: &str = "GHOSTHUB_TMUX_FIND_STATE_abc";

    fn state(line: &str) -> Option<TmuxFindState> {
        parse_find_state(format!("noise\n{line}\nwarning\n").as_bytes(), MARKER)
    }

    #[test]
    fn a_total_is_reported_only_when_tmux_finished_counting() {
        assert_eq!(
            state("GHOSTHUB_TMUX_FIND_STATE_abc|1|5|0"),
            Some(TmuxFindState::Match { total: Some(5) })
        );
        // Still counting.
        assert_eq!(
            state("GHOSTHUB_TMUX_FIND_STATE_abc|1|5|1"),
            Some(TmuxFindState::Match { total: None })
        );
        // tmux 3.4 does not know the count fields and leaves them empty.
        assert_eq!(
            state("GHOSTHUB_TMUX_FIND_STATE_abc|1||"),
            Some(TmuxFindState::Match { total: None })
        );
        assert_eq!(
            state("GHOSTHUB_TMUX_FIND_STATE_abc|0||"),
            Some(TmuxFindState::NoMatch)
        );
    }

    #[test]
    fn a_result_without_this_commands_marked_line_is_rejected() {
        for line in [
            "",
            "GHOSTHUB_TMUX_FIND_STATE_other|1|5|0",
            "GHOSTHUB_TMUX_FIND_STATE_abc|x|5|0",
            "GHOSTHUB_TMUX_FIND_STATE_abc|1|5|0|extra",
            "GHOSTHUB_TMUX_FIND_STATE_abc|1",
        ] {
            assert_eq!(state(line), None, "{line}");
        }
    }

    #[test]
    fn a_query_that_starts_with_a_dash_is_terminated_only_where_tmux_parses_options() {
        let session = SessionIdentity::new(42, "$1", 1_700_000_000);
        let client = TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7");
        let search = TmuxFindMutation::Search("-foo".into());
        let action = |version: &str| {
            let probe = format!("42|99|1700000001|/dev/pts/7|$1|1700000000|%9|{version}\n");
            let pane = parse_find_pane(probe.as_bytes(), &session, &client).expect("pane");
            find_action(&search, &pane, "S")
        };
        assert!(action("3.5a").contains("'search-backward-text' '-foo'"));
        assert!(action("3.6").contains("'search-backward-text' '--' '-foo'"));
    }

    #[test]
    fn the_probe_finds_only_the_expected_client_in_the_expected_session() {
        let session = SessionIdentity::new(42, "$1", 1_700_000_000);
        let client = TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7");
        let pane = |probe: &str| parse_find_pane(probe.as_bytes(), &session, &client);

        // Another client on the same server is not this window's.
        let found = pane(
            "42|77|1700000002|/dev/pts/3|$2|1700000010|%8|3.6\n\
             42|99|1700000001|/dev/pts/7|$1|1700000000|%5|3.6\n",
        )
        .expect("the expected client");
        assert_eq!(found.pane_id, "%5");

        // The client switched to another session, or is gone.
        assert_eq!(
            pane("42|99|1700000001|/dev/pts/7|$2|1700000010|%8|3.6\n"),
            Err(TmuxFindError::TARGET_CHANGED)
        );
        assert_eq!(pane(""), Err(TmuxFindError::TARGET_CHANGED));
        assert_eq!(pane("garbage\n"), Err(TmuxFindError::MALFORMED_STATE));
    }

    #[test]
    fn a_query_with_control_characters_is_refused() {
        let session = SessionIdentity::new(42, "$1", 1_700_000_000);
        let client = TmuxClientIdentity::new(99, 1_700_000_001, "/dev/pts/7");
        let pane = parse_find_pane(
            b"42|99|1700000001|/dev/pts/7|$1|1700000000|%5|3.6\n",
            &session,
            &client,
        )
        .expect("pane");
        let Err(error) = GuardedFindCommand::new(
            &session,
            &client,
            &pane,
            &TmuxFindMutation::Search("private-query-\nsecret".into()),
        ) else {
            panic!("a query with a newline must be refused");
        };
        assert_eq!(error, TmuxFindError::COMMAND);
    }
}
