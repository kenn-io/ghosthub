use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tempfile::tempdir;

use crate::writer::{WriteHook, WriterHooks};
use crate::{
    CoalescedWrite, DurableRecord, DurableWrite, PersistedBackend, PersistenceStore,
    PresentationHistoryRecord, SceneSelectionRecord, StoreConfig, StoreError, TryEnqueueError,
    WindowGeometryRecord,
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

    fn wait_entered(&self, count: usize, timeout: Duration) {
        let deadline = Instant::now() + timeout;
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

#[test]
fn wal_mode_enabled_and_records_persist_across_reopen() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("state").join("ghosthub.db");

    let store = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");

    store.submit_coalesced(geometry("main", 1440, 100)).unwrap();
    store
        .submit_coalesced(selection("main", "dev-shell", 101))
        .unwrap();
    store
        .submit_coalesced(CoalescedWrite::PresentationHistory(
            PresentationHistoryRecord {
                host_id: "local".to_owned(),
                scoped_key: "tmux:dev-shell".to_owned(),
                display_name: "dev-shell".to_owned(),
                backend: PersistedBackend::Tmux,
                last_viewed_at_ms: 102,
            },
        ))
        .unwrap();
    store
        .submit_coalesced(CoalescedWrite::LastViewed {
            host_id: "local".to_owned(),
            scoped_key: "tmux:dev-shell".to_owned(),
            last_viewed_at_ms: 250,
        })
        .unwrap();

    let handle = store
        .try_enqueue_durable(durable_upsert("agent_ack", "local:$1", r#"{"ts":99}"#, 103))
        .unwrap();
    handle.wait_blocking().unwrap();

    let report = store.shutdown(Duration::from_secs(2));
    assert!(report.completed_before_deadline);
    assert!(report.uncommitted_durable_writes.is_empty());
    assert_eq!(report.dropped_coalesced_keys, 0);

    let reopened = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    assert_eq!(reopened.journal_mode().unwrap().to_ascii_lowercase(), "wal");

    let geometries = reopened.load_window_geometries().unwrap();
    assert_eq!(geometries.len(), 1);
    assert_eq!(geometries[0].width, 1440);

    let selections = reopened.load_scene_selections().unwrap();
    assert_eq!(selections.len(), 1);
    assert_eq!(selections[0].session_name, "dev-shell");

    let history = reopened.load_presentation_history("local").unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].last_viewed_at_ms, 250);

    let record = reopened
        .load_durable_record("agent_ack", "local:$1")
        .unwrap()
        .expect("durable record persisted");
    assert_eq!(record.value_json, r#"{"ts":99}"#);

    let second_report = reopened.shutdown(Duration::from_secs(2));
    assert!(second_report.completed_before_deadline);
}

#[test]
fn stalled_writer_keeps_ui_submissions_nonblocking_latest_value_and_bounded() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("stalled.db");
    let gate = Gate::new();

    let config = StoreConfig {
        durable_queue_capacity: 8,
        max_coalesced_keys: 16,
        max_coalesced_batch: 64,
    };
    let store = PersistenceStore::open_with_hooks(
        &db_path,
        config,
        WriterHooks {
            before_coalesced_batch: Some(gate.hook()),
            before_durable_write: None,
        },
    )
    .unwrap();

    // Trigger one batch so the writer enters and stalls inside the hook.
    store.submit_coalesced(geometry("seed", 800, 1)).unwrap();
    gate.wait_entered(1, Duration::from_secs(2));

    // Blast high-frequency updates while the writer is completely stalled.
    let started = Instant::now();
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
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "UI coalesced submissions must stay nonblocking even while writer is stalled"
    );

    let mid_metrics = store.metrics();
    assert_eq!(mid_metrics.pending_coalesced_keys, 2);
    assert_eq!(mid_metrics.coalesced_overwrites, 1_999 + 499);

    // Flood more distinct keys than max_coalesced_keys to prove bounded memory.
    for i in 0..40_u32 {
        store
            .submit_coalesced(geometry(&format!("extra-{i}"), 1000 + i, i64::from(i)))
            .unwrap();
    }
    let bounded_metrics = store.metrics();
    assert!(
        bounded_metrics.pending_coalesced_keys <= config.max_coalesced_keys,
        "pending coalesced keys ({}) exceeded cap ({})",
        bounded_metrics.pending_coalesced_keys,
        config.max_coalesced_keys
    );
    assert!(bounded_metrics.evicted_coalesced_keys >= 26);

    // Re-submit final values for "main" so they survive eviction and land cleanly.
    store
        .submit_coalesced(geometry("main", 2_000, 9999))
        .unwrap();
    store
        .submit_coalesced(selection("main", "session-final", 9999))
        .unwrap();

    gate.release();
    let report = store.shutdown(Duration::from_secs(5));
    assert!(report.completed_before_deadline);

    let reopened = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    let main_geom = reopened
        .load_window_geometries()
        .unwrap()
        .into_iter()
        .find(|item| item.window_key == "main")
        .expect("main geometry committed");
    assert_eq!(main_geom.width, 2_000);
    assert_eq!(main_geom.updated_at_ms, 9999);

    let main_sel = reopened
        .load_scene_selections()
        .unwrap()
        .into_iter()
        .find(|item| item.scene_key == "main")
        .expect("main selection committed");
    assert_eq!(main_sel.session_name, "session-final");
}

