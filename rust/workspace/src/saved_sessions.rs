//! Saved tmux session discovery, deduplicated restoration, dismissal, and
//! kill-forget fencing across local Linux/WSL and SSH hosts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use host::{CancellationToken, SavedTmuxSession, TmuxRestoreReport};

use crate::{
    AttachRequest, AttachTarget, HostItem, RemoteTmuxAttachRequest, RuntimeHost, RuntimeRemoteHost,
    SavedTmuxWindowRestore, Scene, SessionSelection, Workspace, WorkspaceContent, WorkspaceError,
    WorkspaceEvent, begin_snapshot_write, current_remote_context, is_local_host_id,
    lock_live_navigation, scene,
};

type RestoreKey = (String, String);
type FailedRestoreKey = (String, String, i64);
type FenceKey = (String, String, Option<String>);

struct InFlightRestore {
    continuing: bool,
    outcome: Mutex<Option<Result<TmuxRestoreReport, String>>>,
    done: Condvar,
}

impl InFlightRestore {
    const fn new(continuing: bool) -> Self {
        Self {
            continuing,
            outcome: Mutex::new(None),
            done: Condvar::new(),
        }
    }

    fn finish(&self, result: Result<TmuxRestoreReport, String>) {
        let mut guard = self
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(result);
        self.done.notify_all();
    }

    fn wait(&self) -> Result<TmuxRestoreReport, String> {
        let mut guard = self
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while guard.is_none() {
            guard = self
                .done
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        guard
            .as_ref()
            .expect("outcome populated before notify")
            .clone()
    }
}

#[derive(Default)]
struct CoordinatorState {
    active: HashMap<RestoreKey, Arc<InFlightRestore>>,
    /// Entries a dismiss is deleting. A restore must not rebuild one: kwt
    /// would delete its launch records while its panes start.
    dismissing: HashSet<RestoreKey>,
    fenced: HashMap<FenceKey, usize>,
    /// Entries kwt rebuilt that the saved list has not caught up with. Their
    /// rows stay busy until a listing made after the restore is published;
    /// a second restore would find the name in use and open nothing.
    restored: HashSet<RestoreKey>,
    /// Hosts with a listing running.
    refreshes_in_flight: HashMap<String, Listing>,
    /// Monotonic counter used to prove a listing started after a session ended.
    next_listing_epoch: u64,
    /// Highest `started_epoch` of a listing that succeeded for each host.
    completed_listing_epoch: HashMap<String, u64>,
    /// Error from the latest failed snapshot listing on each host along with
    /// the listing epoch it applies to; cleared once a listing succeeds or the
    /// user explicitly retries.
    last_listing_error: HashMap<String, ListingError>,
    /// Plain tmux session names rebuilt by Ghosthub that have not yet been
    /// observed by discovery to learn their new `SessionIdentity`, keyed by
    /// the minimum post-restore discovery generation that can confirm absence.
    pending_restored_session_names: HashMap<String, HashMap<String, u64>>,
    /// Exact `SessionIdentity` observed for each Ghosthub-restored plain tmux
    /// session on a host, so late-exiting windows only reattach to the actual
    /// restored session rather than an unrelated later session with the same name.
    restored_session_identities: HashMap<String, HashMap<String, session::SessionIdentity>>,
    /// Highest discovery generation observed by `observe_live_sessions` per host,
    /// so out-of-order stale discoveries cannot evict newer restored identities.
    observed_discovery_generation: HashMap<String, u64>,
    /// Monotonic counter used to prove a remote inventory discovery started
    /// after a tmux client exited or after a restore completed.
    next_remote_discovery_generation: u64,
    /// Highest remote discovery generation published per host, so older
    /// remote snapshots cannot supersede newer ones.
    published_remote_discovery_generation: HashMap<String, u64>,
    /// Failed window-restore results keyed by `(host_id, entry_id, saved_at)`,
    /// retained across background listings until an explicit Retry Restore for
    /// that session or a newer saved copy arrives so overlapping/late windows
    /// share the error.
    failed_window_restores: HashMap<FailedRestoreKey, FailedWindowRestore>,
}

#[derive(Clone)]
struct ListingError {
    epoch: u64,
    message: String,
}

struct FailedWindowRestore {
    session: String,
    message: String,
}

#[derive(Clone)]
struct RestoreClaimEntry {
    entry_id: String,
    session: String,
    saved_at: Option<i64>,
}

struct Listing {
    /// Epoch minted when this listing claimed `refreshes_in_flight`.
    started_epoch: u64,
    /// A request arrived while this listing ran, so its result may predate
    /// that request's change.
    again: bool,
    /// Cancelled when the host is removed or reconnects, so the listing
    /// stops holding that connection.
    cancellation: CancellationToken,
}

#[cfg(test)]
type TestRestoreRunner =
    Arc<dyn Fn(&str, &[String], bool) -> Result<TmuxRestoreReport, String> + Send + Sync>;

/// Shared across all scenes on one `Runtime`: deduplicates overlapping restores
/// of the same saved tmux entry (so a second caller never tears down a session
/// mid-restore) and holds reference-counted kill fences until `kwt session
/// forget` finishes.
#[derive(Default)]
pub(crate) struct SavedTmuxRestoreCoordinator {
    state: Mutex<CoordinatorState>,
    #[cfg(test)]
    test_restore_runner: Mutex<Option<TestRestoreRunner>>,
}

struct RestoreClaimGuard<'a> {
    coordinator: &'a SavedTmuxRestoreCoordinator,
    host_id: String,
    entries: Vec<RestoreClaimEntry>,
    flight: Arc<InFlightRestore>,
    completed: bool,
}

impl RestoreClaimGuard<'_> {
    fn finish(mut self, report: Result<TmuxRestoreReport, String>) {
        self.coordinator.complete_restore_claim(
            &self.host_id,
            &self.entries,
            &self.flight,
            &report,
        );
        self.completed = true;
        self.flight.finish(report);
    }
}

impl Drop for RestoreClaimGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            let report = Err("saved tmux session restore ended unexpectedly".to_owned());
            self.coordinator.complete_restore_claim(
                &self.host_id,
                &self.entries,
                &self.flight,
                &report,
            );
            self.flight.finish(report);
        }
    }
}

struct OwnedRestoreClaimGuard {
    coordinator: Arc<SavedTmuxRestoreCoordinator>,
    key: RestoreKey,
    session: String,
    saved_at: i64,
    flight: Arc<InFlightRestore>,
    completed: bool,
}

impl OwnedRestoreClaimGuard {
    /// Atomically record either restored entries or a window-restore failure
    /// and release active restore ownership under one coordinator lock, then
    /// wake any joined windows with the result.
    fn finish(mut self, report: Result<TmuxRestoreReport, String>) {
        let entries = [RestoreClaimEntry {
            entry_id: self.key.1.clone(),
            session: self.session.clone(),
            saved_at: Some(self.saved_at),
        }];
        self.coordinator
            .complete_restore_claim(&self.key.0, &entries, &self.flight, &report);
        self.completed = true;
        self.flight.finish(report);
    }
}

impl Drop for OwnedRestoreClaimGuard {
    fn drop(&mut self) {
        if !self.completed {
            let report = Err("saved tmux session restore ended unexpectedly".to_owned());
            let entries = [RestoreClaimEntry {
                entry_id: self.key.1.clone(),
                session: self.session.clone(),
                saved_at: Some(self.saved_at),
            }];
            self.coordinator
                .complete_restore_claim(&self.key.0, &entries, &self.flight, &report);
            self.flight.finish(report);
        }
    }
}

enum WindowRestoreClaim {
    Owner(OwnedRestoreClaimGuard),
    Joiner(Arc<InFlightRestore>),
    Failed(String),
    AlreadyRestored,
    Dismissing,
}

impl SavedTmuxRestoreCoordinator {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub(crate) fn is_restoring(&self, host_id: &str, entry_id: &str) -> bool {
        let key = (host_id.to_owned(), entry_id.to_owned());
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active.contains_key(&key) || state.restored.contains(&key)
    }

    /// kwt already rebuilt this entry and no newer listing has replaced it.
    fn was_restored(&self, host_id: &str, entry_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .restored
            .contains(&(host_id.to_owned(), entry_id.to_owned()))
    }

    /// A listing made after every finished restore on this host is about to
    /// be published, so it speaks for those entries now.
    #[cfg(test)]
    fn forget_restored(&self, host_id: &str) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .restored
            .retain(|(host, _)| host != host_id);
    }

    /// Cancel any running listing and drop per-host listing freshness, error,
    /// and restored-name state when a host disconnects or is removed.
    pub(crate) fn clear_host_state(&self, host_id: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(listing) = state.refreshes_in_flight.get(host_id) {
            listing.cancellation.cancel();
        }
        state.completed_listing_epoch.remove(host_id);
        state.last_listing_error.remove(host_id);
        state.pending_restored_session_names.remove(host_id);
        state.restored_session_identities.remove(host_id);
        state.observed_discovery_generation.remove(host_id);
        state.published_remote_discovery_generation.remove(host_id);
        state
            .failed_window_restores
            .retain(|(host, _, _), _| host != host_id);
    }

    fn record_failed_window_restore(
        &self,
        host_id: &str,
        entry_id: &str,
        session: &str,
        saved_at: i64,
        message: String,
    ) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .failed_window_restores
            .insert(
                (host_id.to_owned(), entry_id.to_owned(), saved_at),
                FailedWindowRestore {
                    session: session.to_owned(),
                    message,
                },
            );
    }

    fn failed_window_restore(
        &self,
        host_id: &str,
        entry_id: &str,
        saved_at: i64,
    ) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .failed_window_restores
            .get(&(host_id.to_owned(), entry_id.to_owned(), saved_at))
            .map(|failed| failed.message.clone())
    }

    /// Synchronously claim or join a shared window restore BEFORE queuing work
    /// on the background runtime so overlapping windows never miss an in-flight
    /// attempt, auto-retry a failed copy, or spawn a duplicate `kwt session restore`.
    fn claim_or_join_window_restore(
        self: &Arc<Self>,
        host_id: &str,
        entry_id: &str,
        session: &str,
        saved_at: i64,
        continuing: bool,
    ) -> WindowRestoreClaim {
        let key = (host_id.to_owned(), entry_id.to_owned());
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.dismissing.contains(&key) {
            return WindowRestoreClaim::Dismissing;
        }
        if state.restored.contains(&key) {
            return WindowRestoreClaim::AlreadyRestored;
        }
        if let Some(existing) = state.active.get(&key) {
            return WindowRestoreClaim::Joiner(Arc::clone(existing));
        }
        if let Some(failed) =
            state
                .failed_window_restores
                .get(&(host_id.to_owned(), entry_id.to_owned(), saved_at))
        {
            return WindowRestoreClaim::Failed(failed.message.clone());
        }
        let flight = Arc::new(InFlightRestore::new(continuing));
        state.active.insert(key.clone(), Arc::clone(&flight));
        WindowRestoreClaim::Owner(OwnedRestoreClaimGuard {
            coordinator: Arc::clone(self),
            key,
            session: session.to_owned(),
            saved_at,
            flight,
            completed: false,
        })
    }

    /// Mint a monotonic discovery generation before starting a remote
    /// inventory read or SSH connection.
    pub(crate) fn begin_remote_discovery(&self) -> u64 {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.next_remote_discovery_generation += 1;
        state.next_remote_discovery_generation
    }

    /// Minimum remote discovery generation strictly newer than any remote
    /// discovery started so far.
    pub(crate) fn next_remote_discovery_generation(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_remote_discovery_generation
            + 1
    }

    /// Record publication of `generation` for `host_id`. Returns `false` if a
    /// strictly newer remote discovery generation was already published.
    pub(crate) fn accept_remote_discovery(&self, host_id: &str, generation: Option<u64>) -> bool {
        let Some(generation) = generation else {
            return true;
        };
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let published = state
            .published_remote_discovery_generation
            .get(host_id)
            .copied()
            .unwrap_or(0);
        if generation < published {
            return false;
        }
        state
            .published_remote_discovery_generation
            .insert(host_id.to_owned(), generation);
        true
    }

    pub(crate) fn is_remote_discovery_superseded(&self, host_id: &str, generation: u64) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .published_remote_discovery_generation
            .get(host_id)
            .is_some_and(|published| generation < *published)
    }

    pub(crate) fn published_remote_discovery_generation(&self, host_id: &str) -> Option<u64> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .published_remote_discovery_generation
            .get(host_id)
            .copied()
    }

    pub(crate) fn record_restored_session_name(
        &self,
        host_id: &str,
        session: &str,
        min_discovery_generation: u64,
    ) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = state
            .pending_restored_session_names
            .entry(host_id.to_owned())
            .or_default()
            .entry(session.to_owned())
            .or_insert(min_discovery_generation);
        *entry = (*entry).max(min_discovery_generation);
    }

    /// Reconcile restored session provenance against a fresh live session list:
    /// bind pending restored names to their exact observed `SessionIdentity`,
    /// discard pending names once a post-restore discovery confirms they are
    /// absent, and evict recorded identities once those restored sessions
    /// disappear or are replaced by a different identity.
    pub(crate) fn observe_live_sessions(
        &self,
        host_id: &str,
        discovery_generation: Option<u64>,
        live_sessions: &[(&str, &session::SessionIdentity)],
    ) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(generation) = discovery_generation {
            if state
                .observed_discovery_generation
                .get(host_id)
                .is_some_and(|seen| generation < *seen)
            {
                return;
            }
            state
                .observed_discovery_generation
                .insert(host_id.to_owned(), generation);
        }
        let live_map: HashMap<&str, &session::SessionIdentity> =
            live_sessions.iter().copied().collect();
        let mut promoted: Vec<(String, session::SessionIdentity)> = Vec::new();
        if let Some(pending) = state.pending_restored_session_names.get_mut(host_id) {
            pending.retain(|name, min_generation| {
                if discovery_generation.is_none_or(|generation| generation < *min_generation) {
                    return true;
                }
                if let Some(identity) = live_map.get(name.as_str()) {
                    promoted.push((name.clone(), (*identity).clone()));
                }
                false
            });
            if pending.is_empty() {
                state.pending_restored_session_names.remove(host_id);
            }
        }
        if let Some(identities) = state.restored_session_identities.get_mut(host_id) {
            identities.retain(|name, recorded| {
                live_map
                    .get(name.as_str())
                    .is_some_and(|current| **current == *recorded)
            });
            if identities.is_empty() {
                state.restored_session_identities.remove(host_id);
            }
        }
        if !promoted.is_empty() {
            let entry = state
                .restored_session_identities
                .entry(host_id.to_owned())
                .or_default();
            for (name, identity) in promoted {
                entry.insert(name, identity);
            }
        }
    }

    #[must_use]
    pub(crate) fn was_session_restored(
        &self,
        host_id: &str,
        session: &str,
        identity: &session::SessionIdentity,
    ) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .restored_session_identities
            .get(host_id)
            .and_then(|identities| identities.get(session))
            .is_some_and(|recorded| recorded == identity)
    }

    fn has_restored_session_name(&self, host_id: &str, session: &str) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .pending_restored_session_names
            .get(host_id)
            .is_some_and(|names| names.contains_key(session))
            || state
                .restored_session_identities
                .get(host_id)
                .is_some_and(|identities| identities.contains_key(session))
    }

    /// Reserve a freshness epoch strictly newer than any completed or in-flight
    /// listing on `host_id`. If a listing is currently running, marks it stale
    /// so a fresh listing runs after it.
    pub(crate) fn request_fresh_listing_epoch(&self, host_id: &str) -> u64 {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.next_listing_epoch += 1;
        let needed = state.next_listing_epoch;
        if let Some(listing) = state.refreshes_in_flight.get_mut(host_id) {
            listing.again = true;
        }
        needed
    }

    fn listing_status(&self, host_id: &str) -> (u64, bool, Option<ListingError>) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let completed = state
            .completed_listing_epoch
            .get(host_id)
            .copied()
            .unwrap_or(0);
        let in_flight = state.refreshes_in_flight.contains_key(host_id);
        let error = state.last_listing_error.get(host_id).cloned();
        (completed, in_flight, error)
    }

    /// Atomically commit a successful listing while it still owns
    /// `refreshes_in_flight` and has not been invalidated by a newer request
    /// or cancellation. Clears `restored` and `last_listing_error` and advances
    /// `completed_listing_epoch` together so stale results never overwrite
    /// newer entries or appear fresh.
    fn commit_listing_publication(&self, host_id: &str, started_epoch: u64) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owns_fresh = state
            .refreshes_in_flight
            .get(host_id)
            .is_some_and(|listing| {
                listing.started_epoch == started_epoch
                    && !listing.again
                    && !listing.cancellation.is_cancelled()
            });
        let completed = state
            .completed_listing_epoch
            .get(host_id)
            .copied()
            .unwrap_or(0);
        if !owns_fresh || started_epoch <= completed {
            return false;
        }
        state.restored.retain(|(host, _)| host != host_id);
        state.last_listing_error.remove(host_id);
        state
            .completed_listing_epoch
            .insert(host_id.to_owned(), started_epoch);
        true
    }

    /// Record a listing scheduling failure and release `refreshes_in_flight`
    /// atomically so even when another request arrived meanwhile, waiting
    /// windows immediately surface the error instead of stalling on Checking.
    fn fail_refresh_spawn(&self, host_id: &str, started_epoch: u64, message: String) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(listing) = state.refreshes_in_flight.get(host_id) else {
            return false;
        };
        if listing.started_epoch != started_epoch {
            return false;
        }
        let cancelled = listing.cancellation.is_cancelled();
        state.refreshes_in_flight.remove(host_id);
        if cancelled {
            return false;
        }
        // Cover both `started_epoch` and any fresh-lookup epoch that coalesced
        // onto this spawn via `listing.again`, without poisoning epochs minted
        // after this failure is recorded.
        let epoch = state.next_listing_epoch.max(started_epoch);
        state
            .last_listing_error
            .insert(host_id.to_owned(), ListingError { epoch, message });
        true
    }

    /// Atomically record a listing failure while the listing still owns
    /// `refreshes_in_flight` and has not been superseded or cancelled.
    fn commit_listing_error(&self, host_id: &str, started_epoch: u64, message: String) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owns_fresh = state
            .refreshes_in_flight
            .get(host_id)
            .is_some_and(|listing| {
                listing.started_epoch == started_epoch
                    && !listing.again
                    && !listing.cancellation.is_cancelled()
            });
        if !owns_fresh {
            return false;
        }
        state.last_listing_error.insert(
            host_id.to_owned(),
            ListingError {
                epoch: started_epoch,
                message,
            },
        );
        true
    }

    fn clear_listing_error(&self, host_id: &str) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_listing_error
            .remove(host_id);
    }

    fn clear_failed_window_restores_for_session(&self, host_id: &str, session: &str) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .failed_window_restores
            .retain(|(host, _, _), failed| !(host == host_id && failed.session == session));
    }

    pub(crate) fn fence_kill(&self, host_id: &str, session: &str, socket_name: Option<&str>) {
        let key = (
            host_id.to_owned(),
            session.to_owned(),
            socket_name.map(str::to_owned),
        );
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *state.fenced.entry(key).or_insert(0) += 1;
        if socket_name.is_none() {
            if let Some(names) = state.pending_restored_session_names.get_mut(host_id) {
                names.remove(session);
            }
            if let Some(identities) = state.restored_session_identities.get_mut(host_id) {
                identities.remove(session);
            }
        }
    }

    pub(crate) fn lift_kill_fence(&self, host_id: &str, session: &str, socket_name: Option<&str>) {
        let key = (
            host_id.to_owned(),
            session.to_owned(),
            socket_name.map(str::to_owned),
        );
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = state.fenced.get_mut(&key) {
            if *count > 1 {
                *count -= 1;
            } else {
                state.fenced.remove(&key);
            }
        }
    }

    #[must_use]
    pub(crate) fn is_kill_fenced(
        &self,
        host_id: &str,
        session: &str,
        socket_name: Option<&str>,
    ) -> bool {
        let key = (
            host_id.to_owned(),
            session.to_owned(),
            socket_name.map(str::to_owned),
        );
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fenced
            .contains_key(&key)
    }

    /// Claim the host's listing and return its cancellation token and start
    /// epoch. A caller that finds one running asks it to list again when it
    /// finishes and gets `None`.
    fn begin_refresh(&self, host_id: &str) -> Option<(CancellationToken, u64)> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(listing) = state.refreshes_in_flight.get_mut(host_id) {
            listing.again = true;
            return None;
        }
        state.next_listing_epoch += 1;
        let started_epoch = state.next_listing_epoch;
        let cancellation = CancellationToken::new();
        state.refreshes_in_flight.insert(
            host_id.to_owned(),
            Listing {
                started_epoch,
                again: false,
                cancellation: cancellation.clone(),
            },
        );
        Some((cancellation, started_epoch))
    }

    /// Release the host's listing if it still belongs to `started_epoch`.
    /// Returns true when a request arrived while it ran, so the host must be
    /// listed again.
    fn end_refresh_if_current(&self, host_id: &str, started_epoch: u64) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .refreshes_in_flight
            .get(host_id)
            .is_some_and(|listing| listing.started_epoch == started_epoch)
        {
            state
                .refreshes_in_flight
                .remove(host_id)
                .is_some_and(|listing| listing.again)
        } else {
            false
        }
    }

    /// Release the host's listing. True when a request arrived while it ran,
    /// so its result may be stale and the host must be listed again.
    #[cfg(test)]
    fn end_refresh(&self, host_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .refreshes_in_flight
            .remove(host_id)
            .is_some_and(|listing| listing.again)
    }

    /// Reserve an entry for deletion. False when a restore or another
    /// dismiss already holds it.
    fn begin_dismiss(&self, host_id: &str, entry_id: &str) -> bool {
        let key = (host_id.to_owned(), entry_id.to_owned());
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !state.active.contains_key(&key)
            && !state.restored.contains(&key)
            && state.dismissing.insert(key)
    }

    fn end_dismiss(&self, host_id: &str, entry_id: &str) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dismissing
            .remove(&(host_id.to_owned(), entry_id.to_owned()));
    }

    /// Restore `entry_ids` on `host_id`, deduplicating any entries already being
    /// restored by another caller/window and leaving out any a dismiss is
    /// deleting. `on_claim` runs once the new claim is registered (so UI rows
    /// can show `restoring…`) and `run` executes `kwt session restore` for only
    /// the newly claimed IDs outside the lock.
    #[cfg(test)]
    pub(crate) fn restore(
        &self,
        host_id: &str,
        entry_ids: &[String],
        continuing: bool,
        on_claim: impl FnOnce(),
        run: impl FnOnce(&[String]) -> Result<TmuxRestoreReport, String>,
    ) -> Result<TmuxRestoreReport, String> {
        let entries: Vec<RestoreClaimEntry> = entry_ids
            .iter()
            .map(|id| RestoreClaimEntry {
                entry_id: id.clone(),
                session: String::new(),
                saved_at: None,
            })
            .collect();
        self.restore_with_timestamps(host_id, &entries, continuing, on_claim, run)
    }

    /// Restore saved entries on `host_id`, deduplicating overlapping attempts
    /// and atomically recording per-entry restored or failed state (when
    /// `saved_at` is supplied) before releasing ownership.
    fn restore_with_timestamps(
        &self,
        host_id: &str,
        entries_with_ts: &[RestoreClaimEntry],
        continuing: bool,
        on_claim: impl FnOnce(),
        run: impl FnOnce(&[String]) -> Result<TmuxRestoreReport, String>,
    ) -> Result<TmuxRestoreReport, String> {
        let mut joined: Vec<Arc<InFlightRestore>> = Vec::new();
        let mut claimed: Vec<RestoreClaimEntry> = Vec::new();
        let mut claimed_flight: Option<Arc<InFlightRestore>> = None;

        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for entry in entries_with_ts {
                let key = (host_id.to_owned(), entry.entry_id.clone());
                if state.dismissing.contains(&key) || state.restored.contains(&key) {
                    continue;
                }
                if let Some(existing) = state.active.get(&key) {
                    if !joined.iter().any(|item| Arc::ptr_eq(item, existing)) {
                        joined.push(Arc::clone(existing));
                    }
                } else {
                    claimed.push(entry.clone());
                }
            }
            if !claimed.is_empty() {
                let flight = Arc::new(InFlightRestore::new(continuing));
                for entry in &claimed {
                    state.active.insert(
                        (host_id.to_owned(), entry.entry_id.clone()),
                        Arc::clone(&flight),
                    );
                }
                claimed_flight = Some(flight);
            }
        }

        if let Some(flight) = claimed_flight {
            on_claim();
            let claimed_ids: Vec<String> =
                claimed.iter().map(|entry| entry.entry_id.clone()).collect();
            let guard = RestoreClaimGuard {
                coordinator: self,
                host_id: host_id.to_owned(),
                entries: claimed,
                flight: Arc::clone(&flight),
                completed: false,
            };
            let result = run(&claimed_ids);
            guard.finish(result);
            joined.push(flight);
        }

        let requested: HashSet<&str> = entries_with_ts
            .iter()
            .map(|entry| entry.entry_id.as_str())
            .collect();
        let mut entries = Vec::new();
        for flight in joined {
            let report = flight.wait()?;
            for mut entry in report.entries {
                if !requested.contains(entry.id.as_str()) {
                    continue;
                }
                if continuing && !flight.continuing {
                    entry.notes.push(
                        "another window restored it without continuing its agents".to_owned(),
                    );
                }
                entries.push(entry);
            }
        }
        Ok(TmuxRestoreReport { entries })
    }
}

