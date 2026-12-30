//! Each window's saved state: its position and size, and the session it
//! showed, kept in the persistence store for the next launch. Every open
//! window has its own key in the store, so a relaunch reopens each one.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use store::{CoalescedWrite, PersistenceStore, StoreConfig, WindowGeometryRecord};

use crate::Workspace;
use crate::runtime::Runtime;

/// The key of the first window.
const MAIN_WINDOW: &str = "main";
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
    /// The keys of open windows, so two windows never share saved state.
    keys: Mutex<BTreeSet<String>>,
}

/// One scene's window: its key in the store, whether launch should restore
/// saved state for it, and the session last saved for it.
pub(crate) struct SceneWindow {
    key: RwLock<String>,
    restore_on_launch: AtomicBool,
    last_session: Mutex<LastSession>,
}

/// The session last written to the store.
enum LastSession {
    /// Not read yet, so the next session is always written.
    Unknown,
    Saved(Option<crate::last_session::SavedSession>),
}

impl SceneWindow {
    pub(crate) fn new(state: &WindowState) -> Self {
        Self {
            key: RwLock::new(state.claim_key()),
            restore_on_launch: AtomicBool::new(true),
            last_session: Mutex::new(LastSession::Unknown),
        }
    }

    pub(crate) fn key(&self) -> String {
        self.key
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn restore_on_launch(&self) -> bool {
        self.restore_on_launch.load(Ordering::Acquire)
    }

    pub(crate) fn disable_launch_restore(&self) {
        self.restore_on_launch.store(false, Ordering::Release);
    }

    /// Record the session now saved. Returns whether it differs from the
    /// one saved before, so an unchanged session is not written again.
    pub(crate) fn set_last_session(
        &self,
        session: Option<crate::last_session::SavedSession>,
    ) -> bool {
        let mut last = self
            .last_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(&*last, LastSession::Saved(saved) if *saved == session) {
            return false;
        }
        *last = LastSession::Saved(session);
        true
    }
}

impl WindowState {
    /// No saved state: previews, tests, and a workspace that failed to start.
    pub(crate) const fn disabled() -> Self {
        Self {
            path: None,
            store: OnceLock::new(),
            keys: Mutex::new(BTreeSet::new()),
        }
    }

    pub(crate) fn under(state_root: &str) -> Self {
        Self {
            path: Some(Path::new(state_root).join(DATABASE_FILE)),
            store: OnceLock::new(),
            keys: Mutex::new(BTreeSet::new()),
        }
    }

    pub(crate) const fn is_configured(&self) -> bool {
        self.path.is_some()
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
    fn keys(&self) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
        self.keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The first key no open window uses: the main window's, then
    /// `window-2`, `window-3`, and so on.
    fn claim_key(&self) -> String {
        let mut keys = self.keys();
        let mut key = MAIN_WINDOW.to_owned();
        let mut number = 1;
        while keys.contains(&key) {
            number += 1;
            key = format!("window-{number}");
        }
        keys.insert(key.clone());
        key
    }

    pub(crate) fn release_key(&self, key: &str) {
        self.keys().remove(key);
    }

    /// Forget a window's saved session.
    fn clear_session(&self, key: &str) {
        let Some(store) = self.store() else {
            return;
        };
        let _ = store.submit_coalesced(CoalescedWrite::ClearSceneSelection {
            scene_key: key.to_owned(),
        });
    }

    /// Forget a window's saved frame and session.
    fn forget(&self, key: &str) {
        let Some(store) = self.store() else {
            return;
        };
        let _ = store.submit_coalesced(CoalescedWrite::ClearWindowGeometry {
            window_key: key.to_owned(),
        });
        self.clear_session(key);
    }

    /// The keys of windows with saved state, the main window first and the
    /// rest in the order they were opened.
    fn saved_keys(&self) -> Vec<String> {
        let Some(store) = self.store() else {
            return Vec::new();
        };
        let mut keys: BTreeSet<String> = store
            .load_window_geometries()
            .unwrap_or_default()
            .into_iter()
            .map(|record| record.window_key)
            .collect();
        keys.extend(
            store
                .load_scene_selections()
                .unwrap_or_default()
                .into_iter()
                .map(|record| record.scene_key),
        );
        let mut keys: Vec<_> = keys.into_iter().collect();
        keys.sort_by_key(|key| {
            let number = if key == MAIN_WINDOW {
                Some(1)
            } else {
                key.strip_prefix("window-")
                    .and_then(|number| number.parse::<u64>().ok())
            };
            (number.is_none(), number, key.clone())
        });
        keys
    }
}

/// Write what is queued and close the database. Called when the last window
/// closes; nothing is saved after it.
pub(crate) fn flush(runtime: &Runtime) {
    crate::agent_attention::flush_before_shutdown(runtime);
    if let Some(Some(store)) = runtime.window_state.store.get() {
        let _ = store.shutdown(FLUSH_BUDGET);
    }
}

impl Workspace {
    /// The windows to show at launch: this workspace for the first saved
    /// window, and a new scene for each other one. With nothing saved it is
    /// just this workspace, as the main window.
    #[must_use]
    pub fn launch_windows(&self) -> Vec<Self> {
        let state = &self.scene.runtime.window_state;
        let saved = state.saved_keys();
        let mut windows = vec![self.clone()];
        let Some((first, rest)) = saved.split_first() else {
            return windows;
        };
        self.use_window_key(first);
        for key in rest {
            let window = self.open_scene();
            window.use_window_key(key);
            windows.push(window);
        }
        windows
    }

