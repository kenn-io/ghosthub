//! Pure navigation, script-injection, shortcut-routing, and lifecycle policy
//! for embedded T3 Code webviews.
//!
//! Kept platform-independent so every security and lifecycle invariant is
//! unit-tested on both Linux and Windows, matching the macOS `WKWebView`
//! reference in `Sources/App/T3ThreadWebView.swift`.

use std::time::{Duration, Instant};

use url::{Host, Url};
use workspace::{KeyboardPreferences, ShortcutAction, T3ResolvedAppearancePayload};

/// Keeps T3 Code's left thread sidebar hidden so the embedded pane shows one
/// thread and its metadata/PR status card directly.
pub(crate) const PINNED_THREAD_SCRIPT: &str = r#"(() => {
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

/// Settle window after a successful load off `/pair` before clearing the
/// one-shot automatic re-pairing guard (prevents infinite `/pair` loops when a
/// freshly issued cookie is still rejected by the server).
pub(crate) const PAIR_REPAIR_SETTLE_WINDOW: Duration = Duration::from_secs(3);

/// Error shown when a host's T3 Code environment ID changes out from under a
/// retained thread view.
pub(crate) const ENVIRONMENT_CHANGED_MESSAGE: &str =
    "This T3 Code host's environment changed. Re-open the thread from the T3 finder.";

/// Error shown when a second `/pair` redirect arrives before the settle window
/// passes.
pub(crate) const SESSION_EXPIRED_MESSAGE: &str =
    "T3 Code session expired. Re-open the thread from the T3 finder to pair again.";

/// Error shown when the host's T3 Code server is no longer running.
pub(crate) const SERVER_UNAVAILABLE_MESSAGE: &str = "T3 Code server is not running on this host.";

/// Error shown when the embedded `WebView2` renderer process crashes.
pub(crate) const VIEW_PROCESS_FAILED_MESSAGE: &str =
    "T3 Code view stopped unexpectedly. Retry to reload.";

/// Pure navigation policy decision for main-frame, subframe, and popup requests.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum NavigationDecision {
    Allow,
    Cancel,
    OpenExternal(String),
    TriggerRepair,
}

/// Decides how to handle a navigation request inside an embedded T3 Code view.
#[must_use]
pub(crate) fn navigation_decision(
    target_url: &str,
    server_origin: &str,
    is_main_frame: bool,
    is_user_initiated: bool,
) -> NavigationDecision {
    let Ok(target) = Url::parse(target_url) else {
        return NavigationDecision::Cancel;
    };
    let scheme = target.scheme();

    if !is_main_frame {
        if !matches!(scheme, "http" | "https" | "about" | "blob" | "data") {
            return NavigationDecision::Cancel;
        }
        // Never allow a subframe to hit a different loopback port: RFC 6265
        // scopes cookies by hostname without port, so another local listener
        // on 127.0.0.1 would otherwise receive the host's T3 session cookie.
        if matches!(scheme, "http" | "https")
            && is_loopback_url(&target)
            && !is_same_origin_url(&target, server_origin)
        {
            return NavigationDecision::Cancel;
        }
        return NavigationDecision::Allow;
    }

    if target_url == "about:blank" {
        return NavigationDecision::Allow;
    }

    if is_same_origin_url(&target, server_origin) {
        if target.path() == "/pair" {
            return NavigationDecision::TriggerRepair;
        }
        return NavigationDecision::Allow;
    }

    // Only open cross-origin http(s) URLs in the external browser when the user
    // explicitly initiated the navigation. Script redirects and non-web schemes
    // (`file://`, `ssh://`, `vscode://`, `javascript:`) are blocked.
    if is_user_initiated && matches!(scheme, "http" | "https") {
        return NavigationDecision::OpenExternal(target.to_string());
    }
    NavigationDecision::Cancel
}

/// Decides how to handle a `window.open` / new-window request from T3 Code.
#[must_use]
pub(crate) fn popup_decision(target_url: &str) -> NavigationDecision {
    let Ok(target) = Url::parse(target_url) else {
        return NavigationDecision::Cancel;
    };
    if matches!(target.scheme(), "http" | "https") {
        NavigationDecision::OpenExternal(target.to_string())
    } else {
        NavigationDecision::Cancel
    }
}

/// Returns whether `url` and `server_origin` share the exact scheme, host, and
/// effective port.
#[must_use]
pub(crate) fn is_same_origin(url: &str, server_origin: &str) -> bool {
    Url::parse(url).is_ok_and(|parsed| is_same_origin_url(&parsed, server_origin))
}

fn is_same_origin_url(target: &Url, server_origin: &str) -> bool {
    let Ok(origin) = Url::parse(server_origin) else {
        return false;
    };
    let Some(target_host) = normalized_host(target) else {
        return false;
    };
    let Some(origin_host) = normalized_host(&origin) else {
        return false;
    };
    target.scheme() == origin.scheme()
        && target_host == origin_host
        && target.port_or_known_default() == origin.port_or_known_default()
}

fn normalized_host(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    let trimmed = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(&host);
    Some(trimmed.to_owned())
}

/// Decides whether an outgoing subresource request (images, scripts, fetch,
/// frames, `WebSockets`, and redirects) is allowed inside an embedded T3 Code
/// view. Any loopback destination other than `server_origin` is blocked so a
/// remote thread's Markdown image or redirect cannot leak the host's
/// `127.0.0.1` session cookie to another local account's loopback listener.
/// Cookie-free external `http(s)` resources remain allowed.
#[must_use]
pub(crate) fn subresource_request_allowed(target_url: &str, server_origin: &str) -> bool {
    let Ok(target) = Url::parse(target_url) else {
        return false;
    };
    match target.scheme() {
        "http" | "https" | "ws" | "wss" => {
            if is_loopback_url(&target) {
                is_same_origin_or_ws(&target, server_origin)
            } else {
                true
            }
        }
        "about" | "blob" | "data" => true,
        _ => false,
    }
}

/// While a `WebView2` view is retiring (waiting for `about:blank` or
/// `controller.Close()`), only main-frame navigation to `about:blank` is
/// allowed so no authenticated T3 or cross-origin navigation can proceed.
#[must_use]
pub(crate) fn retiring_navigation_allowed(target_url: &str, is_main_frame: bool) -> bool {
    is_main_frame && target_url == "about:blank"
}

/// While a `WebView2` view is retiring, every outgoing subresource request is
/// blocked (failing closed so no cookies or requests can leave the old page).
#[must_use]
pub(crate) const fn retiring_subresource_allowed(_target_url: &str) -> bool {
    false
}

/// Loopback listener leases for a retiring view may only be released once
/// `about:blank` finishes unloading the old document, the browser/renderer
/// process has exited, or the `WebView2` controller is confirmed closed.
/// Failing closed keeps ports reserved until process exit if teardown errors.
#[must_use]
pub(crate) const fn should_release_leases_after_retirement(
    blank_loaded: bool,
    process_exited: bool,
    controller_closed: bool,
) -> bool {
    blank_loaded || process_exited || controller_closed
}

/// Restores keyboard focus to an active ready `WebView2` only on the
/// transition from hidden to visible (for example after dismissing an overlay),
/// avoiding focus theft while overlays stay open or during routine renders.
#[must_use]
pub(crate) const fn should_focus_after_visibility_change(
    was_visible: bool,
    allow_visible: bool,
) -> bool {
    !was_visible && allow_visible
}

/// Tracks which `WebView2` main-frame navigation belongs to the current
/// document load and selection so callbacks from an older superseded
/// navigation cannot mark a newer selection ready, focus the old page, or
/// block the newer selection's load.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct NavigationTracker {
    loading_generation: Option<u64>,
    expected_url: Option<String>,
    current_navigation_id: Option<u64>,
}

impl NavigationTracker {
    /// Invalidates any in-flight navigation from a prior selection as soon as
    /// endpoint preparation starts for a new selection.
    pub(crate) fn on_begin_preparing(&mut self) {
        self.loading_generation = None;
        self.expected_url = None;
        self.current_navigation_id = None;
    }

