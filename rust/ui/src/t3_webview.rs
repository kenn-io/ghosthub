//! Embedded `WebView2` views for T3 Code threads on Windows.
//!
//! Each T3 Code host gets one retained `WebView2` child window with its own user
//! data folder, so a host's session cookie lives only in that host's profile.
//! The view is a native child of the GPUI window and is positioned over the
//! content area on every frame.
//!
//! Creating a `WebView2` controller runs a nested Win32 message loop until the
//! controller is ready. GPUI's window procedure borrows the application state
//! for each message it handles, so a view created inside a GPUI callback makes
//! that nested loop re-enter GPUI and panic. Views are therefore created from a
//! Win32 timer callback, which the message loop runs outside GPUI's borrow.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroIsize;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use gpui::{Bounds, Pixels};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_PROCESS_FAILED_KIND,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE, COREWEBVIEW2_WEB_ERROR_STATUS,
    COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL, ICoreWebView2, ICoreWebView2_22,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    HistoryChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    ProcessFailedEventHandler, SourceChangedEventHandler, WebResourceRequestedEventHandler,
    take_pwstr,
};
use windows_core::{BOOL, HSTRING, Interface, PWSTR};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};
use workspace::{
    HostConnectionState, HostItem, KeyboardPreferences, ShortcutAction,
    T3ResolvedAppearancePayload, T3ThreadSummary, T3ViewLease,
};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use wry::{Rect, Theme, WebContext, WebView, WebViewBuilder, WebViewExtWindows};

use crate::t3_webview_policy::{
    DiscoveryReconcileAction, HostViewLifecycle, LoadPhase, NavigationDecision,
    NavigationFailAction, NavigationTracker, PINNED_THREAD_SCRIPT, PairingRedirectAction,
    ViewLoadState, Win32Modifiers, appearance_apply_script, is_pairing_url, is_same_origin,
    match_win32_shortcut, navigation_decision, popup_decision, retiring_navigation_allowed,
    retiring_subresource_allowed, should_focus_after_visibility_change,
    should_release_leases_after_retirement, spa_navigate_script, subresource_request_allowed,
    thread_id_in_route_url,
};

const CREATE_TIMER_ID: usize = 0x6768_7433;

/// Events emitted from native `WebView2` callbacks back to `RootView`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum T3WebViewEvent {
    OpenExternalUrl(String),
    Shortcut(ShortcutAction),
    RepairRequested {
        host_id: String,
        environment_id: String,
        thread_id: String,
        active_generation: u64,
        force_repair: bool,
        force_re_pair: bool,
    },
    InPageThreadNavigated {
        host_id: String,
        environment_id: String,
        thread_id: String,
    },
}

/// Active thread pane state rendered by GPUI when an embedded view is loading
/// or failed (e.g. while preparing an SSH forward or after an expired session).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ActiveT3ViewStatus {
    Loading,
    Ready,
    Failed {
        host_id: String,
        environment_id: String,
        thread_id: String,
        message: String,
        recoverable: bool,
    },
}

struct HostView {
    webview: Rc<WebView>,
    // `WebView2` keeps using the environment the context created.
    context: WebContext,
    data_store_identifier: String,
    /// Shared with the navigation and source-change handlers.
    origin: Rc<RefCell<String>>,
    /// Flipped to `true` as soon as retirement begins so every handler blocks
    /// authenticated requests and stops mutating live host state immediately.
    retiring: Rc<Cell<bool>>,
    /// Registration ID returned by `AddScriptToExecuteOnDocumentCreated` for
    /// the current appearance script, so live edits can replace it cleanly.
    appearance_script_id: Rc<RefCell<Option<String>>>,
    /// Loopback listener leases held while this view is open. Superseded
    /// origin leases release once a replacement origin finishes loading, and
    /// all leases release only after blank-page unload, process exit, or
    /// confirmed controller close.
    held_leases: Vec<T3ViewLease>,
    /// Tracks whether the child HWND is currently visible so focus restores
    /// once when an overlay closes without stealing focus on routine renders.
    is_visible: bool,
    /// Latest appearance payload already delivered to this view's live document
    /// (or matching its document-start script for an initial load). Cleared
    /// whenever appearance changes while the view is still loading so
    /// `NavigationCompleted` applies the latest settings immediately.
    applied_appearance: Option<T3ResolvedAppearancePayload>,
    /// Tracks which `WebView2` main-frame navigation belongs to the current
    /// document load and selection.
    nav_tracker: NavigationTracker,
    lifecycle: HostViewLifecycle,
}

impl HostView {
    fn current_url(&self) -> Option<String> {
        webview_source_url(&self.webview.webview())
    }

    /// Updates visibility and reports whether the view transitioned from
    /// hidden to visible.
    fn set_visible(&mut self, visible: bool) -> bool {
        let became_visible = should_focus_after_visibility_change(self.is_visible, visible);
        if self.is_visible != visible {
            self.is_visible = visible;
            let _ = self.webview.set_visible(visible);
        }
        became_visible
    }

    fn apply_live_appearance_if_stale(&mut self, latest: Option<&T3ResolvedAppearancePayload>) {
        let Some(latest) = latest else {
            return;
        };
        if self.applied_appearance.as_ref() == Some(latest) {
            return;
        }
        let _ = self
            .webview
            .set_theme(webview_theme_for_mode(&latest.appearance_mode));
        let live_script = appearance_apply_script(latest, true);
        let _ = self.webview.evaluate_script(&live_script);
        self.applied_appearance = Some(latest.clone());
    }

    fn release_superseded_leases(&mut self) {
        let current_origin = self.lifecycle.loaded_origin.clone();
        if current_origin.is_empty() {
            return;
        }
        let mut kept_current: Option<T3ViewLease> = None;
        for lease in self.held_leases.drain(..) {
            if is_same_origin(lease.origin().as_str(), &current_origin) {
                if let Some(prev) = kept_current.replace(lease) {
                    prev.release();
                }
            } else {
                lease.release();
            }
        }
        if let Some(lease) = kept_current {
            self.held_leases.push(lease);
        }
    }
}

/// A retiring `WebView2` view kept alive until `about:blank` finishes
/// unloading the authenticated document (or its process exits / controller
/// closes), holding its loopback listener leases so no other local account can
/// reclaim the port while requests could still be in flight.
struct RetiringHostView {
    webview: Rc<WebView>,
    _context: WebContext,
    held_leases: Vec<T3ViewLease>,
}

/// What a thread view needs from a prepared T3 Code endpoint.
pub(crate) struct T3ViewLoad {
    pub(crate) host_id: String,
    pub(crate) host_key: String,
    pub(crate) environment_id: String,
    pub(crate) thread_id: String,
    pub(crate) expected_active_generation: u64,
    pub(crate) data_store_identifier: String,
    pub(crate) origin: String,
    pub(crate) observed_available: bool,
    pub(crate) observed_discovery_origin: Option<String>,
    pub(crate) url: String,
    pub(crate) cookie: wry::cookie::Cookie<'static>,
    pub(crate) used_fast_path: bool,
    pub(crate) reset_repair_guards: bool,
    pub(crate) listener_lease: Option<T3ViewLease>,
}

/// Snapshot of an active thread pane that is currently loading or failed even
/// before a `HostView` has been constructed (or after teardown).
#[derive(Clone, Debug)]
struct ActiveSlot {
    host_id: String,
    host_key: String,
    environment_id: String,
    thread_id: String,
    active_generation: u64,
    lifecycle: HostViewLifecycle,
}

