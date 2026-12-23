---
type: Guide
title: T3 Code
description: Discover and watch T3 Code threads and use the viewer available on each platform.
generated: { by: codex/gpt-6.3-astra, at: "2026-12-14T10:25:44Z" }
icon: lucide/message-square
---

# T3 Code

> T3 Code support is experimental on macOS. The in-development Windows app
> also opens local and SSH threads inside Ghosthub. Linux opens local threads
> in your browser and SSH threads in separate windows. See
> [Windows and Linux](#windows-and-linux).

Ghosthub is not just a terminal—it is a native hub for local and remote
multiplexers. [T3 Code](https://github.com/pingdotgg/t3code) multiplexes
parallel coding-agent threads across machines the same way tmux multiplexes
shells. Ghosthub on macOS treats each host's T3 Code server as a first-class
non-terminal multiplexer, hosting individual threads inside embedded macOS web
views so you can watch threads across your Mac and SSH hosts side by side in
separate windows alongside your tmux, Herdr, Zellij, and Rex sessions.

The **T3** button next to **Workspaces** in the sidebar header and the T3
commands in the Command Palette appear **only** when at least one configured
Ghosthub host has a running T3 Code server (or you have saved watched threads).
If you do not use T3 Code, nothing extra appears: local checks read
`~/.t3/userdata/server-runtime.json` directly in-process without spawning a
shell, and SSH hosts without T3 Code back off to 5-minute checks (manual
refresh checks immediately).

![Ghosthub workspace hosting a remote T3 Code thread over SSH alongside local and remote tmux, Herdr, Zellij, and Rex sessions](/docs/assets/guide-t3-code.png)

## Setup and keeping sessions alive

Ghosthub connects directly to each configured host's T3 Code server over
loopback (locally) or over Ghosthub's existing SSH connection (remotely). It
does not read T3 Code Desktop's encrypted remote host list — add any remote
machine you want to watch in **Settings → Hosts**.

How long a host's T3 Code server stays alive depends on how it was started:

| Setup | Survives quitting T3 Code Desktop? | Survives laptop offline / airplane? | Survives host reboot? |
| --- | --- | --- | --- |
| **T3 Desktop-managed** (default) | **No** — quitting T3 Desktop while online stops your local server and any remote SSH servers it launched as `managed`. | **Remote: yes** (detached under PID 1 with `systemd` lingering); local sleeps with your Mac. | **No** |
| **Background service** (`t3 service install`) | **Yes** — T3 Desktop reuses the service as `external` and never stops it on quit. | **Remote: yes** | **Yes** (`systemd` on Linux / `launchd` on macOS) |

To run Ghosthub with T3 Code standalone (without keeping T3 Code Desktop open,
and surviving reboots), install T3 Code's background service on each host you
want to keep always-on:

```sh
# On your Mac (or on a remote Linux host via its installed t3 binary)
t3 service install
```

On Linux hosts with systemd, `t3 service protect` also protects `t3 serve` from
memory pressure caused by heavy agents. Running `t3 service install` restarts
that host's `t3 serve` process, so run it between active turns.

The first time Ghosthub connects to a host's T3 Code server, it pairs
automatically using that host's `t3` CLI and stores an isolated per-host
browser session cookie with `0600` permissions in
`~/.ghosthub/t3-sessions.json`. Hosts without a running T3 Code server stay
silent.

Ghosthub keeps that saved login when a server is slow or answers with an error,
and tries again later. It pairs again only when the server rejects the login.

Ghosthub works with T3 Code servers that use orchestration protocol version 2.
It does not list threads from, or pair with, a server that reports another
version.

## Find, watch, and open threads

By default, Ghosthub keeps the sidebar uncluttered by showing only the T3
threads you explicitly watch. If you prefer to see every active thread per host
right in the sidebar, switch **Threads** to **Active & watched** in
**Settings → T3 Code** or **T3 Code Threads** in the sidebar's options menu
(**⋯**).
**Active & watched** lists unsettled, snoozed, working, and needs-input threads
under each online host alongside watched threads, while leaving settled history
out of the sidebar.

1. Click the **T3** button next to **Workspaces** in the sidebar header, press
   ++shift+cmd+t++, or run **Find T3 Thread…** from the Command Palette
   (++shift+cmd+p++). A small dot on the **T3** button signals that an
   unwatched thread on one of your hosts is actively working or waiting for
   input.
2. Before you type, the finder merges all reachable Ghosthub hosts into two
   groups: **Active & Needs Input** (threads currently working or waiting for
   approval), followed by **Recent** (recently opened watched threads plus
   recent active and settled threads, without bulk-imported history burying
   current work).
3. Start typing to search across all hosts. Titles, projects, branches, and
   host names filter immediately from each host's cached thread list; after a
   short pause, Ghosthub also queries each reachable T3 server's full-text
   search so you can find older settled threads or matches inside message text.
4. Press ++enter++ to open the selected thread in the current window and add it
   to the sidebar, or press ++cmd+enter++ to open it in a new Ghosthub window.

To start a brand-new thread on any host running T3 Code, click the host's **+**
menu and choose **New T3 Thread…**, click **+** in the T3 Thread Finder
(++shift+cmd+t++), or run **New T3 thread** from the Command Palette
(++shift+cmd+p++). Pick an existing T3 project on that host (or choose **Other
folder…** to register a folder path), enter an optional title, and Ghosthub
creates the thread, watches it in the sidebar, and opens it immediately.

The finder lists the same threads as T3 Code's own thread list. Forked threads
appear. Subagent, side-chat, and workflow-step threads do not.

![T3 Thread Finder popover searching active and recent threads across studio.local and gpu-01](/docs/assets/guide-t3-finder.png)

## Sidebar watchlist, switching, and closing

Every opened T3 thread becomes a persistent **t3** row under its host alongside
your terminal sessions.

- **Fast switching with reused web views:** Each Ghosthub window keeps one warm
  web view per host. Switching between two watched threads on the same host
  navigates inside T3's router without reloading the page, and switching to
  tmux and back re-attaches the same warm view immediately.
- **Follows T3 Code's own navigation:** If you move to another thread inside
  the T3 pane, for example from a fork to its parent thread, Ghosthub selects
  that thread and adds it to the sidebar, the same as opening it from the
  finder. **Close T3 Thread** then acts on the thread you see. Other T3 pages,
  such as settings, do not change the selected thread.
- **Immune to auto-settlement:** A watched thread stays in your sidebar even
  after T3 Code settles it, and survives Ghosthub restarts (saved in
  `~/.ghosthub/t3-watchlist.json` with `0600` permissions).
- **Offline resilience:** If a host disconnects or its T3 Code server stops,
  its watched rows remain visible and dimmed as **offline**. When your laptop
  comes back online and Ghosthub's SSH tunnel reconnects on a new local port,
  any open T3 thread view reloads onto the new tunnel automatically.
- **Detach vs. stop watching:** Pressing ++cmd+w++ detaches the active view
  (and closes the window or tab when no view is active) — it never removes a
  thread from your sidebar. To stop watching a thread without settling it, open
  its **⋯** menu or right-click and choose **Remove from Sidebar** (labeled
  **Unwatch** for active rows in **Active & watched** mode, since active
  threads remain listed until settled), or press ++shift+cmd+delete++ (**Close
  T3 Thread**) to close the active view and remove the watch together.
- **Settle from the sidebar:** Open a thread's **⋯** menu, right-click it, or
  run **Settle T3 thread** from the Command Palette (++shift+cmd+p++) to settle
  it directly in T3 Code and clear it from the sidebar. Settling is reversible:
  settled threads remain searchable and reopenable in the T3 Thread Finder
  (++shift+cmd+t++).
- **Removing a watch is non-destructive:** Choosing **Remove from Sidebar** or
  **Unwatch** never settles, archives, or deletes anything in T3 Code.

## Appearance settings

Remote T3 Code sessions connect over ephemeral loopback SSH tunnels whose local
port changes on reconnect. Because browser `localStorage` is scoped to
`host:port`, Ghosthub manages T3 Code's embedded appearance centrally and
applies it across every local and remote T3 web view automatically.

Open **Settings → T3 Code** to configure:

- **Color scheme:** Choose **Match Ghosthub** (default), **Follow System**,
  **Light**, or **Dark**.
- **Layout and typography:** By default, Ghosthub reads appearance settings
  (such as chat width, font sizes, diff layout, diff colors, and word wrap)
  from your Mac's `~/.t3/userdata/client-settings.json` when present, or falls
  back to T3 Code's defaults.
- **Custom overrides:** Turn on **Customize layout and typography** to set
  **Chat width** (`Comfortable`, `Wide`, or `Full`), **Interface font size**,
  **Code font size**, **Diff layout** (`Stacked` or `Split`), **Diff colors**
  (`Red / Green` or `Blue / Orange`), and **Wrap long lines** directly in
  Ghosthub.

Changes apply live to open T3 thread panes across all Ghosthub windows without
reloading the T3 app, and persist across SSH tunnel reconnects.

![Ghosthub T3 Code settings showing sidebar thread visibility, color scheme, chat width, font sizes, and diff options](/docs/assets/guide-t3-appearance.png)

## Keyboard shortcuts

When a T3 Code thread pane has keyboard focus, Ghosthub keeps ownership of its
app, window, tab, and navigation shortcuts so T3 Code does not steal them:

- **Ghosthub owns:** Toggle Sidebar (++cmd+b++ or your custom binding), Command
  Palette (++shift+cmd+p++), Find T3 Thread (++shift+cmd+t++), Close T3 Thread
  (++shift+cmd+delete++), New Window (++cmd+n++), New Tab (++cmd+t++), Close
  (++cmd+w++), Settings (++cmd+comma++), native tab switching (++shift+cmd+lbracket++,
  ++shift+cmd+rbracket++, ++cmd+1++–++cmd+9++), and sibling navigation.
- **T3 Code owns:** Standard text editing in the composer (++cmd+c++, ++cmd+v++,
  ++cmd+x++, ++cmd+a++, ++cmd+z++, ++shift+cmd+z++) and T3-native thread
  shortcuts that are not active Ghosthub actions (such as ++cmd+enter++ to send,
  ++cmd+d++ for the diff drawer, ++cmd+j++, ++cmd+k++, and ++cmd+f++).

If you rebind or unbind **Toggle Sidebar** or **Command Palette** in
**Settings → Keyboard**, Ghosthub releases the previous binding to T3 Code and
reserves your new binding automatically.

## View behavior and limits

- Each T3 thread pane hides T3 Code's left sidebar so the window shows only the
  thread timeline, composer, and right-hand metadata/PR card.
- External and pull-request links open in your default browser; non-web URL
  schemes are blocked.
- On macOS, attaching files from the composer opens a native file picker, and
  choosing **Download** on media, attachments, or files opens a native Save
  sheet defaulting to `~/Downloads`.
- Ghosthub never installs T3 Code, starts or stops a T3 server, deletes or
  archives threads, or changes T3 provider credentials or permissions.

## Windows and Linux

The in-development Windows and Linux app finds T3 Code servers on your
computer and on connected SSH hosts the same way as the Mac app. It pairs
with each server and lists threads under each host in the sidebar. WSL hosts
are not checked.

- Press ++ctrl+shift+t++, click **T3** in the sidebar header, or run **T3
  Thread Finder** from the Command Palette (++ctrl+shift+p++) to search
  threads on every host. Change the shortcut in
  [Settings → Keyboard](keyboard-shortcuts.md#windows-and-linux).
- Choose **New T3 Thread…** from a host's **+** menu, the finder's **+ New**
  button, or the Command Palette to start a thread in an existing T3 project
  or a folder path you enter.
- Open a thread row's **⋯** menu or right-click it to **Settle Thread** or
  remove it from the sidebar. **Settings → T3 Code** switches the sidebar
  between **Watched only** and **Active & watched**.

On **Windows**, select a local or SSH thread to open it inside Ghosthub.
Each host has its own WebView2 profile. Ghosthub finds T3 Code running on
Windows even if you use WSL for terminal sessions. The **Local** group's
**+** button starts a new thread on Windows.

On **Linux**, local threads open in your default browser, which pairs with
T3 Code separately. Choose an SSH thread to open it in a separate Ghosthub
window. Each window has its own cookie store and opens with your T3 appearance
settings. Press ++ctrl+r++ to reload or ++ctrl+w++ to close it. If the SSH
connection drops, click **Retry** beside the host and reopen the thread
from the sidebar after reconnecting.

SSH thread windows require Python 3, PyGObject, GTK 3 and WebKitGTK 4.1.
On Debian or Ubuntu, install `python3-gi`, `gir1.2-gtk-3.0` and
`gir1.2-webkit2-4.1`. Without them you can still find, watch, create and
settle threads. Links to other sites stay blocked in SSH thread windows.

![Ghosthub on Linux listing watched T3 Code threads with their status, and the T3 Thread Finder searching across hosts](/docs/assets/guide-rust-t3.png)