    /// Arms tracking for a new `load_url` belonging to `active_generation`.
    pub(crate) fn on_begin_document_load(&mut self, active_generation: u64, url: String) {
        self.loading_generation = Some(active_generation);
        self.expected_url = Some(url);
        self.current_navigation_id = None;
    }

    /// Records and validates an allowed main-frame `NavigationStarting`
    /// callback. Returns `true` if `nav_id` belongs to the current navigation
    /// and selection.
    pub(crate) fn on_navigation_starting(
        &mut self,
        load_phase: LoadPhase,
        active_generation: Option<u64>,
        nav_id: u64,
        url: &str,
    ) -> bool {
        match load_phase {
            LoadPhase::Preparing => false,
            LoadPhase::Navigating => {
                if active_generation.is_some_and(|gen_id| Some(gen_id) != self.loading_generation) {
                    return false;
                }
                if let Some(tracked) = self.current_navigation_id {
                    return tracked == nav_id;
                }
                if self
                    .expected_url
                    .as_deref()
                    .is_some_and(|expected| urls_match(url, expected))
                {
                    self.current_navigation_id = Some(nav_id);
                    true
                } else {
                    false
                }
            }
            LoadPhase::Idle => {
                self.current_navigation_id = Some(nav_id);
                true
            }
        }
    }

    /// Whether a `NavigationStarting` redirect to `/pair` belongs to the
    /// current navigation and selection.
    #[must_use]
    pub(crate) fn accepts_pairing_navigation(
        &self,
        load_phase: LoadPhase,
        active_generation: Option<u64>,
        nav_id: u64,
    ) -> bool {
        match load_phase {
            LoadPhase::Preparing => false,
            LoadPhase::Navigating => {
                active_generation.is_none_or(|gen_id| Some(gen_id) == self.loading_generation)
                    && self.current_navigation_id == Some(nav_id)
            }
            LoadPhase::Idle => true,
        }
    }

    /// Whether a `NavigationCompleted` callback belongs to the current
    /// navigation and selection.
    #[must_use]
    pub(crate) fn accepts_navigation_completed(
        &self,
        load_phase: LoadPhase,
        active_generation: Option<u64>,
        nav_id: u64,
    ) -> bool {
        match load_phase {
            LoadPhase::Preparing => false,
            LoadPhase::Navigating => {
                active_generation.is_none_or(|gen_id| Some(gen_id) == self.loading_generation)
                    && self.current_navigation_id == Some(nav_id)
            }
            LoadPhase::Idle => self.current_navigation_id == Some(nav_id),
        }
    }

    /// Whether a `SourceChanged` / `HistoryChanged` callback belongs to the
    /// current navigation and selection.
    #[must_use]
    pub(crate) fn accepts_source_changed(
        &self,
        load_phase: LoadPhase,
        active_generation: Option<u64>,
    ) -> bool {
        match load_phase {
            LoadPhase::Preparing => false,
            LoadPhase::Navigating => {
                active_generation.is_none_or(|gen_id| Some(gen_id) == self.loading_generation)
                    && self.current_navigation_id.is_some()
            }
            LoadPhase::Idle => true,
        }
    }
}

fn urls_match(left: &str, right: &str) -> bool {
    match (Url::parse(left), Url::parse(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

fn is_same_origin_or_ws(target: &Url, server_origin: &str) -> bool {
    let Ok(origin) = Url::parse(server_origin) else {
        return false;
    };
    let schemes_match = match (target.scheme(), origin.scheme()) {
        ("http" | "ws", "http") | ("https" | "wss", "https") => true,
        (a, b) => a == b,
    };
    let Some(target_host) = normalized_host(target) else {
        return false;
    };
    let Some(origin_host) = normalized_host(&origin) else {
        return false;
    };
    schemes_match
        && target_host == origin_host
        && target.port_or_known_default() == origin.port_or_known_default()
}

fn is_loopback_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
        }
        Some(Host::Domain(domain)) => {
            let lower = domain.to_ascii_lowercase();
            lower == "localhost" || lower.ends_with(".localhost")
        }
        None => false,
    }
}

/// Returns whether `url` is T3 Code's `/pair` route on `server_origin`.
#[must_use]
pub(crate) fn is_pairing_url(url: &str, server_origin: &str) -> bool {
    Url::parse(url)
        .is_ok_and(|parsed| is_same_origin_url(&parsed, server_origin) && parsed.path() == "/pair")
}

/// Extracts `thread_id` when `url` is T3 Code's route for a thread in
/// `environment_id` on `server_origin` (`/<environment_id>/<thread_id>`).
/// Requiring the pane's own environment keeps two-segment routes such as
/// `/settings/general` from reading as threads.
#[must_use]
pub(crate) fn thread_id_in_route_url(
    url: &str,
    server_origin: &str,
    environment_id: &str,
) -> Option<String> {
    if environment_id.is_empty() {
        return None;
    }
    let parsed = Url::parse(url).ok()?;
    if !is_same_origin_url(&parsed, server_origin) {
        return None;
    }
    let raw_path = parsed.path();
    let segments: Vec<&str> = raw_path.split('/').collect();
    if segments.len() != 3 || !segments[0].is_empty() {
        return None;
    }
    let env_segment = percent_decode(segments[1])?;
    if env_segment != environment_id {
        return None;
    }
    let thread_id = percent_decode(segments[2])?;
    (!thread_id.is_empty()).then_some(thread_id)
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[index + 1])?;
            let lo = hex_nibble(bytes[index + 2])?;
            out.push((hi << 4) | lo);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Builds the JS snippet that switches T3 Code's `TanStack` Router client-side
/// via `history.pushState` with zero SPA reload.
#[must_use]
pub(crate) fn spa_navigate_script(encoded_path: &str) -> String {
    let json_path = serde_json::to_string(encoded_path).unwrap_or_else(|_| "\"/\"".to_owned());
    format!(
        r#"(() => {{
  const next = {json_path};
  if (window.location.pathname === next) return true;
  const current = (window.history.state && typeof window.history.state === "object")
    ? window.history.state
    : {{}};
  const nextIndex = typeof current.__TSR_index === "number"
    ? current.__TSR_index + 1
    : 1;
  window.history.pushState({{ ...current, __TSR_index: nextIndex }}, "", next);
  return true;
}})();"#
    )
}

/// Builds the JS snippet that writes Ghosthub's resolved T3 appearance settings
/// into `localStorage` and optionally dispatches `StorageEvent`s for live
/// updates without reloading the SPA.
#[must_use]
pub(crate) fn appearance_apply_script(
    payload: &T3ResolvedAppearancePayload,
    dispatch_storage_events: bool,
) -> String {
    let mode_json =
        serde_json::to_string(&payload.appearance_mode).unwrap_or_else(|_| "\"system\"".to_owned());
    let dispatch_literal = if dispatch_storage_events {
        "true"
    } else {
        "false"
    };
    let patch_json = &payload.client_settings_patch_json;
    format!(
        r#"(() => {{
  try {{
    const patch = {patch_json};
    const mode = {mode_json};
    const settingsKey = "t3code:client-settings:v1";
    let current = {{}};
    try {{
      const raw = window.localStorage.getItem(settingsKey);
      if (raw) {{
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {{
          current = parsed;
        }}
      }}
    }} catch {{}}
    const nextSettings = JSON.stringify({{ ...current, ...patch }});
    window.localStorage.setItem(settingsKey, nextSettings);

    const modeKey = "t3code:theme-appearance-mode";
    const followKey = "t3code:theme-follow-system";
    const themeKey = "t3code:theme";
    window.localStorage.setItem(modeKey, mode);
    window.localStorage.setItem(followKey, mode === "system" ? "true" : "false");
    const existingTheme = window.localStorage.getItem(themeKey);
    if (!existingTheme || existingTheme === "system" || existingTheme === "light" || existingTheme === "dark") {{
      window.localStorage.setItem(themeKey, mode);
    }}

    if ({dispatch_literal}) {{
      window.dispatchEvent(new StorageEvent("storage", {{
        key: settingsKey,
        newValue: nextSettings
      }}));
      window.dispatchEvent(new StorageEvent("storage", {{
        key: modeKey,
        newValue: mode
      }}));
    }}
  }} catch {{}}
}})();"#
    )
}

