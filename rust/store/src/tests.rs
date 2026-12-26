use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use tempfile::tempdir;

use crate::writer::{WriteHook, WriterHooks};
use crate::{
    CoalescedWrite, DurableRecord, DurableWrite, PRE_RELEASE_SCHEMA_VERSION, PersistedBackend,
    PersistenceStore, PresentationHistoryRecord, SceneSelectionRecord, StoreConfig, StoreError,
    TryEnqueueError, WindowGeometryRecord,
};

struct Gate {
    state: Mutex<GateState>,
    condvar: Condvar,
}

struct GateState {
    entered: usize,
    released: bool,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(GateState {
                entered: 0,
                released: false,
            }),
            condvar: Condvar::new(),
        })
    }

    fn hook(self: &Arc<Self>) -> WriteHook {
        let gate = Arc::clone(self);
        Arc::new(move |_| {
            let mut state = gate.state.lock().unwrap();
            state.entered += 1;
            gate.condvar.notify_all();
            while !state.released {
                state = gate.condvar.wait(state).unwrap();
            }
        })
    }

    /// Block until the writer has stalled in the hook `count` times. The
    /// limit only stops a broken build from hanging the suite.
    fn wait_entered(&self, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut state = self.state.lock().unwrap();
        while state.entered < count {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for writer stall");
            let (guard, result) = self.condvar.wait_timeout(state, remaining).unwrap();
            state = guard;
            assert!(!result.timed_out(), "timed out waiting for writer stall");
        }
    }

    fn release(&self) {
        let mut state = self.state.lock().unwrap();
        state.released = true;
        self.condvar.notify_all();
    }
}

fn geometry(window_key: &str, width: u32, updated_at_ms: i64) -> CoalescedWrite {
    CoalescedWrite::WindowGeometry(WindowGeometryRecord {
        window_key: window_key.to_owned(),
        x: 40,
        y: 60,
        width,
        height: 900,
        updated_at_ms,
    })
}

fn selection(scene_key: &str, session_name: &str, updated_at_ms: i64) -> CoalescedWrite {
    CoalescedWrite::SceneSelection(SceneSelectionRecord {
        scene_key: scene_key.to_owned(),
        host_id: "local".to_owned(),
        endpoint: "linux".to_owned(),
        backend: PersistedBackend::Tmux,
        session_name: session_name.to_owned(),
        socket_name: None,
        worktree_path: None,
        worktree_generation: None,
        directory_path: None,
        updated_at_ms,
    })
}

fn durable_upsert(namespace: &str, key: &str, value_json: &str, ts: i64) -> DurableWrite {
    DurableWrite::UpsertRecord(DurableRecord {
        namespace: namespace.to_owned(),
        record_key: key.to_owned(),
        value_json: value_json.to_owned(),
        updated_at_ms: ts,
    })
}

fn history(host_id: &str, scoped_key: &str, last_viewed_at_ms: i64) -> CoalescedWrite {
    CoalescedWrite::PresentationHistory(PresentationHistoryRecord {
        host_id: host_id.to_owned(),
        scoped_key: scoped_key.to_owned(),
        display_name: scoped_key.to_owned(),
        backend: PersistedBackend::Tmux,
        last_viewed_at_ms,
    })
}

/// Long enough that only a broken build reaches it.
const GENEROUS: Duration = Duration::from_secs(30);

fn stalling(coalesced: Option<&Arc<Gate>>, durable: Option<&Arc<Gate>>) -> WriterHooks {
    WriterHooks {
        before_coalesced_batch: coalesced.map(Gate::hook),
        before_durable_write: durable.map(Gate::hook),
    }
}

fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

/// Writes commit in submission order, so everything submitted before this
/// returns is on disk.
fn flush(store: &PersistenceStore) {
    store
        .try_enqueue_durable(DurableWrite::DeleteRecord {
            namespace: "flush".to_owned(),
            record_key: "flush".to_owned(),
        })
        .unwrap()
        .wait_blocking()
        .unwrap();
}

