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
use std::collections::HashMap;
use std::num::NonZeroIsize;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{Bounds, Pixels};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use wry::{Rect, WebContext, WebView, WebViewBuilder};

/// Keeps T3 Code's left thread sidebar hidden so the pane shows one thread.
const PINNED_THREAD_SCRIPT: &str = r#"(() => {
  try { localStorage.setItem("chat_thread_sidebar_open", "false"); } catch {}
  const installStyle = () => {
    if (document.getElementById("ghosthub-t3-pinned-style")) return;
    const style = document.createElement("style");
    style.id = "ghosthub-t3-pinned-style";
    style.textContent = `
      [data-slot="sidebar"],
      [data-slot="sidebar-rail"],
      [data-sidebar="trigger"] {
        display: none !important;
      }
    `;
    (document.head || document.documentElement).appendChild(style);
  };
  if (document.documentElement) {
    installStyle();
  } else {
    document.addEventListener("DOMContentLoaded", installStyle, { once: true });
  }
})();"#;

const CREATE_TIMER_ID: usize = 0x6768_7433;

struct HostView {
    webview: Rc<WebView>,
    // `WebView2` keeps using the environment the context created.
    _context: WebContext,
    data_store_identifier: String,
    /// Shared with the navigation handler, which allows only this origin.
    origin: Rc<RefCell<String>>,
}

/// What a thread view needs from a prepared T3 Code endpoint.
pub(crate) struct T3ViewLoad {
    pub(crate) host_key: String,
    pub(crate) data_store_identifier: String,
    pub(crate) origin: String,
    pub(crate) url: String,
    pub(crate) cookie: wry::cookie::Cookie<'static>,
}

#[derive(Default)]
struct State {
    views: HashMap<String, HostView>,
    active: Option<String>,
    pending: Option<(isize, PathBuf, T3ViewLoad)>,
    error: Option<String>,
}

/// Retained per-host T3 Code views for one Ghosthub window.
#[derive(Clone, Default)]
pub(crate) struct T3WebViews {
    state: Rc<RefCell<State>>,
    changed: Rc<Cell<bool>>,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<isize, T3WebViews>> = RefCell::new(HashMap::new());
}

impl T3WebViews {
    pub(crate) fn active_webview(&self) -> Option<Rc<WebView>> {
        let state = self.state.borrow();
        let key = state.active.as_ref()?;
        state.views.get(key).map(|view| Rc::clone(&view.webview))
    }

    pub(crate) fn is_active(&self) -> bool {
        self.state.borrow().active.is_some()
    }

    /// Returns whether a view was created or failed since the last call, and
    /// the failure message if one occurred.
    pub(crate) fn take_change(&self) -> (bool, Option<String>) {
        let error = self.state.borrow_mut().error.take();
        (self.changed.replace(false), error)
    }

    /// Queues `load` for the window's message loop, which creates or reuses
    /// the host's view and loads the thread.
    pub(crate) fn request(&self, window: &gpui::Window, profiles_root: &Path, load: T3ViewLoad) {
        let Some(hwnd) = window_hwnd(window) else {
            self.fail("T3 Code view is unavailable.".to_owned());
            return;
        };
        self.state.borrow_mut().pending = Some((hwnd, profiles_root.to_path_buf(), load));
        WINDOWS.with(|windows| windows.borrow_mut().insert(hwnd, self.clone()));
        // SAFETY: `hwnd` is the live GPUI window that owns this view set, and
        // the callback only reads thread-local state on this UI thread.
        unsafe {
            SetTimer(hwnd as HWND, CREATE_TIMER_ID, 0, Some(on_create_timer));
        }
    }

    /// Shows or hides the active view without changing which one is active,
    /// so GPUI overlays drawn under the native child window stay visible.
    pub(crate) fn set_visible(&self, visible: bool) {
        let state = self.state.borrow();
        if let Some(view) = state.active.as_ref().and_then(|key| state.views.get(key)) {
            let _ = view.webview.set_visible(visible);
        }
    }

    /// Hides every view, for example when a terminal session is selected.
    pub(crate) fn hide(&self) {
        let mut state = self.state.borrow_mut();
        for view in state.views.values() {
            let _ = view.webview.set_visible(false);
        }
        state.active = None;
    }

    fn run_pending(&self) {
        let Some((hwnd, profiles_root, load)) = self.state.borrow_mut().pending.take() else {
            return;
        };
        let reusable = self
            .state
            .borrow()
            .views
            .get(&load.host_key)
            .is_some_and(|view| view.data_store_identifier == load.data_store_identifier);
        if !reusable {
            self.state.borrow_mut().views.remove(&load.host_key);
            // No borrow is held here: building runs a nested message loop that
            // lets GPUI render, and rendering reads this state.
            match build_host_view(hwnd, &profiles_root, &load) {
                Ok(view) => {
                    self.state
                        .borrow_mut()
                        .views
                        .insert(load.host_key.clone(), view);
                }
                Err(message) => {
                    self.fail(message);
                    return;
                }
            }
        }
        if let Err(message) = self.show(load) {
            self.fail(message);
        }
        self.changed.set(true);
    }

    fn show(&self, load: T3ViewLoad) -> Result<(), String> {
        let mut state = self.state.borrow_mut();
        for (key, view) in &state.views {
            if *key != load.host_key {
                let _ = view.webview.set_visible(false);
            }
        }
        let view = state
            .views
            .get(&load.host_key)
            .ok_or_else(|| "T3 Code view is unavailable.".to_owned())?;
        view.webview
            .set_cookie(&load.cookie)
            .map_err(|error| format!("Could not sign in to T3 Code: {error}"))?;
        view.origin.replace(load.origin.clone());
        view.webview
            .load_url(&load.url)
            .map_err(|error| format!("Could not open the T3 Code thread: {error}"))?;
        let _ = view.webview.set_visible(true);
        let _ = view.webview.focus();
        state.active = Some(load.host_key);
        Ok(())
    }

    fn fail(&self, message: String) {
        self.state.borrow_mut().error = Some(message);
        self.changed.set(true);
    }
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

fn build_host_view(
    hwnd: isize,
    profiles_root: &Path,
    load: &T3ViewLoad,
) -> Result<HostView, String> {
    let parent = ParentWindow(
        NonZeroIsize::new(hwnd).ok_or_else(|| "T3 Code view is unavailable.".to_owned())?,
    );
    let profile = profiles_root.join(&load.data_store_identifier);
    let mut context = WebContext::new(Some(profile));
    let origin = Rc::new(RefCell::new(load.origin.clone()));
    let allowed = Rc::clone(&origin);
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_initialization_script_for_main_only(PINNED_THREAD_SCRIPT, true)
        .with_navigation_handler(move |url| is_same_origin(&url, &allowed.borrow()))
        .with_new_window_req_handler(|url, _| {
            if url.starts_with("http://") || url.starts_with("https://") {
                let _ = std::process::Command::new("rundll32")
                    .args(["url.dll,FileProtocolHandler", &url])
                    .spawn();
            }
            wry::NewWindowResponse::Deny
        })
        .with_visible(false)
        .build_as_child(&parent)
        .map_err(|error| format!("Could not create the T3 Code view: {error}"))?;
    Ok(HostView {
        webview: Rc::new(webview),
        _context: context,
        data_store_identifier: load.data_store_identifier.clone(),
        origin,
    })
}

/// Allows `about:blank` and URLs on exactly `origin` (scheme, host, and port).
fn is_same_origin(url: &str, origin: &str) -> bool {
    if url == "about:blank" {
        return true;
    }
    let origin = origin.trim_end_matches('/');
    url.strip_prefix(origin)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
}
