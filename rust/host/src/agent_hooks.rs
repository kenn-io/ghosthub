use serde::Deserialize;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentHookAction {
    Status,
    Install,
    /// Install, taking over hooks another tool wrote with kwt's marker.
    Replace,
}

impl AgentHookAction {
    pub(crate) const fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::Status => &["agent-hook", "status", "--json"],
            Self::Install => &["agent-hook", "install", "--json"],
            Self::Replace => &["agent-hook", "install", "--replace", "--json"],
        }
    }

    /// Whether the action edits agent settings.
    #[must_use]
    pub const fn mutates(self) -> bool {
        matches!(self, Self::Install | Self::Replace)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct AgentHookStatus {
    pub agent: String,
    pub display_name: String,
    pub available: bool,
    pub installed: bool,
    pub current: bool,
    /// Hooks carrying kwt's marker that kwt did not install. Install leaves
    /// them alone; Replace takes them over.
    #[serde(default)]
    pub foreign: Vec<ForeignAgentHook>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ForeignAgentHook {
    pub event: String,
    #[serde(default)]
    pub matcher: Option<String>,
    pub command: String,
    #[serde(default)]
    pub managed_by: Option<String>,
}

/// Reads `kwt agent-hook ... --json` output given the command's exit status.
///
/// `install` exits 1 when it skipped hooks another tool owns, after printing
/// the updated status. That run succeeded for every other agent, so it is
/// read as a result. Every other non-zero exit is a failure, returned as
/// `None` for the caller to report in its own terms.
pub(crate) fn read(
    action: AgentHookAction,
    status: i32,
    stdout: &[u8],
) -> Option<Result<Vec<AgentHookStatus>, String>> {
    if status == 0 {
        return Some(parse(stdout));
    }
    if action == AgentHookAction::Install && status == 1 {
        return parse(stdout)
            .ok()
            .filter(|statuses| statuses.iter().any(|status| !status.foreign.is_empty()))
            .map(Ok);
    }
    None
}

fn parse(bytes: &[u8]) -> Result<Vec<AgentHookStatus>, String> {
    #[derive(Deserialize)]
    struct Response {
        agents: Vec<AgentHookStatus>,
    }
    serde_json::from_slice::<Response>(bytes)
        .map(|response| response.agents)
        .map_err(|error| format!("Could not read agent hook status: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_distinguish_missing_current_and_outdated_hooks() {
        let rows = parse(br#"{"agents":[
            {"agent":"claude","display_name":"Claude Code","available":true,"installed":false,"current":false},
            {"agent":"codex","display_name":"Codex","available":true,"installed":true,"current":true},
            {"agent":"gemini","display_name":"Gemini CLI","available":true,"installed":true,"current":false},
            {"agent":"cursor","display_name":"Cursor","available":false,"installed":false,"current":false}
        ]}"#).unwrap();
        assert_eq!(
            rows.iter()
                .filter(|row| row.available && !row.current)
                .map(|row| row.agent.as_str())
                .collect::<Vec<_>>(),
            ["claude", "gemini"]
        );
        assert_eq!(rows[0].display_name, "Claude Code");
        assert!(rows[0].foreign.is_empty());
        for invalid in [
            b"{}".as_slice(),
            b"{\"agents\":[{\"agent\":\"codex\"}]}",
            b"not json",
        ] {
            assert!(parse(invalid).is_err());
        }
    }

    const SKIPPED: &[u8] = br#"{"agents":[
        {"agent":"claude","display_name":"Claude Code","available":true,"installed":false,"current":false,
         "foreign":[{"event":"Stop","command":"/opt/tools/kwt agent-hook run --agent claude","managed_by":"skillshare"},
                    {"event":"Notification","matcher":"permission_prompt","command":"/old/kwt agent-hook run"}]},
        {"agent":"codex","display_name":"Codex","available":true,"installed":true,"current":true}
    ]}"#;

    #[test]
    fn install_that_skipped_another_tools_hooks_is_a_result() {
        let rows = read(AgentHookAction::Install, 1, SKIPPED).unwrap().unwrap();
        assert_eq!(
            rows[0].foreign,
            [
                ForeignAgentHook {
                    event: "Stop".to_owned(),
                    matcher: None,
                    command: "/opt/tools/kwt agent-hook run --agent claude".to_owned(),
                    managed_by: Some("skillshare".to_owned()),
                },
                ForeignAgentHook {
                    event: "Notification".to_owned(),
                    matcher: Some("permission_prompt".to_owned()),
                    command: "/old/kwt agent-hook run".to_owned(),
                    managed_by: None,
                },
            ]
        );
        assert!(rows[1].current);
    }

    #[test]
    fn other_failures_stay_failures() {
        // Only install skips hooks, and only with exit 1.
        assert!(read(AgentHookAction::Status, 1, SKIPPED).is_none());
        assert!(read(AgentHookAction::Replace, 1, SKIPPED).is_none());
        assert!(read(AgentHookAction::Install, 255, SKIPPED).is_none());
        // Exit 1 without skipped hooks is an ordinary failure.
        let clean = br#"{"agents":[{"agent":"codex","display_name":"Codex","available":true,"installed":false,"current":false}]}"#;
        assert!(read(AgentHookAction::Install, 1, clean).is_none());
        assert!(read(AgentHookAction::Install, 1, b"permission denied").is_none());
        assert!(
            read(AgentHookAction::Status, 0, b"not json")
                .unwrap()
                .is_err()
        );
    }
}
