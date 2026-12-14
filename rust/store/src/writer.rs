//! Single-writer `SQLite` persistence engine with latest-value coalescing for
//! high-frequency UI state and bounded MPSC backpressure for durable writes.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::{Semaphore, TryAcquireError, oneshot};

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
    /// Accepted coalesced writes that failed in the database or were
    /// abandoned at shutdown.
    pub lost_coalesced_writes: u64,
    /// Accepted durable writes that failed in the database or were abandoned
    /// at shutdown. Each one's handle carries its error.
    pub lost_durable_writes: u64,
}

/// Outcome of bounded shutdown flushing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShutdownReport {
    /// True when the writer stopped before the deadline and every write the
    /// store accepted is committed.
    pub completed_before_deadline: bool,
    /// Accepted durable writes that are not known to be committed: failed in
    /// the database, still queued or in progress at the deadline, or lost
    /// with a writer that stopped early.
    pub uncommitted_durable_writes: Vec<DurableWriteId>,
    /// Accepted coalesced writes, counted by key, that are not known to be
    /// committed for the same reasons.
    pub dropped_coalesced_keys: usize,
}

/// Asynchronous acknowledgement handle for a durable write.
///
/// `Ok` means the write's transaction committed to the write-ahead log, which
/// uses `synchronous = NORMAL` as the macOS app's store does. It survives the
/// app crashing. After a power loss or an operating system crash it can be
/// missing until the next checkpoint has synced it.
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

    fn clear(&mut self) -> usize {
        let dropped = self.entries.len();
        self.entries.clear();
        self.by_seq.clear();
        dropped
    }
}

struct QueuedDurable {
    id: DurableWriteId,
    seq: u64,
    write: DurableWrite,
    ack_tx: oneshot::Sender<Result<(), StoreError>>,
}

/// What the writer thread has taken from the queues and not finished.
enum InFlight {
    None,
    Coalesced(u64),
    Durable(DurableWriteId),
}

enum Work {
    Coalesced(Vec<CoalescedWrite>),
    Durable(QueuedDurable),
}

/// Everything the producers and the writer share, under one lock. The writer
/// picks its next write and records it as in flight in one critical section,
/// so the order between the two queues and the count of unfinished work never
/// depend on which thread looked first.
struct State {
    next_seq: u64,
    closing: bool,
    deadline: Option<Instant>,
    writer_finished: bool,
    coalesced: CoalescedBuffer,
    durable: VecDeque<QueuedDurable>,
    in_flight: InFlight,
    /// Accepted durable writes that failed or were abandoned at shutdown.
    lost_durable: BTreeSet<DurableWriteId>,
    /// Accepted coalesced writes that failed or were abandoned at shutdown.
    lost_coalesced: u64,
    committed_coalesced: u64,
    committed_durable: u64,
    shutdown_report: Option<ShutdownReport>,
}