impl SavedTmuxRestoreCoordinator {
    /// Atomically record restored entries and failed saved copies under one
    /// coordinator lock before releasing active restore ownership, so neither
    /// a sidebar restore nor a window restore leaves a window where late
    /// callers can auto-retry a failed copy or see a rebuilt entry as idle.
    fn complete_restore_claim(
        &self,
        host_id: &str,
        entries: &[RestoreClaimEntry],
        flight: &Arc<InFlightRestore>,
        report: &Result<TmuxRestoreReport, String>,
    ) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut any_restored = false;
        for entry in entries {
            let restored = report.as_ref().ok().is_some_and(|ok_report| {
                ok_report.entries.iter().any(|item| {
                    item.id == entry.entry_id
                        && matches!(item.outcome.as_str(), "restored" | "partially restored")
                })
            });
            if restored {
                state
                    .restored
                    .insert((host_id.to_owned(), entry.entry_id.clone()));
                state
                    .failed_window_restores
                    .retain(|(host, id, _), _| !(host == host_id && id == &entry.entry_id));
                any_restored = true;
            } else if let Some(saved_at) = entry.saved_at
                && let Some(message) = window_restore_failure_message(&entry.entry_id, report)
            {
                state.failed_window_restores.insert(
                    (host_id.to_owned(), entry.entry_id.clone(), saved_at),
                    FailedWindowRestore {
                        session: entry.session.clone(),
                        message,
                    },
                );
            }
            let key = (host_id.to_owned(), entry.entry_id.clone());
            if state
                .active
                .get(&key)
                .is_some_and(|existing| Arc::ptr_eq(existing, flight))
            {
                state.active.remove(&key);
            }
        }
        if any_restored && let Some(listing) = state.refreshes_in_flight.get_mut(host_id) {
            listing.again = true;
        }
    }
}

/// Project restorable standalone saved tmux entries for one host:
/// - keeps only the default tmux server, the one server whose standalone
///   sessions the sidebar lists, so a restored session has a row to open
///   (entries from another socket directory are dropped when published)
/// - omits worktree/directory entries (restored via `kwt open`), `name_taken`
///   entries, already-live sessions, and kill-fenced sessions
/// - keeps only the newest entry per session name
/// - stamps live `is_restoring` state when `coordinator` is supplied, or
///   preserves the already-stamped flag on `HostItem` otherwise
pub(crate) fn project_restorable(
    host: &HostItem,
    raw: &[SavedTmuxSession],
    coordinator: Option<&SavedTmuxRestoreCoordinator>,
) -> Vec<SavedTmuxSession> {
    let live: HashSet<&str> = host
        .sessions()
        .iter()
        .map(crate::SessionItem::name)
        .collect();

    let mut newest: BTreeMap<&str, SavedTmuxSession> = BTreeMap::new();
    for entry in raw {
        if !entry.is_on_default_server() || entry.worktree || entry.name_taken {
            continue;
        }
        let fenced =
            coordinator.is_some_and(|coord| coord.is_kill_fenced(host.id(), &entry.session, None));
        if live.contains(entry.session.as_str()) || fenced {
            continue;
        }
        let key = entry.session.as_str();
        match newest.get(key) {
            Some(existing) if existing.saved_at >= entry.saved_at => {}
            _ => {
                let mut projected = entry.clone();
                if let Some(coord) = coordinator {
                    projected.is_restoring = coord.is_restoring(host.id(), &entry.id);
                }
                newest.insert(key, projected);
            }
        }
    }
    newest.into_values().collect()
}

/// kwt also lists default servers it saved from other socket directories and
/// restores each on the path it recorded. With a configured socket directory,
/// the server this host lists and attaches is `<directory>/tmux-<uid>/default`
/// and no other.
fn on_listed_server(socket_directory: Option<&str>, entry: &SavedTmuxSession) -> bool {
    socket_directory.is_none_or(|directory| {
        let socket = std::path::Path::new(&entry.socket.path);
        !entry.is_on_default_server()
            || socket.parent().and_then(std::path::Path::parent)
                == Some(std::path::Path::new(directory))
    })
}

pub(crate) fn sync_restoring_flags(scene: &Scene, host_id: &str) {
    let _snapshot_write = begin_snapshot_write(&scene.runtime);
    let coordinator = &scene.runtime.saved_tmux_restores;
    let mut hosts = scene
        .runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = hosts.iter_mut().find(|host| host.id() == host_id) {
        let mut changed = false;
        for entry in &mut host.saved_tmux_sessions {
            let restoring = coordinator.is_restoring(host_id, &entry.id);
            if entry.is_restoring != restoring {
                entry.is_restoring = restoring;
                changed = true;
            }
        }
        if changed {
            scene.runtime.revision.fetch_add(1, Ordering::Release);
        }
    }
}

pub(crate) fn hide_fenced_entries(scene: &Scene, host_id: &str) {
    let _snapshot_write = begin_snapshot_write(&scene.runtime);
    let coordinator = &scene.runtime.saved_tmux_restores;
    let mut hosts = scene
        .runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = hosts.iter_mut().find(|host| host.id() == host_id) {
        let before = host.saved_tmux_sessions.len();
        host.saved_tmux_sessions.retain(|entry| {
            !coordinator.is_kill_fenced(host_id, &entry.session, entry.tmux_socket_name())
        });
        if host.saved_tmux_sessions.len() != before {
            scene.runtime.revision.fetch_add(1, Ordering::Release);
        }
    }
}

fn publish_saved_sessions(
    scene: &Scene,
    host_id: &str,
    socket_directory: Option<&str>,
    started_epoch: u64,
    sessions: Vec<SavedTmuxSession>,
) -> bool {
    let _snapshot_write = begin_snapshot_write(&scene.runtime);
    let coordinator = &scene.runtime.saved_tmux_restores;
    let mut hosts = scene
        .runtime
        .hosts
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A disconnect clears the list under this same lock; a listing that was
    // still running then must not put it back.
    if let Some(host) = hosts.iter_mut().find(|host| {
        host.id() == host_id
            && !matches!(
                host.connection(),
                crate::HostConnectionState::Disconnected | crate::HostConnectionState::Unavailable
            )
    }) {
        if !coordinator.commit_listing_publication(host_id, started_epoch) {
            return false;
        }
        let projected: Vec<SavedTmuxSession> = sessions
            .into_iter()
            .filter(|entry| {
                on_listed_server(socket_directory, entry)
                    && !coordinator.is_kill_fenced(
                        host_id,
                        &entry.session,
                        entry.tmux_socket_name(),
                    )
            })
            .map(|mut entry| {
                entry.is_restoring = coordinator.is_restoring(host_id, &entry.id);
                entry
            })
            .collect();
        if host.saved_tmux_sessions != projected {
            host.saved_tmux_sessions = projected;
            scene.runtime.revision.fetch_add(1, Ordering::Release);
        }
        return true;
    }
    false
}

/// The scene that started a background task, or another live scene when that
/// one has closed. Saved sessions and kill fences belong to the host, which
/// every scene shows, so their follow-up work must outlive one window.
fn surviving_scene(
    scene: &Weak<Scene>,
    runtime: &Weak<crate::runtime::Runtime>,
) -> Option<Arc<Scene>> {
    let live = |scene: &Arc<Scene>| !scene.closed.load(Ordering::Acquire);
    scene.upgrade().filter(live).or_else(|| {
        let runtime = runtime.upgrade()?;
        crate::runtime::live_scenes(&runtime).into_iter().find(live)
    })
}

pub(crate) fn refresh_local(scene: &Arc<Scene>) {
    if scene.closed.load(Ordering::Acquire) {
        return;
    }
    let Some((host_id, host, endpoint, runtime)) = ({
        let host_lock = scene
            .runtime
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        host_lock.as_ref().and_then(|published| {
            let context = &published.value;
            scene
                .runtime
                .local_config
                .as_ref()
                .and_then(|config| config.kwt_bundle())?;
            let host_id = scene
                .runtime
                .hosts
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .find(|item| is_local_host_id(item.id()))
                .map(|item| item.id().to_owned())?;
            Some((
                host_id,
                context.host.clone(),
                context.snapshot.endpoint().clone(),
                context.snapshot.runtime().clone(),
            ))
        })
    }) else {
        return;
    };
    let Some((cancellation, started_epoch)) =
        scene.runtime.saved_tmux_restores.begin_refresh(&host_id)
    else {
        return;
    };
    let socket_directory = host.socket_directory().map(str::to_owned);
    let weak_scene = Arc::downgrade(scene);
    let weak_runtime = Arc::downgrade(&scene.runtime);
    let restores = Arc::clone(&scene.runtime.saved_tmux_restores);
    let task_host_id = host_id.clone();
    let spawn_result = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-local",
        Box::new(move || {
            let result = host.discover_saved_tmux_sessions(&endpoint, &runtime, &cancellation);
            // Publish and advance freshness while this listing still owns
            // `refreshes_in_flight`, so an older listing can never overwrite
            // a newer one or appear current after a fresh request arrived.
            let Some(scene) = surviving_scene(&weak_scene, &weak_runtime) else {
                restores.end_refresh_if_current(&task_host_id, started_epoch);
                return;
            };
            let committed = if cancellation.is_cancelled() {
                false
            } else {
                match result {
                    Ok(Some(sessions)) => publish_saved_sessions(
                        &scene,
                        &task_host_id,
                        socket_directory.as_deref(),
                        started_epoch,
                        sessions,
                    ),
                    Ok(None) => restores.commit_listing_publication(&task_host_id, started_epoch),
                    Err(error) => restores.commit_listing_error(
                        &task_host_id,
                        started_epoch,
                        error.to_string(),
                    ),
                }
            };
            let stale = restores.end_refresh_if_current(&task_host_id, started_epoch);
            if stale {
                refresh_local(&scene);
            } else if committed {
                reconcile_ended_windows_after_listing(&scene.runtime, &task_host_id);
            }
        }),
    );
    if let Err(error) = spawn_result
        && scene.runtime.saved_tmux_restores.fail_refresh_spawn(
            &host_id,
            started_epoch,
            format!("Could not check saved tmux sessions: {error}"),
        )
    {
        reconcile_ended_windows_after_listing(&scene.runtime, &host_id);
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum RemoteListingConnectionState {
    Current,
    ReplacementActive,
    Disconnected,
}

fn remote_listing_connection_state(
    runtime: &crate::runtime::Runtime,
    host_id: &str,
    expected_generation: Option<u64>,
) -> RemoteListingConnectionState {
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(entry) = entries.get(host_id) else {
        return RemoteListingConnectionState::Disconnected;
    };
    let live = current_remote_context(entry).is_some();
    if expected_generation.is_some_and(|generation| entry.generation == generation && live) {
        return RemoteListingConnectionState::Current;
    }
    if live || entry.cancellation.is_some() {
        RemoteListingConnectionState::ReplacementActive
    } else {
        RemoteListingConnectionState::Disconnected
    }
}

/// Fail waiting ended-tmux windows on a remote host when its SSH connection
/// disappears and neither a replacement connection nor a replacement listing is
/// underway.
pub(crate) fn reconcile_remote_disconnect(
    runtime: &Arc<crate::runtime::Runtime>,
    host_id: &str,
    message: &str,
) {
    if remote_listing_connection_state(runtime, host_id, None)
        != RemoteListingConnectionState::Disconnected
        || runtime.saved_tmux_restores.listing_status(host_id).1
    {
        return;
    }
    for scene in crate::runtime::live_scenes(runtime) {
        let current_nav = scene.navigation_generation.load(Ordering::Acquire);
        let mut ended_guard = scene
            .ended_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(ended) = ended_guard.as_mut() else {
            continue;
        };
        if ended.host_id != host_id || ended.navigation_generation != current_nav {
            continue;
        }
        let awaiting_check = ended.phase == EndedTmuxPhase::Idle
            && (ended.state == Some(SavedTmuxWindowRestore::Checking) || !ended.confirmed_ended);
        let awaiting_restore_discovery = ended.state == Some(SavedTmuxWindowRestore::Restoring)
            && ended.phase == EndedTmuxPhase::AwaitingRestoredDiscovery;
        if awaiting_check || awaiting_restore_discovery {
            ended.phase = EndedTmuxPhase::Idle;
            ended.state = Some(SavedTmuxWindowRestore::Failed(message.to_owned()));
            publish_ended_window_state(&scene, ended);
        }
    }
}

fn finish_remote_saved_listing(
    scene: &Arc<Scene>,
    host_id: &str,
    generation: u64,
    started_epoch: u64,
    socket_directory: Option<&str>,
    cancelled: bool,
    result: Result<Vec<SavedTmuxSession>, host::RemoteTmuxError>,
) {
    let restores = &scene.runtime.saved_tmux_restores;
    let connection_state =
        remote_listing_connection_state(&scene.runtime, host_id, Some(generation));
    let committed = match connection_state {
        RemoteListingConnectionState::Current if !cancelled => match result {
            Ok(sessions) => {
                publish_saved_sessions(scene, host_id, socket_directory, started_epoch, sessions)
            }
            Err(error) => restores.commit_listing_error(host_id, started_epoch, error.to_string()),
        },
        RemoteListingConnectionState::Disconnected => {
            let message = match result {
                Err(error) if !cancelled => error.to_string(),
                _ => "The SSH host is not connected.".to_owned(),
            };
            restores.commit_listing_error(host_id, started_epoch, message)
        }
        RemoteListingConnectionState::Current | RemoteListingConnectionState::ReplacementActive => {
            false
        }
    };
    let stale = restores.end_refresh_if_current(host_id, started_epoch);
    if stale {
        refresh_remote(scene, host_id);
    } else if committed {
        reconcile_ended_windows_after_listing(&scene.runtime, host_id);
    } else if connection_state == RemoteListingConnectionState::Disconnected {
        reconcile_remote_disconnect(&scene.runtime, host_id, "The SSH host is not connected.");
    }
}

pub(crate) fn refresh_remote(scene: &Arc<Scene>, host_id: &str) {
    if scene.closed.load(Ordering::Acquire) || scene.runtime.remote_kwt_bundles.is_empty() {
        return;
    }
    let (connection, replacement_active) = {
        let entries = scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match entries.get(host_id) {
            Some(entry) => {
                if let Some(context) = current_remote_context(entry) {
                    (
                        Some((
                            context.host.clone(),
                            context.snapshot.clone(),
                            entry.generation,
                        )),
                        false,
                    )
                } else {
                    (None, entry.cancellation.is_some())
                }
            }
            None => (None, false),
        }
    };
    let Some((host, snapshot, generation)) = connection else {
        if !replacement_active {
            reconcile_remote_disconnect(&scene.runtime, host_id, "The SSH host is not connected.");
        }
        return;
    };
    let Some((cancellation, started_epoch)) =
        scene.runtime.saved_tmux_restores.begin_refresh(host_id)
    else {
        return;
    };
    let socket_directory = host.config().socket_directory().map(str::to_owned);
    let weak_scene = Arc::downgrade(scene);
    let weak_runtime = Arc::downgrade(&scene.runtime);
    let restores = Arc::clone(&scene.runtime.saved_tmux_restores);
    let task_host_id = host_id.to_owned();
    let spawn_result = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-remote",
        Box::new(move || {
            // Listing can install the kwt helper first. A host that is
            // removed or reconnects meanwhile cancels it, releasing its lease.
            let result = host.discover_saved_tmux_sessions(&snapshot, &cancellation);
            drop(snapshot);
            let Some(scene) = surviving_scene(&weak_scene, &weak_runtime) else {
                restores.end_refresh_if_current(&task_host_id, started_epoch);
                return;
            };
            finish_remote_saved_listing(
                &scene,
                &task_host_id,
                generation,
                started_epoch,
                socket_directory.as_deref(),
                cancellation.is_cancelled(),
                result,
            );
        }),
    );
    if let Err(error) = spawn_result
        && scene.runtime.saved_tmux_restores.fail_refresh_spawn(
            host_id,
            started_epoch,
            format!("Could not check saved tmux sessions: {error}"),
        )
    {
        reconcile_ended_windows_after_listing(&scene.runtime, host_id);
    }
}

pub(crate) fn spawn_forget_local(
    scene: &Arc<Scene>,
    host_id: String,
    host: RuntimeHost,
    target: &host::LiveSessionTarget,
) {
    let weak_scene = Arc::downgrade(scene);
    let weak_runtime = Arc::downgrade(&scene.runtime);
    let restores = Arc::clone(&scene.runtime.saved_tmux_restores);
    let endpoint = target.endpoint().clone();
    let runtime = target.runtime().clone();
    let session_name = target.name().to_owned();
    let socket_name = target.socket_name().map(str::to_owned);
    let kwt_socket = socket_name.as_deref().unwrap_or("default").to_owned();
    let identity = target.identity().clone();
    let _ = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-forget-local",
        Box::new(move || {
            let result = host.forget_saved_tmux_session(
                &endpoint,
                &runtime,
                &kwt_socket,
                &identity,
                &CancellationToken::new(),
            );
            // Lift the fence only when kwt confirms it forgot the saved copy.
            // The fence is shared by every window, so lift it even when the
            // window that killed the session has closed.
            if result.is_ok() {
                restores.lift_kill_fence(&host_id, &session_name, socket_name.as_deref());
            }
            if let Some(scene) = surviving_scene(&weak_scene, &weak_runtime) {
                refresh_local(&scene);
            }
        }),
    );
}

pub(crate) fn spawn_forget_remote(scene: &Arc<Scene>, request: &RemoteTmuxAttachRequest) {
    let host_id = request.host_id.clone();
    let host: RuntimeRemoteHost = request.host.clone();
    let snapshot = request.snapshot.clone();
    let session_name = request.session.name().to_owned();
    let socket_name = request.selection.tmux_socket_name().map(str::to_owned);
    let kwt_socket = socket_name.as_deref().unwrap_or("default").to_owned();
    let identity = request.session.identity().clone();
    let weak_scene = Arc::downgrade(scene);
    let weak_runtime = Arc::downgrade(&scene.runtime);
    let restores = Arc::clone(&scene.runtime.saved_tmux_restores);
    let _ = scene.runtime.refresh_runtime.spawn(
        "ghosthub-saved-tmux-forget-remote",
        Box::new(move || {
            let result = host.forget_saved_tmux_session(
                &snapshot,
                &kwt_socket,
                &identity,
                &CancellationToken::new(),
            );
            if result.is_ok() {
                restores.lift_kill_fence(&host_id, &session_name, socket_name.as_deref());
            }
            if let Some(scene) = surviving_scene(&weak_scene, &weak_runtime) {
                refresh_remote(&scene, &host_id);
            }
        }),
    );
}

enum SavedTarget {
    Local {
        host: RuntimeHost,
        endpoint: host::LocalEndpoint,
        runtime: host::LinuxRuntimeIdentity,
        endpoint_name: String,
    },
    Remote {
        host: RuntimeRemoteHost,
        snapshot: Box<host::RemoteTmuxSnapshot>,
        connection_generation: u64,
        endpoint_name: String,
    },
}

fn resolve_saved_target(scene: &Scene, host_id: &str) -> Result<SavedTarget, WorkspaceError> {
    if is_local_host_id(host_id) {
        let host_lock = scene
            .runtime
            .host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let context = &host_lock
            .as_ref()
            .ok_or_else(|| WorkspaceError::new("Local host inventory is not ready"))?
            .value;
        return Ok(SavedTarget::Local {
            host: context.host.clone(),
            endpoint: context.snapshot.endpoint().clone(),
            runtime: context.snapshot.runtime().clone(),
            endpoint_name: context.snapshot.endpoint().name().to_owned(),
        });
    }
    let entries = scene
        .runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (context, connection_generation) = entries
        .get(host_id)
        .and_then(|entry| current_remote_context(entry).map(|ctx| (ctx, entry.generation)))
        .ok_or_else(|| WorkspaceError::new("Connect this host before restoring saved sessions"))?;
    Ok(SavedTarget::Remote {
        host: context.host.clone(),
        snapshot: Box::new(context.snapshot.clone()),
        connection_generation,
        endpoint_name: context.snapshot.endpoint().to_owned(),
    })
}

/// How long a restored session may take to show up in the host's inventory
/// before the view stops waiting to open it.
const RESTORED_SESSION_LISTING_BUDGET: Duration = Duration::from_secs(15);

