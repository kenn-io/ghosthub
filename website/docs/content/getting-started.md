---
description: Install Ghosthub and connect to a local tmux, Herdr, or Zellij session.
icon: lucide/rocket
---

# Getting started

Install Ghosthub, then connect to an existing multiplexer session or start a
new one straight from the sidebar without touching a local shell.

## Requirements

To run the Mac app, you need:

- an Apple Silicon Mac
- macOS 15 (Sequoia) or newer
- at least one supported multiplexer on the host where you work:
  - tmux 3.2 or newer
  - Herdr 0.8.0 or newer
  - Zellij 0.44 or newer
  - Rex or Herdr Core (experimental)

The **Cmd-D** and **Cmd-Shift-D** pane-splitting shortcuts require tmux 3.4 or
newer or Herdr 0.8.0 or newer on the attached session. On older versions, use
your multiplexer's normal split keys.

You can use any supported multiplexer by itself or mix them on the same host.
Each keeps its own panes, key bindings, and running programs. See
[Sessions](sessions.md) for what Ghosthub discovers and which actions work for
each backend.

Connecting from macOS to a Windows host over SSH is experimental. See
[Remote Hosts](remote-hosts.md#experimental-windows-hosts).

For the native apps, see [Windows and Linux previews](#windows-and-linux-previews).

## Install Ghosthub

Install the signed, notarized app from the Kenn Homebrew tap:

```sh
brew install kenn-io/tap/ghosthub
```

Then open **Ghosthub** from **Applications**.

If you prefer a manual install, download the latest DMG from
[GitHub Releases](https://github.com/kenn-io/ghosthub/releases), open it, and
drag **Ghosthub** into **Applications**.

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

## Open an existing session

1. Open Ghosthub.
2. Expand your Mac under **Hosts** in the sidebar.
3. Click any session in your Mac's list. The label at the end of each row names
   its backend: **tmux**, **zellij**, **herdr**, **herdr tui**, or **rex**.

Ghosthub attaches straight to that session with the backend's normal client.
Existing tmux windows and panes, Herdr workspaces, and Zellij tabs stay under
the backend's control. Closing the window or tab only detaches; your programs
keep running. Sessions started from a shell or a coding agent show up here too;
see [agent sessions](sessions.md#sessions-started-by-tools-and-agents).

![Ghosthub sidebar with a labeled session list under each host](/docs/assets/guide-sessions.png)

## Create a session

1. Click the **+** at the right end of your Mac's row in the sidebar.
2. Choose **New tmux Session…**, or when available, **New Zellij Session…** or
   **New Herdr Session…**.
3. Enter a name and create it.

This standalone session is not tied to any Git repository. Close the Ghosthub
window or tab to detach while your shell and programs keep running. Stopped
Herdr sessions stay visible at the bottom of the list, dimmed and labeled
**stopped**, so you can restart them with their saved layout later.

## Release and nightly builds

The [latest stable release](https://github.com/kenn-io/ghosthub/releases/latest)
is the standard download. Both the website download button and Homebrew install
it.

These guides track `main`. Sections marked **Unreleased** describe changes that
have not shipped in a stable release yet; the
[Unreleased changelog](changelog.md#unreleased) lists all of them in one place.

Nightly builds are separate test builds. If you try one, check its notes and
source commit, since a nightly can lag behind `main`. Installing a nightly
replaces the stable app and shares the same settings and saved state. Follow the
enrollment instructions included with the test build before installing it.
Website downloads and Homebrew stay on the stable channel.

## Windows and Linux previews

Preview archives are available for x64 and ARM64. Download a fresh archive
when you want to update.

1. Download the [preview index](https://dl.kenn.sh/channels/unstable/install-index-v1)
   and open it in a text editor. Copy the address on its `manifest_url` line
   into your browser to download the manifest.
2. Open the manifest in a text editor and find `ghosthub` in the `packages`
   list. Match your `os` (`windows` or `linux`) and `arch` (`amd64` for x64
   or `arm64` for ARM64).
3. Download the archive from the package's `url`. Its `sha256` field gives
   the checksum you can use to verify the download.

### Windows

1. Choose **Extract All** on the ZIP file. Open `ghosthub.exe` from the
   extracted folder with `ghostty-vt.dll` beside it. The preview executable
   is unsigned, so Windows may show a publisher warning.
2. Set up a WSL 2 distribution for local sessions and SSH connections. Run
   `wsl --list --verbose` in PowerShell to see your distributions and their
   WSL versions. [Microsoft's WSL setup guide](https://learn.microsoft.com/en-us/windows/wsl/install)
   covers installation and setup.
3. Install tmux 3.2 or newer inside the distribution you use with Ghosthub.
   For remote hosts, install OpenSSH in the same distribution and use its SSH
   configuration. On Ubuntu or Debian, run `sudo apt install tmux openssh-client`.

### Linux

1. Use a Linux desktop with glibc 2.31 or newer and a Vulkan-capable graphics
   driver. On Debian or Ubuntu, install `libxkbcommon-x11-0` if the loader
   reports that `libxkbcommon-x11.so.0` is missing.
2. Extract the `.tar.gz` archive and run `./ghosthub` from the extracted
   folder. Install tmux 3.2 or newer for local tmux sessions.

To try a tmux session, run `tmux new-session -d -s preview` in the Linux
terminal, or inside your WSL distribution on Windows. Open **preview**
under **Local** on Linux or **WSL** on Windows. Closing Ghosthub leaves
the session running.

See the [Rust development guide](https://github.com/kenn-io/ghosthub/blob/main/docs/rust-port.md)
for the current capabilities and source build instructions.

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
    and Zellij sessions.