#[derive(Default)]
struct State {
    hwnd: Option<isize>,
    closed: bool,
    creating: bool,
    overlay_hidden: bool,
    request_generation: u64,
    active_generation: u64,
    next_retire_id: u64,
    views: HashMap<String, HostView>,
    retiring: HashMap<u64, RetiringHostView>,
    active: Option<ActiveSlot>,
    pending: Option<(u64, isize, PathBuf, T3ViewLoad)>,
    events: VecDeque<T3WebViewEvent>,
    appearance: Option<T3ResolvedAppearancePayload>,
    keyboard: Rc<RefCell<KeyboardPreferences>>,
}

/// Retained per-host T3 Code views for one Ghosthub window.
#[derive(Clone, Default)]
pub(crate) struct T3WebViews {
    state: Rc<RefCell<State>>,
    changed: Rc<Cell<bool>>,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<isize, T3WebViews>> = RefCell::new(HashMap::new());
    /// Fail-closed fallback: if a retiring view fails both blank-page unload
    /// and `ICoreWebView2Controller::Close()`, keep its loopback listener
    /// leases reserved until process exit so another local account cannot
    /// hijack the port.
    static RETAINED_FAILED_RETIREMENT_LEASES: RefCell<Vec<T3ViewLease>> =
        const { RefCell::new(Vec::new()) };
}

impl T3WebViews {
    pub(crate) fn active_webview(&self) -> Option<Rc<WebView>> {
        let state = self.state.borrow();
        let active = state.active.as_ref()?;
        let view = state.views.get(&active.host_key)?;
        matches!(view.lifecycle.load_state, ViewLoadState::Ready).then(|| Rc::clone(&view.webview))
    }

    pub(crate) fn active_status(&self) -> Option<ActiveT3ViewStatus> {
        let state = self.state.borrow();
        let active = state.active.as_ref()?;
        let load_state = state
            .views
            .get(&active.host_key)
            .map_or(&active.lifecycle.load_state, |view| {
                &view.lifecycle.load_state
            });
        Some(match load_state {
            ViewLoadState::Loading => ActiveT3ViewStatus::Loading,
            ViewLoadState::Ready => ActiveT3ViewStatus::Ready,
            ViewLoadState::Failed {
                message,
                recoverable,
            } => ActiveT3ViewStatus::Failed {
                host_id: active.host_id.clone(),
                environment_id: active.environment_id.clone(),
                thread_id: active.thread_id.clone(),
                message: message.clone(),
                recoverable: *recoverable,
            },
        })
    }

    pub(crate) fn is_active(&self) -> bool {
        self.state.borrow().active.is_some()
    }

    pub(crate) fn is_active_host(&self, host_id: &str) -> bool {
        self.state
            .borrow()
            .active
            .as_ref()
            .is_some_and(|active| active.host_id == host_id)
    }

    pub(crate) fn is_active_generation(&self, generation: u64) -> bool {
        self.state
            .borrow()
            .active
            .as_ref()
            .is_some_and(|active| active.active_generation == generation)
    }

    pub(crate) fn active_thread_selection(&self) -> Option<(String, String, String)> {
        let state = self.state.borrow();
        let active = state.active.as_ref()?;
        if let Some(view) = state.views.get(&active.host_key) {
            Some((
                view.lifecycle.host_id.clone(),
                view.lifecycle.environment_id.clone(),
                view.lifecycle.thread_id.clone(),
            ))
        } else {
            Some((
                active.host_id.clone(),
                active.environment_id.clone(),
                active.thread_id.clone(),
            ))
        }
    }

