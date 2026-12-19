# Documentation publishing

Ghosthub has two documentation sites: public guides for people using the app,
and engineering references for Kenn engineers and approved contributors. The
root README introduces Ghosthub and links to both.

## Where does a page belong?

| Content | Source | Published location |
| --- | --- | --- |
| Product landing page and five-minute tour | `website/src/` | [ghosthub.ai](https://ghosthub.ai/) and `/overview/` |
| User setup, tasks, limits, and troubleshooting | `website/docs/content/` | [ghosthub.ai/docs](https://ghosthub.ai/docs/) |
| Architecture, development, operations, and release steps | `docs/` | Engineering site built with `make docs-build` |
| Release history | `website/docs/content/changelog.md` | [ghosthub.ai/docs/changelog](https://ghosthub.ai/docs/changelog/) and Sparkle appcast notes |
| Product screenshots | Orphan `website-assets` branch | Synced into website and docs assets during the website build |

Give each topic one owning page. Keep exact steps and limits there and link to
it from summaries. The [public docs index](../website/docs/content/index.md)
routes users to tasks; the [engineering index](index.md) routes maintainers to
references. Follow the [writing guidance](#writing-guidance) below.

## Writing guidance

- Write for the person using or maintaining Ghosthub. Lead with the outcome,
  name who does what, use short sentences, and explain unfamiliar terms.
- Organize around reader questions. Put purpose and current behavior first;
  keep limits and future work separate. Include only sections the topic needs.
- Give each bullet one main idea. Use numbered steps for sequences, paragraphs
  for rationale, and tables or diagrams for comparisons and flows.
- State rules directly. Keep exact commands, field names, authorization checks,
  limits, and failure behavior intact when simplifying prose.
- Give each fact one owning page and link to it elsewhere. Update that section
  instead of appending a history of recent changes. Indexes should route
  readers, not repeat implementation status.
- Separate current behavior from approved unbuilt work, proposals, and old
  decisions. Keep rationale, approvals, and active exceptions with their
  removal conditions. Label superseded designs and keep them out of main nav.
- Keep the website, its Markdown companions, README, and engineering docs in
  sync. Distinguish the latest release from newer `main` behavior.
- Write changelogs and release notes in plain language: lead with what users
  can do or what works better, and include implementation details only when
  they explain a constraint or required user action.

## How public pages are published

Keep public Markdown files flat inside `website/docs/content/`. A file named
`sessions.md` generates both `/docs/sessions/` and `/docs/sessions.md`;
`index.md` generates `/docs/` and `/docs.md`. Both HTML and Markdown outputs
come from the same file, so never maintain a separate copy for agents.

Add every new public page to both `website/zensical.toml` and
`website/docs/llms.txt`. Reference screenshots as `/docs/assets/<filename>.png`
so links work from both HTML pages and Markdown copies (including `/docs.md`),
and register each filename in `website/scripts/sync-assets.sh` so production
builds cannot miss it.

The marketing site (`website/src/`) is kept publication-ready on `main` because
production deployments run only after a release is cut—do not add
**Unreleased** badges to landing-page copy for features shipping in the next
release. Public guides (`website/docs/content/`) track `main`: label features
not yet shipped in a release as **Unreleased**, link to the changelog, and keep
download links pointed at the latest stable release. Never hardcode the current
version number in guides; `RELEASE_VERSION` owns it. See [Release](release.md)
when preparing or publishing binaries.

## Checking documentation changes

Build the engineering docs from the repository root:

```sh
make docs-build
```

Check and build the public site from `website/`:

```sh
pnpm install --frozen-lockfile
pnpm check
pnpm lint
pnpm test
pnpm build
pnpm test:browser
```

The website build runs Zensical in strict mode, copies the changelog, and checks
that every page has both HTML and Markdown outputs. After building, open
changed pages at desktop and mobile widths, follow their links, and inspect
screenshots at full resolution.

For local previews, run `make docs-serve`, `make site-docs-serve`, or `pnpm dev`
inside `website/`.

CI runs the shared
[first-paint check](https://github.com/kenn-io/actions/tree/main/first-paint) on
the built website, both docs sites, and the Rust web UI. It fails if a page can
paint before its stylesheets and fonts load. Website and docs pages embed their
fonts in a render-blocking stylesheet and inline `hold-first-paint.js` right
after `<meta charset>` (the Rust web UI uses system fonts only and needs
neither). Both Zensical sites share `website/docs/overrides/` for that script,
its template, and the embedded Inter and JetBrains Mono faces; keep the theme's
Google Fonts loading off (`font = false`). To run the check locally, set up a
`kenn-io/actions` checkout per its README and run
`node <checkout>/first-paint/check-first-paint.mjs --dist <built site>`.

## Refreshing screenshots and deploying

Update the public user guides (`website/docs/content/`) whenever a user-facing
workflow changes. For screenshots, follow [website/README.md](../website/README.md):
use deterministic demo fixtures with synthetic data (never expose real account,
host, project, or session data), inspect every outgoing image at full
resolution, and publish screenshot binaries to the orphan `website-assets`
branch. Regenerate screenshots only at feature acceptance and PR time, and only
when accepted visuals actually changed (copy, accessibility, and non-visual
changes do not need new captures). Pushing `website-assets` alone does not
deploy the site.

## Design documents

Keep maintained references focused on current behavior. Clearly label approved
unbuilt work and proposals, and link them from the separate section in
[docs/index.md](index.md). Keep decisions, approvals, and active exceptions
with their removal conditions, and keep superseded designs outside main
navigation.

Agent instructions live in the root [AGENTS.md](../AGENTS.md), with
[CLAUDE.md](../CLAUDE.md) symlinked to it.

## Check page metadata

Follow [Kit's OKF profile](https://github.com/kenn-io/kit/blob/main/docs/adopting-docs.md)
for the header. Update `generated.at` in UTC when the content changes.
Rewrapping text alone needs no new timestamp. README files and third-party
notices under `LICENSES/` are exempt.

Stage your changes, including new pages, then run `make docs-frontmatter`.
The prek hook runs the same check. With Go 1.27.5 or newer on PATH (see
`mise.toml`), `go run` fetches Kit's `go.kenn.io/kit/cmd/kennlint@v0.71.0`
on first use. You can run this check without building the Swift app.