/// Wait for the inventory refresh that follows a restore to list `session`.
/// The view can only open a session the current inventory lists, and the
/// local refresh publishes on another thread.
fn wait_until_listed(scene: &Scene, host_id: &str, session: &str) -> bool {
    let deadline = Instant::now() + RESTORED_SESSION_LISTING_BUDGET;
    loop {
        if scene.closed.load(Ordering::Acquire) {
            return false;
        }
        let listed = scene
            .runtime
            .hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|host| host.id() == host_id)
            .is_some_and(|host| host.sessions().iter().any(|item| item.name() == session));
        if listed {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn finish_restore_report(
    workspace: &Workspace,
    target: &SavedTarget,
    host_id: &str,
    endpoint_name: &str,
    opening: Option<(SavedTmuxSession, crate::SavedRestoreIntent)>,
    report: &TmuxRestoreReport,
) {
    let scene = &workspace.scene;
    let next_discovery_gen = next_discovery_generation(&scene.runtime, host_id);
    for entry in &report.entries {
        if matches!(entry.outcome.as_str(), "restored" | "partially restored")
            && let Some(session) = entry.session.as_deref().filter(|name| !name.is_empty())
        {
            scene
                .runtime
                .saved_tmux_restores
                .record_restored_session_name(host_id, session, next_discovery_gen);
        }
    }
    if is_local_host_id(host_id) {
        let _ = workspace.refresh_reanchored();
        refresh_local(scene);
    } else {
        if let SavedTarget::Remote {
            snapshot,
            connection_generation,
            ..
        } = target
        {
            let _ = refresh_remote_inventory(scene, host_id, *connection_generation, snapshot);
        }
        refresh_remote(scene, host_id);
    }
    if let Some((entry, intent)) = opening
        && report.entries.iter().any(|item| {
            item.id == entry.id
                && matches!(item.outcome.as_str(), "restored" | "partially restored")
        })
    {
        if wait_until_listed(scene, host_id, &entry.session) {
            scene::push_operation_event(
                scene,
                WorkspaceEvent::SavedTmuxSessionRestored {
                    selection: SessionSelection::new(host_id, endpoint_name, &entry.session),
                    intent,
                },
            );
        } else if !scene.closed.load(Ordering::Acquire) {
            scene::push_operation_event(
                scene,
                WorkspaceEvent::Error(format!(
                    "Restored “{}”, but the session list does not show it yet.",
                    entry.session
                )),
            );
        }
    }
    // Reported after the open request: opening a session clears the notice,
    // and what did not come back cleanly must stay visible.
    let problems = report.problems();
    if !problems.is_empty() {
        scene::push_operation_event(scene, WorkspaceEvent::Error(problems.join("\n")));
    }
}

/// Record where the person is as they ask to restore one session.
fn begin_restore_intent(scene: &Scene) -> crate::SavedRestoreIntent {
    crate::SavedRestoreIntent {
        id: scene.saved_restore_intent.fetch_add(1, Ordering::AcqRel) + 1,
        navigation_generation: scene.navigation_generation.load(Ordering::Acquire),
        selected_host: scene
            .selected_host
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
    }
}

/// Publish a fresh session list for the connection the restore ran on.
/// Another restore or a background reconciliation can publish in between,
/// which rejects this read; read again against the list it published.
fn refresh_remote_inventory(
    scene: &Scene,
    host_id: &str,
    connection_generation: u64,
    expected: &host::RemoteTmuxSnapshot,
) -> Result<(), String> {
    let mut last_error = "Could not publish refreshed remote session inventory.".to_owned();
    for _ in 0..3 {
        let (host, snapshot) = crate::runtime::recapture_remote_attachment_context(
            &scene.runtime,
            host_id,
            connection_generation,
            expected,
        )
        .map_err(|error| error.to_string())?;
        let cancellation = CancellationToken::new();
        let discovery_generation = scene.runtime.saved_tmux_restores.begin_remote_discovery();
        let inventory = host
            .refresh(snapshot.lease(), &cancellation)
            .map_err(|error| error.to_string())?;
        match scene::publish_remote_inventory_for_generation(
            scene,
            host_id,
            connection_generation,
            &snapshot,
            &cancellation,
            inventory,
            Some(discovery_generation),
        ) {
            Ok(published) => {
                if let Some(diagnostic) = published.tmux_diagnostic() {
                    return Err(diagnostic.to_string());
                }
                return Ok(());
            }
            Err(error) => last_error = error.to_string(),
        }
    }
    Err(last_error)
}

impl Workspace {
    /// Current saved agent preferences (`[agents]` in `config.toml`).
    #[must_use]
    pub fn configured_agents(&self) -> config::AgentPreferences {
        self.scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or_else(config::AgentPreferences::default, |settings| {
                settings.config.agents()
            })
    }

    /// Persist agent preferences (`[agents]` in `config.toml`) across scenes.
    ///
    /// # Errors
    /// Returns an error if the scene is closed or settings storage is unavailable.
    pub fn update_agents(
        &self,
        update: impl FnOnce(&mut config::AgentPreferences),
    ) -> Result<(), WorkspaceError> {
        let _mutation = self
            .scene
            .runtime
            .settings_mutation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _navigation = lock_live_navigation(&self.scene)?;
        let mut settings = self
            .scene
            .runtime
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let settings = settings
            .as_mut()
            .ok_or_else(|| WorkspaceError::new("Agent settings storage is unavailable"))?;
        let mut preferences = settings.config.agents();
        update(&mut preferences);
        settings
            .config
            .replace_agents(&settings.roots, preferences)
            .map_err(|error| WorkspaceError::new(error.to_string()))?;
        self.scene.runtime.revision.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// Restore one or more saved tmux sessions on `host_id`.
    ///
    /// Overlapping restores of the same entry share one in-flight `kwt session
    /// restore` call. When `continuing` is true or `continue_interrupted_agents`
    /// is enabled in Settings, interrupted coding agents resume with `--continue`.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, the host is disconnected, or
    /// the background task cannot be scheduled.
    pub fn restore_saved_tmux_sessions(
        &self,
        host_id: &str,
        requested_ids: Vec<String>,
        continuing: bool,
    ) -> Result<(), WorkspaceError> {
        let _navigation = lock_live_navigation(&self.scene)?;
        let listed = {
            let hosts = self
                .scene
                .runtime
                .hosts
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            hosts
                .iter()
                .find(|host| host.id() == host_id)
                .map(|host| host.saved_tmux_sessions.clone())
                .unwrap_or_default()
        };
        // An entry kwt already rebuilt is left out: asking again would find
        // its name in use, and would replace the request that opens it.
        let restores = &self.scene.runtime.saved_tmux_restores;
        let mut valid_entries = Vec::new();
        for id in requested_ids {
            if let Some(entry) = listed.iter().find(|item| item.id == id)
                && !restores.was_restored(host_id, &id)
            {
                valid_entries.push(entry.clone());
            }
        }
        if valid_entries.is_empty() {
            return Ok(());
        }
        let target = resolve_saved_target(&self.scene, host_id)?;
        let continuing = continuing || self.configured_agents().continue_interrupted_agents;
        let host_id = host_id.to_owned();
        let entries_with_ts: Vec<RestoreClaimEntry> = valid_entries
            .iter()
            .map(|entry| RestoreClaimEntry {
                entry_id: entry.id.clone(),
                session: entry.session.clone(),
                saved_at: Some(entry.saved_at),
            })
            .collect();
        // Asking for one session supersedes an earlier request still
        // running, so only the latest one opens.
        let opening = (valid_entries.len() == 1)
            .then(|| (valid_entries[0].clone(), begin_restore_intent(&self.scene)));
        let workspace = self.clone();

        self.scene
            .runtime
            .refresh_runtime
            .spawn(
                "ghosthub-saved-tmux-restore",
                Box::new(move || {
                    let scene = Arc::clone(&workspace.scene);
                    let coordinator = &scene.runtime.saved_tmux_restores;
                    let endpoint_name = match &target {
                        SavedTarget::Local { endpoint_name, .. }
                        | SavedTarget::Remote { endpoint_name, .. } => endpoint_name.clone(),
                    };
                    let report = coordinator.restore_with_timestamps(
                        &host_id,
                        &entries_with_ts,
                        continuing,
                        || sync_restoring_flags(&scene, &host_id),
                        |claimed| {
                            run_window_saved_restore_target(
                                coordinator,
                                &host_id,
                                &target,
                                claimed,
                                continuing,
                            )
                        },
                    );
                    sync_restoring_flags(&scene, &host_id);

                    match report {
                        Ok(report) => finish_restore_report(
                            &workspace,
                            &target,
                            &host_id,
                            &endpoint_name,
                            opening,
                            &report,
                        ),
                        Err(message) => {
                            scene::push_operation_event(&scene, WorkspaceEvent::Error(message));
                            if is_local_host_id(&host_id) {
                                refresh_local(&scene);
                            } else {
                                refresh_remote(&scene, &host_id);
                            }
                        }
                    }
                }),
            )
            .map_err(|error| {
                WorkspaceError::new(format!("Could not start saved tmux restore: {error}"))
            })
    }

    /// Delete one saved tmux session entry without restoring it.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, the host is disconnected, or
    /// the background task cannot be scheduled.
    pub fn dismiss_saved_tmux_session(
        &self,
        host_id: &str,
        entry_id: &str,
    ) -> Result<(), WorkspaceError> {
        let _navigation = lock_live_navigation(&self.scene)?;
        if self
            .scene
            .runtime
            .saved_tmux_restores
            .is_restoring(host_id, entry_id)
        {
            return Ok(());
        }
        let target = resolve_saved_target(&self.scene, host_id)?;
        let host_id = host_id.to_owned();
        let entry_id = entry_id.to_owned();
        let scene = Arc::clone(&self.scene);
        self.scene
            .runtime
            .refresh_runtime
            .spawn(
                "ghosthub-saved-tmux-dismiss",
                Box::new(move || {
                    // Reserved under the lock a restore claims with, so a
                    // restore that started first keeps its launch records.
                    let restores = &scene.runtime.saved_tmux_restores;
                    if !restores.begin_dismiss(&host_id, &entry_id) {
                        return;
                    }
                    let result = match &target {
                        SavedTarget::Local {
                            host,
                            endpoint,
                            runtime,
                            ..
                        } => host
                            .dismiss_saved_tmux_sessions(
                                endpoint,
                                runtime,
                                std::slice::from_ref(&entry_id),
                                &CancellationToken::new(),
                            )
                            .map_err(|error| error.to_string()),
                        SavedTarget::Remote { host, snapshot, .. } => host
                            .dismiss_saved_tmux_sessions(
                                snapshot,
                                std::slice::from_ref(&entry_id),
                                &CancellationToken::new(),
                            )
                            .map_err(|error| error.to_string()),
                    };
                    restores.end_dismiss(&host_id, &entry_id);
                    if let Err(message) = result {
                        scene::push_operation_event(&scene, WorkspaceEvent::Error(message));
                    }
                    if is_local_host_id(&host_id) {
                        refresh_local(&scene);
                    } else {
                        refresh_remote(&scene, &host_id);
                    }
                }),
            )
            .map_err(|error| {
                WorkspaceError::new(format!("Could not dismiss saved tmux session: {error}"))
            })
    }
    /// Retry a failed saved-copy restore for the window's ended tmux session.
    ///
    /// Clears the failed state and host listing error, transitions back to
    /// `Checking`, and starts a fresh `kwt session snapshot --json` listing.
    ///
    /// # Errors
    /// Returns an error if the scene is closed or has no failed ended-session
    /// restore to retry.
    pub fn retry_ended_tmux_saved_restore(&self) -> Result<(), WorkspaceError> {
        let _navigation = lock_live_navigation(&self.scene)?;
        let nav_gen = self.scene.navigation_generation.load(Ordering::Acquire);
        let host_id = {
            let mut ended_guard = self
                .scene
                .ended_tmux
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let ended = ended_guard
                .as_mut()
                .filter(|ended| ended.navigation_generation == nav_gen)
                .ok_or_else(|| WorkspaceError::new("No ended tmux session is waiting to retry."))?;
            if !matches!(ended.state, Some(SavedTmuxWindowRestore::Failed(_))) {
                return Err(WorkspaceError::new(
                    "The ended tmux session does not have a failed restore to retry.",
                ));
            }
            let host_id = ended.host_id.clone();
            let is_local = is_local_host_id(&host_id);
            if !is_local
                && let Some((endpoint, route_identity)) =
                    current_remote_destination(&self.scene.runtime, &host_id)
                && ended_window_route_mismatch(ended, &endpoint, &route_identity)
            {
                ended_guard.take();
                drop(ended_guard);
                crate::restore_scene_inventory_state(&self.scene);
                return Err(WorkspaceError::new(SSH_ROUTE_CHANGED_MESSAGE));
            }
            let supports_saved = host_supports_saved_sessions(&self.scene.runtime, &host_id);
            let restores = &self.scene.runtime.saved_tmux_restores;
            restores.clear_listing_error(&host_id);
            restores.clear_failed_window_restores_for_session(&host_id, &ended.session);
            ended.phase = EndedTmuxPhase::Idle;
            // Always refresh running sessions first before attaching,
            // restoring, or offering Reopen so stale membership or an
            // unavailable host cannot stall or target a dead session.
            ended.min_discovery_generation = if is_local {
                self.scene
                    .runtime
                    .refresh_generation
                    .load(Ordering::Acquire)
                    + 1
            } else {
                restores.next_remote_discovery_generation()
            };
            if ended.confirmed_ended && supports_saved {
                ended.required_listing_epoch = restores.request_fresh_listing_epoch(&host_id);
            }
            ended.state = Some(SavedTmuxWindowRestore::Checking);
            publish_ended_window_state(&self.scene, ended);
            host_id
        };
        if is_local_host_id(&host_id) {
            if let Err(error) = self.refresh_locked() {
                mark_ended_window_failed(&self.scene, nav_gen, error.to_string());
            }
        } else {
            spawn_remote_inventory_check(&self.scene, &host_id, nav_gen);
        }
        Ok(())
    }

    /// Create a new empty tmux session with the ended window's name after a
    /// fresh listing confirmed no saved copy is available.
    ///
    /// # Errors
    /// Returns an error if the scene is closed, a saved-copy check or restore
    /// is still pending or failed, or session creation fails.
    pub fn reopen_ended_tmux_session(&self) -> Result<(), WorkspaceError> {
        let _publication = self
            .scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _snapshot_write = crate::begin_snapshot_write(&self.scene.runtime);
        let navigation = lock_live_navigation(&self.scene)?;
        let nav_gen = self.scene.navigation_generation.load(Ordering::Acquire);
        let (host_id, endpoint, route_identity, session) = {
            let ended_guard = self
                .scene
                .ended_tmux
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let ended = ended_guard
                .as_ref()
                .filter(|ended| ended.navigation_generation == nav_gen && ended.confirmed_ended)
                .ok_or_else(|| {
                    WorkspaceError::new("No ended tmux session is open in this window.")
                })?;
            if ended.state.is_some() {
                return Err(WorkspaceError::new(
                    "Wait for the saved-session check to finish before reopening.",
                ));
            }
            (
                ended.host_id.clone(),
                ended.endpoint.clone(),
                ended.route_identity.clone(),
                ended.session.clone(),
            )
        };
        let name = session::SessionName::parse(&session)
            .map_err(|error| WorkspaceError::new(error.to_string()))?;
        if self.is_remote_host(&host_id) {
            let Some((current_endpoint, current_route)) =
                current_remote_destination(&self.scene.runtime, &host_id)
            else {
                return Err(WorkspaceError::new(
                    "Connect this SSH host before creating a session",
                ));
            };
            if route_identity
                .as_deref()
                .is_some_and(|expected| expected != current_route || endpoint != current_endpoint)
            {
                let mut ended_guard = self
                    .scene
                    .ended_tmux
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if ended_guard
                    .as_ref()
                    .is_some_and(|ended| ended.navigation_generation == nav_gen)
                {
                    ended_guard.take();
                    drop(ended_guard);
                    crate::restore_scene_inventory_state(&self.scene);
                }
                return Err(WorkspaceError::new(SSH_ROUTE_CHANGED_MESSAGE));
            }
            let request = crate::runtime::capture_remote_tmux_create_request(
                &self.scene.runtime,
                &host_id,
                &endpoint,
                name,
            )?;
            return self.start_remote_tmux_launch(request, navigation);
        }
        self.create_local_session_locked(&host_id, &endpoint, name, false, navigation)
    }
}

const SSH_ROUTE_CHANGED_MESSAGE: &str = "The SSH route changed. Select a session to open it.";

fn next_discovery_generation(runtime: &crate::runtime::Runtime, host_id: &str) -> u64 {
    if is_local_host_id(host_id) {
        runtime.refresh_generation.load(Ordering::Acquire) + 1
    } else {
        runtime
            .saved_tmux_restores
            .next_remote_discovery_generation()
    }
}

fn current_remote_destination(
    runtime: &crate::runtime::Runtime,
    host_id: &str,
) -> Option<(String, String)> {
    let entries = runtime
        .remote_hosts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    entries.get(host_id).and_then(|entry| {
        current_remote_context(entry).map(|ctx| {
            (
                ctx.snapshot.endpoint().to_owned(),
                ctx.snapshot.route_identity().to_owned(),
            )
        })
    })
}

fn ended_window_route_mismatch(
    ended: &EndedTmuxWindow,
    endpoint: &str,
    route_identity: &str,
) -> bool {
    ended
        .route_identity
        .as_deref()
        .is_some_and(|expected| expected != route_identity || ended.endpoint != endpoint)
}

fn abort_ended_window_for_route_change(
    scene: &Scene,
    mut ended_guard: std::sync::MutexGuard<'_, Option<EndedTmuxWindow>>,
) {
    ended_guard.take();
    drop(ended_guard);
    crate::restore_scene_inventory_state(scene);
    scene::push_operation_event(
        scene,
        WorkspaceEvent::Error(SSH_ROUTE_CHANGED_MESSAGE.to_owned()),
    );
}

/// Per-scene tracking for a plain default-socket tmux session whose attached
/// client exited without user-initiated Ghosthub navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndedTmuxPhase {
    Idle,
    RestoreInFlight,
    AwaitingRestoredDiscovery,
    Attaching,
}

#[derive(Clone, Debug)]
pub(crate) struct EndedTmuxWindow {
    pub(crate) host_id: String,
    pub(crate) endpoint: String,
    pub(crate) route_identity: Option<String>,
    pub(crate) session: String,
    pub(crate) original_identity: session::SessionIdentity,
    pub(crate) navigation_generation: u64,
    pub(crate) confirmed_ended: bool,
    pub(crate) state: Option<SavedTmuxWindowRestore>,
    pub(crate) phase: EndedTmuxPhase,
    pub(crate) min_discovery_generation: u64,
    pub(crate) required_listing_epoch: u64,
}

fn utf8_lead_byte_len(byte: u8) -> usize {
    match byte {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    }
}

fn csi_breaks_line(params: &[u8], final_byte: u8) -> bool {
    matches!(final_byte, b'H' | b'f' | b'J')
        || (final_byte == b'l' && matches!(params, b"?1049" | b"?1047" | b"?47"))
}

fn strip_terminal_escapes_bytes(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == 0x1b {
            idx += 1;
            if idx >= bytes.len() {
                break;
            }
            match bytes[idx] {
                b'[' => {
                    // CSI: ESC [ params intermediates final (0x40..=0x7E)
                    idx += 1;
                    let params_start = idx;
                    while idx < bytes.len() && !(0x40..=0x7e).contains(&bytes[idx]) {
                        idx += 1;
                    }
                    if idx < bytes.len() {
                        let final_byte = bytes[idx];
                        if csi_breaks_line(&bytes[params_start..idx], final_byte) {
                            out.push(b'\n');
                        }
                        idx += 1;
                    }
                }
                b']' => {
                    // OSC: terminated by BEL (0x07) or ST (ESC \)
                    idx += 1;
                    while idx < bytes.len() {
                        if bytes[idx] == 0x07 {
                            idx += 1;
                            break;
                        }
                        if bytes[idx] == 0x1b && idx + 1 < bytes.len() && bytes[idx + 1] == b'\\' {
                            idx += 2;
                            break;
                        }
                        idx += 1;
                    }
                }
                b'P' | b'X' | b'^' | b'_' => {
                    // DCS / SOS / PM / APC: terminated by ST (ESC \)
                    idx += 1;
                    while idx < bytes.len() {
                        if bytes[idx] == 0x1b && idx + 1 < bytes.len() && bytes[idx + 1] == b'\\' {
                            idx += 2;
                            break;
                        }
                        idx += 1;
                    }
                }
                0x20..=0x2f => {
                    // ECMA-48 nF escape sequence (e.g. ESC ( B, ESC # 8):
                    // one or more intermediate bytes 0x20..=0x2F plus final 0x30..=0x7E.
                    while idx < bytes.len() && (0x20..=0x2f).contains(&bytes[idx]) {
                        idx += 1;
                    }
                    if idx < bytes.len() && (0x30..=0x7e).contains(&bytes[idx]) {
                        idx += 1;
                    }
                }
                lead => {
                    // Two-byte escape sequence (e.g. ESC >, ESC =). Skip full
                    // UTF-8 width if non-ASCII follows ESC so we never split a
                    // multibyte sequence.
                    idx = (idx + utf8_lead_byte_len(lead)).min(bytes.len());
                }
            }
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn strip_terminal_escapes(text: &str) -> String {
    strip_terminal_escapes_bytes(text.as_bytes())
}

fn is_ssh_closed_banner(line: &str) -> bool {
    (line.starts_with("Connection to ") || line.starts_with("Shared connection to "))
        && line.ends_with(" closed.")
}

/// Whether tmux's final client exit status line shows a deliberate detach
/// (`Ctrl-b d` or `tmux detach-client`) rather than the session or server
/// ending. Earlier terminal output containing `[detached` followed by an exit
/// status does not qualify.
pub(crate) fn output_indicates_tmux_detach(output_tail: &str) -> bool {
    let cleaned = strip_terminal_escapes(output_tail);
    let mut lines: Vec<&str> = cleaned
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    while lines.last().is_some_and(|line| is_ssh_closed_banner(line)) {
        lines.pop();
    }
    lines.last().is_some_and(|line| {
        *line == "[detached]" || (line.starts_with("[detached (") && line.ends_with(']'))
    })
}

fn host_supports_saved_sessions(runtime: &crate::runtime::Runtime, host_id: &str) -> bool {
    if is_local_host_id(host_id) {
        runtime
            .local_config
            .as_ref()
            .is_some_and(|config| config.kwt_bundle().is_some())
    } else {
        !runtime.remote_kwt_bundles.is_empty()
    }
}

/// Pick the newest restorable saved copy for a window's plain default-socket
/// tmux session. Omits worktree/directory entries, already-taken names, and
/// kill-fenced sessions.
pub(crate) fn saved_copy_for_window(
    host_id: &str,
    session_name: &str,
    raw: &[SavedTmuxSession],
    coordinator: &SavedTmuxRestoreCoordinator,
) -> Option<SavedTmuxSession> {
    if coordinator.is_kill_fenced(host_id, session_name, None) {
        return None;
    }
    let mut newest: Option<&SavedTmuxSession> = None;
    for entry in raw {
        if !entry.is_on_default_server()
            || entry.worktree
            || entry.name_taken
            || entry.session != session_name
        {
            continue;
        }
        match newest {
            Some(existing) if existing.saved_at >= entry.saved_at => {}
            _ => newest = Some(entry),
        }
    }
    newest.cloned()
}

fn publish_ended_window_state(scene: &Scene, ended: &EndedTmuxWindow) {
    scene::set_scene_state(
        scene,
        WorkspaceContent::SessionEnded {
            host_id: ended.host_id.clone(),
            endpoint: ended.endpoint.clone(),
            session: ended.session.clone(),
            saved_restore: ended.state.clone(),
        },
    );
}

pub(crate) fn forget_ended_host(scene: &Scene, host_id: &str) {
    let cleared = {
        let mut ended = scene
            .ended_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ended
            .as_ref()
            .is_some_and(|window| window.host_id == host_id)
        {
            ended.take().is_some()
        } else {
            false
        }
    };
    if cleared {
        let is_showing_ended = matches!(
            &*scene
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            WorkspaceContent::SessionEnded { host_id: active, .. } if active == host_id
        );
        if is_showing_ended {
            crate::restore_scene_inventory_state(scene);
        }
    }
}

/// Record a non-detach local plain tmux client exit under the scene's held
/// navigation lock so concurrent detach or explicit navigation cannot race
/// with registration. Call [`refresh_local_after_tmux_client_exit`] once the
/// navigation lock is released.
pub(crate) fn register_local_tmux_client_exited(
    scene: &Arc<Scene>,
    request: &AttachRequest,
    navigation_generation: u64,
) -> bool {
    let AttachTarget::Tmux(identity) = &request.target else {
        return false;
    };
    if scene.closed.load(Ordering::Acquire)
        || scene.runtime.local_config.is_none()
        || scene.navigation_generation.load(Ordering::Acquire) != navigation_generation
    {
        return false;
    }
    let min_discovery_generation = scene.runtime.refresh_generation.load(Ordering::Acquire) + 1;
    *scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(EndedTmuxWindow {
        host_id: request.host_id.clone(),
        endpoint: request.endpoint.name().to_owned(),
        route_identity: None,
        session: request.name.clone(),
        original_identity: identity.clone(),
        navigation_generation,
        confirmed_ended: false,
        state: None,
        phase: EndedTmuxPhase::Idle,
        min_discovery_generation,
        required_listing_epoch: 0,
    });
    true
}

/// Start the local discovery refresh for a local tmux exit registered by
/// [`register_local_tmux_client_exited`], after the navigation lock has been
/// released.
pub(crate) fn refresh_local_after_tmux_client_exit(scene: &Arc<Scene>, navigation_generation: u64) {
    if scene.closed.load(Ordering::Acquire)
        || scene.navigation_generation.load(Ordering::Acquire) != navigation_generation
    {
        return;
    }
    let still_waiting = scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|ended| ended.navigation_generation == navigation_generation);
    if !still_waiting {
        return;
    }
    let workspace = Workspace {
        scene: Arc::clone(scene),
    };
    if let Err(error) = workspace.refresh_reanchored() {
        mark_ended_window_failed(scene, navigation_generation, error.to_string());
    }
}

/// Record a non-255, non-detach remote plain tmux client exit and kick off a
/// remote inventory refresh to confirm whether the session ended.
pub(crate) fn note_remote_tmux_client_exited(
    scene: &Arc<Scene>,
    active: &crate::RemoteActive,
) -> bool {
    let crate::RemoteSessionIdentity::Tmux(identity) = &active.key.session_identity else {
        return false;
    };
    if scene.closed.load(Ordering::Acquire)
        || scene.navigation_generation.load(Ordering::Acquire) != active.navigation_generation
    {
        return false;
    }
    let host_id = active.key.host_id.clone();
    let min_discovery_generation = scene
        .runtime
        .saved_tmux_restores
        .next_remote_discovery_generation();
    *scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(EndedTmuxWindow {
        host_id: host_id.clone(),
        endpoint: active.key.endpoint.clone(),
        route_identity: Some(active.key.route_identity.clone()),
        session: active.selection.session().to_owned(),
        original_identity: identity.clone(),
        navigation_generation: active.navigation_generation,
        confirmed_ended: false,
        state: None,
        phase: EndedTmuxPhase::Idle,
        min_discovery_generation,
        required_listing_epoch: 0,
    });
    spawn_remote_inventory_check(scene, &host_id, active.navigation_generation);
    true
}

/// Transition a window whose interrupted remote plain tmux session was found
/// gone on reconnect directly into the confirmed-ended saved-restore flow.
pub(crate) fn note_interrupted_remote_tmux_ended(
    scene: &Arc<Scene>,
    host_id: &str,
    endpoint: &str,
    route_identity: &str,
    session_name: &str,
    original_identity: session::SessionIdentity,
    navigation_generation: u64,
) {
    if scene.closed.load(Ordering::Acquire)
        || scene.navigation_generation.load(Ordering::Acquire) != navigation_generation
    {
        return;
    }
    let supports_saved = host_supports_saved_sessions(&scene.runtime, host_id);
    let required_listing_epoch = if supports_saved {
        scene
            .runtime
            .saved_tmux_restores
            .request_fresh_listing_epoch(host_id)
    } else {
        0
    };
    let ended = EndedTmuxWindow {
        host_id: host_id.to_owned(),
        endpoint: endpoint.to_owned(),
        route_identity: Some(route_identity.to_owned()),
        session: session_name.to_owned(),
        original_identity,
        navigation_generation,
        confirmed_ended: true,
        state: supports_saved.then_some(SavedTmuxWindowRestore::Checking),
        phase: EndedTmuxPhase::Idle,
        min_discovery_generation: 0,
        required_listing_epoch,
    };
    publish_ended_window_state(scene, &ended);
    *scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ended);
    if supports_saved {
        refresh_remote(scene, host_id);
    }
}

fn spawn_remote_inventory_check(scene: &Arc<Scene>, host_id: &str, expected_nav_gen: u64) {
    let Some((connection_generation, snapshot)) = ({
        let entries = scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.get(host_id).and_then(|entry| {
            current_remote_context(entry).map(|ctx| (entry.generation, ctx.snapshot.clone()))
        })
    }) else {
        mark_ended_window_failed(
            scene,
            expected_nav_gen,
            "The SSH host is not connected.".to_owned(),
        );
        return;
    };
    let weak_scene = Arc::downgrade(scene);
    let weak_runtime = Arc::downgrade(&scene.runtime);
    let host_id = host_id.to_owned();
    if let Err(error) = scene.runtime.refresh_runtime.spawn(
        "ghosthub-ended-tmux-remote-check",
        Box::new(move || {
            let Some(refresh_scene) = surviving_scene(&weak_scene, &weak_runtime) else {
                return;
            };
            if let Err(message) =
                refresh_remote_inventory(&refresh_scene, &host_id, connection_generation, &snapshot)
                && let Some(origin) = weak_scene.upgrade()
            {
                mark_ended_window_failed(&origin, expected_nav_gen, message);
            }
        }),
    ) {
        mark_ended_window_failed(
            scene,
            expected_nav_gen,
            format!("Could not check remote session status: {error}"),
        );
    }
}

/// Propagate a current-generation local discovery failure, scheduling failure,
/// or timeout to waiting ended-tmux windows (both post-restore and unconfirmed
/// exit checks), ignoring superseded generations.
pub(crate) fn reconcile_local_discovery_failure(
    scene: &Scene,
    discovery_generation: u64,
    message: &str,
) {
    if scene.runtime.refresh_generation.load(Ordering::Acquire) > discovery_generation {
        return;
    }
    let superseded = scene
        .runtime
        .host
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|published| published.generation > discovery_generation);
    if superseded {
        return;
    }
    for live_scene in crate::runtime::live_scenes(&scene.runtime) {
        let current_nav = live_scene.navigation_generation.load(Ordering::Acquire);
        let mut ended_guard = live_scene
            .ended_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(ended) = ended_guard.as_mut() else {
            continue;
        };
        if !is_local_host_id(&ended.host_id)
            || ended.navigation_generation != current_nav
            || discovery_generation < ended.min_discovery_generation
        {
            continue;
        }
        let awaiting_restore_discovery = ended.state == Some(SavedTmuxWindowRestore::Restoring)
            && ended.phase == EndedTmuxPhase::AwaitingRestoredDiscovery;
        let awaiting_exit_check = !ended.confirmed_ended && ended.phase == EndedTmuxPhase::Idle;
        let awaiting_checking = ended.state == Some(SavedTmuxWindowRestore::Checking)
            && ended.phase == EndedTmuxPhase::Idle;
        if awaiting_restore_discovery || awaiting_exit_check || awaiting_checking {
            ended.phase = EndedTmuxPhase::Idle;
            ended.state = Some(SavedTmuxWindowRestore::Failed(message.to_owned()));
            publish_ended_window_state(&live_scene, ended);
        }
    }
}

pub(crate) fn reconcile_local_discovery(
    scene: &Arc<Scene>,
    discovery_generation: u64,
    snapshot: &host::HostSnapshot,
) {
    let superseded = scene
        .runtime
        .host
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|published| published.generation > discovery_generation);
    if superseded {
        return;
    }
    let Some(host_id) = scene
        .runtime
        .hosts
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|host| is_local_host_id(host.id()))
        .map(|host| host.id().to_owned())
    else {
        return;
    };
    let live_sessions: Vec<(&str, &session::SessionIdentity)> = snapshot
        .sessions()
        .iter()
        .map(|item| (item.name(), item.identity()))
        .collect();
    reconcile_ended_windows_after_discovery(
        &scene.runtime,
        &host_id,
        Some(discovery_generation),
        None,
        &live_sessions,
    );
}