#[test]
fn records_persist_across_reopen_in_wal_mode() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("state").join("ghosthub.db");

    let store = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");

    store.submit_coalesced(geometry("main", 1440, 100)).unwrap();
    store
        .submit_coalesced(selection("main", "dev-shell", 101))
        .unwrap();
    store
        .submit_coalesced(history("local", "tmux:dev-shell", 102))
        .unwrap();
    store
        .submit_coalesced(CoalescedWrite::LastViewed {
            host_id: "local".to_owned(),
            scoped_key: "tmux:dev-shell".to_owned(),
            last_viewed_at_ms: 250,
        })
        .unwrap();
    store
        .try_enqueue_durable(durable_upsert("agent_ack", "local:$1", r#"{"ts":99}"#, 103))
        .unwrap()
        .wait_blocking()
        .unwrap();

    let report = store.shutdown(GENEROUS);
    assert!(report.completed_before_deadline);
    assert!(report.uncommitted_durable_writes.is_empty());
    assert_eq!(report.dropped_coalesced_keys, 0);

    let reopened = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    assert_eq!(reopened.journal_mode().unwrap().to_ascii_lowercase(), "wal");
    assert_eq!(reopened.load_window_geometries().unwrap()[0].width, 1440);
    assert_eq!(
        reopened.load_scene_selections().unwrap()[0].session_name,
        "dev-shell"
    );
    let viewed = reopened.load_presentation_history("local").unwrap();
    assert_eq!(viewed.len(), 1);
    assert_eq!(viewed[0].last_viewed_at_ms, 250);
    let record = reopened
        .load_durable_record("agent_ack", "local:$1")
        .unwrap()
        .expect("durable record persisted");
    assert_eq!(record.value_json, r#"{"ts":99}"#);
}

#[test]
fn a_cleared_window_forgets_its_frame_and_session_and_keeps_the_others() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("ghosthub.db");
    let store = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    for (key, session) in [("main", "dev-shell"), ("window-2", "notes")] {
        store.submit_coalesced(geometry(key, 1440, 100)).unwrap();
        store
            .submit_coalesced(selection(key, session, 101))
            .unwrap();
    }
    store
        .submit_coalesced(CoalescedWrite::ClearWindowGeometry {
            window_key: "window-2".to_owned(),
        })
        .unwrap();
    store
        .submit_coalesced(CoalescedWrite::ClearSceneSelection {
            scene_key: "window-2".to_owned(),
        })
        .unwrap();
    assert!(store.shutdown(GENEROUS).completed_before_deadline);

    let reopened = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    let frames: Vec<_> = reopened
        .load_window_geometries()
        .unwrap()
        .into_iter()
        .map(|record| record.window_key)
        .collect();
    let sessions: Vec<_> = reopened
        .load_scene_selections()
        .unwrap()
        .into_iter()
        .map(|record| (record.scene_key, record.session_name))
        .collect();
    assert_eq!(frames, ["main"]);
    assert_eq!(sessions, [("main".to_owned(), "dev-shell".to_owned())]);
}

#[test]
fn a_view_recorded_before_the_presentation_is_named_keeps_its_time() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("viewed.db");
    let store = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();

    store
        .submit_coalesced(CoalescedWrite::LastViewed {
            host_id: "local".to_owned(),
            scoped_key: "tmux:new".to_owned(),
            last_viewed_at_ms: 250,
        })
        .unwrap();
    flush(&store);

    // Nothing to show until the presentation has a name.
    assert!(store.load_presentation_history("local").unwrap().is_empty());
    let saved: i64 = rusqlite::Connection::open(&db_path)
        .unwrap()
        .query_row(
            "SELECT last_viewed_at_ms FROM presentation_history
             WHERE host_id = 'local' AND scoped_key = 'tmux:new'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(saved, 250);
}

#[test]
fn a_stalled_writer_never_blocks_ui_submissions_and_keeps_the_latest_value_per_key() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("stalled.db");
    let gate = Gate::new();
    let config = StoreConfig {
        durable_queue_capacity: 8,
        max_coalesced_keys: 16,
        max_coalesced_batch: 64,
    };
    let store =
        PersistenceStore::open_with_hooks(&db_path, config, stalling(Some(&gate), None)).unwrap();

    // The writer takes this one write and stalls before the database.
    store.submit_coalesced(geometry("seed", 800, 1)).unwrap();
    gate.wait_entered(1);

    // These calls return while the writer is stalled; a submission that
    // waited for it would hang here.
    for width in 1_u32..=2_000 {
        store
            .submit_coalesced(geometry("main", width, i64::from(width)))
            .unwrap();
    }
    for i in 1_u32..=500 {
        store
            .submit_coalesced(selection("main", &format!("session-{i}"), i64::from(i)))
            .unwrap();
    }
    let metrics = store.metrics();
    assert_eq!(
        metrics.pending_coalesced_keys, 3,
        "two queued keys and the stalled seed"
    );
    assert_eq!(metrics.coalesced_overwrites, 1_999 + 499);

    // More distinct keys than the cap evict the oldest, which are "main".
    for i in 0..40_u32 {
        store
            .submit_coalesced(geometry(&format!("extra-{i}"), 1000 + i, i64::from(i)))
            .unwrap();
    }
    let bounded = store.metrics();
    assert_eq!(
        bounded.pending_coalesced_keys,
        config.max_coalesced_keys + 1
    );
    assert_eq!(bounded.evicted_coalesced_keys, 26);

    // After eviction, a key still keeps only its latest value.
    store
        .submit_coalesced(geometry("main", 1_999, 9_998))
        .unwrap();
    store
        .submit_coalesced(selection("main", "session-penultimate", 9_998))
        .unwrap();
    let replaced = store
        .submit_coalesced(geometry("main", 2_000, 9_999))
        .unwrap();
    assert!(replaced.overwritten);
    let replaced = store
        .submit_coalesced(selection("main", "session-final", 9_999))
        .unwrap();
    assert!(replaced.overwritten);

    gate.release();
    assert!(store.shutdown(GENEROUS).completed_before_deadline);

    let reopened = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    let main = reopened
        .load_window_geometries()
        .unwrap()
        .into_iter()
        .find(|item| item.window_key == "main")
        .expect("main geometry committed");
    assert_eq!((main.width, main.updated_at_ms), (2_000, 9_999));
    let main = reopened
        .load_scene_selections()
        .unwrap()
        .into_iter()
        .find(|item| item.scene_key == "main")
        .expect("main selection committed");
    assert_eq!(main.session_name, "session-final");
}