    /// Marks the active pane as loading immediately when the user clicks a
    /// thread row, before `prepare_t3_endpoint` completes. Invalidates any
    /// queued or in-flight `WebView2` creation for an older selection and
    /// returns the new `active_generation`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_loading(
        &self,
        host_id: &str,
        host_key: &str,
        environment_id: &str,
        thread_id: &str,
        observed_available: bool,
        observed_discovery_origin: Option<String>,
        reset_repair_guards: bool,
    ) -> u64 {
        let (active_generation, core_to_stop) = {
            let mut state = self.state.borrow_mut();
            state.request_generation = state.request_generation.wrapping_add(1);
            state.pending = None;
            for (key, view) in &mut state.views {
                if key != host_key {
                    view.set_visible(false);
                }
            }
            state.active_generation = state.active_generation.wrapping_add(1).max(1);
            let active_generation = state.active_generation;
            let (lifecycle, core_to_stop) = if let Some(view) = state.views.get_mut(host_key) {
                view.set_visible(false);
                view.nav_tracker.on_begin_preparing();
                view.lifecycle.begin_preparing(
                    environment_id.to_owned(),
                    thread_id.to_owned(),
                    observed_available,
                    observed_discovery_origin,
                    reset_repair_guards,
                );
                (view.lifecycle.clone(), Some(view.webview.webview()))
            } else {
                (
                    HostViewLifecycle::new_preparing(
                        host_id.to_owned(),
                        environment_id.to_owned(),
                        thread_id.to_owned(),
                        observed_available,
                        observed_discovery_origin,
                    ),
                    None,
                )
            };
            state.active = Some(ActiveSlot {
                host_id: host_id.to_owned(),
                host_key: host_key.to_owned(),
                environment_id: environment_id.to_owned(),
                thread_id: thread_id.to_owned(),
                active_generation,
                lifecycle,
            });
            self.changed.set(true);
            (active_generation, core_to_stop)
        };
        if let Some(core) = core_to_stop {
            // SAFETY: Cancels any superseded navigation on the UI thread after
            // releasing the RefCell borrow.
            let _ = unsafe { core.Stop() };
        }
        active_generation
    }

    /// Marks the active pane failed when `prepare_t3_endpoint` returns an error.
    pub(crate) fn fail_active(&self, host_id: &str, message: String, recoverable: bool) {
        let mut state = self.state.borrow_mut();
        let State { active, views, .. } = &mut *state;
        if let Some(active) = active
            && active.host_id == host_id
        {
            if let Some(view) = views.get_mut(&active.host_key) {
                view.set_visible(false);
                view.lifecycle
                    .on_prepare_failed(message.clone(), recoverable);
            }
            active.lifecycle.on_prepare_failed(message, recoverable);
            self.changed.set(true);
        }
    }

    /// Attempts an instant client-side `history.pushState` switch to another
    /// thread on the same host when its retained `WebView2` SPA is already ready
    /// on the matching environment and origin. Returns `true` if handled.
    pub(crate) fn try_spa_navigate(
        &self,
        host_id: &str,
        host_key: &str,
        environment_id: &str,
        thread_id: &str,
    ) -> bool {
        let mut state = self.state.borrow_mut();
        let can_switch = state.views.get(host_key).is_some_and(|view| {
            let current = view.current_url();
            view.lifecycle
                .can_spa_navigate(environment_id, current.as_deref())
        });
        if !can_switch {
            return false;
        }

        let resolved_env = if environment_id.is_empty() {
            state
                .views
                .get(host_key)
                .map(|v| v.lifecycle.environment_id.clone())
                .unwrap_or_default()
        } else {
            environment_id.to_owned()
        };
        let encoded_path = T3ThreadSummary::encoded_thread_path(&resolved_env, thread_id);
        let script = spa_navigate_script(&encoded_path);

        for (key, view) in &mut state.views {
            if key != host_key {
                view.set_visible(false);
            }
        }
        let overlay_hidden = state.overlay_hidden;
        let Some(view) = state.views.get_mut(host_key) else {
            return false;
        };
        if view.webview.evaluate_script(&script).is_err() {
            return false;
        }
        view.lifecycle.environment_id.clone_from(&resolved_env);
        thread_id.clone_into(&mut view.lifecycle.thread_id);
        let lifecycle = view.lifecycle.clone();
        if !overlay_hidden {
            view.set_visible(true);
            let _ = view.webview.focus();
        }
        state.request_generation = state.request_generation.wrapping_add(1);
        state.active_generation = state.active_generation.wrapping_add(1).max(1);
        let active_generation = state.active_generation;
        state.pending = None;
        state.active = Some(ActiveSlot {
            host_id: host_id.to_owned(),
            host_key: host_key.to_owned(),
            environment_id: resolved_env,
            thread_id: thread_id.to_owned(),
            active_generation,
            lifecycle,
        });
        self.changed.set(true);
        true
    }

    /// Updates keyboard shortcuts shared with every view's
    /// `AcceleratorKeyPressed` handler.
    pub(crate) fn sync_keyboard(&self, preferences: &KeyboardPreferences) {
        let keyboard = Rc::clone(&self.state.borrow().keyboard);
        let mut guard = keyboard.borrow_mut();
        if *guard != *preferences {
            *guard = preferences.clone();
        }
    }

    /// Updates document-start appearance scripts and live-applies T3 appearance
    /// preferences to every retained host view with zero reload. Views still
    /// loading are marked unapplied so `NavigationCompleted` delivers the
    /// latest settings as soon as the page finishes loading.
    pub(crate) fn sync_appearance(&self, payload: &T3ResolvedAppearancePayload) {
        let mut state = self.state.borrow_mut();
        if state.appearance.as_ref() == Some(payload) {
            return;
        }
        state.appearance = Some(payload.clone());
        let theme = webview_theme_for_mode(&payload.appearance_mode);
        let doc_start_script = appearance_apply_script(payload, false);
        let live_script = appearance_apply_script(payload, true);
        for view in state.views.values_mut() {
            let _ = view.webview.set_theme(theme);
            install_appearance_doc_script(
                &view.webview.webview(),
                &view.appearance_script_id,
                &doc_start_script,
            );
            if view.lifecycle.load_state == ViewLoadState::Ready {
                let _ = view.webview.evaluate_script(&live_script);
                view.applied_appearance = Some(payload.clone());
            } else {
                view.applied_appearance = None;
            }
        }
    }

    /// Reconciles retained views against the latest host discovery snapshot
    /// (tunnel-origin reconnects, environment changes, unavailable servers, and
    /// `/pair` settle timers).
    pub(crate) fn reconcile_hosts(&self, snapshot: &workspace::WorkspaceSnapshot, now: Instant) {
        let mut retired = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            let had_retained_active = state
                .active
                .as_ref()
                .is_some_and(|active| state.views.contains_key(&active.host_key));
            let keys: Vec<String> = state.views.keys().cloned().collect();
            for host_key in keys {
                let active_generation = state
                    .active
                    .as_ref()
                    .filter(|active| active.host_key == host_key)
                    .map(|active| active.active_generation);
                let Some(view) = state.views.get_mut(&host_key) else {
                    continue;
                };
                let current_url = view.current_url();
                view.lifecycle
                    .tick_repair_settle(now, current_url.as_deref());

                let host_id = view.lifecycle.host_id.clone();
                let host = snapshot.t3_hosts().find(|h| h.id() == host_id);
                let host_connected = host
                    .is_some_and(|h| !h.is_ssh() || h.connection() == HostConnectionState::Ready);
                let available = host.is_some_and(HostItem::t3_available);
                let env_id = host.and_then(HostItem::t3_environment_id);
                let origin = host.and_then(HostItem::t3_server_origin);

                let action =
                    view.lifecycle
                        .reconcile_discovery(host_connected, available, env_id, origin);
                match action {
                    DiscoveryReconcileAction::NoOp => {}
                    DiscoveryReconcileAction::TeardownUnavailable
                    | DiscoveryReconcileAction::TeardownEnvironmentChanged => {
                        let lifecycle = view.lifecycle.clone();
                        if let Some(removed) = state.views.remove(&host_key) {
                            retired.push(removed);
                        }
                        if active_generation.is_some()
                            && let Some(active) = &mut state.active
                            && active.host_key == host_key
                        {
                            active.lifecycle = lifecycle;
                            self.changed.set(true);
                        }
                    }
                    DiscoveryReconcileAction::ReloadForOriginChange
                    | DiscoveryReconcileAction::RetryRecoverableFailure => {
                        if let Some(active_generation) = active_generation {
                            view.set_visible(false);
                            view.nav_tracker.on_begin_preparing();
                            let lifecycle = view.lifecycle.clone();
                            let event = T3WebViewEvent::RepairRequested {
                                host_id: view.lifecycle.host_id.clone(),
                                environment_id: view.lifecycle.environment_id.clone(),
                                thread_id: view.lifecycle.thread_id.clone(),
                                active_generation,
                                force_repair: false,
                                force_re_pair: false,
                            };
                            if let Some(active) = &mut state.active
                                && active.host_key == host_key
                            {
                                active.lifecycle = lifecycle;
                            }
                            state.events.push_back(event);
                            self.changed.set(true);
                        } else if let Some(removed) = state.views.remove(&host_key) {
                            // Never let a hidden host view's background repair
                            // hijack the active host or terminal; retire it so
                            // the next explicit user click opens fresh.
                            retired.push(removed);
                        }
                    }
                }
            }

            if !had_retained_active {
                self.reconcile_detached_active(&mut state, snapshot);
            }
        }
        // Retire removed WebViews AFTER releasing the RefCell borrow because
        // stopping/closing a WebView2 sends synchronous Win32 messages.
        for view in retired {
            self.retire_view(view, false);
        }
    }

    fn reconcile_detached_active(
        &self,
        state: &mut State,
        snapshot: &workspace::WorkspaceSnapshot,
    ) {
        let Some(active) = &mut state.active else {
            return;
        };
        if state.views.contains_key(&active.host_key) {
            return;
        }
        let host = snapshot.t3_hosts().find(|h| h.id() == active.host_id);
        let host_connected =
            host.is_some_and(|h| !h.is_ssh() || h.connection() == HostConnectionState::Ready);
        let available = host.is_some_and(HostItem::t3_available);
        let env_id = host.and_then(HostItem::t3_environment_id);
        let origin = host.and_then(HostItem::t3_server_origin);
        let previous_state = active.lifecycle.load_state.clone();
        let action =
            active
                .lifecycle
                .reconcile_discovery(host_connected, available, env_id, origin);
        match action {
            DiscoveryReconcileAction::NoOp => {}
            DiscoveryReconcileAction::TeardownUnavailable
            | DiscoveryReconcileAction::TeardownEnvironmentChanged => {
                if active.lifecycle.load_state != previous_state {
                    self.changed.set(true);
                }
            }
            DiscoveryReconcileAction::ReloadForOriginChange
            | DiscoveryReconcileAction::RetryRecoverableFailure => {
                let event = T3WebViewEvent::RepairRequested {
                    host_id: active.host_id.clone(),
                    environment_id: active.environment_id.clone(),
                    thread_id: active.thread_id.clone(),
                    active_generation: active.active_generation,
                    force_repair: false,
                    force_re_pair: false,
                };
                state.events.push_back(event);
                self.changed.set(true);
            }
        }
    }

    /// Whether native `WebView2` callbacks queued events or changed view state
    /// since the last render.
    pub(crate) fn has_pending_changes(&self) -> bool {
        self.changed.get() || !self.state.borrow().events.is_empty()
    }

    /// Drains pending native events and returns whether view state changed
    /// since the last poll.
    pub(crate) fn drain_events(&self) -> (bool, Vec<T3WebViewEvent>) {
        let mut state = self.state.borrow_mut();
        let events: Vec<T3WebViewEvent> = state.events.drain(..).collect();
        let changed = self.changed.replace(false) || !events.is_empty();
        (changed, events)
    }

    /// Queues `load` for the window's message loop, which creates or reuses
    /// the host's view and loads the thread.
    pub(crate) fn request(&self, window: &gpui::Window, profiles_root: &Path, load: T3ViewLoad) {
        let Some(hwnd) = window_hwnd(window) else {
            if load_matches_active_slot(&self.state.borrow(), &load) {
                self.fail_active(
                    &load.host_id,
                    "T3 Code view is unavailable.".to_owned(),
                    true,
                );
            }
            return;
        };
        {
            let mut state = self.state.borrow_mut();
            if state.closed || !load_matches_active_slot(&state, &load) {
                return;
            }
            state.hwnd = Some(hwnd);
            state.request_generation = state.request_generation.wrapping_add(1);
            let generation = state.request_generation;
            state.pending = Some((generation, hwnd, profiles_root.to_path_buf(), load));
        }
        WINDOWS.with(|windows| windows.borrow_mut().insert(hwnd, self.clone()));
        // SAFETY: `hwnd` is the live GPUI window that owns this view set, and
        // the callback only reads thread-local state on this UI thread.
        unsafe {
            SetTimer(hwnd as HWND, CREATE_TIMER_ID, 0, Some(on_create_timer));
        }
    }

    /// Shows or hides the active view without changing which one is active,
    /// so GPUI overlays drawn under the native child window stay visible.
    /// Restores keyboard focus once when an active ready view transitions from
    /// hidden to visible (for example after dismissing an overlay with Escape).
    pub(crate) fn set_visible(&self, visible: bool) {
        let mut state = self.state.borrow_mut();
        state.overlay_hidden = !visible;
        let State { active, views, .. } = &mut *state;
        if let Some(active) = active.as_ref()
            && let Some(view) = views.get_mut(&active.host_key)
        {
            let allow = visible && view.lifecycle.load_state == ViewLoadState::Ready;
            if view.set_visible(allow) {
                let _ = view.webview.focus();
            }
        }
    }

    /// Hides every view, for example when a terminal session is selected, and
    /// cancels any queued or in-flight creation so an older request cannot
    /// reappear over the newly selected session.
    pub(crate) fn hide(&self) {
        let mut state = self.state.borrow_mut();
        state.request_generation = state.request_generation.wrapping_add(1);
        state.active_generation = state.active_generation.wrapping_add(1).max(1);
        state.overlay_hidden = false;
        state.pending = None;
        for view in state.views.values_mut() {
            view.set_visible(false);
        }
        state.active = None;
    }

    /// Tears down every retained view, cancels any pending timer/creation,
    /// closes in-flight retiring views, releases loopback listener leases only
    /// when teardown is confirmed (failing closed on errors), and unregisters
    /// the window from thread-local timer dispatch.
    pub(crate) fn shutdown(&self) {
        let (hwnd, retired, in_flight_retiring) = {
            let mut state = self.state.borrow_mut();
            state.closed = true;
            state.request_generation = state.request_generation.wrapping_add(1);
            state.active_generation = state.active_generation.wrapping_add(1).max(1);
            state.pending = None;
            state.active = None;
            let hwnd = state.hwnd.take();
            let retired: Vec<HostView> = state.views.drain().map(|(_, v)| v).collect();
            let in_flight_retiring: Vec<RetiringHostView> =
                state.retiring.drain().map(|(_, v)| v).collect();
            (hwnd, retired, in_flight_retiring)
        };
        if let Some(hwnd) = hwnd {
            // SAFETY: Cancels the timer registered by `request` on this window.
            unsafe {
                let _ = KillTimer(hwnd as HWND, CREATE_TIMER_ID);
            }
            WINDOWS.with(|windows| {
                windows.borrow_mut().remove(&hwnd);
            });
        }
        for view in retired {
            self.retire_view(view, true);
        }
        for view in in_flight_retiring {
            close_and_release_or_retain(view.webview, view.held_leases, false, false);
        }
    }

    /// Blocks all further requests from `view` immediately and keeps its
    /// loopback listener leases reserved until `about:blank` finishes unloading
    /// the authenticated document, its process exits, or its `WebView2`
    /// controller is confirmed closed (failing closed on errors).
    fn retire_view(&self, mut view: HostView, immediate: bool) {
        view.retiring.set(true);
        view.origin.borrow_mut().clear();
        view.set_visible(false);
        // SAFETY: Stops any in-flight navigation or subresource load on the UI thread.
        let _ = unsafe { view.webview.webview().Stop() };

        if view.held_leases.is_empty() {
            // SAFETY: Closes the WebView2 controller synchronously on the UI thread.
            let _ = unsafe { view.webview.controller().Close() };
            drop(view);
            return;
        }

        if immediate || self.state.borrow().closed {
            close_and_release_or_retain(view.webview, view.held_leases, false, false);
            return;
        }

        let retire_id = {
            let mut state = self.state.borrow_mut();
            state.next_retire_id = state.next_retire_id.wrapping_add(1).max(1);
            state.next_retire_id
        };

        let core = view.webview.webview();
        let webview = Rc::clone(&view.webview);
        let registered = attach_retirement_handlers(&core, retire_id, self.clone()).is_ok();
        if !registered {
            close_and_release_or_retain(view.webview, view.held_leases, false, false);
            return;
        }

        self.state.borrow_mut().retiring.insert(
            retire_id,
            RetiringHostView {
                webview: view.webview,
                _context: view.context,
                held_leases: view.held_leases,
            },
        );

        if webview.load_url("about:blank").is_err() {
            self.finish_retirement(retire_id, false, false);
        }
    }

    fn finish_retirement(&self, retire_id: u64, blank_loaded: bool, process_exited: bool) {
        let retiring = self.state.borrow_mut().retiring.remove(&retire_id);
        if let Some(view) = retiring {
            close_and_release_or_retain(
                view.webview,
                view.held_leases,
                blank_loaded,
                process_exited,
            );
        }
    }

    fn run_pending(&self) {
        {
            let mut state = self.state.borrow_mut();
            if state.creating || state.closed {
                return;
            }
            state.creating = true;
        }
        loop {
            let next = {
                let mut state = self.state.borrow_mut();
                if state.closed {
                    state.pending = None;
                    state.creating = false;
                    return;
                }
                let Some(item) = state.pending.take() else {
                    state.creating = false;
                    return;
                };
                item
            };
            let (req_gen, hwnd, profiles_root, load) = next;
            if !is_request_current(&self.state.borrow(), req_gen, &load) {
                continue;
            }
            let appearance = self.state.borrow().appearance.clone();
            let keyboard = Rc::clone(&self.state.borrow().keyboard);
            let reusable = self
                .state
                .borrow()
                .views
                .get(&load.host_key)
                .is_some_and(|view| view.data_store_identifier == load.data_store_identifier);
            if !reusable {
                let removed = self.state.borrow_mut().views.remove(&load.host_key);
                if let Some(old) = removed {
                    self.retire_view(old, false);
                }
                // No borrow is held here: building runs a nested message loop that
                // lets GPUI render, and rendering reads this state.
                match build_host_view(
                    hwnd,
                    &profiles_root,
                    &load,
                    appearance.as_ref(),
                    keyboard,
                    self.clone(),
                ) {
                    Ok(mut view) => {
                        if !is_request_current(&self.state.borrow(), req_gen, &load) {
                            self.retire_view(view, false);
                            continue;
                        }
                        let mut state = self.state.borrow_mut();
                        if let Some(latest) = state.appearance.as_ref()
                            && view.applied_appearance.as_ref() != Some(latest)
                        {
                            let _ = view
                                .webview
                                .set_theme(webview_theme_for_mode(&latest.appearance_mode));
                            let doc_start_script = appearance_apply_script(latest, false);
                            install_appearance_doc_script(
                                &view.webview.webview(),
                                &view.appearance_script_id,
                                &doc_start_script,
                            );
                            view.applied_appearance = None;
                        }
                        state.views.insert(load.host_key.clone(), view);
                    }
                    Err(message) => {
                        if is_request_current(&self.state.borrow(), req_gen, &load) {
                            self.fail_active(&load.host_id, message, true);
                        }
                        continue;
                    }
                }
            }
            if !is_request_current(&self.state.borrow(), req_gen, &load) {
                continue;
            }
            let host_id = load.host_id.clone();
            if let Err(message) = self.show(load) {
                self.fail_active(&host_id, message, true);
            }
            self.changed.set(true);
        }
    }

    fn show(&self, load: T3ViewLoad) -> Result<(), String> {
        let (webview, url) = {
            let mut state = self.state.borrow_mut();
            if !load_matches_active_slot(&state, &load) {
                return Ok(());
            }
            let active_generation = load.expected_active_generation;
            for (key, view) in &mut state.views {
                if *key != load.host_key {
                    view.set_visible(false);
                }
            }
            let view = state
                .views
                .get_mut(&load.host_key)
                .ok_or_else(|| "T3 Code view is unavailable.".to_owned())?;
            if let Some(lease) = load.listener_lease {
                view.held_leases.push(lease);
            }
            view.webview
                .set_cookie(&load.cookie)
                .map_err(|error| format!("Could not sign in to T3 Code: {error}"))?;
            view.origin.replace(load.origin.clone());
            view.nav_tracker
                .on_begin_document_load(active_generation, load.url.clone());
            view.lifecycle.begin_document_load(
                load.environment_id.clone(),
                load.thread_id.clone(),
                load.origin.clone(),
                load.used_fast_path,
                load.reset_repair_guards,
                load.observed_available,
                load.observed_discovery_origin,
            );
            let lifecycle = view.lifecycle.clone();
            let webview = Rc::clone(&view.webview);
            state.active = Some(ActiveSlot {
                host_id: load.host_id,
                host_key: load.host_key,
                environment_id: load.environment_id,
                thread_id: load.thread_id,
                active_generation,
                lifecycle,
            });
            (webview, load.url)
        };
        // Stop any older in-flight navigation and initiate the new load AFTER
        // dropping the RefCell borrow so synchronous WebView2 callbacks cannot
        // re-enter a mutable borrow.
        // SAFETY: Called on the UI thread owning this WebView2 instance.
        let _ = unsafe { webview.webview().Stop() };
        webview
            .load_url(&url)
            .map_err(|error| format!("Could not open the T3 Code thread: {error}"))?;
        Ok(())
    }

    fn note_navigation_starting(&self, host_key: &str, nav_id: u64, url: &str) {
        let mut state = self.state.borrow_mut();
        let active_generation = state
            .active
            .as_ref()
            .filter(|active| active.host_key == host_key)
            .map(|active| active.active_generation);
        let Some(view) = state.views.get_mut(host_key) else {
            return;
        };
        let _ = view.nav_tracker.on_navigation_starting(
            view.lifecycle.load_phase,
            active_generation,
            nav_id,
            url,
        );
    }

    fn handle_pairing_navigation(&self, host_key: &str, nav_id: u64) {
        let allowed = {
            let state = self.state.borrow();
            let active_generation = state
                .active
                .as_ref()
                .filter(|active| active.host_key == host_key)
                .map(|active| active.active_generation);
            state.views.get(host_key).is_some_and(|view| {
                view.nav_tracker.accepts_pairing_navigation(
                    view.lifecycle.load_phase,
                    active_generation,
                    nav_id,
                )
            })
        };
        if allowed {
            self.handle_pairing_redirect(host_key);
        }
    }

    fn handle_navigation_completed(
        &self,
        host_key: &str,
        nav_id: u64,
        is_success: bool,
        error_status: COREWEBVIEW2_WEB_ERROR_STATUS,
        current_url: Option<&str>,
    ) {
        let mut retired: Option<HostView> = None;
        {
            let mut state = self.state.borrow_mut();
            let active_generation = state
                .active
                .as_ref()
                .filter(|active| active.host_key == host_key)
                .map(|active| active.active_generation);
            let overlay_hidden = state.overlay_hidden;
            let latest_appearance = state.appearance.clone();
            let Some(view) = state.views.get_mut(host_key) else {
                return;
            };
            if !view.nav_tracker.accepts_navigation_completed(
                view.lifecycle.load_phase,
                active_generation,
                nav_id,
            ) {
                return;
            }
            if is_success {
                if let Some(url) = current_url {
                    if url == "about:blank" {
                        return;
                    }
                    if is_pairing_url(url, &view.lifecycle.loaded_origin) {
                        drop(state);
                        self.handle_pairing_redirect(host_key);
                        return;
                    }
                }

                view.lifecycle.on_navigation_succeeded(Instant::now());
                view.release_superseded_leases();
                view.apply_live_appearance_if_stale(latest_appearance.as_ref());
                let lifecycle = view.lifecycle.clone();
                if active_generation.is_some() {
                    if !overlay_hidden {
                        view.set_visible(true);
                        let _ = view.webview.focus();
                    }
                    if let Some(active) = &mut state.active {
                        active.lifecycle = lifecycle;
                    }
                }
                self.changed.set(true);
            } else {
                if error_status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                    return;
                }
                view.set_visible(false);
                if let Some(active_generation) = active_generation {
                    let message = format!("Could not load T3 Code (error {}).", error_status.0);
                    match view.lifecycle.on_navigation_failed(message) {
                        NavigationFailAction::RetryWithRepair => {
                            view.nav_tracker.on_begin_preparing();
                            let lifecycle = view.lifecycle.clone();
                            let event = T3WebViewEvent::RepairRequested {
                                host_id: view.lifecycle.host_id.clone(),
                                environment_id: view.lifecycle.environment_id.clone(),
                                thread_id: view.lifecycle.thread_id.clone(),
                                active_generation,
                                force_repair: true,
                                force_re_pair: false,
                            };
                            if let Some(active) = &mut state.active
                                && active.host_key == host_key
                            {
                                active.lifecycle = lifecycle;
                            }
                            state.events.push_back(event);
                        }
                        NavigationFailAction::FailRecoverable => {
                            let lifecycle = view.lifecycle.clone();
                            if let Some(active) = &mut state.active
                                && active.host_key == host_key
                            {
                                active.lifecycle = lifecycle;
                            }
                        }
                    }
                    self.changed.set(true);
                } else {
                    retired = state.views.remove(host_key);
                }
            }
        }
        if let Some(view) = retired {
            self.retire_view(view, false);
        }
    }

    fn handle_pairing_redirect(&self, host_key: &str) {
        let mut state = self.state.borrow_mut();
        let active_generation = state
            .active
            .as_ref()
            .filter(|active| active.host_key == host_key)
            .map(|active| active.active_generation);
        let Some(active_generation) = active_generation else {
            // Hidden host redirected to /pair: retire it quietly so the next
            // click on that host opens fresh without hijacking focus.
            let retired = state.views.remove(host_key);
            drop(state);
            if let Some(view) = retired {
                self.retire_view(view, false);
            }
            return;
        };
        let Some(view) = state.views.get_mut(host_key) else {
            return;
        };
        match view.lifecycle.on_pairing_redirect() {
            PairingRedirectAction::Ignore => {}
            PairingRedirectAction::RequestRePair => {
                view.set_visible(false);
                view.nav_tracker.on_begin_preparing();
                let lifecycle = view.lifecycle.clone();
                let event = T3WebViewEvent::RepairRequested {
                    host_id: view.lifecycle.host_id.clone(),
                    environment_id: view.lifecycle.environment_id.clone(),
                    thread_id: view.lifecycle.thread_id.clone(),
                    active_generation,
                    force_repair: true,
                    force_re_pair: true,
                };
                if let Some(active) = &mut state.active
                    && active.host_key == host_key
                {
                    active.lifecycle = lifecycle;
                }
                state.events.push_back(event);
                self.changed.set(true);
            }
            PairingRedirectAction::FailExpired => {
                view.set_visible(false);
                let lifecycle = view.lifecycle.clone();
                if let Some(active) = &mut state.active
                    && active.host_key == host_key
                {
                    active.lifecycle = lifecycle;
                }
                self.changed.set(true);
            }
        }
    }

    fn handle_source_changed(&self, host_key: &str, url: Option<String>) {
        let Some(url) = url else {
            return;
        };
        let mut state = self.state.borrow_mut();
        let active_generation = state
            .active
            .as_ref()
            .filter(|active| active.host_key == host_key)
            .map(|active| active.active_generation);
        let is_active = active_generation.is_some();
        let Some(view) = state.views.get_mut(host_key) else {
            return;
        };
        if !view
            .nav_tracker
            .accepts_source_changed(view.lifecycle.load_phase, active_generation)
        {
            return;
        }
        if is_pairing_url(&url, &view.lifecycle.loaded_origin) {
            drop(state);
            self.handle_pairing_redirect(host_key);
            return;
        }
        if !is_active
            || view.lifecycle.load_state != ViewLoadState::Ready
            || view.lifecycle.load_phase != LoadPhase::Idle
        {
            return;
        }
        if let Some(thread_id) = thread_id_in_route_url(
            &url,
            &view.lifecycle.loaded_origin,
            &view.lifecycle.environment_id,
        ) && thread_id != view.lifecycle.thread_id
        {
            view.lifecycle.thread_id.clone_from(&thread_id);
            let lifecycle = view.lifecycle.clone();
            let event = T3WebViewEvent::InPageThreadNavigated {
                host_id: view.lifecycle.host_id.clone(),
                environment_id: view.lifecycle.environment_id.clone(),
                thread_id: thread_id.clone(),
            };
            if let Some(active) = &mut state.active
                && active.host_key == host_key
            {
                active.thread_id = thread_id;
                active.lifecycle = lifecycle;
            }
            state.events.push_back(event);
            self.changed.set(true);
        }
    }

    fn handle_process_failed(&self, host_key: &str, kind: COREWEBVIEW2_PROCESS_FAILED_KIND) {
        if kind != COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
            && kind != COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
            && kind != COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE
        {
            return;
        }
        let removed = {
            let mut state = self.state.borrow_mut();
            let removed = state.views.remove(host_key);
            if let Some(active) = &mut state.active
                && active.host_key == host_key
            {
                if let Some(view) = &removed {
                    active.lifecycle = view.lifecycle.clone();
                }
                active.lifecycle.on_process_failed();
                self.changed.set(true);
            }
            removed
        };
        if let Some(mut view) = removed {
            let process_exited = kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED;
            if process_exited {
                view.retiring.set(true);
                view.origin.borrow_mut().clear();
                view.set_visible(false);
                close_and_release_or_retain(view.webview, view.held_leases, false, true);
            } else {
                // Renderer is unresponsive, not exited: close synchronously
                // and fail closed if controller close fails.
                self.retire_view(view, true);
            }
        }
    }

    fn push_event(&self, event: T3WebViewEvent) {
        self.state.borrow_mut().events.push_back(event);
        self.changed.set(true);
    }
}