#[test]
fn durable_writes_enforce_async_backpressure_fifo_order_and_coalesced_ordering() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("durable.db");
    let gate = Gate::new();

    let config = StoreConfig {
        durable_queue_capacity: 2,
        max_coalesced_keys: 32,
        max_coalesced_batch: 32,
    };
    let store = PersistenceStore::open_with_hooks(
        &db_path,
        config,
        WriterHooks {
            before_coalesced_batch: None,
            before_durable_write: Some(gate.hook()),
        },
    )
    .unwrap();

    // Queue D1 so the writer picks it up and stalls before committing.
    let d1 = store
        .try_enqueue_durable(durable_upsert("seq", "k", r#""step-1""#, 1))
        .unwrap();
    gate.wait_entered(1, Duration::from_secs(2));

    // Fill the bounded capacity-2 queue with D2 and D3.
    let d2 = store
        .try_enqueue_durable(durable_upsert("seq", "k", r#""step-2""#, 2))
        .unwrap();
    let d3 = store
        .try_enqueue_durable(durable_upsert("seq", "k", r#""step-3""#, 3))
        .unwrap();

    // Queue is now at exact capacity: try_enqueue_durable must fail immediately.
    let full_err = store
        .try_enqueue_durable(durable_upsert("seq", "k", r#""step-4""#, 4))
        .err()
        .expect("full bounded queue must reject nonblocking enqueue");
    assert!(matches!(full_err, TryEnqueueError::Full(_)));

    // Async enqueue_durable must exert backpressure without blocking a thread,
    // then complete once the writer drains capacity.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();

    rt.block_on(async {
        let store_for_task = store.clone();
        let d4_task = tokio::spawn(async move {
            let handle = store_for_task
                .enqueue_durable(durable_upsert("seq", "k", r#""step-4""#, 4))
                .await
                .unwrap();
            handle.wait().await.unwrap();
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(
            !d4_task.is_finished(),
            "async durable enqueue must stay parked under backpressure while queue is full"
        );

        gate.release();

        d1.wait().await.unwrap();
        d2.wait().await.unwrap();
        d3.wait().await.unwrap();
        d4_task.await.unwrap();
    });

    let report = store.shutdown(Duration::from_secs(5));
    assert!(report.completed_before_deadline);

    let reopened = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    // Strict FIFO order ensures step-4 won over steps 1..3.
    let final_val = reopened.load_durable_record("seq", "k").unwrap().unwrap();
    assert_eq!(final_val.value_json, r#""step-4""#);
}

#[test]
fn ordering_between_coalesced_and_durable_writes_is_preserved() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("ordering.db");
    let store = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();

    rt.block_on(async {
        // 1) Coalesced history BEFORE durable clear -> cleared.
        store
            .submit_coalesced(CoalescedWrite::PresentationHistory(
                PresentationHistoryRecord {
                    host_id: "host-a".to_owned(),
                    scoped_key: "tmux:before".to_owned(),
                    display_name: "before".to_owned(),
                    backend: PersistedBackend::Tmux,
                    last_viewed_at_ms: 10,
                },
            ))
            .unwrap();
        let clear_a = store
            .enqueue_durable(DurableWrite::ClearPresentationHistoryForHost {
                host_id: "host-a".to_owned(),
            })
            .await
            .unwrap();
        clear_a.wait().await.unwrap();

        // 2) Durable clear BEFORE coalesced history -> later coalesced record survives.
        let clear_b = store
            .enqueue_durable(DurableWrite::ClearPresentationHistoryForHost {
                host_id: "host-b".to_owned(),
            })
            .await
            .unwrap();
        store
            .submit_coalesced(CoalescedWrite::PresentationHistory(
                PresentationHistoryRecord {
                    host_id: "host-b".to_owned(),
                    scoped_key: "tmux:after".to_owned(),
                    display_name: "after".to_owned(),
                    backend: PersistedBackend::Tmux,
                    last_viewed_at_ms: 20,
                },
            ))
            .unwrap();
        clear_b.wait().await.unwrap();
    });

    let report = store.shutdown(Duration::from_secs(5));
    assert!(report.completed_before_deadline);

    let reopened = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    assert!(
        reopened
            .load_presentation_history("host-a")
            .unwrap()
            .is_empty()
    );
    let host_b = reopened.load_presentation_history("host-b").unwrap();
    assert_eq!(host_b.len(), 1);
    assert_eq!(host_b[0].scoped_key, "tmux:after");
}

#[test]
fn bounded_shutdown_reports_uncommitted_durable_writes_when_writer_is_stalled() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("shutdown-timeout.db");
    let gate = Gate::new();

    let store = PersistenceStore::open_with_hooks(
        &db_path,
        StoreConfig {
            durable_queue_capacity: 4,
            max_coalesced_keys: 16,
            max_coalesced_batch: 16,
        },
        WriterHooks {
            before_coalesced_batch: None,
            before_durable_write: Some(gate.hook()),
        },
    )
    .unwrap();

    let d1 = store
        .try_enqueue_durable(durable_upsert("ns", "k1", "1", 1))
        .unwrap();
    gate.wait_entered(1, Duration::from_secs(2));

    let d2 = store
        .try_enqueue_durable(durable_upsert("ns", "k2", "2", 2))
        .unwrap();
    let d3 = store
        .try_enqueue_durable(durable_upsert("ns", "k3", "3", 3))
        .unwrap();
    store.submit_coalesced(geometry("main", 1200, 3)).unwrap();

    let started = Instant::now();
    let report = store.shutdown(Duration::from_millis(80));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "shutdown must honor its bounded flush deadline"
    );
    assert!(!report.completed_before_deadline);
    assert_eq!(
        report.uncommitted_durable_writes,
        vec![d1.id(), d2.id(), d3.id()]
    );
    assert_eq!(report.dropped_coalesced_keys, 1);

    // Submissions after shutdown begins are rejected immediately.
    assert_eq!(
        store.submit_coalesced(geometry("main", 1300, 4)),
        Err(StoreError::Closed)
    );
    assert!(matches!(
        store.try_enqueue_durable(durable_upsert("ns", "k4", "4", 4)),
        Err(TryEnqueueError::Closed(_))
    ));

    // Release the stalled hook so the writer finishes tearing down cleanly and
    // fails the remaining queued durable writes with ShutdownTimeout.
    gate.release();
    assert_eq!(d2.wait_blocking(), Err(StoreError::ShutdownTimeout));
    assert_eq!(d3.wait_blocking(), Err(StoreError::ShutdownTimeout));
}

#[test]
fn pre_release_schema_reset_rebuilds_older_user_version_cleanly() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy.db");

    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE window_geometry (obsolete_col TEXT PRIMARY KEY);
             INSERT INTO window_geometry (obsolete_col) VALUES ('stale');
             PRAGMA user_version = 0;",
        )
        .unwrap();
    }

    let store = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    store.submit_coalesced(geometry("main", 1280, 10)).unwrap();
    let report = store.shutdown(Duration::from_secs(2));
    assert!(report.completed_before_deadline);

    let reopened = PersistenceStore::open(&db_path, StoreConfig::default()).unwrap();
    let geometries = reopened.load_window_geometries().unwrap();
    assert_eq!(geometries.len(), 1);
    assert_eq!(geometries[0].width, 1280);
}
