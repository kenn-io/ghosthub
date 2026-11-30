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

Preview builds are available for x64 and ARM64. Windows offers an MSI installer
and a portable ZIP archive; Linux offers a `.tar.gz` archive. In-app updates
are not available yet.

1. Open the [preview index](https://dl.kenn.sh/channels/unstable/install-index-v1)
   in your browser or a text editor. Copy the address on the `manifest_url`
   line and open it to get the current manifest.
2. Open the manifest in a text editor and find entries in `packages` where
   `"component"` is `"ghosthub"`.
3. Pick the entry that matches your `"os"` (`windows` or `linux`), `"arch"`
   (`amd64` for x64 or `arm64` for ARM64), and `"format"`:
   - Windows installer: `"msi"`
   - Windows portable archive: `"zip"`
   - Linux archive: `"tar.gz"`
4. Download the file from that entry's `"url"`. Use its `"sha256"` field if you
   want to verify the checksum.

### Windows

#### Install and upgrade with the MSI

1. Run the `.msi` file for your architecture. Preview installers are unsigned,
   so Windows may show a publisher warning before opening the wizard.
2. Finish the wizard to install Ghosthub for your Windows user account under
   `%LOCALAPPDATA%\Programs\Ghosthub`, with Start menu and desktop shortcuts.
   This per-user install needs no administrator rights.
3. To upgrade later, download a newer `.msi` for the same architecture from the
   current manifest and run it. The installer replaces the app in place and
   keeps your settings.
4. To uninstall, remove **Ghosthub** from Windows **Settings → Apps →
   Installed apps**.

#### Portable ZIP option

If you prefer a portable copy, download the `"zip"` package instead. Choose
**Extract All**, then open `ghosthub.exe` from the extracted folder with
`ghostty-vt.dll` beside it. Because the preview executable is unsigned, Windows
may show a publisher warning. Download a fresh ZIP when you want to update.

#### Connect to remote SSH hosts without WSL

*(Unreleased on `main`; included in the next preview build.)*

Ghosthub on Windows connects to macOS and Linux SSH hosts natively using
Windows OpenSSH Client. You do not need WSL to manage remote SSH hosts.

1. Make sure the Windows **OpenSSH Client** optional feature is installed so
   `C:\Windows\System32\OpenSSH\ssh.exe` exists. Open Windows **Settings →
   System → Optional features** and install **OpenSSH Client**, or run this
   command in an elevated PowerShell window:

   ```powershell
   Add-WindowsCapability -Online -Name OpenSSH.Client~~~~0.0.1.0
   ```

2. Add your host aliases, usernames, ports, and `IdentityFile` paths to
   `%USERPROFILE%\.ssh\config`. Verify that plain SSH works from PowerShell
   first:

   ```powershell
   ssh devbox
   ```

3. Use an SSH key, a Windows SSH agent, or non-interactive Tailscale SSH.
   Windows OpenSSH does not support connection multiplexing (`ControlMaster`),
   so Ghosthub opens each SSH connection non-interactively after verifying the
   host key. If your key has a passphrase, load it into Windows' built-in
   **OpenSSH Authentication Agent** (`ssh-agent`) or a compatible Windows SSH
   agent such as 1Password or Bitwarden:

   ```powershell
   Set-Service -Name ssh-agent -StartupType Automatic
   Start-Service ssh-agent
   ssh-add "$env:USERPROFILE\.ssh\id_ed25519"
   ```

4. Open **Settings → Hosts** in Ghosthub, add your SSH host, and click
   **Connect**. The first connection to an unknown host shows Ghosthub's
   host-key review prompt and saves the key to `known_hosts` once approved.

Current limits on native Windows SSH:

- Password logins, interactive MFA challenges, and uncached key passphrases are
  not supported yet. Add passphrase-protected keys to `ssh-agent` first.
- Multi-hop `ProxyJump` routes are not supported yet on Windows.

#### Optional WSL 2 for local sessions

WSL 2 is optional on Windows. Install it only if you want local Linux
multiplexer sessions (tmux, Herdr, or Zellij) running on the Windows PC itself.

1. Set up a WSL 2 distribution. Run `wsl --list --verbose` in PowerShell to see
   your distributions and their WSL versions.
   [Microsoft's WSL setup guide](https://learn.microsoft.com/en-us/windows/wsl/install)
   covers installation and setup.
2. Install tmux 3.2 or newer inside the distribution you use with Ghosthub. On
   Ubuntu or Debian, run `sudo apt install tmux`.

### Linux

1. Use a Linux desktop with glibc 2.31 or newer and a Vulkan-capable graphics
   driver. On Debian or Ubuntu, install `libxkbcommon-x11-0` if the loader
   reports that `libxkbcommon-x11.so.0` is missing.
2. Extract the `.tar.gz` archive and run `./ghosthub` from the extracted
   folder. Install tmux 3.2 or newer for local tmux sessions. Download a fresh
   archive when you want to update.

### Try a first session

Add a remote macOS or Linux host in **Settings → Hosts** and click **Connect**,
or start a local session: run `tmux new-session -d -s preview` in your Linux
terminal or inside your WSL distribution on Windows, then open **preview**
under **Local** on Linux or **WSL** on Windows. Closing Ghosthub leaves the
session running.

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