fn load_matches_active_slot(state: &State, load: &T3ViewLoad) -> bool {
    state.active.as_ref().is_some_and(|active| {
        active.active_generation == load.expected_active_generation
            && active.host_key == load.host_key
            && (active.environment_id.is_empty() || active.environment_id == load.environment_id)
            && active.thread_id == load.thread_id
            && active.lifecycle.load_state == ViewLoadState::Loading
    })
}

fn is_request_current(state: &State, req_gen: u64, load: &T3ViewLoad) -> bool {
    !state.closed && state.request_generation == req_gen && load_matches_active_slot(state, load)
}

fn close_and_release_or_retain(
    webview: Rc<WebView>,
    mut held_leases: Vec<T3ViewLease>,
    blank_loaded: bool,
    process_exited: bool,
) {
    // SAFETY: Synchronously closes the WebView2 controller on the UI thread so
    // the underlying browser instance cannot continue issuing requests even if
    // GPUI still holds a cloned `Rc<WebView>` for the current frame.
    let controller_closed = unsafe { webview.controller().Close() }.is_ok();
    drop(webview);
    if should_release_leases_after_retirement(blank_loaded, process_exited, controller_closed) {
        for lease in held_leases.drain(..) {
            lease.release();
        }
    } else if !held_leases.is_empty() {
        RETAINED_FAILED_RETIREMENT_LEASES.with(|cell| {
            cell.borrow_mut().extend(held_leases);
        });
    }
}

