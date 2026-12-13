//! Pane state written by `kwt agent-hook`, including unseen completed turns
//! whose visibility is resolved against per-session acknowledgement stamps.

use crate::{DiscoveredSession, SessionIdentity};

pub const AGENT_PANE_FORMAT: &str =
    "#{pid}|#{session_id}|#{session_created}|#{pane_id}|#{@kwt_agent}";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentState {
    Approval,
    Input,
    Done,
    Working,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentActivity {
    state: AgentState,
    stamp: u64,
    agent: String,
}

/// Raw pane-hook attention discovered for one tmux session, retaining both the
/// highest-priority live state (`Approval`, `Input`, or `Working`) and the
/// latest `Done` turn so acknowledging `Done` still reveals an active `Working`
/// pane in the same session.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionAgentAttention {
    live: Option<AgentActivity>,
    latest_done: Option<AgentActivity>,
}

impl SessionAgentAttention {
    #[must_use]
    pub fn from_activity(activity: AgentActivity) -> Self {
        let mut attention = Self::default();
        attention.record(activity);
        attention
    }

    pub fn record(&mut self, activity: AgentActivity) {
        if activity.state() == AgentState::Done {
            if self
                .latest_done
                .as_ref()
                .is_none_or(|previous| activity.stamp > previous.stamp)
            {
                self.latest_done = Some(activity);
            }
            return;
        }
        if self.live.as_ref().is_none_or(|previous| {
            activity.priority() < previous.priority()
                || (activity.priority() == previous.priority() && activity.stamp > previous.stamp)
        }) {
            self.live = Some(activity);
        }
    }

    #[must_use]
    pub const fn live(&self) -> Option<&AgentActivity> {
        self.live.as_ref()
    }

    #[must_use]
    pub const fn latest_done(&self) -> Option<&AgentActivity> {
        self.latest_done.as_ref()
    }

    /// Resolve the highest-priority visible state for this session:
    /// `Approval > Input > unacknowledged Done > Working`.
    #[must_use]
    pub fn resolve(&self, acknowledged_done_stamp: Option<u64>) -> Option<&AgentActivity> {
        if let Some(live) = self.live.as_ref()
            && matches!(live.state(), AgentState::Approval | AgentState::Input)
        {
            return Some(live);
        }
        if let Some(done) = self.latest_done.as_ref()
            && done.stamp() > acknowledged_done_stamp.unwrap_or(0)
        {
            return Some(done);
        }
        self.live.as_ref()
    }
}

/// Stable per-session key for acknowledging completed agent turns. Including
/// the tmux server PID, session ID, and creation timestamp ensures a recreated
/// session with the same name starts fresh.
#[must_use]
pub fn agent_attention_key(
    host_id: &str,
    socket_name: Option<&str>,
    session_name: &str,
    identity: &SessionIdentity,
) -> String {
    let socket = socket_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("default");
    format!(
        "{host_id}|{socket}|{session_name}|{}|{}|{}",
        identity.server_pid(),
        identity.session_id(),
        identity.created_at()
    )
}

impl AgentActivity {
    /// Parse the public KWT pane option. Absent or malformed hooks are silent.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let mut fields = value.split_whitespace();
        let state = match fields.next()? {
            "approval" => AgentState::Approval,
            "input" => AgentState::Input,
            "done" => AgentState::Done,
            "working" => AgentState::Working,
            _ => return None,
        };
        let stamp = fields.next()?.parse().ok().filter(|stamp| *stamp > 0)?;
        let agent = fields.next()?.to_owned();
        if fields.next().is_some() || agent.chars().any(char::is_control) {
            return None;
        }
        Some(Self {
            state,
            stamp,
            agent,
        })
    }

    #[must_use]
    pub const fn state(&self) -> AgentState {
        self.state
    }

    #[must_use]
    pub const fn stamp(&self) -> u64 {
        self.stamp
    }

    #[must_use]
    pub fn agent(&self) -> &str {
        &self.agent
    }

    /// True when the sidebar should surface this session in the attention tier.
    #[must_use]
    pub const fn needs_user(&self) -> bool {
        matches!(
            self.state,
            AgentState::Approval | AgentState::Input | AgentState::Done
        )
    }

    #[must_use]
    pub const fn title(&self) -> &'static str {
        match self.state {
            AgentState::Approval => "Approval",
            AgentState::Input => "Input",
            AgentState::Done => "Done",
            AgentState::Working => "Working",
        }
    }

    #[must_use]
    pub fn label(&self) -> String {
        let agent = match self.agent.as_str() {
            "agy" => "Antigravity".to_owned(),
            "claude" | "claude-code" => "Claude".to_owned(),
            "codex" => "Codex".to_owned(),
            "copilot" => "Copilot".to_owned(),
            "cursor" => "Cursor".to_owned(),
            "droid" => "Droid".to_owned(),
            "gemini" => "Gemini".to_owned(),
            "hermes" => "Hermes".to_owned(),
            "qwen" => "Qwen".to_owned(),
            "opencode" => "OpenCode".to_owned(),
            other => {
                let mut characters = other.chars();
                characters.next().map_or_else(String::new, |first| {
                    first.to_uppercase().collect::<String>() + characters.as_str()
                })
            }
        };
        match self.state {
            AgentState::Approval => format!("{agent} needs approval"),
            AgentState::Input => format!("{agent} is waiting for input"),
            AgentState::Done => format!("{agent} finished"),
            AgentState::Working => format!("{agent} is working"),
        }
    }

    const fn priority(&self) -> u8 {
        match self.state {
            AgentState::Approval => 0,
            AgentState::Input => 1,
            AgentState::Done => 2,
            AgentState::Working => 3,
        }
    }
}

