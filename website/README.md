# NetChronicle website

`website/` is a small, dependency-free **static documentation and explainer site**. It describes
the temporal graph model and renders repository Markdown (project READMEs, API contract,
architecture, research notes, examples and the console guide) in the browser.

It is **not** a client for the NetChronicle API. The hero canvas and timeline are illustrative,
hard-coded frames (six demo nodes and three snapshots), not live data. There is no build step,
no bundler, no external font/CDN request and no server-side code in this directory.

The complete interactive UI is the existing **Topcoat console** in [`frontend/`](../frontend/README.md):
a Rust server-rendered app with 10 pages covering all 19 JSON endpoints, which calls the engine
server-side. There is no plan to build a second UI inside `website/`. Embedding live console data
in this static site is a Backlog idea only — see
[`docs/remediation-tasks.md`](../docs/remediation-tasks.md).

## Start the site

Run this **from the repository root**, not from `website/`:

```bash
python3 -m http.server 8000
```

Then open <http://127.0.0.1:8000/website/>. Stop the server with Ctrl+C.

Why the repository root: `app.js` fetches Markdown through page-relative paths such as
`../README.md`, `../docs/api.md`, `../examples/README.md` and `../frontend/README.md` — those files
live above `website/`. A plain `python3 -m http.server` rooted at the repository is enough; the
engine (`nc-server`) has no static-file route.

Use the trailing slash on `/website/`, and do not open `index.html` directly from the filesystem
(`file://` blocks `fetch()`). Any HTTP server rooted at the repository works as long as it serves
the files above `website/`.

Routing is hash-based, so every view is the same static `index.html` and no server rewrite or 404
fallback is required:

| Hash route | View |
|---|---|
| `#home` (default, or no hash) | Overview / hero page |
| `#docs/api` (default for `#docs`) | HTTP API |
| `#docs/readme-en`, `#docs/readme-zh` | Project README, English / Chinese |
| `#docs/architecture` | Storage and query architecture |
| `#docs/console` | Console guide (`frontend/README.md`) |
| `#docs/research-synthesis`, `#docs/research-aeong`, `#docs/research-aletheia`, `#docs/research-vmware` | Design research |
| `#examples/sweep` (default for `#examples`) | `examples/sweep.json` |
| `#examples/guide` | `examples/README.md` |
| `#examples/smoke` | `examples/smoke.ps1` (PowerShell smoke test) |
| `#examples/smoke-sh` | `examples/smoke.sh` (bash + Python 3 smoke test) |

Unknown `#docs/...` ids fall back to the HTTP API page; unknown `#examples/...` ids fall back to
the sweep.

## The console is the full interactive UI

```bash
cd frontend
./scripts/dev.sh
# Console : http://127.0.0.1:<port>
# Backend : http://127.0.0.1:<port>
```

`scripts/dev.sh` builds what is missing, starts the engine with a fresh data directory, seeds the
canonical 2024 demo scenario and stays in the foreground until Ctrl+C. Use
`./scripts/stack.sh up|status|down` to manage the same stack without staying attached. The console
requires Rust 1.99+ (Topcoat 0.12.1); Python 3 is used by the seed script. Full details, page
routes, configuration and tests are in [`frontend/README.md`](../frontend/README.md), which the
website renders under **Docs → Console guide** (`#docs/console`).

| Layer | Entry | What it does |
|---|---|---|
| Static website (this directory) | `python3 -m http.server 8000` → `/website/` | Explainer + docs browser; no API calls; illustrative canvas/timeline |
| Full interactive UI | `cd frontend && ./scripts/dev.sh` | Topcoat console: 10 pages, all 19 JSON endpoints, writes/seed/jobs; calls the backend server-side |
| API-only smoke test | `examples/smoke.sh` or `examples/smoke.ps1` | Seeds `examples/sweep.json` against a bare engine and asserts the five query shapes |
| Console HTTP regression | `cd frontend && ./scripts/smoke.sh` | 253 checks against a real backend + console stack (260 with `NC_API_TOKEN`) |
| Console browser E2E | `cd frontend && ./scripts/e2e.sh` | 49 Playwright tests (48 pass + 1 auth-only skip default; 47/47 auth specs 01–04) against a real seeded stack |
| Canonical console seed | `python3 frontend/scripts/seed-canonical.py --verify` | 2024 demo scenario used by the console |