fn attach_retirement_handlers(
    core: &ICoreWebView2,
    retire_id: u64,
    owner: T3WebViews,
) -> windows_core::Result<()> {
    let mut token: i64 = 0;
    let nav_owner = owner.clone();
    // SAFETY: Handlers stay valid for the lifetime of the retiring WebView2.
    unsafe {
        core.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut is_success = BOOL::default();
                let _ = args.IsSuccess(&raw mut is_success);
                let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                let _ = args.WebErrorStatus(&raw mut status);
                if !is_success.as_bool() {
                    if status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                        return Ok(());
                    }
                    nav_owner.finish_retirement(retire_id, false, false);
                    return Ok(());
                }
                let current_url = sender.as_ref().and_then(webview_source_url);
                if current_url.as_deref() == Some("about:blank") {
                    nav_owner.finish_retirement(retire_id, true, false);
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        core.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                let _ = args.ProcessFailedKind(&raw mut kind);
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                    || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                {
                    owner.finish_retirement(retire_id, false, true);
                }
                Ok(())
            })),
            &raw mut token,
        )?;
    }
    Ok(())
}

unsafe extern "system" fn on_create_timer(hwnd: HWND, _message: u32, id: usize, _time: u32) {
    // SAFETY: Called by the window's own message loop for the timer that
    // `request` set on this window.
    unsafe {
        KillTimer(hwnd, id);
    }
    let views = WINDOWS.with(|windows| windows.borrow().get(&(hwnd as isize)).cloned());
    if let Some(views) = views {
        views.run_pending();
    }
}