/// Enrich fresh inventory only when a pane's full session identity matches.
/// A failed or malformed optional probe must never hide ordinary sessions.
pub fn apply_agent_activity(sessions: &mut [DiscoveredSession], output: &[u8]) {
    for session in sessions.iter_mut() {
        session.agent_attention = SessionAgentAttention::default();
    }
    let Ok(output) = std::str::from_utf8(output) else {
        return;
    };
    for line in output.lines() {
        let fields: Vec<_> = line.split('|').collect();
        let [pid, session_id, created, pane_id, value] = fields.as_slice() else {
            continue;
        };
        let (Ok(pid), Ok(created)) = (pid.parse::<u32>(), created.parse::<u64>()) else {
            continue;
        };
        if !pane_id
            .strip_prefix('%')
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
        {
            continue;
        }
        let Some(activity) = AgentActivity::parse(value) else {
            continue;
        };
        let Some(session) = sessions.iter_mut().find(|session| {
            let identity = session.identity();
            identity.server_pid() == pid
                && identity.session_id() == *session_id
                && identity.created_at() == created
        }) else {
            continue;
        };
        session.agent_attention.record(activity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_joins_exact_identities_and_prioritizes_waiting_and_done_panes() {
        let mut sessions = vec![
            DiscoveredSession::new("review", SessionIdentity::new(20, "$1", 30), 0),
            DiscoveredSession::new("build", SessionIdentity::new(20, "$2", 30), 0),
            DiscoveredSession::new("done", SessionIdentity::new(20, "$3", 30), 0),
        ];
        apply_agent_activity(&mut sessions, b"20|$1|30|%0|working 100 claude\n20|$1|30|%1|input 90 gemini\n20|$1|30|%2|approval 80 codex\n20|$1|30|%3|approval 85 claude\n20|$1|30|%4|done 150 codex\n20|$2|30|%4|working 101 codex\n20|$3|30|%5|done 102 codex\n20|$3|30|%6|working 99 claude\n21|$2|30|%6|approval 200 claude\n20|$2|31|%6|approval 200 claude\n20|$99|30|%6|approval 200 claude\n20|$2|30|%7|input 0 codex\n20|$2|30|%8|input oops codex\n20|$2|30|bad|input 200 codex\n20|$2|30|%9|input 200 codex extra\n");
        assert_eq!(
            sessions[0].agent_activity().unwrap().label(),
            "Claude needs approval"
        );
        assert_eq!(
            sessions[0].agent_attention().latest_done().unwrap().stamp(),
            150
        );
        assert_eq!(
            sessions[1].agent_activity().unwrap().label(),
            "Codex is working"
        );
        // Unacknowledged Done outranks Working.
        let done_session = &sessions[2];
        assert_eq!(
            done_session.agent_activity().unwrap().label(),
            "Codex finished"
        );
        assert_eq!(done_session.agent_activity().unwrap().title(), "Done");
        assert!(done_session.agent_activity().unwrap().needs_user());
        // Acknowledging the Done stamp reveals the concurrent Working pane.
        assert_eq!(
            done_session
                .agent_attention()
                .resolve(Some(102))
                .unwrap()
                .label(),
            "Claude is working"
        );
        // A newer Done stamp becomes visible again after an older acknowledgement.
        apply_agent_activity(&mut sessions, b"20|$3|30|%5|done 110 agy\n");
        assert!(sessions[0].agent_activity().is_none());
        assert!(sessions[1].agent_activity().is_none());
        assert_eq!(
            sessions[2]
                .agent_attention()
                .resolve(Some(102))
                .unwrap()
                .label(),
            "Antigravity finished"
        );
        assert!(sessions[2].agent_attention().resolve(Some(110)).is_none());
    }

    #[test]
    fn attention_key_distinguishes_recreated_sessions_and_sockets() {
        let original = SessionIdentity::new(20, "$1", 30);
        let replacement = SessionIdentity::new(20, "$1", 31);
        assert_eq!(
            agent_attention_key("local", None, "work", &original),
            "local|default|work|20|$1|30"
        );
        assert_ne!(
            agent_attention_key("local", None, "work", &original),
            agent_attention_key("local", None, "work", &replacement)
        );
        assert_eq!(
            agent_attention_key("ssh:dev", Some("kwt"), "work", &original),
            "ssh:dev|kwt|work|20|$1|30"
        );
    }
}