pub(crate) fn reconcile_remote_discovery(
    scene: &Scene,
    host_id: &str,
    discovery_generation: Option<u64>,
    snapshot: &host::RemoteTmuxSnapshot,
) {
    if snapshot.tmux_diagnostic().is_some() {
        return;
    }
    if let Some(generation) = discovery_generation
        && scene
            .runtime
            .saved_tmux_restores
            .is_remote_discovery_superseded(host_id, generation)
    {
        return;
    }
    let live_sessions: Vec<(&str, &session::SessionIdentity)> = snapshot
        .sessions_on(host::RemoteTmuxServer::Default)
        .iter()
        .map(|item| (item.name(), item.identity()))
        .collect();
    reconcile_ended_windows_after_discovery(
        &scene.runtime,
        host_id,
        discovery_generation,
        Some((snapshot.endpoint(), snapshot.route_identity())),
        &live_sessions,
    );
}

enum DiscoveryAction {
    Attach {
        scene: Arc<Scene>,
        nav_gen: u64,
        host_id: String,
        endpoint: String,
        session: String,
    },
    RefreshSaved {
        scene: Arc<Scene>,
        host_id: String,
    },
}

fn refresh_saved_for_host(scene: &Arc<Scene>, host_id: &str) {
    if is_local_host_id(host_id) {
        refresh_local(scene);
    } else {
        refresh_remote(scene, host_id);
    }
}

fn clear_unconfirmed_ended(
    scene: &Scene,
    mut ended_guard: std::sync::MutexGuard<'_, Option<EndedTmuxWindow>>,
) {
    let restore_view = ended_guard
        .take()
        .is_some_and(|ended| ended.state.is_some());
    drop(ended_guard);
    if restore_view {
        crate::restore_scene_inventory_state(scene);
    }
}

fn reconcile_scene_after_discovery(
    scene: &Arc<Scene>,
    host_id: &str,
    discovery_generation: Option<u64>,
    remote_destination: Option<(&str, &str)>,
    live_sessions: &[(&str, &session::SessionIdentity)],
) -> Option<DiscoveryAction> {
    // Hold navigation across generation check, recovery cleanup, and state
    // publication so user navigation cannot race with restoring Shell.
    let Ok(_navigation) = lock_live_navigation(scene) else {
        return None;
    };
    let current_nav = scene.navigation_generation.load(Ordering::Acquire);
    let mut ended_guard = scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let ended = ended_guard.as_mut()?;
    if ended.host_id != host_id {
        return None;
    }
    if ended.navigation_generation != current_nav {
        ended_guard.take();
        return None;
    }
    if let Some((endpoint, route_identity)) = remote_destination
        && ended_window_route_mismatch(ended, endpoint, route_identity)
    {
        abort_ended_window_for_route_change(scene, ended_guard);
        return None;
    }
    if ended.phase == EndedTmuxPhase::Attaching
        || matches!(ended.state, Some(SavedTmuxWindowRestore::Failed(_)))
        || (ended.min_discovery_generation > 0
            && discovery_generation
                .is_none_or(|generation| generation < ended.min_discovery_generation))
    {
        return None;
    }
    ended.min_discovery_generation = 0;
    let original_still_live = live_sessions
        .iter()
        .any(|(_, identity)| **identity == ended.original_identity);
    let returned_by_name = live_sessions
        .iter()
        .find(|(name, _)| *name == ended.session);

    if original_still_live {
        if !ended.confirmed_ended {
            // Clean detach or rename while still running — never ended.
            clear_unconfirmed_ended(scene, ended_guard);
            return None;
        }
        return returned_by_name.map(|(name, _)| DiscoveryAction::Attach {
            scene: Arc::clone(scene),
            nav_gen: current_nav,
            host_id: ended.host_id.clone(),
            endpoint: ended.endpoint.clone(),
            session: (*name).to_owned(),
        });
    }

    if let Some((name, identity)) = returned_by_name {
        let attach_allowed = ended.confirmed_ended
            || scene
                .runtime
                .saved_tmux_restores
                .was_session_restored(host_id, name, identity);
        if attach_allowed {
            return Some(DiscoveryAction::Attach {
                scene: Arc::clone(scene),
                nav_gen: current_nav,
                host_id: ended.host_id.clone(),
                endpoint: ended.endpoint.clone(),
                session: (*name).to_owned(),
            });
        }
        clear_unconfirmed_ended(scene, ended_guard);
        return None;
    }

    reconcile_absent_ended_session(scene, host_id, ended)
}

fn reconcile_absent_ended_session(
    scene: &Arc<Scene>,
    host_id: &str,
    ended: &mut EndedTmuxWindow,
) -> Option<DiscoveryAction> {
    if !ended.confirmed_ended {
        ended.confirmed_ended = true;
        if host_supports_saved_sessions(&scene.runtime, host_id) {
            ended.required_listing_epoch = scene
                .runtime
                .saved_tmux_restores
                .request_fresh_listing_epoch(host_id);
            ended.state = Some(SavedTmuxWindowRestore::Checking);
            publish_ended_window_state(scene, ended);
            return Some(DiscoveryAction::RefreshSaved {
                scene: Arc::clone(scene),
                host_id: host_id.to_owned(),
            });
        }
        ended.state = None;
        publish_ended_window_state(scene, ended);
    } else if ended.state == Some(SavedTmuxWindowRestore::Restoring)
        && ended.phase == EndedTmuxPhase::AwaitingRestoredDiscovery
    {
        ended.phase = EndedTmuxPhase::Idle;
        ended.state = Some(SavedTmuxWindowRestore::Failed(
            "The restored session ended before Ghosthub could attach.".to_owned(),
        ));
        publish_ended_window_state(scene, ended);
    } else if ended.state == Some(SavedTmuxWindowRestore::Checking)
        && ended.phase == EndedTmuxPhase::Idle
    {
        if host_supports_saved_sessions(&scene.runtime, host_id) {
            return Some(DiscoveryAction::RefreshSaved {
                scene: Arc::clone(scene),
                host_id: host_id.to_owned(),
            });
        }
        ended.state = None;
        publish_ended_window_state(scene, ended);
    }
    None
}

fn reconcile_ended_windows_after_discovery(
    runtime: &Arc<crate::runtime::Runtime>,
    host_id: &str,
    discovery_generation: Option<u64>,
    remote_destination: Option<(&str, &str)>,
    live_sessions: &[(&str, &session::SessionIdentity)],
) {
    runtime
        .saved_tmux_restores
        .observe_live_sessions(host_id, discovery_generation, live_sessions);
    let actions: Vec<DiscoveryAction> = crate::runtime::live_scenes(runtime)
        .iter()
        .filter_map(|scene| {
            reconcile_scene_after_discovery(
                scene,
                host_id,
                discovery_generation,
                remote_destination,
                live_sessions,
            )
        })
        .collect();
    for action in actions {
        match action {
            DiscoveryAction::Attach {
                scene,
                nav_gen,
                host_id,
                endpoint,
                session,
            } => attach_returned_ended_tmux(&scene, nav_gen, &host_id, &endpoint, &session),
            DiscoveryAction::RefreshSaved { scene, host_id } => {
                refresh_saved_for_host(&scene, &host_id);
            }
        }
    }
}

enum ListingAction {
    Attach {
        scene: Arc<Scene>,
        nav_gen: u64,
        host_id: String,
        endpoint: String,
        session: String,
    },
    Restore {
        scene: Arc<Scene>,
        nav_gen: u64,
        entry: SavedTmuxSession,
    },
    RefreshSaved {
        scene: Arc<Scene>,
        host_id: String,
    },
    AbortRouteChanged {
        scene: Arc<Scene>,
        nav_gen: u64,
    },
}

fn reconcile_scene_after_listing(
    scene: &Arc<Scene>,
    host_id: &str,
    completed_epoch: u64,
    last_error: Option<&ListingError>,
    remote_destination: Option<(&str, &str)>,
    saved: &[SavedTmuxSession],
    live_names: &HashSet<String>,
) -> Option<ListingAction> {
    let current_nav = scene.navigation_generation.load(Ordering::Acquire);
    let mut ended_guard = scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let ended = ended_guard.as_mut()?;
    if ended.host_id != host_id {
        return None;
    }
    if ended.navigation_generation != current_nav {
        ended_guard.take();
        return None;
    }
    if let Some((endpoint, route_identity)) = remote_destination
        && ended_window_route_mismatch(ended, endpoint, route_identity)
    {
        return Some(ListingAction::AbortRouteChanged {
            scene: Arc::clone(scene),
            nav_gen: current_nav,
        });
    }
    if !ended.confirmed_ended
        || ended.min_discovery_generation != 0
        || ended.phase != EndedTmuxPhase::Idle
        || matches!(
            ended.state,
            Some(SavedTmuxWindowRestore::Restoring | SavedTmuxWindowRestore::Failed(_))
        )
    {
        return None;
    }
    if let Some(error) = last_error
        && error.epoch >= ended.required_listing_epoch
        && (completed_epoch < ended.required_listing_epoch
            || ended.state == Some(SavedTmuxWindowRestore::Checking))
    {
        ended.state = Some(SavedTmuxWindowRestore::Failed(error.message.clone()));
        publish_ended_window_state(scene, ended);
        return None;
    }
    if completed_epoch < ended.required_listing_epoch {
        if ended.state != Some(SavedTmuxWindowRestore::Checking) {
            ended.state = Some(SavedTmuxWindowRestore::Checking);
            publish_ended_window_state(scene, ended);
        }
        return Some(ListingAction::RefreshSaved {
            scene: Arc::clone(scene),
            host_id: host_id.to_owned(),
        });
    }
    if live_names.contains(&ended.session) {
        return Some(ListingAction::Attach {
            scene: Arc::clone(scene),
            nav_gen: current_nav,
            host_id: ended.host_id.clone(),
            endpoint: ended.endpoint.clone(),
            session: ended.session.clone(),
        });
    }
    let coordinator = &scene.runtime.saved_tmux_restores;
    if let Some(copy) = saved_copy_for_window(host_id, &ended.session, saved, coordinator) {
        if let Some(message) = coordinator.failed_window_restore(host_id, &copy.id, copy.saved_at) {
            ended.state = Some(SavedTmuxWindowRestore::Failed(message));
            publish_ended_window_state(scene, ended);
            return None;
        }
        ended.state = Some(SavedTmuxWindowRestore::Restoring);
        ended.phase = EndedTmuxPhase::RestoreInFlight;
        publish_ended_window_state(scene, ended);
        return Some(ListingAction::Restore {
            scene: Arc::clone(scene),
            nav_gen: current_nav,
            entry: copy,
        });
    }
    if ended.state.is_some() {
        ended.state = None;
        publish_ended_window_state(scene, ended);
    }
    None
}

type RestoreGroup = (SavedTmuxSession, Vec<(Arc<Scene>, u64)>);

pub(crate) fn reconcile_ended_windows_after_listing(
    runtime: &Arc<crate::runtime::Runtime>,
    host_id: &str,
) {
    let coordinator = &runtime.saved_tmux_restores;
    let (completed_epoch, in_flight, last_error) = coordinator.listing_status(host_id);
    if in_flight {
        return;
    }
    let (saved, live_names): (Vec<SavedTmuxSession>, HashSet<String>) = {
        let hosts = runtime
            .hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        hosts
            .iter()
            .find(|host| host.id() == host_id)
            .map(|host| {
                (
                    host.saved_tmux_sessions.clone(),
                    host.sessions()
                        .iter()
                        .map(|session| session.name().to_owned())
                        .collect(),
                )
            })
            .unwrap_or_default()
    };

    let remote_destination = if is_local_host_id(host_id) {
        None
    } else {
        current_remote_destination(runtime, host_id)
    };
    let remote_destination_ref = remote_destination
        .as_ref()
        .map(|(endpoint, route)| (endpoint.as_str(), route.as_str()));

    let actions: Vec<ListingAction> = crate::runtime::live_scenes(runtime)
        .iter()
        .filter_map(|scene| {
            reconcile_scene_after_listing(
                scene,
                host_id,
                completed_epoch,
                last_error.as_ref(),
                remote_destination_ref,
                &saved,
                &live_names,
            )
        })
        .collect();
    let mut restore_groups: BTreeMap<String, RestoreGroup> = BTreeMap::new();
    for action in actions {
        match action {
            ListingAction::Attach {
                scene,
                nav_gen,
                host_id,
                endpoint,
                session,
            } => attach_returned_ended_tmux(&scene, nav_gen, &host_id, &endpoint, &session),
            ListingAction::Restore {
                scene,
                nav_gen,
                entry,
            } => {
                restore_groups
                    .entry(entry.id.clone())
                    .or_insert_with(|| (entry, Vec::new()))
                    .1
                    .push((scene, nav_gen));
            }
            ListingAction::RefreshSaved { scene, host_id } => {
                refresh_saved_for_host(&scene, &host_id);
            }
            ListingAction::AbortRouteChanged { scene, nav_gen } => {
                if let Ok(_navigation) = lock_live_navigation(&scene) {
                    let ended_guard = scene
                        .ended_tmux
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if ended_guard.as_ref().is_some_and(|ended| {
                        ended.navigation_generation == nav_gen
                            && scene.navigation_generation.load(Ordering::Acquire) == nav_gen
                    }) {
                        abort_ended_window_for_route_change(&scene, ended_guard);
                    }
                }
            }
        }
    }
    for (_, (entry, windows)) in restore_groups {
        spawn_window_saved_restore_group(host_id, &entry, &windows);
    }
}

fn mark_ended_window_failed(scene: &Scene, expected_nav_gen: u64, message: String) {
    let mut ended_guard = scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(ended) = ended_guard.as_mut()
        && ended.navigation_generation == expected_nav_gen
        && scene.navigation_generation.load(Ordering::Acquire) == expected_nav_gen
    {
        ended.phase = EndedTmuxPhase::Idle;
        ended.state = Some(SavedTmuxWindowRestore::Failed(message));
        publish_ended_window_state(scene, ended);
    }
}

/// Whether `scene` is currently awaiting client attach confirmation for an
/// ended tmux session matching `navigation_generation`, `host_id`, and
/// `session_name`.
pub(crate) fn is_attaching_ended_window(
    scene: &Scene,
    navigation_generation: u64,
    host_id: &str,
    session_name: &str,
) -> bool {
    scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|ended| {
            ended.navigation_generation == navigation_generation
                && ended.phase == EndedTmuxPhase::Attaching
                && ended.host_id == host_id
                && ended.session == session_name
        })
}

/// Clear ended-session recovery tracking once tmux confirms the replacement
/// client attached under `navigation_generation`.
pub(crate) fn confirm_ended_window_attached(scene: &Scene, navigation_generation: u64) {
    let mut ended_guard = scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if ended_guard.as_ref().is_some_and(|ended| {
        ended.navigation_generation == navigation_generation
            && ended.phase == EndedTmuxPhase::Attaching
    }) {
        ended_guard.take();
    }
}

/// If `scene` is attaching a returned/restored ended tmux session under
/// `expected_nav_gen`, transition it back to `SessionEnded { Failed }` with
/// Retry Restore and return `true` so callers do not replace the view with the
/// session list or a generic error.
pub(crate) fn recover_failed_ended_window_attach(
    scene: &Scene,
    expected_nav_gen: u64,
    message: String,
) -> bool {
    let mut ended_guard = scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(ended) = ended_guard.as_mut()
        && ended.navigation_generation == expected_nav_gen
        && scene.navigation_generation.load(Ordering::Acquire) == expected_nav_gen
        && ended.phase == EndedTmuxPhase::Attaching
    {
        ended.phase = EndedTmuxPhase::Idle;
        ended.state = Some(SavedTmuxWindowRestore::Failed(message));
        publish_ended_window_state(scene, ended);
        return true;
    }
    false
}

fn fail_waiting_restored_windows(
    runtime: &Arc<crate::runtime::Runtime>,
    host_id: &str,
    message: &str,
) {
    for scene in crate::runtime::live_scenes(runtime) {
        let current_nav = scene.navigation_generation.load(Ordering::Acquire);
        let mut ended_guard = scene
            .ended_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(ended) = ended_guard.as_mut() else {
            continue;
        };
        if ended.host_id != host_id || ended.navigation_generation != current_nav {
            continue;
        }
        if ended.state == Some(SavedTmuxWindowRestore::Restoring)
            && ended.phase == EndedTmuxPhase::AwaitingRestoredDiscovery
        {
            ended.phase = EndedTmuxPhase::Idle;
            ended.state = Some(SavedTmuxWindowRestore::Failed(message.to_owned()));
            publish_ended_window_state(&scene, ended);
        }
    }
}

fn filter_windows_for_target_destination(
    target: &SavedTarget,
    windows: &[(Arc<Scene>, u64)],
) -> Vec<(Arc<Scene>, u64)> {
    let SavedTarget::Remote { snapshot, .. } = target else {
        return windows.to_vec();
    };
    let mut matching = Vec::with_capacity(windows.len());
    for (scene, expected_nav_gen) in windows {
        let mismatch = scene
            .ended_tmux
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|ended| {
                ended.navigation_generation == *expected_nav_gen
                    && ended_window_route_mismatch(
                        ended,
                        snapshot.endpoint(),
                        snapshot.route_identity(),
                    )
            });
        if mismatch {
            if let Ok(_navigation) = lock_live_navigation(scene) {
                let ended_guard = scene
                    .ended_tmux
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if ended_guard.as_ref().is_some_and(|ended| {
                    ended.navigation_generation == *expected_nav_gen
                        && scene.navigation_generation.load(Ordering::Acquire) == *expected_nav_gen
                }) {
                    abort_ended_window_for_route_change(scene, ended_guard);
                }
            }
        } else {
            matching.push((Arc::clone(scene), *expected_nav_gen));
        }
    }
    matching
}

fn window_restore_failure_message(
    entry_id: &str,
    result: &Result<TmuxRestoreReport, String>,
) -> Option<String> {
    match result {
        Err(message) => Some(message.clone()),
        Ok(report) => {
            let matched = report.entries.iter().find(|item| item.id == entry_id)?;
            if matches!(matched.outcome.as_str(), "restored" | "partially restored") {
                return None;
            }
            let problems = report.problems();
            Some(if problems.is_empty() {
                "Could not restore saved session.".to_owned()
            } else {
                problems.join("\n")
            })
        }
    }
}

fn spawn_window_saved_restore_group(
    host_id: &str,
    entry: &SavedTmuxSession,
    windows: &[(Arc<Scene>, u64)],
) {
    let Some((lead_scene, _)) = windows.first() else {
        return;
    };
    let target = match resolve_saved_target(lead_scene, host_id) {
        Ok(target) => target,
        Err(error) => {
            let message = error.to_string();
            lead_scene
                .runtime
                .saved_tmux_restores
                .record_failed_window_restore(
                    host_id,
                    &entry.id,
                    &entry.session,
                    entry.saved_at,
                    message.clone(),
                );
            for (scene, expected_nav_gen) in windows {
                mark_ended_window_failed(scene, *expected_nav_gen, message.clone());
            }
            return;
        }
    };
    let windows = filter_windows_for_target_destination(&target, windows);
    let Some((lead_scene, _)) = windows.first() else {
        return;
    };
    let lead_workspace = Workspace {
        scene: Arc::clone(lead_scene),
    };
    let continuing = lead_workspace
        .configured_agents()
        .continue_interrupted_agents;
    let coordinator = Arc::clone(&lead_scene.runtime.saved_tmux_restores);
    match coordinator.claim_or_join_window_restore(
        host_id,
        &entry.id,
        &entry.session,
        entry.saved_at,
        continuing,
    ) {
        WindowRestoreClaim::Owner(guard) => {
            spawn_owned_window_saved_restore(
                lead_scene, target, host_id, entry, &windows, continuing, guard,
            );
        }
        WindowRestoreClaim::Joiner(flight) => {
            spawn_joined_window_saved_restore(lead_scene, target, host_id, entry, &windows, flight);
        }
        WindowRestoreClaim::Failed(message) => {
            for (scene, expected_nav_gen) in &windows {
                mark_ended_window_failed(scene, *expected_nav_gen, message.clone());
            }
        }
        WindowRestoreClaim::AlreadyRestored | WindowRestoreClaim::Dismissing => {
            settle_window_saved_restore_group(
                &target,
                host_id,
                entry,
                &windows,
                Ok(TmuxRestoreReport::default()),
            );
        }
    }
}

