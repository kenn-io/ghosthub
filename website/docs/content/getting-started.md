---
type: Guide
title: Getting started
description: Install Ghosthub and connect to a local tmux, Herdr, Rex, or Zellij session.
generated: { by: antigravity/gemini-4-neon-high, at: "2026-12-06T03:23:48Z" }
icon: lucide/rocket
---

# Getting started

Install Ghosthub, then connect to an existing multiplexer session or start a
new one straight from the sidebar without touching a local shell.

## Requirements

Ghosthub runs natively on macOS, Linux, and Windows:

- **macOS:** Apple Silicon Mac running macOS 15 (Sequoia) or newer.
- **Linux:** `x86_64` or `ARM64` with Wayland or X11, a Vulkan driver, and
  `libfontconfig` (`libxkbcommon-x11` is also needed on X11).
- **Windows:** `x64` or `ARM64` with Windows OpenSSH Client
  (`C:\Windows\System32\OpenSSH\ssh.exe`) for remote SSH hosts, and optional
  WSL 2 for local Linux multiplexer sessions.

You also need at least one supported multiplexer on the host where you work:

- tmux 3.2 or newer
- Herdr 0.8.0 or newer
- Rex 1.0 or newer
- Zellij 0.44 or newer
- Herdr Core (experimental)

The Linux app opens Rex sessions on SSH hosts only, not on the computer it runs
on.

The **Cmd-D** and **Cmd-Shift-D** pane-splitting shortcuts (**Ctrl-Shift-D** and
**Ctrl-Shift-E** on Linux and Windows) require tmux 3.4 or newer or Herdr
0.8.0 or newer on the attached session. On older versions, use your
multiplexer's normal split keys.

You can use any supported multiplexer by itself or mix them on the same host.
Each keeps its own panes, key bindings, and running programs. See
[Sessions](sessions.md) for what Ghosthub discovers and which actions work for
each backend.