The website, examples and console do not duplicate each other: this site explains, the console is
the interface, and the smoke layers verify different contracts (API-only vs. full UI stack).

## Files and links

| File | Role |
|---|---|
| [`index.html`](index.html) | Static shell: header/nav/language switch, `#main`, `#site-footer` mount points |
| [`app.js`](app.js) | Hash router, EN/ZH copy (`translations`), `documents` and `examples` indexes, Markdown renderer, canvas/timeline demo |
| [`styles.css`](styles.css) | All styling; fonts are system stacks, no external requests |
| [`favicon.svg`](favicon.svg) | Static favicon matching the console's NC mark |

`documents` in `app.js` fetches these repo files (paths are relative to `website/`, so the HTTP
server must be rooted at the repository):

- [`../README.md`](../README.md), [`../README.zh-CN.md`](../README.zh-CN.md)
- [`../docs/api.md`](../docs/api.md), [`../docs/architecture.md`](../docs/architecture.md)
- [`../docs/research/00-synthesis.md`](../docs/research/00-synthesis.md) and the three study notes
- [`../frontend/README.md`](../frontend/README.md) — Console guide (`#docs/console`)

`examples` in `app.js` fetches:

- [`../examples/README.md`](../examples/README.md) — usage notes
- [`../examples/sweep.json`](../examples/sweep.json) — 30-second observation sweep
- [`../examples/smoke.ps1`](../examples/smoke.ps1) — PowerShell 7 API smoke test
- [`../examples/smoke.sh`](../examples/smoke.sh) — bash + Python 3 API smoke test

Links inside rendered Markdown are resolved against the source file: links that point to an indexed
document or example become `#docs/<id>` / `#examples/<id>` routes, other same-origin links open the
raw file served from the repo root, `#anchor` links scroll inside the rendered document, and
external links open in a new tab (`renderLink` in `app.js`).

## Updating the site

- **Content** is read live from the repository files on every navigation; edit the source Markdown
  and reload the page. Fetched sources are cached in memory for the tab session, so a full reload
  (or hard reload) is the way to pick up edits.
- **Navigation copy, section copy, document/example metadata** live in `website/app.js`. The
  `translations` object has an `en` and a `zh` block: add or change a key in **both**. The
  chrome uses `navHome`, `navDocs`, `navExamples`, `consoleGuide`, `heroConsole`, etc.;
  document titles/hints are per-entry `{ en, zh }` values in `documents`; example titles/hints are
  translation keys referenced by `titleKey` / `hintKey`.
- **Adding a document**: append an entry to `documents` with a new `id`, a `group`
  (`project` / `reference` / `console` / `research`), a relative `path` and `{ en, zh }` title/hint,
  then link to it as `#docs/<id>`. Add a group label in `docsTemplate` only if you introduce a
  new group. **Adding an example**: append to `examples` and add its `titleKey`/`hintKey` copy in
  both languages, then link as `#examples/<id>`.
- **No build step**: there is nothing to regenerate and no `node_modules`. Keep the site free of
  external dependencies and API calls.
- After editing, run the repository link checker from the root:

  ```bash
  python3 scripts/check-links.py
  ```

  and load <http://127.0.0.1:8000/website/> in a browser, following the docs/console/examples
  routes and checking the browser console for errors.
- Any new Markdown file rendered by the site must live inside the directory tree served by the
  HTTP server (the repository root) and be reachable by a relative path from `website/`.

## Known limitations

- No API calls, no live data, no auth: the hero canvas/timeline are fixed illustrative frames
  (the status strings describe illustrative demo snapshots, not `examples/sweep.json`). Use the
  console for anything live.
- The Markdown reader is a deliberately small subset: ATX headings, paragraphs, ordered/unordered
  lists, pipe tables, blockquotes, fenced code, inline code/bold/italic links. There is no image
  captioning, raw HTML, footnotes or task-list support. Images (for example the console screenshot
  in `frontend/README.md`) render inline and open the raw file in a new tab.
- No search, no client-side history routes (hash only) and no server fallback. Prefer describing
  the website as a docs explorer, not an app.
- Real-data embedding (live API-backed views inside `website/`) is not implemented and not planned
  for this task; the Topcoat console is the interactive surface.
