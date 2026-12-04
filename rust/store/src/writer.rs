//! Single-writer `SQLite` persistence engine with latest-value coalescing for
//! high-frequency UI state and bounded MPSC backpressure for durable writes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::records::{
    CoalesceKey, CoalescedWrite, DurableRecord, DurableWrite, DurableWriteId, PersistedBackend,
    PresentationHistoryRecord, SceneSelectionRecord, WindowGeometryRecord,
};
use crate::schema::{open_reader_connection, open_writer_connection};

const DEFAULT_DURABLE_QUEUE_CAPACITY: usize = 64;
const DEFAULT_MAX_COALESCED_KEYS: usize = 1024;
const DEFAULT_MAX_COALESCED_BATCH: usize = 128;
const DEFAULT_DROP_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// Errors returned by store initialization, writes, reads, or shutdown.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StoreError {
    InvalidConfig(String),
    Io(String),
    Database(String),
    Runtime(String),
    Closed,
    ShutdownTimeout,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "invalid store config: {message}"),
            Self::Io(message) => write!(f, "store I/O error: {message}"),
            Self::Database(message) => write!(f, "store database error: {message}"),
            Self::Runtime(message) => write!(f, "store runtime error: {message}"),
            Self::Closed => write!(f, "persistence store is closed"),
            Self::ShutdownTimeout => {
                write!(f, "durable write did not commit before shutdown deadline")
            }
        }
    }
}

impl std::error::Error for StoreError {}

/// Non-blocking durable enqueue failure.
#[derive(Debug, Eq, PartialEq)]
pub enum TryEnqueueError {
    Full(DurableWrite),
    Closed(DurableWrite),
}

impl std::fmt::Display for TryEnqueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Full(_) => write!(f, "durable persistence queue is full"),
            Self::Closed(_) => write!(f, "persistence store is closed"),
        }
    }
}

impl std::error::Error for TryEnqueueError {}

/// Tuning bounds for the single persistence writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoreConfig {
    /// Capacity of the bounded, non-lossy MPSC queue for durable writes.
    pub durable_queue_capacity: usize,
    /// Maximum number of distinct pending coalesced keys retained in memory.
    pub max_coalesced_keys: usize,
    /// Maximum number of coalesced entries committed in one `SQLite` transaction.
    pub max_coalesced_batch: usize,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            durable_queue_capacity: DEFAULT_DURABLE_QUEUE_CAPACITY,
            max_coalesced_keys: DEFAULT_MAX_COALESCED_KEYS,
            max_coalesced_batch: DEFAULT_MAX_COALESCED_BATCH,
        }
    }
}