#[test]
fn a_full_durable_queue_holds_producers_until_the_writer_takes_a_write() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("backpressure.db");
    let gate = Gate::new();
    let config = StoreConfig {
        durable_queue_capacity: 2,
        ..StoreConfig::default()
    };
    let store =
        PersistenceStore::open_with_hooks(&db_path, config, stalling(None, Some(&gate))).unwrap();

    // The writer takes the first write, freeing its slot, and stalls.
    let first = store
        .try_enqueue_durable(durable_upsert("order", "value", "1", 1))
        .unwrap();
    gate.wait_entered(1);
    let second = store
        .try_enqueue_durable(durable_upsert("order", "doomed", "2", 2))
        .unwrap();
    let third = store
        .try_enqueue_durable(DurableWrite::DeleteNamespace {
            namespace: "order".to_owned(),
        })
        .unwrap();

    // Both slots are taken: the nonblocking call hands the write back, and
    // the waiting call stays pending.
    let last = durable_upsert("order", "value", "4", 4);
    let Err(TryEnqueueError::Full(last)) = store.try_enqueue_durable(last) else {
        panic!("a full queue must refuse a nonblocking enqueue");
    };
    let mut waiting = Box::pin(store.enqueue_durable(last));
    assert!(poll_once(waiting.as_mut()).is_pending());

    gate.release();
    let fourth = block_on(waiting).unwrap();
    for handle in [first, second, third, fourth] {
        handle.wait_blocking().unwrap();
    }

    // First in, first out: the delete removed what came before it only.
    let records = store.list_durable_records("order").unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(
        (
            records[0].record_key.as_str(),
            records[0].value_json.as_str()
        ),
        ("value", "4")
    );
    assert!(store.shutdown(GENEROUS).completed_before_deadline);
}

