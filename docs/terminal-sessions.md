---
type: Reference
title: Terminal sessions
description: Describe terminal session behavior and boundaries.
generated: { by: antigravity/gemini-4-neon-high, at: "2026-12-11T00:38:31Z" }
---

# Terminal sessions

Terminal behavior is the highest-risk part of Ghosthub. Attached sessions must
behave like a normal macOS terminal while staying isolated from Ghostty.app
config and launcher-terminal environment variables.

## Product boundary

Ghosthub is a native hub for local and remote terminal multiplexers across the
local Mac and configured SSH hosts. Discovery reads five independent sources:

- **kwt workspaces:** Git projects, worktrees, and registered plain directories
  from kwt's JSON commands, with each workspace's exact `session_name`.
- **Standalone tmux sessions:** every other session from `tmux list-sessions`
  on the default tmux server or kwt's `kwt` server (socket is part of identity,
  so equal names on the two servers stay separate).
- **Herdr TUI sessions:** running and stopped sessions from
  `herdr session list --json` on the local Mac and remote POSIX hosts.
- **Backend terminals (macOS app):** live terminals from `herdr-core ls --json`
  and Rex windows from Ghosthub's pinned `kwt rex ls --json`; see
  [Backend terminals](#backend-terminals).
- **Zellij sessions:** active sessions from
  `zellij list-sessions --no-formatting` on the local Mac and remote POSIX
  hosts (exited/resurrectable sessions are filtered out).

Both tmux sources attach through the normal tmux client inside a libghostty
surface; Herdr TUI and Zellij attach through their normal whole-session clients.
Middleman-created sessions appear only because they are ordinary tmux sessions;
Ghosthub never calls Middleman. **New Tmux Session** creates an ordinary tmux
session that immediately joins regular discovery with the same detach-only view
lifecycle.

Herdr and Zellij are optional. Exit 127 during capability or inventory probes
is silent; malformed output or other errors produce only a host-scoped warning
without affecting tmux, kwt, or workspace availability.

The Rust Windows and Linux apps keep this same boundary (see
[Windows and Linux Rust Port](rust-port.md)); this document remains the source
of truth for ownership, reconnect, detach, and restart behavior on every
platform.

## Native tmux attachment

Ghosthub runs `tmux attach-session -E -t =<name>` locally, through OpenSSH on
remote POSIX hosts, and through encoded PowerShell + psmux's `tmux.exe` on
experimental Windows hosts. Ghosthub never uses `tmux -CC`, pane capture,
history replay, silent rendering children, or a Swift split-tree projection.
tmux owns windows, panes, layout, focus, status line, history, alternate
screen, processes, session lifetime, key bindings, and mouse bindings.

Ghosthub owns inventory, client surfaces, and connection state:

- **Mouse mode and Command-click links:** before attaching on POSIX hosts,
  Ghosthub best-effort enables the session's shared `mouse` option so wheel
  scrolling enters tmux copy mode even with a default tmux config (leaving tmux
  mouse bindings intact; psmux skips this). For Command-modified pointer
  movement, modifier changes (reusing the last tracked in-window pointer
  location), and left clicks, Ghosthub injects libghostty's Shift mouse-capture
  override internally while the program captures the mouse, so Command-click
  links bypass tmux without holding Shift. Clicked file links open in a preview
  read from the session's host; see
  [Mouse, links, splits](architecture.md#mouse-links-splits-themes-creation-and-reconnect).
- **SSH leases and session budgeting:** remote POSIX views acquire one
  multiplexed kwt SSH lease before their first probe and hold it through exit
  (reusing the same frozen route for tmux discovery, attach, splits, and
  identity checks; reconnect re-resolves from scratch). OpenSSH exit 255 marks
  a shared lease unusable; masterless leases fail closed. Each view claims a
  terminal slot on its master (moving to another kwt master when full; see
  [Architecture](architecture.md)). Read-only inventory and probe commands
  retry up to 5 times on `session open refused by peer` without marking the
  master unusable; mutating commands never retry automatically. Lease failures
  open a modal only when OpenSSH needs host-key review, auth, or config
  recovery; transport drops return to the background reconnect supervisor.
  Tailscale browser checks show a link in the recovery sheet and keep the
  attempt open until approved or timed out.

### Active-pane Find

**Cmd-F** searches full scrollback of the active pane without copying history
into Ghosthub:

- Standalone shells use libghostty's native search.
- POSIX tmux 3.4+ delegates to tmux copy mode fenced to the exact server,
  session, client, and pane. tmux 3.5+ reports exact totals when
  `search_count_partial` is 0; 3.4 reports match presence only. tmux 3.6+ gets
  the `--` option terminator; 3.4 to <3.6 uses the legacy command form.
- tmux controls wrapping and direction-change steps; copy mode is pane-wide so
  other clients on the same pane can see or cancel the search.
- Parking a preview, replacing an attachment, disconnecting, or closing the
  surface ends Find. Herdr, Zellij, Windows/psmux, and tmux <3.4 disable Find.
  Queries stay in memory only and never enter logs or diagnostics.

### Retained views, Kill Session, Rename Session, and themes

Each workspace window retains every tmux view it opens, keyed by host, socket,
attachment mode, and session name. Switching rows hides and marks the previous
surface occluded without closing its client; returning reuses it. **Cmd-W** or
a pane-close request detaches only the active view; closing the window or
quitting detaches all views without killing sessions.

- **Kill Session (confirmed):** offered only for sessions confirmed live.
  Captures host, socket, name, tmux server PID, `session_id`, and
  `session_created`, then executes one tmux conditional checking all three live
  values before running `kill-session` (Swift targets the exact name; Rust
  matches decoded names from a length-framed listing and targets only the
  captured stable session ID). Active clients detach only after the kill
  succeeds, and the window navigates away only if that killed session is still
  the active selection.
- **Rename Session:** offered only for standalone sessions on the default
  server of macOS/Linux hosts (never kwt-owned worktrees or directories; names
  starting with `kwt-wt-` or `kwt-workspace-` or colliding with a kwt workspace
  are rejected). Validates the captured server PID, `session_id`, and
  `session_created` inside one tmux conditional before running
  `rename-session`. Clients stay attached across renames (never detaching the
  last client). The requesting window rejects rename while its own view of that
  session is connecting, reconnecting, or resizing.
- **Cross-window rename tracking:** renames enter an in-memory log keyed by
  session identity, fencing older in-flight discovery listings. Windows that
  cannot rekey immediately apply the log once connected or on the next listing.
  Reconnecting SSH views reserve the new name and reattach by `session_id` when
  a rename is discovered. Name-swap cycles rekey one view to a synthetic
  temporary key to break the cycle. Standalone attaches also target
  `session_id` behind the same identity check. Cleanly detached views rekey and
  stay detached; if a window ends up holding two views of the same session, it
  keeps the active one and detaches the duplicate only inside a tmux queue
  confirming both clients are still on the kept session (never detaching a
  session's last client). Saved sidebar order moves to the new name.
- **Tmux themes:** applied on new bare session creation (`Follow ghostty.conf`
  reads libghostty's resolved light/dark colors). Existing sessions keep their
  own styles by default. The opt-in shared-session override (and one-shot
  **Session → Apply Theme to Current Session**) resets `status-style`,
  `message-style`, and `message-command-style` to terminal defaults and sets
  existing window foreground/background for all clients (never on Console Panel
  or Windows/psmux, where psmux applies `reverse` across the client).

## Backend terminals

Herdr Core and Rex expose backend terminals or session-scoped multi-pane views.
Ghosthub lists Herdr desktop tabs, standalone Herdr Core terminals, and Rex
sessions in each host's unified session list (**herdr** and **rex** labels,
distinct from **herdr tui**), with address or window count shown after the
title. Sibling navigation walks the entire list in sidebar order and skips
stopped Herdr sessions.

- **Identity:** host, kind (`core` or `rex`), and address (`t7`, `tab:<id>`, or
  `session:<id>`). Display names are never identity. Saved 0.14 `window:<id>`
  selections and sidebar order entries remap to their owning `session:<id>`
  through `rexWindowIDs` once fresh discovery reports.
- **Discovery:** runs all backends on a host over one SSH lease, independent of
  Herdr TUI discovery. Missing binaries are silent; failed backends keep their
  last listing with a host warning. Scheduled sweeps let slow runs finish;
  manual refresh or host changes replace them. Saved sidebar order prunes only
  after every backend on the host reports.
- **Opening and input gating:** opening a backend terminal (or a Herdr/Zellij
  session) re-lists its backend over a frozen SSH route while keeping the
  current view visible, pausing keystrokes and reconnects on that held view
  until the last pending check ends. Navigating away or pressing **Cmd-W**
  cancels pending checks immediately; a failed open restores focus to the held
  view unless the user moved focus elsewhere.
- **Reconnect and exit:** attach binds to the verified SSH route (a changed
  route stops and prompts to reopen). OpenSSH status 255, transport errors, or
  unready surfaces retry with backoff. Other client exits trigger one listing
  on the original route: if the terminal is gone, the view closes; if still
  listed (or the check fails), it waits for **Retry**. Auth/host-key errors
  offer **Review Connection**. Restoration waits until confirmed; Ghosthub 0.13
  entries that saved a Herdr desktop terminal as a Herdr session are dropped
  rather than attaching a same-named TUI session.

### Herdr Core terminals

Resolved via `herdr-core` in the host login shell (`hc` is never used). Uses
`herdr-core ls --json` and `herdr-core attach <address>` (verified with core
0.1.21). Lists only `state: live` local `t…` terminals (excluding finished and
`machine/t…` entries), displaying name, `where`, or agent label with the
address below.

Discovery also reads Herdr desktop's `herdr-app` layout document via `doc.get`
over `herdr-core connect` (read-only). Each desktop tab containing a live local
terminal becomes one `tab:<id>` row (suppressing individual rows for its
terminals); without a readable document, each terminal gets its own row. Tab
rows render in the same split container as Rex windows (nested binary splits
from row/column weights; active child for stacks; non-terminal panels and edge
floats omitted) and stay live via a `herdr-core connect` change subscription
(re-listing on document, terminal-set, label, title, or missed events). Focus
and zoom stay local to Ghosthub; split, close, resize, and float are disabled
(see the [user guide](https://ghosthub.ai/docs/sessions/#herdr-desktop-splits)).

Before discovery and attach, Ghosthub clears inherited Herdr TUI variables plus
`HC_SESSION`, `HC_SOCKET`, `HC_TERMINAL_ID`, and `HC_TERMINAL_SOCKET` so the
account's default core is always targeted (upstream `ls` can start it if not
running). Verify locally with
`make test-herdr-core HERDR_CORE_BINARY=/absolute/path/to/herdr-core`.

### Rex sessions

Ghosthub accesses [Rex](https://www.superlogical.com/rex/docs) 1.0+ strictly
through its pinned kwt (bundled locally;
`$HOME/.ghosthub/helpers/kwt/<revision>/kwt` on SSH hosts, never `PATH`). kwt
checks `REX_SERVER` or `rex whoami --autostart=false` (with fallback to
`/Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex` on
macOS) so Ghosthub never starts a stopped Rex server.

- **Listing:** `kwt rex ls --json` returns both `sessions` (including windowless
  sessions) and `terminals` (including per-block OSC 7501 `statuses` when
  supported). Ghosthub surfaces one sidebar row per `session:<id>` with its
  session label and window count (`0 windows`, `1 window`, `N windows`).
- **Control and panes:** opening a session runs
  `kwt rex control --session <session-id>` (without a TTY over SSH) for
  streaming JSON session views, window tabs, Program Status updates, and RPC
  requests, drawing the active window's tiled split tree plus floating layers
  back-to-front and attaching only the active window's panes with
  `kwt rex attach --session <session-id> <block-id>`. Switching windows detaches
  the leaving window's panes before attaching the new window's panes and guards
  queued focus requests with a window generation check. Divider drags defer
  terminal resizes until release.
- **Window tabs and empty sessions:** open Rex sessions render a compact top tab
  strip (with `+`, click to focus, and right-click **Rename Window…** / **Close
  Window…**). Default `Window <8 hex>` labels fall back to the window's focused
  pane name. Closing the last window keeps the session open in an empty state
  offering **New Rex Window** rather than closing the scene.
- **RPC operations (shown once Rex reports the updated view):**
  - Window management: `session.focus_window`, `session.focus_next_window`,
    `session.focus_previous_window`, `session.new_window`,
    `session.set_window_label`, `session.close_window` (confirmed, explicit
    `window_id`), and `session.set_label`.
  - Split Right / Split Down (++cmd+d++, ++shift+cmd+d++, header buttons):
    `session.new_split` in the focused pane's foreground directory.
  - Divider release: `session.resize_pane` (snaps back if Rex refuses).
  - Pane focus / focus shortcuts: `session.focus_block` (Ghosthub picks
    neighbors from its drawn layout and lets local focus lead lagging views;
    only the focused pane auto-claims keyboard focus).
  - Zoom: `session.zoom_block`.
  - Close Pane (confirmed): `block.close`.
  - Floating panes (Command Palette, unbound by default):
    `session.new_layer` (scoped to `activeWindowID`), `session.float_block`,
    `session.move_block` (Tile), `session.resize_layer`, `session.raise_layer`,
    and `session.set_layer_state` (Minimize, disabled if no other pane would
    remain visible).
- **Session lifecycle:**
  - **New Rex Session…** (host **+** menu or palette, optional name) runs
    `kwt rex new` once without retry, re-lists, and opens the new session.
    **New Rex Window** (tab strip **+** or palette, including on empty sessions)
    sends `session.new_window` directly on the open control channel.
  - **Rename Session…** sends `session.set_label` on the open channel when shown
    or falls back to one-shot `kwt rex rename --json <session-id> -- <label>`.
  - **Kill Session…** (confirmed) runs `kwt rex kill --json <session-id>` on
    the confirmed host route. Exit `0` and exit `3` (already gone) close the
    session's views and remove its row in every window. Any other result,
    including kwt exit `4` (the connection dropped after the destroy was
    sent), reports the error, leaves open views attached, and lists the host
    again. Nothing is held back while a kill runs: Rex never reuses a session
    ID and refuses to attach to a missing session, so an open or reconnect
    that races the kill can only fail. Ghosthub remembers the session IDs Rex
    confirmed killing (exit `0`), so a listing read before the kill cannot put
    the row back. Exit `3` is not remembered, because another server would
    also answer "no such session".
- **Detach, reconnect, and verification:** ++cmd+w++ detaches while leaving
  windows and panes running. Ending the session in Rex closes Ghosthub's view.
  Control-channel drops retry with backoff on SSH (or wait for **Retry**
  locally); single-pane drops follow backend-terminal reconnect rules. Verify
  locally with `make test-rex REX_BINARY=/absolute/path/to/rex` (on macOS,
  `/Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex`).

### T3 Code threads

Ghosthub on macOS hosts individual [T3 Code](https://github.com/pingdotgg/t3code)
threads in embedded `WKWebView` panes, treating each Ghosthub host as an
independent T3 Code backend (one `T3CodeHostEndpoint` per durable `hostKey`).

- **Identity:** `(hostKey, environmentID, threadID)`. Display titles and
  ephemeral tunnel ports are never identity.
- **Discovery and SSH forwarding:** Local discovery reads
  `${T3CODE_HOME:-$HOME/.t3}/userdata/server-runtime.json` and checks recorded
  PID liveness (`kill(pid, 0)`) directly in Swift without spawning a login
  shell. Remote SSH discovery runs a non-login `sh -c` probe over `/usr/bin/ssh`
  through `commandLease.withReconnectingConnection` (re-establishing dead
  ControlMasters on wake) and backs off for 5 minutes on SSH hosts that have
  never been observed running T3 Code (bypassed by manual refresh or explicit
  pane preparation). For SSH hosts, `T3CodeSSHTunnel` borrows a kwt
  ControlMaster socket and forwards a Unix socket in a `0700` user-private
  directory with
  `ssh -S <socket> -O forward -L <private socket>:<loopback host>:<remote>`.
  `<loopback host>` is the one the server advertises in its runtime origin
  (`127.0.0.1`, `[::1]`, or `localhost`), so a server bound only to `::1` is
  reachable. The tunnel cancels the same forward with `-O cancel` on teardown
  or quit. Ghosthub checks liveness via `GET /.well-known/t3/environment`.
  Missing or stopped servers are silent.
- **Protocol version:** Ghosthub requires `orchestrationProtocolVersion == 2`
  and reads an omitted version as 1, as T3 Code does. Discovery and the pane
  load path both check the version before pairing, so Ghosthub never pairs
  with a server it cannot use.
- **Shared discovery:** `T3CodeHostEndpointManager` runs at most one discovery
  per host at a time. Windows that ask while one is running share its result;
  results are not cached between polls.
- **Loopback listener:** The web view connects to an app-owned
  `127.0.0.1:<port>` listener (`T3CodeLocalForwardListener`) that proxies to
  the forwarded socket, or to the verified local server. One loop per listener
  accepts connections and relays all of them with non-blocking I/O. It sleeps
  in `poll()` until a socket is ready and is woken through a pipe on teardown.
  The ownership checks and the upstream `connect()` run off the loop, before
  any request byte is forwarded.
- **Pairing and per-host WebKit isolation:** Each host gets a deterministic
  `WKWebsiteDataStore(forIdentifier:)` UUID derived from `hostKey` so hosts
  that emit identical cookie names cannot overwrite each other. Session
  cookies persist in `0600` JSON under `StateHome.resolved()/t3-sessions.json`
  and are reused across restarts and tunnel port changes. When pairing is
  needed, Ghosthub resolves `t3` from the versioned runtime directory, Linux
  `/proc/<pid>/exe`, or `PATH`, mints a 5-minute token via `t3 pair`, and
  exchanges it at `POST /api/auth/browser-session`. Ghosthub discards a saved
  cookie only when the server rejects it (HTTP 401 or 403, an expired cookie,
  or `authenticated: false`). A timeout, another HTTP status, or an unreadable
  answer fails that attempt and keeps the cookie.
- **Sidebar visibility, settling, and cross-host Finder:**
  `GET /api/orchestration/shell` populates each host's full non-deleted,
  non-archived thread catalog in memory (including `snoozedAt`/`snoozedUntil`).
  The catalog follows T3 Code's own list rule: it leaves out subagent,
  side-chat, and workflow-step threads and keeps forks. The host's environment
  ID comes from the server, so it is known even when the catalog is empty.
  Watched threads persist in `StateHome.resolved()/t3-watchlist.json` (`0600`),
  survive T3 auto-settlement, and remain dimmed (`offline`) when a host is
  unavailable. `SidebarT3ThreadVisibility` defaults to `.watchedOnly` (only
  watched threads appear in the sidebar); `.activeAndWatched` (configurable in
  **Settings → T3 Code** and the sidebar options menu) additionally
  projects non-watched catalog threads matching `T3ThreadSummary.isSidebarActive`
  (unsettled, snoozed, working, or needing input, excluding settled history) on
  online hosts and clears `unwatchedT3AttentionCount`. **Settle Thread** (row
  `⋯` menu, context menu, accessibility actions, and Command Palette) dispatches
  `orchestration.dispatchCommand` (`type: "thread.settle"`) over the host's
  verified loopback/SSH WebSocket after verifying `expectedEnvironmentID`, then
  marks the cached catalog entry settled, removes any watch/active view, and
  triggers discovery refresh. **New T3 Thread…** (host `+` menu when
  `host.t3Available` is true, T3 Finder `+` button, and Command Palette) creates
  a thread via `orchestration.dispatchCommand` (`type: "thread.create"`),
  resolving `modelSelection` and `runtimeMode` from project/thread defaults or
  `server.getConfig` (and registering a new folder first via `projects.mutate`
  `project.create` when a custom folder path is supplied), then watches and
  opens the new thread immediately. The compact **T3** Finder popover
  (++shift+cmd+t++ or Command Palette) merges all Ghosthub hosts, ranks instant
  client-side title, project, branch, and host matches from cached snapshots,
  and fans out debounced `orchestration.searchThreads` WebSocket RPC queries
  (`ws://127.0.0.1:<port>/ws?orchestrationProtocol=2`) in parallel for
  full-text message matches.
- **Webview lifecycle, reuse, and reconnect:** Each Ghosthub window retains one
  warm `WKWebView` per `hostKey` (`retainedT3WebViewModelsByHostKey`), keyed in
  SwiftUI by `hostID`. Warm endpoints fast-path `prepareWebViewLoad` without
  redundant SSH probes (`usedFastPath`, falling back to a full probe/repair
  once on load failure). Switching between watched threads on the same host
  navigates client-side via `history.pushState` (triggering TanStack Router's
  push listener with zero document reload), and switching away to tmux or
  another host hides the view without tearing down the SPA. The page hides T3's
  left sidebar (`chat_thread_sidebar_open = false` plus hiding
  sidebar/rail/trigger slots), watches KVO `url` changes (including SPA
  `history.replaceState("/pair")`) to trigger automatic session repair,
  follows in-page navigation to another thread in the same environment
  (`/<environmentID>/<threadID>`) by selecting and watching that thread as if
  it had been opened from the Finder, and
  reloads automatically via `reconcileServerOrigin(_:)` if a remote host's SSH
  tunnel reconnects on a new local port. Watchlist writes persist
  asynchronously off the main thread. Removing a watched thread (`×`, context
  menu, or ++shift+cmd+delete++) updates only Ghosthub's watchlist (disposing
  the host's warm `WKWebView` only when no watched threads remain on that host)
  and never settles, archives, or deletes threads in T3 Code.
- **Appearance injection and live sync:** Because SSH-tunneled T3 hosts bind a
  fresh ephemeral `http://127.0.0.1:<port>` origin on reconnect (resetting
  origin-scoped `localStorage`), Ghosthub resolves allowlisted T3 appearance
  keys centrally (`T3DesktopClientSettingsReader` reading local
  `~/.t3/userdata/client-settings.json`, optionally overridden by
  `SettingsStore.t3AppearancePreferences` under **Settings → T3 Code**). `T3ThreadWebViewModel` injects `t3code:client-settings:v1` and
  `t3code:theme-appearance-mode` at `.atDocumentStart` and live-applies setting
  changes across open warm `WKWebView`s via `localStorage` + `StorageEvent`
  dispatch without reloading the SPA.
- **Key-equivalent routing (`T3ThreadWKWebView`):** Subclasses `WKWebView` and
  overrides `performKeyEquivalent(with:)` using `T3WebViewKeyRoutingPolicy`
  (mirroring `TerminalApplicationShortcut` for terminals) so Ghosthub's
  menu-owned shortcuts (`toggleSidebar`, `commandPalette`, respecting custom
  rebindings) and non-editing fixed window/tab shortcuts (`Cmd-N`, `Cmd-T`,
  `Cmd-W`, `Cmd-,`, `Cmd-Shift-[/]`, `Cmd-1..9`, etc.) yield back to AppKit's
  main menu instead of being consumed by T3 Code's JavaScript keydown handlers,
  while standard editing (`Cmd-C/V/X/A/Z`) and T3-native shortcuts (`Cmd-D`,
  `Cmd-J`, `Cmd-K`, `Cmd-F`, `Cmd-Enter`) stay inside the webview.
- **File open panels:** `WKUIDelegate.webView(_:runOpenPanelWith:initiatedByFrame:completionHandler:)`
  presents an `NSOpenPanel` sheet for same-origin `<input type="file">` controls
  (matching `allowsMultipleSelection` and `allowsDirectories`), rejects
  non-same-origin frames, and cancels any open sheet on webview teardown so
  WebKit's completion handler runs once.
- **File downloads:** `WKNavigationDelegate` and `WKDownloadDelegate` turn
  same-origin HTTP, `blob:`, and `data:` download actions (and main-frame
  same-origin `Content-Disposition: attachment` or non-displayable responses)
  into `WKDownload` transfers while rejecting cross-origin/sandboxed subframes
  and off-origin redirects. Each download presents an `NSSavePanel` sheet
  defaulted to `~/Downloads` with a sanitized suggested filename, stages into a
  sibling temporary file before committing (replacing an existing file only when
  confirmed in `NSSavePanel` and rejecting overlapping transfers targeting the
  same path), and cancels active panels and in-flight downloads cleanly on
  webview teardown.

## Native Herdr attachment

### TUI sessions

Ghosthub resolves `herdr` in the login environment and attaches whole sessions
via `herdr session attach <exact-name>` (normal macOS login shell locally;
OpenSSH PTY + kwt lease remotely; never Herdr's own remote-client mode). Herdr
owns workspaces, tabs, panes, layout, history, key bindings, and processes.
Closing a view, tab, window, or app detaches only.

### Herdr pane splitting

**Cmd-D**, **Cmd-Shift-D**, and the File menu call
`herdr pane split --direction right|down --focus` when the active Herdr client
is 0.8.0+ and running (probed per attachment and refreshed after Create or
Restart). Uses the attachment's frozen executable, SSH args, and socket with
inherited Herdr variables scrubbed and only `HERDR_SOCKET_PATH` set, letting
Herdr pick its session-global focused pane (verified on Herdr 0.8.0). Requests
serialize per attachment without retry and cancel on detach. Because Herdr has
no stable generation or client ID, same-name/same-socket replacement is an
accepted limit.

### Herdr session lifecycle

- **Open / restore:** `herdr session attach <exact-name>` on running entries.
- **Create / Restart:** `herdr` (default) or `herdr --session <name>` (launches
  a missing server and attaches).
- **Stop / Delete (confirmed):** reacquires the reviewed SSH route, reruns
  `herdr session list --json`, and checks expected state and config paths
  before running. Stop ends all processes while preserving saved layout (and
  suppresses reconnects across all scenes until finished); Delete removes a
  stopped non-default session permanently (default session can never be
  deleted). Because Herdr lacks a stable generation ID, create collisions,
  same-socket replacement after revalidation, and `session attach` resurrecting
  a just-stopped server remain documented races.
- **Environment scrub:** discovery, probes, and attach clear `HERDR_ENV`,
  `HERDR_SESSION`, `HERDR_SOCKET_PATH`, `HERDR_CLIENT_SOCKET_PATH`,
  `HERDR_PANE_ID`, `HERDR_TAB_ID`, `HERDR_WORKSPACE_ID`, `HERDR_BIN_PATH`,
  `HERDR_ACTIVE_WORKSPACE_ID`, `HERDR_ACTIVE_TAB_ID`, `HERDR_ACTIVE_PANE_ID`,
  and `HERDR_ACTIVE_PANE_CWD`. Automated fixtures must isolate Herdr with
  `XDG_CONFIG_HOME` (`HERDR_CONFIG_PATH` alone is insufficient).

## Native Zellij attachment

Ghosthub resolves `zellij` in the login environment (important on macOS so
Dock/Finder launches do not pass launchd's minimal `PATH` to a new Zellij
server) and attaches active sessions via `zellij attach <exact-name>` or
creates new ones via `zellij --session <exact-name>` (remote uses OpenSSH PTY +
kwt lease). Never place `--` before the session name (Zellij 0.45 treats args
after `--` as an initial command). Names starting with `-` (other than `-`
alone), `help`, and `options` cannot be created or attached; existing sessions
with those names remain listed and killable.

Zellij owns tabs, panes, layout, history, key bindings, config, plugins, and
processes. Ghosthub lists active sessions only, never resurrects or deletes
exited sessions, and never passes `--force-run-commands` (accepting Zellij's
narrow probe-to-attach resurrection race). Inherited `ZELLIJ`,
`ZELLIJ_PANE_ID`, and `ZELLIJ_SESSION_NAME` are cleared before discovery and
attach.

Closing a view detaches only; clean detaches stay detached. Remote SSH drops
probe the exact active session before reattaching. **Kill Session** confirms
host, name, and route key (without retaining the pre-confirmation lease),
reacquires the route, raises a cross-scene kill fence (detaching matching
clients, pausing reconnects, bumping a per-session kill revision), re-checks
active discovery, and runs `zellij kill-session <exact-name>` (accepting the
check-to-kill same-name race since Zellij has no generation ID).

## Rust client lifetime and application death

The Rust apps enforce the same disposable-client boundary. On Windows, the GPUI
client attaches to tmux, Herdr, and Zellij inside WSL2 (plus configured POSIX
SSH hosts via pinned kwt + `/usr/bin/ssh` inside WSL); closing or force-killing
Ghosthub must reap only the `wsl.exe` relay and Linux client while leaving the
tmux server alive. (Terminating the WSL distro ends the local relay/lease, not
remote SSH sessions.)

- **Structural launch authority:** attach plans are cloneable and cannot
  create; `CreateOnce` is non-cloneable/non-serializable and consumed into an
  attach plan; kwt repair/open is cloneable because probe/repair is safe to
  rerun. Local exits never reconnect; only remote OpenSSH exit 255 enters
  transport recovery.
- **WSL creation and admission:** local WSL creation runs
  `tmux new-session -A -E -s <name>` and writes server PID, session ID, and
  creation time via `/bin/sh -c` to a nonce-scoped private receipt (never
  printing framing into ConPTY). Tmux admission runs real ConPTY probes (second
  `new-session -A`, `-E` positive/preservation controls) inside a random
  mode-0700 `TMUX_TMPDIR` with a 2-second settle cleanup loop and inherited
  `TMUX`/`TMUX_PANE` scrubbed, never touching the user's default server. psmux
  3.3.7's failed `kill-session -t =name` proof keeps WSL2 tmux as the Windows
  MVP substrate.
- **Process containment and identity-checked attach:** `wsl.exe` is resolved
  through `GetSystemDirectoryW` and placed in a client-only
  `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Job Object (verified with
  `IsProcessInJob`; on failure, Ghosthub tears down the client and releases
  state). Runtime identity combines kernel boot ID with PID 1 start time to
  detect distro-only restarts. Every attach runs a tmux `if-shell -F` checking
  server PID, session ID, and creation time, running `attach-session -E` only
  on a match and otherwise printing a framed mismatch marker and exiting cleanly.

## Relaunch restoration

Quitting or updating drops only disposable clients. On relaunch, Ghosthub
resolves each scene's logical descriptor against fresh inventory and uses
attach-only restoration (never creating missing sessions or switching
hosts/sockets):

- Worktrees match by durable kwt generation (missing generation stops at the
  project; observed generation cannot be cleared by partial inventory and
  treats generation changes as replacements). Directory workspaces match by
  registered path on the same host.
- **Sparkle Install and Relaunch:** writes a one-shot ordered window manifest
  under `~/.ghosthub/` before exit. On relaunch, Ghosthub waits for AppKit
  native restoration and binding quiescence, assigns unclaimed descriptors
  provisionally, opens fresh-token replay scenes for missing descriptors, lets
  late native descriptors reclaim their slots, applies saved window frames, and
  removes the manifest once every saved descriptor has begun restoring.
- **Per-backend rules:** tmux checks direct discovery; Herdr requires a fresh
  running probe; Zellij requires a fresh active probe plus frozen SSH route
  check; protected PR worktrees probe their exact socket before invoking
  `kwt pr attach` (never falling back to the default server). Offline targets
  stay pending until refreshed or canceled by user navigation. Empty scenes
  restore navigation without starting worktree sessions. Console Panel stays
  outside scene restoration (shared-window behavior tracked by kata `s75s`).
- **Rust cold-start Reconciler:** reads only published inventory generations
  (never probes hosts or kills sessions) and expires pending restores after 3
  failed refreshes, 10 minutes, or user navigation.

### Session creation, worktree open, and pane splits

- **Bare tmux creation:** local uses atomic `new-session -A` (closing the
  `destroy-unattached` race); remote runs one-shot `has-session` + detached
  `new-session` then attaches, permanently demoting reconnects to attach-only.
  Native Windows creation forwards the SSH account's `PATH` via `new-session -e`.
  Optimistic rows stay visible during launch and reconcile via bounded retries.
- **Worktree and directory open:** executes `kwt open <exact-path>` (with all
  four `--expected-*` guards for Git worktrees; omitted for plain directories)
  so kwt creates or repairs the layout without an intermediate detached session.
  If the managed helper is unavailable, cached live sessions still attach via
  `tmux attach-session`. On POSIX hosts, every tmux phase runs through the
  login shell and clears `TMUX_TMPDIR` on the `kwt` socket (retaining it on
  default/other sockets).
- **Protected worktree Kill and fallback row:** Kill queries fresh identity on
  the exact protected socket (never matching the default server). If an active
  or retained protected view loses its owning worktree row, Ghosthub keeps a
  fallback session row so the client stays reachable.
- **tmux binary resolution:** POSIX requires tmux 3.2+ (login shell hands probe
  to `/bin/sh` so fish never parses it); Windows resolves `tmux.exe` via
  PowerShell `Get-Command` (psmux 3.2 compat). Cached per frozen host route.

## SSH keepalive and reconnect

Remote clients use OpenSSH with server keepalives under bundled kwt's
`kwt.openssh.projection.v2` policy:

- **Compression:** on by default for saved hosts (toggleable in **Settings →
  Hosts**; off for dynamic exe.dev accounts/VMs; jump hosts keep their own SSH
  config). Contributes to route identity; changing it detaches open views on
  that host.
- **Scoped daemon and prompts:** route resolution, leases, and `kwt ssh exec`
  use `~/.ghosthub/ssh/kwt` (isolated from the user's normal kwt daemon).
  Prompts stream in order to one eligible window at a time; background
  inventory and short commands are noninteractive and fail closed if a prompt
  is needed.
- **Exit-status capture and backoff:** remote commands are one-shot and write
  their exit status to a per-launch temp file (since libghostty's outer macOS
  login wrapper can mask nested exit 255). Status 0 is clean detach, 255 is
  transport loss, and other nonzero codes are non-transport client errors. On
  255, the per-view supervisor probes at 1, 2, 4, 8, 16, and 30s attempt-start
  intervals (15s probe timeout, non-overlapping; **Reconnect Now** wakes it
  immediately). Default-server probes share host `list-sessions`; named sockets
  run headless `tmux -L <socket> has-session -t =<name>`; Herdr runs its own
  exact probe. Confirmed absence ends established sessions (unconfirmed kwt
  opens may retry once); auth/host-key errors pause and show **Connection needs
  attention** / **Review Connection** (never silently accepting a changed host
  key). Host Settings probes emit a leading marker so remote command failures
  are separated from exit-255 offline failures.
- **Windows ConPTY note:** experimental psmux requires Windows 11 build 22523+
  so standard OpenSSH PTYs preserve mouse reporting without `ssh -T`.
- **Clipboard and image paste:** remote panes may write the Mac clipboard via
  OSC 52 when `clipboard-write` permits; remote OSC 52 and Kitty clipboard
  reads are always blocked (only explicit `paste_from_clipboard` reads text;
  bracketed paste and unsafe-paste confirmation stay active). On local or
  remote POSIX tmux surfaces, **Cmd-V** with an image-only clipboard encodes a
  PNG, stages it into `~/.ghosthub/paste-images/` on the session host (pruning
  images older than 7 days), and pastes its path; text wins when both are
  present, and **Ctrl-V** passes through to the terminal.

## Inventory and startup

Startup runs kwt, tmux, and optional Herdr/Zellij discovery in parallel (Herdr
and Zellij skipped on Windows) and keeps a loading state until kwt returns so
empty onboarding never flashes prematurely. Failures degrade per host with
cached rows and a retry warning (exit 255 reported as SSH failure).

- **Directory hierarchy:** the Add Project sheet's **Directory** choice uses
  `kwt workspace add`. Directory chevrons request one level of child inventory
  through `kwt workspace browse`, without registering or starting sessions.
  Gray rows offer registration in their **…** menus; clicking a registered
  directory opens its canonical kwt session at the directory root.
- **Remote kwt helpers:** auto-installed under `~/.ghosthub/` on macOS/Linux
  before kwt inventory (provisioning failures disable worktrees on that host
  without blocking tmux). **Add Project** revalidates host ID before passing
  one absolute path to kwt; **Remove Project** probes protected worktrees first
  (blocking if any protected session is live) and unregisters metadata only.
  Windows installs `%USERPROFILE%\.ghosthub\helpers\kwt\<revision>\kwt.exe`
  only via explicit **Install Bundled kwt** and hides project mutations.
- **Worktree removal (macOS):** binds project, generation, mode, socket, live
  identity or absence, and kwt change counts. Dirty checkouts require **Force
  Remove Worktree**; Ghosthub rechecks status right before killing the session,
  and restores the session for force confirmation if newer dirty files appear
  afterward.
- **Visibility and filtering:** kwt-owned sessions hide from standalone lists
  by default (configurable in **Settings → Sidebar**). Case-sensitive `*`/`?`
  patterns in `[tmux].hidden_session_patterns` (`~/.config/ghosthub/config.toml`)
  filter standalone sessions post-discovery without affecting worktrees or
  duplicate checks.
- **Passive activity sampling:** samples warm connected sessions every 5s while
  active, 20s while quiet, 30s when unavailable (10s timeout), capturing at
  most 160 scrollback lines (excluding visible screen) on the host and
  returning only a checksum plus byte/line counts. Every read re-verifies
  server PID, session ID, creation time, and pane ID/dimensions inside the same
  tmux dispatch (psmux 3.3.4+ verifies format/if-shell support first). Pane
  switches, resizes, or gaps >30s set a quiet baseline; genuine scrollback
  progress lights the indicator for 30s. Warm state survives view close, clears
  on quit/exit/replacement/host removal, and is never persisted.

### Agent attention

A trailing badge on a tmux or Rex session row shows coding-agent state
(replacing the recent-output dot):

| Agent state | Badge | Shown |
| --- | --- | --- |
| Waiting for permission approval | Amber speech bubble (**Approval**) | Until the agent moves on |
| Asking the user a question | Purple speech bubble (**Input**) | Until the agent moves on |
| Finished its turn | Small green dot (**Done**) | Until the user views the session |
| Working | Green dot (**Working**) | While the agent works |

Bubbles pulse slowly and the working dot pulses unless Reduce Motion is on.
Native window tabs show the same icon for Approval, Input, and Done (never
Working).

- **Hooks setup:** **Settings → Hosts → Agent Hooks** runs managed kwt
  (`kwt agent-hook status --json` and `kwt agent-hook install --json`),
  auto-loading for saved macOS/Linux SSH hosts on selection (waiting for **Test
  Connection** if unsaved connection edits exist, matching **Add Project**).
  Codex requires trusting new hooks once via `/hooks`.
- **Automatic hooks:** **Settings → Agents → Install and update agent hooks
  automatically** (`SettingsStore.autoInstallAgentHooks`, off until chosen,
  pre-checked on the welcome sheet) makes `AgentHookMaintainer` run the same
  status and install commands on this Mac and every macOS/Linux host, saved
  or discovered from exe.dev accounts (a saved host wins a shared destination
  or key), at launch, when the setting turns on, and for each host added or
  discovered later. It installs only where an available agent's hooks are
  missing or not current, once per connection per launch (a failed host is
  tried again on the next trigger); Windows hosts stay manual. Status is kept
  per connection, so a host whose SSH destination changes is read again. The **Agent Hooks** card in Settings → Agents lists every
  host's state and offers **Install on All Hosts**.
- **Welcome sheet:** `OnboardingPresenter` shows it in one workspace window. A
  first launch (no `ghosthub.db` yet) always shows it; otherwise it shows once
  only when a read-only status check finds a host whose agents lack current
  hooks. The check first waits up to 60 seconds for each enabled exe.dev
  account's VM list. A failed check or listing defers the decision to the next
  launch. The sheet also offers the continue-interrupted-agents setting, at its
  current value (off by default). **Add a Host…** finishes the sheet and opens
  Settings → Hosts with a new host draft. **Show Welcome** in the Command Palette reopens it.
- **Pane state and refresh:** for tmux, hooks write `@kwt_agent` as
  `<state> <unix-seconds> <agent>` (`working`, `approval`, `input`, `done`),
  cleared on session start/end (no-op for subagents), and POSIX discovery reads
  `list-panes -a -f '#{@kwt_agent}'` alongside `list-sessions` on activation and
  every 30s (not read on Windows). For Rex, `kwt agent-hook` emits nonblocking
  OSC 7501 Program Status sequences (`id=kwt`) directly to the pane TTY (never
  nested in tmux and rejecting shared Codex app-server ancestors), and Ghosthub
  reads all records on every pane (both native OSC 7501 emitters and `id=kwt`).
  Open Rex sessions receive live status updates over `kwt rex control --session`.
  When the view closes or its control connection drops, Ghosthub lists every
  host again and drops any sweep read while the view was live. A listing that
  an open or reconnect on the same host was already reading can still show an
  older status until the next listing.
- **Priority and acknowledgement:** Approval > Input > unseen Done > Working
  (Rex `blocked`/`permission|auth` -> Approval, other `blocked` -> Input,
  `done|error` -> Done, `working` -> Working). For tmux, Done clears only after
  querying tmux for the active client's server PID, session ID, and creation
  time in the key window; for Rex, Done clears only once the key window has
  received a live control view for the session, storing exact `Int64`
  nanosecond timestamps in a separate bounded `UserDefaults` map
  (`rexAgentAttentionAcknowledgementsV1`, up to 512 entries per backend).

### Saved session restore

Managed kwt saves tmux layouts and Claude Code, Codex, and `agy` conversations
as they change; once a server stops (for example after a reboot), saved entries
become restorable:

| Ghosthub action | kwt command |
| --- | --- |
| List restorable sessions | `kwt session snapshot --json` |
| Restore Saved tmux Sessions, or open a saved row | `kwt session restore --json <id>...` |
| Any restore with **Continue interrupted agents after a restart** on, or **Restore and Continue** | `kwt session restore --json --continue <id>...` |
| Dismiss Saved Session (confirmed) | `kwt session dismiss <id>` |
| After a confirmed Kill Session | `kwt session forget --socket-name <name> --session-id <id> --server-pid <pid> --created <time>` |

- Ghosthub runs `snapshot` in the background on startup, host changes, and
  refreshes for local Mac and POSIX SSH hosts, keeping default and `kwt` socket
  entries on `HostSummary.savedTmuxSessions`.
- Saved entries appear as dimmed **saved** rows targeting the `.tmuxSession`
  they will recreate (preserving manual sort order; omitting worktree/directory
  entries restored by `kwt open` and already-live names; keeping only the
  newest entry per name; skipped by sibling navigation).
- Clicking a row marks it **restoring…**, blocks duplicate restores from any
  window while kwt rebuilds it, provisions remote kwt if needed, attaches if
  the user did not navigate away, and alerts only for failed entries or pane
  notes.
- A window whose plain tmux session ends, whether its client exits 255 and the
  reconnect probe finds the session gone or discovery confirms it, starts a
  fresh `snapshot` listing for that host and waits for it. When that listing
  has a saved copy of that session (same name, default socket, newest first,
  name not taken), the window shows **Restoring…** and restores it through the
  same shared restore path. A window that finds another window already
  restoring it waits for that restore and shares its outcome. An ended window
  attaches when discovery lists its session again, under the new server PID,
  session ID, and creation time the restored session has, whether discovery or
  the restore finishes first. A window that notices its client closed only
  after the session came back attaches too, because discovery no longer lists
  its own session. A restored session that ends before the window attaches
  shows that with **Retry Restore**; the window does not restore it again on
  its own. A failed restore shows kwt's reason with **Retry Restore** in every
  waiting window and is not retried on its own. While the listing runs, the
  window shows **Looking for a saved copy…**; a listing that fails shows its
  error with **Retry Restore**, and no window on that host restores from older
  cached copies until a listing succeeds. **Reopen**, which creates an empty
  session, appears only after a listing finds no saved copy.
- kwt reports each saved entry's `interrupted` agents: panes whose agent was
  mid-turn when the server stopped. Their rows read **interrupted** instead of
  **saved**. The off-by-default setting **Continue interrupted agents after a
  restart** (`SettingsStore.continueInterruptedAgents`) adds `--continue` to
  every `kwt session restore`, including a window restoring its own session; kwt
  then resumes only those panes with a fixed prompt to check their work and
  continue. Worktree and directory sessions restore through `kwt open`, which
  has no `--continue`, so they never continue. With
  the setting off, **Restore and Continue** on an interrupted row's menu passes
  `--continue` once. A continue request that joins another window's restore
  without `--continue` does not restore again (that would tear down the panes
  it just started); its alert says the agents were not continued. kwt owns
  turn detection; see its `session restore` CLI reference for the limits.
- A confirmed Kill Session keeps every window from restoring that session from
  before the kill until kwt has forgotten its saved copy. Ghosthub runs
  `forget` in the background using the socket name (since killing the last
  session stops the server) so intentionally killed sessions are not offered
  for restore. The block covers the killed session's own tmux server, so a
  same-named session on another server can still be restored. Each kill holds
  its own block, so a duplicate kill that fails does not lift another's. If
  `forget` fails, the block stays until Ghosthub quits and the saved copy stays
  listed for the person to dismiss. A kill whose result is unknown, as when the
  SSH connection drops first, keeps its block while Ghosthub checks whether the
  session still runs.
- A window restores its ended session only from a copy that kwt saved after that
  session was created. An older copy with the same name belongs to an earlier
  session and stays listed for the person to restore.
- Pull-request imports remain the one alternate-socket case: `kwt pr attach`
  validates provenance and creates or repairs the inert protected session on
  each attach and SSH reconnect via the managed kwt path (never falling back to
  the default server).

## Local PTY

App-owned local PTYs exist only for utility surfaces such as the log viewer;
they die with the app process.

## Shell startup rules

- Let libghostty launch the user's normal macOS login shell unless a strong
  product reason requires otherwise.
- Keep `TERM_PROGRAM=ghosthub` and strip launcher-terminal `EDITOR`/`VISUAL`.
- Keep Ghosthub config at `~/.config/ghosthub/ghostty.conf` and mutable app
  state under `~/.ghosthub/`. Never read Ghostty.app global config.
- Keep a small client-local minimum text contrast floor unless `ghostty.conf`
  sets one explicitly.
- Ship libghostty's `share` tree (`ghostty/` and `terminfo/` in
  `Contents/Resources`) and point `GHOSTTY_RESOURCES_DIR` at it so built-in
  themes, shell integration, and `xterm-ghostty` terminfo always resolve.
- Keep generated base config independent of tmux themes (apply tmux themes via
  tmux commands, never as a client-local libghostty overlay).
- Scrub `TMUX`/`TMUX_PANE` and documented Herdr/Zellij control variables before
  nested discovery or attach.
- Never install Ghosthub-owned layout, zoom, tab, or Herdr workspace bindings
  beyond explicit **Split Right** / **Split Down** requests.
- Never disable libghostty shell integration to work around keybinding bugs.
- Do not pin `shell-integration-features` to work around cursor or keybinding
  bugs unless exposed as a deliberate user setting.
- Fix terminal bugs at the shell-startup or environment boundary before
  changing AppKit key handling, and document Ghosthub-specific shell or config
  changes when you make them.

## Configuration reloading

Ghosthub watches `~/.config/ghosthub/ghostty.conf`, the selected local
project's `.ghosthub/terminal.conf` (skipped for protected PR checkouts, which
fall back to the user's project checkout), the appearance overlay, and
recursive `config-file` includes (including missing optional files) with
debouncing. Reloads are transactional: invalid candidates never replace the
last valid config. Automatic successes are silent; errors stay visible;
explicit reloads (**Ghosthub → Reload Configuration**, Command Palette,
<kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>,</kbd>) always report their outcome.

## Relay teardown containment

The Rust byte relay spawns each client as a session leader with the PTY as its
controlling terminal. On teardown it reaps the child and, on Unix, sweeps the
child's process group with `SIGKILL` after a non-reaping `waitid` leaves the
exited child a zombie so its PGID cannot recycle first. A disowned descendant
that moved into another process group while holding the slave open without
reading is the one edge case not reached by the group sweep (full session/tree
enumeration is future work, bounded by the trusted-network posture). On Windows
a Job Object contains the whole process tree.

## Verification

For changes to terminal startup, environment, config layering, libghostty
bootstrap, key handling, or remote terminal code, run:

```bash
make test-libghostty-bootstrap
make python-test
make swift-test
make build
```

For interactive shell changes, also verify smoke coverage for dirty launcher
env, default shell integration loading user zsh startup files, and
`Ctrl-A`/`Option-D` through the workspace-hosted terminal path. Prefer
end-to-end terminal smoke tests over helper-only unit tests for user-visible
bugs. Bump `requiredLibghosttyBootstrapVersion` in `Package.swift` and rebuild
artifacts whenever libghostty bootstrap patches change.
