<p align="center">
  <a href="https://ghosthub.ai">
    <img src="Resources/AppIcon/Ghosthub.svg" width="112" alt="Ghosthub app icon">
  </a>
</p>

<h1 align="center">Ghosthub</h1>

<p align="center">
  <strong>A native hub for local and remote multiplexers</strong>
  <br>
  Manage tmux, Herdr, Rex, Zellij, and non-terminal multiplexers like T3 Code across your Mac and SSH hosts without touching a local shell.
</p>

<p align="center">
  <img alt="macOS 15 or newer" src="https://img.shields.io/badge/macOS-15%2B-111111?style=flat-square&logo=apple">
  <img alt="Apple Silicon" src="https://img.shields.io/badge/Apple%20Silicon-native-111111?style=flat-square">
  <a href="LICENSE">
    <img alt="Apache 2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square">
  </a>
</p>

<p align="center">
  <a href="https://ghosthub.ai"><strong>Website</strong></a>
  ·
  <a href="https://github.com/kenn-io/ghosthub/releases"><strong>Download</strong></a>
  ·
  <a href="https://ghosthub.ai/overview/"><strong>Overview</strong></a>
  ·
  <a href="https://ghosthub.ai/docs/"><strong>Docs</strong></a>
  ·
  <a href="https://ghosthub.ai/docs/changelog/"><strong>Changelog</strong></a>
  ·
  <a href="https://discord.gg/nEB7VaAnU9"><strong>Discord</strong></a>
</p>

<p align="center">
  <img
    src="https://raw.githubusercontent.com/kenn-io/ghosthub/refs/heads/website-assets/hero.png?asset=hero"
    width="960"
    alt="Ghosthub showing local and remote tmux, Herdr, and Zellij sessions alongside tmux-backed worktrees"
  >
</p>

Ghosthub is a dedicated Mac hub for local and remote multiplexers—not just a
terminal. Alongside tmux, Herdr, Rex, Zellij, and experimental Herdr Core
terminals, Ghosthub hosts non-terminal agent multiplexers like
[T3 Code](https://github.com/pingdotgg/t3code) in native macOS windows across
your Mac and SSH hosts. It replaces the workflow of juggling sessions
across a general-purpose terminal and browser tabs: opening a local shell,
running `ssh`, listing sessions, and reattaching by hand whenever a connection
drops. In Ghosthub, you pick a host and session in the sidebar and land straight
inside it without ever touching a local shell.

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

## What it does

- Manage tmux, Herdr, Rex, Zellij, and local or remote T3 Code threads across
  your Mac and SSH hosts in one labeled sidebar without opening a local shell.
- Search live and settled T3 Code threads across all reachable hosts with
  **Command-Shift-T**, create new threads and settle finished ones from the
  sidebar, open multiple threads side by side in native windows, and forward
  remote T3 servers automatically over SSH.
- Open local and remote sessions side by side in native Mac windows and tabs,
  and reconnect automatically after ordinary SSH drops.
- See when coding agents need attention (**Approval**, **Input**, **Done**, or
  **Working**) and sort waiting sessions to the top.
- Bring tmux sessions back after a host reboot and resume Claude Code, Codex,
  and Antigravity CLI (`agy`) conversations inside them.
- Paste Mac clipboard images with **Command-V** into local or remote tmux
  sessions, **Command-click** local or remote file paths to preview images,
  PDFs, and files in a Ghosthub Quick Look window without `scp`, search
  scrollback with **Command-F**, and preview tmux sessions in the sidebar.
- Create Git worktrees from branches or pull requests, register plain
  directories to browse nested folders, inspect changed files, and flag work to
  come back to.
- Jump straight to any session, host, project, or action with **Command-Shift-P**.
- Render attached sessions with libghostty 1.4.0, configured in Ghosthub's own
  `ghostty.conf` separate from Ghostty.app.

Take the [visual overview](https://ghosthub.ai/overview/) for a quick tour, or
read the [public guides](https://ghosthub.ai/docs/) for setup, controls, and
limits.

## Install and open a session

You need an Apple Silicon Mac running macOS 15 (Sequoia) or newer. Install
Ghosthub with Homebrew:

```sh
brew install kenn-io/tap/ghosthub
```

Or download the [latest stable DMG](https://github.com/kenn-io/ghosthub/releases/latest)
and drag **Ghosthub** into **Applications**.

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