/// Places `webview` over `bounds`, given in GPUI's logical window pixels.
/// `WebView2` child windows take device pixels, so scale them here.
pub(crate) fn place(webview: &WebView, bounds: Bounds<Pixels>, scale_factor: f32) {
    let scale = f64::from(scale_factor);
    let device = |value: Pixels| (f64::from(value) * scale).round();
    let _ = webview.set_bounds(Rect {
        position: PhysicalPosition::new(device(bounds.origin.x), device(bounds.origin.y)).into(),
        size: PhysicalSize::new(device(bounds.size.width), device(bounds.size.height)).into(),
    });
}

fn window_hwnd(window: &gpui::Window) -> Option<isize> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

struct ParentWindow(NonZeroIsize);

impl HasWindowHandle for ParentWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(self.0));
        // SAFETY: The handle is the GPUI window that is running this timer
        // callback, so it stays valid while the view is built.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

fn webview_theme_for_mode(mode: &str) -> Theme {
    if mode.eq_ignore_ascii_case("light") {
        Theme::Light
    } else if mode.eq_ignore_ascii_case("dark") {
        Theme::Dark
    } else {
        Theme::Auto
    }
}

fn webview_source_url(webview: &ICoreWebView2) -> Option<String> {
    let mut pwstr = PWSTR::null();
    // SAFETY: `Source` writes a CoTaskMem-allocated UTF-16 string pointer.
    unsafe { webview.Source(&raw mut pwstr) }.ok()?;
    let url = take_pwstr(pwstr);
    (!url.is_empty()).then_some(url)
}

