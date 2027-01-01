---
description: Manage local and remote tmux, Herdr, Rex, Zellij, and T3 Code sessions, plus experimental Herdr Core support, without juggling SSH tabs or touching a local shell.
icon: lucide/book-open
---

# Ghosthub documentation

Ghosthub is a native hub for local and remote multiplexers on macOS, Linux, and
Windows—not just a terminal. Instead of opening tabs in a general-purpose
terminal like iTerm2, Ghostty, or Kitty to SSH into machines, list sessions,
and reattach after drops, or juggling separate web apps for remote coding
agents, you pick a host and session in Ghosthub and land straight inside it.

It works with terminal multiplexers (tmux, Herdr, Rex, Zellij, and experimental
Herdr Core) alongside non-terminal agent multiplexers like T3 Code across your
local machine and SSH hosts, including sessions started by coding agents. Add
Git worktrees when you want a separate checkout and session for each task.

For a quick visual tour, start with the
[five-minute overview](https://ghosthub.ai/overview/).

These guides and screenshots track `main`. Features marked **Unreleased** are
newer than the latest stable download. See
[stable releases](/docs/getting-started/#stable-releases).

## Start here

| If you want to... | Read |
| --- | --- |
| Install Ghosthub and open your first session | [Getting Started](/docs/getting-started/) |
| See what changed in each release | [Changelog](/docs/changelog/) |
| Attach to tmux, Herdr, Rex, or Zellij, or manage sessions | [Sessions](/docs/sessions/) |
| Work with local and remote T3 Code threads | [T3 Code](/docs/t3-code/) |
| Preview local and remote files from terminal links | [Links and file previews](/docs/sessions/#paste-text-or-images-and-open-links) |
| Pick up work started by a tool or agent | [Agent sessions](/docs/sessions/#sessions-started-by-tools-and-agents) |
| Save a command for a new remote tmux session | [Launch profiles](/docs/launch-profiles/) |
| Connect a Mac, Linux, or experimental Windows host | [Remote Hosts](/docs/remote-hosts/) |
| Register a Git repository or create a worktree | [Projects and Worktrees](/docs/projects-worktrees/) |
| Use windows, tabs, the sidebar, or the Command Palette | [Windows and Navigation](/docs/windows-navigation/) |
| Change fonts, colors, shell behavior, or tmux themes | [Terminal Configuration](/docs/terminal-configuration/) |
| Find or customize a shortcut | [Keyboard Shortcuts](/docs/keyboard-shortcuts/) |
| Review anonymous usage reporting and local data | [Privacy](/docs/privacy/) |
| Fix a connection, multiplexer, or worktree problem | [Troubleshooting](/docs/troubleshooting/) |

## How Ghosthub organizes your work

A multiplexer keeps your shells, programs, or agent threads running when you
close a window or lose your connection. Ghosthub finds those sessions across
your machines, puts them in one sidebar, and reconnects when SSH drops. You can
run tmux, Herdr, Rex, Zellij, and T3 Code side by side on the same host.

- **Hosts** are your local machine (macOS, Linux, or Windows with optional
  WSL 2) and any machines you reach over SSH.
- **Sessions** are ordinary tmux sessions, running or stopped Herdr sessions,
  Herdr desktop terminals and tabs, Rex sessions, active Zellij sessions, or
  watched T3 Code threads on a host. They do not require a Git repository.
- **Projects** are Git repositories registered with [kwt](https://kwt.sh) on a
  host.
- **Worktrees** are separate branch checkouts inside a project, each paired with
  a kwt-managed tmux session.

Each multiplexer stays in charge of its own panes, layout, scrollback, key
bindings, and running programs. Closing a Ghosthub window or tab only detaches
and leaves your session running. To end a session, use a separate confirmed
**Kill Session…** or **Stop Session…** action.

![Ghosthub with local and remote sessions and project worktrees](/docs/assets/hero.png)

## Give these guides to your agent

Point your agent at [`llms.txt`](https://ghosthub.ai/llms.txt) so it can find
the right page. Every guide has both a web URL and a Markdown copy built from
the same source:

- `https://ghosthub.ai/docs/sessions/`
- `https://ghosthub.ai/docs/sessions.md`

Both versions contain the exact same commands, screenshots, and limits.
