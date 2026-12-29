<p align="center">
  <a href="https://ghosthub.ai"><img src="Resources/AppIcon/Ghosthub.svg" width="160" height="160" alt="Ghosthub app icon"></a>
</p>

<h1 align="center">Ghosthub</h1>

<p align="center">
  <a href="Package.swift"><img src="https://img.shields.io/badge/Swift-6.2+-F05138?logo=swift&amp;logoColor=white" alt="Swift 6.2+"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-blue.svg" alt="License: Apache 2.0"></a>
  <a href="https://ghosthub.ai/docs/"><img src="https://img.shields.io/badge/Docs-ghosthub.ai-blue" alt="Docs"></a>
  <a href="https://discord.gg/nEB7VaAnU9"><img src="https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&amp;logoColor=white" alt="Discord"></a>
</p>

<p align="center">
  <a href="https://ghosthub.ai/docs/">Documentation</a> ·
  <a href="https://ghosthub.ai/docs/getting-started/">Setup Guide</a> ·
  <a href="https://ghosthub.ai/overview/">Visual Overview</a>
</p>

**A native hub for local and remote multiplexers.**

Ghosthub is a dedicated Mac app for the multiplexer sessions on your Mac and SSH
hosts, not just a terminal. Alongside tmux, Herdr, Rex, Zellij, and experimental
Herdr Core terminals, it hosts non-terminal agent multiplexers like
[T3 Code](https://github.com/pingdotgg/t3code) in native macOS windows. It
replaces the workflow of juggling sessions across a general-purpose terminal and
browser tabs: opening a local shell, running `ssh`, listing sessions, and
reattaching by hand whenever a connection drops. In Ghosthub, you pick a host and
session in the sidebar and land straight inside it without ever touching a local
shell.

<p align="center">
  <img src="https://raw.githubusercontent.com/kenn-io/ghosthub/refs/heads/website-assets/hero.png?asset=hero" width="960" alt="Ghosthub showing local and remote tmux, Herdr, and Zellij sessions alongside tmux-backed worktrees">
</p>

Keep your usual terminal emulator for quick local commands. Ghosthub focuses on
multiplexer sessions across your Mac and SSH hosts, rendering each attached view
with libghostty 1.4.0 while leaving tmux, Herdr, Rex, and Zellij in charge of
their own panes, scrollback, key bindings, and running programs. If you want a
separate Git checkout for each task, you can register a repository and use
[kwt](https://kwt.sh) to create branch or pull-request worktrees with their own
tmux sessions. Git and worktrees are optional.

Ghosthub is production software under active development, with some newer
features marked experimental in the guides. File bug reports and feature
requests in [GitHub issues](https://github.com/kenn-io/ghosthub/issues).

## What you can do

- **Manage your sessions in one sidebar.** Work with tmux, Herdr, Rex, Zellij,
  and local or remote T3 Code threads across your Mac and SSH hosts, each
  labeled, without opening a local shell.
- **Work across T3 Code threads.** Search live and settled threads on all
  reachable hosts with **Command-Shift-T**, create new threads and settle
  finished ones from the sidebar, and open several side by side in native
  windows. Ghosthub forwards remote T3 servers automatically over SSH.
- **Use native windows and tabs.** Open local and remote sessions side by side,
  and reconnect automatically after ordinary SSH drops.
- **Notice when agents need you.** See which coding agents are at **Approval**,
  **Input**, **Done**, or **Working**, and sort waiting sessions to the top.
- **Pick up after a reboot.** Bring tmux sessions back after a host reboot and
  resume Claude Code, Codex, and Antigravity CLI (`agy`) conversations inside
  them.
- **Paste images.** Paste Mac clipboard images with **Command-V** into local or
  remote tmux sessions.
- **Preview files without `scp`.** **Command-click** local or remote file paths
  to preview images, PDFs, and files in a Ghosthub Quick Look window.
- **Search scrollback.** Find text in a session with **Command-F**.
- **Preview tmux sessions.** See what a session is showing from the sidebar.
- **Manage worktrees and directories.** Create Git worktrees from branches or
  pull requests, register plain directories to browse nested folders, inspect
  changed files, and flag work to come back to.
- **Jump anywhere.** Reach any session, host, project, or action with
  **Command-Shift-P**.
- **Keep your Ghostty settings separate.** Attached sessions render with
  libghostty 1.4.0, configured in Ghosthub's own `ghostty.conf` rather than
  Ghostty.app's.

Take the [visual overview](https://ghosthub.ai/overview/) for a quick tour, read
the [public guides](https://ghosthub.ai/docs/) for setup, controls, and limits,
or see the [changelog](https://ghosthub.ai/docs/changelog/) for what's new.

## Install and open a session

You need an Apple Silicon Mac running macOS 15 (Sequoia) or newer. Install
Ghosthub with Homebrew:

```sh
brew install kenn-io/tap/ghosthub
```

Or download the [latest stable DMG](https://github.com/kenn-io/ghosthub/releases/latest)
and drag **Ghosthub** into **Applications**. Older builds are on the
[releases page](https://github.com/kenn-io/ghosthub/releases).

Install at least one supported multiplexer on the host where you work: tmux
3.2+, Herdr 0.8.0+, Rex 1.0+, or Zellij 0.44+. To install tmux on your Mac:

```sh
brew install tmux
```

1. Open **Ghosthub** from **Applications**.
2. Expand your Mac in the sidebar.
3. Click an existing session to open it, or click **+** beside your Mac to
   start a new one.

Closing a window or tab only detaches. Your programs keep running in the
multiplexer until you choose **Kill Session…** or **Stop Session…** and
confirm. See [Sessions](https://ghosthub.ai/docs/sessions/).

This README and the website docs track `main`. Anything newer than the latest
stable release appears under
[Unreleased](website/docs/content/changelog.md#unreleased) in the changelog.
Read about
[stable and nightly builds](https://ghosthub.ai/docs/getting-started/#release-and-nightly-builds)
before switching channels.

On macOS, Ghosthub also has experimental support for
[Herdr desktop terminals and tabs](https://ghosthub.ai/docs/sessions/#herdr-desktop-terminals)
(with [read-only split layouts](https://ghosthub.ai/docs/sessions/#herdr-desktop-splits))
on your Mac and SSH hosts. See
[Rex sessions](https://ghosthub.ai/docs/sessions/#rex-sessions) for Rex window
tabs, splits, floating panes, and agent badges. Native Rust apps for Linux and
Windows are in development and not packaged for release yet; see
[`docs/rust-port.md`](docs/rust-port.md).

## Work with your agents

Start a session from Ghosthub, a shell, or a coding agent, then open it from
the sidebar. Because sessions live in tmux, Herdr, Rex, or Zellij, you and your
tools share the same running session from either the CLI or Ghosthub, and
closing Ghosthub leaves everything running.

For Git projects, agents can manage worktrees with [kwt](https://kwt.sh) and
read its JSON output. See
[Sessions started by tools and agents](https://ghosthub.ai/docs/sessions/#sessions-started-by-tools-and-agents)
for how discovery and tmux sockets work.

Point your agent at [`llms.txt`](https://ghosthub.ai/llms.txt) to find the user
guides. Every guide has a Markdown copy built from the same source as the web
page, such as [sessions.md](https://ghosthub.ai/docs/sessions.md).

## Guides

| If you want to… | Read |
| --- | --- |
| Run local and remote T3 Code threads | [T3 Code](https://ghosthub.ai/docs/t3-code/) |
| Connect another machine or reorder hosts | [Remote hosts](https://ghosthub.ai/docs/remote-hosts/) |
| Create worktrees or find a moved project | [Projects and worktrees](https://ghosthub.ai/docs/projects-worktrees/) |
| Save a command for a new tmux session | [Launch profiles](https://ghosthub.ai/docs/launch-profiles/) |
| Use windows, tabs, and the Command Palette | [Windows and navigation](https://ghosthub.ai/docs/windows-navigation/) |
| Change fonts, colors, themes, or clipboard settings | [Terminal configuration](https://ghosthub.ai/docs/terminal-configuration/) |
| Find or change a shortcut | [Keyboard shortcuts](https://ghosthub.ai/docs/keyboard-shortcuts/) |
| Review or turn off anonymous usage reporting | [Privacy](https://ghosthub.ai/docs/privacy/) |
| Fix a connection or session problem | [Troubleshooting](https://ghosthub.ai/docs/troubleshooting/) |

Ghosthub reads your OpenSSH config and prompts for host-key checks or logins
when needed. Remote macOS and Linux hosts work with tmux, Herdr, Rex, and
Zellij. Connecting from macOS to native Windows hosts running psmux is
experimental;
see [experimental Windows hosts](https://ghosthub.ai/docs/remote-hosts/#experimental-windows-hosts)
for requirements and limits.

## Development

Build instructions, architecture notes, security boundaries, and release steps
live in [`docs/`](docs/README.md).

## Contributing

We welcome bug reports and feature requests from everyone. To protect our users'
security, we accept pull requests only from trusted collaborators, so please do
not send unsolicited ones. See [CONTRIBUTING.md](CONTRIBUTING.md) for how to
report a problem, request a feature, or become a collaborator.

## License

Copyright 2026 Kenn Software LLC.

Ghosthub is free and open source software licensed under the
[Apache License 2.0](LICENSE). Contributions use the same license, with no
contributor license agreement. Third-party components keep their own licenses;
see [the notices](LICENSES/THIRD-PARTY-NOTICES.md).