fn install_appearance_doc_script(
    webview: &ICoreWebView2,
    script_id_slot: &Rc<RefCell<Option<String>>>,
    script: &str,
) {
    if let Some(previous_id) = script_id_slot.borrow_mut().take() {
        let prev = HSTRING::from(previous_id);
        // SAFETY: `previous_id` came from `AddScriptToExecuteOnDocumentCreated`.
        let _ = unsafe { webview.RemoveScriptToExecuteOnDocumentCreated(&prev) };
    }
    let js = HSTRING::from(script);
    let slot = Rc::clone(script_id_slot);
    let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
        move |error_code, id| {
            if error_code.is_ok() && !id.is_empty() {
                *slot.borrow_mut() = Some(id);
            }
            Ok(())
        },
    ));
    // SAFETY: Async registration on the UI thread; does not pump a nested loop.
    let _ = unsafe { webview.AddScriptToExecuteOnDocumentCreated(&js, &handler) };
}

fn build_host_view(
    hwnd: isize,
    profiles_root: &Path,
    load: &T3ViewLoad,
    appearance: Option<&T3ResolvedAppearancePayload>,
    keyboard: Rc<RefCell<KeyboardPreferences>>,
    owner: T3WebViews,
) -> Result<HostView, String> {
    let parent = ParentWindow(
        NonZeroIsize::new(hwnd).ok_or_else(|| "T3 Code view is unavailable.".to_owned())?,
    );
    let profile = profiles_root.join(&load.data_store_identifier);
    let mut context = WebContext::new(Some(profile));
    let origin = Rc::new(RefCell::new(load.origin.clone()));
    let retiring = Rc::new(Cell::new(false));
    let popup_owner = owner.clone();
    let popup_retiring = Rc::clone(&retiring);
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_initialization_script_for_main_only(PINNED_THREAD_SCRIPT, true)
        .with_new_window_req_handler(move |url, _| {
            if !popup_retiring.get()
                && let NavigationDecision::OpenExternal(external) = popup_decision(&url)
            {
                popup_owner.push_event(T3WebViewEvent::OpenExternalUrl(external));
            }
            wry::NewWindowResponse::Deny
        })
        .with_visible(false)
        .build_as_child(&parent)
        .map_err(|error| format!("Could not create the T3 Code view: {error}"))?;

    let appearance_script_id = Rc::new(RefCell::new(None));
    if let Some(payload) = appearance {
        let _ = webview.set_theme(webview_theme_for_mode(&payload.appearance_mode));
        let script = appearance_apply_script(payload, false);
        install_appearance_doc_script(&webview.webview(), &appearance_script_id, &script);
    }

    attach_webview2_handlers(
        &webview,
        &load.host_key,
        &origin,
        &retiring,
        keyboard,
        owner,
    )
    .map_err(|error| format!("Could not configure the T3 Code view: {error}"))?;

    let lifecycle = HostViewLifecycle::new_loading(
        load.host_id.clone(),
        load.environment_id.clone(),
        load.thread_id.clone(),
        load.origin.clone(),
        load.used_fast_path,
        load.observed_available,
        load.observed_discovery_origin.clone(),
    );

    Ok(HostView {
        webview: Rc::new(webview),
        context,
        data_store_identifier: load.data_store_identifier.clone(),
        origin,
        retiring,
        appearance_script_id,
        held_leases: Vec::new(),
        is_visible: false,
        applied_appearance: appearance.cloned(),
        nav_tracker: NavigationTracker::default(),
        lifecycle,
    })
}

