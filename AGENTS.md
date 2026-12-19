# Ghosthub Agent Guide

Ghosthub is a **native hub for local and remote terminal multiplexers**—a macOS
SwiftUI/AppKit app embedding `libghostty`, alongside an in-progress Windows and
Linux Rust/GPUI port embedding `libghostty-vt` (with a loopback web UI).

It exists as an alternative to juggling SSH and multiplexer tabs inside a
general-purpose terminal like iTerm2, Ghostty, or Kitty. Instead of opening a
local shell, running `ssh`, listing sessions, and reattaching by hand whenever a
connection drops, users pick a host and session in one sidebar and land straight
inside it across their local machine and SSH hosts without touching a local
shell.

## Mental Model and Architecture

Ghosthub treats four workflows as first-class:

- **tmux:** create or attach to any session on configured hosts and restore
  sessions kwt saved before a reboot.
- **Herdr and Rex:** manage Herdr TUI sessions, read-only Herdr desktop
  (`herdr-core`) tabs/terminals on macOS, and full Rex 1.0+ sessions (window
  tabs, tiled/floating panes, rename/close/kill lifecycle, and OSC 7501 Program
  Status agent badges) over pinned `kwt rex` on macOS alongside remote Rex
  windows on Rust Linux.
- **Zellij:** create, attach to, or kill active Zellij sessions (without
  resurrecting or managing exited sessions).
- **Git worktrees and directories (optional):** create tmux-backed branch and
  GitHub pull-request worktrees or browse registered plain directories through
  kwt. Ghosthub remains fully useful without Git or worktrees.

### How the system fits together

- **Hosts, sessions, and scenes:** Every machine—local Mac, Linux/macOS SSH
  host, or experimental native Windows/psmux host—is a **Host**. Under each
  host, one unified labeled session list displays standalone tmux, Herdr TUI,
  Herdr Core, Rex, Zellij, and (on macOS) watched T3 Code thread sessions, with
  a **Projects** group underneath for kwt-managed repositories, worktrees, and
  registered directories. On macOS, Ghosthub discovers local and SSH-forwarded
  T3 Code servers for the compact **T3** Thread Finder (`Cmd-Shift-T`) and
  renders explicitly watched threads (`StateHome/t3-watchlist.json`) in isolated
  per-host `WKWebView` panes. Each window or native tab (`Scene`) holds at most
  one active interactive view; previously opened tmux clients can stay retained
  and noninteractive for previews without opening a second client, and a
  host-scoped **Console Panel** stays independent of the active worktree.
- **Why backends stay in charge:** tmux, Herdr, Zellij, and Rex own their own
  windows, tabs, panes, layouts, scrollback, key bindings, and process
  lifetimes. Ghosthub owns discovery, local/SSH client attachment, keepalives,
  reconnect, and confirmed destruction. Because Ghosthub attaches through normal
  clients rather than using `tmux -CC` or reconstructing backend state in Swift
  or Rust, closing a view detaches safely without killing running programs, and
  ending a session always requires an explicit confirmed kill or stop action.
- **Why discovery and registration stay decoupled:** kwt's machine-readable CLI
  owns project, worktree, and directory identity plus exact tmux session names
  (packaged builds bundle pinned kwt locally and auto-install the matching
  helper under `~/.ghosthub/` on POSIX SSH hosts). Direct multiplexer queries
  independently supply standalone sessions, missing Herdr/Zellij installs stay
  silent, and Ghosthub has no Middleman dependency. Remote hosts register
  projects only from explicit user-supplied paths via kwt—never by scanning
  remote filesystems or editing kwt config.
- **Repository shape:**
  - `Sources/` and `Tests/`: SwiftPM macOS app (`App`, `UI`, `Settings`,
    `Workspace`, `Persistence`, `Terminal` for `libghostty`, `TerminalSupport`
    for config/bootstrap/split containers without linking `libghostty`,
    `Transport`, `Tmux`, `Herdr`, `BackendTerminal`, `Zellij`).
  - `rust/` and `contracts/`: Windows/Linux Rust + GPUI workspace and shared
    behavioral fixtures. Swift and Rust share contracts and product semantics,
    not a shared runtime or live database; Rust-port work never modifies Swift
    sources, `Package.swift`, or macOS workflows.
  - `tools/` and `tools/tests/`: `uv`-managed Python build, bootstrap
    (`libghostty` / `libghostty-vt`), and packaging tooling.
  - `docs/` and `website/`: internal engineering guides and the public
    `ghosthub.ai` site, user guides, and changelog.

