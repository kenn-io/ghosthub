use session::SessionIdentity;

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

pub(crate) fn tmux_arguments(
    expected_identity: &SessionIdentity,
    direction: PaneSplitDirection,
    marker: &str,
) -> Vec<String> {
    let flag = direction.tmux_flag();
    let target = format!("={}:", expected_identity.session_id());
    vec![
        "if-shell".into(),
        "-F".into(),
        "-t".into(),
        target.clone(),
        crate::local::tmux_identity_condition(expected_identity),
        format!("split-window {flag} -t {target}"),
        format!("display-message -p {marker}"),
    ]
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
    fn tmux_split_arguments_guard_identity_and_target_exact_session_id() {
        let identity = SessionIdentity::new(42, "$3", 1_700_000_000);
        let right = tmux_arguments(&identity, PaneSplitDirection::Right, "MISMATCH");
        assert_eq!(right[0], "if-shell");
        assert_eq!(right[3], "=$3:");
        assert_eq!(right[5], "split-window -h -t =$3:");
        assert_eq!(right[6], "display-message -p MISMATCH");

        let down = tmux_arguments(&identity, PaneSplitDirection::Down, "MISMATCH");
        assert_eq!(down[3], "=$3:");
        assert_eq!(down[5], "split-window -v -t =$3:");
    }

    #[test]
    fn tmux_session_id_validation_accepts_only_dollar_digits() {
        assert!(is_valid_tmux_session_id("$0"));
        assert!(is_valid_tmux_session_id("$42"));
        assert!(!is_valid_tmux_session_id(""));
        assert!(!is_valid_tmux_session_id("$"));
        assert!(!is_valid_tmux_session_id("3"));
        assert!(!is_valid_tmux_session_id("$3; kill-server"));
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