    /// Open another window at its initial unmaximized frame, with no saved
    /// session. Recording the frame right away keeps an empty or maximized
    /// window in the store if the app quits before the window moves or resizes,
    /// and disabling launch restore prevents a reused key from reading an
    /// uncommitted deletion.
    #[must_use]
    pub fn open_window(&self, initial_frame: WindowFrame) -> Self {
        let window = self.open_scene();
        window.scene.window.disable_launch_restore();
        window
            .scene
            .runtime
            .window_state
            .clear_session(&window.scene.window.key());
        window.record_window_frame(initial_frame);
        window
    }

    /// Report whether closing this window will exit the application because no
    /// other live workspace window remains open.
    #[must_use]
    pub fn is_last_open_window(&self) -> bool {
        !crate::runtime::live_scenes(&self.scene.runtime)
            .iter()
            .any(|scene| !std::sync::Arc::ptr_eq(scene, &self.scene))
    }

    /// Close this window. A window closed while others stay open is
    /// forgotten; the last one keeps its state, because closing it quits.
    pub fn close_window(&self) {
        let state = &self.scene.runtime.window_state;
        let key = self.scene.window.key();
        let others_open = state.keys().iter().any(|open| *open != key);
        if others_open && !self.scene.closed.load(std::sync::atomic::Ordering::Acquire) {
            state.forget(&key);
        }
        self.close();
    }

    /// Close every window without forgetting any, as quitting does, so
    /// the next launch reopens them all.
    pub fn close_all_windows(&self) {
        for scene in crate::runtime::live_scenes(&self.scene.runtime) {
            crate::pane_find::end_scene_find(&scene);
            crate::scene::release_scene(&scene);
        }
    }

    fn use_window_key(&self, key: &str) {
        let state = &self.scene.runtime.window_state;
        let mut keys = state.keys();
        let mut current = self
            .scene
            .window
            .key
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if keys.contains(key) {
            return;
        }
        keys.remove(&*current);
        keys.insert(key.to_owned());
        key.clone_into(&mut current);
    }

    /// The frame the window had when it last moved or resized, if one was
    /// saved. Reads the database, so call it before the window opens rather
    /// than while it is drawing.
    #[must_use]
    pub fn saved_window_frame(&self) -> Option<WindowFrame> {
        if !self.scene.window.restore_on_launch() {
            return None;
        }
        let store = self.scene.runtime.window_state.store()?;
        let record = store
            .load_window_geometries()
            .ok()?
            .into_iter()
            .find(|record| record.window_key == self.scene.window.key())?;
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
            window_key: self.scene.window.key(),
            x: frame.x,
            y: frame.y,
            width: frame.width,
            height: frame.height,
            updated_at_ms,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    use config::{ApplicationConfig, Roots, TerminalAppearance};
    use store::{PersistedBackend, SceneSelectionRecord};

    #[test]
    fn newly_opened_window_never_restores_even_when_reused_key_still_has_db_rows() {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let root = std::env::temp_dir().join(format!(
            "ghosthub-window-state-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let roots = Roots {
            config: root.join("config").to_string_lossy().into_owned(),
            state: root.join("state").to_string_lossy().into_owned(),
            ghosthub_home: root.join("home").to_string_lossy().into_owned(),
            helpers: root.join("helpers").to_string_lossy().into_owned(),
        };
        let first = Workspace::application_with_remote_hosts(
            TerminalAppearance::default(),
            None,
            Vec::new(),
            ApplicationConfig::load(&roots).unwrap(),
            roots,
            None,
            None,
            Vec::new(),
        );
        let fresh = first.open_window(WindowFrame {
            x: 50,
            y: 60,
            width: 1000,
            height: 700,
        });
        let key = fresh.scene.window.key();
        assert_eq!(key, "window-2");

        // Simulate an uncommitted deletion on a reused key by ensuring SQLite
        // actually holds both a session row and a frame row for `key` at the
        // exact moment `saved_session_restore` and `saved_window_frame` run.
        let store = fresh.scene.runtime.window_state.store().expect("store");
        store
            .submit_coalesced(CoalescedWrite::SceneSelection(SceneSelectionRecord {
                scene_key: key.clone(),
                host_id: "ssh:studio".into(),
                endpoint: "studio".into(),
                backend: PersistedBackend::Tmux,
                session_name: "stale".into(),
                socket_name: None,
                worktree_path: None,
                worktree_generation: None,
                directory_path: None,
                updated_at_ms: 1,
            }))
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !store
            .load_scene_selections()
            .unwrap()
            .iter()
            .any(|record| record.scene_key == key && record.session_name == "stale")
        {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for stale row to commit"
            );
            thread::sleep(Duration::from_millis(5));
        }

        assert!(fresh.saved_session_restore().is_none());
        assert!(fresh.saved_window_frame().is_none());

        first.close_all_windows();
        fs::remove_dir_all(root).unwrap();
    }
}