fn spawn_owned_window_saved_restore(
    lead_scene: &Arc<Scene>,
    target: SavedTarget,
    host_id: &str,
    entry: &SavedTmuxSession,
    windows: &[(Arc<Scene>, u64)],
    continuing: bool,
    guard: OwnedRestoreClaimGuard,
) {
    sync_restoring_flags(lead_scene, host_id);
    let spawn_scene = Arc::clone(lead_scene);
    let task_windows = windows.to_vec();
    let task_host_id = host_id.to_owned();
    let task_entry = entry.clone();
    let shared_guard = Arc::new(Mutex::new(Some(guard)));
    let task_guard = Arc::clone(&shared_guard);
    let spawn_result = lead_scene.runtime.refresh_runtime.spawn(
        "ghosthub-window-saved-tmux-restore",
        Box::new(move || {
            let Some(guard) = task_guard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            else {
                return;
            };
            let claimed = vec![task_entry.id.clone()];
            let report = run_window_saved_restore_target(
                &guard.coordinator,
                &task_host_id,
                &target,
                &claimed,
                continuing,
            );
            guard.finish(report.clone());
            sync_restoring_flags(&spawn_scene, &task_host_id);
            settle_window_saved_restore_group(
                &target,
                &task_host_id,
                &task_entry,
                &task_windows,
                report,
            );
        }),
    );
    if let Err(error) = spawn_result {
        let message = format!("Could not start saved tmux restore: {error}");
        if let Some(guard) = shared_guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            guard.finish(Err(message.clone()));
        } else {
            lead_scene
                .runtime
                .saved_tmux_restores
                .record_failed_window_restore(
                    host_id,
                    &entry.id,
                    &entry.session,
                    entry.saved_at,
                    message.clone(),
                );
        }
        sync_restoring_flags(lead_scene, host_id);
        for (scene, expected_nav_gen) in windows {
            mark_ended_window_failed(scene, *expected_nav_gen, message.clone());
        }
    }
}

fn spawn_joined_window_saved_restore(
    lead_scene: &Arc<Scene>,
    target: SavedTarget,
    host_id: &str,
    entry: &SavedTmuxSession,
    windows: &[(Arc<Scene>, u64)],
    flight: Arc<InFlightRestore>,
) {
    let task_windows = windows.to_vec();
    let task_host_id = host_id.to_owned();
    let task_entry = entry.clone();
    let spawn_result = lead_scene.runtime.refresh_runtime.spawn(
        "ghosthub-window-saved-tmux-restore-join",
        Box::new(move || {
            let report = flight.wait();
            settle_window_saved_restore_group(
                &target,
                &task_host_id,
                &task_entry,
                &task_windows,
                report,
            );
        }),
    );
    if let Err(error) = spawn_result {
        let message = format!("Could not wait for saved tmux restore: {error}");
        for (scene, expected_nav_gen) in windows {
            mark_ended_window_failed(scene, *expected_nav_gen, message.clone());
        }
    }
}

fn run_window_saved_restore_target(
    #[cfg_attr(not(test), allow(unused_variables))] coordinator: &SavedTmuxRestoreCoordinator,
    #[cfg_attr(not(test), allow(unused_variables))] host_id: &str,
    target: &SavedTarget,
    claimed: &[String],
    continuing: bool,
) -> Result<TmuxRestoreReport, String> {
    #[cfg(test)]
    if let Some(runner) = coordinator
        .test_restore_runner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    {
        return runner(host_id, claimed, continuing);
    }
    match target {
        SavedTarget::Local {
            host,
            endpoint,
            runtime,
            ..
        } => host
            .restore_saved_tmux_sessions(
                endpoint,
                runtime,
                claimed,
                continuing,
                &CancellationToken::new(),
            )
            .map_err(|error| error.to_string()),
        SavedTarget::Remote { host, snapshot, .. } => host
            .restore_saved_tmux_sessions(snapshot, claimed, continuing, &CancellationToken::new())
            .map_err(|error| error.to_string()),
    }
}

fn finish_window_restore_success_group(
    target: &SavedTarget,
    host_id: &str,
    entry: &SavedTmuxSession,
    windows: &[(Arc<Scene>, u64)],
    problems: &[String],
    next_discovery_gen: u64,
) {
    let Some((lead_scene, _)) = windows.first() else {
        return;
    };
    let already_live = lead_scene
        .runtime
        .hosts
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|host| host.id() == host_id)
        .is_some_and(|host| {
            host.sessions()
                .iter()
                .any(|item| item.name() == entry.session)
        });
    for (scene, expected_nav_gen) in windows {
        if !problems.is_empty() {
            scene::push_operation_event(scene, WorkspaceEvent::Error(problems.join("\n")));
        }
        let endpoint = {
            let mut ended_guard = scene
                .ended_tmux
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ended_guard
                .as_mut()
                .filter(|ended| {
                    ended.navigation_generation == *expected_nav_gen
                        && scene.navigation_generation.load(Ordering::Acquire) == *expected_nav_gen
                        && ended.state == Some(SavedTmuxWindowRestore::Restoring)
                })
                .map(|ended| {
                    ended.phase = EndedTmuxPhase::AwaitingRestoredDiscovery;
                    ended.min_discovery_generation = next_discovery_gen;
                    ended.endpoint.clone()
                })
        };
        if already_live && let Some(endpoint) = endpoint {
            attach_returned_ended_tmux(
                scene,
                *expected_nav_gen,
                host_id,
                &endpoint,
                &entry.session,
            );
        }
    }
    // Always refresh shared host inventory and saved sessions once per group
    // after a successful restore even if every initiating window navigated away
    // or closed, using another surviving window when needed.
    let weak_scene = Arc::downgrade(lead_scene);
    let weak_runtime = Arc::downgrade(&lead_scene.runtime);
    let Some(refresh_scene) = surviving_scene(&weak_scene, &weak_runtime) else {
        return;
    };
    let refresh_workspace = Workspace {
        scene: Arc::clone(&refresh_scene),
    };
    if is_local_host_id(host_id) {
        if let Err(error) = refresh_workspace.refresh_reanchored() {
            fail_waiting_restored_windows(&refresh_scene.runtime, host_id, &error.to_string());
        }
        refresh_local(&refresh_scene);
    } else {
        if let SavedTarget::Remote {
            snapshot,
            connection_generation,
            ..
        } = target
            && let Err(error) =
                refresh_remote_inventory(&refresh_scene, host_id, *connection_generation, snapshot)
        {
            fail_waiting_restored_windows(&refresh_scene.runtime, host_id, &error);
        }
        refresh_remote(&refresh_scene, host_id);
    }
}

fn settle_window_saved_restore_group(
    target: &SavedTarget,
    host_id: &str,
    entry: &SavedTmuxSession,
    windows: &[(Arc<Scene>, u64)],
    result: Result<TmuxRestoreReport, String>,
) {
    let Some((lead_scene, _)) = windows.first() else {
        return;
    };
    let coordinator = &lead_scene.runtime.saved_tmux_restores;
    match result {
        Ok(report) => {
            let matched = report.entries.iter().find(|item| item.id == entry.id);
            let succeeded = matched.is_some_and(|item| {
                matches!(item.outcome.as_str(), "restored" | "partially restored")
            });
            let already_restored = matched.is_none()
                && (coordinator.was_restored(host_id, &entry.id)
                    || coordinator.has_restored_session_name(host_id, &entry.session));
            if succeeded || already_restored {
                let next_discovery_gen = next_discovery_generation(&lead_scene.runtime, host_id);
                if succeeded {
                    coordinator.record_restored_session_name(
                        host_id,
                        &entry.session,
                        next_discovery_gen,
                    );
                }
                finish_window_restore_success_group(
                    target,
                    host_id,
                    entry,
                    windows,
                    &report.problems(),
                    next_discovery_gen,
                );
            } else if matched.is_none() {
                let needed = coordinator.request_fresh_listing_epoch(host_id);
                for (scene, expected_nav_gen) in windows {
                    let mut ended_guard = scene
                        .ended_tmux
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(ended) = ended_guard.as_mut()
                        && ended.navigation_generation == *expected_nav_gen
                        && scene.navigation_generation.load(Ordering::Acquire) == *expected_nav_gen
                    {
                        ended.phase = EndedTmuxPhase::Idle;
                        ended.required_listing_epoch = needed;
                        ended.state = Some(SavedTmuxWindowRestore::Checking);
                        publish_ended_window_state(scene, ended);
                    }
                }
                let weak_scene = Arc::downgrade(lead_scene);
                let weak_runtime = Arc::downgrade(&lead_scene.runtime);
                if let Some(refresh_scene) = surviving_scene(&weak_scene, &weak_runtime) {
                    refresh_saved_for_host(&refresh_scene, host_id);
                }
            } else {
                let problems = report.problems();
                let message = if problems.is_empty() {
                    "Could not restore saved session.".to_owned()
                } else {
                    problems.join("\n")
                };
                for (scene, expected_nav_gen) in windows {
                    mark_ended_window_failed_if_restoring(
                        scene,
                        *expected_nav_gen,
                        message.clone(),
                    );
                }
                let weak_scene = Arc::downgrade(lead_scene);
                let weak_runtime = Arc::downgrade(&lead_scene.runtime);
                if let Some(refresh_scene) = surviving_scene(&weak_scene, &weak_runtime) {
                    refresh_saved_for_host(&refresh_scene, host_id);
                }
            }
        }
        Err(message) => {
            for (scene, expected_nav_gen) in windows {
                mark_ended_window_failed_if_restoring(scene, *expected_nav_gen, message.clone());
            }
            let weak_scene = Arc::downgrade(lead_scene);
            let weak_runtime = Arc::downgrade(&lead_scene.runtime);
            if let Some(refresh_scene) = surviving_scene(&weak_scene, &weak_runtime) {
                refresh_saved_for_host(&refresh_scene, host_id);
            }
        }
    }
}

fn mark_ended_window_failed_if_restoring(scene: &Scene, expected_nav_gen: u64, message: String) {
    let mut ended_guard = scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(ended) = ended_guard.as_mut()
        && ended.navigation_generation == expected_nav_gen
        && scene.navigation_generation.load(Ordering::Acquire) == expected_nav_gen
        && ended.phase == EndedTmuxPhase::RestoreInFlight
    {
        ended.phase = EndedTmuxPhase::Idle;
        ended.state = Some(SavedTmuxWindowRestore::Failed(message));
        publish_ended_window_state(scene, ended);
    }
}

#[cfg(test)]
fn finish_window_restore_success(
    workspace: &Workspace,
    target: &SavedTarget,
    host_id: &str,
    expected_nav_gen: u64,
    entry: &SavedTmuxSession,
    problems: &[String],
) {
    let next_discovery_gen = next_discovery_generation(&workspace.scene.runtime, host_id);
    finish_window_restore_success_group(
        target,
        host_id,
        entry,
        &[(Arc::clone(&workspace.scene), expected_nav_gen)],
        problems,
        next_discovery_gen,
    );
}

fn capture_attaching_recovery(scene: &Scene, expected_nav_gen: u64) -> Option<EndedTmuxWindow> {
    let ended_guard = scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ended_guard
        .as_ref()
        .filter(|ended| {
            ended.navigation_generation == expected_nav_gen
                && ended.phase != EndedTmuxPhase::Attaching
        })
        .cloned()
}

fn install_attaching_recovery(scene: &Scene, mut recovery: EndedTmuxWindow, nav_gen: u64) {
    recovery.navigation_generation = nav_gen;
    recovery.confirmed_ended = true;
    recovery.phase = EndedTmuxPhase::Attaching;
    *scene
        .ended_tmux
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(recovery);
}

