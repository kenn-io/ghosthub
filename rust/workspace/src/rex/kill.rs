//! Process-wide Rex session kill fencing shared across every scene.
//!
//! Mirrors macOS `RexSessionKillCoordinator`:
//! - Serializes overlapping kills for the same `(host_id, session_id)`.
//! - Remembers up to 256 confirmed-killed `(host_id, session_id)` pairs so a
//!   stale in-flight `kwt rex ls` started before the kill cannot resurrect the
//!   sidebar row.
//! - Only confirmed kills (`KillOutcome::Killed`, exit 0) are tombstoned;
//!   `AlreadyGone` (exit 3), `Uncertain` (exit 4), and transport failures clear
//!   the in-flight lock without tombstoning.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

pub(crate) const MAX_KILLED_HISTORY: usize = 256;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key {
    host_id: String,
    session_id: String,
}

impl Key {
    fn new(host_id: &str, session_id: &str) -> Self {
        Self {
            host_id: host_id.to_owned(),
            session_id: session_id.to_owned(),
        }
    }
}

#[derive(Default)]
struct State {
    in_flight: HashSet<Key>,
    killed: HashSet<Key>,
    killed_order: VecDeque<Key>,
}

#[derive(Default)]
pub(crate) struct KillCoordinator {
    state: Mutex<State>,
}

impl KillCoordinator {
    /// Reserve an in-flight kill for `(host_id, session_id)`. Returns `false`
    /// if a kill is already in flight or this session was already confirmed
    /// killed.
    pub(crate) fn begin(&self, host_id: &str, session_id: &str) -> bool {
        let key = Key::new(host_id, session_id);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.in_flight.contains(&key) || state.killed.contains(&key) {
            return false;
        }
        state.in_flight.insert(key);
        true
    }

    /// Release the in-flight reservation. Only records a tombstone when
    /// `confirmed_killed` is `true` (exit 0 from `kwt rex kill`).
    pub(crate) fn finish(&self, host_id: &str, session_id: &str, confirmed_killed: bool) {
        let key = Key::new(host_id, session_id);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.in_flight.remove(&key);
        if confirmed_killed && state.killed.insert(key.clone()) {
            if state.killed_order.len() >= MAX_KILLED_HISTORY
                && let Some(oldest) = state.killed_order.pop_front()
            {
                state.killed.remove(&oldest);
            }
            state.killed_order.push_back(key);
        }
    }

    pub(crate) fn is_killed(&self, host_id: &str, session_id: &str) -> bool {
        let key = Key::new(host_id, session_id);
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .killed
            .contains(&key)
    }

    pub(crate) fn is_in_flight(&self, host_id: &str, session_id: &str) -> bool {
        let key = Key::new(host_id, session_id);
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .in_flight
            .contains(&key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_kills_are_serialized_and_only_confirmed_kills_tombstone() {
        let coordinator = KillCoordinator::default();
        assert!(coordinator.begin("ssh:a", "session:1"));
        assert!(coordinator.is_in_flight("ssh:a", "session:1"));
        assert!(!coordinator.begin("ssh:a", "session:1"));

        // Uncertain / already-gone / failed does not tombstone.
        coordinator.finish("ssh:a", "session:1", false);
        assert!(!coordinator.is_in_flight("ssh:a", "session:1"));
        assert!(!coordinator.is_killed("ssh:a", "session:1"));

        // Re-attempting succeeds, and confirmed kill tombstones the session.
        assert!(coordinator.begin("ssh:a", "session:1"));
        coordinator.finish("ssh:a", "session:1", true);
        assert!(coordinator.is_killed("ssh:a", "session:1"));
        assert!(!coordinator.begin("ssh:a", "session:1"));

        // Same session ID on a different host is independent.
        assert!(!coordinator.is_killed("ssh:b", "session:1"));
        assert!(coordinator.begin("ssh:b", "session:1"));
    }

    #[test]
    fn confirmed_kill_history_evicts_oldest_at_capacity() {
        let coordinator = KillCoordinator::default();
        for index in 0..=MAX_KILLED_HISTORY {
            let id = format!("session:{index}");
            assert!(coordinator.begin("ssh:a", &id));
            coordinator.finish("ssh:a", &id, true);
        }
        assert!(!coordinator.is_killed("ssh:a", "session:0"));
        assert!(coordinator.is_killed("ssh:a", "session:1"));
        assert!(coordinator.is_killed("ssh:a", &format!("session:{MAX_KILLED_HISTORY}")));
    }
}