Follow [Kit’s OKF profile](https://github.com/kenn-io/kit/blob/main/docs/adopting-docs.md)
for Markdown. Stage new files and run `make docs-frontmatter` before committing.

## Where to Read Next

Rely on hooks and CI (`prek`, `make format-check`, `make swift-warning-check`,
`make rust-check`, `make docs-build`) for mechanical enforcement, and read the
owning guide before editing a specialized subsystem:

| When touching... | Read first |
| --- | --- |
| Product model, windows, sidebar, state ownership, full source layout | [Architecture](docs/architecture.md), [Source layout](docs/architecture.md#source-layout) |
| Terminal ownership, tmux/Herdr/Zellij/Rex attachment, T3 Code threads, shell startup, reconnect | [Terminal sessions](docs/terminal-sessions.md), [Backend terminals](docs/terminal-sessions.md#backend-terminals), [T3 Code threads](docs/terminal-sessions.md#t3-code-threads) |
| Security boundaries, trust assumptions, PR workspace isolation | [Threat model](docs/threat-model.md) |
| Windows/Linux Rust port, crate boundaries, license policy (`rust/deny.toml`) | [Windows and Linux Rust Port](docs/rust-port.md) |
| Loopback web UI wire contract and security (Rust) | [Web UI](docs/web-ui.md) |
| Local setup, build/test commands, test suite policy, SSH/Docker fixtures, CI | [Quick start](docs/quickstart.md), [Development](docs/development.md) |
| Packaging, signing, notarization, `KWT_REVISION`/`KWT_GO_VERSION`, releases | [Release](docs/release.md) |
| Engineering/public docs, writing style, screenshots (`website-assets`), deploy | [docs/README.md](docs/README.md), [website/README.md](website/README.md) |

## Core Invariants

- **Terminal parity (highest-risk boundary):** Attached sessions must behave
  like a normal macOS terminal while staying isolated from Ghostty.app
  (`~/.config/ghosthub/ghostty.conf` for config; mutable app state under
  `~/.ghosthub/`). Keep libghostty's upstream login-shell startup and shell
  integration (disabling shell integration breaks zsh startup, and pinning
  `shell-integration-features` as a workaround masks real bugs), keep
  `TERM_PROGRAM=ghosthub`, and strip launcher `EDITOR`/`VISUAL` (leaking them
  switches zsh keymaps and breaks `Ctrl-A`/`Ctrl-E`/`Ctrl-K`/`Option-D`). Fix
  terminal bugs at the shell-startup or environment boundary before changing
  AppKit key handling, and bump `requiredLibghosttyBootstrapVersion` in
  `Package.swift` whenever bootstrap patches change. See
  [Shell startup rules](docs/terminal-sessions.md#shell-startup-rules).
- **Pre-1.0 persistence:** Until the first production release, do not add
  database migrations—update `Sources/Persistence/DatabaseSchema.swift`,
  bootstrap paths, fixtures, and tests directly.
- **Concurrency and cross-platform parity:** Dropping a lock or fence during a
  port has caused real races (for example, concurrent remote provisioning).
  Before porting workflows or helpers between macOS Swift and Rust, or between
  `LocalHost` and `RemoteTmuxHost`, inspect reference concurrency guards
  (`actor`, `Mutex`, queues, fences, cancellation) and failure-recovery paths;
  carry each invariant over or explain in the PR why it does not apply. Any
  mutating step reached by concurrent work on a shared handle, path, or remote
  host must serialize overlapping calls and have cold-start overlapping-caller
  test coverage.
- **Synthetic data and single version source:** Tracked tests, fixtures, docs,
  and screenshots must use synthetic data only—never real account, host,
  project, or session data. `RELEASE_VERSION` is the single source of the
  current release version outside dated changelog entries and tags; scripts,
  Makefiles, workflows, tests, and docs read `RELEASE_VERSION` or use `X.Y.Z`.

## Build and Test

- **Makefile and Python:** Prefer Makefile targets over long raw commands (add a
  target when a command is worth repeating). Use `uv` for all Python tooling and
  tests (never bare `python`, `pip`, or ad hoc virtualenvs). Keep Python tests
  in `tools/tests/` (`Tests/` is Swift-only); run `make python-test` and
  `make docs-build` (strict Zensical build).
- **Swift macOS app:** Never leave the build broken. When touching Swift app
  code, terminal integration, `Package.swift`, or bootstrap logic, `make build`
  must pass before ending the turn. Run `make swift-test` (narrow via
  `SWIFT_TEST_FILTER=...`), `make swift-warning-check`, and `make format`
  (pinned in `mise.toml`; `prek` runs formatting and macOS warning checks).
- **Essential workflows:** Run `make test-essential-workflows` when changing kwt
  inventory, host resolution, tmux/Herdr/Zellij discovery, or native session
  attachment.
- **Terminal regression gate:** Whenever touching terminal startup, shell
  environment, config layering, libghostty bootstrap, key handling, or remote
  terminal logic, run all four: `make test-libghostty-bootstrap`,
  `make python-test`, `make swift-test`, and `make build` (see
  [Verification](docs/terminal-sessions.md#verification) for interactive shell
  smoke coverage).
- **Rust port (`rust/`):** Run `make rust-check`, `make rust-build`, and
  `make rust-deny`.
- **Critical test isolation:**
  - Never hand-run a kwt command that can create a tmux session (such as
    `kwt open`), even with scratch `KWT_HOME` and `TMUX_TMPDIR`. Because kwt
    ignores `TMUX_TMPDIR` and runs its `kwt` server under `/tmp`, the session
    leaks onto the user's real server. Write a contract test and run
    `make test-kwt-contract` instead.
  - Swift tests starting a real tmux server must use `TestTmuxServer` and run
    under `tools/run_swift_tests.sh`.
  - Tests creating a `TerminalSurfaceView` (directly or via a coordinator) must
    own it through teardown and await `shutdown()` before exiting so shells do
    not outlive the test.

## Code and Documentation Conventions

- **Naming:** Pick the shortest clear name and omit redundant `Ghosthub`
  prefixes when the module or directory gives context (`HostProtocolTests`, not
  `GhosthubHostProtocolTests`). Use `Libghostty...` for Ghosthub wrappers;
  reserve `Ghostty` for upstream Ghostty, Ghostty.app, its license/config
  format, or upstream APIs (`GhosttyKit`, `ghostty_surface_t`). Say Ghosthub
  embeds `libghostty`, never Ghostty, and clean up naming drift in touched
  files.
- **Testing:** Test observable behavior and real security or operational
  contracts—never assert source-file strings or ordering just to restate the
  implementation. Use Swift Testing (`import Testing`) for new Swift tests
  unless AppKit, SwiftUI, libghostty, or UI/smoke harnesses require XCTest (see
  [Test suite policy](docs/development.md#test-suite-policy)).
- **Shell safety:** Use non-interactive flags (`cp -f`, `mv -f`, `rm -f`,
  `rm -rf`) so commands never hang on prompts.
- **Documentation:** Update `docs/architecture.md` when architectural
  assumptions change, `docs/release.md` when packaging, signing, or notarization
  changes, and public user guides (`website/docs/content/`) when user-facing
  workflows change. Follow [docs/README.md](docs/README.md) for writing rules,
  checks, and screenshot refresh policy (`website-assets` only when accepted
  visuals change).

## Git, PRs, and Issue Tracking

- Complete every step in a multi-step request without stopping (e.g., branching,
  committing, opening a PR).
- Never commit directly to `main` or `master`—use a task branch, commit every
  code- or doc-producing turn before responding, and push completed task-branch
  commits to their configured remote. Never amend or force-push unless
  explicitly requested.
- Open pull requests on `https://github.com/kenn-io/ghosthub` only when
  explicitly asked; never merge PRs, and never poll or watch GitHub Actions
  unless explicitly asked.
- Keep local planning docs out of PRs (`.superpowers/` is gitignored; remove any
  `docs/superpowers/` files before pushing).
- State in every PR description whether it delivers a user-facing benefit or a
  developer experience improvement, using short, scannable plain-language
  bullets leading with concrete outcome and constraints. Avoid dev-history
  narration and boilerplate headings ("Changes", "Validation", "Tests",
  "Verification"); mention unusual validation inline only when helpful.
- Rust-port PRs must use the `rust-port` title scope (e.g.,
  `feat(rust-port): open imported PR worktrees over SSH`) and attach visually
  inspected screenshots made with synthetic session data.

### Commit messages

Use Conventional Commits (`type(scope): summary`, with `!` and a
`BREAKING CHANGE:` footer for breaking changes) for commits and PR titles—PRs
squash-merge and `tools/check_pr_title.py` enforces the format (`feat`, `fix`,
`perf`, `refactor`, `test`, `docs`, `build`, `ci`, `chore`; add `rust-port`
manually when applicable). Because release notes come from
`website/docs/content/changelog.md` rather than commit types, every `feat`,
`fix`, or `perf` PR must add a plain-language entry under `## [Unreleased]` (or
`## Rust port (in development)` for unshipped `rust-port` changes).

### Issue tracking (`kata`)

Use `kata` (bound via `.kata.toml`) as the sole work tracker—no markdown TODO
lists or parallel trackers. Run `kata quickstart` for CLI usage, pass `--json`,
and use `--idempotency-key` on `kata create`. Never run `kata delete` or
`kata purge` without explicit instruction.

- **Allowed labels:** `area:{host,ui,infra,docs,remote,tests}`,
  `priority:{p1,p2,p3}`, `epic`, `bug`, `enhancement`. Do not invent new label
  prefixes without updating this file.
- **Epics:** label the parent `epic`, list children in a markdown checklist in
  its body, link each child with `kata edit <child> --parent <epic>`, and update
  the checklist when closing a child.