fn attach_returned_ended_tmux(
    scene: &Arc<Scene>,
    expected_nav_gen: u64,
    host_id: &str,
    endpoint: &str,
    session_name: &str,
) {
    let selection = SessionSelection::new(host_id, endpoint, session_name);
    let workspace = Workspace {
        scene: Arc::clone(scene),
    };
    if is_local_host_id(host_id) {
        let Ok(_navigation) = lock_live_navigation(scene) else {
            return;
        };
        if scene.navigation_generation.load(Ordering::Acquire) != expected_nav_gen
            || scene
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .active()
                .is_some()
        {
            return;
        }
        let Some(recovery) = capture_attaching_recovery(scene, expected_nav_gen) else {
            return;
        };
        let request =
            match crate::scene::capture_attach_request_with_host_check(scene, &selection, false) {
                Ok(request) => request,
                Err(error) => {
                    mark_ended_window_failed(scene, expected_nav_gen, error.to_string());
                    return;
                }
            };
        let navigation_generation = workspace.begin_navigation();
        // Keep recovery tracking attached to this navigation generation until
        // publication succeeds or explicit user navigation clears it, so
        // validation/start/async attach failures still offer Retry Restore.
        install_attaching_recovery(scene, recovery, navigation_generation);
        if let Err(error) = workspace.start_attachment(request, None, navigation_generation) {
            recover_failed_ended_window_attach(scene, navigation_generation, error.to_string());
        }
    } else {
        let _publication = scene
            .runtime
            .remote_publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(_navigation) = lock_live_navigation(scene) else {
            return;
        };
        if scene.navigation_generation.load(Ordering::Acquire) != expected_nav_gen
            || scene
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .active()
                .is_some()
        {
            return;
        }
        let Some(recovery) = capture_attaching_recovery(scene, expected_nav_gen) else {
            return;
        };
        let request =
            match crate::runtime::capture_remote_tmux_attach_request(&scene.runtime, &selection) {
                Ok(request) => request,
                Err(error) => {
                    mark_ended_window_failed(scene, expected_nav_gen, error.to_string());
                    return;
                }
            };
        if ended_window_route_mismatch(
            &recovery,
            request.snapshot.endpoint(),
            request.snapshot.route_identity(),
        ) {
            let ended_guard = scene
                .ended_tmux
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if ended_guard
                .as_ref()
                .is_some_and(|ended| ended.navigation_generation == expected_nav_gen)
            {
                abort_ended_window_for_route_change(scene, ended_guard);
            }
            return;
        }
        let navigation_generation = workspace.begin_navigation();
        install_attaching_recovery(scene, recovery, navigation_generation);
        if let Err(error) = workspace.start_remote_tmux_attachment(request, navigation_generation) {
            recover_failed_ended_window_attach(scene, navigation_generation, error.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;

    use host::{SavedTmuxSession, SavedTmuxSocket, TmuxRestoreEntry, TmuxRestoreReport};

    use super::*;

    fn saved_entry(
        id: &str,
        session: &str,
        socket_name: &str,
        saved_at: i64,
        worktree: bool,
        name_taken: bool,
    ) -> SavedTmuxSession {
        SavedTmuxSession {
            id: id.to_owned(),
            socket: SavedTmuxSocket {
                path: format!("/tmp/tmux-1000/{socket_name}"),
                name: Some(socket_name.to_owned()),
            },
            session: session.to_owned(),
            windows: 1,
            panes: 1,
            agents: vec!["claude".to_owned()],
            interrupted: vec!["claude".to_owned()],
            name_taken,
            worktree,
            saved_at,
            is_restoring: false,
        }
    }

    #[test]
    fn overlapping_restores_deduplicate_and_note_non_continuing_join() {
        let coordinator = Arc::new(SavedTmuxRestoreCoordinator::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));

        let coord_a = Arc::clone(&coordinator);
        let calls_a = Arc::clone(&calls);
        let entered_a = Arc::clone(&entered);
        let release_a = Arc::clone(&release);
        let thread_a = thread::spawn(move || {
            coord_a.restore(
                "ssh:studio",
                &["snap-1".to_owned()],
                false,
                || {},
                |claimed| {
                    calls_a.fetch_add(1, Ordering::AcqRel);
                    assert_eq!(claimed, ["snap-1"]);
                    entered_a.wait();
                    release_a.wait();
                    Ok(TmuxRestoreReport {
                        entries: vec![TmuxRestoreEntry {
                            id: "snap-1".to_owned(),
                            session: Some("work".to_owned()),
                            outcome: "restored".to_owned(),
                            reason: None,
                            notes: Vec::new(),
                            panes: Vec::new(),
                        }],
                    })
                },
            )
        });

        // Wait until thread A has claimed snap-1 and is actively running restore.
        entered.wait();
        assert!(coordinator.is_restoring("ssh:studio", "snap-1"));

        // B joins by taking another handle on A's in-flight restore. A is
        // released only after that, so B can never claim the entry itself.
        let key = ("ssh:studio".to_owned(), "snap-1".to_owned());
        let handles = || {
            coordinator
                .state
                .lock()
                .unwrap()
                .active
                .get(&key)
                .map_or(0, Arc::strong_count)
        };
        let before_join = handles();

        // Thread B asks for the same entry with continuing=true while A is running with continuing=false.
        let coord_b = Arc::clone(&coordinator);
        let calls_b = Arc::clone(&calls);
        let thread_b = thread::spawn(move || {
            coord_b.restore(
                "ssh:studio",
                &["snap-1".to_owned()],
                true,
                || {},
                |_claimed| {
                    calls_b.fetch_add(1, Ordering::AcqRel);
                    panic!("duplicate restore must not run for an already-claimed entry")
                },
            )
        });

        while handles() <= before_join {
            if thread_b.is_finished() {
                release.wait();
                panic!("the second restore ended without joining the first");
            }
            thread::yield_now();
        }
        release.wait();

        let report_a = thread_a.join().unwrap().expect("thread A restore");
        let report_b = thread_b.join().unwrap().expect("thread B joined restore");

        assert_eq!(calls.load(Ordering::Acquire), 1);
        coordinator.forget_restored("ssh:studio");
        assert!(!coordinator.is_restoring("ssh:studio", "snap-1"));
        assert!(report_a.entries[0].notes.is_empty());
        assert_eq!(
            report_b.entries[0].notes,
            vec!["another window restored it without continuing its agents"]
        );
    }

    fn restored(id: &str) -> TmuxRestoreEntry {
        TmuxRestoreEntry {
            id: id.to_owned(),
            session: Some(id.to_owned()),
            outcome: "restored".to_owned(),
            reason: None,
            notes: Vec::new(),
            panes: Vec::new(),
        }
    }

    #[test]
    fn a_dismiss_and_a_restore_never_hold_the_same_entry() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        let ids = ["gone".to_owned(), "kept".to_owned()];

        // An entry being dismissed is left out of a restore that starts later.
        assert!(coordinator.begin_dismiss("local", "gone"));
        assert!(!coordinator.begin_dismiss("local", "gone"));
        let report = coordinator
            .restore(
                "local",
                &ids,
                false,
                || {},
                |claimed| {
                    assert_eq!(claimed, ["kept"]);
                    // An entry being restored cannot be dismissed.
                    assert!(!coordinator.begin_dismiss("local", "kept"));
                    Ok(TmuxRestoreReport {
                        entries: vec![restored("kept")],
                    })
                },
            )
            .expect("restore of the entry not being dismissed");
        assert_eq!(report.entries, [restored("kept")]);

        // The dismissed entry is free again once the dismiss ends.
        coordinator.end_dismiss("local", "gone");
        assert!(coordinator.begin_dismiss("local", "gone"));
    }

    #[test]
    fn a_listing_asked_for_while_one_runs_marks_that_one_stale() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        assert!(coordinator.begin_refresh("local").is_some());
        assert!(
            !coordinator.end_refresh("local"),
            "nothing changed while it ran"
        );

        assert!(coordinator.begin_refresh("local").is_some());
        assert!(
            coordinator.begin_refresh("local").is_none(),
            "one listing per host at a time"
        );
        assert!(coordinator.begin_refresh("ssh:studio").is_some());
        assert!(
            coordinator.end_refresh("local"),
            "a request during the listing means its result may be old"
        );
        assert!(!coordinator.end_refresh("ssh:studio"));
    }

    #[test]
    fn removing_a_host_cancels_only_its_own_listing() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        let (studio, studio_epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        let (other, other_epoch) = coordinator.begin_refresh("ssh:other").unwrap();
        assert!(coordinator.commit_listing_publication("ssh:studio", studio_epoch));
        assert!(coordinator.commit_listing_publication("ssh:other", other_epoch));
        let restored_id = session::SessionIdentity::new(500, "$5", 1_700_000_500);
        coordinator.record_restored_session_name("ssh:studio", "work", 1);
        coordinator.record_restored_session_name("ssh:other", "work", 1);
        coordinator.observe_live_sessions("ssh:studio", Some(1), &[("work", &restored_id)]);
        coordinator.observe_live_sessions("ssh:other", Some(1), &[("work", &restored_id)]);

        coordinator.clear_host_state("ssh:studio");

        assert!(studio.is_cancelled());
        assert!(!other.is_cancelled());
        assert_eq!(coordinator.listing_status("ssh:studio").0, 0);
        assert_eq!(coordinator.listing_status("ssh:other").0, other_epoch);
        assert!(!coordinator.was_session_restored("ssh:studio", "work", &restored_id));
        assert!(coordinator.was_session_restored("ssh:other", "work", &restored_id));
        // Nothing is listing this host; clearing it is a safe no-op.
        coordinator.clear_host_state("local");
    }

    #[test]
    fn a_restored_entry_stays_busy_until_a_listing_made_after_the_restore() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        // This listing started before the restore, so it may still say the
        // entry can be restored.
        assert!(coordinator.begin_refresh("local").is_some());
        let ids = ["work".to_owned(), "notes".to_owned()];
        let report = coordinator
            .restore(
                "local",
                &ids,
                false,
                || {},
                |_| {
                    let mut failed = restored("notes");
                    "failed".clone_into(&mut failed.outcome);
                    Ok(TmuxRestoreReport {
                        entries: vec![restored("work"), failed],
                    })
                },
            )
            .unwrap();
        assert_eq!(report.entries.len(), 2);

        assert!(coordinator.is_restoring("local", "work"));
        assert!(coordinator.was_restored("local", "work"));
        assert!(
            !coordinator.is_restoring("local", "notes"),
            "a failed restore can be tried again"
        );
        assert!(!coordinator.begin_dismiss("local", "work"));
        assert!(
            coordinator.end_refresh("local"),
            "the older listing is discarded"
        );

        // A second request for the rebuilt entry runs nothing.
        let again = coordinator
            .restore(
                "local",
                &["work".to_owned()],
                false,
                || {},
                |_| panic!("kwt would find the name in use"),
            )
            .unwrap();
        assert!(again.entries.is_empty());

        // A listing made afterwards speaks for the entry from then on.
        coordinator.forget_restored("local");
        assert!(!coordinator.is_restoring("local", "work"));
        assert!(coordinator.begin_dismiss("local", "work"));
    }

    #[test]
    fn only_the_latest_restore_request_on_the_selected_host_opens() {
        let workspace = Workspace::preview(crate::WorkspaceSnapshot::ready(
            crate::Appearance::default(),
            "Ubuntu",
            Vec::new(),
        ));
        let first = begin_restore_intent(&workspace.scene);
        assert!(workspace.saved_restore_intent_is_current(&first));

        let second = begin_restore_intent(&workspace.scene);
        assert!(!workspace.saved_restore_intent_is_current(&first));
        assert!(workspace.saved_restore_intent_is_current(&second));

        *workspace.scene.selected_host.write().unwrap() = Some("ssh:studio".to_owned());
        assert!(!workspace.saved_restore_intent_is_current(&second));

        let third = begin_restore_intent(&workspace.scene);
        workspace
            .scene
            .navigation_generation
            .fetch_add(1, Ordering::AcqRel);
        assert!(!workspace.saved_restore_intent_is_current(&third));
    }

    #[test]
    fn a_configured_socket_directory_offers_only_its_own_default_server() {
        let directory = Some("/run/user/1000/tmux");
        let at = |path: &str| {
            let mut entry = saved_entry("entry", "work", "default", 100, false, false);
            path.clone_into(&mut entry.socket.path);
            entry
        };
        assert!(on_listed_server(
            directory,
            &at("/run/user/1000/tmux/tmux-1000/default")
        ));
        // kwt restores each entry on the path it recorded. These would come
        // back on a server this host does not list.
        assert!(!on_listed_server(directory, &at("/tmp/tmux-1000/default")));
        assert!(!on_listed_server(
            directory,
            &at("/run/user/1000/tmux/nested/tmux-1000/default")
        ));
        // Without a configured directory there is nothing to compare with.
        assert!(on_listed_server(None, &at("/tmp/tmux-1000/default")));
    }

    #[test]
    fn kill_fence_is_ref_counted_and_hides_fenced_entries() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        coordinator.fence_kill("local", "work", None);
        coordinator.fence_kill("local", "work", None);
        assert!(coordinator.is_kill_fenced("local", "work", None));
        assert!(!coordinator.is_kill_fenced("local", "work", Some("kwt")));

        coordinator.lift_kill_fence("local", "work", None);
        assert!(
            coordinator.is_kill_fenced("local", "work", None),
            "second kill's fence remains active after lifting the first"
        );
        coordinator.lift_kill_fence("local", "work", None);
        assert!(!coordinator.is_kill_fenced("local", "work", None));
    }

    #[test]
    fn project_restorable_keeps_the_newest_default_server_session_without_a_live_or_killed_twin() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        coordinator.fence_kill("local", "killed-sess", None);

        let host = HostItem::ssh(
            "local",
            "Local",
            "linux",
            crate::HostConnectionState::Ready,
            vec![crate::SessionItem::new("already-live", 1)],
            None,
        );
        let raw = vec![
            saved_entry("old", "dev", "default", 100, false, false),
            saved_entry("new", "dev", "default", 200, false, false),
            saved_entry("wt", "repo-main", "default", 300, true, false),
            saved_entry("taken", "busy", "default", 300, false, true),
            saved_entry("live", "already-live", "default", 300, false, false),
            saved_entry("fenced", "killed-sess", "default", 300, false, false),
            saved_entry("kwt-standalone", "scratch", "kwt", 150, false, false),
        ];

        let projected = project_restorable(&host, &raw, Some(&coordinator));
        let ids: Vec<&str> = projected.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["new"]);
    }

    #[test]
    fn saved_copy_for_window_selects_newest_plain_default_copy_and_respects_kill_fence() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        let raw = vec![
            saved_entry("old", "work", "default", 100, false, false),
            saved_entry("new", "work", "default", 250, false, false),
            saved_entry("wt", "work", "default", 300, true, false),
            saved_entry("taken", "work", "default", 300, false, true),
            saved_entry("kwt-sock", "work", "kwt", 300, false, false),
        ];

        let picked = saved_copy_for_window("local", "work", &raw, &coordinator)
            .expect("newest plain default copy");
        assert_eq!(picked.id, "new");

        coordinator.fence_kill("local", "work", None);
        assert!(saved_copy_for_window("local", "work", &raw, &coordinator).is_none());
        coordinator.lift_kill_fence("local", "work", None);
        assert_eq!(
            saved_copy_for_window("local", "work", &raw, &coordinator)
                .map(|entry| entry.id)
                .as_deref(),
            Some("new")
        );
    }

    const TEST_SSH_ROUTE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn install_test_restore_runner(
        workspace: &Workspace,
        runner: impl Fn(&str, &[String], bool) -> Result<TmuxRestoreReport, String>
        + Send
        + Sync
        + 'static,
    ) {
        *workspace
            .scene
            .runtime
            .saved_tmux_restores
            .test_restore_runner
            .lock()
            .unwrap() = Some(Arc::new(runner));
    }

    fn remote_saved_sessions_workspace() -> (Workspace, Arc<crate::tests::ManualRefreshRuntime>) {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let bundle =
            host::KwtBundle::new("a".repeat(40), "b".repeat(64), [1_u8]).expect("valid bundle");
        let (mut runtime, _) = Workspace::application_runtime(
            crate::TerminalAppearance::default(),
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        runtime.remote_kwt_bundles = vec![(host::RemoteKwtTarget::LinuxAmd64, bundle.clone())];
        let config = host::RemoteTmuxConfig::new(
            "ssh:studio",
            "Studio",
            host::SshTarget::new("studio.example", None, None).expect("valid target"),
            "/usr/bin/tmux",
            None,
        )
        .expect("valid remote host")
        .with_kwt_bundles(vec![(host::RemoteKwtTarget::LinuxAmd64, bundle)]);
        let host = crate::tests::remote_host_fixture(&config);
        let snapshot = host::RemoteTmuxSnapshot::test_fixture(
            "studio.example",
            TEST_SSH_ROUTE,
            7,
            Vec::new(),
            host::HerdrInventory::Unavailable,
            host::ZellijInventory::Unavailable,
        );
        runtime
            .remote_hosts
            .get_mut()
            .expect("remote hosts")
            .insert(
                config.id().to_owned(),
                crate::RemoteEntry {
                    reconnect: crate::remote_recovery::retry::Retry::default(),
                    kwt: crate::remote_kwt::State::default(),
                    rex_refresh: None,
                    config: config.clone(),
                    native_host: Some(host.clone()),
                    context: Some(crate::RemoteHostContext {
                        generation: 7,
                        host,
                        snapshot,
                    }),
                    cancellation: None,
                    constructive_cancellation: None,
                    attachment_attempts: Vec::new(),
                    renames: Vec::new(),
                    session_recoveries: Vec::new(),
                    generation: 7,
                },
            );
        runtime.hosts.get_mut().expect("hosts").push(HostItem::ssh(
            config.id(),
            config.name(),
            config.endpoint(),
            crate::HostConnectionState::Ready,
            Vec::new(),
            None,
        ));
        let workspace = Workspace {
            scene: crate::attach_scene(
                Arc::new(runtime),
                WorkspaceContent::Shell,
                Some(config.id().to_owned()),
                None,
            ),
        };
        (workspace, refresh)
    }

    fn assert_reopen_blocked_by_check(workspace: &Workspace) {
        let err = workspace
            .reopen_ended_tmux_session()
            .expect_err("Reopen must be refused while saved-session check is pending or failed");
        assert_eq!(
            err.to_string(),
            "Wait for the saved-session check to finish before reopening."
        );
    }

    fn required_listing_epoch(workspace: &Workspace) -> u64 {
        workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .required_listing_epoch
    }

    #[test]
    fn failed_listing_blocks_cached_restore_and_reopen_until_fresh_listing_succeeds() {
        let (workspace, refresh) = remote_saved_sessions_workspace();
        workspace.scene.runtime.hosts.write().unwrap()[0].saved_tmux_sessions =
            vec![saved_entry("cached", "work", "default", 100, false, false)];
        let coordinator = &workspace.scene.runtime.saved_tmux_restores;
        let needed_epoch = coordinator.request_fresh_listing_epoch("ssh:studio");
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        {
            let mut guard = workspace.scene.ended_tmux.lock().unwrap();
            let ended = guard.as_mut().unwrap();
            ended.phase = EndedTmuxPhase::Idle;
            ended.required_listing_epoch = needed_epoch;
        }

        // A failed listing must surface Retry Restore and never restore from the
        // older cached copy already on the host.
        let (_, failed_epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(coordinator.commit_listing_error(
            "ssh:studio",
            failed_epoch,
            "kwt listing timed out".to_owned()
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", failed_epoch));
        reconcile_ended_windows_after_listing(&workspace.scene.runtime, "ssh:studio");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                session,
                saved_restore: Some(SavedTmuxWindowRestore::Failed(message)),
                ..
            } if session == "work" && message == "kwt listing timed out"
        ));
        assert_reopen_blocked_by_check(&workspace);

        // Retry Restore clears the failure, immediately enters Checking,
        // advances required_listing_epoch strictly past its prior value, and
        // refreshes running sessions before requesting a fresh saved listing.
        let before_retry_epoch = required_listing_epoch(&workspace);
        workspace.retry_ended_tmux_saved_restore().unwrap();
        let retry_epoch = required_listing_epoch(&workspace);
        assert!(retry_epoch > before_retry_epoch);
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Checking),
                ..
            }
        ));
        assert_eq!(
            refresh.take_work_names(),
            vec!["ghosthub-ended-tmux-remote-check"]
        );
        assert_reopen_blocked_by_check(&workspace);

        // Fresh running-session discovery confirms the session is still absent
        // and triggers the fresh saved-copy listing.
        let min_discovery = workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .min_discovery_generation;
        reconcile_ended_windows_after_discovery(
            &workspace.scene.runtime,
            "ssh:studio",
            Some(min_discovery),
            Some(("studio.example", TEST_SSH_ROUTE)),
            &[],
        );
        assert_eq!(
            refresh.take_work_names(),
            vec!["ghosthub-saved-tmux-remote"]
        );
        assert_reopen_blocked_by_check(&workspace);

        // An older listing epoch cannot publish or authorize Reopen.
        assert!(!publish_saved_sessions(
            &workspace.scene,
            "ssh:studio",
            None,
            before_retry_epoch,
            Vec::new(),
        ));
        assert_reopen_blocked_by_check(&workspace);

        // Once the fresh listing started by Retry Restore succeeds with no
        // saved copy, Reopen becomes available.
        let fresh_epoch = retry_epoch + 1;
        assert!(publish_saved_sessions(
            &workspace.scene,
            "ssh:studio",
            None,
            fresh_epoch,
            Vec::new(),
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", fresh_epoch));
        reconcile_ended_windows_after_listing(&workspace.scene.runtime, "ssh:studio");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                session,
                saved_restore: None,
                ..
            } if session == "work"
        ));
    }

    #[test]
    fn restored_session_ending_before_attach_fails_without_auto_retry() {
        let host = HostItem::ssh(
            "local",
            "Linux",
            "linux",
            crate::HostConnectionState::Ready,
            Vec::new(),
            None,
        );
        let workspace = Workspace::preview(crate::WorkspaceSnapshot::shell(
            crate::Appearance::default(),
            vec![host],
        ));
        let nav_gen = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);
        {
            let ended = EndedTmuxWindow {
                host_id: "local".to_owned(),
                endpoint: "Linux".to_owned(),
                route_identity: None,
                session: "work".to_owned(),
                original_identity: session::SessionIdentity::new(100, "$1", 1_700_000_000),
                navigation_generation: nav_gen,
                confirmed_ended: true,
                state: Some(SavedTmuxWindowRestore::Restoring),
                phase: EndedTmuxPhase::AwaitingRestoredDiscovery,
                min_discovery_generation: 5,
                required_listing_epoch: 1,
            };
            publish_ended_window_state(&workspace.scene, &ended);
            *workspace.scene.ended_tmux.lock().unwrap() = Some(ended);
        }

        // A stale discovery from before the restore completed must not fail the window.
        reconcile_ended_windows_after_discovery(
            &workspace.scene.runtime,
            "local",
            Some(4),
            None,
            &[],
        );
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Restoring),
                ..
            }
        ));

        // Once a post-restore discovery still does not list the session, fail with Retry Restore.
        reconcile_ended_windows_after_discovery(
            &workspace.scene.runtime,
            "local",
            Some(5),
            None,
            &[],
        );
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(message)),
                ..
            } if message.contains("ended before Ghosthub could attach")
        ));

        // Subsequent listings must not auto-retry a failed restore on their own.
        let coordinator = &workspace.scene.runtime.saved_tmux_restores;
        let (_, epoch) = coordinator.begin_refresh("local").unwrap();
        assert!(publish_saved_sessions(
            &workspace.scene,
            "local",
            None,
            epoch,
            vec![saved_entry("again", "work", "default", 500, false, false)],
        ));
        assert!(!coordinator.end_refresh_if_current("local", epoch));
        reconcile_ended_windows_after_listing(&workspace.scene.runtime, "local");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(message)),
                ..
            } if message == "The restored session ended before Ghosthub could attach."
        ));
    }

    fn seed_ended_window(
        workspace: &Workspace,
        host_id: &str,
        endpoint: &str,
        session: &str,
        state: SavedTmuxWindowRestore,
    ) {
        let nav_gen = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);
        let route_identity = if is_local_host_id(host_id) {
            None
        } else {
            Some(TEST_SSH_ROUTE.to_owned())
        };
        let ended = EndedTmuxWindow {
            host_id: host_id.to_owned(),
            endpoint: endpoint.to_owned(),
            route_identity,
            session: session.to_owned(),
            original_identity: session::SessionIdentity::new(100, "$1", 1_700_000_000),
            navigation_generation: nav_gen,
            confirmed_ended: true,
            state: Some(state),
            phase: EndedTmuxPhase::RestoreInFlight,
            min_discovery_generation: 0,
            required_listing_epoch: 1,
        };
        publish_ended_window_state(&workspace.scene, &ended);
        *workspace.scene.ended_tmux.lock().unwrap() = Some(ended);
    }

    #[test]
    fn shared_restore_failure_reaches_every_waiting_window_without_duplicating_kwt() {
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let calls = Arc::new(AtomicUsize::new(0));
        let entered_hook = Arc::clone(&entered);
        let release_hook = Arc::clone(&release);
        let calls_hook = Arc::clone(&calls);
        let (first, refresh) = remote_saved_sessions_workspace();
        install_test_restore_runner(&first, move |_host_id, _ids, _continuing| {
            calls_hook.fetch_add(1, Ordering::SeqCst);
            entered_hook.wait();
            release_hook.wait();
            Err("pane command missing".to_owned())
        });
        let second = first.open_scene();
        let entry = saved_entry("entry-1", "work", "default", 200, false, false);
        let coordinator = &first.scene.runtime.saved_tmux_restores;
        let (_, epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(publish_saved_sessions(
            &first.scene,
            "ssh:studio",
            None,
            epoch,
            vec![entry],
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", epoch));

        // Window 1 reconciles first, claims ownership, and queues the single kwt restore.
        seed_ended_window(
            &first,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        {
            let mut guard = first.scene.ended_tmux.lock().unwrap();
            let ended = guard.as_mut().unwrap();
            ended.phase = EndedTmuxPhase::Idle;
            ended.required_listing_epoch = epoch;
        }
        let _ = refresh.take_work_names();
        reconcile_ended_windows_after_listing(&first.scene.runtime, "ssh:studio");
        assert_eq!(
            refresh.take_work_names(),
            vec!["ghosthub-window-saved-tmux-restore"]
        );
        let owner_task = refresh
            .work
            .lock()
            .unwrap()
            .pop_front()
            .expect("owner restore task");

        // Window 2 joins while the owner's kwt restore is actively running.
        thread::scope(|scope| {
            let owner_thread = scope.spawn(owner_task);
            entered.wait();

            seed_ended_window(
                &second,
                "ssh:studio",
                "studio.example",
                "work",
                SavedTmuxWindowRestore::Checking,
            );
            {
                let mut guard = second.scene.ended_tmux.lock().unwrap();
                let ended = guard.as_mut().unwrap();
                ended.phase = EndedTmuxPhase::Idle;
                ended.required_listing_epoch = epoch;
            }
            reconcile_ended_windows_after_listing(&first.scene.runtime, "ssh:studio");
            assert_eq!(
                refresh.take_work_names(),
                vec!["ghosthub-window-saved-tmux-restore-join"],
                "overlapping window must join the in-flight restore instead of running kwt again"
            );
            let joiner_task = refresh
                .work
                .lock()
                .unwrap()
                .pop_front()
                .expect("joiner restore task");
            let joiner_thread = scope.spawn(joiner_task);

            release.wait();
            owner_thread.join().unwrap();
            joiner_thread.join().unwrap();
        });

        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "kwt session restore must run exactly once across overlapping windows"
        );
        for workspace in [&first, &second] {
            assert!(matches!(
                workspace.snapshot().content(),
                WorkspaceContent::SessionEnded {
                    saved_restore: Some(SavedTmuxWindowRestore::Failed(message)),
                    ..
                } if message == "pane command missing"
            ));
        }
    }

    #[test]
    fn output_indicates_tmux_detach_distinguishes_detach_from_exit() {
        assert!(output_indicates_tmux_detach(
            "[detached (from session work)]\r\n"
        ));
        assert!(output_indicates_tmux_detach("[detached]\r\n"));
        assert!(output_indicates_tmux_detach(
            "\x1b[?1049l\x1b[?1l\x1b>[detached (from session work)]\r\n"
        ));
        assert!(output_indicates_tmux_detach(
            "\x1b[?1049l[detached (from session work)]\r\nConnection to studio.example closed.\r\n"
        ));
        assert!(output_indicates_tmux_detach(
            "\x1b[?1049l[detached (from session review)]\r\nShared connection to 127.0.0.1 closed.\r\n"
        ));
        // Real tmux status bar on alt-screen with ESC(B charset designation and
        // no newline before alt-screen exit + [detached] + SSH ControlMaster banner.
        assert!(output_indicates_tmux_detach(
            "[review] 0:tmux* \"host\" 15:28 07-Dec-26\x1b(B\x1b[m\x1b[?12l\x1b[?25h\x1b[1;1H\x1b[1;0r\x1b(B\x1b[m\x1b[?1l\x1b>\x1b[H\x1b[2J\x1b[?1049l\x1b[23;0;0t\x1b[?2031l[detached (from session review)]\r\nShared connection to 127.0.0.1 closed.\r\n"
        ));
        assert!(!output_indicates_tmux_detach(
            "[work] 0:tmux* \"host\" 15:28 07-Dec-26\x1b(B\x1b[m\x1b[1;1H\x1b[H\x1b[2J\x1b[?1049l\x1b[?2031l[exited]\r\nShared connection to 127.0.0.1 closed.\r\n"
        ));
        assert!(!output_indicates_tmux_detach(
            "[detached (from session work)]\r\n[exited]\r\nShared connection to 127.0.0.1 closed.\r\n"
        ));
        assert!(!output_indicates_tmux_detach(
            "[detached (from session work)]\r\n[exited]\r\n"
        ));
        assert!(!output_indicates_tmux_detach(
            "[detached (from session work)]\r\n[server exited unexpectedly]\r\nConnection to studio.example closed.\r\n"
        ));
        assert!(!output_indicates_tmux_detach("[exited]\r\n"));
        assert!(!output_indicates_tmux_detach(
            "[server exited unexpectedly]\r\n"
        ));
        assert!(!output_indicates_tmux_detach(""));
        // ESC followed by multibyte UTF-8, replacement chars, or invalid bytes
        // must never panic or split UTF-8 code points.
        assert!(output_indicates_tmux_detach(
            "\x1bé[detached (from session work)]\r\n"
        ));
        assert!(!output_indicates_tmux_detach("\x1bé[exited]\r\n"));
        assert!(output_indicates_tmux_detach(
            "\x1b\u{FFFD}[detached (from session work)]\r\n"
        ));
        assert_eq!(
            strip_terminal_escapes_bytes(b"\x1b\xff[detached (from session work)]\r\n").trim(),
            "[detached (from session work)]"
        );
        assert_eq!(
            strip_terminal_escapes_bytes(b"\x1b[1\xfe\xffm[exited]\r\n").trim(),
            "[exited]"
        );
    }

    #[test]
    fn stale_listing_cannot_overwrite_newer_saved_entries_or_advance_freshness() {
        let (workspace, _refresh) = remote_saved_sessions_workspace();
        let coordinator = &workspace.scene.runtime.saved_tmux_restores;

        let (_, epoch_a) = coordinator.begin_refresh("ssh:studio").unwrap();
        let needed = coordinator.request_fresh_listing_epoch("ssh:studio");
        assert!(needed > epoch_a);
        // Invalidated listing A must not publish or advance completed_listing_epoch.
        assert!(!publish_saved_sessions(
            &workspace.scene,
            "ssh:studio",
            None,
            epoch_a,
            Vec::new(),
        ));
        assert_eq!(coordinator.listing_status("ssh:studio").0, 0);
        assert!(coordinator.end_refresh_if_current("ssh:studio", epoch_a));

        // Fresh listing B succeeds and publishes the saved copy.
        let (_, epoch_b) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(epoch_b >= needed);
        assert!(publish_saved_sessions(
            &workspace.scene,
            "ssh:studio",
            None,
            epoch_b,
            vec![saved_entry("fresh", "work", "default", 300, false, false)],
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", epoch_b));
        assert_eq!(coordinator.listing_status("ssh:studio").0, epoch_b);

        // Late/older epoch A still cannot overwrite B's entries.
        assert!(!publish_saved_sessions(
            &workspace.scene,
            "ssh:studio",
            None,
            epoch_a,
            Vec::new(),
        ));
        assert_eq!(
            workspace.scene.runtime.hosts.read().unwrap()[0]
                .saved_tmux_sessions
                .len(),
            1
        );
    }

    #[test]
    fn pre_exit_local_discovery_does_not_clear_ended_tmux_recovery() {
        let host = HostItem::ssh(
            "local",
            "Linux",
            "linux",
            crate::HostConnectionState::Ready,
            Vec::new(),
            None,
        );
        let workspace = Workspace::preview(crate::WorkspaceSnapshot::shell(
            crate::Appearance::default(),
            vec![host],
        ));
        let nav_gen = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);
        let original_identity = session::SessionIdentity::new(100, "$1", 1_700_000_000);
        *workspace.scene.ended_tmux.lock().unwrap() = Some(EndedTmuxWindow {
            host_id: "local".to_owned(),
            endpoint: "Linux".to_owned(),
            route_identity: None,
            session: "work".to_owned(),
            original_identity: original_identity.clone(),
            navigation_generation: nav_gen,
            confirmed_ended: false,
            state: None,
            phase: EndedTmuxPhase::Idle,
            min_discovery_generation: 5,
            required_listing_epoch: 0,
        });

        // Pre-exit discovery (generation 4 < 5) seeing the old session must be ignored.
        reconcile_ended_windows_after_discovery(
            &workspace.scene.runtime,
            "local",
            Some(4),
            None,
            &[("work", &original_identity)],
        );
        assert!(
            workspace.scene.ended_tmux.lock().unwrap().is_some(),
            "older discovery must not clear ended_tmux tracking"
        );

        // Post-exit discovery (generation 5 >= 5) with the session gone confirms ended.
        reconcile_ended_windows_after_discovery(
            &workspace.scene.runtime,
            "local",
            Some(5),
            None,
            &[],
        );
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded { session, .. } if session == "work"
        ));
    }

    #[test]
    fn interrupted_remote_tmux_ended_starts_fresh_listing_immediately() {
        let (workspace, refresh) = remote_saved_sessions_workspace();
        let coordinator = &workspace.scene.runtime.saved_tmux_restores;
        // Simulate reconnect's initial listing having already finished.
        let (_, earlier_epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(coordinator.commit_listing_publication("ssh:studio", earlier_epoch));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", earlier_epoch));
        let _ = refresh.take_work_names();

        let nav_gen = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);
        note_interrupted_remote_tmux_ended(
            &workspace.scene,
            "ssh:studio",
            "studio.example",
            TEST_SSH_ROUTE,
            "work",
            session::SessionIdentity::new(100, "$1", 1_700_000_000),
            nav_gen,
        );

        assert_eq!(
            refresh.take_work_names(),
            vec!["ghosthub-saved-tmux-remote"],
            "interrupted remote end must immediately start a fresh saved-session listing"
        );
        assert!(coordinator.listing_status("ssh:studio").1);
    }

    #[test]
    fn failed_attach_and_post_restore_discovery_error_offer_retry_restore_and_refresh_after_nav() {
        let (first, refresh) = remote_saved_sessions_workspace();
        let second = first.open_scene();
        let entry = saved_entry("entry-1", "work", "default", 200, false, false);
        let target = resolve_saved_target(&first.scene, "ssh:studio").expect("valid target");

        // 1. Validation failure during attach_returned_ended_tmux keeps ended_tmux
        //    and transitions to Retry Restore rather than dropping to Shell.
        seed_ended_window(
            &first,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Restoring,
        );
        let first_nav = first.scene.navigation_generation.load(Ordering::Acquire);
        attach_returned_ended_tmux(
            &first.scene,
            first_nav,
            "ssh:studio",
            "studio.example",
            "work",
        );
        assert!(matches!(
            first.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(_)),
                ..
            }
        ));

        // 2. Async attachment failure recovers an attaching window to Retry Restore
        //    while ignoring a stale navigation generation.
        seed_ended_window(
            &first,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Restoring,
        );
        first
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .phase = EndedTmuxPhase::Attaching;
        assert!(!recover_failed_ended_window_attach(
            &first.scene,
            first_nav + 1,
            "stale".to_owned()
        ));
        assert!(recover_failed_ended_window_attach(
            &first.scene,
            first_nav,
            "session vanished".to_owned()
        ));
        assert!(matches!(
            first.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "session vanished"
        ));

        // 3. When the initiating window navigates away during restore, the
        //    shared refresh still runs and a post-restore discovery failure
        //    surfaces Retry Restore on surviving waiting windows.
        seed_ended_window(
            &second,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Restoring,
        );
        {
            let mut guard = second.scene.ended_tmux.lock().unwrap();
            let ended = guard.as_mut().unwrap();
            ended.phase = EndedTmuxPhase::AwaitingRestoredDiscovery;
        }
        // Make recapture_remote_attachment_context fail by advancing the host's
        // connection generation past the restore target's captured generation.
        {
            let mut entries = first.scene.runtime.remote_hosts.lock().unwrap();
            let entry = entries.get_mut("ssh:studio").unwrap();
            entry.generation = 99;
            entry.context.as_mut().unwrap().generation = 99;
        }
        let _ = refresh.take_work_names();
        let stale_nav = first.begin_navigation();
        assert_ne!(stale_nav, first_nav);
        finish_window_restore_success(&first, &target, "ssh:studio", first_nav, &entry, &[]);
        assert_eq!(
            refresh.take_work_names(),
            vec!["ghosthub-saved-tmux-remote"],
            "navigating away must not skip shared host refreshes"
        );
        assert!(matches!(
            second.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(_)),
                ..
            }
        ));
    }

    #[test]
    fn local_discovery_failure_and_timeout_fail_waiting_windows_and_ignore_superseded() {
        let host = HostItem::ssh(
            "local",
            "Linux",
            "linux",
            crate::HostConnectionState::Ready,
            Vec::new(),
            None,
        );
        let workspace = Workspace::preview(crate::WorkspaceSnapshot::shell(
            crate::Appearance::default(),
            vec![host],
        ));
        seed_ended_window(
            &workspace,
            "local",
            "Linux",
            "work",
            SavedTmuxWindowRestore::Restoring,
        );
        {
            let mut guard = workspace.scene.ended_tmux.lock().unwrap();
            let ended = guard.as_mut().unwrap();
            ended.phase = EndedTmuxPhase::AwaitingRestoredDiscovery;
            ended.min_discovery_generation = 5;
        }
        workspace
            .scene
            .runtime
            .refresh_generation
            .store(4, Ordering::Release);

        // Discovery generation below min_discovery_generation is ignored even
        // when refresh_generation == discovery_generation (not superseded).
        reconcile_local_discovery_failure(&workspace.scene, 4, "stale failure");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Restoring),
                ..
            }
        ));

        // Superseded failure (refresh_generation > discovery_generation) is ignored.
        workspace
            .scene
            .runtime
            .refresh_generation
            .store(6, Ordering::Release);
        reconcile_local_discovery_failure(&workspace.scene, 5, "superseded failure");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Restoring),
                ..
            }
        ));

        // Current-generation timeout via expire_refresh fails the waiting window.
        let cancellation = CancellationToken::new();
        assert!(scene::expire_refresh(&workspace.scene, 6, &cancellation));
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg.contains("timed out")
        ));
    }

    #[test]
    fn unconfirmed_remote_exit_check_failure_surfaces_retry_and_repeats_discovery() {
        let (workspace, refresh) = remote_saved_sessions_workspace();
        let nav_gen = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);
        let original_identity = session::SessionIdentity::new(100, "$1", 1_700_000_000);
        // Drop current remote context so spawn_remote_inventory_check fails immediately.
        let saved_context = workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .get_mut("ssh:studio")
            .unwrap()
            .context
            .take();

        *workspace.scene.ended_tmux.lock().unwrap() = Some(EndedTmuxWindow {
            host_id: "ssh:studio".to_owned(),
            endpoint: "studio.example".to_owned(),
            route_identity: Some(TEST_SSH_ROUTE.to_owned()),
            session: "work".to_owned(),
            original_identity: original_identity.clone(),
            navigation_generation: nav_gen,
            confirmed_ended: false,
            state: None,
            phase: EndedTmuxPhase::Idle,
            min_discovery_generation: workspace
                .scene
                .runtime
                .saved_tmux_restores
                .next_remote_discovery_generation(),
            required_listing_epoch: 0,
        });
        spawn_remote_inventory_check(&workspace.scene, "ssh:studio", nav_gen);
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "The SSH host is not connected."
        ));
        assert!(
            workspace.reopen_ended_tmux_session().is_err(),
            "Reopen must never be allowed before ending is confirmed"
        );

        // Reconnect restores context; Retry Restore repeats discovery with
        // original_identity preserved and confirmed_ended still false.
        workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .get_mut("ssh:studio")
            .unwrap()
            .context = saved_context;
        let _ = refresh.take_work_names();
        workspace.retry_ended_tmux_saved_restore().unwrap();
        assert_eq!(
            refresh.take_work_names(),
            vec!["ghosthub-ended-tmux-remote-check"]
        );
        let min_gen = {
            let guard = workspace.scene.ended_tmux.lock().unwrap();
            let ended = guard.as_ref().unwrap();
            assert!(!ended.confirmed_ended);
            assert_eq!(ended.original_identity, original_identity);
            ended.min_discovery_generation
        };
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Checking),
                ..
            }
        ));

        // If fresh discovery shows the original session still live, recovery
        // clears and the window leaves SessionEnded.
        reconcile_ended_windows_after_discovery(
            &workspace.scene.runtime,
            "ssh:studio",
            Some(min_gen),
            Some(("studio.example", TEST_SSH_ROUTE)),
            &[("work", &original_identity)],
        );
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_none());
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::Shell
        ));
    }

    #[test]
    fn unconfirmed_attach_keeps_recovery_until_confirmed_and_stale_remote_discovery_is_rejected() {
        let (workspace, _refresh) = remote_saved_sessions_workspace();
        let coordinator = &workspace.scene.runtime.saved_tmux_restores;
        let nav_gen = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);
        let original_identity = session::SessionIdentity::new(100, "$1", 1_700_000_000);

        // Pre-exit remote discovery started before client exit.
        let before_exit_gen = coordinator.begin_remote_discovery();
        let min_gen = coordinator.next_remote_discovery_generation();
        assert!(min_gen > before_exit_gen);

        *workspace.scene.ended_tmux.lock().unwrap() = Some(EndedTmuxWindow {
            host_id: "ssh:studio".to_owned(),
            endpoint: "studio.example".to_owned(),
            route_identity: Some(TEST_SSH_ROUTE.to_owned()),
            session: "work".to_owned(),
            original_identity: original_identity.clone(),
            navigation_generation: nav_gen,
            confirmed_ended: false,
            state: None,
            phase: EndedTmuxPhase::Idle,
            min_discovery_generation: min_gen,
            required_listing_epoch: 0,
        });

        // Neither an untagged (None) nor a pre-exit remote snapshot clears recovery.
        reconcile_ended_windows_after_discovery(
            &workspace.scene.runtime,
            "ssh:studio",
            None,
            Some(("studio.example", TEST_SSH_ROUTE)),
            &[("work", &original_identity)],
        );
        reconcile_ended_windows_after_discovery(
            &workspace.scene.runtime,
            "ssh:studio",
            Some(before_exit_gen),
            Some(("studio.example", TEST_SSH_ROUTE)),
            &[("work", &original_identity)],
        );
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_some());

        // Post-exit remote discovery is accepted; older discovery is rejected as superseded.
        let after_exit_gen = coordinator.begin_remote_discovery();
        assert!(coordinator.accept_remote_discovery("ssh:studio", Some(after_exit_gen)));
        assert!(!coordinator.accept_remote_discovery("ssh:studio", Some(before_exit_gen)));
        assert!(coordinator.is_remote_discovery_superseded("ssh:studio", before_exit_gen));

        // Publishing a matching remote worker without an attachment receipt
        // must keep ended_tmux armed in Attaching until confirm_ended_window_attached.
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Restoring,
        );
        workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .phase = EndedTmuxPhase::Attaching;
        let lease = workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .get("ssh:studio")
            .unwrap()
            .context
            .as_ref()
            .unwrap()
            .snapshot
            .lease()
            .clone();
        let worker = test_keepalive_worker("work", original_identity.clone());
        let published = scene::publish_remote_worker(
            &workspace.scene,
            worker,
            crate::RemotePresentationKey {
                host_id: "ssh:studio".to_owned(),
                endpoint: "studio.example".to_owned(),
                route_identity: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .to_owned(),
                lease_generation: 7,
                session_identity: crate::RemoteSessionIdentity::Tmux(original_identity),
            },
            &SessionSelection::new("ssh:studio", "studio.example", "work"),
            lease,
            45,
            crate::AttachTerm::Xterm256Color,
            None,
            None,
            None,
        );
        assert!(published.is_ok(), "publish unconfirmed remote worker");
        assert!(
            is_attaching_ended_window(&workspace.scene, nav_gen, "ssh:studio", "work"),
            "unconfirmed remote worker publication must preserve Attaching recovery"
        );
        confirm_ended_window_attached(&workspace.scene, nav_gen);
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_none());
        workspace.detach();
    }

    fn test_keepalive_worker(
        session_name: &str,
        identity: session::SessionIdentity,
    ) -> terminal::TerminalWorker {
        #[cfg(windows)]
        let (program, args) = ("cmd.exe", vec!["/d", "/q", "/k"]);
        #[cfg(not(windows))]
        let (program, args) = ("/bin/sh", vec!["-c", "sleep 30"]);
        let plan = session::AttachPlan::attach_only(
            program,
            args.into_iter().map(std::ffi::OsString::from).collect(),
            session_name,
            identity,
        );
        terminal::TerminalWorker::attach(&plan, surface::GridSize::new(40, 4).expect("valid grid"))
            .expect("spawn test worker")
    }

    struct FailingRefreshRuntime;

    impl crate::RefreshRuntime for FailingRefreshRuntime {
        fn spawn(&self, _name: &str, _task: crate::RefreshTask) -> std::io::Result<()> {
            Err(std::io::Error::other("worker pool unavailable"))
        }

        fn spawn_after(
            &self,
            _name: &str,
            _delay: Duration,
            _cancellation: CancellationToken,
            _task: crate::RefreshTask,
        ) -> std::io::Result<()> {
            Err(std::io::Error::other("timer unavailable"))
        }

        fn start_pump(
            &self,
            _name: &str,
            _interval: Duration,
            _tick: crate::PumpTask,
        ) -> std::io::Result<()> {
            Err(std::io::Error::other("pump unavailable"))
        }
    }

    #[test]
    fn local_retry_after_failed_exit_check_and_unavailable_host_restarts_discovery_without_deadlock()
     {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let bundle =
            host::KwtBundle::new("a".repeat(40), "b".repeat(64), [1_u8]).expect("valid bundle");
        let local_config = host::LocalConfig::configured(None, "/usr/bin/tmux", None)
            .expect("valid local config")
            .with_kwt_bundle(bundle);
        let (mut runtime, _) = Workspace::application_runtime(
            crate::TerminalAppearance::default(),
            Some(crate::LocalHostSpec::native(local_config)),
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        runtime.hosts.get_mut().unwrap().push(HostItem::ssh(
            "local",
            "Linux",
            "linux",
            crate::HostConnectionState::Unavailable,
            Vec::new(),
            None,
        ));
        let workspace = Workspace {
            scene: crate::attach_scene(
                Arc::new(runtime),
                WorkspaceContent::Shell,
                Some("local".to_owned()),
                None,
            ),
        };
        let nav_gen = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);

        // 1. Retrying a failed unconfirmed local exit check must not deadlock
        //    on the navigation lock and must schedule local discovery.
        *workspace.scene.ended_tmux.lock().unwrap() = Some(EndedTmuxWindow {
            host_id: "local".to_owned(),
            endpoint: "Linux".to_owned(),
            route_identity: None,
            session: "work".to_owned(),
            original_identity: session::SessionIdentity::new(100, "$1", 1_700_000_000),
            navigation_generation: nav_gen,
            confirmed_ended: false,
            state: Some(SavedTmuxWindowRestore::Failed("refresh failed".to_owned())),
            phase: EndedTmuxPhase::Idle,
            min_discovery_generation: 1,
            required_listing_epoch: 0,
        });
        workspace.retry_ended_tmux_saved_restore().unwrap();
        assert!(
            refresh
                .take_work_names()
                .iter()
                .any(|name| name == "ghosthub-local-discovery"),
            "retry on unconfirmed local failure must schedule local discovery"
        );

        // 2. Retrying a confirmed-ended local failure while the local host is
        //    Unavailable must also schedule local discovery, and once discovery
        //    completes without the session live, request a fresh saved listing.
        seed_ended_window(
            &workspace,
            "local",
            "Linux",
            "work",
            SavedTmuxWindowRestore::Failed("Local host refresh timed out".to_owned()),
        );
        workspace.retry_ended_tmux_saved_restore().unwrap();
        assert!(
            refresh
                .take_work_names()
                .iter()
                .any(|name| name == "ghosthub-local-discovery"),
            "retry while local host is Unavailable must restart local discovery"
        );
        let min_gen = workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .min_discovery_generation;
        assert!(min_gen > 0);
        let action =
            reconcile_scene_after_discovery(&workspace.scene, "local", Some(min_gen), None, &[]);
        assert!(matches!(action, Some(DiscoveryAction::RefreshSaved { .. })));
    }

    #[test]
    fn passive_discovery_leaves_failed_confirmed_ended_window_unchanged() {
        let (workspace, _refresh) = remote_saved_sessions_workspace();
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Failed("attach failed".to_owned()),
        );
        workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .phase = EndedTmuxPhase::Idle;
        let restored_id = session::SessionIdentity::new(200, "$2", 1_700_000_100);
        let action = reconcile_scene_after_discovery(
            &workspace.scene,
            "ssh:studio",
            Some(1),
            Some(("studio.example", TEST_SSH_ROUTE)),
            &[("work", &restored_id)],
        );
        assert!(
            action.is_none(),
            "passive discovery must not auto-attach a Failed confirmed-ended window"
        );
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "attach failed"
        ));
    }

    #[test]
    fn listing_spawn_failure_records_error_and_surfaces_retry_restore() {
        let bundle =
            host::KwtBundle::new("a".repeat(40), "b".repeat(64), [1_u8]).expect("valid bundle");
        let (mut runtime, _) = Workspace::application_runtime(
            crate::TerminalAppearance::default(),
            None,
            Arc::new(crate::SystemLocalDiscovery::new()),
            Arc::new(FailingRefreshRuntime),
        );
        runtime.remote_kwt_bundles = vec![(host::RemoteKwtTarget::LinuxAmd64, bundle)];
        let config = host::RemoteTmuxConfig::new(
            "ssh:studio",
            "Studio",
            host::SshTarget::new("studio.example", None, None).expect("valid target"),
            "/usr/bin/tmux",
            None,
        )
        .expect("valid remote host");
        let host = crate::tests::remote_host_fixture(&config);
        let snapshot = host::RemoteTmuxSnapshot::test_fixture(
            "studio.example",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            7,
            Vec::new(),
            host::HerdrInventory::Unavailable,
            host::ZellijInventory::Unavailable,
        );
        runtime.remote_hosts.get_mut().unwrap().insert(
            config.id().to_owned(),
            crate::RemoteEntry {
                reconnect: crate::remote_recovery::retry::Retry::default(),
                kwt: crate::remote_kwt::State::default(),
                rex_refresh: None,
                config: config.clone(),
                native_host: Some(host.clone()),
                context: Some(crate::RemoteHostContext {
                    generation: 7,
                    host,
                    snapshot,
                }),
                cancellation: None,
                constructive_cancellation: None,
                attachment_attempts: Vec::new(),
                renames: Vec::new(),
                session_recoveries: Vec::new(),
                generation: 7,
            },
        );
        runtime.hosts.get_mut().unwrap().push(HostItem::ssh(
            config.id(),
            config.name(),
            config.endpoint(),
            crate::HostConnectionState::Ready,
            Vec::new(),
            None,
        ));
        let workspace = Workspace {
            scene: crate::attach_scene(
                Arc::new(runtime),
                WorkspaceContent::Shell,
                Some(config.id().to_owned()),
                None,
            ),
        };
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .phase = EndedTmuxPhase::Idle;

        refresh_remote(&workspace.scene, "ssh:studio");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg.contains("worker pool unavailable")
        ));
    }

    #[test]
    fn grouped_window_restore_spawns_once_and_shares_failure_with_late_joiner() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_hook = Arc::clone(&calls);
        let (first, refresh) = remote_saved_sessions_workspace();
        install_test_restore_runner(&first, move |_host_id, _ids, _continuing| {
            calls_hook.fetch_add(1, Ordering::SeqCst);
            Err("kwt restore failed".to_owned())
        });
        let second = first.open_scene();
        let entry = saved_entry("entry-1", "work", "default", 200, false, false);
        let coordinator = &first.scene.runtime.saved_tmux_restores;
        let (_, epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(publish_saved_sessions(
            &first.scene,
            "ssh:studio",
            None,
            epoch,
            vec![entry.clone()],
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", epoch));

        for workspace in [&first, &second] {
            seed_ended_window(
                workspace,
                "ssh:studio",
                "studio.example",
                "work",
                SavedTmuxWindowRestore::Checking,
            );
            let mut guard = workspace.scene.ended_tmux.lock().unwrap();
            let ended = guard.as_mut().unwrap();
            ended.phase = EndedTmuxPhase::Idle;
            ended.required_listing_epoch = epoch;
        }
        let _ = refresh.take_work_names();

        // Both waiting windows group into ONE restore task and pre-claim the
        // shared flight before the worker even executes.
        reconcile_ended_windows_after_listing(&first.scene.runtime, "ssh:studio");
        assert_eq!(
            refresh.take_work_names(),
            vec!["ghosthub-window-saved-tmux-restore"],
            "two waiting windows for one saved copy must schedule a single restore task"
        );
        assert!(
            coordinator.is_restoring("ssh:studio", "entry-1"),
            "shared restore flight must be claimed before background work starts"
        );

        // Execute the actual queued restore task; the injected restore failure
        // must transition BOTH original windows out of Restoring to Failed and
        // record the failure atomically when releasing ownership.
        refresh.run_next_work();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!coordinator.is_restoring("ssh:studio", "entry-1"));
        for workspace in [&first, &second] {
            assert!(matches!(
                workspace.snapshot().content(),
                WorkspaceContent::SessionEnded {
                    saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                    ..
                } if msg == "kwt restore failed"
            ));
        }

        let _ = refresh.take_work_names();
        let _ = coordinator.end_refresh("ssh:studio");
        // A later background listing with the same saved copy must NOT erase
        // the recorded failure.
        let (_, bg_epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(publish_saved_sessions(
            &first.scene,
            "ssh:studio",
            None,
            bg_epoch,
            vec![entry],
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", bg_epoch));

        let third = first.open_scene();
        seed_ended_window(
            &third,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        {
            let mut guard = third.scene.ended_tmux.lock().unwrap();
            let ended = guard.as_mut().unwrap();
            ended.phase = EndedTmuxPhase::Idle;
            ended.required_listing_epoch = bg_epoch;
        }
        reconcile_ended_windows_after_listing(&first.scene.runtime, "ssh:studio");
        assert!(
            refresh.take_work_names().is_empty(),
            "late-joining window seeing the same failed saved copy must not spawn a duplicate restore"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            third.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "kwt restore failed"
        ));
    }

    #[test]
    fn restored_session_identity_rejects_unrelated_replacement_with_same_name() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        let restored_id = session::SessionIdentity::new(200, "$2", 1_700_000_200);
        let unrelated_id = session::SessionIdentity::new(300, "$3", 1_700_000_300);

        coordinator.record_restored_session_name("local", "work", 5);
        // A pre-restore discovery (gen 4 < 5) that does not list "work" must
        // not discard the pending restored name.
        coordinator.observe_live_sessions("local", Some(4), &[]);
        assert!(coordinator.has_restored_session_name("local", "work"));

        coordinator.observe_live_sessions("local", Some(5), &[("work", &restored_id)]);
        assert!(coordinator.was_session_restored("local", "work", &restored_id));
        assert!(!coordinator.was_session_restored("local", "work", &unrelated_id));

        // Once the restored session is replaced by an unrelated session with
        // the same name, the old restored identity is evicted.
        coordinator.observe_live_sessions("local", Some(6), &[("work", &unrelated_id)]);
        assert!(!coordinator.was_session_restored("local", "work", &unrelated_id));
        assert!(!coordinator.was_session_restored("local", "work", &restored_id));

        // If a restored session dies before discovery ever sees it, the first
        // post-restore discovery confirming absence must discard the pending
        // name so a later unrelated replacement cannot inherit restored status.
        coordinator.record_restored_session_name("local", "gone", 10);
        coordinator.observe_live_sessions("local", Some(10), &[]);
        assert!(!coordinator.has_restored_session_name("local", "gone"));
        coordinator.observe_live_sessions("local", Some(11), &[("gone", &unrelated_id)]);
        assert!(!coordinator.was_session_restored("local", "gone", &unrelated_id));
    }

    fn local_saved_sessions_workspace(
        sessions: Vec<crate::SessionItem>,
    ) -> (Workspace, Arc<crate::tests::ManualRefreshRuntime>) {
        let refresh = Arc::new(crate::tests::ManualRefreshRuntime::default());
        let bundle =
            host::KwtBundle::new("a".repeat(40), "b".repeat(64), [1_u8]).expect("valid bundle");
        let local_config = host::LocalConfig::configured(None, "/usr/bin/tmux", None)
            .expect("valid local config")
            .with_kwt_bundle(bundle);
        let (mut runtime, _) = Workspace::application_runtime(
            crate::TerminalAppearance::default(),
            Some(crate::LocalHostSpec::native(local_config.clone())),
            Arc::new(crate::SystemLocalDiscovery::new()),
            refresh.clone(),
        );
        *runtime.host.get_mut().expect("published host") = Some(crate::Published::new(
            crate::HostContext {
                host: host::LocalHost::with_executable(
                    local_config,
                    Arc::new(host::StdCommandRunner),
                    host::LocalExecutable::Native,
                ),
                snapshot: host::HostSnapshot::test_fixture("Linux", "boot-id", 1, Vec::new()),
            },
            1,
        ));
        let hosts = runtime.hosts.get_mut().expect("hosts");
        hosts.clear();
        hosts.push(HostItem::ssh(
            "local",
            "Linux",
            "Linux",
            crate::HostConnectionState::Ready,
            sessions,
            None,
        ));
        let workspace = Workspace {
            scene: crate::attach_scene(
                Arc::new(runtime),
                WorkspaceContent::Shell,
                Some("local".to_owned()),
                None,
            ),
        };
        (workspace, refresh)
    }

    #[test]
    fn local_retry_waits_for_fresh_discovery_before_listing_reconciles_stale_sessions() {
        let stale_session = crate::SessionItem::from_discovered(&session::DiscoveredSession::new(
            "work",
            session::SessionIdentity::new(100, "$1", 1_700_000_000),
            0,
        ));
        let (workspace, refresh) = local_saved_sessions_workspace(vec![stale_session]);
        seed_ended_window(
            &workspace,
            "local",
            "Linux",
            "work",
            SavedTmuxWindowRestore::Failed("previous restore failed".to_owned()),
        );
        workspace.retry_ended_tmux_saved_restore().unwrap();
        let (min_discovery, required_epoch) = {
            let guard = workspace.scene.ended_tmux.lock().unwrap();
            let ended = guard.as_ref().unwrap();
            (ended.min_discovery_generation, ended.required_listing_epoch)
        };
        assert!(min_discovery > 0);
        let _ = refresh.take_work_names();

        // A saved-copy listing started alongside local refresh finishing BEFORE
        // running-session discovery must NOT attach using stale "work" inventory
        // or fail the window.
        let coordinator = &workspace.scene.runtime.saved_tmux_restores;
        let listing_epoch = coordinator
            .state
            .lock()
            .unwrap()
            .refreshes_in_flight
            .get("local")
            .expect("refresh_locked starts a local saved-session listing")
            .started_epoch;
        assert!(listing_epoch >= required_epoch);
        assert!(publish_saved_sessions(
            &workspace.scene,
            "local",
            None,
            listing_epoch,
            Vec::new(),
        ));
        assert!(!coordinator.end_refresh_if_current("local", listing_epoch));
        reconcile_ended_windows_after_listing(&workspace.scene.runtime, "local");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Checking),
                ..
            }
        ));

        // Once fresh running-session discovery finishes confirming "work" is
        // gone, min_discovery_generation clears and a fresh listing proceeds.
        workspace
            .scene
            .runtime
            .hosts
            .write()
            .unwrap()
            .iter_mut()
            .find(|host| host.id() == "local")
            .unwrap()
            .sessions
            .clear();
        reconcile_ended_windows_after_discovery(
            &workspace.scene.runtime,
            "local",
            Some(min_discovery),
            None,
            &[],
        );
        assert_eq!(
            workspace
                .scene
                .ended_tmux
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .min_discovery_generation,
            0
        );
        assert_eq!(refresh.take_work_names(), vec!["ghosthub-saved-tmux-local"]);
    }

    fn redirected_remote_snapshot() -> host::RemoteTmuxSnapshot {
        host::RemoteTmuxSnapshot::test_fixture(
            "studio.example",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            8,
            Vec::new(),
            host::HerdrInventory::Unavailable,
            host::ZellijInventory::Unavailable,
        )
    }

    #[test]
    fn redirected_ssh_route_aborts_ended_window_discovery_and_listing() {
        let (workspace, refresh) = remote_saved_sessions_workspace();
        let redirected_snapshot = redirected_remote_snapshot();

        // 1. Discovery arriving from a redirected SSH route aborts ended-window recovery.
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        reconcile_remote_discovery(
            &workspace.scene,
            "ssh:studio",
            Some(1),
            &redirected_snapshot,
        );
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_none());
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::Shell
        ));
        assert!(workspace.drain_events().0.into_iter().any(|event| matches!(
            event,
            WorkspaceEvent::Error(msg) if msg == SSH_ROUTE_CHANGED_MESSAGE
        )));

        // 2. Saved-copy listing must NOT restore a same-named session on the new machine.
        workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .get_mut("ssh:studio")
            .unwrap()
            .context
            .as_mut()
            .unwrap()
            .snapshot = redirected_snapshot;
        let coordinator = &workspace.scene.runtime.saved_tmux_restores;
        let (_, epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        let entry = saved_entry("entry-1", "work", "default", 200, false, false);
        assert!(publish_saved_sessions(
            &workspace.scene,
            "ssh:studio",
            None,
            epoch,
            vec![entry],
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", epoch));
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        if let Some(ended) = workspace.scene.ended_tmux.lock().unwrap().as_mut() {
            ended.phase = EndedTmuxPhase::Idle;
            ended.required_listing_epoch = epoch;
        }
        let _ = refresh.take_work_names();
        reconcile_ended_windows_after_listing(&workspace.scene.runtime, "ssh:studio");
        assert!(refresh.take_work_names().is_empty());
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_none());
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::Shell
        ));
    }

    #[test]
    fn redirected_ssh_route_refuses_retry_and_reopen() {
        let (workspace, _refresh) = remote_saved_sessions_workspace();
        workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .get_mut("ssh:studio")
            .unwrap()
            .context
            .as_mut()
            .unwrap()
            .snapshot = redirected_remote_snapshot();

        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Failed("earlier failure".to_owned()),
        );
        assert_eq!(
            workspace
                .retry_ended_tmux_saved_restore()
                .expect_err("retry on redirected SSH route must fail")
                .to_string(),
            SSH_ROUTE_CHANGED_MESSAGE
        );
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_none());

        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .state = None;
        assert_eq!(
            workspace
                .reopen_ended_tmux_session()
                .expect_err("reopen on redirected SSH route must fail")
                .to_string(),
            SSH_ROUTE_CHANGED_MESSAGE
        );
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_none());
    }

    #[test]
    fn remote_retry_on_disconnected_host_surfaces_actionable_error_without_stalling() {
        let (workspace, _refresh) = remote_saved_sessions_workspace();
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Failed("previous restore failed".to_owned()),
        );
        workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .get_mut("ssh:studio")
            .unwrap()
            .context
            .take();

        workspace.retry_ended_tmux_saved_restore().unwrap();
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "The SSH host is not connected."
        ));
    }

    #[test]
    fn fail_refresh_spawn_surfaces_error_even_when_fresh_lookup_arrived() {
        let (workspace, _refresh) = remote_saved_sessions_workspace();
        let coordinator = &workspace.scene.runtime.saved_tmux_restores;
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .phase = EndedTmuxPhase::Idle;

        let (_, started_epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        // A second lookup arrives before spawn fails, setting listing.again = true.
        let _ = coordinator.request_fresh_listing_epoch("ssh:studio");
        assert!(coordinator.fail_refresh_spawn(
            "ssh:studio",
            started_epoch,
            "Could not check saved tmux sessions: pool full".to_owned(),
        ));
        reconcile_ended_windows_after_listing(&workspace.scene.runtime, "ssh:studio");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg.contains("pool full")
        ));
    }

    #[test]
    fn reopen_preserves_ended_window_while_disconnected_and_rejects_redirected_route() {
        let (workspace, _refresh) = remote_saved_sessions_workspace();
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .state = None;

        // Disconnected SSH host refuses Reopen without discarding ended_tmux so
        // reconnecting to the original destination still permits Reopen.
        let saved_context = workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .get_mut("ssh:studio")
            .unwrap()
            .context
            .take();
        let err = workspace
            .reopen_ended_tmux_session()
            .expect_err("disconnected SSH host must fail Reopen");
        assert_eq!(
            err.to_string(),
            "Connect this SSH host before creating a session"
        );
        assert!(
            workspace.scene.ended_tmux.lock().unwrap().is_some(),
            "temporary disconnect must preserve ended_tmux for the original destination"
        );

        // Restoring the original destination keeps the route valid; redirecting it aborts.
        let mut redirected = saved_context.expect("saved context");
        redirected.snapshot = redirected_remote_snapshot();
        workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .get_mut("ssh:studio")
            .unwrap()
            .context = Some(redirected);
        let err = workspace
            .reopen_ended_tmux_session()
            .expect_err("redirected SSH route must abort Reopen");
        assert_eq!(err.to_string(), SSH_ROUTE_CHANGED_MESSAGE);
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_none());
    }

    #[test]
    fn remote_disconnect_fails_checking_window_unless_replacement_connection_is_active() {
        let (workspace, _refresh) = remote_saved_sessions_workspace();
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .phase = EndedTmuxPhase::Idle;

        // Drop the active context while a replacement connection is underway:
        // recovery must stay on Checking rather than failing prematurely.
        {
            let mut entries = workspace.scene.runtime.remote_hosts.lock().unwrap();
            let entry = entries.get_mut("ssh:studio").unwrap();
            entry.context.take();
            entry.cancellation = Some(CancellationToken::new());
        }
        refresh_remote(&workspace.scene, "ssh:studio");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Checking),
                ..
            }
        ));

        // Once the replacement connection is gone and the host is disconnected,
        // waiting windows transition to Failed with Retry Restore.
        workspace
            .scene
            .runtime
            .remote_hosts
            .lock()
            .unwrap()
            .get_mut("ssh:studio")
            .unwrap()
            .cancellation = None;
        refresh_remote(&workspace.scene, "ssh:studio");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "The SSH host is not connected."
        ));
    }

    #[test]
    fn delayed_shared_restore_joiner_does_not_reinsert_error_cleared_by_retry() {
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let entered_hook = Arc::clone(&entered);
        let release_hook = Arc::clone(&release);
        let (first, refresh) = remote_saved_sessions_workspace();
        install_test_restore_runner(&first, move |_host_id, _ids, _continuing| {
            entered_hook.wait();
            release_hook.wait();
            Err("pane command missing".to_owned())
        });
        let second = first.open_scene();
        let entry = saved_entry("entry-1", "work", "default", 200, false, false);
        let coordinator = &first.scene.runtime.saved_tmux_restores;
        let (_, epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(publish_saved_sessions(
            &first.scene,
            "ssh:studio",
            None,
            epoch,
            vec![entry.clone()],
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", epoch));

        seed_ended_window(
            &first,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        if let Some(ended) = first.scene.ended_tmux.lock().unwrap().as_mut() {
            ended.phase = EndedTmuxPhase::Idle;
            ended.required_listing_epoch = epoch;
        }
        let _ = refresh.take_work_names();
        reconcile_ended_windows_after_listing(&first.scene.runtime, "ssh:studio");
        let owner_task = refresh.work.lock().unwrap().pop_front().unwrap();

        let joiner_task = thread::scope(|scope| {
            let owner_thread = scope.spawn(owner_task);
            entered.wait();

            seed_ended_window(
                &second,
                "ssh:studio",
                "studio.example",
                "work",
                SavedTmuxWindowRestore::Checking,
            );
            if let Some(ended) = second.scene.ended_tmux.lock().unwrap().as_mut() {
                ended.phase = EndedTmuxPhase::Idle;
                ended.required_listing_epoch = epoch;
            }
            reconcile_ended_windows_after_listing(&first.scene.runtime, "ssh:studio");
            let joiner_task = refresh.work.lock().unwrap().pop_front().unwrap();

            // Owner finishes and marks first window Failed while joiner has not
            // executed yet.
            release.wait();
            owner_thread.join().unwrap();
            joiner_task
        });

        assert!(
            coordinator
                .failed_window_restore("ssh:studio", &entry.id, entry.saved_at)
                .is_some()
        );
        // User clicks Retry Restore on the first window, clearing failed_window_restores.
        first.retry_ended_tmux_saved_restore().unwrap();
        assert!(
            coordinator
                .failed_window_restore("ssh:studio", &entry.id, entry.saved_at)
                .is_none()
        );

        // Delayed joiner now runs; it marks the second window Failed without
        // writing the old failure back into failed_window_restores.
        joiner_task();
        assert!(
            coordinator
                .failed_window_restore("ssh:studio", &entry.id, entry.saved_at)
                .is_none(),
            "delayed joiner completion must not resurrect a failure cleared by Retry Restore"
        );
        assert!(matches!(
            second.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "pane command missing"
        ));
    }

    #[test]
    fn failed_sidebar_restore_records_failure_atomically_for_ended_windows() {
        let (workspace, refresh) = remote_saved_sessions_workspace();
        let coordinator = &workspace.scene.runtime.saved_tmux_restores;
        let entry = saved_entry("entry-1", "work", "default", 200, false, false);
        let (_, epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(publish_saved_sessions(
            &workspace.scene,
            "ssh:studio",
            None,
            epoch,
            vec![entry.clone()],
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", epoch));

        // Sidebar restore fails for entry-1 (saved_at 200).
        let err = coordinator
            .restore_with_timestamps(
                "ssh:studio",
                &[RestoreClaimEntry {
                    entry_id: entry.id.clone(),
                    session: entry.session.clone(),
                    saved_at: Some(entry.saved_at),
                }],
                false,
                || {},
                |_| Err("sidebar kwt failed".to_owned()),
            )
            .expect_err("sidebar restore failure propagates");
        assert_eq!(err, "sidebar kwt failed");

        // An ended window finishing saved-copy lookup must see the recorded
        // failure and offer Retry Restore instead of repeating kwt automatically.
        seed_ended_window(
            &workspace,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        if let Some(ended) = workspace.scene.ended_tmux.lock().unwrap().as_mut() {
            ended.phase = EndedTmuxPhase::Idle;
            ended.required_listing_epoch = epoch;
        }
        let _ = refresh.take_work_names();
        reconcile_ended_windows_after_listing(&workspace.scene.runtime, "ssh:studio");
        assert!(
            refresh.take_work_names().is_empty(),
            "ended window must not auto-retry a copy whose sidebar restore just failed"
        );
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "sidebar kwt failed"
        ));

        // An explicit sidebar retry is still permitted without clearing window state first.
        let calls = AtomicUsize::new(0);
        let _ = coordinator.restore_with_timestamps(
            "ssh:studio",
            &[RestoreClaimEntry {
                entry_id: entry.id.clone(),
                session: entry.session.clone(),
                saved_at: Some(entry.saved_at),
            }],
            false,
            || {},
            |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(TmuxRestoreReport {
                    entries: vec![restored(&entry.id)],
                })
            },
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            coordinator
                .failed_window_restore("ssh:studio", &entry.id, entry.saved_at)
                .is_none()
        );
    }

    struct ControlledLocalAttachRunner {
        entered: Arc<Barrier>,
        release: Arc<Barrier>,
        signaled: std::sync::atomic::AtomicBool,
        invocations: Mutex<Vec<String>>,
    }

    impl host::CommandRunner for ControlledLocalAttachRunner {
        fn run(
            &self,
            program: &std::ffi::OsStr,
            args: &[std::ffi::OsString],
            _cancellation: &CancellationToken,
            _timeout: std::time::Duration,
        ) -> std::io::Result<host::CommandOutput> {
            let mut command = vec![program.to_string_lossy().into_owned()];
            command.extend(args.iter().map(|arg| arg.to_string_lossy().into_owned()));
            self.invocations.lock().unwrap().push(command.join(" "));
            if !self.signaled.swap(true, Ordering::AcqRel) {
                self.entered.wait();
                self.release.wait();
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "controlled attach reached local host",
            ))
        }
    }

    impl ControlledLocalAttachRunner {
        fn new() -> (Arc<Self>, Arc<Barrier>, Arc<Barrier>) {
            let entered = Arc::new(Barrier::new(2));
            let release = Arc::new(Barrier::new(2));
            let runner = Arc::new(Self {
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
                signaled: std::sync::atomic::AtomicBool::new(false),
                invocations: Mutex::new(Vec::new()),
            });
            (runner, entered, release)
        }
    }

    #[test]
    fn local_ended_recovery_attach_and_reopen_ignore_other_selected_sidebar_host() {
        let live_work = session::DiscoveredSession::new(
            "work",
            session::SessionIdentity::new(200, "$2", 1_700_000_200),
            0,
        );
        let (workspace, _refresh) =
            local_saved_sessions_workspace(vec![crate::SessionItem::from_discovered(&live_work)]);
        let (runner, entered, release) = ControlledLocalAttachRunner::new();
        *workspace.scene.runtime.host.lock().unwrap() = Some(crate::Published::new(
            crate::HostContext {
                host: host::LocalHost::with_executable(
                    host::LocalConfig::configured(None, "/usr/bin/tmux", None).unwrap(),
                    Arc::clone(&runner) as crate::SharedCommandRunner,
                    host::LocalExecutable::Native,
                ),
                snapshot: host::HostSnapshot::test_fixture("Linux", "boot-id", 1, vec![live_work]),
            },
            1,
        ));
        *workspace.scene.selected_host.write().unwrap() = Some("ssh:studio".to_owned());

        let selection = SessionSelection::new("local", "Linux", "work");
        assert_eq!(
            crate::capture_attach_request(&workspace.scene, &selection)
                .err()
                .expect("normal attach still requires selected host")
                .to_string(),
            "host is not selected"
        );
        let wrong_endpoint = SessionSelection::new("local", "OtherEndpoint", "work");
        assert!(
            crate::scene::capture_attach_request_with_host_check(
                &workspace.scene,
                &wrong_endpoint,
                false,
            )
            .is_err()
        );

        seed_ended_window(
            &workspace,
            "local",
            "Linux",
            "work",
            SavedTmuxWindowRestore::Restoring,
        );
        let nav_gen = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);
        attach_returned_ended_tmux(&workspace.scene, nav_gen, "local", "Linux", "work");
        entered.wait();
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::Attaching { host_id, endpoint, session, .. }
                if host_id == "local" && endpoint == "Linux" && session == "work"
        ));
        assert_eq!(
            workspace.scene.selected_host.read().unwrap().as_deref(),
            Some("ssh:studio"),
        );
        assert!(
            !runner.invocations.lock().unwrap().is_empty(),
            "recovery attach must invoke the recorded local host's command runner"
        );
        release.wait();
        drop(workspace.scene.runtime.session_operations.lock().unwrap());
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg.contains("controlled attach reached local host")
        ));

        seed_ended_window(
            &workspace,
            "local",
            "Linux",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        workspace
            .scene
            .ended_tmux
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .state = None;
        let reopen_err = workspace
            .reopen_ended_tmux_session()
            .expect_err("existing session name rejects create without spawning");
        assert_ne!(reopen_err.to_string(), "host is not selected");
        assert!(
            reopen_err.to_string().contains("already exists"),
            "unexpected reopen error: {reopen_err}"
        );
    }

    #[test]
    fn rejected_local_attach_from_ended_window_preserves_recovery() {
        let (workspace, refresh) = local_saved_sessions_workspace(Vec::new());
        seed_ended_window(
            &workspace,
            "local",
            "Linux",
            "work",
            SavedTmuxWindowRestore::Failed("restore failed".to_owned()),
        );
        let nav_before = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);

        // Clicking a vanished local session fails validation and must leave
        // ended_tmux and navigation_generation intact so Retry Restore still works.
        let vanished = SessionSelection::new("local", "Linux", "vanished");
        assert!(workspace.attach(&vanished).is_err());
        assert_eq!(
            workspace
                .scene
                .navigation_generation
                .load(Ordering::Acquire),
            nav_before
        );
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_some());
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                session,
                saved_restore: Some(SavedTmuxWindowRestore::Failed(_)),
                ..
            } if session == "work"
        ));

        let _ = refresh.take_work_names();
        workspace
            .retry_ended_tmux_saved_restore()
            .expect("Retry Restore must still work after rejected attach");
        assert!(
            refresh
                .take_work_names()
                .iter()
                .any(|name| name == "ghosthub-local-discovery")
        );
    }

    #[test]
    fn detach_during_local_exit_prevents_stale_recovery_registration_and_refresh() {
        let live_work = session::DiscoveredSession::new(
            "work",
            session::SessionIdentity::new(100, "$1", 1_700_000_000),
            0,
        );
        let (workspace, refresh) =
            local_saved_sessions_workspace(vec![crate::SessionItem::from_discovered(&live_work)]);
        *workspace.scene.runtime.host.lock().unwrap() = Some(crate::Published::new(
            crate::HostContext {
                host: host::LocalHost::with_executable(
                    host::LocalConfig::configured(None, "/usr/bin/tmux", None).unwrap(),
                    Arc::new(host::StdCommandRunner),
                    host::LocalExecutable::Native,
                ),
                snapshot: host::HostSnapshot::test_fixture("Linux", "boot-id", 1, vec![live_work]),
            },
            1,
        ));
        let request = crate::scene::capture_attach_request_with_host_check(
            &workspace.scene,
            &SessionSelection::new("local", "Linux", "work"),
            false,
        )
        .expect("valid local attach request");
        let old_nav = workspace
            .scene
            .navigation_generation
            .load(Ordering::Acquire);

        // Registering under the current nav, then detaching before the unlocked
        // refresh runs, must clear ended_tmux and skip scheduling a refresh.
        assert!(register_local_tmux_client_exited(
            &workspace.scene,
            &request,
            old_nav
        ));
        workspace.detach();
        let _ = refresh.take_work_names();
        refresh_local_after_tmux_client_exit(&workspace.scene, old_nav);
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_none());
        assert!(
            refresh.take_work_names().is_empty(),
            "stale local exit refresh must be skipped after detach advances navigation"
        );

        // Attempting to register under the stale navigation generation after
        // detach must also be rejected.
        assert!(!register_local_tmux_client_exited(
            &workspace.scene,
            &request,
            old_nav
        ));
        assert!(workspace.scene.ended_tmux.lock().unwrap().is_none());
    }

    #[test]
    fn local_discovery_failure_fails_confirmed_ended_window_during_initial_checking() {
        let (workspace, _refresh) = local_saved_sessions_workspace(Vec::new());
        seed_ended_window(
            &workspace,
            "local",
            "Linux",
            "work",
            SavedTmuxWindowRestore::Checking,
        );
        {
            let mut guard = workspace.scene.ended_tmux.lock().unwrap();
            let ended = guard.as_mut().unwrap();
            ended.phase = EndedTmuxPhase::Idle;
            ended.min_discovery_generation = 0;
        }
        workspace
            .scene
            .runtime
            .refresh_generation
            .store(3, Ordering::Release);

        reconcile_local_discovery_failure(&workspace.scene, 3, "Local host refresh timed out");
        assert!(matches!(
            workspace.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "Local host refresh timed out"
        ));
    }

    #[test]
    fn retry_restore_clears_failure_only_for_retried_session() {
        let (work_window, refresh) = remote_saved_sessions_workspace();
        let other_window = work_window.open_scene();
        let coordinator = &work_window.scene.runtime.saved_tmux_restores;
        let work_entry = saved_entry("entry-work", "work", "default", 200, false, false);
        let other_entry = saved_entry("entry-other", "other", "default", 300, false, false);

        let (_, epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(publish_saved_sessions(
            &work_window.scene,
            "ssh:studio",
            None,
            epoch,
            vec![work_entry.clone(), other_entry.clone()],
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", epoch));

        coordinator.record_failed_window_restore(
            "ssh:studio",
            &work_entry.id,
            &work_entry.session,
            work_entry.saved_at,
            "work failed".to_owned(),
        );
        coordinator.record_failed_window_restore(
            "ssh:studio",
            &other_entry.id,
            &other_entry.session,
            other_entry.saved_at,
            "other failed".to_owned(),
        );

        seed_ended_window(
            &work_window,
            "ssh:studio",
            "studio.example",
            "work",
            SavedTmuxWindowRestore::Failed("work failed".to_owned()),
        );
        seed_ended_window(
            &other_window,
            "ssh:studio",
            "studio.example",
            "other",
            SavedTmuxWindowRestore::Checking,
        );
        if let Some(ended) = other_window.scene.ended_tmux.lock().unwrap().as_mut() {
            ended.phase = EndedTmuxPhase::Idle;
            ended.required_listing_epoch = epoch;
        }

        // Retrying "work" clears "work"'s failure without clearing "other"'s.
        work_window.retry_ended_tmux_saved_restore().unwrap();
        assert!(
            coordinator
                .failed_window_restore("ssh:studio", &work_entry.id, work_entry.saved_at)
                .is_none()
        );
        assert_eq!(
            coordinator
                .failed_window_restore("ssh:studio", &other_entry.id, other_entry.saved_at)
                .as_deref(),
            Some("other failed")
        );

        // Reconciling the listing for "other" must keep it Failed instead of
        // spawning an unsolicited duplicate restore.
        let _ = refresh.take_work_names();
        reconcile_ended_windows_after_listing(&work_window.scene.runtime, "ssh:studio");
        assert!(
            refresh.take_work_names().is_empty(),
            "unrelated failed session must not auto-retry when another session retries"
        );
        assert!(matches!(
            other_window.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "other failed"
        ));
    }

    #[test]
    fn observe_live_sessions_ignores_pre_restore_and_out_of_order_discoveries() {
        let coordinator = SavedTmuxRestoreCoordinator::new();
        let old_id = session::SessionIdentity::new(100, "$1", 1_700_000_100);
        let restored_id = session::SessionIdentity::new(200, "$2", 1_700_000_200);

        coordinator.record_restored_session_name("local", "work", 5);

        // A pre-restore discovery (gen 4 < 5) that still lists the old session
        // must not consume the pending name or bind the old identity.
        coordinator.observe_live_sessions("local", Some(4), &[("work", &old_id)]);
        assert!(coordinator.has_restored_session_name("local", "work"));
        assert!(!coordinator.was_session_restored("local", "work", &old_id));

        // An untagged discovery (None) also must not consume a generation-gated
        // pending restored name.
        coordinator.observe_live_sessions("local", None, &[("work", &old_id)]);
        assert!(coordinator.has_restored_session_name("local", "work"));
        assert!(!coordinator.was_session_restored("local", "work", &old_id));

        // The post-restore discovery (gen 5 >= 5) binds the actual restored identity.
        coordinator.observe_live_sessions("local", Some(5), &[("work", &restored_id)]);
        assert!(coordinator.was_session_restored("local", "work", &restored_id));
        assert!(!coordinator.was_session_restored("local", "work", &old_id));

        // A late out-of-order older discovery (gen 4 < 5) omitting "work" must
        // not evict the identity learned from generation 5.
        coordinator.observe_live_sessions("local", Some(4), &[]);
        assert!(coordinator.was_session_restored("local", "work", &restored_id));

        // A genuinely newer discovery (gen 6) omitting "work" does evict it.
        coordinator.observe_live_sessions("local", Some(6), &[]);
        assert!(!coordinator.was_session_restored("local", "work", &restored_id));
    }

    #[test]
    fn stale_listing_error_does_not_fail_newer_window_check_or_settled_reopen() {
        let (older_window, refresh) = remote_saved_sessions_workspace();
        let newer_window = older_window.open_scene();
        let coordinator = &older_window.scene.runtime.saved_tmux_restores;

        // First listing starts and fails at epoch 1.
        let (_, failed_epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(coordinator.commit_listing_error(
            "ssh:studio",
            failed_epoch,
            "transient listing timeout".to_owned(),
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", failed_epoch));

        // Older window waited on failed_epoch; newer window requested a fresh
        // listing strictly after failed_epoch.
        seed_ended_window(
            &older_window,
            "ssh:studio",
            "studio.example",
            "old-work",
            SavedTmuxWindowRestore::Checking,
        );
        if let Some(ended) = older_window.scene.ended_tmux.lock().unwrap().as_mut() {
            ended.phase = EndedTmuxPhase::Idle;
            ended.required_listing_epoch = failed_epoch;
        }
        let newer_epoch = coordinator.request_fresh_listing_epoch("ssh:studio");
        assert!(newer_epoch > failed_epoch);
        seed_ended_window(
            &newer_window,
            "ssh:studio",
            "studio.example",
            "new-work",
            SavedTmuxWindowRestore::Checking,
        );
        if let Some(ended) = newer_window.scene.ended_tmux.lock().unwrap().as_mut() {
            ended.phase = EndedTmuxPhase::Idle;
            ended.required_listing_epoch = newer_epoch;
        }

        // Reconciling the old failure marks older_window Failed, leaves
        // newer_window Checking, and schedules a fresh listing for newer_window.
        let _ = refresh.take_work_names();
        reconcile_ended_windows_after_listing(&older_window.scene.runtime, "ssh:studio");
        assert!(matches!(
            older_window.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Failed(msg)),
                ..
            } if msg == "transient listing timeout"
        ));
        assert!(matches!(
            newer_window.snapshot().content(),
            WorkspaceContent::SessionEnded {
                saved_restore: Some(SavedTmuxWindowRestore::Checking),
                ..
            }
        ));
        assert_eq!(
            refresh.take_work_names(),
            vec!["ghosthub-saved-tmux-remote"]
        );

        // Once the fresh listing scheduled by reconcile succeeds, newer_window
        // settles to Reopen instead of remaining stuck on Retry Restore.
        let fresh_epoch = newer_epoch + 1;
        assert!(publish_saved_sessions(
            &newer_window.scene,
            "ssh:studio",
            None,
            fresh_epoch,
            Vec::new(),
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", fresh_epoch));
        reconcile_ended_windows_after_listing(&older_window.scene.runtime, "ssh:studio");
        assert!(matches!(
            newer_window.snapshot().content(),
            WorkspaceContent::SessionEnded {
                session,
                saved_restore: None,
                ..
            } if session == "new-work"
        ));

        // A later unrelated background listing failure must not turn the
        // already-settled Reopen window into Retry Restore.
        let (_, later_failed_epoch) = coordinator.begin_refresh("ssh:studio").unwrap();
        assert!(coordinator.commit_listing_error(
            "ssh:studio",
            later_failed_epoch,
            "later background error".to_owned(),
        ));
        assert!(!coordinator.end_refresh_if_current("ssh:studio", later_failed_epoch));
        reconcile_ended_windows_after_listing(&older_window.scene.runtime, "ssh:studio");
        assert!(matches!(
            newer_window.snapshot().content(),
            WorkspaceContent::SessionEnded {
                session,
                saved_restore: None,
                ..
            } if session == "new-work"
        ));
    }
}