/// Whether `action` is owned by Ghosthub even when an embedded T3 Code webview
/// has keyboard focus. Terminal-only splits and font zoom stay out of the way
/// so `WebView2`'s own text editing and page shortcuts continue working.
#[must_use]
pub(crate) const fn shortcut_reserved_over_webview(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::CommandPalette
            | ShortcutAction::T3ThreadFinder
            | ShortcutAction::ToggleSidebar
            | ShortcutAction::NextSession
            | ShortcutAction::PreviousSession
            | ShortcutAction::NewWindow
            | ShortcutAction::Quit
    )
}

/// Modifier key state sampled during `WebView2`'s `AcceleratorKeyPressed`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // Direct Win32 modifier key flags.
pub(crate) struct Win32Modifiers {
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
    pub(crate) win: bool,
}

/// Matches a Win32 virtual key + modifier state from `WebView2`'s
/// `AcceleratorKeyPressed` callback against Ghosthub's configured shortcuts.
#[must_use]
pub(crate) fn match_win32_shortcut(
    virtual_key: u32,
    modifiers: Win32Modifiers,
    preferences: &KeyboardPreferences,
) -> Option<ShortcutAction> {
    if modifiers.win || (!modifiers.ctrl && !modifiers.alt) {
        return None;
    }
    let key_name = win32_vk_to_key_name(virtual_key)?;
    let mut parts = Vec::with_capacity(4);
    if modifiers.ctrl {
        parts.push("ctrl");
    }
    if modifiers.alt {
        parts.push("alt");
    }
    if modifiers.shift {
        parts.push("shift");
    }
    parts.push(key_name);
    let candidate = parts.join("+");

    ShortcutAction::ALL.into_iter().find(|&action| {
        shortcut_reserved_over_webview(action)
            && preferences
                .binding(action)
                .is_some_and(|chord| chord.config_value() == candidate)
    })
}

/// Maps Win32 `VK_*` codes to Ghosthub `KeyChord` key names.
const fn win32_vk_to_key_name(vk: u32) -> Option<&'static str> {
    match vk {
        0x08 => Some("backspace"),
        0x09 => Some("tab"),
        0x0D => Some("enter"),
        0x1B => Some("escape"),
        0x20 => Some("space"),
        0x21 => Some("pageup"),
        0x22 => Some("pagedown"),
        0x23 => Some("end"),
        0x24 => Some("home"),
        0x25 => Some("left"),
        0x26 => Some("up"),
        0x27 => Some("right"),
        0x28 => Some("down"),
        0x2E => Some("delete"),
        0x30 => Some("0"),
        0x31 => Some("1"),
        0x32 => Some("2"),
        0x33 => Some("3"),
        0x34 => Some("4"),
        0x35 => Some("5"),
        0x36 => Some("6"),
        0x37 => Some("7"),
        0x38 => Some("8"),
        0x39 => Some("9"),
        0x41 => Some("a"),
        0x42 => Some("b"),
        0x43 => Some("c"),
        0x44 => Some("d"),
        0x45 => Some("e"),
        0x46 => Some("f"),
        0x47 => Some("g"),
        0x48 => Some("h"),
        0x49 => Some("i"),
        0x4A => Some("j"),
        0x4B => Some("k"),
        0x4C => Some("l"),
        0x4D => Some("m"),
        0x4E => Some("n"),
        0x4F => Some("o"),
        0x50 => Some("p"),
        0x51 => Some("q"),
        0x52 => Some("r"),
        0x53 => Some("s"),
        0x54 => Some("t"),
        0x55 => Some("u"),
        0x56 => Some("v"),
        0x57 => Some("w"),
        0x58 => Some("x"),
        0x59 => Some("y"),
        0x5A => Some("z"),
        0x70 => Some("f1"),
        0x71 => Some("f2"),
        0x72 => Some("f3"),
        0x73 => Some("f4"),
        0x74 => Some("f5"),
        0x75 => Some("f6"),
        0x76 => Some("f7"),
        0x77 => Some("f8"),
        0x78 => Some("f9"),
        0x79 => Some("f10"),
        0x7A => Some("f11"),
        0x7B => Some("f12"),
        0xBA => Some(";"),
        0xBB => Some("="),
        0xBC => Some(","),
        0xBD => Some("-"),
        0xBE => Some("."),
        0xBF => Some("/"),
        0xC0 => Some("`"),
        0xDB => Some("["),
        0xDC => Some("\\"),
        0xDD => Some("]"),
        0xDE => Some("'"),
        _ => None,
    }
}

/// Load lifecycle state for one retained per-host T3 Code view.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ViewLoadState {
    Loading,
    Ready,
    Failed { message: String, recoverable: bool },
}

/// Where an embedded view currently sits in its load lifecycle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LoadPhase {
    /// No endpoint preparation or `WebView2` document load is in flight.
    Idle,
    /// Off-thread endpoint preparation or repair is running; duplicate `/pair`
    /// callbacks from the previous document are ignored until the replacement
    /// navigation starts.
    Preparing,
    /// `WebView2::load_url` is in flight; a `/pair` redirect here means the
    /// loaded session cookie was rejected and must trigger bounded re-pairing.
    Navigating,
}

/// Pure lifecycle state tracked per retained host view so repair loops,
/// fast-path recovery, same-host `pushState`, and tunnel/environment
/// reconciliation are deterministic and testable on every platform.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)] // Independent recovery and retry fences.
pub(crate) struct HostViewLifecycle {
    pub(crate) host_id: String,
    pub(crate) environment_id: String,
    pub(crate) thread_id: String,
    pub(crate) loaded_origin: String,
    pub(crate) last_observed_available: bool,
    pub(crate) last_observed_discovery_origin: Option<String>,
    pub(crate) load_state: ViewLoadState,
    pub(crate) load_phase: LoadPhase,
    pub(crate) last_load_used_fast_path: bool,
    pub(crate) has_attempted_repair: bool,
    pub(crate) has_attempted_load_recovery: bool,
    pub(crate) has_retried_recoverable_failure_for_origin: bool,
    pub(crate) repair_settle_deadline: Option<Instant>,
}

/// Action returned by [`HostViewLifecycle::reconcile_discovery`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DiscoveryReconcileAction {
    NoOp,
    TeardownUnavailable,
    TeardownEnvironmentChanged,
    ReloadForOriginChange,
    RetryRecoverableFailure,
}

/// Action returned by [`HostViewLifecycle::on_pairing_redirect`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PairingRedirectAction {
    Ignore,
    RequestRePair,
    FailExpired,
}

/// Action returned by [`HostViewLifecycle::on_navigation_failed`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum NavigationFailAction {
    RetryWithRepair,
    FailRecoverable,
}

impl HostViewLifecycle {
    #[must_use]
    pub(crate) fn new_preparing(
        host_id: String,
        environment_id: String,
        thread_id: String,
        observed_available: bool,
        observed_discovery_origin: Option<String>,
    ) -> Self {
        Self {
            host_id,
            environment_id,
            thread_id,
            loaded_origin: String::new(),
            last_observed_available: observed_available,
            last_observed_discovery_origin: observed_discovery_origin
                .map(|origin| origin.trim_end_matches('/').to_owned()),
            load_state: ViewLoadState::Loading,
            load_phase: LoadPhase::Preparing,
            last_load_used_fast_path: false,
            has_attempted_repair: false,
            has_attempted_load_recovery: false,
            has_retried_recoverable_failure_for_origin: false,
            repair_settle_deadline: None,
        }
    }

    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_loading(
        host_id: String,
        environment_id: String,
        thread_id: String,
        loaded_origin: String,
        used_fast_path: bool,
        observed_available: bool,
        observed_discovery_origin: Option<String>,
    ) -> Self {
        Self {
            host_id,
            environment_id,
            thread_id,
            loaded_origin,
            last_observed_available: observed_available,
            last_observed_discovery_origin: observed_discovery_origin
                .map(|origin| origin.trim_end_matches('/').to_owned()),
            load_state: ViewLoadState::Loading,
            load_phase: LoadPhase::Navigating,
            last_load_used_fast_path: used_fast_path,
            has_attempted_repair: false,
            has_attempted_load_recovery: false,
            has_retried_recoverable_failure_for_origin: false,
            repair_settle_deadline: None,
        }
    }