#[allow(clippy::too_many_lines)] // Registers WebView2 security, lifecycle, and shortcut callbacks in one place.
fn attach_webview2_handlers(
    webview: &WebView,
    host_key: &str,
    origin: &Rc<RefCell<String>>,
    retiring: &Rc<Cell<bool>>,
    keyboard: Rc<RefCell<KeyboardPreferences>>,
    owner: T3WebViews,
) -> windows_core::Result<()> {
    let core = webview.webview();
    let controller = webview.controller();
    let env = webview.environment();
    let mut token: i64 = 0;

    // Outgoing subresource / redirect filter: blocks requests to any loopback
    // listener other than the host's prepared origin so a Markdown image,
    // fetch, WebSocket, or redirect cannot leak the 127.0.0.1 session cookie
    // to another local account's loopback port, while keeping cookie-free
    // external resources working. Once retiring, blocks all requests.
    {
        let allowed = Rc::clone(origin);
        let is_retiring = Rc::clone(retiring);
        let star = HSTRING::from("*");
        // SAFETY: Registers a filter across all resource contexts (including
        // service/shared workers when WebView2 runtime supports ICoreWebView2_22).
        unsafe {
            if let Ok(core22) = core.cast::<ICoreWebView2_22>() {
                core22.AddWebResourceRequestedFilterWithRequestSourceKinds(
                    &star,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )?;
            } else {
                core.AddWebResourceRequestedFilter(&star, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
            }
            core.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let request = args.Request()?;
                    let mut uri_ptr = PWSTR::null();
                    request.Uri(&raw mut uri_ptr)?;
                    let uri = take_pwstr(uri_ptr);
                    let permitted = if is_retiring.get() {
                        retiring_subresource_allowed(&uri)
                    } else {
                        subresource_request_allowed(&uri, &allowed.borrow())
                    };
                    if !permitted {
                        let response = env.CreateWebResourceResponse(
                            None,
                            403,
                            &HSTRING::from("Forbidden"),
                            &HSTRING::from(""),
                        )?;
                        args.SetResponse(&response)?;
                    }
                    Ok(())
                })),
                &raw mut token,
            )?;
        }
    }

    // Main-frame navigation policy (with `IsUserInitiated` + `/pair` repair).
    {
        let allowed = Rc::clone(origin);
        let is_retiring = Rc::clone(retiring);
        let nav_owner = owner.clone();
        let key = host_key.to_owned();
        // SAFETY: Handlers stay valid for the lifetime of the WebView2 instance.
        unsafe {
            core.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut uri_ptr = PWSTR::null();
                    args.Uri(&raw mut uri_ptr)?;
                    let uri = take_pwstr(uri_ptr);
                    if is_retiring.get() {
                        if !retiring_navigation_allowed(&uri, true) {
                            args.SetCancel(true)?;
                        }
                        return Ok(());
                    }
                    let mut nav_id = 0_u64;
                    let _ = args.NavigationId(&raw mut nav_id);
                    let mut user_initiated = BOOL::default();
                    let _ = args.IsUserInitiated(&raw mut user_initiated);
                    // Drop the `origin` RefCell borrow before dispatching any
                    // action that may retire the view and mutate `origin`.
                    let decision = {
                        let allowed_origin = allowed.borrow();
                        navigation_decision(&uri, &allowed_origin, true, user_initiated.as_bool())
                    };
                    match decision {
                        NavigationDecision::Allow => {
                            if uri != "about:blank" {
                                nav_owner.note_navigation_starting(&key, nav_id, &uri);
                            }
                        }
                        NavigationDecision::Cancel => {
                            args.SetCancel(true)?;
                        }
                        NavigationDecision::OpenExternal(external) => {
                            args.SetCancel(true)?;
                            nav_owner.push_event(T3WebViewEvent::OpenExternalUrl(external));
                        }
                        NavigationDecision::TriggerRepair => {
                            args.SetCancel(true)?;
                            nav_owner.handle_pairing_navigation(&key, nav_id);
                        }
                    }
                    Ok(())
                })),
                &raw mut token,
            )?;
        }
    }

    // Subframe navigation policy (blocks cross-port loopback subframes).
    {
        let allowed = Rc::clone(origin);
        let is_retiring = Rc::clone(retiring);
        // SAFETY: Handler stays valid for the lifetime of the WebView2 instance.
        unsafe {
            core.add_FrameNavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut uri_ptr = PWSTR::null();
                    args.Uri(&raw mut uri_ptr)?;
                    let uri = take_pwstr(uri_ptr);
                    if is_retiring.get() {
                        if !retiring_navigation_allowed(&uri, false) {
                            args.SetCancel(true)?;
                        }
                        return Ok(());
                    }
                    let mut user_initiated = BOOL::default();
                    let _ = args.IsUserInitiated(&raw mut user_initiated);
                    let decision = {
                        let allowed_origin = allowed.borrow();
                        navigation_decision(&uri, &allowed_origin, false, user_initiated.as_bool())
                    };
                    if decision != NavigationDecision::Allow {
                        args.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &raw mut token,
            )?;
        }
    }

    // Navigation completion (fast-path recovery, lease cleanup, `/pair` check).
    {
        let comp_owner = owner.clone();
        let is_retiring = Rc::clone(retiring);
        let key = host_key.to_owned();
        // SAFETY: Handler stays valid for the lifetime of the WebView2 instance.
        unsafe {
            core.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                    if is_retiring.get() {
                        return Ok(());
                    }
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut nav_id = 0_u64;
                    let _ = args.NavigationId(&raw mut nav_id);
                    let mut is_success = BOOL::default();
                    let _ = args.IsSuccess(&raw mut is_success);
                    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                    let _ = args.WebErrorStatus(&raw mut status);
                    let current_url = sender.as_ref().and_then(webview_source_url);
                    comp_owner.handle_navigation_completed(
                        &key,
                        nav_id,
                        is_success.as_bool(),
                        status,
                        current_url.as_deref(),
                    );
                    Ok(())
                })),
                &raw mut token,
            )?;
        }
    }

    // Client-side SPA route changes (`replaceState("/pair")` and `pushState` thread switches).
    {
        let src_owner = owner.clone();
        let is_retiring = Rc::clone(retiring);
        let key = host_key.to_owned();
        // SAFETY: Handler stays valid for the lifetime of the WebView2 instance.
        unsafe {
            core.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |sender, _| {
                    if is_retiring.get() {
                        return Ok(());
                    }
                    let url = sender.as_ref().and_then(webview_source_url);
                    src_owner.handle_source_changed(&key, url);
                    Ok(())
                })),
                &raw mut token,
            )?;
        }
    }
    {
        let hist_owner = owner.clone();
        let is_retiring = Rc::clone(retiring);
        let key = host_key.to_owned();
        // SAFETY: Handler stays valid for the lifetime of the WebView2 instance.
        unsafe {
            core.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |sender, _| {
                    if is_retiring.get() {
                        return Ok(());
                    }
                    let url = sender.as_ref().and_then(webview_source_url);
                    hist_owner.handle_source_changed(&key, url);
                    Ok(())
                })),
                &raw mut token,
            )?;
        }
    }

    // Renderer / browser process crash recovery.
    {
        let fail_owner = owner.clone();
        let is_retiring = Rc::clone(retiring);
        let key = host_key.to_owned();
        // SAFETY: Handler stays valid for the lifetime of the WebView2 instance.
        unsafe {
            core.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    if is_retiring.get() {
                        return Ok(());
                    }
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    let _ = args.ProcessFailedKind(&raw mut kind);
                    fail_owner.handle_process_failed(&key, kind);
                    Ok(())
                })),
                &raw mut token,
            )?;
        }
    }

    // Ghosthub application shortcut pass-through while WebView2 has focus.
    {
        let key_owner = owner;
        let is_retiring = Rc::clone(retiring);
        // SAFETY: Handler stays valid for the lifetime of the controller.
        unsafe {
            controller.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    if is_retiring.get() {
                        return Ok(());
                    }
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                    args.KeyEventKind(&raw mut kind)?;
                    if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                        && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                    {
                        return Ok(());
                    }
                    let mut vk = 0_u32;
                    args.VirtualKey(&raw mut vk)?;
                    let modifiers = Win32Modifiers {
                        ctrl: GetKeyState(i32::from(VK_CONTROL)) < 0,
                        alt: GetKeyState(i32::from(VK_MENU)) < 0,
                        shift: GetKeyState(i32::from(VK_SHIFT)) < 0,
                        win: GetKeyState(i32::from(VK_LWIN)) < 0
                            || GetKeyState(i32::from(VK_RWIN)) < 0,
                    };
                    let action = {
                        let prefs = keyboard.borrow();
                        match_win32_shortcut(vk, modifiers, &prefs)
                    };
                    if let Some(action) = action {
                        args.SetHandled(true)?;
                        key_owner.push_event(T3WebViewEvent::Shortcut(action));
                    }
                    Ok(())
                })),
                &raw mut token,
            )?;
        }
    }

    Ok(())
}