#[test]
fn writes_commit_in_submission_order_across_both_queues() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("ordering.db");
    let gate = Gate::new();
    let store = PersistenceStore::open_with_hooks(
        &db_path,
        StoreConfig::default(),
        stalling(Some(&gate), None),
    )
    .unwrap();
    store.submit_coalesced(geometry("seed", 800, 1)).unwrap();
    gate.wait_entered(1);

    // Queued while the writer is stalled: a view, then a clear of that
    // host's history, then another view.
    store
        .submit_coalesced(history("local", "tmux:before", 10))
        .unwrap();
    let clear = store
        .try_enqueue_durable(DurableWrite::ClearPresentationHistoryForHost {
            host_id: "local".to_owned(),
        })
        .unwrap();
    store
        .submit_coalesced(history("local", "tmux:after", 20))
        .unwrap();

    gate.release();
    clear.wait_blocking().unwrap();
    assert!(store.shutdown(GENEROUS).completed_before_deadline);

    let reopened = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    let kept: Vec<_> = reopened
        .load_presentation_history("local")
        .unwrap()
        .into_iter()
        .map(|record| record.scoped_key)
        .collect();
    assert_eq!(kept, ["tmux:after"]);
}

#[test]
fn shutdown_at_its_deadline_reports_and_never_starts_what_did_not_commit() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("deadline.db");
    let gate = Gate::new();
    let store = PersistenceStore::open_with_hooks(
        &db_path,
        StoreConfig::default(),
        stalling(None, Some(&gate)),
    )
    .unwrap();

    let stalled = store
        .try_enqueue_durable(durable_upsert("owner", "value", "old", 1))
        .unwrap();
    gate.wait_entered(1);
    let queued = store
        .try_enqueue_durable(durable_upsert("owner", "other", "old", 2))
        .unwrap();
    store.submit_coalesced(geometry("main", 1440, 3)).unwrap();
    store
        .submit_coalesced(selection("main", "dev-shell", 4))
        .unwrap();

    let report = store.shutdown(Duration::ZERO);
    assert!(!report.completed_before_deadline);
    assert_eq!(
        report.uncommitted_durable_writes,
        [stalled.id(), queued.id()]
    );
    assert_eq!(report.dropped_coalesced_keys, 2);
    assert_eq!(store.shutdown(GENEROUS), report, "the first report stands");
    assert_eq!(
        store.submit_coalesced(geometry("main", 1, 5)),
        Err(StoreError::Closed)
    );

    // A newer store now owns the database.
    let newer = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    newer
        .try_enqueue_durable(durable_upsert("owner", "value", "new", 6))
        .unwrap()
        .wait_blocking()
        .unwrap();

    // The old writer wakes after its deadline. It must not start the write
    // it had taken, or it would put the old value back.
    gate.release();
    assert_eq!(stalled.wait_blocking(), Err(StoreError::ShutdownTimeout));
    assert_eq!(queued.wait_blocking(), Err(StoreError::ShutdownTimeout));
    let value = newer
        .load_durable_record("owner", "value")
        .unwrap()
        .unwrap();
    assert_eq!(value.value_json, "new");
    assert!(
        newer
            .load_durable_record("owner", "other")
            .unwrap()
            .is_none()
    );
    assert!(newer.load_window_geometries().unwrap().is_empty());
}