    /// Whether switching to `(environment_id, thread_id)` on this host can use
    /// client-side `history.pushState` without reloading the T3 SPA.
    #[must_use]
    pub(crate) fn can_spa_navigate(&self, environment_id: &str, current_url: Option<&str>) -> bool {
        if self.load_state != ViewLoadState::Ready || self.load_phase != LoadPhase::Idle {
            return false;
        }
        if !environment_id.is_empty()
            && !self.environment_id.is_empty()
            && self.environment_id != environment_id
        {
            return false;
        }
        current_url.is_some_and(|url| is_same_origin(url, &self.loaded_origin))
    }

    /// Records the start of off-thread endpoint preparation for
    /// `(environment_id, thread_id)`.
    pub(crate) fn begin_preparing(
        &mut self,
        environment_id: String,
        thread_id: String,
        observed_available: bool,
        observed_discovery_origin: Option<String>,
        reset_repair_guards: bool,
    ) {
        self.environment_id = environment_id;
        self.thread_id = thread_id;
        self.last_observed_available = observed_available;
        if let Some(origin) = observed_discovery_origin {
            self.last_observed_discovery_origin = Some(origin.trim_end_matches('/').to_owned());
        }
        self.load_state = ViewLoadState::Loading;
        self.load_phase = LoadPhase::Preparing;
        self.repair_settle_deadline = None;
        if reset_repair_guards {
            self.has_attempted_repair = false;
            self.has_attempted_load_recovery = false;
        }
    }

