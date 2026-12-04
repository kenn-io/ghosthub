//! Nonblocking `SQLite` WAL persistence store for the Rust Ghosthub apps.
//!
//! All database writes run on one writer task behind a bounded, non-lossy MPSC
//! queue for durable writes and an in-memory latest-value coalescing buffer for
//! high-frequency UI state. Persisted records hold attach-only descriptors and
//! display-only history—never creation, repair, kill, or SSH lease authority.

mod records;
mod schema;
mod writer;

#[cfg(test)]
mod tests;

pub use records::{
    CoalesceKey, CoalescedWrite, DurableRecord, DurableWrite, DurableWriteId, PersistedBackend,
    PresentationHistoryRecord, SceneSelectionRecord, WindowGeometryRecord,
};
pub use schema::PRE_RELEASE_SCHEMA_VERSION;
pub use writer::{
    CoalesceSubmission, DurableWriteHandle, PersistenceStore, ShutdownReport, StoreConfig,
    StoreError, StoreMetrics, TryEnqueueError,
};