#[test]
fn shutdown_wakes_a_producer_waiting_for_queue_space() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("closing.db");
    let gate = Gate::new();
    let config = StoreConfig {
        durable_queue_capacity: 1,
        ..StoreConfig::default()
    };
    let store =
        PersistenceStore::open_with_hooks(&db_path, config, stalling(None, Some(&gate))).unwrap();
    let _stalled = store
        .try_enqueue_durable(durable_upsert("queue", "a", "1", 1))
        .unwrap();
    gate.wait_entered(1);
    let _queued = store
        .try_enqueue_durable(durable_upsert("queue", "b", "2", 2))
        .unwrap();
    let mut waiting = std::pin::pin!(store.enqueue_durable(durable_upsert("queue", "c", "3", 3)));
    assert!(poll_once(waiting.as_mut()).is_pending());

    let _ = store.shutdown(Duration::ZERO);

    assert!(matches!(
        poll_once(waiting.as_mut()),
        Poll::Ready(Err(StoreError::Closed))
    ));
    // Closed, not full, although the queue still holds a write.
    assert!(matches!(
        store.try_enqueue_durable(durable_upsert("queue", "d", "4", 4)),
        Err(TryEnqueueError::Closed(_))
    ));
    gate.release();
}

#[test]
fn a_database_failure_reaches_the_handle_the_metrics_and_the_shutdown_report() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("failing.db");
    let gate = Gate::new();
    let store = PersistenceStore::open_with_hooks(
        &db_path,
        StoreConfig::default(),
        stalling(Some(&gate), None),
    )
    .unwrap();
    store
        .submit_coalesced(selection("first", "committed", 1))
        .unwrap();
    gate.wait_entered(1);

    // The next batch holds a write that will fail and one that would not.
    store
        .submit_coalesced(selection("second", "rolled-back", 2))
        .unwrap();
    store.submit_coalesced(geometry("main", 1440, 3)).unwrap();
    rusqlite::Connection::open(&db_path)
        .unwrap()
        .execute_batch("DROP TABLE window_geometry; DROP TABLE durable_records;")
        .unwrap();
    gate.release();

    let failed = store
        .try_enqueue_durable(durable_upsert("agent_ack", "local:$1", "{}", 4))
        .unwrap();
    let failed_id = failed.id();
    assert!(matches!(
        failed.wait_blocking(),
        Err(StoreError::Database(_))
    ));

    let metrics = store.metrics();
    assert_eq!(metrics.committed_coalesced_writes, 1);
    assert_eq!(metrics.lost_coalesced_writes, 2);
    assert_eq!(metrics.lost_durable_writes, 1);

    // The flush finished in time, but not everything accepted is on disk.
    let report = store.shutdown(GENEROUS);
    assert!(!report.completed_before_deadline);
    assert_eq!(report.uncommitted_durable_writes, [failed_id]);
    assert_eq!(report.dropped_coalesced_keys, 2);
    let saved: Vec<_> = store
        .load_scene_selections()
        .unwrap()
        .into_iter()
        .map(|record| record.scene_key)
        .collect();
    assert_eq!(
        saved,
        ["first"],
        "a failed batch commits none of its writes"
    );
}

#[test]
fn a_writer_that_panics_closes_the_store_and_reports_its_write() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("panic.db");
    let store = PersistenceStore::open_with_hooks(
        &db_path,
        StoreConfig::default(),
        WriterHooks {
            before_coalesced_batch: None,
            before_durable_write: Some(Arc::new(|_| panic!("injected writer failure"))),
        },
    )
    .unwrap();

    let lost = store
        .try_enqueue_durable(durable_upsert("agent_ack", "local:$1", "{}", 1))
        .unwrap();
    let lost_id = lost.id();
    assert_eq!(lost.wait_blocking(), Err(StoreError::Closed));

    // Shutdown hears that the writer is gone instead of waiting it out.
    let report = store.shutdown(GENEROUS);
    assert!(!report.completed_before_deadline);
    assert_eq!(report.uncommitted_durable_writes, [lost_id]);
    assert_eq!(
        store.submit_coalesced(geometry("main", 1440, 2)),
        Err(StoreError::Closed)
    );
    assert!(matches!(
        block_on(store.enqueue_durable(durable_upsert("agent_ack", "local:$2", "{}", 3))),
        Err(StoreError::Closed)
    ));
}

