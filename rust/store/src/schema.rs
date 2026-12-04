//! Pre-1.0 `SQLite` WAL schema bootstrap for the Rust Ghosthub store.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};

use crate::StoreError;

/// Current pre-release `SQLite` schema version. Pre-1.0 databases with a smaller
/// `user_version` are reset cleanly rather than migrated.
pub const PRE_RELEASE_SCHEMA_VERSION: i32 = 1;

const MANAGED_TABLES: &[&str] = &[
    "window_geometry",
    "scene_selection",
    "presentation_history",
    "durable_records",
];

/// Open the single writer `SQLite` connection in WAL mode and bootstrap schema.
pub(crate) fn open_writer_connection(path: &Path) -> Result<Connection, StoreError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            StoreError::Io(format!(
                "create store directory {}: {error}",
                parent.display()
            ))
        })?;
    }
    let mut connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| StoreError::Database(format!("open store {}: {error}", path.display())))?;

    configure_wal_connection(&connection)?;
    bootstrap_schema(&mut connection)?;
    Ok(connection)
}

/// Open a read-only `SQLite` connection for concurrent WAL reads.
pub(crate) fn open_reader_connection(path: &Path) -> Result<Connection, StoreError> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        StoreError::Database(format!("open store reader {}: {error}", path.display()))
    })?;
    connection
        .pragma_update(None, "busy_timeout", 5000_i64)
        .map_err(|error| StoreError::Database(format!("set reader busy_timeout: {error}")))?;
    Ok(connection)
}

fn configure_wal_connection(connection: &Connection) -> Result<(), StoreError> {
    let mode: String = connection
        .query_row("PRAGMA journal_mode = WAL;", [], |row| row.get(0))
        .map_err(|error| StoreError::Database(format!("enable WAL journal mode: {error}")))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::Database(format!(
            "SQLite refused WAL journal mode (got {mode})"
        )));
    }
    connection
        .execute_batch(
            "PRAGMA synchronous = NORMAL;\
             PRAGMA foreign_keys = ON;\
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|error| StoreError::Database(format!("configure SQLite pragmas: {error}")))?;
    Ok(())
}

fn bootstrap_schema(connection: &mut Connection) -> Result<(), StoreError> {
    let tx = connection
        .transaction()
        .map_err(|error| StoreError::Database(format!("begin schema bootstrap: {error}")))?;

    let existing_tables: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| StoreError::Database(format!("inspect sqlite_master: {error}")))?;
    let existing_version: i32 = tx
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(|error| StoreError::Database(format!("read user_version: {error}")))?;

    if existing_tables > 0 && existing_version < PRE_RELEASE_SCHEMA_VERSION {
        for table in MANAGED_TABLES {
            tx.execute(&format!("DROP TABLE IF EXISTS {table}"), [])
                .map_err(|error| {
                    StoreError::Database(format!("drop pre-release table {table}: {error}"))
                })?;
        }
    }

    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS window_geometry (
            window_key TEXT PRIMARY KEY NOT NULL,
            x INTEGER NOT NULL,
            y INTEGER NOT NULL,
            width INTEGER NOT NULL,
            height INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS scene_selection (
            scene_key TEXT PRIMARY KEY NOT NULL,
            host_id TEXT NOT NULL,
            endpoint TEXT NOT NULL,
            backend TEXT NOT NULL,
            session_name TEXT NOT NULL,
            socket_name TEXT,
            worktree_path TEXT,
            worktree_generation TEXT,
            directory_path TEXT,
            updated_at_ms INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS presentation_history (
            host_id TEXT NOT NULL,
            scoped_key TEXT NOT NULL,
            display_name TEXT NOT NULL,
            backend TEXT NOT NULL,
            last_viewed_at_ms INTEGER NOT NULL,
            PRIMARY KEY (host_id, scoped_key)
        );

        CREATE INDEX IF NOT EXISTS presentation_history_last_viewed_idx
            ON presentation_history(host_id, last_viewed_at_ms DESC);

        CREATE TABLE IF NOT EXISTS durable_records (
            namespace TEXT NOT NULL,
            record_key TEXT NOT NULL,
            value_json TEXT NOT NULL,
            updated_at_ms INTEGER NOT NULL,
            PRIMARY KEY (namespace, record_key)
        );",
    )
    .map_err(|error| StoreError::Database(format!("create store tables: {error}")))?;

    tx.pragma_update(None, "user_version", PRE_RELEASE_SCHEMA_VERSION)
        .map_err(|error| StoreError::Database(format!("set user_version: {error}")))?;

    tx.commit()
        .map_err(|error| StoreError::Database(format!("commit schema bootstrap: {error}")))?;
    Ok(())
}