impl StoreConfig {
    fn validate(self) -> Result<(), StoreError> {
        if self.durable_queue_capacity == 0 {
            return Err(StoreError::InvalidConfig(
                "durable_queue_capacity must be at least 1".to_owned(),
            ));
        }
        if self.max_coalesced_keys == 0 {
            return Err(StoreError::InvalidConfig(
                "max_coalesced_keys must be at least 1".to_owned(),
            ));
        }
        if self.max_coalesced_batch == 0 {
            return Err(StoreError::InvalidConfig(
                "max_coalesced_batch must be at least 1".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Immediate outcome of submitting a high-frequency coalesced write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CoalesceSubmission {
    /// Whether this write replaced an existing pending value for the same key.
    pub overwritten: bool,
    /// Whether the oldest low-value key was evicted to keep memory bounded.
    pub evicted_oldest: bool,
}

/// Snapshot of queue pressure and coalescing metrics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoreMetrics {
    pub pending_coalesced_keys: usize,
    pub pending_durable_writes: usize,
    pub coalesced_overwrites: u64,
    pub evicted_coalesced_keys: u64,
    pub committed_coalesced_writes: u64,
    pub committed_durable_writes: u64,
}

/// Outcome of bounded shutdown flushing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShutdownReport {
    /// True when the writer drained every queued write before the deadline.
    pub completed_before_deadline: bool,
    /// Durable writes that were still uncommitted when the shutdown deadline expired.
    pub uncommitted_durable_writes: Vec<DurableWriteId>,
    /// Low-value coalesced keys left uncommitted when the shutdown deadline expired.
    pub dropped_coalesced_keys: usize,
}

/// Asynchronous acknowledgement handle for a durable write.
pub struct DurableWriteHandle {
    id: DurableWriteId,
    ack_rx: oneshot::Receiver<Result<(), StoreError>>,
}

impl DurableWriteHandle {
    #[must_use]
    pub const fn id(&self) -> DurableWriteId {
        self.id
    }

    /// Await durable commit acknowledgement asynchronously off the UI thread.
    ///
    /// # Errors
    /// Returns `StoreError` if the `SQLite` commit fails or shutdown times out
    /// before this write commits.
    pub async fn wait(self) -> Result<(), StoreError> {
        self.ack_rx.await.unwrap_or(Err(StoreError::Closed))
    }

    /// Wait synchronously for durable commit acknowledgement (for non-UI threads
    /// and tests).
    ///
    /// # Errors
    /// Returns `StoreError` if the `SQLite` commit fails or shutdown times out
    /// before this write commits.
    pub fn wait_blocking(self) -> Result<(), StoreError> {
        self.ack_rx
            .blocking_recv()
            .unwrap_or(Err(StoreError::Closed))
    }

    /// Poll commit acknowledgement without blocking.
    ///
    /// # Errors
    /// Returns `Ok(None)` while the commit is still pending, or `Err(StoreError)`
    /// if the write failed or timed out.
    pub fn try_wait(&mut self) -> Result<Option<()>, StoreError> {
        match self.ack_rx.try_recv() {
            Ok(Ok(())) => Ok(Some(())),
            Ok(Err(error)) => Err(error),
            Err(oneshot::error::TryRecvError::Empty) => Ok(None),
            Err(oneshot::error::TryRecvError::Closed) => Err(StoreError::Closed),
        }
    }
}

struct DurableEnvelope {
    id: DurableWriteId,
    seq: u64,
    write: DurableWrite,
    ack_tx: oneshot::Sender<Result<(), StoreError>>,
}

#[derive(Default)]
struct CoalescedBuffer {
    entries: HashMap<CoalesceKey, (u64, CoalescedWrite)>,
    by_seq: BTreeMap<u64, CoalesceKey>,
    max_keys: usize,
    overwrites: u64,
    evicted: u64,
}

impl CoalescedBuffer {
    fn new(max_keys: usize) -> Self {
        Self {
            entries: HashMap::new(),
            by_seq: BTreeMap::new(),
            max_keys,
            overwrites: 0,
            evicted: 0,
        }
    }

    fn insert(&mut self, seq: u64, write: CoalescedWrite) -> CoalesceSubmission {
        let key = write.key();
        if let Some((old_seq, slot)) = self.entries.get_mut(&key) {
            self.by_seq.remove(old_seq);
            *old_seq = seq;
            *slot = write;
            self.by_seq.insert(seq, key);
            self.overwrites += 1;
            return CoalesceSubmission {
                overwritten: true,
                evicted_oldest: false,
            };
        }

        let mut evicted_oldest = false;
        if self.entries.len() >= self.max_keys
            && let Some((_, oldest_key)) = self.by_seq.pop_first()
        {
            self.entries.remove(&oldest_key);
            self.evicted += 1;
            evicted_oldest = true;
        }

        self.entries.insert(key.clone(), (seq, write));
        self.by_seq.insert(seq, key);
        CoalesceSubmission {
            overwritten: false,
            evicted_oldest,
        }
    }

    fn drain_up_to(&mut self, max_seq: Option<u64>, max_batch: usize) -> Vec<CoalescedWrite> {
        let mut batch = Vec::new();
        while batch.len() < max_batch {
            let Some((&seq, _)) = self.by_seq.first_key_value() else {
                break;
            };
            if let Some(limit) = max_seq
                && seq > limit
            {
                break;
            }
            let Some((_, key)) = self.by_seq.pop_first() else {
                break;
            };
            if let Some((_, write)) = self.entries.remove(&key) {
                batch.push(write);
            }
        }
        batch
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn clear(&mut self) -> usize {
        let dropped = self.entries.len();
        self.entries.clear();
        self.by_seq.clear();
        dropped
    }
}

struct SharedState {
    next_seq: u64,
    closing: bool,
    shutdown_deadline: Option<Instant>,
    writer_finished: bool,
    coalesced: CoalescedBuffer,
    pending_durable: BTreeSet<DurableWriteId>,
    committed_coalesced: u64,
    committed_durable: u64,
    shutdown_report: Option<ShutdownReport>,
}

impl SharedState {
    fn new(max_coalesced_keys: usize) -> Self {
        Self {
            next_seq: 1,
            closing: false,
            shutdown_deadline: None,
            writer_finished: false,
            coalesced: CoalescedBuffer::new(max_coalesced_keys),
            pending_durable: BTreeSet::new(),
            committed_coalesced: 0,
            committed_durable: 0,
            shutdown_report: None,
        }
    }

    const fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }
}

struct SharedCoordinator {
    state: Mutex<SharedState>,
    done: Condvar,
    wakeup: Notify,
}

#[cfg(test)]
pub(crate) type WriteHook = Arc<dyn Fn(&str) + Send + Sync>;

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct WriterHooks {
    pub(crate) before_coalesced_batch: Option<WriteHook>,
    pub(crate) before_durable_write: Option<WriteHook>,
}

#[cfg(test)]
impl WriterHooks {
    const fn none() -> Self {
        Self {
            before_coalesced_batch: None,
            before_durable_write: None,
        }
    }
}

#[cfg(not(test))]
#[derive(Clone)]
struct WriterHooks;

#[cfg(not(test))]
impl WriterHooks {
    const fn none() -> Self {
        Self
    }
}

struct StoreInner {
    path: PathBuf,
    durable_tx: mpsc::Sender<DurableEnvelope>,
    shutdown_tx: Mutex<Option<oneshot::Sender<Instant>>>,
    coordinator: Arc<SharedCoordinator>,
    writer_thread: Mutex<Option<thread::JoinHandle<()>>>,
}

impl StoreInner {
    fn shutdown_with_timeout(&self, timeout: Duration) -> ShutdownReport {
        let deadline = Instant::now() + timeout;
        let already_reported = {
            let mut state = self
                .coordinator
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(report) = &state.shutdown_report {
                return report.clone();
            }
            state.closing = true;
            state.shutdown_deadline = Some(deadline);
            false
        };
        let _ = already_reported;

        if let Some(tx) = self
            .shutdown_tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = tx.send(deadline);
        }
        self.coordinator.wakeup.notify_one();

        let mut state = self
            .coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !state.writer_finished {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (guard, timeout_result) = self
                .coordinator
                .done
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = guard;
            if timeout_result.timed_out() {
                break;
            }
        }

        let report = if state.writer_finished {
            ShutdownReport {
                completed_before_deadline: state.pending_durable.is_empty()
                    && state.coalesced.is_empty(),
                uncommitted_durable_writes: state.pending_durable.iter().copied().collect(),
                dropped_coalesced_keys: state.coalesced.len(),
            }
        } else {
            ShutdownReport {
                completed_before_deadline: false,
                uncommitted_durable_writes: state.pending_durable.iter().copied().collect(),
                dropped_coalesced_keys: state.coalesced.len(),
            }
        };
        state.shutdown_report = Some(report.clone());
        let writer_finished = state.writer_finished;
        drop(state);

        if writer_finished
            && let Some(handle) = self
                .writer_thread
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        {
            let _ = handle.join();
        }
        report
    }
}

impl Drop for StoreInner {
    fn drop(&mut self) {
        let already_closed = self
            .coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .shutdown_report
            .is_some();
        if !already_closed {
            let _ = self.shutdown_with_timeout(DEFAULT_DROP_FLUSH_TIMEOUT);
        }
    }
}

/// Cloneable handle to the single-writer `SQLite` WAL persistence store.
#[derive(Clone)]
pub struct PersistenceStore {
    inner: Arc<StoreInner>,
}

impl PersistenceStore {
    /// Open or bootstrap the `SQLite` WAL database at `path` and spawn the single
    /// background writer task.
    ///
    /// # Errors
    /// Returns `StoreError` if `config` is invalid, the `SQLite` database cannot
    /// be opened in WAL mode, or the writer thread/runtime cannot start.
    pub fn open(path: impl AsRef<Path>, config: StoreConfig) -> Result<Self, StoreError> {
        Self::open_internal(path.as_ref(), config, WriterHooks::none())
    }

    #[cfg(test)]
    pub(crate) fn open_with_hooks(
        path: impl AsRef<Path>,
        config: StoreConfig,
        hooks: WriterHooks,
    ) -> Result<Self, StoreError> {
        Self::open_internal(path.as_ref(), config, hooks)
    }

    fn open_internal(
        path: &Path,
        config: StoreConfig,
        hooks: WriterHooks,
    ) -> Result<Self, StoreError> {
        config.validate()?;
        let connection = open_writer_connection(path)?;
        let (durable_tx, durable_rx) = mpsc::channel(config.durable_queue_capacity);
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let coordinator = Arc::new(SharedCoordinator {
            state: Mutex::new(SharedState::new(config.max_coalesced_keys)),
            done: Condvar::new(),
            wakeup: Notify::new(),
        });

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(|error| StoreError::Runtime(format!("build store writer runtime: {error}")))?;

        let writer_coordinator = Arc::clone(&coordinator);
        let max_coalesced_batch = config.max_coalesced_batch;
        let writer_thread = thread::Builder::new()
            .name("ghosthub-store-writer".to_owned())
            .spawn(move || {
                runtime.block_on(run_writer_task(
                    connection,
                    writer_coordinator,
                    durable_rx,
                    shutdown_rx,
                    max_coalesced_batch,
                    hooks,
                ));
            })
            .map_err(|error| StoreError::Runtime(format!("spawn store writer thread: {error}")))?;

        Ok(Self {
            inner: Arc::new(StoreInner {
                path: path.to_path_buf(),
                durable_tx,
                shutdown_tx: Mutex::new(Some(shutdown_tx)),
                coordinator,
                writer_thread: Mutex::new(Some(writer_thread)),
            }),
        })
    }

    /// Submit a high-frequency, low-value persistence intent without waiting on
    /// queue capacity or disk I/O. Coalesces in memory by stable key so repeated
    /// UI events only keep the latest value.
    ///
    /// # Errors
    /// Returns `StoreError::Closed` if shutdown has started.
    pub fn submit_coalesced(
        &self,
        write: CoalescedWrite,
    ) -> Result<CoalesceSubmission, StoreError> {
        let submission = {
            let mut state = self
                .inner
                .coordinator
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.closing {
                return Err(StoreError::Closed);
            }
            let seq = state.alloc_seq();
            state.coalesced.insert(seq, write)
        };
        self.inner.coordinator.wakeup.notify_one();
        Ok(submission)
    }

    /// Enqueue a durable low-frequency write with asynchronous backpressure off
    /// the UI thread and explicit commit acknowledgement.
    ///
    /// # Errors
    /// Returns `StoreError::Closed` if the store closes before the write enters
    /// the bounded MPSC queue.
    pub async fn enqueue_durable(
        &self,
        write: DurableWrite,
    ) -> Result<DurableWriteHandle, StoreError> {
        if self
            .inner
            .coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closing
        {
            return Err(StoreError::Closed);
        }

        let permit = self
            .inner
            .durable_tx
            .reserve()
            .await
            .map_err(|_| StoreError::Closed)?;

        let mut state = self
            .inner
            .coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.closing {
            return Err(StoreError::Closed);
        }
        let seq = state.alloc_seq();
        let id = DurableWriteId(seq);
        state.pending_durable.insert(id);
        let (ack_tx, ack_rx) = oneshot::channel();
        permit.send(DurableEnvelope {
            id,
            seq,
            write,
            ack_tx,
        });
        drop(state);

        Ok(DurableWriteHandle { id, ack_rx })
    }

    /// Attempt to enqueue a durable write without waiting for queue capacity.
    ///
    /// # Errors
    /// Returns `TryEnqueueError::Full` when the bounded MPSC queue is full, or
    /// `TryEnqueueError::Closed` when shutdown has started.
    pub fn try_enqueue_durable(
        &self,
        write: DurableWrite,
    ) -> Result<DurableWriteHandle, TryEnqueueError> {
        let permit = match self.inner.durable_tx.try_reserve() {
            Ok(permit) => permit,
            Err(mpsc::error::TrySendError::Full(())) => return Err(TryEnqueueError::Full(write)),
            Err(mpsc::error::TrySendError::Closed(())) => {
                return Err(TryEnqueueError::Closed(write));
            }
        };

        let mut state = self
            .inner
            .coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.closing {
            return Err(TryEnqueueError::Closed(write));
        }
        let seq = state.alloc_seq();
        let id = DurableWriteId(seq);
        state.pending_durable.insert(id);
        let (ack_tx, ack_rx) = oneshot::channel();
        permit.send(DurableEnvelope {
            id,
            seq,
            write,
            ack_tx,
        });
        drop(state);

        Ok(DurableWriteHandle { id, ack_rx })
    }

    /// Snapshot current queue lengths and coalescing/commit counters without
    /// blocking on disk I/O.
    #[must_use]
    pub fn metrics(&self) -> StoreMetrics {
        let state = self
            .inner
            .coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        StoreMetrics {
            pending_coalesced_keys: state.coalesced.len(),
            pending_durable_writes: state.pending_durable.len(),
            coalesced_overwrites: state.coalesced.overwrites,
            evicted_coalesced_keys: state.coalesced.evicted,
            committed_coalesced_writes: state.committed_coalesced,
            committed_durable_writes: state.committed_durable,
        }
    }

    /// Flush queued writes up to `timeout` and report any durable writes that
    /// could not commit before the deadline.
    #[must_use]
    pub fn shutdown(&self, timeout: Duration) -> ShutdownReport {
        self.inner.shutdown_with_timeout(timeout)
    }

    /// Read all persisted window geometries using a concurrent WAL reader.
    ///
    /// # Errors
    /// Returns `StoreError::Database` if reading `SQLite` fails.
    pub fn load_window_geometries(&self) -> Result<Vec<WindowGeometryRecord>, StoreError> {
        let connection = open_reader_connection(&self.inner.path)?;
        let mut stmt = connection
            .prepare(
                "SELECT window_key, x, y, width, height, updated_at_ms
                 FROM window_geometry
                 ORDER BY window_key ASC",
            )
            .map_err(|error| {
                StoreError::Database(format!("prepare window_geometry read: {error}"))
            })?;
        let rows = stmt
            .query_map([], |row| {
                let width: i64 = row.get(3)?;
                let height: i64 = row.get(4)?;
                Ok(WindowGeometryRecord {
                    window_key: row.get(0)?,
                    x: row.get(1)?,
                    y: row.get(2)?,
                    width: u32::try_from(width).unwrap_or(0),
                    height: u32::try_from(height).unwrap_or(0),
                    updated_at_ms: row.get(5)?,
                })
            })
            .map_err(|error| StoreError::Database(format!("query window_geometry: {error}")))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| StoreError::Database(format!("decode window_geometry: {error}")))
    }

    /// Read all persisted attach-only scene selection descriptors.
    ///
    /// # Errors
    /// Returns `StoreError::Database` if reading `SQLite` fails or a stored
    /// backend value is unrecognized.
    pub fn load_scene_selections(&self) -> Result<Vec<SceneSelectionRecord>, StoreError> {
        let connection = open_reader_connection(&self.inner.path)?;
        let mut stmt = connection
            .prepare(
                "SELECT scene_key, host_id, endpoint, backend, session_name, socket_name,
                        worktree_path, worktree_generation, directory_path, updated_at_ms
                 FROM scene_selection
                 ORDER BY scene_key ASC",
            )
            .map_err(|error| {
                StoreError::Database(format!("prepare scene_selection read: {error}"))
            })?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, i64>(9)?,
                ))
            })
            .map_err(|error| StoreError::Database(format!("query scene_selection: {error}")))?;
        let mut records = Vec::new();
        for row in rows {
            let (
                scene_key,
                host_id,
                endpoint,
                backend_raw,
                session_name,
                socket_name,
                worktree_path,
                worktree_generation,
                directory_path,
                updated_at_ms,
            ) = row.map_err(|error| {
                StoreError::Database(format!("decode scene_selection: {error}"))
            })?;
            let backend = PersistedBackend::parse(&backend_raw).ok_or_else(|| {
                StoreError::Database(format!("unknown persisted backend '{backend_raw}'"))
            })?;
            records.push(SceneSelectionRecord {
                scene_key,
                host_id,
                endpoint,
                backend,
                session_name,
                socket_name,
                worktree_path,
                worktree_generation,
                directory_path,
                updated_at_ms,
            });
        }
        Ok(records)
    }

    /// Read display-only presentation history for one host, newest viewed first.
    ///
    /// # Errors
    /// Returns `StoreError::Database` if reading `SQLite` fails.
    pub fn load_presentation_history(
        &self,
        host_id: &str,
    ) -> Result<Vec<PresentationHistoryRecord>, StoreError> {
        let connection = open_reader_connection(&self.inner.path)?;
        let mut stmt = connection
            .prepare(
                "SELECT host_id, scoped_key, display_name, backend, last_viewed_at_ms
                 FROM presentation_history
                 WHERE host_id = ?1
                 ORDER BY last_viewed_at_ms DESC, scoped_key ASC",
            )
            .map_err(|error| {
                StoreError::Database(format!("prepare presentation_history read: {error}"))
            })?;
        let rows = stmt
            .query_map(params![host_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .map_err(|error| {
                StoreError::Database(format!("query presentation_history: {error}"))
            })?;
        let mut records = Vec::new();
        for row in rows {
            let (host_id, scoped_key, display_name, backend_raw, last_viewed_at_ms) =
                row.map_err(|error| {
                    StoreError::Database(format!("decode presentation_history: {error}"))
                })?;
            let backend = PersistedBackend::parse(&backend_raw).ok_or_else(|| {
                StoreError::Database(format!("unknown persisted backend '{backend_raw}'"))
            })?;
            records.push(PresentationHistoryRecord {
                host_id,
                scoped_key,
                display_name,
                backend,
                last_viewed_at_ms,
            });
        }
        Ok(records)
    }

    /// Read one durable record by `(namespace, record_key)`.
    ///
    /// # Errors
    /// Returns `StoreError::Database` if reading `SQLite` fails.
    pub fn load_durable_record(
        &self,
        namespace: &str,
        record_key: &str,
    ) -> Result<Option<DurableRecord>, StoreError> {
        let connection = open_reader_connection(&self.inner.path)?;
        connection
            .query_row(
                "SELECT namespace, record_key, value_json, updated_at_ms
                 FROM durable_records
                 WHERE namespace = ?1 AND record_key = ?2",
                params![namespace, record_key],
                |row| {
                    Ok(DurableRecord {
                        namespace: row.get(0)?,
                        record_key: row.get(1)?,
                        value_json: row.get(2)?,
                        updated_at_ms: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(|error| StoreError::Database(format!("query durable_record: {error}")))
    }

    /// Read every durable record in one namespace ordered by key.
    ///
    /// # Errors
    /// Returns `StoreError::Database` if reading `SQLite` fails.
    pub fn list_durable_records(&self, namespace: &str) -> Result<Vec<DurableRecord>, StoreError> {
        let connection = open_reader_connection(&self.inner.path)?;
        let mut stmt = connection
            .prepare(
                "SELECT namespace, record_key, value_json, updated_at_ms
                 FROM durable_records
                 WHERE namespace = ?1
                 ORDER BY record_key ASC",
            )
            .map_err(|error| {
                StoreError::Database(format!("prepare durable_records list: {error}"))
            })?;
        let rows = stmt
            .query_map(params![namespace], |row| {
                Ok(DurableRecord {
                    namespace: row.get(0)?,
                    record_key: row.get(1)?,
                    value_json: row.get(2)?,
                    updated_at_ms: row.get(3)?,
                })
            })
            .map_err(|error| {
                StoreError::Database(format!("query durable_records list: {error}"))
            })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| StoreError::Database(format!("decode durable_records list: {error}")))
    }

    /// Return the journal mode active on this `SQLite` database.
    ///
    /// # Errors
    /// Returns `StoreError::Database` if reading the pragma fails.
    pub fn journal_mode(&self) -> Result<String, StoreError> {
        let connection = open_reader_connection(&self.inner.path)?;
        connection
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .map_err(|error| StoreError::Database(format!("read journal_mode: {error}")))
    }
}

async fn run_writer_task(
    mut connection: Connection,
    coordinator: Arc<SharedCoordinator>,
    mut durable_rx: mpsc::Receiver<DurableEnvelope>,
    mut shutdown_rx: oneshot::Receiver<Instant>,
    max_coalesced_batch: usize,
    hooks: WriterHooks,
) {
    let mut shutdown_deadline = None;

    loop {
        if shutdown_deadline.is_none()
            && let Ok(deadline) = shutdown_rx.try_recv()
        {
            shutdown_deadline = Some(deadline);
        }
        if let Some(deadline) = shutdown_deadline {
            flush_until_deadline(
                &mut connection,
                &coordinator,
                &mut durable_rx,
                deadline,
                max_coalesced_batch,
                &hooks,
            );
            break;
        }

        // Process any immediately ready durable write first, flushing earlier
        // coalesced entries beforehand so sequence ordering is preserved.
        if let Ok(envelope) = durable_rx.try_recv() {
            process_durable_envelope(
                &mut connection,
                &coordinator,
                envelope,
                max_coalesced_batch,
                &hooks,
            );
            continue;
        }

        // Next drain one bounded batch of pending coalesced UI writes.
        if drain_one_coalesced_batch(
            &mut connection,
            &coordinator,
            None,
            max_coalesced_batch,
            &hooks,
        ) {
            continue;
        }

        // Register wakeup future BEFORE re-checking pending coalesced state so
        // a notification between the drain check and select cannot be missed.
        let notified = coordinator.wakeup.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let has_coalesced = !coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .coalesced
            .is_empty();
        if has_coalesced {
            continue;
        }

        tokio::select! {
            biased;
            result = &mut shutdown_rx => {
                shutdown_deadline = Some(result.unwrap_or_else(|_| Instant::now()));
            }
            maybe_durable = durable_rx.recv() => {
                if let Some(envelope) = maybe_durable {
                    process_durable_envelope(
                        &mut connection,
                        &coordinator,
                        envelope,
                        max_coalesced_batch,
                        &hooks,
                    );
                } else {
                    shutdown_deadline = Some(Instant::now() + DEFAULT_DROP_FLUSH_TIMEOUT);
                }
            }
            () = notified => {}
        }
    }

    let mut state = coordinator
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.writer_finished = true;
    coordinator.done.notify_all();
}

fn flush_until_deadline(
    connection: &mut Connection,
    coordinator: &SharedCoordinator,
    durable_rx: &mut mpsc::Receiver<DurableEnvelope>,
    deadline: Instant,
    max_coalesced_batch: usize,
    hooks: &WriterHooks,
) {
    // Drain durable writes in strict FIFO order while time remains.
    while let Ok(envelope) = durable_rx.try_recv() {
        if Instant::now() >= deadline {
            let _ = envelope.ack_tx.send(Err(StoreError::ShutdownTimeout));
            continue;
        }
        process_durable_envelope(
            connection,
            coordinator,
            envelope,
            max_coalesced_batch,
            hooks,
        );
    }

    // Drain any remaining coalesced writes while time remains.
    while Instant::now() < deadline
        && drain_one_coalesced_batch(connection, coordinator, None, max_coalesced_batch, hooks)
    {
    }

    // Drop any leftover coalesced writes if the deadline expired.
    if Instant::now() >= deadline {
        let mut state = coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = state.coalesced.clear();
    }
}

fn process_durable_envelope(
    connection: &mut Connection,
    coordinator: &SharedCoordinator,
    envelope: DurableEnvelope,
    max_coalesced_batch: usize,
    hooks: &WriterHooks,
) {
    // Commit any coalesced writes submitted strictly before this durable write.
    while drain_one_coalesced_batch(
        connection,
        coordinator,
        Some(envelope.seq),
        max_coalesced_batch,
        hooks,
    ) {}

    #[cfg(test)]
    if let Some(hook) = &hooks.before_durable_write {
        hook("durable");
    }
    #[cfg(not(test))]
    let _ = hooks;

    let result = apply_durable_write(connection, &envelope.write);
    {
        let mut state = coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.pending_durable.remove(&envelope.id);
        if result.is_ok() {
            state.committed_durable += 1;
        }
    }
    let _ = envelope.ack_tx.send(result);
}

fn drain_one_coalesced_batch(
    connection: &mut Connection,
    coordinator: &SharedCoordinator,
    max_seq: Option<u64>,
    max_batch: usize,
    hooks: &WriterHooks,
) -> bool {
    let batch = {
        let mut state = coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.coalesced.drain_up_to(max_seq, max_batch)
    };
    if batch.is_empty() {
        return false;
    }

    #[cfg(test)]
    if let Some(hook) = &hooks.before_coalesced_batch {
        hook("coalesced");
    }
    #[cfg(not(test))]
    let _ = hooks;

    let count = u64::try_from(batch.len()).unwrap_or(u64::MAX);
    if apply_coalesced_batch(connection, &batch).is_ok() {
        let mut state = coordinator
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.committed_coalesced += count;
    }
    true
}

fn apply_coalesced_batch(
    connection: &mut Connection,
    batch: &[CoalescedWrite],
) -> Result<(), StoreError> {
    let tx = connection
        .transaction()
        .map_err(|error| StoreError::Database(format!("begin coalesced tx: {error}")))?;
    for write in batch {
        apply_coalesced_write(&tx, write)?;
    }
    tx.commit()
        .map_err(|error| StoreError::Database(format!("commit coalesced tx: {error}")))
}

fn apply_coalesced_write(
    tx: &rusqlite::Transaction<'_>,
    write: &CoalescedWrite,
) -> Result<(), StoreError> {
    match write {
        CoalescedWrite::WindowGeometry(record) => {
            tx.execute(
                "INSERT INTO window_geometry (window_key, x, y, width, height, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(window_key) DO UPDATE SET
                     x = excluded.x,
                     y = excluded.y,
                     width = excluded.width,
                     height = excluded.height,
                     updated_at_ms = excluded.updated_at_ms",
                params![
                    record.window_key,
                    record.x,
                    record.y,
                    i64::from(record.width),
                    i64::from(record.height),
                    record.updated_at_ms,
                ],
            )
            .map_err(|error| StoreError::Database(format!("upsert window_geometry: {error}")))?;
        }
        CoalescedWrite::SceneSelection(record) => {
            tx.execute(
                "INSERT INTO scene_selection (
                     scene_key, host_id, endpoint, backend, session_name, socket_name,
                     worktree_path, worktree_generation, directory_path, updated_at_ms
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(scene_key) DO UPDATE SET
                     host_id = excluded.host_id,
                     endpoint = excluded.endpoint,
                     backend = excluded.backend,
                     session_name = excluded.session_name,
                     socket_name = excluded.socket_name,
                     worktree_path = excluded.worktree_path,
                     worktree_generation = excluded.worktree_generation,
                     directory_path = excluded.directory_path,
                     updated_at_ms = excluded.updated_at_ms",
                params![
                    record.scene_key,
                    record.host_id,
                    record.endpoint,
                    record.backend.as_str(),
                    record.session_name,
                    record.socket_name,
                    record.worktree_path,
                    record.worktree_generation,
                    record.directory_path,
                    record.updated_at_ms,
                ],
            )
            .map_err(|error| StoreError::Database(format!("upsert scene_selection: {error}")))?;
        }
        CoalescedWrite::ClearSceneSelection { scene_key } => {
            tx.execute(
                "DELETE FROM scene_selection WHERE scene_key = ?1",
                params![scene_key],
            )
            .map_err(|error| StoreError::Database(format!("delete scene_selection: {error}")))?;
        }
        CoalescedWrite::PresentationHistory(record) => {
            tx.execute(
                "INSERT INTO presentation_history (
                     host_id, scoped_key, display_name, backend, last_viewed_at_ms
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(host_id, scoped_key) DO UPDATE SET
                     display_name = excluded.display_name,
                     backend = excluded.backend,
                     last_viewed_at_ms = excluded.last_viewed_at_ms",
                params![
                    record.host_id,
                    record.scoped_key,
                    record.display_name,
                    record.backend.as_str(),
                    record.last_viewed_at_ms,
                ],
            )
            .map_err(|error| {
                StoreError::Database(format!("upsert presentation_history: {error}"))
            })?;
        }
        CoalescedWrite::LastViewed {
            host_id,
            scoped_key,
            last_viewed_at_ms,
        } => {
            tx.execute(
                "UPDATE presentation_history
                 SET last_viewed_at_ms = ?3
                 WHERE host_id = ?1 AND scoped_key = ?2",
                params![host_id, scoped_key, last_viewed_at_ms],
            )
            .map_err(|error| StoreError::Database(format!("update last_viewed: {error}")))?;
        }
    }
    Ok(())
}

fn apply_durable_write(
    connection: &mut Connection,
    write: &DurableWrite,
) -> Result<(), StoreError> {
    let tx = connection
        .transaction()
        .map_err(|error| StoreError::Database(format!("begin durable tx: {error}")))?;
    match write {
        DurableWrite::UpsertRecord(record) => {
            tx.execute(
                "INSERT INTO durable_records (namespace, record_key, value_json, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(namespace, record_key) DO UPDATE SET
                     value_json = excluded.value_json,
                     updated_at_ms = excluded.updated_at_ms",
                params![
                    record.namespace,
                    record.record_key,
                    record.value_json,
                    record.updated_at_ms,
                ],
            )
            .map_err(|error| StoreError::Database(format!("upsert durable_record: {error}")))?;
        }
        DurableWrite::DeleteRecord {
            namespace,
            record_key,
        } => {
            tx.execute(
                "DELETE FROM durable_records WHERE namespace = ?1 AND record_key = ?2",
                params![namespace, record_key],
            )
            .map_err(|error| StoreError::Database(format!("delete durable_record: {error}")))?;
        }
        DurableWrite::DeleteNamespace { namespace } => {
            tx.execute(
                "DELETE FROM durable_records WHERE namespace = ?1",
                params![namespace],
            )
            .map_err(|error| StoreError::Database(format!("delete durable namespace: {error}")))?;
        }
        DurableWrite::ClearPresentationHistoryForHost { host_id } => {
            tx.execute(
                "DELETE FROM presentation_history WHERE host_id = ?1",
                params![host_id],
            )
            .map_err(|error| {
                StoreError::Database(format!("clear presentation_history for host: {error}"))
            })?;
        }
    }
    tx.commit()
        .map_err(|error| StoreError::Database(format!("commit durable tx: {error}")))
}