impl State {
    fn new(max_coalesced_keys: usize) -> Self {
        Self {
            next_seq: 1,
            closing: false,
            deadline: None,
            writer_finished: false,
            coalesced: CoalescedBuffer::new(max_coalesced_keys),
            durable: VecDeque::new(),
            in_flight: InFlight::None,
            lost_durable: BTreeSet::new(),
            lost_coalesced: 0,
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

    fn past_deadline(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Give up every write the writer has not taken, telling each durable
    /// caller why.
    fn abandon_queued(&mut self, reason: &StoreError) {
        for durable in self.durable.drain(..) {
            self.lost_durable.insert(durable.id);
            let _ = durable.ack_tx.send(Err(reason.clone()));
        }
        self.lost_coalesced += count(self.coalesced.clear());
    }
}

fn count(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

struct Shared {
    state: Mutex<State>,
    /// Wakes the writer: new work, or shutdown.
    work: Condvar,
    /// Wakes shutdown: the writer has closed the database and stopped.
    finished: Condvar,
    /// Wakes blocking durable producers when a queue slot frees or closes.
    slot_freed: Condvar,
    /// Free slots in the durable queue. Closing it wakes every producer
    /// waiting for a slot.
    capacity: Semaphore,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
pub(crate) type WriteHook = Arc<dyn Fn(&str) + Send + Sync>;

/// Test seams that run on the writer thread after it takes a write and before
/// it touches the database.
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

    fn before_coalesced_batch(&self) {
        if let Some(hook) = &self.before_coalesced_batch {
            hook("coalesced");
        }
    }

    fn before_durable_write(&self) {
        if let Some(hook) = &self.before_durable_write {
            hook("durable");
        }
    }
}

#[cfg(not(test))]
struct WriterHooks;

#[cfg(not(test))]
impl WriterHooks {
    const fn none() -> Self {
        Self
    }

    #[allow(clippy::unused_self)] // Mirrors the test seam.
    const fn before_coalesced_batch(&self) {}

    #[allow(clippy::unused_self)] // Mirrors the test seam.
    const fn before_durable_write(&self) {}
}

struct StoreInner {
    path: PathBuf,
    shared: Arc<Shared>,
    writer_thread: Mutex<Option<thread::JoinHandle<()>>>,
}

impl StoreInner {
    fn shutdown_with_timeout(&self, timeout: Duration) -> ShutdownReport {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();
        if let Some(report) = &state.shutdown_report {
            return report.clone();
        }
        state.closing = true;
        // A second caller may only shorten the flush.
        state.deadline = Some(
            state
                .deadline
                .map_or(deadline, |earlier| earlier.min(deadline)),
        );
        self.shared.capacity.close();
        self.shared.slot_freed.notify_all();
        self.shared.work.notify_all();

        while !state.writer_finished {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            state = self
                .shared
                .finished
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        if let Some(report) = &state.shutdown_report {
            return report.clone();
        }

        let mut uncommitted = state.lost_durable.clone();
        uncommitted.extend(state.durable.iter().map(|durable| durable.id));
        let mut dropped = state.lost_coalesced + count(state.coalesced.len());
        match state.in_flight {
            InFlight::None => {}
            InFlight::Coalesced(keys) => dropped += keys,
            InFlight::Durable(id) => {
                uncommitted.insert(id);
            }
        }
        let report = ShutdownReport {
            completed_before_deadline: state.writer_finished
                && uncommitted.is_empty()
                && dropped == 0,
            uncommitted_durable_writes: uncommitted.into_iter().collect(),
            dropped_coalesced_keys: usize::try_from(dropped).unwrap_or(usize::MAX),
        };
        state.shutdown_report = Some(report.clone());
        let writer_finished = state.writer_finished;
        drop(state);

        // The writer reports finished only after it has closed the database,
        // so this join waits for a thread that is already returning.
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
        let _ = self.shutdown_with_timeout(DEFAULT_DROP_FLUSH_TIMEOUT);
    }
}

/// Cloneable handle to the single-writer `SQLite` WAL persistence store.
#[derive(Clone)]
pub struct PersistenceStore {
    inner: Arc<StoreInner>,
}

impl PersistenceStore {
    /// Open or bootstrap the `SQLite` WAL database at `path` and start the
    /// single background writer thread.
    ///
    /// # Errors
    /// Returns `StoreError` if `config` is invalid, the database was written
    /// by a newer schema, it cannot be opened in WAL mode, or the writer
    /// thread cannot start.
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
        let shared = Arc::new(Shared {
            state: Mutex::new(State::new(config.max_coalesced_keys)),
            work: Condvar::new(),
            finished: Condvar::new(),
            slot_freed: Condvar::new(),
            capacity: Semaphore::new(config.durable_queue_capacity),
        });

        let writer_shared = Arc::clone(&shared);
        let max_coalesced_batch = config.max_coalesced_batch;
        let writer_thread = thread::Builder::new()
            .name("ghosthub-store-writer".to_owned())
            .spawn(move || run_writer(connection, &writer_shared, max_coalesced_batch, &hooks))
            .map_err(|error| StoreError::Runtime(format!("spawn store writer thread: {error}")))?;

        Ok(Self {
            inner: Arc::new(StoreInner {
                path: path.to_path_buf(),
                shared,
                writer_thread: Mutex::new(Some(writer_thread)),
            }),
        })
    }

    /// Submit a high-frequency, low-value persistence intent without waiting on
    /// queue capacity or disk I/O. Coalesces in memory by stable key so repeated
    /// UI events only keep the latest value.
    ///
    /// # Errors
    /// Returns `StoreError::Closed` if shutdown has started or the writer has
    /// stopped.
    pub fn submit_coalesced(
        &self,
        write: CoalescedWrite,
    ) -> Result<CoalesceSubmission, StoreError> {
        let submission = {
            let mut state = self.inner.shared.lock();
            if state.closing {
                return Err(StoreError::Closed);
            }
            let seq = state.alloc_seq();
            state.coalesced.insert(seq, write)
        };
        self.inner.shared.work.notify_one();
        Ok(submission)
    }

    /// Enqueue a durable low-frequency write, waiting off the UI thread for a
    /// free queue slot, and return its commit acknowledgement handle.
    ///
    /// # Errors
    /// Returns `StoreError::Closed` if the store closes before the write
    /// enters the queue, including while this call waits for a slot.
    pub async fn enqueue_durable(
        &self,
        write: DurableWrite,
    ) -> Result<DurableWriteHandle, StoreError> {
        let slot = self
            .inner
            .shared
            .capacity
            .acquire()
            .await
            .map_err(|_| StoreError::Closed)?;
        let handle = self.push_durable(write).map_err(|_| StoreError::Closed)?;
        // The writer frees the slot when it takes the write.
        slot.forget();
        Ok(handle)
    }

    /// Attempt to enqueue a durable write without waiting for queue capacity.
    ///
    /// # Errors
    /// Returns `TryEnqueueError::Closed` when shutdown has started, otherwise
    /// `TryEnqueueError::Full` when the queue has no free slot.
    pub fn try_enqueue_durable(
        &self,
        write: DurableWrite,
    ) -> Result<DurableWriteHandle, TryEnqueueError> {
        if self.inner.shared.lock().closing {
            return Err(TryEnqueueError::Closed(write));
        }
        let slot = match self.inner.shared.capacity.try_acquire() {
            Ok(slot) => slot,
            Err(TryAcquireError::NoPermits) => return Err(TryEnqueueError::Full(write)),
            Err(TryAcquireError::Closed) => return Err(TryEnqueueError::Closed(write)),
        };
        let handle = self.push_durable(write).map_err(TryEnqueueError::Closed)?;
        slot.forget();
        Ok(handle)
    }

    /// Enqueue a durable low-frequency write from a background thread,
    /// blocking off the UI thread until a queue slot frees, and return its
    /// commit acknowledgement handle.
    ///
    /// # Errors
    /// Returns `StoreError::Closed` if the store closes before the write
    /// enters the queue, including while waiting for a slot.
    pub fn enqueue_durable_blocking(
        &self,
        write: DurableWrite,
    ) -> Result<DurableWriteHandle, StoreError> {
        let mut state = self.inner.shared.lock();
        loop {
            if state.closing {
                return Err(StoreError::Closed);
            }
            match self.inner.shared.capacity.try_acquire() {
                Ok(slot) => {
                    let handle = Self::push_durable_locked(&mut state, write);
                    drop(state);
                    self.inner.shared.work.notify_one();
                    slot.forget();
                    return Ok(handle);
                }
                Err(TryAcquireError::NoPermits) => {
                    state = self
                        .inner
                        .shared
                        .slot_freed
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                Err(TryAcquireError::Closed) => return Err(StoreError::Closed),
            }
        }
    }

    /// Queue a durable write whose slot the caller already holds. Returns the
    /// write when the store has closed.
    fn push_durable(&self, write: DurableWrite) -> Result<DurableWriteHandle, DurableWrite> {
        let mut state = self.inner.shared.lock();
        if state.closing {
            return Err(write);
        }
        let handle = Self::push_durable_locked(&mut state, write);
        drop(state);
        self.inner.shared.work.notify_one();
        Ok(handle)
    }

    fn push_durable_locked(state: &mut State, write: DurableWrite) -> DurableWriteHandle {
        let seq = state.alloc_seq();
        let id = DurableWriteId(seq);
        let (ack_tx, ack_rx) = oneshot::channel();
        state.durable.push_back(QueuedDurable {
            id,
            seq,
            write,
            ack_tx,
        });
        DurableWriteHandle { id, ack_rx }
    }

    /// Snapshot current queue lengths and coalescing/commit counters without
    /// blocking on disk I/O.
    #[must_use]
    pub fn metrics(&self) -> StoreMetrics {
        let state = self.inner.shared.lock();
        let (in_flight_coalesced, in_flight_durable) = match state.in_flight {
            InFlight::None => (0, 0),
            InFlight::Coalesced(keys) => (usize::try_from(keys).unwrap_or(usize::MAX), 0),
            InFlight::Durable(_) => (0, 1),
        };
        StoreMetrics {
            pending_coalesced_keys: state.coalesced.len() + in_flight_coalesced,
            pending_durable_writes: state.durable.len() + in_flight_durable,
            coalesced_overwrites: state.coalesced.overwrites,
            evicted_coalesced_keys: state.coalesced.evicted,
            committed_coalesced_writes: state.committed_coalesced,
            committed_durable_writes: state.committed_durable,
            lost_coalesced_writes: state.lost_coalesced,
            lost_durable_writes: count(state.lost_durable.len()),
        }
    }

    /// Stop accepting writes, flush what is queued until `timeout` passes, and
    /// report every accepted write that did not commit. Later calls return
    /// the first call's report.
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

    /// Read display-only presentation history for one host, newest viewed
    /// first. A presentation with only a last-viewed time and no name yet is
    /// left out.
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
                 WHERE host_id = ?1 AND display_name IS NOT NULL AND backend IS NOT NULL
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

/// Marks the writer finished however its thread ends, so a panic cannot leave
/// producers submitting to a writer that is gone or shutdown waiting on it.
struct WriterExit(Arc<Shared>);

impl Drop for WriterExit {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.closing = true;
        // A writer that returns normally has emptied both queues. One that
        // unwinds leaves work nothing will commit.
        state.abandon_queued(&StoreError::Closed);
        match std::mem::replace(&mut state.in_flight, InFlight::None) {
            InFlight::None => {}
            InFlight::Coalesced(keys) => state.lost_coalesced += keys,
            InFlight::Durable(id) => {
                state.lost_durable.insert(id);
            }
        }
        state.writer_finished = true;
        drop(state);
        self.0.capacity.close();
        self.0.slot_freed.notify_all();
        self.0.finished.notify_all();
    }
}

fn run_writer(
    connection: Connection,
    shared: &Arc<Shared>,
    max_coalesced_batch: usize,
    hooks: &WriterHooks,
) {
    let _exit = WriterExit(Arc::clone(shared));
    // Bound after the exit guard so it drops first: the writer reports
    // finished only once the database is closed, which can checkpoint the WAL.
    let mut connection = connection;

    while let Some(work) = next_work(shared, max_coalesced_batch) {
        match work {
            Work::Coalesced(batch) => {
                hooks.before_coalesced_batch();
                let keys = count(batch.len());
                let result = if shared.lock().past_deadline() {
                    Err(StoreError::ShutdownTimeout)
                } else {
                    apply_coalesced_batch(&mut connection, &batch)
                };
                let mut state = shared.lock();
                state.in_flight = InFlight::None;
                if result.is_ok() {
                    state.committed_coalesced += keys;
                } else {
                    state.lost_coalesced += keys;
                }
            }
            Work::Durable(durable) => {
                hooks.before_durable_write();
                // A write taken before the deadline must not start after it:
                // by then shutdown has reported it uncommitted, and a newer
                // store may own the database.
                let result = if shared.lock().past_deadline() {
                    Err(StoreError::ShutdownTimeout)
                } else {
                    apply_durable_write(&mut connection, &durable.write)
                };
                {
                    let mut state = shared.lock();
                    state.in_flight = InFlight::None;
                    if result.is_ok() {
                        state.committed_durable += 1;
                    } else {
                        state.lost_durable.insert(durable.id);
                    }
                }
                let _ = durable.ack_tx.send(result);
            }
        }
    }
}

/// Wait for and take the next write, in submission order across both queues.
/// Returns `None` when the store is closing and nothing is left, or the
/// shutdown deadline has passed.
fn next_work(shared: &Shared, max_coalesced_batch: usize) -> Option<Work> {
    let mut state = shared.lock();
    loop {
        if state.past_deadline() {
            state.abandon_queued(&StoreError::ShutdownTimeout);
            return None;
        }
        // Coalesced writes submitted before the next durable write commit
        // first. Reading the durable queue and taking the batch under one
        // lock keeps a write submitted in between on the right side.
        let before = state.durable.front().map(|durable| durable.seq);
        let batch = state.coalesced.drain_up_to(before, max_coalesced_batch);
        if !batch.is_empty() {
            state.in_flight = InFlight::Coalesced(count(batch.len()));
            return Some(Work::Coalesced(batch));
        }
        if let Some(durable) = state.durable.pop_front() {
            shared.capacity.add_permits(1);
            shared.slot_freed.notify_one();
            state.in_flight = InFlight::Durable(durable.id);
            return Some(Work::Durable(durable));
        }
        if state.closing {
            return None;
        }
        state = shared
            .work
            .wait(state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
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

fn delete_keyed(
    tx: &rusqlite::Transaction<'_>,
    table: &'static str,
    column: &'static str,
    key: &str,
) -> Result<(), StoreError> {
    tx.execute(
        &format!("DELETE FROM {table} WHERE {column} = ?1"),
        params![key],
    )
    .map_err(|error| StoreError::Database(format!("delete {table}: {error}")))?;
    Ok(())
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
        CoalescedWrite::ClearWindowGeometry { window_key } => {
            delete_keyed(tx, "window_geometry", "window_key", window_key)?;
        }
        CoalescedWrite::ClearSceneSelection { scene_key } => {
            delete_keyed(tx, "scene_selection", "scene_key", scene_key)?;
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
            // A view can be the first thing recorded about a presentation.
            tx.execute(
                "INSERT INTO presentation_history (host_id, scoped_key, last_viewed_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(host_id, scoped_key) DO UPDATE SET
                     last_viewed_at_ms = excluded.last_viewed_at_ms",
                params![host_id, scoped_key, last_viewed_at_ms],
            )
            .map_err(|error| StoreError::Database(format!("upsert last_viewed: {error}")))?;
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