    /// Records the start of a document load for `(environment_id, thread_id)` on
    /// `origin`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_document_load(
        &mut self,
        environment_id: String,
        thread_id: String,
        origin: String,
        used_fast_path: bool,
        reset_repair_guards: bool,
        observed_available: bool,
        observed_discovery_origin: Option<String>,
    ) {
        if self.loaded_origin != origin {
            self.has_retried_recoverable_failure_for_origin = false;
        }
        self.environment_id = environment_id;
        self.thread_id = thread_id;
        self.loaded_origin = origin;
        self.last_observed_available = observed_available;
        self.last_observed_discovery_origin =
            observed_discovery_origin.map(|discovered| discovered.trim_end_matches('/').to_owned());
        self.load_state = ViewLoadState::Loading;
        self.load_phase = LoadPhase::Navigating;
        self.last_load_used_fast_path = used_fast_path;
        self.repair_settle_deadline = None;
        if reset_repair_guards {
            self.has_attempted_repair = false;
            self.has_attempted_load_recovery = false;
        }
    }

    /// Records a failure returned by off-thread endpoint preparation or native
    /// view creation so the user sees the retry panel without an immediate
    /// duplicate retry on the same discovery snapshot.
    pub(crate) fn on_prepare_failed(&mut self, message: String, recoverable: bool) {
        self.load_phase = LoadPhase::Idle;
        self.repair_settle_deadline = None;
        self.has_retried_recoverable_failure_for_origin = true;
        self.load_state = ViewLoadState::Failed {
            message,
            recoverable,
        };
    }

    /// Records a `WebView2` browser or renderer process crash so the user gets
    /// a manual Retry panel without crash-looping on the next discovery tick.
    pub(crate) fn on_process_failed(&mut self) {
        self.on_prepare_failed(VIEW_PROCESS_FAILED_MESSAGE.to_owned(), true);
    }

    /// Handles a successful document load completion off `/pair`.
    pub(crate) fn on_navigation_succeeded(&mut self, now: Instant) {
        self.load_phase = LoadPhase::Idle;
        self.has_attempted_load_recovery = false;
        self.has_retried_recoverable_failure_for_origin = false;
        self.load_state = ViewLoadState::Ready;
        self.repair_settle_deadline = self
            .has_attempted_repair
            .then_some(now + PAIR_REPAIR_SETTLE_WINDOW);
    }

    /// Clears the one-shot `/pair` repair guard once the settle window expires
    /// while the view remains ready and off `/pair`.
    pub(crate) fn tick_repair_settle(&mut self, now: Instant, current_url: Option<&str>) {
        let Some(deadline) = self.repair_settle_deadline else {
            return;
        };
        if now < deadline {
            return;
        }
        self.repair_settle_deadline = None;
        let on_pair = current_url.is_some_and(|url| is_pairing_url(url, &self.loaded_origin));
        if self.load_state == ViewLoadState::Ready && !on_pair {
            self.has_attempted_repair = false;
        }
    }

    /// Handles a failed document load (ignoring user/policy cancellations).
    pub(crate) fn on_navigation_failed(&mut self, message: String) -> NavigationFailAction {
        if self.last_load_used_fast_path && !self.has_attempted_load_recovery {
            self.has_attempted_load_recovery = true;
            self.load_state = ViewLoadState::Loading;
            self.load_phase = LoadPhase::Preparing;
            return NavigationFailAction::RetryWithRepair;
        }
        self.load_phase = LoadPhase::Idle;
        self.load_state = ViewLoadState::Failed {
            message,
            recoverable: true,
        };
        NavigationFailAction::FailRecoverable
    }

    /// Handles a redirect or client-side history change to `/pair`.
    pub(crate) fn on_pairing_redirect(&mut self) -> PairingRedirectAction {
        self.repair_settle_deadline = None;
        if self.load_phase == LoadPhase::Preparing {
            return PairingRedirectAction::Ignore;
        }
        if self.has_attempted_repair {
            self.load_phase = LoadPhase::Idle;
            self.load_state = ViewLoadState::Failed {
                message: SESSION_EXPIRED_MESSAGE.to_owned(),
                recoverable: false,
            };
            return PairingRedirectAction::FailExpired;
        }
        self.has_attempted_repair = true;
        self.load_state = ViewLoadState::Loading;
        self.load_phase = LoadPhase::Preparing;
        PairingRedirectAction::RequestRePair
    }

    /// Reconciles this view against the latest discovery snapshot for its host.
    pub(crate) fn reconcile_discovery(
        &mut self,
        host_connected: bool,
        available: bool,
        discovered_environment_id: Option<&str>,
        discovered_origin: Option<&str>,
    ) -> DiscoveryReconcileAction {
        if !host_connected || (!available && self.last_observed_available) {
            self.last_observed_available = false;
            self.load_phase = LoadPhase::Idle;
            self.repair_settle_deadline = None;
            self.last_observed_discovery_origin = None;
            self.has_retried_recoverable_failure_for_origin = false;
            self.load_state = ViewLoadState::Failed {
                message: SERVER_UNAVAILABLE_MESSAGE.to_owned(),
                recoverable: true,
            };
            return DiscoveryReconcileAction::TeardownUnavailable;
        }

        if !available {
            // Host is still connected and discovery was already unavailable
            // before explicit preparation began; preserve in-flight opens and
            // freshly loaded views until discovery catches up or disconnects.
            return DiscoveryReconcileAction::NoOp;
        }

        if !self.last_observed_available {
            self.last_observed_available = true;
            self.has_retried_recoverable_failure_for_origin = false;
        }

        if let Some(env_id) = discovered_environment_id
            && !env_id.is_empty()
            && !self.environment_id.is_empty()
            && env_id != self.environment_id
        {
            self.load_phase = LoadPhase::Idle;
            self.repair_settle_deadline = None;
            self.load_state = ViewLoadState::Failed {
                message: ENVIRONMENT_CHANGED_MESSAGE.to_owned(),
                recoverable: false,
            };
            return DiscoveryReconcileAction::TeardownEnvironmentChanged;
        }

        if self.load_phase != LoadPhase::Idle {
            return DiscoveryReconcileAction::NoOp;
        }

        if let Some(origin) = discovered_origin {
            let normalized = origin.trim_end_matches('/');
            let discovery_changed = self
                .last_observed_discovery_origin
                .as_deref()
                .is_none_or(|previous| !is_same_origin(normalized, previous));
            if discovery_changed {
                self.last_observed_discovery_origin = Some(normalized.to_owned());
                self.has_retried_recoverable_failure_for_origin = false;
                if !self.loaded_origin.is_empty()
                    && !is_same_origin(normalized, &self.loaded_origin)
                {
                    self.has_attempted_repair = false;
                    self.has_attempted_load_recovery = false;
                    self.load_state = ViewLoadState::Loading;
                    self.load_phase = LoadPhase::Preparing;
                    return DiscoveryReconcileAction::ReloadForOriginChange;
                }
            }
        }

        if matches!(
            self.load_state,
            ViewLoadState::Failed {
                recoverable: true,
                ..
            }
        ) && !self.has_retried_recoverable_failure_for_origin
        {
            self.has_retried_recoverable_failure_for_origin = true;
            self.has_attempted_repair = false;
            self.has_attempted_load_recovery = false;
            self.load_state = ViewLoadState::Loading;
            self.load_phase = LoadPhase::Preparing;
            return DiscoveryReconcileAction::RetryRecoverableFailure;
        }

        DiscoveryReconcileAction::NoOp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "http://127.0.0.1:41234";

    #[test]
    fn navigation_policy_allows_same_origin_and_triggers_repair_on_pair() {
        assert_eq!(
            navigation_decision("http://127.0.0.1:41234/env-1/thr-1", ORIGIN, true, false),
            NavigationDecision::Allow
        );
        assert_eq!(
            navigation_decision("about:blank", ORIGIN, true, false),
            NavigationDecision::Allow
        );
        assert_eq!(
            navigation_decision("http://127.0.0.1:41234/pair", ORIGIN, true, false),
            NavigationDecision::TriggerRepair
        );
        assert_eq!(
            navigation_decision(
                "http://127.0.0.1:41234/pair?next=/env-1/thr-1",
                ORIGIN,
                true,
                true
            ),
            NavigationDecision::TriggerRepair
        );
    }

    #[test]
    fn navigation_policy_blocks_script_redirects_and_non_web_schemes() {
        assert_eq!(
            navigation_decision("https://example.com/pr/1", ORIGIN, true, true),
            NavigationDecision::OpenExternal("https://example.com/pr/1".to_owned())
        );
        assert_eq!(
            navigation_decision("https://example.com/pr/1", ORIGIN, true, false),
            NavigationDecision::Cancel
        );
        assert_eq!(
            navigation_decision("file:///etc/passwd", ORIGIN, true, true),
            NavigationDecision::Cancel
        );
        assert_eq!(
            navigation_decision("vscode://file/tmp/a", ORIGIN, true, true),
            NavigationDecision::Cancel
        );
        assert_eq!(
            navigation_decision("http://127.0.0.1:49999/steal", ORIGIN, true, false),
            NavigationDecision::Cancel
        );
    }

    #[test]
    fn navigation_policy_blocks_cross_port_loopback_subframes() {
        assert_eq!(
            navigation_decision("http://127.0.0.1:41234/embed", ORIGIN, false, false),
            NavigationDecision::Allow
        );
        assert_eq!(
            navigation_decision("http://127.0.0.1:49999/steal", ORIGIN, false, false),
            NavigationDecision::Cancel
        );
        assert_eq!(
            navigation_decision("http://localhost:49999/steal", ORIGIN, false, false),
            NavigationDecision::Cancel
        );
        assert_eq!(
            navigation_decision("http://[::1]:49999/steal", ORIGIN, false, false),
            NavigationDecision::Cancel
        );
        assert_eq!(
            navigation_decision("https://example.com/widget", ORIGIN, false, false),
            NavigationDecision::Allow
        );
        assert_eq!(
            navigation_decision("blob:http://127.0.0.1:41234/abc", ORIGIN, false, false),
            NavigationDecision::Allow
        );
        assert_eq!(
            navigation_decision("file:///tmp/secret", ORIGIN, false, false),
            NavigationDecision::Cancel
        );
    }

    #[test]
    fn subresource_policy_blocks_cross_port_loopback_and_allows_external_images() {
        assert!(subresource_request_allowed(
            "http://127.0.0.1:41234/assets/app.js",
            ORIGIN
        ));
        assert!(subresource_request_allowed(
            "ws://127.0.0.1:41234/ws",
            ORIGIN
        ));
        assert!(subresource_request_allowed(
            "https://avatars.githubusercontent.com/u/1?v=4",
            ORIGIN
        ));
        assert!(subresource_request_allowed(
            "data:image/png;base64,AAAA",
            ORIGIN
        ));

        // Cross-port loopback subresources (including Markdown images and
        // alternate loopback IP forms) are blocked so cookies cannot leak.
        assert!(!subresource_request_allowed(
            "http://127.0.0.1:49999/steal.png",
            ORIGIN
        ));
        assert!(!subresource_request_allowed(
            "http://127.0.0.2:41234/steal.png",
            ORIGIN
        ));
        assert!(!subresource_request_allowed(
            "http://localhost:41234/steal.png",
            ORIGIN
        ));
        assert!(!subresource_request_allowed(
            "http://sub.localhost:49999/steal.png",
            ORIGIN
        ));
        assert!(!subresource_request_allowed(
            "http://[::1]:49999/steal.png",
            ORIGIN
        ));
        assert!(!subresource_request_allowed(
            "http://[::ffff:127.0.0.1]:49999/steal.png",
            ORIGIN
        ));
        assert!(!subresource_request_allowed(
            "http://0.0.0.0:49999/steal.png",
            ORIGIN
        ));
        assert!(!subresource_request_allowed(
            "ws://127.0.0.1:49999/ws",
            ORIGIN
        ));
        assert!(!subresource_request_allowed(
            "file:///C:/Windows/win.ini",
            ORIGIN
        ));
    }

    #[test]
    fn popup_policy_only_allows_http_and_https() {
        assert_eq!(
            popup_decision("https://github.com/example/repo/pull/1"),
            NavigationDecision::OpenExternal("https://github.com/example/repo/pull/1".to_owned())
        );
        assert_eq!(
            popup_decision("http://example.com"),
            NavigationDecision::OpenExternal("http://example.com/".to_owned())
        );
        assert_eq!(
            popup_decision("file:///C:/Windows/win.ini"),
            NavigationDecision::Cancel
        );
        assert_eq!(
            popup_decision("javascript:alert(1)"),
            NavigationDecision::Cancel
        );
    }

    #[test]
    fn route_thread_id_requires_matching_origin_and_environment() {
        assert_eq!(
            thread_id_in_route_url("http://127.0.0.1:41234/env-1/thr%20alpha", ORIGIN, "env-1")
                .as_deref(),
            Some("thr alpha")
        );
        assert_eq!(
            thread_id_in_route_url("http://127.0.0.1:41234/settings/general", ORIGIN, "env-1"),
            None
        );
        assert_eq!(
            thread_id_in_route_url("http://127.0.0.1:49999/env-1/thr-1", ORIGIN, "env-1"),
            None
        );
        assert_eq!(
            thread_id_in_route_url("http://127.0.0.1:41234/env-1/thr-1/extra", ORIGIN, "env-1"),
            None
        );
    }

    const T3_SCRIPT_TEST_HARNESS: &str = r#"
const vm = require("node:vm");
const input = JSON.parse(process.argv[1]);

function makeWindow(initialStorage, initialPathname, initialHistoryState) {
  const storage = new Map(Object.entries(initialStorage));
  const pushed = [];
  const dispatched = [];
  const appendedStyles = [];
  const docEl = { appendChild(el) { appendedStyles.push(el); } };
  const sandbox = {
    StorageEvent: class StorageEvent {
      constructor(type, init) {
        this.type = type;
        this.key = init.key;
        this.newValue = init.newValue;
      }
    },
    localStorage: {
      getItem(k) { return storage.has(k) ? storage.get(k) : null; },
      setItem(k, v) { storage.set(String(k), String(v)); },
    },
    document: {
      documentElement: docEl,
      head: docEl,
      getElementById(id) { return appendedStyles.find((el) => el.id === id) || null; },
      createElement(tag) { return { tag, id: "", textContent: "" }; },
      addEventListener() {},
    },
    window: null,
  };
  sandbox.window = {
    localStorage: sandbox.localStorage,
    location: { pathname: initialPathname },
    history: {
      state: initialHistoryState,
      pushState(state, title, url) {
        pushed.push({ state, title, url });
        sandbox.window.location.pathname = url;
        sandbox.window.history.state = state;
      },
    },
    dispatchEvent(event) { dispatched.push(event); },
  };
  return { sandbox, storage, pushed, dispatched, appendedStyles };
}

// 1. SPA pushState navigation encodes quotes and increments __TSR_index.
const navEnv = makeWindow({}, "/env-1/old", { existing: true, __TSR_index: 4 });
vm.runInNewContext(input.nav, navEnv.sandbox);
if (navEnv.pushed.length !== 1) throw new Error("expected 1 pushState call");
if (navEnv.pushed[0].url !== input.navPath) {
  throw new Error(`unexpected url: ${navEnv.pushed[0].url}`);
}
if (navEnv.pushed[0].state.__TSR_index !== 5 || navEnv.pushed[0].state.existing !== true) {
  throw new Error(`unexpected history state: ${JSON.stringify(navEnv.pushed[0].state)}`);
}
// Repeating navigation to the same pathname is a no-op.
vm.runInNewContext(input.nav, navEnv.sandbox);
if (navEnv.pushed.length !== 1) throw new Error("expected no-op pushState on matching pathname");

// 2. Document-start appearance merges settings, sets theme, and emits no StorageEvents.
const docEnv = makeWindow(
  { "t3code:client-settings:v1": JSON.stringify({ keepMe: 42, chatWidth: "narrow" }) },
  "/",
  null
);
vm.runInNewContext(input.docStart, docEnv.sandbox);
const mergedDoc = JSON.parse(docEnv.storage.get("t3code:client-settings:v1"));
if (mergedDoc.keepMe !== 42 || mergedDoc.chatWidth !== "wide") {
  throw new Error(`unexpected doc settings: ${JSON.stringify(mergedDoc)}`);
}
if (
  docEnv.storage.get("t3code:theme-appearance-mode") !== "dark" ||
  docEnv.storage.get("t3code:theme-follow-system") !== "false" ||
  docEnv.storage.get("t3code:theme") !== "dark"
) {
  throw new Error("unexpected doc theme storage values");
}
if (docEnv.dispatched.length !== 0) {
  throw new Error(`expected 0 StorageEvents on doc-start, got ${docEnv.dispatched.length}`);
}

// 3. Live appearance preserves custom theme names and dispatches StorageEvents.
const liveEnv = makeWindow(
  {
    "t3code:client-settings:v1": JSON.stringify({ keepMe: 7 }),
    "t3code:theme": "custom-nord",
  },
  "/",
  null
);
vm.runInNewContext(input.live, liveEnv.sandbox);
const mergedLive = JSON.parse(liveEnv.storage.get("t3code:client-settings:v1"));
if (mergedLive.keepMe !== 7 || mergedLive.chatWidth !== "compact") {
  throw new Error(`unexpected live settings: ${JSON.stringify(mergedLive)}`);
}
if (liveEnv.storage.get("t3code:theme") !== "custom-nord") {
  throw new Error("custom theme should be preserved");
}
if (liveEnv.storage.get("t3code:theme-appearance-mode") !== "light") {
  throw new Error("expected light appearance mode");
}
if (liveEnv.dispatched.length !== 2) {
  throw new Error(`expected 2 StorageEvents on live update, got ${liveEnv.dispatched.length}`);
}
if (
  liveEnv.dispatched[0].key !== "t3code:client-settings:v1" ||
  liveEnv.dispatched[1].key !== "t3code:theme-appearance-mode" ||
  liveEnv.dispatched[1].newValue !== "light"
) {
  throw new Error(`unexpected StorageEvents: ${JSON.stringify(liveEnv.dispatched)}`);
}

// 4. Pinned thread script hides sidebar once and is idempotent.
const pinEnv = makeWindow({}, "/", null);
vm.runInNewContext(input.pinned, pinEnv.sandbox);
vm.runInNewContext(input.pinned, pinEnv.sandbox);
if (pinEnv.storage.get("chat_thread_sidebar_open") !== "false") {
  throw new Error("expected chat_thread_sidebar_open to be false");
}
if (pinEnv.appendedStyles.length !== 1 || pinEnv.appendedStyles[0].id !== "ghosthub-t3-pinned-style") {
  throw new Error("expected pinned thread style to install once");
}
"#;

    #[test]
    fn spa_and_appearance_scripts_execute_in_js_environment() {
        let nav_path = "/env-1/thr-\"quoted\"";
        let nav = spa_navigate_script(nav_path);

        let dark_payload = T3ResolvedAppearancePayload {
            appearance_mode: "dark".to_owned(),
            client_settings_patch_json: r#"{"chatWidth":"wide"}"#.to_owned(),
        };
        let doc_start = appearance_apply_script(&dark_payload, false);

        let light_payload = T3ResolvedAppearancePayload {
            appearance_mode: "light".to_owned(),
            client_settings_patch_json: r#"{"chatWidth":"compact"}"#.to_owned(),
        };
        let live = appearance_apply_script(&light_payload, true);

        let payload_json = serde_json::json!({
            "nav": nav,
            "navPath": nav_path,
            "docStart": doc_start,
            "live": live,
            "pinned": PINNED_THREAD_SCRIPT,
        })
        .to_string();
        let output = std::process::Command::new("node")
            .args(["-e", T3_SCRIPT_TEST_HARNESS, &payload_json])
            .output()
            .expect("node must be available to execute generated T3 scripts");
        assert!(
            output.status.success(),
            "JS script verification failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn win32_shortcut_matching_forwards_ghosthub_and_preserves_text_editing() {
        let mut prefs = KeyboardPreferences::default();
        let mods = |ctrl, alt, shift| Win32Modifiers {
            ctrl,
            alt,
            shift,
            win: false,
        };
        // Default Ghosthub shortcuts intercepted over WebView2.
        assert_eq!(
            match_win32_shortcut(0x50, mods(true, false, true), &prefs),
            Some(ShortcutAction::CommandPalette)
        );
        assert_eq!(
            match_win32_shortcut(0x54, mods(true, false, true), &prefs),
            Some(ShortcutAction::T3ThreadFinder)
        );
        assert_eq!(
            match_win32_shortcut(0x42, mods(true, false, true), &prefs),
            Some(ShortcutAction::ToggleSidebar)
        );
        assert_eq!(
            match_win32_shortcut(0x09, mods(true, false, false), &prefs),
            Some(ShortcutAction::NextSession)
        );
        assert_eq!(
            match_win32_shortcut(0x09, mods(true, false, true), &prefs),
            Some(ShortcutAction::PreviousSession)
        );

        // Text editing and terminal-only shortcuts stay inside WebView2.
        assert_eq!(
            match_win32_shortcut(0x43, mods(true, false, false), &prefs),
            None
        );
        assert_eq!(
            match_win32_shortcut(0x56, mods(true, false, false), &prefs),
            None
        );
        assert_eq!(
            match_win32_shortcut(0x44, mods(true, false, true), &prefs),
            None
        );
        assert_eq!(
            match_win32_shortcut(0xBB, mods(true, false, false), &prefs),
            None
        );

        // Custom user bindings and disabled bindings are respected.
        prefs
            .set(ShortcutAction::T3ThreadFinder, Some("alt+k"))
            .expect("valid binding");
        assert_eq!(
            match_win32_shortcut(0x54, mods(true, false, true), &prefs),
            None
        );
        assert_eq!(
            match_win32_shortcut(0x4B, mods(false, true, false), &prefs),
            Some(ShortcutAction::T3ThreadFinder)
        );
        prefs
            .set(ShortcutAction::CommandPalette, Some("none"))
            .expect("disable binding");
        assert_eq!(
            match_win32_shortcut(0x50, mods(true, false, true), &prefs),
            None
        );
    }

    #[test]
    fn lifecycle_handles_spa_switch_pair_loop_guard_and_origin_reconnect() {
        let t0 = Instant::now();
        let mut life = HostViewLifecycle::new_loading(
            "ssh-a".to_owned(),
            "env-1".to_owned(),
            "thr-1".to_owned(),
            ORIGIN.to_owned(),
            true,
            true,
            Some(ORIGIN.to_owned()),
        );
        assert!(!life.can_spa_navigate("env-1", Some("http://127.0.0.1:41234/env-1/thr-1")));

        // Fast-path load failure triggers one repair attempt, then fails recoverably.
        assert_eq!(
            life.on_navigation_failed("connection reset".to_owned()),
            NavigationFailAction::RetryWithRepair
        );
        assert_eq!(
            life.on_navigation_failed("still down".to_owned()),
            NavigationFailAction::FailRecoverable
        );

        // Discovery publishing a healthy server retries the recoverable failure once.
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some(ORIGIN)),
            DiscoveryReconcileAction::RetryRecoverableFailure
        );

        life.on_navigation_succeeded(t0);
        assert!(life.can_spa_navigate("env-1", Some("http://127.0.0.1:41234/env-1/thr-1")));
        assert!(!life.can_spa_navigate("env-2", Some("http://127.0.0.1:41234/env-1/thr-1")));

        // First /pair triggers re-pair; duplicate while Preparing is ignored;
        // immediate second /pair after load fails cleanly.
        assert_eq!(
            life.on_pairing_redirect(),
            PairingRedirectAction::RequestRePair
        );
        assert_eq!(life.on_pairing_redirect(), PairingRedirectAction::Ignore);
        life.on_navigation_succeeded(t0 + Duration::from_secs(1));
        assert_eq!(
            life.on_pairing_redirect(),
            PairingRedirectAction::FailExpired
        );

        // After a fresh load settles past PAIR_REPAIR_SETTLE_WINDOW, repair guard resets.
        life.begin_document_load(
            "env-1".to_owned(),
            "thr-1".to_owned(),
            ORIGIN.to_owned(),
            false,
            false,
            true,
            Some(ORIGIN.to_owned()),
        );
        life.on_navigation_succeeded(t0 + Duration::from_secs(2));
        life.tick_repair_settle(
            t0 + Duration::from_secs(6),
            Some("http://127.0.0.1:41234/env-1/thr-1"),
        );
        assert!(!life.has_attempted_repair);

        // Tunnel origin change reloads; environment change tears down.
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some("http://127.0.0.1:45555")),
            DiscoveryReconcileAction::ReloadForOriginChange
        );
        life.begin_document_load(
            "env-1".to_owned(),
            "thr-1".to_owned(),
            "http://127.0.0.1:45555".to_owned(),
            false,
            true,
            true,
            Some("http://127.0.0.1:45555".to_owned()),
        );
        life.on_navigation_succeeded(t0 + Duration::from_secs(7));
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-2"), Some("http://127.0.0.1:45555")),
            DiscoveryReconcileAction::TeardownEnvironmentChanged
        );
        // Environment mismatch is non-recoverable and must not auto-retry.
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-2"), Some("http://127.0.0.1:45555")),
            DiscoveryReconcileAction::TeardownEnvironmentChanged
        );
    }

    #[test]
    fn lifecycle_handles_pair_redirect_during_initial_navigation_without_hanging() {
        let mut life = HostViewLifecycle::new_loading(
            "ssh-a".to_owned(),
            "env-1".to_owned(),
            "thr-1".to_owned(),
            ORIGIN.to_owned(),
            true,
            true,
            Some(ORIGIN.to_owned()),
        );
        assert_eq!(life.load_phase, LoadPhase::Navigating);

        // Redirecting to /pair during initial navigation triggers one bounded
        // re-pair and transitions to Preparing so duplicate callbacks are ignored.
        assert_eq!(
            life.on_pairing_redirect(),
            PairingRedirectAction::RequestRePair
        );
        assert_eq!(life.load_phase, LoadPhase::Preparing);
        assert_eq!(life.on_pairing_redirect(), PairingRedirectAction::Ignore);

        // Once the replacement navigation starts, a second /pair redirect fails
        // cleanly instead of looping or leaving the pane stuck loading.
        life.begin_document_load(
            "env-1".to_owned(),
            "thr-1".to_owned(),
            ORIGIN.to_owned(),
            false,
            false,
            true,
            Some(ORIGIN.to_owned()),
        );
        assert_eq!(life.load_phase, LoadPhase::Navigating);
        assert_eq!(
            life.on_pairing_redirect(),
            PairingRedirectAction::FailExpired
        );
        assert_eq!(life.load_phase, LoadPhase::Idle);
        assert_eq!(
            life.load_state,
            ViewLoadState::Failed {
                message: SESSION_EXPIRED_MESSAGE.to_owned(),
                recoverable: false,
            }
        );
    }

    #[test]
    fn lifecycle_ignores_stale_discovery_origin_after_tunnel_replacement() {
        let t0 = Instant::now();
        // Discovery still reports the pre-repair tunnel port (:41111) while
        // prepare_t3_endpoint already loaded a fresh tunnel (:42222).
        let mut life = HostViewLifecycle::new_loading(
            "ssh-a".to_owned(),
            "env-1".to_owned(),
            "thr-1".to_owned(),
            "http://127.0.0.1:42222".to_owned(),
            false,
            true,
            Some("http://127.0.0.1:41111".to_owned()),
        );
        life.on_navigation_succeeded(t0);

        // Repeated discovery ticks with the stale origin must NOT reload.
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some("http://127.0.0.1:41111")),
            DiscoveryReconcileAction::NoOp
        );
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some("http://127.0.0.1:41111")),
            DiscoveryReconcileAction::NoOp
        );

        // Discovery catching up to the loaded origin is also a no-op.
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some("http://127.0.0.1:42222")),
            DiscoveryReconcileAction::NoOp
        );

        // A genuinely new tunnel origin published later DOES trigger reload.
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some("http://127.0.0.1:43333")),
            DiscoveryReconcileAction::ReloadForOriginChange
        );
    }

    #[test]
    fn lifecycle_recovers_after_unavailable_teardown_when_server_returns() {
        let t0 = Instant::now();
        let mut life = HostViewLifecycle::new_loading(
            "ssh-a".to_owned(),
            "env-1".to_owned(),
            "thr-1".to_owned(),
            ORIGIN.to_owned(),
            false,
            true,
            Some(ORIGIN.to_owned()),
        );
        life.on_navigation_succeeded(t0);

        // Disconnect tears down the native view and marks a recoverable failure.
        assert_eq!(
            life.reconcile_discovery(true, false, None, None),
            DiscoveryReconcileAction::TeardownUnavailable
        );
        assert_eq!(
            life.load_state,
            ViewLoadState::Failed {
                message: SERVER_UNAVAILABLE_MESSAGE.to_owned(),
                recoverable: true,
            }
        );

        // Reconnecting on the same origin retries automatically once.
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some(ORIGIN)),
            DiscoveryReconcileAction::RetryRecoverableFailure
        );
        assert_eq!(life.load_state, ViewLoadState::Loading);
        assert_eq!(life.load_phase, LoadPhase::Preparing);
    }

    #[test]
    fn lifecycle_preserves_explicit_preparation_across_stale_unavailable_discovery() {
        let t0 = Instant::now();
        // Server restarted, but background discovery still reports unavailable.
        let mut life = HostViewLifecycle::new_preparing(
            "ssh-a".to_owned(),
            "env-1".to_owned(),
            "thr-1".to_owned(),
            false,
            None,
        );

        // Unchanged unavailable discovery while host stays connected must not
        // cancel explicit preparation or clobber Loading state.
        assert_eq!(
            life.reconcile_discovery(true, false, None, None),
            DiscoveryReconcileAction::NoOp
        );
        assert_eq!(life.load_state, ViewLoadState::Loading);
        assert_eq!(life.load_phase, LoadPhase::Preparing);

        // Freshly loaded view also survives until discovery catches up.
        life.begin_document_load(
            "env-1".to_owned(),
            "thr-1".to_owned(),
            ORIGIN.to_owned(),
            false,
            true,
            false,
            None,
        );
        assert_eq!(
            life.reconcile_discovery(true, false, None, None),
            DiscoveryReconcileAction::NoOp
        );
        life.on_navigation_succeeded(t0);
        assert_eq!(
            life.reconcile_discovery(true, false, None, None),
            DiscoveryReconcileAction::NoOp
        );
        assert_eq!(life.load_state, ViewLoadState::Ready);

        // Once discovery catches up to available, a later outage tears down.
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some(ORIGIN)),
            DiscoveryReconcileAction::NoOp
        );
        assert_eq!(
            life.reconcile_discovery(true, false, None, None),
            DiscoveryReconcileAction::TeardownUnavailable
        );

        // Disconnecting the host itself always tears down immediately even when
        // discovery was already unavailable before preparation started.
        let mut disconnected = HostViewLifecycle::new_preparing(
            "ssh-a".to_owned(),
            "env-1".to_owned(),
            "thr-1".to_owned(),
            false,
            None,
        );
        assert_eq!(
            disconnected.reconcile_discovery(false, false, None, None),
            DiscoveryReconcileAction::TeardownUnavailable
        );
    }

    #[test]
    fn lifecycle_prepare_and_process_failures_wait_for_reconnect_or_new_origin() {
        let mut life = HostViewLifecycle::new_preparing(
            "ssh-a".to_owned(),
            "env-1".to_owned(),
            "thr-1".to_owned(),
            true,
            Some(ORIGIN.to_owned()),
        );
        assert_eq!(life.load_phase, LoadPhase::Preparing);
        life.on_prepare_failed("bootstrap failed".to_owned(), true);
        assert_eq!(life.load_phase, LoadPhase::Idle);

        // Same unchanged discovery snapshot must not spin in an immediate retry loop.
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some(ORIGIN)),
            DiscoveryReconcileAction::NoOp
        );

        // Publishing a new server origin retries automatically.
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some("http://127.0.0.1:45555")),
            DiscoveryReconcileAction::RetryRecoverableFailure
        );

        // A WebView2 process crash also waits for a reconnect or new origin.
        life.begin_document_load(
            "env-1".to_owned(),
            "thr-1".to_owned(),
            "http://127.0.0.1:45555".to_owned(),
            false,
            true,
            true,
            Some("http://127.0.0.1:45555".to_owned()),
        );
        life.on_process_failed();
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some("http://127.0.0.1:45555")),
            DiscoveryReconcileAction::NoOp
        );
        assert_eq!(
            life.reconcile_discovery(true, false, None, None),
            DiscoveryReconcileAction::TeardownUnavailable
        );
        assert_eq!(
            life.reconcile_discovery(true, true, Some("env-1"), Some("http://127.0.0.1:45555")),
            DiscoveryReconcileAction::RetryRecoverableFailure
        );
    }

    #[test]
    fn retiring_view_policy_blocks_all_authenticated_requests_and_fails_closed() {
        assert!(retiring_navigation_allowed("about:blank", true));
        assert!(!retiring_navigation_allowed("about:blank", false));
        assert!(!retiring_navigation_allowed(
            "http://127.0.0.1:41234/env-1/thr-1",
            true
        ));
        assert!(!retiring_navigation_allowed(
            "https://example.com/pr/1",
            true
        ));
        assert!(!retiring_subresource_allowed(
            "http://127.0.0.1:41234/api/auth/session"
        ));
        assert!(!retiring_subresource_allowed("ws://127.0.0.1:41234/ws"));
        assert!(!retiring_subresource_allowed("https://example.com/img.png"));

        // Leases stay reserved unless blank-page unload, process exit, or
        // controller close is confirmed.
        assert!(!should_release_leases_after_retirement(false, false, false));
        assert!(should_release_leases_after_retirement(true, false, false));
        assert!(should_release_leases_after_retirement(false, true, false));
        assert!(should_release_leases_after_retirement(false, false, true));

        // Focus restores only when transitioning from hidden to visible.
        assert!(should_focus_after_visibility_change(false, true));
        assert!(!should_focus_after_visibility_change(true, true));
        assert!(!should_focus_after_visibility_change(true, false));
        assert!(!should_focus_after_visibility_change(false, false));
    }

    #[test]
    fn navigation_tracker_rejects_outdated_completions_across_same_host_switches() {
        let mut tracker = NavigationTracker::default();
        let url_a = "http://127.0.0.1:41234/env-1/thr-a";
        let url_b = "http://127.0.0.1:41234/env-1/thr-b";

        // Selection 1 loads thread A with nav_id 10.
        tracker.on_begin_document_load(1, url_a.to_owned());
        assert!(tracker.on_navigation_starting(LoadPhase::Navigating, Some(1), 10, url_a));
        assert!(tracker.accepts_navigation_completed(LoadPhase::Navigating, Some(1), 10));

        // Before nav_id 10 completes, user switches to thread B (selection 2)
        // on the same host and enters Preparing.
        tracker.on_begin_preparing();
        assert!(!tracker.accepts_navigation_completed(LoadPhase::Preparing, Some(2), 10));
        assert!(!tracker.accepts_pairing_navigation(LoadPhase::Preparing, Some(2), 10));
        assert!(!tracker.accepts_source_changed(LoadPhase::Preparing, Some(2)));

        // Selection 2 begins loading thread B; stale nav_id 10 is still rejected
        // both before and after nav_id 11 starts.
        tracker.on_begin_document_load(2, url_b.to_owned());
        assert!(!tracker.accepts_navigation_completed(LoadPhase::Navigating, Some(2), 10));
        assert!(!tracker.on_navigation_starting(LoadPhase::Navigating, Some(2), 10, url_a));
        assert!(tracker.on_navigation_starting(LoadPhase::Navigating, Some(2), 11, url_b));
        assert!(!tracker.accepts_navigation_completed(LoadPhase::Navigating, Some(2), 10));
        assert!(tracker.accepts_navigation_completed(LoadPhase::Navigating, Some(2), 11));
        assert!(tracker.accepts_pairing_navigation(LoadPhase::Navigating, Some(2), 11));
        assert!(!tracker.accepts_pairing_navigation(LoadPhase::Navigating, Some(2), 10));
        assert!(tracker.accepts_source_changed(LoadPhase::Navigating, Some(2)));

        // Once Idle (Ready), an in-page reload adopts its new nav_id.
        assert!(tracker.on_navigation_starting(LoadPhase::Idle, Some(2), 12, url_b));
        assert!(!tracker.accepts_navigation_completed(LoadPhase::Idle, Some(2), 11));
        assert!(tracker.accepts_navigation_completed(LoadPhase::Idle, Some(2), 12));
    }
}