#[test]
fn an_older_pre_release_schema_is_rebuilt() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy.db");
    rusqlite::Connection::open(&db_path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE window_geometry (obsolete_col TEXT PRIMARY KEY);
             INSERT INTO window_geometry (obsolete_col) VALUES ('stale');
             PRAGMA user_version = 0;",
        )
        .unwrap();

    let store = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    store.submit_coalesced(geometry("main", 1280, 10)).unwrap();
    assert!(store.shutdown(GENEROUS).completed_before_deadline);

    let reopened = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    let geometries = reopened.load_window_geometries().unwrap();
    assert_eq!(geometries.len(), 1);
    assert_eq!(geometries[0].width, 1280);
}

#[test]
fn a_database_from_a_newer_build_is_refused_and_left_as_it_was() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("newer.db");
    let newer = PRE_RELEASE_SCHEMA_VERSION + 1;
    let raw = rusqlite::Connection::open(&db_path).unwrap();
    raw.execute_batch(&format!(
        "CREATE TABLE window_geometry (window_key TEXT PRIMARY KEY, future_col TEXT);
         INSERT INTO window_geometry VALUES ('main', 'kept');
         PRAGMA user_version = {newer};"
    ))
    .unwrap();

    let Err(error) = PersistenceStore::open(&db_path, StoreConfig::default()) else {
        panic!("a newer schema must not open");
    };
    assert!(matches!(error, StoreError::Database(_)), "{error}");

    let version: i32 = raw
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, newer);
    let kept: String = raw
        .query_row("SELECT future_col FROM window_geometry", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(kept, "kept");
}

#[test]
fn several_stores_can_open_a_current_database_at_once() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("shared.db");
    drop(PersistenceStore::open(&db_path, StoreConfig::default()).unwrap());

    let start = Arc::new(Barrier::new(8));
    let openers: Vec<_> = (0..8)
        .map(|_| {
            let start = Arc::clone(&start);
            let db_path = db_path.clone();
            std::thread::spawn(move || {
                start.wait();
                PersistenceStore::open(&db_path, StoreConfig::default()).map(drop)
            })
        })
        .collect();
    for opener in openers {
        opener.join().unwrap().unwrap();
    }
}

#[test]
fn enqueue_durable_blocking_waits_for_full_queue_and_commits() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("blocking-backpressure.db");
    let gate = Gate::new();
    let store = PersistenceStore::open_with_hooks(
        &db_path,
        StoreConfig {
            durable_queue_capacity: 1,
            ..StoreConfig::default()
        },
        stalling(None, Some(&gate)),
    )
    .unwrap();

    // First write enters the writer and blocks at the gate; second fills the
    // single durable queue slot.
    let first = store
        .try_enqueue_durable(durable_upsert("agent_ack", "k", "{\"a\":1}", 1))
        .unwrap();
    gate.wait_entered(1);
    let second = store
        .try_enqueue_durable(durable_upsert("agent_ack", "k", "{\"a\":2}", 2))
        .unwrap();
    assert!(matches!(
        store.try_enqueue_durable(durable_upsert("agent_ack", "k", "{\"a\":3}", 3)),
        Err(TryEnqueueError::Full(_))
    ));

    // Blocking enqueue waits for a slot and commits after the gate releases.
    let producer_store = store.clone();
    let producer = std::thread::spawn(move || {
        producer_store
            .enqueue_durable_blocking(durable_upsert("agent_ack", "k", "{\"a\":3}", 3))
            .unwrap()
            .wait_blocking()
            .unwrap();
    });
    gate.release();
    first.wait_blocking().unwrap();
    second.wait_blocking().unwrap();
    producer.join().unwrap();

    let saved = store
        .load_durable_record("agent_ack", "k")
        .unwrap()
        .unwrap();
    assert_eq!(saved.value_json, "{\"a\":3}");
    assert!(store.shutdown(GENEROUS).completed_before_deadline);
}
