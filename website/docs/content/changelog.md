---
description: User-facing changes in each Ghosthub release.
icon: lucide/history
---

# Changelog

User-facing changes to Ghosthub are listed here. Internal build, test, and
docs-only changes are left out. In-development Rust port changes are listed
under [Rust port (in development)](#rust-port-in-development) until Linux and
Windows packages ship.

## [Unreleased]

### Fixed

- If you rename a tmux session on another computer while its SSH connection is
  down, Ghosthub now shows the new name as soon as the terminal reconnects.
  Before, the old name could stay for up to 30 seconds.
- Large local files open faster when you click a file link in the terminal.
- When Ghosthub discards an embedded T3 Code page on macOS, such as when its
  server stops being available, its host is removed, or its workspace window
  closes, it now holds the page's local port until the page unloads, so another
  program on your Mac can't take the port and receive your sign-in cookie.
- When the worktree you are viewing on macOS is removed outside Ghosthub, for
  example by an agent, the window now shows its project. Before, it opened
  another worktree of the project and sent it your next keys.
- Scrolling or resizing the macOS sidebar while a worktree's **Changes** panel
  is open no longer makes the list resize itself over and over, which could
  crash Ghosthub.
- Removing a worktree on macOS now stops if its tmux session starts while the
  removal runs, for example when an agent or another window opens it. Before,
  the session's files could be deleted under it. When kwt refuses a removal, the
  message now gives its reason.
- When a tmux session ends on macOS, its window no longer restores an earlier
  saved session that had the same name. Those stay in the sidebar for you to
  restore.
- If the SSH connection drops while you kill a tmux session on macOS, an open
  window no longer starts that session again from its saved copy.
- The macOS Command Palette, the T3 Code thread finder, and the **New T3
  Thread** sheet keep the item you chose when their lists refresh. If it is
  gone, **Return** does nothing. Before, it could open another session or
  thread, or create a thread in another project.
- When the focused pane of a Herdr desktop tab closes on macOS, the keyboard no
  longer moves to another pane while you type. Click the pane you want next. A
  pane that only restarts keeps the keyboard.
- When a next, previous, or numbered session shortcut on macOS chooses a Herdr
  or Rex session that has ended, Ghosthub now says so. Before, the keyboard went
  back to the previous session without a message.
- If you switch tmux panes on macOS while a pasted image uploads, Ghosthub no
  longer types the image's path into the pane you switched to. It asks you to
  paste again.

### Removed

- macOS nightly builds are discontinued. If you run one, install the latest
  stable release from [ghosthub.ai](https://ghosthub.ai) to keep getting updates.

## [0.16.0] - 2026-12-23

### Added

- Copy previewed images to the clipboard directly from Quick Look preview
  windows with **Command-C**, **Edit → Copy**, or the **Copy Image** title bar
  button. The copied PNG and TIFF data stays on the clipboard after closing the
  preview window.
- Worktrees imported from a GitHub pull request on macOS now have **Open Pull
  Request in Browser** in their sidebar menu. For worktrees imported with an
  earlier version, import the same pull request again to add the link.

### Fixed

- Embedded T3 Code threads on macOS now open a native Save sheet when you
  download media, attachments, or files via **Download** (supporting both blob
  and same-origin HTTP downloads and safely replacing existing files).
- Unfocused terminal panes on macOS, such as the second pane in a Rex split
  window, no longer occasionally stay blank on first open until clicked or
  focused.
- Embedded T3 Code threads on macOS now open the native file picker when you
  click the composer file attachment button or any same-origin file input.

## [0.15.0] - 2026-12-06

First-class Rex sessions with window tabs and live agent badges, local and
remote T3 Code threads in native macOS windows, Command-click file previews
across local and remote hosts, flat top-level Projects in the sidebar,
untrusted `.kwt.toml` indicators, foreign agent-hook preservation, smoother
sidebar scrolling, and wake and tmux 3.4/3.5 reliability fixes.

### Added

- Rex is now a full first-class session backend on macOS (local and SSH hosts):
  each Rex session appears as one sidebar row with a window tab strip inside the
  open view, plus **New Rex Window** (including on empty sessions), **Next Rex
  Window** and **Previous Rex Window** shortcuts, **Rename Window…**, **Close
  Window…**, **Rename Session…**, and confirmed **Kill Session…** across open
  Ghosthub windows.
- Rex sessions now show live **Approval**, **Input**, **Done**, and **Working**
  agent badges in the sidebar and native window tabs, reading both native OSC
  7501 Program Status reports and kwt agent hooks and ranking Rex sessions
  alongside tmux in **Needs Attention** sort.
- **T3 Code threads (macOS, experimental):** Watch local and remote T3 Code
  threads side by side across your Mac and SSH hosts in separate native
  Ghosthub windows. Open the cross-host T3 Thread Finder from the **T3**
  sidebar button (`Cmd-Shift-T`) or the Command Palette to search active,
  recent, and settled threads by title or message text, and open threads in the
  current window (`Return`) or a new window (`Cmd-Return`). See
  [T3 Code](t3-code.md).
- **T3 Code sidebar and thread actions (macOS):** Switch between **Watched
  only** and **Active & watched** (listing unsettled, snoozed, working, and
  needs-input threads per host without settled history) in **Settings → T3
  Code** or **T3 Code Threads** in the sidebar options menu. Create new threads
  on hosts running T3 Code from the host **+** menu, T3 Thread Finder, or
  Command Palette; settle threads directly from the sidebar `⋯` / context menu
  or Command Palette; and unwatch or remove rows without settling
  (`Cmd-Shift-Delete`).
- **T3 Code settings and appearance (macOS):** Configure thread visibility,
  color scheme, chat width, font sizes, diff layout, diff colors, and word wrap
  across local and SSH-forwarded T3 views in the dedicated **Settings → T3
  Code** pane.
- Command-click a file path or `file:` link in any session to preview it in a
  Ghosthub window. Ghosthub reads the file from the host where the session
  runs, so images and PDFs on remote hosts show without a browser or `scp`.
  In tmux, relative paths such as `out/plot.png` use the folder of the pane
  you clicked, including in split windows. Herdr, Zellij, and Rex sessions
  need a full path.
- An orange shield marks a project or directory whose `.kwt.toml` kwt
  ignored because the file is untrusted or unsafe. For an untrusted file, the
  shield's popover gives a copyable `kwt config trust` command for that host.

### Changed

- Agent hook setup now leaves hooks managed by other tools (such as Skillshare
  or dotfiles) untouched, shows who manages them in **Settings → Agents** and
  **Settings → Hosts**, and offers **Replace Hooks** per host to take them over
  explicitly. Existing SSH hosts whose hooks were installed by an earlier
  Ghosthub release show **Previous Ghosthub version** and need one click of
  **Replace Hooks** to record ownership going forward.
- **Projects** in the sidebar now lists every registered project and directory
  at the top level instead of nesting them under a registered parent folder.
  Expanding a folder shows its unregistered child folders. To bring back the
  nested layout, turn on **Group Projects by Folder** in the sidebar options
  menu or **Settings → Sidebar**.
- Links in remote sessions open on your Mac only when they are `http`, `https`,
  or `mailto`. A remote program can no longer open other URL types, such as
  app links, on your Mac.

### Fixed

- One unreadable or permission-stalled worktree (such as a checkout blocked on a
  macOS permission prompt) no longer holds the kwt worktree lock or breaks
  worktree inventory for healthy siblings, and timed-out or canceled worktree
  lock waits now report the holding process PID and command.
- Scrolling a sidebar with many sessions no longer stutters: scrolling and
  moving the pointer over rows now rebuild only the rows they touch instead of
  the whole sidebar, and rows attach drag-to-reorder drop targets only while
  you drag a session or worktree.
- **Restore and Continue**, and **Continue interrupted agents after a
  restart**, no longer restart a Claude Code turn you stopped with Esc.
- Command-click now opens links when the program in the terminal doesn't track
  the mouse, such as a tmux session with its `mouse` option off. Before, it
  worked only while a program reported mouse events.
- A remote host no longer shows "Connected, but Inventory Failed" right after
  your Mac wakes. Ghosthub now reconnects when the host's shared SSH
  connection died during sleep. A host that was working keeps its sidebar rows
  and retries for about 20 seconds before it shows a warning.
- A directory workspace with a `.kwt.toml` you haven't trusted in kwt now
  opens, on your Mac and on SSH hosts. kwt ignores the untrusted file, as it
  already did for worktrees. Previously, kwt waited for a trust answer in a
  terminal Ghosthub had not shown yet, so the workspace stayed on "Opening…"
  and then reported "Unable to attach".
- A new `~/.config/ghosthub/ghostty.conf` now sets `term`, `cursor-style`,
  `mouse-hide-while-typing`, `copy-on-select`, and `shell-integration` once,
  inside Ghosthub's managed block, instead of also repeating them above it.
  Existing files keep their settings as written.
- **Split Right**, **Split Down**, Find, and window sizing in tmux sessions no
  longer crash tmux 3.4 or 3.5 servers, such as the tmux on Ubuntu 24.04.
  Before, if another program connected to tmux while Ghosthub checked which
  client to act on, the tmux server could crash and end every session on that
  host.

## [0.14.0] - 2026-11-30

One labeled session list per host, automatic tmux reboot restore with agent
resume, welcome setup with automatic agent hooks, experimental Rex windows and
Herdr desktop split tabs, sidebar folder browsing, and per-host SSH agent
forwarding.

### Added

- Every standalone session on a host now appears in one single-line list labeled
  **tmux**, **zellij**, **herdr**, **herdr tui**, or **rex**, followed by a
  compact **Projects** group. Each host row has one **+** menu and each session
  row has a **⋯** menu on hover or selection. Use the sidebar options menu (or
  the new **Settings → Sidebar** pane with a live preview) to sort by
  **Manual**, **Name**, **Backend**, or **Needs Attention**, choose **Chip**,
  **Text**, or **Dot** labels, and switch between **Regular** and **Compact**
  row height.
- A welcome sheet on first launch helps you add SSH hosts and set up agent
  hooks. Reopen it anytime with **Show Welcome** in the Command Palette.
- Ghosthub can install and update agent hooks on your Mac and every macOS and
  Linux SSH host automatically. Turn on **Install and update agent hooks
  automatically** in **Settings → Agents**, where an **Agent Hooks** list shows
  every host's hooks and offers **Install on All Hosts**.
- Bring tmux sessions back after a reboot. Sessions kwt saved before a host
  restarted appear as dimmed **saved** rows; click one to rebuild its windows
  and panes and resume the Claude Code, Codex, and Antigravity CLI (`agy`)
  conversations inside it (with Claude Code and Codex resuming on the model they
  last used), or restore all of them from the host's **+** menu. An open window
  whose host reboots restores its session and reattaches automatically once the
  host comes back.
- Agents a reboot stopped mid-turn can carry on by themselves. Turn on
  **Continue interrupted agents after a restart** in **Settings → Agents** or on
  the welcome sheet so restored Claude Code and Codex agents get a prompt to
  check their work and continue. Saved rows with interrupted agents are labeled
  **interrupted**, and **Restore and Continue** in a row's **⋯** menu continues
  them once. Worktree and directory sessions do not continue automatically. See
  [Restore sessions after a reboot](sessions.md#restore-sessions-after-a-reboot).
- Experimental: open windows from a running
  [Rex](https://www.superlogical.com/rex/docs) server on your Mac or an SSH
  host, complete with their tiled and floating split panes. Split, resize,
  focus, zoom, close, drag headers to move or swap, float, and minimize panes
  while Rex keeps the layout in sync both ways. Closing a window in Ghosthub
  leaves its panes running in Rex. Start a Rex session from the host's **+**
  menu, or a new window in the shown session from the Command Palette.
- Experimental: Herdr desktop tabs open with their split panes side by side as
  one **herdr** row per tab and follow layout changes made in Herdr desktop in
  real time. Focus and zoom panes in Ghosthub while Herdr desktop keeps control
  of the layout.
- Browse folders and register child projects or plain directories from the
  sidebar on your Mac and on macOS and Linux SSH hosts. Add a plain directory
  from **Add Project** (**Directory**), expand projects or directories to see
  nested registrations without scanning the filesystem, choose **Show
  Unregistered Folders** from a folder's **…** menu to discover and register
  child folders explicitly, or choose **Remove Directory…** to unregister a
  directory while keeping its files, nested registrations, and running sessions.
- Configure **Agent forwarding** (**SSH configuration**, **On**, or **Off**) per
  saved host in **Settings → Hosts** without editing `~/.ssh/config`.
- Expand `~` and `~/...` to the target host's home directory when adding or
  locating a project on your Mac or an SSH host.

### Changed

- Saved per-backend session drag order resets once for the unified session list;
  drag rows across backends in **Manual** sort to set a new order.
- A window that Ghosthub 0.13 saved with a Herdr desktop terminal open reopens
  without that terminal; click it again in the sidebar to reattach.

### Fixed

- After losing your network or Tailscale connection, SSH sessions keep
  reconnecting until the host is reachable again. Previously, many views
  stopped on **Unable to attach** with "kwt SSH resolution failed with status
  -124" and stayed stuck until you clicked **Retry**.
- Click a host's name in the sidebar to collapse or expand it without detaching
  the open session.
- Busy remote SSH hosts with several open terminals no longer fail with
  **Connected, but Inventory Failed** (`Session open refused by peer`); Ghosthub
  now reserves SSH session capacity for inventory and session commands.
- exe.dev accounts and VMs no longer request SSH compression, fixing connection
  failures on Macs whose OpenSSH client was built without compression support.
- Opening a session now pauses keyboard input to the current tmux or Zellij view
  while Ghosthub checks the target session, preventing stray keystrokes from
  reaching the previous shell.
- Ghosthub keyboard shortcuts now fire once instead of also passing through to
  the terminal, fixing double splits from **Split Right** (`Cmd-D`) and **Split
  Down** (`Cmd-Shift-D`).
- When a Herdr desktop terminal's program exits, Ghosthub closes its view
  automatically instead of showing **Reconnect** until you click it.
- Saving terminal preferences no longer adds extra blank lines to
  `~/.config/ghosthub/ghostty.conf`.
- **Settings → Hosts** now loads **Agent Hooks** and **Projects** as soon as you
  select a saved macOS or Linux SSH host, without requiring **Test Connection**
  first.
- New Zellij sessions on your Mac now start from your login shell so they pick
  up programs added to `PATH` in `~/.zprofile`, such as Homebrew tools.
  Already-running Zellij sessions keep their old `PATH` until recreated.
- The local Mac's sidebar row now uses your Mac's Sharing name instead of
  `/etc/hosts`, so loopback aliases for port-forwarded VMs no longer rename it.
- Restored Codex and Antigravity CLI (`agy`) conversations now stay saved across
  a second reboot.
- Opening worktrees no longer hangs on untrusted `.kwt.toml` prompts, worktree
  listing and opening run faster in repositories with many worktrees or live
  tmux sessions, and slow `kwt open` calls now wait up to 60 seconds before
  showing **Unable to attach** with **Retry**.
- Opening a new native tab (`Cmd-T`) in a resized window now fills the window
  right beneath the tab bar instead of leaving blank space at the top and right
  edges.

## [0.13.1] - 2026-11-10

Ghosthub now finds tmux on Macs and Linux hosts where only `~/.zshrc` puts
Homebrew or another package manager on `PATH`.

### Fixed

- Ghosthub now finds tmux, kwt, Herdr, and Zellij installed with Homebrew,
  MacPorts, Linuxbrew, or Nix even when only `~/.zshrc` adds them to `PATH`.
  Remote Macs no longer report tmux as missing when it works in a normal SSH
  session.

## [0.13.0] - 2026-11-08

See when coding agents need your attention, open terminals from the Herdr
desktop app, and attach straight to Zellij 0.45 sessions.

### Added

- Open terminals from the newer Herdr desktop app in Ghosthub on macOS, locally
  or over SSH. They appear by desktop space and tab name under **Herdr
  Terminals**, separate from **Herdr TUI Sessions**. Closing the view leaves
  your program running; desktop spaces, tabs, and terminal lifecycle stay in
  Herdr.
- See what coding agents in your tmux sessions are doing. A sidebar badge shows
  **Approval**, **Input**, **Done**, or **Working**, and the native tab shows
  when its session needs you. Install the hooks per host under **Settings →
  Hosts → Agent Hooks**.

### Changed

- Ghosthub is now licensed under Apache 2.0. Contributions use the same license
  with no contributor license agreement. Third-party components keep their own
  licenses.

### Fixed

- On macOS, clicking an existing Zellij 0.45 session attaches straight to it
  instead of opening Zellij's session picker. This works for both local and SSH
  hosts.
- Closing a view while its program is still printing output, such as a Herdr
  session, no longer freezes Ghosthub.

## [0.12.0] - 2026-10-30

Flag worktrees to come back to, rename running tmux sessions, and pick up
sessions started outside Ghosthub.

### Added

- Mark worktrees with **Flag Worktree** in the sidebar menu. Flags appear across
  windows and survive restarts even when a host is offline. They are manual
  reminders stored on your Mac.
- Rename standalone tmux sessions from the sidebar menu or Command Palette.
  Open views follow the new name without stopping running programs. Worktree and
  directory sessions keep the names assigned by kwt.

### Changed

- Ghosthub now embeds libghostty 1.4.0, built with Zig 0.17.0. Your config stays
  at `~/.config/ghosthub/ghostty.conf`, and you do not need Ghostty.app or Zig
  installed.

### Fixed

- Cut redraw work for open tmux sessions, especially over SSH, by reusing
  terminal views instead of rebuilding launch commands.
- Herdr and Zellij sessions started outside Ghosthub now show up in the sidebar
  within about 30 seconds while Ghosthub is active and the host is connected,
  instead of waiting for a restart or reconnect.

## [0.11.3] - 2026-10-23

### Fixed

- The bundled kwt helper now rejects certificates from the compromised eMudhra
  intermediate CAs when talking to GitHub, such as during pull-request imports.
  This applies both locally and to the managed copies Ghosthub updates on remote
  hosts.
- With Git 2.56 or newer, Ghosthub can again list and remove a worktree whose
  Git link is broken instead of stopping with a Git error.
- Retrying after canceling worktree creation on a new branch now works instead
  of reusing the half-built checkout left behind.

## [0.11.2] - 2026-10-15

### Fixed

- Worktree sessions now reconnect cleanly after you switch branches inside the
  checkout.
- Stray or incomplete Git worktree entries no longer block workspace actions for
  the whole repository.

## [0.11.1] - 2026-10-07

### Fixed

- Bare Git repositories now list their linked worktrees without a Workspace
  Inventory Issue and no longer require a main checkout.

## [0.11.0] - 2026-09-20

Reorder hosts, locate moved project folders, paste clipboard images locally, and
see standalone sessions on kwt's tmux server.

### Added

- Drag host headers in the sidebar or reorder Local Mac and SSH hosts in
  **Settings → Hosts**. Both views share the same saved order across windows and
  launches.
- Recover moved project folders without removing the project. Ghosthub checks
  known repository locations once, then offers **Locate Folder…** while your
  other projects and sessions stay usable.
- Paste a Mac clipboard image into a local tmux session with **Command-V**, just
  like remote macOS and Linux sessions. Ghosthub saves a PNG on that host and
  pastes its path; if the clipboard also has text, text wins.
- Finish Tailscale SSH browser checks directly from Ghosthub's login sheet so
  the pending connection continues automatically after approval.

### Changed

- SSH compression is now on by default. Toggle **SSH compression** per host in
  **Settings → Hosts**; saving detaches open views on that host while remote
  sessions keep running and pick up the new setting when reopened.
- Large sidebars do less work when previews are off, changed-file panels refresh
  independently, and unused background resource polling is gone.

### Fixed

- Registered directory workspaces no longer get stuck in an endless loading
  state.
- Standalone tmux sessions on kwt's server now appear under **Tmux Sessions**,
  including sessions started with `kwt tmux run`. Ghosthub checks the default
  and kwt servers without scanning arbitrary named servers.
- The macOS app now uses kwt's socket directory even when your shell sets
  `TMUX_TMPDIR`. If kwt discovery fails, default-server sessions still refresh
  while cached kwt rows stay visible.

## [0.10.2] - 2026-09-10

Keep each window's sidebar state independent, cut redraw work when switching
back to Ghosthub, and keep terminal contents visible in Mission Control.

### Fixed

- Expanding or collapsing sidebar groups now affects only that window or tab,
  while inventory, ordering, and settings stay shared.
- Sidebar refreshes skip unchanged host data, switching back to Ghosthub avoids
  extra redraws, and live previews resume after the window is active instead of
  rendering during activation.
- Mission Control keeps showing the last terminal frame when a window is hidden
  or inactive.
- Nightly update notes keep a space between each Git commit hash and its
  summary.

## [0.10.1] - 2026-09-07

Show the right dialog for new SSH host keys, surface OpenSSH failure reasons,
support `.bare/` repositories, and preserve merge conflicts on imported pull
requests.

### Added

- Register repositories laid out as a `.bare/` directory with sibling worktrees;
  new worktrees keep that same layout.

### Fixed

- New SSH hosts now open the host-key review sheet instead of asking for a
  password when OpenSSH sends its confirmation prompt without a hint.
- Failed SSH connections show OpenSSH's explanation and exit status so login
  errors like `Permission denied (publickey)` are clear after trusting a host.
- Imported pull-request worktrees keep both sides of text conflicts when a later
  merge hits a conflict.

### Upgrade notes

- Pull-request imports require Git 2.42.0 or newer on macOS and Linux, or Git
  for Windows 2.53.0.windows.3 or newer, on the host that holds the project.
- Restart any separately running kwt processes after upgrading before running
  `kwt doctor --fix` to clear old worktree-creation locks.

## [0.10.0] - 2026-09-07

Search terminal scrollback, inspect changed files in the sidebar, paste images
into remote tmux sessions, and run Ghosthub on macOS 15 (Sequoia).

### Added

- Search the active terminal with **Command-F** (**Command-G** for older
  matches, **Shift-Command-G** for newer ones). Works in standalone terminals
  and local or remote tmux 3.4+ panes, including scrollback. Herdr, Zellij, and
  Windows psmux are not supported yet.
- Expand any worktree in the sidebar to see staged, modified, and untracked
  files without opening its session.
- Paste a Mac clipboard image into a remote tmux session with **Command-V**.
  Ghosthub uploads a PNG to the remote host and pastes its path; if the
  clipboard also contains text, text wins.
- Turn on **Always Live** previews to connect to and preview discovered tmux
  sessions on macOS and Linux hosts automatically. Requires tmux 3.4+ and uses
  more CPU, memory, and SSH connections.
- Rename any window or tab with **Window → Rename Window…** or by clicking its
  title. The custom name survives relaunches without renaming the underlying
  session.
- Open all visible worktrees in a project at once with **Open All Worktrees as
  Tabs** in the project's context menu.
- Enable translucent windows with `background-opacity` and `background-blur` in
  `ghostty.conf`. Fullscreen windows and macOS Increase Contrast stay opaque.

### Changed

- Ghosthub now runs on Apple Silicon Macs with **macOS 15 (Sequoia) or newer**.
- SSH host-key reviews and login prompts appear in native sheets naming the host
  or jump host asking. Windows share connections while needed and close idle
  ones after the last view leaves.
- Worktrees and registered directories now live on kwt's dedicated tmux server
  (`tmux -L kwt list-sessions`), while imported pull requests keep separate
  protected sessions.
- Worktrees and tmux sessions started outside Ghosthub appear across all windows
  as shared inventory refreshes.
- Tailscale host import starts with every peer unchecked so you pick only the
  hosts you want.
- Removing a dirty worktree requires reviewing and confirming that uncommitted
  changes will be discarded; the Git branch stays intact.

### Fixed

- **Check for Updates…** replaces a queued update when a newer release is found,
  and nightly update dialogs include the date and build number.
- Updates save and restore normal window positions and sizes, moving windows
  onto an active display if a monitor was unplugged (macOS still controls
  Spaces, fullscreen windows, and tab groups).
- **Command-W** closes only the active view while other opened sessions stay
  connected; **Shift-Command-W** closes the whole window.
- Brief SSH drops reconnect automatically without extra password prompts,
  temporary inventory errors retry, and background helper updates no longer
  interrupt session recovery.
- Hidden tmux clients and sidebar previews no longer shrink shared tmux windows.
- Copying terminal output no longer deadlocks input.
- Programs inside Ghosthub can now request macOS permissions for Photos, camera,
  microphone, and other protected resources.
- Fixed terminal memory and lifetime bugs that could cause leaks or crashes.
- Switching windows avoids unnecessary sidebar rebuilds, dragging the titlebar
  no longer opens Rename by accident, and translucent windows keep the
  configured titlebar opacity.
- Settings headings and the Hosts selector stay pinned while details scroll.

## [0.9.0] - 2026-08-15

Preview tmux sessions in the sidebar, jump to tabs with numbered shortcuts, and
enjoy cleaner worktree titles and light-mode contrast.

### Added

- Preview tmux sessions you have opened in the sidebar: **Efficient** shows a
  still snapshot and **Live** refreshes up to four inactive previews across the
  app. Previews start off by default, stay tied to the right session across
  reconnects, and reuse existing connections.
- Show how many tmux windows are open on each worktree row, falling back to the
  running or agent icon when no count is available.
- Switch native tabs with **Command-1** through **Command-8**, or **Command-9**
  for the last tab (custom Ghosthub shortcuts still take priority).

### Changed

- Native tabs and titlebars now show readable project and worktree names, and
  new worktree sessions get shorter names with a unique suffix.
- Mouse-wheel scrolling enters and scrolls tmux copy mode on macOS and Linux
  hosts by enabling tmux mouse mode while keeping tmux's mouse bindings in
  charge.
- Added a subtle local contrast floor so terminal text stays readable on light
  tmux backgrounds without changing colors for other clients; an explicit
  `minimum-contrast` setting still wins.

### Fixed

- Built-in Ghostty color schemes like `theme = Catppuccin Macchiato` now work
  out of the box, alongside bundled shell integration and terminal definitions.
- Keyboard shortcuts no longer risk crashing with multiple windows open, and
  session navigation follows the active window.
- Quitting no longer freezes Ghosthub while showing the confirmation prompt.
- Remote tmux, Herdr, and Zellij sessions resume reconnecting once a display is
  available after waking with the lid closed.
- **Command-click** reliably opens highlighted terminal links, including after
  moving or dragging the pointer.

## [0.8.2] - 2026-08-11

### Fixed

- **Command-B** and **Command-Shift-P** keep working after switching windows or
  closing dialogs, act once per press, and no longer hit a window behind an open
  dialog.

## [0.8.1] - 2026-08-11

### Fixed

- **Command-B** toggles the sidebar once instead of briefly closing and
  reopening it.
- Switching between Ghosthub windows is faster, especially with several windows
  open.

## [0.8.0] - 2026-08-11

Manage Zellij sessions alongside tmux and Herdr, unregister projects without
touching files on disk, and filter exe.dev VMs by tag.

### Added

- Create, attach to, and kill active Zellij sessions on your Mac and remote
  macOS and Linux hosts, with automatic reconnect after SSH drops. Killing
  requires confirmation; resurrecting exited sessions and managing panes stay in
  Zellij.
- Unregister a project from Ghosthub without deleting its repository, worktrees,
  or tmux sessions, even if the folder is already missing.
- Filter exe.dev VMs by tag so large accounts list only the machines you use.

### Changed

- Press **Control-Tab** and **Control-Shift-Tab** to cycle through visible
  worktrees or sessions in the same group, customizable in Keyboard Settings or
  `config.toml`.

### Fixed

- Returning to Ghosthub stays responsive even with many hosts and workspaces.
- Zellij reconnect stops if the host, SSH settings, or session changes instead
  of reconnecting with stale details.

## [0.7.0] - 2026-08-09

Manage Herdr sessions and exe.dev VMs alongside tmux, and keep tmux sessions
connected as you switch between them.

### Added

- Create, attach to, restart, stop, and delete Herdr sessions on your Mac and
  remote macOS and Linux hosts, with running and stopped sessions listed in the
  sidebar.
- Discover running exe.dev VMs as SSH hosts automatically.
- Save a command as a launch profile for new tmux sessions on macOS and Linux
  SSH hosts, including commands that need an interactive terminal.
- Split the active tmux or Herdr 0.8+ pane right with **Command-D** or down with
  **Command-Shift-D**.
- Spot tmux sessions with new output via a sidebar activity dot after opening
  them during the current launch.
- Published searchable user guides at [ghosthub.ai/docs](https://ghosthub.ai/docs/),
  with matching Markdown pages for agents.

### Changed

- Tmux sessions stay connected while you switch between them in the same window,
  and remote sessions reconnect automatically after brief SSH drops.
- Registered kwt directories appear alongside project worktrees, worktrees show
  whether their session is live, and duplicate rows are hidden from **Tmux
  Sessions** by default.
- Remote macOS and Linux hosts receive the matching kwt helper automatically;
  Windows helper installation remains manual until the executables are signed.
- Ghosthub can now be installed via Homebrew or by downloading the notarized
  DMG.

### Fixed

- Worktree removal stops if Ghosthub cannot verify what it is about to delete,
  and restores the right view if removal fails or the worktree moves mid-action.
- Showing or hiding the sidebar resizes the terminal smoothly.

## [0.6.0] - 2026-08-04

Handle SSH host keys and logins directly inside Ghosthub and drag sessions into
your preferred order.

### Added

- Review new SSH host keys and answer password or challenge prompts inside
  Ghosthub, with the host and fingerprint shown clearly. Answers stay in memory
  for the current run and work through supported SSH jump hosts.

### Changed

- Drag worktrees within a project or tmux sessions within a host to reorder
  them; the order survives restarts and drives keyboard navigation and the
  Command Palette.
- Imported Tailscale hosts keep their full MagicDNS names and use your SSH
  config username (or your Mac username if none is set).
- Resizing the sidebar keeps the active host and session title visible.
- Font picker lists fixed-width fonts and preserves your saved choice even when
  a font is temporarily unavailable.

### Fixed

- Launching Ghosthub opens a window even when macOS has no saved windows.
- Remote connections respect custom SSH ports and reuse authenticated
  connections; a normal tmux detach is no longer reported as a login or
  connection failure.

## [0.5.3] - 2026-08-02

### Changed

- No user-facing changes; published to verify that updating from 0.5.2 reopens
  the same windows and tmux sessions cleanly.

## [0.5.2] - 2026-08-02

### Fixed

- Updating now reopens your windows with their previous sidebar selections,
  sizes, positions, tabs, and tmux sessions instead of creating blank,
  duplicate, swapped, or missing windows.

## [0.5.1] - 2026-08-02

### Fixed

- Installing an update no longer crashes when macOS is slow to restore saved
  windows; Ghosthub waits for the original window and tmux session instead of
  opening a blank one.
- **Command-B** and the titlebar sidebar button affect only the focused window.

## [0.5.0] - 2026-08-02

Hide noisy tmux sessions, apply a theme to the current session, and restore your
windows after updates.

### Added

- Hide standalone tmux sessions with case-sensitive wildcard patterns in
  **Settings → Worktrees**.
- Apply your theme to a single session with **Apply Theme to Current Session**
  without changing other shared sessions automatically.
- Turn off quit confirmation in Terminal Settings.

### Changed

- You can close the last window and open a new one without relaunching Ghosthub.
- After an update, Ghosthub reopens confirmed windows and tmux sessions and
  reconnects once offline SSH hosts come back.
- **Follow ghostty.conf** uses your light or dark terminal colors for the tmux
  theme.

### Fixed

- Remote tmux sessions load your normal login-shell environment and SSH auth
  settings, and remote tmux copy mode can copy to the Mac clipboard via OSC 52.
- Pull-request imports work over HTTPS using the host's Git credentials, and
  removing an already-deleted worktree still stops its running tmux session.
- Tailscale host discovery works in packaged builds.
- Large sidebars and terminal resizing no longer stall layout.
- Config error banners clear after a successful reload, and cursors stop
  blinking in background windows.

## [0.4.0] - 2026-07-30

Create worktrees from existing branches, remove worktrees from the sidebar, and
try experimental Windows hosts.

### Added

- Create a worktree from an existing local or remote branch, with same-named
  branches labeled by remote.
- Remove linked worktrees after confirmation, stopping the matching tmux session
  and deleting the checkout through kwt while keeping the Git branch.
- Connect to experimental Windows hosts over SSH, open psmux sessions, and
  install the matching Windows kwt helper.

### Changed

- Project and worktree nesting is clearer, and primary checkouts open even when
  they sit outside kwt's default worktree folder.
- Hovering over a standalone tmux session reveals its kill control, while
  worktrees separate killing the session from removing files.
- Themes apply to new sessions created from Ghosthub while existing sessions
  keep their own colors unless **Apply theme to shared tmux sessions** is on.
- Development builds show their nearest release, commit, and dirty state in
  About.

### Fixed

- Detaching from tmux no longer marks the session as ended; if a standalone
  session actually exits, Ghosthub offers to reopen it by name.
- Config reload errors clear once a reload succeeds.
- Creating or removing worktrees stays in sync across windows so stale rows do
  not reappear.

## [0.3.0] - 2026-07-28

Open native tabs, import GitHub pull requests as worktrees, and register
projects on local or remote hosts.

### Added

- Open native macOS tabs with **Command-T** or separate windows with
  **Command-N**.
- Browse open GitHub pull requests and import them as worktrees through kwt.
- Install the matching kwt helper on Intel or ARM macOS and Linux hosts after
  confirmation.
- Register a local or remote repository with **Add Project** without scanning
  the machine or installing kwt by hand.
- End sessions deliberately with a confirmed **Kill Session** action in menus or
  the Command Palette.
- Added anonymous daily usage reporting, which can be turned off in Settings.

### Changed

- Clicking a worktree opens it even when its tmux session is stopped, starting
  or repairing the session automatically.
- Added connection testing during host setup and clearer errors when a host has
  no projects or sessions.
- Improved tool discovery on remote hosts using shells such as fish.

## [0.2.1] - 2026-07-23

### Added

- Terminal config changes reload automatically, with **Reload Configuration**
  available for manual reloads and error checks.

### Changed

- Fixed pasting in tmux sessions.
- Tmux status and message bars match Ghosthub's terminal colors.
- Made project actions easier to find and improved window sizing, detach, and
  quit behavior.

## [0.2.0] - 2026-07-23

### Added

- Install signed updates inside Ghosthub or check manually with **Check for
  Updates…**.

## [0.1.1] - 2026-07-22

### Changed

- An unreachable remote host no longer blocks local sessions or other already
  discovered hosts.
- Improved layout on smaller windows and showed clearer license details.

## [0.1.0] - 2026-07-22

### Added

- First release: manage local and remote tmux sessions in a native Mac app,
  reconnect automatically after dropped connections, and work with kwt projects
  and worktrees.

## Rust port (in development)

These changes apply to the in-development Linux and Windows Rust port (built
from source; not yet packaged as public releases).

### Added

- Redesigned the Command Palette, floating menus, and modal dialogs in the
  Linux and Windows Rust app around shared surfaces and a real single-line text
  input with native IME composition, shaped selection, word navigation, pointer
  drag selection, horizontal scrolling, and a drawn accent caret across Search,
  Find, session and Rex rename, New Session, Add Project, New Worktree, masked
  SSH prompts, T3 Thread Finder, New T3 Thread, and Settings fields (removing
  all fake Unicode bar carets). The Command Palette now groups **Sessions**
  and **Commands** with icons, live configured shortcut keycaps, duplicate
  host/backend disambiguation, and an **Open / Close** keyboard hint footer.
- Redesigned the Linux and Windows main window: the title bar now shows the
  active session and host alongside a **Search** trigger with your live
  Command Palette shortcut (collapsing gracefully in narrow windows) and
  tooltips on window controls including a maximized **Restore** icon; the
  sidebar defaults to quiet gray backend names (preserving explicit **Chip**
  and **Dot** settings and **Compact** density), swaps the trailing backend
  label for the row action menu on hover without shifting session names or
  status pills, strengthens host headers and worktree alignment, and adds an
  **Add host** footer; the terminal and Rex views sit inside a rounded framed
  canvas with terminal-colored padding and unified pointer/grid geometry; and
  empty host states offer **New Session**, **Search Sessions**, **Connect**,
  **Retry**, or **Add Host** actions.
- The Rust app now confirms before quitting (`Ctrl+Q`, Command Palette) or
  closing the last window (such as window-manager close shortcuts or the close
  button) while keeping secondary windows quick to close. Toggle **Confirm
  before quitting Ghosthub** under **Settings → Terminal → Quit Behavior**
  (enabled by default).
- Ctrl-click OSC 8 links in the Rust app now enforce the shared link policy per
  session host: remote SSH and WSL sessions open only `http`, `https`, and
  `mailto` externally, and `file:` links never open local files from another
  host. File links fetch read-only from the session's host (over the existing
  SSH lease, local Linux, or the pinned WSL distro namespace) into a private
  `0700` folder deleted on close, and open in a native GPUI preview window for
  images (with **Copy Image** / `Ctrl+C`), multi-page PDFs, and UTF-8 text.
- Complete the remaining Rust Settings panes with live configuration and
  persistence: **Settings → Agents** now shows multi-host agent hook status,
  **Install and update agent hooks automatically**, and **Install on Connected
  Hosts** alongside **Continue interrupted agents after a restart**;
  **Settings → Integrations** configures `exe.dev` accounts with tag filters
  and explicit **Connect and Discover VMs** (discovered VMs require re-discovery
  on relaunch); **Settings → WSL** (on Windows) and **Settings → Hosts → Local**
  (on Linux) edit tmux binary, socket directory, and WSL distro settings without
  restarting Ghosthub.
- Reopening Ghosthub in the Rust app now restores Herdr TUI, Zellij, Rex, and
  protected pull-request worktree sessions alongside default-server tmux
  sessions without creating missing sessions (protected PR worktrees probe
  their exact socket first). While waiting for a host or after a restore
  expires (three failed refreshes or ten minutes), the window shows a pending
  or expired indicator with explicit **Connect** / **Retry** and **Cancel** /
  **Dismiss** controls instead of stealing focus later.
- Worktree rows in the Rust sidebar now display pull request numbers (`#N` or
  `#N·draft`) with the PR title in the row tooltip, and Command Palette worktree
  entries include the PR number in their subtitle. Annotations populate from
  kwt PR import and PR listing on local Linux/WSL and SSH hosts and persist
  across inventory refreshes only when the checkout's exact path, branch,
  session name, and generation match. They live in memory and clear on relaunch
  or host runtime changes until PRs are listed or imported again.
- Herdr desktop terminals (`herdr-core`) now appear in the Rust sidebar on local
  Linux/WSL and connected POSIX SSH hosts with a `herdr` badge (distinct from
  `herdr tui`). Live desktop tabs open as read-only multi-pane split views with
  local pane focus, zoom, and live layout updates via `herdr-core connect`, and
  standalone `herdr-core` terminals open directly in the terminal view.
- Paste a clipboard image into local Linux, WSL, or SSH tmux sessions in the
  Rust app with **Ctrl+Shift+V**: Ghosthub encodes the image as PNG, stages it
  in `~/.ghosthub/paste-images/` on that host (pruning images older than 7
  days), and pastes the full path into the active pane. Non-empty text wins when
  both are present, and **Ctrl+V** still passes through to the terminal.
- Unseen **Done** agent badges now appear in the Rust sidebar (for local
  Linux/WSL and SSH tmux sessions) and sort alongside **Approval** and **Input**
  in **Needs Attention** order. A **Done** badge clears only once a focused
  Ghosthub window confirms through tmux that its active client is showing that
  exact session, reveals any other **Working** pane in the same session, and
  remembers acknowledged turns across restarts.
- Register plain folders alongside Git projects from **Add Project** in the Rust
  app (locally, in WSL, and over SSH), expand registered directories in the
  sidebar to browse unregistered subfolders one level at a time, promote a
  folder with **Add Project** or **Add Directory**, or unregister a directory
  with confirmation (**Remove Directory…**) without deleting files or stopping
  sessions.
- An amber `!` badge now marks any project or directory in the Rust app whose
  `.kwt.toml` kwt ignored because it is untrusted or unsafe. Clicking the badge
  opens a notice with a copyable `kwt config trust` command for that host (or
  explains why an unsafe symlink/non-regular file is never applied).
- Remote Rex sessions on Linux now appear as one sidebar row per session with a
  window tab strip inside the open view, plus **New Rex Window** (including on
  windowless sessions), **Next Rex Window** and **Previous Rex Window**,
  **Rename Window…**, confirmed **Close Window…**, **Rename Session…**, and
  confirmed **Kill Session…** that closes matching views across open windows.
- Watch and manage local and SSH T3 Code threads in the Rust app: open the
  cross-host **T3 Thread Finder** (`Ctrl+Shift+T`, customizable in
  **Settings → Keyboard**) from the sidebar **T3** button (with unwatched
  attention badges) or the Command Palette to search threads by title or
  message text, create new threads from a host's **+** menu or Finder, settle
  or remove rows from each thread's `⋯` / context menu or the Command Palette,
  and configure sidebar thread visibility in **Settings → T3 Code**. On Linux,
  local threads open in your system browser, which pairs with T3 Code on its
  own. SSH threads open in separate Ghosthub windows on Linux with
  WebKitGTK 4.1 and PyGObject installed. You can use the remote T3 terminal
  without pairing a second time.
- Search the active pane's full scrollback in POSIX tmux 3.4+ sessions in the
  Rust app—locally, in WSL, and over SSH—with **Ctrl+Shift+F** (configurable in
  **Settings → Keyboard**) or **Find in Terminal** in the Command Palette.
  tmux 3.5+ shows exact match counts, **Enter** / **Shift+Enter** step through
  matches, **Escape** exits copy mode, and queries stay in memory only.
- A window whose tmux session ended now says so and keeps its place. When kwt
  saved a copy of that session, as after a host restart, the window offers
  **Restore saved copy**, which restores the session and opens it. Before, the
  window fell back to the host.
- Restore tmux sessions kwt saved before a host restarted, on this machine and
  over SSH. Saved sessions appear as dimmed **saved** or **interrupted** rows
  in the sidebar. Click one to restore and open it, or restore every saved
  session on a host from its **+** menu or the Command Palette. **Restore and
  Continue** tells agents that were mid-turn to pick up where they stopped, and
  **Continue interrupted agents after a restart** in **Settings → Agents** does
  that for every restore. A session you kill on purpose is not offered again.
- The window reopens at the size you left it, and in the same place where
  your desktop lets an app position its window. If that spot is no longer on
  any display, it opens centered at the default size.
- Open more windows with **New Window** (`Ctrl+Shift+N`), each with its own
  sidebar and session. **Quit Ghosthub** (`Ctrl+Shift+Q`) closes them all,
  and the next launch reopens each one where it was. A window you close while
  others stay open is not reopened.
- The window reopens the tmux session it showed when you quit, including a
  worktree or directory session, as soon as its host lists a running tmux
  session with that name. It never starts a session that has ended. If you
  open something else or select another host first, or the session does not
  appear within ten minutes, the window stays where you put it.
- Split panes right (`Ctrl+Shift+D`) or down (`Ctrl+Shift+E`) in active tmux,
  Herdr TUI, and Rex sessions in the Rust app—locally, in WSL, and over
  SSH—from the keyboard or Command Palette, with customizable bindings in
  **Settings → Keyboard**.
- Configure per-host **Agent forwarding** (**SSH configuration**, **On**, or
  **Off**) and **SSH compression** (on by default) under **Settings → Hosts**
  in the Rust app, applied across SSH route resolution, leases, and Rex lanes.
- Embedded build version, commit, channel, and target identity in the Rust app,
  visible under **Settings → About**, with non-blocking update checks and
  SHA-256 verified downloads (launching the Windows MSI upgrade directly or
  saving and verifying the Linux `.tar.gz` / Windows ZIP archive with a
  copyable extract command), plus a **Check for Updates** Command Palette
  action and a titlebar **Update** badge when a newer build is available.
- Windows builds now connect to remote SSH hosts natively through Windows
  OpenSSH Client (`C:\Windows\System32\OpenSSH\ssh.exe`) instead of requiring
  WSL 2. WSL 2 stays optional for local Linux multiplexer sessions. Native
  Windows SSH supports SSH keys, Windows `ssh-agent` (or another compatible
  Windows SSH agent), and non-interactive Tailscale SSH, with host-key review
  prompts on first connection; password logins, uncached key passphrases, and
  `ProxyJump` are not supported yet.
- Open remote Rex windows over SSH, including over Tailscale. Split, focus,
  zoom, resize, and close panes; detaching leaves your programs running.
- Embedded **WebView2** T3 Code thread views in the Windows Rust app for both
  local and SSH-host threads, with per-host isolated cookie profiles,
  cross-port loopback subresource blocking, instant same-host `pushState`
  thread switching, live appearance sync from **Settings → T3 Code**, Ghosthub
  shortcut pass-through, automatic `/pair` recovery, and tunnel reconnect
  reloads.

### Changed

- Upgraded the Rust app to GPUI 0.3.0 (with the wgpu renderer and subpixel text
  rendering on Linux) and Rust 1.101.0, and wired **Hide mouse while typing** to
  GPUI's native cursor-hiding mode.
- The Rust app has a calmer look: one neutral dark palette with a single blue
  accent replaces dozens of near-identical blues and grays, and drawn line icons
  replace text characters that every machine displayed differently. Each Settings
  pane now has its own icon.

### Fixed

- Opening a local T3 Code thread on Linux now uses Ghosthub's private WebKitGTK
  window with your paired session cookie instead of launching an unauthenticated
  external browser tab that lands on T3 Code's `/pair` screen for
  desktop-managed servers.
- You can now remove a worktree or start another project action while Ghosthub
  refreshes the project list over SSH.
- If creating a remote session fails partway or SSH drops during it, opening a
  worktree on that host while Ghosthub checks whether the session exists no
  longer fails with an error that the SSH connection changed.
- Reopening a remote worktree right after killing its tmux session no longer
  reports that the SSH connection changed when it stayed connected.
- On Linux, pressing Ctrl+C while connecting over SSH no longer disconnects
  tmux, Herdr, Herdr Core, Zellij, or Rex panes.
- On Linux, closing a Rex pane or window that has already ended, such as
  when its program exits while the confirmation is open, no longer shows an
  error.
- When the focused pane of a Herdr desktop tab closes, the keyboard no longer
  moves to another pane while you type. Click the pane you want next.
- When a refresh removes the thread you chose in the T3 Code thread finder,
  **Enter** does nothing instead of opening the first thread in the list.
- If you switch tmux panes while a pasted image uploads, Ghosthub no longer
  types the image's path into the pane you switched to. It asks you to paste
  again.
- On Linux, Ghosthub now shows **Retry** when a T3 Code check finds that
  the SSH connection has closed. Reconnect and select the watched thread
  to reopen it.
- Connecting to SSH hosts in the Windows Rust app now works when a newer
  OpenSSH (such as OpenSSH 10 under `C:\Program Files\OpenSSH`) appears
  earlier on `PATH` than `C:\Windows\System32\OpenSSH\ssh.exe`. Ghosthub now
  places its chosen `ssh` directory first on `PATH` for bundled `kwt`
  controller commands so route resolution and execution use the same OpenSSH
  version, and wraps long host status errors so they stay readable.
- Ghosthub on Windows now finds and opens threads from the T3 Code desktop
  app, with or without a WSL terminal host. Background SSH checks no longer
  wait for keyboard input after a remote command exits.
- The Rust app now pairs with T3 Code when you start it from a terminal inside
  a linked Git worktree (one made with `git worktree add`). Before, the sidebar
  showed no T3 threads. A failed pairing now shows T3 Code's own error
  message.
- **Install Hooks** in the Rust app no longer fails when another tool (such as
  Skillshare or a dotfiles repo) manages an agent's kwt hooks. **Settings →
  Hosts** shows who manages them, installs hooks for the other agents, and
  offers **Replace Hooks** to take them over. Hooks an earlier Ghosthub
  release installed on an SSH host show **Previous Ghosthub version**.
- Connecting to a new SSH host in the Rust app now serializes remote kwt helper
  installation per host so concurrent KWT and Rex discovery tasks upload and
  activate the helper once.
- Opening Settings in the Rust app no longer scans every installed system font
  up front on the UI thread; monospace font discovery now runs lazily when you
  interact with the **Font family** control in **Settings → Appearance** and is
  cached for subsequent opens.
- SSH route resolution in the Rust app now decodes per-target `forward_agent`
  fields emitted by kwt when OpenSSH configuration enables `ForwardAgent`,
  instead of rejecting the route snapshot.
- KWT project and directory inventory in the Rust app now decodes `config_trust`
  and `path_issue` fields emitted by the pinned kwt helper instead of failing
  inventory parsing on hosts with a `.kwt.toml` or missing project path.
- Windows release builds no longer open an extra console window when launched
  from the Start Menu or Explorer, and background WSL, SSH, and KWT discovery
  commands run without flashing console windows or stealing focus.
- Local tmux discovery on Linux and WSL now waits for its temporary probe
  server to exit before restarting it. Previously, startup could fail when
  `tmux kill-server` returned before the server finished shutting down.
- The web terminal now reliably shows why a session ended, such as an expired
  session. Previously, if the browser was still sending data when the server
  closed the connection, the connection could reset and hide the reason.

[Unreleased]: https://github.com/kenn-io/ghosthub/compare/v0.16.0...HEAD
[0.16.0]: https://github.com/kenn-io/ghosthub/compare/v0.15.0...v0.16.0
[0.15.0]: https://github.com/kenn-io/ghosthub/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/kenn-io/ghosthub/compare/v0.13.1...v0.14.0
[0.13.1]: https://github.com/kenn-io/ghosthub/compare/v0.13.0...v0.13.1
[0.13.0]: https://github.com/kenn-io/ghosthub/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/kenn-io/ghosthub/compare/v0.11.3...v0.12.0
[0.11.3]: https://github.com/kenn-io/ghosthub/compare/v0.11.2...v0.11.3
[0.11.2]: https://github.com/kenn-io/ghosthub/compare/v0.11.1...v0.11.2
[0.11.1]: https://github.com/kenn-io/ghosthub/compare/v0.11.0...v0.11.1
[0.11.0]: https://github.com/kenn-io/ghosthub/compare/v0.10.2...v0.11.0
[0.10.2]: https://github.com/kenn-io/ghosthub/compare/v0.10.1...v0.10.2
[0.10.1]: https://github.com/kenn-io/ghosthub/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/kenn-io/ghosthub/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/kenn-io/ghosthub/compare/v0.8.2...v0.9.0
[0.8.2]: https://github.com/kenn-io/ghosthub/compare/v0.8.1...v0.8.2
[0.8.1]: https://github.com/kenn-io/ghosthub/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/kenn-io/ghosthub/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/kenn-io/ghosthub/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/kenn-io/ghosthub/compare/v0.5.3...v0.6.0
[0.5.3]: https://github.com/kenn-io/ghosthub/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/kenn-io/ghosthub/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/kenn-io/ghosthub/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/kenn-io/ghosthub/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/kenn-io/ghosthub/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/kenn-io/ghosthub/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/kenn-io/ghosthub/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/kenn-io/ghosthub/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/kenn-io/ghosthub/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/kenn-io/ghosthub/releases/tag/v0.1.0
