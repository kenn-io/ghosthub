# Ghosthub Agent Guide

Instructions for coding agents working in Ghosthub (macOS Swift/libghostty app plus an in-progress Windows/Linux Rust/GPUI port). Rely on hooks and CI (`prek`, `make format-check`, `make swift-warning-check`, `make rust-check`, `make docs-build`) for mechanical checks, and read the owning guide before editing a specialized area.

## Where to Read Next

| When touching... | Read first |
| --- | --- |
| Product model, windows, sidebar, state ownership, repo layout | [Architecture](docs/architecture.md), [Source layout](docs/architecture.md#source-layout) |
| Terminal ownership, tmux/Herdr/Zellij/Rex attachment, shell startup, reconnect | [Terminal sessions](docs/terminal-sessions.md), [Backend terminals](docs/terminal-sessions.md#backend-terminals) |
| Security boundaries, trust assumptions, PR workspace isolation | [Threat model](docs/threat-model.md) |
| Windows/Linux Rust port, crate boundaries, license policy (`rust/deny.toml`) | [Windows and Linux Rust Port](docs/rust-port.md) |
| Loopback web UI wire contract and security (Rust) | [Web UI](docs/web-ui.md) |
| Local setup, build/test commands, test suite policy, SSH/Docker fixtures, CI | [Quick start](docs/quickstart.md), [Development](docs/development.md) |
| Packaging, signing, notarization, `KWT_REVISION`/`KWT_GO_VERSION`, releases | [Release](docs/release.md) |
| Engineering/public docs, writing style, screenshots (`website-assets`), deploy | [docs/README.md](docs/README.md), [website/README.md](website/README.md) |

## Build and Test

- **Makefile & Python**: Prefer Makefile targets over long raw commands (add a target when a command is worth repeating). Use `uv` for all Python tooling and tests (never bare `python`, `pip`, or ad hoc virtualenvs). Keep Python tests in `tools/tests/` (`Tests/` is Swift-only); run `make python-test` and `make docs-build` (strict Zensical build).
- **Swift macOS app**: Never leave the build broken. When touching Swift app code, terminal integration, `Package.swift`, or bootstrap logic, `make build` must pass before ending the turn. Run tests with `make swift-test` (narrow via `SWIFT_TEST_FILTER=...`), `make swift-warning-check`, and `make format` (pinned in `mise.toml`; `prek` runs formatting and macOS warning checks).
- **Essential workflows**: Run `make test-essential-workflows` when changing kwt inventory, host resolution, tmux/Herdr/Zellij discovery, or native session attachment.
- **Terminal regression gate**: Whenever touching terminal startup, shell environment, config layering, libghostty bootstrap, key handling, or remote terminal logic, run all four: `make test-libghostty-bootstrap`, `make python-test`, `make swift-test`, and `make build` (see [Verification](docs/terminal-sessions.md#verification) for interactive shell smoke coverage).
- **Rust port (`rust/`)**: Run `make rust-check`, `make rust-build`, and `make rust-deny`. Rust-port work never modifies Swift sources, Swift tests, `Package.swift`, or macOS workflows.
- **Critical test isolation**:
  - Never hand-run a kwt command that can create a tmux session (such as `kwt open`), even with scratch `KWT_HOME` and `TMUX_TMPDIR`—kwt ignores `TMUX_TMPDIR` and runs its `kwt` server under `/tmp`, leaking into the user's real server. Write a contract test and run `make test-kwt-contract` instead.
  - Swift tests starting a real tmux server must use `TestTmuxServer` and run under `tools/run_swift_tests.sh`.
  - Tests creating a `TerminalSurfaceView` (directly or via a coordinator) must own it through teardown and await `shutdown()` before exiting.

## Core Invariants

- **Backend ownership & no reconstruction**: tmux, Herdr, Zellij, and Rex own panes, layouts, history, key bindings, and process lifetimes; Ghosthub owns discovery, local/SSH client attachment, keepalives, reconnect, and confirmed destruction. Never use `tmux -CC` or reconstruct backend state in Swift or Rust. Closing a view detaches only.
- **Discovery authority & no filesystem scanning**: kwt owns project, worktree, and directory identity plus exact tmux session names; direct multiplexer queries supply standalone sessions; missing Herdr/Zellij installs are silent; Ghosthub has no Middleman dependency. Remote projects register only from explicit user-supplied paths via kwt—never scan remote filesystems or edit kwt config.
- **Terminal parity (hard constraint)**: Match normal macOS terminal startup and keybindings while staying isolated from Ghostty.app (`~/.config/ghosthub/ghostty.conf`; mutable app state under `~/.ghosthub/`). Keep libghostty's upstream login-shell startup and shell integration (never disable shell integration or pin `shell-integration-features` as a workaround), keep `TERM_PROGRAM=ghosthub`, and strip launcher `EDITOR`/`VISUAL`. Bump `requiredLibghosttyBootstrapVersion` in `Package.swift` whenever bootstrap patches change. See [Shell startup rules](docs/terminal-sessions.md#shell-startup-rules).
- **No database migrations (pre-1.0)**: Until the first production release, update `Sources/Persistence/DatabaseSchema.swift`, bootstrap paths, fixtures, and tests directly instead of adding migrations.
- **Concurrency & cross-platform parity**: Before porting workflows or helpers between macOS Swift and Rust, or between `LocalHost` and `RemoteTmuxHost`, inspect reference concurrency guards (`actor`, `Mutex`, queues, fences, cancellation) and failure-recovery paths; carry each invariant over or explain in the PR why it does not apply. Mutating steps reached by concurrent work on a shared handle, path, or remote host must serialize overlapping calls and have cold-start overlapping-caller test coverage.
- **Synthetic data & single version source**: Tracked tests, fixtures, docs, and screenshots must use synthetic data only (never real account, host, project, or session data). `RELEASE_VERSION` is the single source of the current release version outside dated changelog entries and tags; scripts, Makefiles, workflows, tests, and docs read `RELEASE_VERSION` or use `X.Y.Z`.

## Code Conventions

- **Naming**: Pick the shortest clear name; omit redundant `Ghosthub` prefixes when the module or directory gives context (`HostProtocolTests`, not `GhosthubHostProtocolTests`). Use `Libghostty...` for Ghosthub wrappers; reserve `Ghostty` for upstream Ghostty, Ghostty.app, its license/config format, or upstream APIs (`GhosttyKit`, `ghostty_surface_t`). Say Ghosthub embeds `libghostty`, never Ghostty. Clean up naming drift in touched files.
- **Testing**: Test observable behavior and real security or operational contracts—never assert source-file strings or ordering just to restate the implementation. Use Swift Testing (`import Testing`) for new Swift tests unless AppKit, SwiftUI, libghostty, or UI/smoke harnesses require XCTest. See [Test suite policy](docs/development.md#test-suite-policy).
- **Shell safety**: Use non-interactive flags (`cp -f`, `mv -f`, `rm -f`, `rm -rf`) so commands never hang on prompts.

## Documentation

Update `docs/architecture.md` when architectural assumptions change, `docs/release.md` when packaging, signing, or notarization changes, and public user guides (`website/docs/content/`) when user-facing workflows change. Follow [docs/README.md](docs/README.md) for writing rules, checks, and screenshot refresh policy (`website-assets` only when accepted visuals change).

## Git and PR Rules

1. Complete every step in a multi-step request without stopping (e.g., branching, committing, opening a PR).
2. Never commit directly to `main` or `master`—use a task branch, commit every code- or doc-producing turn before responding, and push completed task-branch commits to their configured remote. Never amend or force-push unless explicitly requested.
3. Open pull requests on `https://github.com/kenn-io/ghosthub` only when explicitly asked; never merge PRs. Never poll or watch GitHub Actions unless explicitly asked.
4. Keep local planning docs out of PRs (`.superpowers/` is gitignored; remove any `docs/superpowers/` files before pushing).
5. State in every PR description whether it delivers a user-facing benefit or a developer experience improvement, using short, scannable plain-language bullets leading with concrete outcome and constraints. Avoid dev-history narration and boilerplate headings ("Changes", "Validation", "Tests", "Verification"); mention unusual validation inline only when helpful.
6. Rust-port PRs must use the `rust-port` title scope (e.g., `feat(rust-port): open imported PR worktrees over SSH`) and attach visually inspected screenshots made with synthetic session data.

### Commit messages

Use Conventional Commits (`type(scope): summary`, with `!` and a `BREAKING CHANGE:` footer for breaking changes) for commits and PR titles—PRs squash-merge and `tools/check_pr_title.py` enforces the format (`feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `build`, `ci`, `chore`; add `rust-port` manually when applicable). Because release notes come from `website/docs/content/changelog.md` rather than commit types, every `feat`, `fix`, or `perf` PR must add a plain-language entry under `## [Unreleased]` (or `## Rust port (in development)` for unshipped `rust-port` changes).

## Issue Tracking

- Use `kata` (bound via `.kata.toml`) as the sole work tracker—no markdown TODO lists or parallel trackers. Run `kata quickstart` for CLI usage, pass `--json`, and use `--idempotency-key` on `kata create`. Never run `kata delete` or `kata purge` without explicit instruction.
- **Allowed labels**: `area:{host,ui,infra,docs,remote,tests}`, `priority:{p1,p2,p3}`, `epic`, `bug`, `enhancement`. Do not invent new label prefixes without updating this file.
- **Epics**: label the parent `epic`, list children in a markdown checklist in its body, link each child with `kata edit <child> --parent <epic>`, and update the checklist when closing a child.
