# ghosthub.ai

Astro static site for the Ghosthub landing page, five-minute overview, and
public user guides, built into `website/dist/` with redirects and `/_astro/`
cache headers in `website/vercel.json`.
`.github/workflows/website.yml` runs CI only (`check`, `lint`, `test`, `build`)
and does not deploy.

See [Documentation publishing](../docs/README.md) for page ownership, URLs,
release labels, and required checks. Public guides live in `docs/content/`;
engineering references live in repository-root `docs/`.

```sh
pnpm install --frozen-lockfile
pnpm dev           # local dev server
pnpm check         # Astro type-check
pnpm lint          # oxlint
pnpm test          # vitest unit tests
pnpm build         # production build to dist/
pnpm test:browser  # scrollbar layout tests against dist/ (needs Chrome and a build)
```

The docs build runs `uv` from `PATH`. `mise install` at the repository root
installs the release recorded in `mise.lock`, and
[activating mise](https://mise.jdx.dev/getting-started.html) in your shell puts
it on `PATH`. The changelog lives at `docs/content/changelog.md`. To preview
just the public docs:

```sh
uv run --project docs --frozen zensical serve --config-file zensical.toml
```

Site-wide constants (repo slug, Discord invite, Homebrew command) live in
`src/config.ts`.

## Deployment

Production deployments of `ghosthub.ai` run through the external publishing
pipeline after a release is cut or screenshots are refreshed. The pipeline
builds `website/dist/` with `pnpm build` and publishes that static output with
`website/vercel.json`. There is no local deploy command in this repository.

## Product screenshots

`src/assets/*.png` is gitignored. Screenshot binaries live on the orphan
`website-assets` branch and `scripts/sync-assets.sh` materializes them
automatically during `pnpm dev`, `pnpm check`, and `pnpm build`. Placeholders
are generated only when `SYNC_ASSETS_ALLOW_PLACEHOLDER` is set; production
builds require the full real set. Fetched assets get local checksum sidecars so
an offline production build can never reuse unmarked placeholders.

Use the synthetic demo in `demo/` for the main capture set. It requires a built
`Ghosthub.app`, tmux, and Docker (the Docker remote listens on loopback port
2201). Set `GHOSTHUB_DEMO_APP` if your bundle is not at
`dist/release/Ghosthub.app`. `shoot.sh` drives only the staged app and leaves
your regular Ghosthub instance alone:

```sh
cd website/demo
./stage.sh && ./run.sh
GHOSTHUB_DEMO_SKIP_SESSION_PREVIEWS=1 ./shoot.sh /tmp/ghosthub-website-assets
GHOSTHUB_DEMO_SESSION_PREVIEW_MODE=always-live ./run.sh
GHOSTHUB_DEMO_ALWAYS_LIVE_PREVIEW_ONLY=1 ./shoot.sh /tmp/ghosthub-website-assets
GHOSTHUB_DEMO_EXE_ACCOUNTS=1 ./run.sh
GHOSTHUB_DEMO_EXE_ONLY=1 ./shoot.sh /tmp/ghosthub-website-assets
GHOSTHUB_DEMO_HERDR_CORE=1 ./run.sh
GHOSTHUB_DEMO_HERDR_CORE_ONLY=1 ./shoot.sh /tmp/ghosthub-website-assets
GHOSTHUB_DEMO_REX=1 GHOSTHUB_DEMO_REX_BINARY=/path/to/rex ./run.sh
GHOSTHUB_DEMO_REX_ONLY=1 ./shoot.sh /tmp/ghosthub-website-assets
./teardown.sh   # always run to stop demo processes and clean up scratch state
```

Capture Settings panes, project recovery, worktree flags, and the
launch-profile sheet directly from SwiftUI views with synthetic data (run from
the repository root):

```sh
make screenshot-settings SCREENSHOT_DIR=/tmp/ghosthub-website-assets
make screenshot-project-recovery SCREENSHOT_PATH=/tmp/ghosthub-website-assets/guide-project-recovery.png
make screenshot-worktree-flags SCREENSHOT_DIR=/tmp/ghosthub-worktree-flags
make screenshot-directory-browser SCREENSHOT_DIR=/tmp/ghosthub-directory-browser
GHOSTHUB_T3_DEMO_BASE_DIR=/tmp/t3-demo/t3-home GHOSTHUB_T3_DEMO_THREAD_ID=<thread-id> \
  make screenshot-t3 SCREENSHOT_DIR=/tmp/ghosthub-website-assets
website/demo/render-launch-profile.sh /tmp/ghosthub-website-assets/docs-launch-profiles.png
```

- Run `make screenshot-settings` after the demo capture so it uses the matching
  host list alongside Keyboard and Privacy views (it opens test windows only;
  no host discovery or terminal processes run). It also writes
  `guide-welcome.png` and `guide-agent-hooks.png` from synthetic hook status.
- `make screenshot-worktree-flags` exercises real sidebar actions with isolated
  preferences and writes `worktree-flags-light.png` and
  `worktree-flags-dark.png`. Publish the dark capture as
  `guide-worktree-flags.png`.
- The directory browser renderer exercises nested registrations and cached
  reopening in the real sidebar with synthetic data. It exports
  `guide-directory-browser.png` and `guide-directory-browser-light.png`.
- `GHOSTHUB_DEMO_REX=1` starts a private Rex server with synthetic sessions on
  a socket in the demo scratch directory, so your own Rex sessions never
  appear. Point `GHOSTHUB_DEMO_REX_BINARY` at the `rex` command inside a Rex
  1.0+ `Rex Server.rex` bundle (CI's GA Rex job stages the same one).
- The staged demo app uses its own OpenSSH config, known-hosts file, and tmux
  socket directory (its tmux wrapper restores that directory for kwt commands
  that clear `TMUX_TMPDIR`). Because the controller captures its own process,
  it needs neither Accessibility nor Screen Recording permission.
- The controller also accepts `next-sibling`, `previous-sibling`, and
  `close-session` to test default shortcuts against the staged window.

Before publishing, inspect every changed screenshot at full resolution and
check its metadata for private data. Keep native window and tab controls
visible. Add any new filenames to `scripts/sync-assets.sh` and commit the PNGs to
the orphan `website-assets` branch (never to the app branch). Pushing
`website-assets` alone does not publish the site; trigger the external
publishing pipeline when ready to deploy the refreshed screenshots.