Connecting from macOS to a Windows host over SSH is experimental. See
[Remote Hosts](remote-hosts.md#experimental-windows-hosts).

## Install Ghosthub

### macOS

Install the signed, notarized app from the Kenn Homebrew tap:

```sh
brew install kenn-io/tap/ghosthub
```

Then open **Ghosthub** from **Applications**.

If you prefer a manual install, download the latest DMG from
[GitHub Releases](https://github.com/kenn-io/ghosthub/releases/latest), open
it, and drag **Ghosthub** into **Applications**.

If tmux is not installed on your Mac yet:

```sh
brew install tmux
```

Check the installed version:

```sh
tmux -V
```

Install Zellij locally if you want Zellij sessions:

```sh
brew install zellij
```

### Linux

!!! note "Unreleased"

    Packaged Linux `.tar.gz` archives will ship on
    [GitHub Releases](https://github.com/kenn-io/ghosthub/releases) starting
    with the next release. Until then, build from source with the
    [Rust development guide](https://github.com/kenn-io/ghosthub/blob/main/docs/rust-port.md#build-and-inspect-the-linux-application).

1. Download the `ghosthub_*_linux_amd64.tar.gz` (x86_64) or
   `ghosthub_*_linux_arm64.tar.gz` (ARM64) archive from
   [GitHub Releases](https://github.com/kenn-io/ghosthub/releases).
2. Extract the archive and place `ghosthub` on your `PATH`, for example:

   ```sh
   tar -xzf ghosthub_*_linux_amd64.tar.gz -C ~/.local/bin
   ```

3. Install a Vulkan driver and runtime libraries if your desktop does not
   already include them. On Debian or Ubuntu:

   ```sh
   sudo apt-get install --no-install-recommends \
     libfontconfig1 libvulkan1 libxkbcommon-x11-0 tmux
   ```

4. Optional: to open [T3 Code](t3-code.md#windows-and-linux) thread windows on
   Linux, install Python 3 with PyGObject, GTK 3, and WebKitGTK 4.1
   (`python3-gi`, `gir1.2-gtk-3.0`, and `gir1.2-webkit2-4.1` on Debian or
   Ubuntu).

5. Run `ghosthub`. The app bundles **Inter** and **JetBrains Mono** so terminal
   and UI text render cleanly even on minimal desktops.

### Windows

!!! note "Unreleased"

    Packaged Windows `.msi` installers and portable `.zip` archives will ship
    on [GitHub Releases](https://github.com/kenn-io/ghosthub/releases)
    starting with the next release. Until then, build from source with the
    [Rust development guide](https://github.com/kenn-io/ghosthub/blob/main/docs/rust-port.md).

1. Download the per-user `Ghosthub-*-windows-amd64.msi` (x64) or
   `Ghosthub-*-windows-arm64.msi` (ARM64) installer from
   [GitHub Releases](https://github.com/kenn-io/ghosthub/releases) and run it.
2. If you prefer a portable install, download
   `ghosthub_*_windows_<arch>.zip` and extract it into a folder, keeping
   `ghostty-vt.dll` next to `ghosthub.exe`.
3. Open **Ghosthub** from the Start menu (or run `ghosthub.exe`).
4. Add remote macOS or Linux SSH hosts in **Settings → Hosts**. Native Windows
   SSH uses `C:\Windows\System32\OpenSSH\ssh.exe` with SSH keys, Windows
   `ssh-agent`, or non-interactive Tailscale SSH without requiring WSL.
5. Optional: if WSL 2 is installed, Ghosthub also discovers tmux, Herdr, and
   Zellij sessions in your WSL 2 distro automatically. Configure the distro or
   tmux path under **Settings → WSL**.

## First launch

The first time Ghosthub opens, a welcome sheet helps you set up hosts, agent
hooks, and what happens to agents after a restart.

![Ghosthub welcome sheet with the automatic agent hooks setting checked, the continue interrupted agents setting, and Add a Host and Get Started buttons](/docs/assets/guide-welcome.png)

### Hosts

This Mac works right away. To add a Mac or Linux machine you reach over SSH,
click **Add a Host…**. The welcome closes and **Settings → Hosts** opens with a
new host ready for its name and SSH address. You can also add hosts later
there. See [Remote hosts](remote-hosts.md).

### Agent hooks

kwt adds hooks to the user settings of each coding agent installed on a host,
such as Claude Code, Codex, and Antigravity. The hooks report what the agent
is doing, which lets Ghosthub:

- show [Approval, Input, Done, and Working badges](sessions.md#agents-waiting-for-you)
  in the sidebar and notify you;
- resume each agent's conversation when kwt
  [restores your sessions after a reboot](sessions.md#restore-sessions-after-a-reboot).

**Install and update agent hooks automatically** is checked on the welcome
sheet. When you click **Get Started** or **Add a Host…** with it checked,
Ghosthub:

1. Installs hooks on this Mac and every macOS and Linux SSH host, including
   VMs from your exe.dev accounts.
2. Updates them after each Ghosthub update.
3. Installs them on each SSH host you add later.

Uncheck it to leave agent settings unchanged. Windows hosts are never set up
automatically. Codex asks you to trust new hooks: run `/hooks` once in Codex
on each host.

### After a restart

A reboot can stop an agent in the middle of a turn. Check **Continue
interrupted agents after a restart** to have each such agent pick up on its
own when Ghosthub restores its tmux session: it gets a prompt to check its work
and continue. The setting is off unless you check it. See
[Continue interrupted agents](sessions.md#continue-interrupted-agents).

### Change it later

- **Settings → Agents → Agent Hooks** turns automatic hooks on or off, lists
  each host's hooks, and installs them on every host at once. See
  [Agents waiting for you](sessions.md#agents-waiting-for-you).
- **Settings → Agents → After a Restart** turns continuing interrupted agents
  on or off.
- **Show Welcome** in the Command Palette reopens the welcome sheet.
- Closing the sheet with Escape leaves both settings off and does not show the
  sheet again.

### If you used Ghosthub before

After an update, the welcome sheet appears once, and only if a host has an
agent whose hooks are missing or out of date. That check reads hook status
and changes nothing. It waits for Ghosthub to list your exe.dev VMs first. If
a host cannot be reached or an exe.dev account cannot be listed, Ghosthub
checks again at the next launch.

## Open an existing session

1. Open Ghosthub.
2. Expand your Mac under **Hosts** in the sidebar.
3. Click any session in your Mac's list. The label at the end of each row names
   its backend: **tmux**, **zellij**, **herdr**, **herdr tui**, **rex**, or
   **t3**.

Ghosthub attaches straight to that session with the backend's normal client.
Existing tmux windows and panes, Herdr workspaces, Rex windows and panes, and
Zellij tabs stay under the backend's control. Closing the window or tab only
detaches; your programs keep running. Sessions started from a shell or a coding
agent show up here too; see
[agent sessions](sessions.md#sessions-started-by-tools-and-agents).

![Ghosthub sidebar with a labeled session list under each host](/docs/assets/guide-sessions.png)

## Create a session

1. Click the **+** at the right end of your Mac's row in the sidebar.
2. Choose **New tmux Session…**, or when available, **New Zellij Session…**,
   **New Herdr Session…**, **New Rex Session…**, or **New T3 Thread…**.
3. Enter a name and create it.

This standalone session is not tied to any Git repository. Close the Ghosthub
window or tab to detach while your shell and programs keep running. Stopped
Herdr sessions stay visible at the bottom of the list, dimmed and labeled
**stopped**, so you can restart them with their saved layout later.

## Stable releases

The [latest stable release](https://github.com/kenn-io/ghosthub/releases/latest)
is the standard download. Both the website download button and Homebrew install
it.

These guides track `main`. Sections marked **Unreleased** describe changes that
have not shipped in a stable release yet; the
[Unreleased changelog](changelog.md#unreleased) lists all of them in one place.

## Windows and Linux

See [Linux](#linux) and [Windows](#windows) above for installation steps,
runtime requirements, and GitHub Releases package formats (`.tar.gz` on Linux;
per-user `.msi` installer or portable `.zip` on Windows).

For platform-specific keyboard shortcuts, T3 Code viewers, and terminal config
paths, see [Keyboard Shortcuts](keyboard-shortcuts.md#windows-and-linux),
[T3 Code](t3-code.md#windows-and-linux), and
[Terminal Configuration](terminal-configuration.md#windows-and-linux). To build
from source or review remaining parity work, see the
[Rust development guide](https://github.com/kenn-io/ghosthub/blob/main/docs/rust-port.md).

## What to do next

- Read [Sessions](sessions.md) for previews, agent badges, restore, and ending
  sessions safely.
- Add SSH machines in [Remote Hosts](remote-hosts.md).
- Register Git repositories and create worktrees in
  [Projects and Worktrees](projects-worktrees.md).
- Learn windows, tabs, and Command Palette shortcuts in
  [Windows and Navigation](windows-navigation.md).

!!! note "Worktrees are optional"

    You do not need kwt, a Git repository, or a worktree to use Ghosthub. It
    works just as well as a standalone manager for local and remote tmux, Herdr,
    Rex, and Zellij sessions.
