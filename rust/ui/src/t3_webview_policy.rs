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
pub(crate) const SESSION_EXPIRED_MESSAGE: &str = "T3 Code session expired. Retry to pair again.";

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
    pub(crate) load_state: ViewLoadState,
    pub(crate) load_in_flight: bool,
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
    pub(crate) fn new_loading(
        host_id: String,
        environment_id: String,
        thread_id: String,
        loaded_origin: String,
        used_fast_path: bool,
    ) -> Self {
        Self {
            host_id,
            environment_id,
            thread_id,
            loaded_origin,
            load_state: ViewLoadState::Loading,
            load_in_flight: true,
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
        if self.load_state != ViewLoadState::Ready || self.load_in_flight {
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

    /// Records the start of a document load for `(environment_id, thread_id)` on
    /// `origin`.
    pub(crate) fn begin_document_load(
        &mut self,
        environment_id: String,
        thread_id: String,
        origin: String,
        used_fast_path: bool,
        reset_repair_guards: bool,
    ) {
        if self.loaded_origin != origin {
            self.has_retried_recoverable_failure_for_origin = false;
        }
        self.environment_id = environment_id;
        self.thread_id = thread_id;
        self.loaded_origin = origin;
        self.load_state = ViewLoadState::Loading;
        self.load_in_flight = true;
        self.last_load_used_fast_path = used_fast_path;
        self.repair_settle_deadline = None;
        if reset_repair_guards {
            self.has_attempted_repair = false;
            self.has_attempted_load_recovery = false;
        }
    }

    /// Handles a successful document load completion off `/pair`.
    pub(crate) fn on_navigation_succeeded(&mut self, now: Instant) {
        self.load_in_flight = false;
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
        self.load_in_flight = false;
        if self.last_load_used_fast_path && !self.has_attempted_load_recovery {
            self.has_attempted_load_recovery = true;
            self.load_state = ViewLoadState::Loading;
            self.load_in_flight = true;
            return NavigationFailAction::RetryWithRepair;
        }
        self.load_state = ViewLoadState::Failed {
            message,
            recoverable: true,
        };
        NavigationFailAction::FailRecoverable
    }

    /// Handles a redirect or client-side history change to `/pair`.
    pub(crate) fn on_pairing_redirect(&mut self) -> PairingRedirectAction {
        self.repair_settle_deadline = None;
        if self.load_in_flight {
            return PairingRedirectAction::Ignore;
        }
        if self.has_attempted_repair {
            self.load_state = ViewLoadState::Failed {
                message: SESSION_EXPIRED_MESSAGE.to_owned(),
                recoverable: false,
            };
            return PairingRedirectAction::FailExpired;
        }
        self.has_attempted_repair = true;
        self.load_state = ViewLoadState::Loading;
        self.load_in_flight = true;
        PairingRedirectAction::RequestRePair
    }

    /// Reconciles this view against the latest discovery snapshot for its host.
    pub(crate) fn reconcile_discovery(
        &mut self,
        available: bool,
        discovered_environment_id: Option<&str>,
        discovered_origin: Option<&str>,
    ) -> DiscoveryReconcileAction {
        if !available {
            self.load_in_flight = false;
            self.repair_settle_deadline = None;
            self.has_retried_recoverable_failure_for_origin = false;
            self.load_state = ViewLoadState::Failed {
                message: SERVER_UNAVAILABLE_MESSAGE.to_owned(),
                recoverable: true,
            };
            return DiscoveryReconcileAction::TeardownUnavailable;
        }

        if let Some(env_id) = discovered_environment_id
            && !env_id.is_empty()
            && !self.environment_id.is_empty()
            && env_id != self.environment_id
        {
            self.load_in_flight = false;
            self.repair_settle_deadline = None;
            self.load_state = ViewLoadState::Failed {
                message: ENVIRONMENT_CHANGED_MESSAGE.to_owned(),
                recoverable: false,
            };
            return DiscoveryReconcileAction::TeardownEnvironmentChanged;
        }

        if self.load_in_flight {
            return DiscoveryReconcileAction::NoOp;
        }

        if let Some(origin) = discovered_origin {
            let normalized = origin.trim_end_matches('/');
            if !self.loaded_origin.is_empty() && !is_same_origin(normalized, &self.loaded_origin) {
                self.has_retried_recoverable_failure_for_origin = false;
                self.has_attempted_repair = false;
                self.has_attempted_load_recovery = false;
                self.load_state = ViewLoadState::Loading;
                self.load_in_flight = true;
                return DiscoveryReconcileAction::ReloadForOriginChange;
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
            self.load_in_flight = true;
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

    #[test]
    fn spa_and_appearance_scripts_encode_payloads_safely() {
        let nav = spa_navigate_script("/env-1/thr-\"quoted\"");
        assert!(nav.contains("window.history.pushState"));
        assert!(nav.contains("__TSR_index"));
        assert!(nav.contains(r#""/env-1/thr-\"quoted\"""#));

        let payload = T3ResolvedAppearancePayload {
            appearance_mode: "dark".to_owned(),
            client_settings_patch_json: r#"{"chatWidth":"wide"}"#.to_owned(),
        };
        let doc_start = appearance_apply_script(&payload, false);
        assert!(doc_start.contains("t3code:client-settings:v1"));
        assert!(doc_start.contains("if (false)"));
        let live = appearance_apply_script(&payload, true);
        assert!(live.contains("if (true)"));
        assert!(live.contains("StorageEvent"));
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
            life.reconcile_discovery(true, Some("env-1"), Some(ORIGIN)),
            DiscoveryReconcileAction::RetryRecoverableFailure
        );

        life.on_navigation_succeeded(t0);
        assert!(life.can_spa_navigate("env-1", Some("http://127.0.0.1:41234/env-1/thr-1")));
        assert!(!life.can_spa_navigate("env-2", Some("http://127.0.0.1:41234/env-1/thr-1")));

        // First /pair triggers re-pair; an immediate second /pair after load fails cleanly.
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
        );
        life.on_navigation_succeeded(t0 + Duration::from_secs(2));
        life.tick_repair_settle(
            t0 + Duration::from_secs(6),
            Some("http://127.0.0.1:41234/env-1/thr-1"),
        );
        assert!(!life.has_attempted_repair);

        // Tunnel origin change reloads; environment change tears down.
        assert_eq!(
            life.reconcile_discovery(true, Some("env-1"), Some("http://127.0.0.1:45555")),
            DiscoveryReconcileAction::ReloadForOriginChange
        );
        life.begin_document_load(
            "env-1".to_owned(),
            "thr-1".to_owned(),
            "http://127.0.0.1:45555".to_owned(),
            false,
            true,
        );
        life.on_navigation_succeeded(t0 + Duration::from_secs(7));
        assert_eq!(
            life.reconcile_discovery(true, Some("env-2"), Some("http://127.0.0.1:45555")),
            DiscoveryReconcileAction::TeardownEnvironmentChanged
        );
    }
}
