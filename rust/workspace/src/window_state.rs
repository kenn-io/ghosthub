//! The window's saved state: its position and size, and the session it
//! showed, kept in the persistence store for the next launch.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use store::{CoalescedWrite, PersistenceStore, StoreConfig, WindowGeometryRecord};

use crate::Workspace;
use crate::runtime::Runtime;

/// The app has one window; this is its row in the store.
const WINDOW_KEY: &str = "main";
const DATABASE_FILE: &str = "ghosthub.db";
/// How long closing the last window waits for saved state to reach disk.
const FLUSH_BUDGET: Duration = Duration::from_secs(2);

/// A window's position and size in the desktop's logical pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowFrame {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Where saved window state lives. The database opens on first use, so a
/// workspace that never shows a window never creates it.
pub(crate) struct WindowState {
    path: Option<PathBuf>,
    store: OnceLock<Option<PersistenceStore>>,
    last_session: Mutex<LastSession>,
}

/// The session last written to the store.
enum LastSession {
    /// Not read yet, so the next session is always written.
    Unknown,
    Saved(Option<crate::last_session::SavedSession>),
}

impl WindowState {
    /// No saved state: previews, tests, and a workspace that failed to start.
    pub(crate) const fn disabled() -> Self {
        Self {
            path: None,
            store: OnceLock::new(),
            last_session: Mutex::new(LastSession::Unknown),
        }
    }

    pub(crate) fn under(state_root: &str) -> Self {
        Self {
            path: Some(Path::new(state_root).join(DATABASE_FILE)),
            store: OnceLock::new(),
            last_session: Mutex::new(LastSession::Unknown),
        }
    }

    /// The store, or `None` when there is no state root or the database
    /// cannot be opened. The app then runs without saved window state.
    pub(crate) fn store(&self) -> Option<&PersistenceStore> {
        self.store
            .get_or_init(|| {
                let path = self.path.as_ref()?;
                PersistenceStore::open(path, StoreConfig::default()).ok()
            })
            .as_ref()
    }
}

impl WindowState {
    /// Record the session now saved. Returns whether the saved session
    /// changed, so an unchanged or reopened session is not written again.
    pub(crate) fn set_last_session(
        &self,
        session: Option<crate::last_session::SavedSession>,
    ) -> bool {
        let mut last = self
            .last_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let LastSession::Saved(saved) = &*last
            && (*saved == session
                || matches!((saved, &session), (Some(saved), Some(session)) if session.reopened_from(saved)))
        {
            return false;
        }
        *last = LastSession::Saved(session);
        true
    }
}

/// Write what is queued and close the database. Called when the last window
/// closes; nothing is saved after it.
pub(crate) fn flush(runtime: &Runtime) {
    if let Some(Some(store)) = runtime.window_state.store.get() {
        let _ = store.shutdown(FLUSH_BUDGET);
    }
}

impl Workspace {
    /// The frame the window had when it last moved or resized, if one was
    /// saved. Reads the database, so call it before the window opens rather
    /// than while it is drawing.
    #[must_use]
    pub fn saved_window_frame(&self) -> Option<WindowFrame> {
        let store = self.scene.runtime.window_state.store()?;
        let record = store
            .load_window_geometries()
            .ok()?
            .into_iter()
            .find(|record| record.window_key == WINDOW_KEY)?;
        Some(WindowFrame {
            x: record.x,
            y: record.y,
            width: record.width,
            height: record.height,
        })
    }

    /// Remember the window's frame. Returns at once: the store keeps only the
    /// latest frame and writes it on its own thread.
    pub fn record_window_frame(&self, frame: WindowFrame) {
        let Some(store) = self.scene.runtime.window_state.store() else {
            return;
        };
        let updated_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
            .unwrap_or(0);
        // A closed store means the last window is closing; there is nothing
        // left to remember the frame for.
        let _ = store.submit_coalesced(CoalescedWrite::WindowGeometry(WindowGeometryRecord {
            window_key: WINDOW_KEY.to_owned(),
            x: frame.x,
            y: frame.y,
            width: frame.width,
            height: frame.height,
            updated_at_ms,
        }));
    }
}
