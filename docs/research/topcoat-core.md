# Topcoat v0.12.1 — Core API Research & Verified Guide

Research for building the NetChronicle Console frontend in `frontend/` with `topcoat = "=0.12.1"`,
consuming the NetChronicle axum HTTP API on `127.0.0.1:8080`.

> **Historical research note (2026-12-15):** this guide was written while building the console.
> Some environment/API examples below are superseded: the console reads **`NC_API_URL`** (not
> `NETCHRONICLE_API_URL`), its default timeouts are 3 s connect / 15 s request / 5 s job wait
> (configurable via `NC_API_CONNECT_TIMEOUT_MS`, `NC_API_TIMEOUT_MS`, `NC_JOB_WAIT_MS`), and the
> current HTTP contract is [docs/api.md](../api.md) (19 JSON operations, `cursor`/`next_cursor`,
> optional bearer auth/CORS/limits, `/v1/health/live` + `/v1/health/ready`, `/metrics`). Use
> [frontend/README.md](../../frontend/README.md) for current console behaviour.

**How this was verified**

- Upstream reference: read-only clone of Topcoat tag `v0.12.1` at `/tmp/topcoat-v0.12.1`
  (`crates/topcoat*`, `docs/*.md`, `examples/*`, `demos/admin`).
- Compiled and ran a full scratch app at `/tmp/topcoat-probe-core` (Rust 1.99.1, edition 2024,
  `topcoat = "=0.12.1"` with default features + `fs`, `tokio`, `serde`, `reqwest`, `http`).
  It has 15 integration tests that all pass (`cargo test`), and was exercised over real HTTP with
  `curl` on custom ports, with and without a mock backend.
- **CLI caveat:** the globally installed `topcoat` binary in this environment was **v0.7.0**
  (no `new`, no `l10n`); the attempt to install `topcoat-cli` v0.12.1 was aborted mid-download
  because it held the Cargo package-cache lock for too long. Therefore commands (`topcoat new`,
  `topcoat dev`, `topcoat fmt`, `topcoat asset bundle`, `topcoat ui`) are **source-verified** against
  the v0.12.1 CLI source, not executed end-to-end here. Asset bundling itself was verified
  programmatically (see §5.2). Everything else marked ✅ below was compiled and/or run.
- Tailwind was **not** runtime-verified: the probe's Tailwind build was killed while downloading
  build dependencies. Tailwind findings are source-verified only. We chose handwritten CSS + `asset!`
  for the NetChronicle Console.

Legend: ✅ compiled and/or executed in the probe · 📖 source/docs-verified in v0.12.1 ·
⚠️ pitfall verified (usually by a compiler error or an HTTP response).

---

## 0. TL;DR recommendations

1. **Keep `frontend/` a self-contained Cargo workspace** with its own `[workspace]` table,
   `edition = "2024"`, `rust-version = "1.99"`, and `topcoat = "=0.12.1"` (default features).
   This does not touch the root NetChronicle workspace. `frontend/Cargo.lock` is its own lockfile.
2. **Split into `src/lib.rs` + thin `src/main.rs`.** `Router::handle` integration tests need a
   library target to import; `main.rs` only starts the server.
3. **Use `module_router!()` in `src/app.rs`**, `#[layout]` root layout, `#[page]`/`#[route]`
   handlers, `#[layout]`/`#[layer]` for sections, `_group` modules for URL-less sections,
   `not_found!()` + `error_boundary` for branded 404/403/503 pages.
4. **Styling: handwritten CSS + `asset!("public/app.css")` and JS via `asset!("public/app.js")`.**
   No Tailwind, no Node, no build-time network downloads. Assets are content-hashed, served with
   immutable caching, and bundled by scanning the built binary.
5. **Serve assets in `cargo run`** by generating the bundle after `cargo build`
   (`topcoat asset bundle`, or a tiny programmatic bundler; see §5.2), placed at
   `target/debug/assets` or pointed to with `TOPCOAT_ASSET_DIR`. `topcoat dev` does build+bundle
   automatically. Deploy the binary and `assets/` directory together.
6. **Register backend state on the router:** `.with(ApiClient::from_env())`, read with
   `context::<ApiClient>(cx)`. Wrap `reqwest` errors in a small `ApiError` enum; render a designed
   502 error state or inline error instead of returning 500.
7. **Test routes with `Router::handle(http::Request<Body>)`**; use `topcoat::router::to_bytes` for
   the body; use a synthetic `AssetBundle` built with `AssetId::new` + `Manifest` so `cargo test`
   needs neither the CLI nor a pre-built bundle (recipe in §7.3).
8. **`topcoat::start(router)`** binds `HOST`/`PORT` (default `127.0.0.1:3000`), handles
   Ctrl+C/SIGTERM gracefully (verified exit code 0). `topcoat::dev::script()` is a no-op outside
   `topcoat dev`.

---

## 1. Dependency setup & Cargo features

### 1.1 What `topcoat = "=0.12.1"` default features give you ✅

Read from `crates/topcoat/Cargo.toml` at v0.12.1. Defaults are:

```text
asset, compression, cookie, discover, font, icon, metadata, router, runtime, serve, session, view
```

| Feature | What it adds |
| --- | --- |
| `router` | `Router`, `module_router!`, `#[page]`, `#[route]`, `#[layout]`, `#[layer]`, `not_found!`, `href!`, `query_params`, `Form`/`Json`, errors, `OriginPolicy` |
| `view` | `view!`, `#[component]`, `Children`/`Child`, `class!`, `attributes!`, `error_boundary`, `ViewExt::single` |
| `serve` | `topcoat::start`, `serve`, `serve_until`, TCP/Unix listeners, graceful shutdown |
| `discover` | link-time discovery used by `module_router!`, `.discover()`, runtime handlers |
| `asset` | `asset!`, `Asset`, `AssetBundle`, `AssetConfig`, `RouterBuilderAssetExt::assets`, asset routes |
| `compression` | gzip/br response compression (`vary: accept-encoding` is visible in responses) |
| `metadata` | `Metadata`, `metadata(cx)`, `metadata::tags()`, Open Graph/Twitter tags |
| `cookie`, `session` | cookie jar layer / session helpers (not required for console) |
| `font`, `icon` | `font!`, `IconData`, `icon` component (offline; Iconify/Fontsource are separate features) |
| `runtime` | Topcoat browser runtime (`RuntimeLayer`, signals, shards, procedures) — used by the current console shell |

Optional features you might add:

- `fs`: static files (`RouterBuilderDirectoryExt::serve_dir` / `public_dir`). Not in defaults.
- `tailwind`: Tailwind build integration (requires build.rs; see §5.5).
- `ui`: Topcoat UI registry access for the CLI (requires Tailwind in practice; see §5.6).
- `icon-iconify`, `font-fontsource`: Iconify/Fontsource integrations (download at build time or use CDN).
- `tower`, `multipart`, `sitemap`, `sse`, `websocket`, `openapi`, `l10n*`, `mail`, `htmx`, `datastar`, `alpine-ajax`, `fs`.
- `full`: everything above.
- `anyhow`: converts `anyhow::Error` into `topcoat::Error`.

A lean feature set (`default-features = false`) that is enough for a classic server-rendered app
without runtime/cookie/session/font/icon is:
`["asset", "discover", "metadata", "router", "serve", "view"]`.
The `topcoat new --minimal` generator emits `["asset", "discover", "router", "serve", "view"]`
(source-verified; no `metadata` because its starter uses a plain `<title>`). We use default features
in the console because the shell uses `runtime` and `metadata`-adjacent features and the defaults are
what the probe compiled and ran. ⚠️ If you disable defaults, re-add `discover` or `module_router!()`
and `.discover()` will fail to compile; re-add `metadata` if you use `Metadata`/`tags()`.

### 1.2 `frontend/Cargo.toml` (verified shape)

The existing `frontend/Cargo.toml` already matches this. Minimal baseline:

```toml
[workspace]                 # self-contained: keeps frontend/ out of the root NetChronicle workspace

[package]
name = "netchronicle-console"
version = "0.1.0"
edition = "2024"
rust-version = "1.99"       # topcoat 0.12.1 MSRV (workspace rust-version = 1.99)
publish = false

[dependencies]
topcoat = "=0.12.1"
tokio = { version = "1", features = ["rt-multi-thread", "macros", "time", "net", "signal"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls"] }

[dev-dependencies]
http = "1"                  # must be http 1.x, matching topcoat's http
tempfile = "3"

[profile.release]
opt-level = 2
lto = "thin"
codegen-units = 4
```

Notes:

- ✅ A `[workspace]` table in `frontend/Cargo.toml` is the clean way to isolate it. The generated
  app from `topcoat new` does **not** include `[workspace]`; adding it is required if `frontend/`
  sits inside a directory whose parent has a `[workspace]` and is not listed in `members`/`exclude`.
  `frontend/` then gets its own `Cargo.lock` and `target/`.
- `topcoat new` generated manifests also add:
  ```toml
  [profile.dev]
  debug = "line-tables-only"

  [profile.dev.package."*"]
  debug = false
  ```
  That speeds up dev builds; optional to copy.
- `topcoat` 0.12.1 needs Rust **1.99** and edition 2024. Relying on the root workspace's
  `rust-version = "1.82"` would not work; the independent workspace avoids changing root settings.
- `tokio` in tests needs `io-util` if you write a mock TCP backend with `AsyncReadExt`/`AsyncWriteExt`;
  add `"io-util"` (and `"net"` for the listener) to `tokio` if you do that. The probe used
  `["rt-multi-thread", "macros", "time", "net", "io-util", "signal"]`.
- Don't add `topcoat-asset` as a **dev-dependency** in the same crate that uses `asset!` — see §5.2
  and §10.7 for the compile failure this causes.

### 1.3 CLI & scaffolding (`topcoat new`, `topcoat dev`, `topcoat fmt`, `topcoat ui`)

Source-verified from `crates/topcoat-cli` at v0.12.1. Runtime status: **not executed** here because
the 0.12.1 CLI wasn't installed (installed binary was v0.7.0).

- `topcoat new <dir> [--minimal | --recommended] [--name <pkg>] [--no-git] [--no-interactive]`.
- ⚠️ **Destination must not exist, even if empty** (`check_destination`: `if path.exists() { Err }`).
  So `topcoat new frontend` fails when `frontend/` already exists. Workarounds:
  1. `topcoat new /tmp/nc-gen --minimal --no-interactive --no-git` and copy the files you want into
     `frontend/` (preserving `frontend/`'s `[workspace]` + backend-specific Cargo deps), or
  2. `rmdir frontend` then `topcoat new frontend ...` and re-add `[workspace]` + deps.
- `topcoat new` initializes Git unless the destination is inside an existing repo (`--no-git` skips);
  NetChronicle is already a repo, so it would just report "added to the existing Git repository".
- `--minimal` generates: `Cargo.toml` (topcoat lean features, tokio), `src/main.rs`, `src/app.rs`
  (module router, root layout with `asset!("styles.css")`, home page), `src/features.rs` (empty),
  `styles.css` (plain CSS), `README.md`, `.gitignore` (`/target`). No build.rs, no database.
- `--recommended` adds Toasty/SQLite, Topcoat runtime, Tailwind, UI components, Iconify (lucide),
  Fontsource (Geist), and a todo example; it requires `cargo run -- toasty migration generate/apply`
  before first run. It also pulls in network-dependent build steps (Tailwind CLI download, Iconify
  download), which is why we did not choose it for the console.
- Generated `Cargo.toml` pins `topcoat = "0.12.1"` (not `=0.12.1`) and `tokio = "1.51.1"`; use
  `=0.12.1` for exact reproducibility as requested.
- `topcoat dev` (source-verified): builds with Cargo, then bundles assets, then runs the built
  executable directly (not `cargo run`), passing `TOPCOAT_DEV_URL`, `HOST`, `PORT`. It watches sources
  and rebuilds; if `PORT` is occupied it tries higher ports and reports the chosen port. Ctrl+C stops
  the app. It needs the CLI in `PATH`.
- `topcoat fmt` (source/docs): formats `view!`, `class!`, `attributes!` macro bodies; `--check`,
  `--stdin`, `--rustfmt`, `--macros`; editor integration via `rustfmt.toml` + `rust-analyzer.toml`.
  `Topcoat.toml` at project root marks a Topcoat project for editor plugins. The repo's root has a
  `Topcoat.toml` marker; `frontend/` can add one if editors should run `topcoat fmt` there.
- `topcoat asset list|bundle|clean`, `topcoat ui init|add|list|remove` — see §5.

**Recommendation for `frontend/`:** keep the hand-built crate (already present) rather than
regenerating; copy useful starter snippets (`styles.css`, dev profile tweaks) if needed. Use
`topcoat dev` if/when CLI 0.12.1 is installed; plain `cargo run` + bundling works without it (§5.2).

---

## 2. App entry point, binding, lifecycle

### 2.1 `topcoat::start` ✅

Signature (source): `pub async fn start(service: impl Into<RouterService>) -> Result<(), io::Error>`.

```rust
#[tokio::main]
async fn main() {
    let router = netchronicle_console::router(state);
    if let Err(error) = topcoat::start(router).await {
        eprintln!("server error: {error}");
        std::process::exit(1);
    }
}
```

- Reads `HOST` and `PORT`; defaults `127.0.0.1` and `3000`.
- ✅ Custom port verified: `PORT=3301 HOST=127.0.0.1 ./target/debug/topcoat-probe-core` served on
  `127.0.0.1:3301`; `PORT=3302` and `3310` also worked. `cargo run` works the same way.
- ✅ Invalid values produce `io::Error` before binding:
  - `PORT=abc` → `server error: PORT must be a valid port number: invalid digit found in string`
  - `HOST=999.999.999.999` → `server error: failed to lookup address information: ...`
- ✅ Graceful shutdown: Ctrl+C or SIGTERM stops accepting and lets active requests finish. Verified
  by sending `SIGTERM` to the running server: process exited with status **0**. Default in-flight
  shutdown timeout is **30 s** (`RouterService::new` → `DEFAULT_SHUTDOWN_TIMEOUT`).
- To bind a specific address in code rather than via env, or use a custom shutdown signal:
  ```rust
  let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
  topcoat::serve(listener, router).await?;                 // same signal handling as start
  // or:
  topcoat::serve_until(listener, router, async { /* resolve on your signal */ }).await?;
  // or with a shorter shutdown timeout:
  use std::time::Duration;
  let service = topcoat::router::RouterService::new(router).shutdown_timeout(Duration::from_secs(5));
  topcoat::serve(listener, service).await?;
  ```
  (`serve`/`serve_until` accept any `Listener`, including `tokio::net::UnixListener`; 📖 source-verified.)
- Binding on port 3000 while the NetChronicle axum server is on 8080 avoids a conflict; both can run
  side by side. If you need a custom frontend port, `PORT=3000` is the default; use e.g. `PORT=3001`.
  `topcoat dev` automatically increments a busy port, `topcoat::start` does not (it returns
  `Address already in use`).

### 2.2 `topcoat::dev::script()` ✅

- Defined as a component: `topcoat::dev::script()` (optional `status_indicator: false`).
- It renders `<script src="{TOPCOAT_DEV_URL}/dev.js" ...>` **only when `TOPCOAT_DEV_URL` is set**;
  otherwise it renders nothing. ✅ Verified: page HTML in a plain `cargo run` contains no `/dev.js`.
- Safe in production/non-dev runs; include it in `<head>` for `topcoat dev` live reload.

### 2.3 Runtime script & layer (for reference) 📖

If using Topcoat's browser runtime (`topcoat::runtime`, signals/shards/procedures):
`module_router!().discover()` must be called so runtime handlers are registered, `.layer(RuntimeLayer::new())`
should be registered **after** application layers, and `topcoat::runtime::script()` belongs in `<head>`.
The current frontend shell already uses this pattern (`demos/admin` and generated apps do too).
Details are in upstream `docs/runtime.md`; runtime behavior was not part of this probe.

---

## 3. Routing

### 3.1 Module routing ✅

```rust
// src/app.rs
mod _console;      // group: layout/section only, no URL segment
mod theme;

use topcoat::router::{module_router, Router};

pub fn router() -> Router {
    module_router!().build()
}
```

- `module_router!()` is called in the root of the route tree and maps that module to `/`. Child
  modules add one kebab-cased URL segment (`app::blog_posts` → `/blog-posts`). **Function names do not
  affect URLs.** Declare children with `mod`; the macro does not scan the filesystem.
- `_group` modules contribute no URL segment; their layouts/layers still match their descendants.
  ✅ Probe: `app::_admin::status::page` served at `/status` and was wrapped by both root and
  `admin_layout`, rendering `<section class="admin-shell"><p class="eyebrow">Operations</p>…`.
- Explicit paths (`#[page("/about")]`) are ignored by `module_router!()`; register with
  `.page(handler)` / `.discover()`. Relative paths (`#[page("./export")]`) extend the module path.
  ✅ Probe: `#[page("./secret")]`, `#[page("./escape")]` etc. in `src/app/errors.rs` served
  `/errors/secret`, `/errors/escape`.
- `.discover()` (requires `discover`, default) collects explicit-path handlers plus runtime/font
  items; call it when using explicit paths or the runtime. ✅ Probe used only module-derived handlers
  with `module_router!()`; the current frontend adds `.discover()` for runtime.
- ⚠️ Duplicate path+method panics at `build()`; two discovered layouts/layers at the same logical
  path panic. Two `#[page]`s in one module share a path — use relative paths or child modules for
  multiple GET pages. ✅ Probe: one GET page per module; `errors.rs` used `./secret`, `./escape`, etc.

### 3.2 `#[page]`, `#[route]`, `#[layout]`, `#[layer]` ✅

Handler signature rules (all enforced at compile time):

- First parameter must be `cx: &Cx` (even if unused).
- Second parameter, if present, must implement `FromRequest` (`Form<T>`, `Json<T>`, `Bytes`,
  `String`, `Body`, `Option<T>`, custom). Only one body parameter.
- `#[page]` returns `Result<impl View>` (GET by default; `#[page(POST)]`, `[GET, POST]`, `*` allowed).
- `#[route(METHOD)]` returns `Result<T>` for any `T: AsyncIntoResponse` (all `IntoResponse` types:
  `&'static str`, `String`, `Json<T>`, `StatusCode`, tuples, `()`, `Response`, custom impls).
- `#[layout] async fn root(cx: &Cx, slot: Slot<'_>) -> Result<impl View>`; render `(slot)` where the
  inner page/layout goes.
- `#[layer] async fn wrap(cx: &Cx, body: Body, next: Next<'_>) -> Result<Response>`; call
  `next.run(cx, body).await`. Layers match path prefixes from their module (like layouts); a layer
  without a path wraps **every** request including 404/405 and is created with
  `LayerFn::new(None::<&'static Path>, fn)`.
- Route context: `#[page(with(Metadata::new().title("X")))]`, `#[layout(with(...))]`,
  `#[route(GET, with(...))]`, `#[layer(with(...))]`. Read with `context::<T>(cx)`; outer layouts can
  read a page's values before the page runs. `Metadata` is the built-in use case.

Verified examples from the probe:

```rust
// src/app/projects/project_id.rs — module param, typed parsing, 404 via RouterErrorExt
use topcoat::{
    Result,
    context::Cx,
    metadata::Metadata,
    router::{error::RouterErrorExt, href, module_param, page},
    view::{View, view},
};

module_param!(pub(crate) project_id: u32 else bad_request);

#[page(
    with(Metadata::from_fn(async |cx| {
        let id = *project_id(cx)?;
        let title = match find_project(id) {
            Some((name, _)) => name,
            None => "Project not found",
        };
        Ok(Metadata::new().title(title))
    }))
)]
pub(crate) async fn detail(cx: &Cx) -> Result<impl View> {
    let id = *project_id(cx)?;
    let (name, summary) = find_project(id).ok_or_not_found()?;
    Ok(view! {
        page_header(title: name, subtitle: Some(summary))
        <p>"Project id: " (id)</p>
        <p><a href=(href!(detail, project_id: id))>"Permalink"</a></p>
        <p><a href=(href!(crate::app::projects::projects))>"All projects"</a></p>
    })
}
```

```rust
// src/app/api/echo.rs — JSON route returning a tuple with a status
#[derive(serde::Deserialize)]
pub(crate) struct EchoInput { pub(crate) message: String, #[serde(default)] pub(crate) count: u32 }

#[derive(serde::Serialize)]
pub(crate) struct EchoOutput { pub(crate) message: String, pub(crate) count: u32 }

#[route(POST)]
pub(crate) async fn echo(
    cx: &Cx,
    Json(input): Json<EchoInput>,
) -> Result<(StatusCode, Json<EchoOutput>)> {
    Ok((StatusCode::CREATED, Json(EchoOutput { message: input.message, count: input.count + 1 })))
}
```

✅ Verified responses: `POST /api/echo` valid JSON → `201`, `content-type: application/json`,
`{"message":"hi","count":5}`. Malformed JSON → `400` plain text
`bad request: invalid JSON syntax: EOF while parsing a value at line 1 column 11 (at \`message\`)`.
Missing/wrong content type → `400`
`bad request: expected request with \`Content-Type: application/json\``.

### 3.3 Path parameters ✅

- `module_param!(name: Type else bad_request)` in a module named `name` makes the module's segment
  `{name}` and generates `name(cx) -> Result<&Type, ...>`. `module_param!(name)` (no type) gives
  `&str`. `else not_found` / `else bad_request` / `else forbidden` / `else unauthorized` /
  `else redirect("/...")` / `else redirect_permanent("/...")` are supported. There is **no**
  `else service_unavailable` (the parser only knows those constructors — source-verified).
- `path_param!(...)` declares a parameter for a handler path written inline (`#[page("./{post_id}")]`);
  it does not change the module segment. Use `module_param!` for module routing.
- Parameter module must be the last served segment for catch-alls (`module_param!(*rest)`).
- A module may contain one `module_param!` or one `segment!`, not both.
- ⚠️ **Visibility for `href!`:** the parameter module and accessor must be reachable wherever you
  call `href!`. In the probe, `href!(project_id::detail, project_id: item.id)` worked from the parent
  `projects` module with `module_param!(pub(crate) project_id: u32 ...)`.
- ✅ Parse failure with `else bad_request`: `GET /projects/abc` → `400`,
  `content-type: text/plain`, body `bad request: invalid value for path parameter "project_id"`.
  The parameter is read *inside* the page, so this `BadRequestError` propagates like any handler
  error: the layout's `error_boundary` only catches it if it downcasts `BadRequestError`; otherwise
  the router emits the plain 400.

### 3.4 Query parameters ✅

```rust
#[query_params(error = bad_request)]
struct SearchQuery {
    q: Option<String>,
    page: Option<u32>,
}

#[page(with(Metadata::new().title("Search")))]
async fn search(cx: &Cx) -> Result<impl View> {
    let query = query_params::<SearchQuery>(cx)?;
    let q = query.q.as_deref().unwrap_or("");
    let page_no = query.page.unwrap_or(1);
    Ok(view! { /* ... */ })
}
```

- Macro derives `serde::Deserialize`; missing key and empty value (`?page=`) both become `None` for
  `Option<T>`. Missing key on a non-`Option` field is an error (`#[serde(default)]` is not applied).
- Parsing is memoized per request; returns `&T`. Struct must be `Send + Sync + 'static`.
- ✅ `GET /search?q=graph&page=2` rendered `"graph"` and `2`; `GET /search?page=abc` → `400` plain
  text `bad request: invalid query value: invalid digit found in string (at \`page\`)`.
- `error = ...` supports `not_found`, `unauthorized`, `forbidden`, `bad_request`,
  `bad_request("msg")`, `redirect("...")`, `redirect_permanent("...")`. Without `error = ...`, use
  `RouterErrorExt::ok_or_bad_request(...)` etc. at the call site.
- `.query(...)` in `href!` uses serde `Serialize`; `PageLink { q, page }` produced
  `/search?q=graph&page=3` (rendered as `href="/search?q=graph&amp;page=3"` in HTML — remember `&`
  is escaped in attribute values when asserting HTML strings). ✅

### 3.5 Forms, JSON, PRG ✅

- `Form<T>` extractor: for `GET`/`HEAD` reads the query string; otherwise requires
  `Content-Type: application/x-www-form-urlencoded` and reads the body. `Option<Form<T>>` yields
  `None` when there is no query/content-type, but still errors on malformed input.
- ⚠️ `POST` without `application/x-www-form-urlencoded` → `400` plain text
  `bad request: expected request with \`Content-Type: application/x-www-form-urlencoded\``.
- `POST` handler pattern verified:

```rust
#[page(POST)]
async fn submit(cx: &Cx, Form(input): Form<LoginForm>) -> Result<impl View> {
    let name = input.name.trim();
    if name.is_empty() {
        return Ok(view! {
            (StatusCode::UNPROCESSABLE_ENTITY)   // set status from inside a view
            page_header(title: "Login", subtitle: "Please enter a display name.")
            <form method="post" action=(href!(submit)) class="form">
                text_field(label: "Display name", name: "name", value: "",
                           error: Some("A display name is required."))
                <button type="submit">"Continue"</button>
            </form>
        });
    }

    // Post/Redirect/Get. Only accept a rooted local path from user input.
    let safe_next = input.next.as_deref().map(str::trim)
        .filter(|p| p.starts_with('/') && !p.starts_with("//"));
    let target = match safe_next {
        Some(path) => path.to_owned(),
        None => href!(crate::app::welcome::welcome).query([("name", name)]).resolve(cx),
    };
    Err(see_other(target).into())
}
```

- ✅ Valid form → `303 See Other`, `location: /welcome?name=Ada+Lovelace` (space encoded as `+`),
  then `GET /welcome?name=Ada+Lovelace` → `200`, `<h1>Welcome, Ada Lovelace!</h1>`.
- ✅ Blank name → `422 Unprocessable Entity` re-rendering the form with `has-error`,
  `aria-invalid="true"`, and the error text.
- ✅ `next=/projects` → `303 location: /projects`; `next=//evil.example` → rejected, falls back to
  `/welcome?name=Ada` (open-redirect guard).
- `see_other(uri)` is 303 (route returns it as `Ok`, page returns `Err(...into())`); `redirect(uri)` is
  307; `redirect_permanent(uri)` is 308. They are both `IntoResponse` and `Error`, so either
  `Ok(see_other(...))` from a route or `Err(see_other(...).into())` from a page works.
- `Json<T>`: requires `application/json` or `application/*+json`. Response tuple order: optional
  `StatusCode`, headers/parts, body last.

### 3.6 Errors, error boundaries, `not_found!()` ✅

- Constructors in `topcoat::router::error`: `not_found()`, `bad_request(description)`,
  `forbidden()`, `unauthorized()`, `service_unavailable(retry_after_secs)`, `too_many_requests(...)`,
  `internal_server_error(err)`, `redirect`, `redirect_permanent`, `see_other`, plus `rewrite(...)`.
- `RouterErrorExt`: `.ok_or_not_found()?`, `.ok_or_forbidden()?`, `.ok_or_bad_request("...")?`,
  `.ok_or_unauthorized()?`, `.ok_or_redirect("/...")?`, `.ok_or_redirect_permanent(...)`, on
  `Option<T>` and `Result<T, E>`.
- Unhandled errors: router errors become their status with plain-text bodies; anything else becomes
  `500` with body `internal server error` (message not leaked). ✅ Verified `/errors/boom` → `500`,
  body exactly `internal server error`.
- `error_boundary` catches errors from the child view **only** and replaces the content with the
  fallback. The fallback must set `(StatusCode::...)` itself; without it the response is 200.
  Returning `Err(error)` rethrows. ✅ Verified layout:

```rust
error_boundary(
    fallback: |error| {
        let (status, code, heading, detail) =
            if error.downcast_ref::<NotFoundError>().is_some() {
                (StatusCode::NOT_FOUND, "404", "Page not found", "No page matches this address.")
            } else if error.downcast_ref::<ForbiddenError>().is_some() {
                (StatusCode::FORBIDDEN, "403", "Access denied", "You do not have permission to view this page.")
            } else if error.downcast_ref::<ServiceUnavailableError>().is_some() {
                (StatusCode::SERVICE_UNAVAILABLE, "503", "Temporarily unavailable",
                 "The service is starting or under maintenance. Try again shortly.")
            } else {
                return Err(error); // becomes a bare 500
            };

        Ok(view! {
            (status)
            ((header::CACHE_CONTROL, HeaderValue::from_static("no-store")))
            <section class="error-page">
                <p class="error-code">(code)</p>
                <h1>(heading)</h1>
                <p>(detail)</p>
                <p><a href="/">"Back to overview"</a></p>
            </section>
        })
    },
    (slot)
)
```

- ✅ Results with that boundary:
  - `/projects/99` (page returns `ok_or_not_found()?`) → branded `404` through the root layout,
    `cache-control: no-store`.
  - `/does-not-exist` → `not_found!()` catch-all page returns `NotFoundError` → same branded 404
    through the layout.
  - `/errors/secret` → branded `403`.
  - `/errors/maintenance` (`service_unavailable(30)`) → branded `503`.
  - `/errors/boom` → `500 internal server error` (boundary rethrew).
- ⚠️ `service_unavailable(30)` normally adds `Retry-After: 30`, but when the boundary catches the
  error and renders a view, that header is **lost**; the fallback would need to declare
  `((header::RETRY_AFTER, HeaderValue::from_static("30")))`. (Verified: response had no `retry-after`.)
- ⚠️ Errors raised in a **layout's `<head>` or outside the boundary** are not caught. In the probe,
  `metadata::tags()` renders in `<head>` before the boundary; therefore the `Metadata::from_fn` loader
  for `/projects/{id}` deliberately returns a fallback title (`"Project not found"`) instead of
  failing for unknown ids, so the 404 stays branded with `<title>Project not found</title>`.
- ⚠️ Uncaught `BadRequestError`/`NotFoundError` from `module_param!`/`query_params!`/`Form`/`Json`
  become **plain-text** responses (e.g. `bad request: ...`), not error pages. Add those error types to
  the boundary if you want branded 400s. Note `BadRequestError::description()` is public.
- **`not_found!()`** registers a catch-all page for otherwise unmatched URLs under its module (root
  `not_found!()` covers every URL with ≥1 segment; `/` itself is not covered and must have its own
  page). More specific routes win. Use it so unmatched URLs run through layouts/error boundaries.
- `404` vs `405`: `/projects/` (wrong trailing slash) gave `308 Permanent Redirect` with
  `location: /projects`; `POST /` gave `405 Method Not Allowed` with `allow: GET, HEAD` and an empty
  body. Trailing-slash behavior is configurable: `.trailing_slash(TrailingSlash::Redirect)` (default
  308, keeps query), `TrailingSlash::Serve`, `TrailingSlash::Strict` (404). 📖 source-verified.
- Layers: `#[layer]` in a module (`app::api`) wraps matched routes under that path only → not 404/405.
  A pathless layer (`LayerFn::new(None::<&'static Path>, fn)`) wraps everything and can use
  `response_headers(cx)` so headers survive errors. ✅ Verified: `x-api-layer` appeared on
  `/api/health`, `/api/echo` 201, and `/api/echo` 400, but **not** on `405 /api/health`; the
  pathless security layer's `x-frame-options` appeared on 200, 400, 404, 405, 500, 503 and 308
  redirects.

### 3.7 `href!` links & URL building ✅

- `href!(handler)` renders directly in `href=`/`action=` attributes; `href!(handler, param: value)`
  fills path params; `.query(serializable)`, `.fragment("id")`, `.is_current(cx)`, `.resolve(cx)`.
- ✅ Verified rendered URLs: `/`, `/dashboard`, `/search`, `/search?q=graph&page=3`, `/projects/1`,
  `/projects`, `/login`, `/status`, `/welcome?name=Ada`.
- `is_current(cx)`: a link without a query stays current when the request has a query
  (`/search?q=...` marked the `/search` link `aria-current="page"` and `is-current`). ✅
  ⚠️ `is_current` is **exact-path**: `/projects` was **not** current on `/projects/1`. For section
  highlighting on nested pages, compute it yourself (e.g. `uri(cx).path().starts_with("/projects")`)
  or use a section value in route context (the admin demo's `Section` pattern).
- ⚠️ `href!` resolves the route through the **current router request** (`route_endpoint(cx, ID)`).
  Rendering a view containing `href!` with `Cx::new()` / outside `Router::handle` panics with
  `page \`...\` is not registered on the router serving this request`. ✅ Tested with
  `#[should_panic(expected = "not registered")]`. Use `Router::handle` in tests, or resolve hrefs to
  strings before building the view.
- Handler visibility matters (see §10.2): `#[page]`/`#[route]`/`#[layout]`/`#[layer]` emit a
  same-named struct/const with the function's visibility. Cross-module `href!` requires the handler
  and any intermediate modules to be visible to the caller (`pub(crate)` works).
- Parameter names: inside the declaring module or its parent, the plain name works
  (`href!(detail, project_id: id)` from `projects`, `href!(project_id::detail, project_id: id)`);
  elsewhere use the path (`crate::app::posts::post_id: 1`). Values use `Display` + percent-encoding.
  Catch-all params accept segment lists. Panics if a param is missing or unknown.
- The `NAV` table pattern from the docs (`const NAV: &[(&str, &(dyn HrefTarget + Sync))] = ...;
  href!(*target)`) is source-verified; the probe used explicit `href!` + `resolve` + `is_current`
  (also verified).

### 3.8 `OriginPolicy` / CSRF ✅

Default policy is applied **before any layer or handler** (`origin_policy`), to non-safe methods and
WebSocket handshakes:

- Safe methods (`GET`, `HEAD`, `OPTIONS`) always pass.
- No `Origin` and no `Sec-Fetch-Site` header (non-browser clients: curl, tests, server-to-server)
  → allowed. ✅
- `Sec-Fetch-Site: same-origin` or `none` → allowed. ✅
- `Origin` exactly matching `Host` (or URI authority), **including port** → allowed. ✅
  `Host: 127.0.0.1:3000` + `Origin: http://127.0.0.1:3000` passed; `Origin: http://127.0.0.1:4000`
  failed. Custom ports are fine as long as the browser's `Host` and `Origin` agree.
- Trusted origins: `.with(OriginPolicy::trust_origins(["https://accounts.example.com"]))` on the
  router builder (app-wide), or `with(OriginPolicy::trust_origins([...]))` on a route/page/layout/
  layer, or per-request in tests via `Router::handle_with(req, (OriginPolicy::trust_origins([...]),))`.
  ✅ Verified with `handle_with`.
- `OriginPolicy::dangerous_disable()` disables checks (only for self-verifying webhooks).
- Rejected requests: `403 Forbidden`, body `forbidden` (plain text). ⚠️ Because the check runs
  before layers, **pathless layers do not run** on these 403s: no security headers, no
  `response_headers`. ✅ Verified. If you need headers on CSRF rejections, add a `TowerLayer`
  (with `tower` feature) or accept this; normal error pages via the router do get pathless headers.
- For tests: any non-safe request needs either no `Origin`/`Sec-Fetch-Site` (simplest) or a matching
  `Host` header. `Router::handle` does not add a `Host`; set it explicitly when testing origin logic.
- Forms: browsers send `Origin` on POST; in production the console's own origin matches its `Host`.
  If deployed behind a reverse proxy that rewrites `Host`/`Origin` differently, configure
  `trust_origins` for the public origin(s).

### 3.9 Static files (`fs` feature) ✅

- `.serve_dir("/public/{*file}", "./public")` (requires `fs` feature and
  `use topcoat::router::RouterBuilderDirectoryExt`) serves files at fixed URLs; the directory is
  resolved relative to the **process CWD**, and files get `Content-Type` + `Last-Modified`.
  ✅ Verified `GET /public/robots.txt` → `200`, `content-type: text/plain`, `last-modified`.
- ⚠️ `.public_dir("./public")` registers a root catch-all `/{*file}`. Combined with root
  `not_found!()` (which registers `/{*rest}`), `RouterBuilder::build()` **panics at startup**:
  `failed to register route: conflicts with registered route \`/{*file}\``. ✅ Reproduced. Use
  `serve_dir("/public/{*file}", "./public")` if you need `not_found!()`, or serve assets via
  `asset!` instead.
- `serve_dir` does not match the prefix URL itself (no wildcard match) and is not hashed; for
  app CSS/JS prefer `asset!` (immutable cache-busting). Keep `fs` for runtime-created files,
  `robots.txt`, downloads, etc.
- `tower` integration (`TowerRoute`, `TowerLayer`, `TowerService`) is behind the `tower` feature and
  documented in `docs/router/tower.md`; not needed for the console (we consume the API over HTTP and
  serve HTML with Topcoat). 📖

---

## 4. Views, components, layouts, metadata

### 4.1 `view!` syntax cheatsheet ✅

Rules (all exercised in the probe unless noted):

- HTML element names are real; **void elements have no closing tag** (`<br>`, `<hr>`, `<img>`,
  `<input>`, `<meta>`, `<link>`); non-void elements must close.
- Text nodes are **quoted strings**: `"Hello, "`. Rust expressions are interpolated in parentheses:
  `(name)`, `(stats.graph.entities)`, `(config.error)`.
- Attribute values: literals `class="card"` or expressions `href=(url)`,
  `href=(href!(handler))`, `value=(q)`. Dynamic element/attribute names: `<(tag) (attr)="v">…</(tag)>`.
- Rust control flow works in both child and attribute position: `if`/`else if`/`else`, `for`,
  `match`, `let pat = expr;`. Multi-node match arms need braces: `Some(x) => { <h1>…</h1><p>…</p> },`.
  ✅ Probe used `match` (status page), `if`/`else` (search), `if let` (components; welcome),
  `for` (dashboard, projects), `let` (admin demo). `match` arms with mixed multi/single nodes and
  trailing commas compiled and rendered.
- Boolean attributes: `(bool)` renders an empty attribute when true and omits it when false; `Some(v)`
  / `None` (or `bool.then_some("page")`) include/omit valued attributes. Probe exercised the
  `Option`/`then_some` form (`aria-current=(current.then_some("page"))` ✅ and
  `aria-invalid=(error.is_some().then_some("true"))` ✅); plain `bool` attributes and "literal
  `disabled="false"` is still present" are docs/source-verified. Enumerated/ARIA attributes like
  `aria-expanded` take **strings**: `aria-expanded=(if open { "true" } else { "false" })` (docs).
- Status codes and headers in node position: `(StatusCode::NOT_FOUND)`, `(HeaderMap)`, or
  `((header::CACHE_CONTROL, HeaderValue::from_static("no-store")))`. They render no content; first
  status in markup order wins; first declaration per header name supplies all values. Place before
  `(slot)` in a layout to override, after to supply defaults. ✅ Verified `502` on `/dashboard` +
  `cache-control: no-store`, and `404/403/503` in the error boundary.
- Comments: ordinary Rust `//` comments are allowed inside `view!` (probe uses them) and are not
  emitted.
- Raw/trusted HTML: wrap in `topcoat::view::Unescaped::new_unchecked(trusted_str)` and interpolate:
  ```rust
  use topcoat::view::{Unescaped, view};
  const LOGO_SVG: &str = r#"<svg class="brand-mark" ...>...</svg>"#;
  view! { (Unescaped::new_unchecked(LOGO_SVG)) }
  ```
  ✅ Verified output contains the raw `<svg …>` (not escaped). `Unescaped<T>` is implemented for
  `String`, `&'static str`, `PromotedStr`, `StaticStr`, and can be used in attribute value/name and
  element-name positions too (source-verified). **Never** pass user input through `Unescaped`; `view!`
  escapes text (`&`, `<`, `>`) and attribute values (`&`, `"`) automatically. ✅ Verified
  `/errors/escape?q=<script>alert(1)</script>` rendered `&lt;script&gt;alert(1)&lt;/script&gt;`.
  The `icon` feature also offers `IconData::unescaped_unchecked(ViewBox::new(...), "<path …/>")` +
  `icon(data:, label:)` (docs/source; not compiled here). For the console, inline SVG through
  `Unescaped` or plain markup is simplest and offline-safe.
- `#[key(expr)]` before a `for` loop gives iterations stable identity (needed for stateful
  components/runtime; harmless otherwise). ✅ Probe used `#[key(id)] for (id, name, url) in rows { … }`
  and rendered both rows.
- `element_id(cx)` (or `&cx.keyed(item.id)`) generates unique, stable HTML IDs per component
  instance for `for=`/`id=`/`aria-describedby=` links. ✅ Verified generated ids like
  `tc-1HhNb-OluuBJeTUWRWtEOA`; `<label for>` matched `<input id>`.
- Views are **lazy** and capture by move (like `async move`). Components inside a view render
  **concurrently**; output is in source order. Do ordered work/side effects before building the view.
- ⚠️ `view!` **always captures the variable named `cx`** (even when no component needs it). If `cx`
  is an owned `Cx`, it is moved. In tests, bind a reference: `let owned = Cx::new(); let cx = &owned;`
  then you can still use `cx` after `.single()`. In handlers `cx: &Cx` is `Copy`, so no issue.
- ⚠️ Different `view!` expressions have different opaque types. In a function returning
  `Result<impl View>`, branches with different markup need `.boxed()` (from `topcoat::view::ViewExt`)
  or a single `view!` containing `if`/`match`:
  ```rust
  let html = match loaded {
      Ok(data) => view! { <div>(data.value)</div> }.boxed(),
      Err(error) => view! { (StatusCode::BAD_GATEWAY) <p>(error.to_string())</p> }.boxed(),
  };
  Ok(html)
  ```
  ✅ Probe's `/dashboard` uses `.boxed()` in both match arms; `/status` uses a single `view!` with
  `match`. Recursive components also need `.boxed()`.
- A page can be used as a component inside `view!` (calling it by name; body pages take a `body:`
  prop) — docs; useful for embedding a form on another page.

### 4.2 Components & props ✅

```rust
#[component]
pub async fn badge(
    cx: &Cx,
    #[into] label: String,                 // accepts &str / String via Into
    #[default("neutral")] tone: &str,      // omitted → "neutral"
) -> Result<impl View> {
    Ok(view! { <span class=(class!("badge", "badge-ok" if tone == "ok", "badge-neutral" if tone == "neutral"))>(label)</span> })
}

#[component]
pub async fn card(cx: &Cx, title: &str, #[default] child: Child<'_>) -> Result<impl View> {
    Ok(view! { <section class="card"><h2>(title)</h2><div class="card-body">(child)</div></section> })
}
```

- Call: `card(title: "Overview", <p>"Body"</p>)` — named args (comma-separated), then child nodes
  (no commas). Or pass `child: view! { … }.into()` explicitly.
- Parameter attributes: `#[default]` (`Default::default()`), `#[default(expr)]`, `#[into]`.
  ⚠️ `#[default]` does not coerce explicit arguments: `subtitle: Option<&str>` still requires
  `Some("…")` when passed, unless you also add `#[into]` (`impl From<T> for Option<T>` makes
  `subtitle: "text"` and omitted both work). The probe's `page_header` uses
  `#[default] #[into] subtitle: Option<&str>` and compiles. Inside the component, use
  `if let Some(subtitle) = subtitle { … }` (works in `view!`).
- Use `Child<'_>` as the last prop for arbitrary child markup; `#[default]` makes it optional.
- Forwarding attributes: take `#[default] mut attrs: Attributes` (or `#[into]`? probe used plain
  `Attributes`), build with `attributes! { … }`, merge classes:
  ```rust
  #[component]
  pub async fn panel(cx: &Cx, #[default] mut attrs: Attributes, #[default] child: Child<'_>) -> Result<impl View> {
      Ok(view! { <div class=(class!("panel", attrs.remove("class"))) (attrs)>(child)</div> })
  }
  ```
  ✅ Verified rendering `panel(attrs: attributes! { class="extra" data-role="banner" }, <p>"body"</p>)`
  renders both `class="panel extra"` and `data-role="banner"` on the `<div>`, followed by
  `<p>body</p>`. ⚠️ **Attribute order after `(attrs)` is not stable:** repeated runs of the same test
  produced both `<div class="panel extra" data-role="banner">` and
  `<div data-role="banner" class="panel extra">` (hash-map iteration order is randomized per
  process). Assert with `contains`, not exact tag strings, whenever attributes are spread. `attributes!`
  uses the same attribute syntax/control flow as `view!`; `attrs.insert(cx, "key", value)` can mutate
  before render; `(attrs)` consumes the value (clone first to reuse).
- `#[derive(Props)]` generates a compile-time-checked builder (`ButtonProps::builder().label("Save")…build()`)
  for reusable component prop sets; docs/source-verified, not used in the probe.
- `class!` entries: `expr`, `expr if cond`, `expr if cond else alt`; strings, `Option`, vec/slices,
  `Class`, `StaticClass`; absent entries are skipped; if all absent, the `class` attribute is omitted.
  ✅ Probe used string literals with conditions and `format!(...)` owned strings. Keep fixed lists as
  plain `class="a b"` or `const C: StaticClass = class!("a b");`.
- `tag` component verified `#[into]` + `#[default(80)]`: `tag(label: "abcdef", max: 3)` → `abc…`.

### 4.3 Layouts & slots ✅

- `#[layout]` matches by logical path prefix; root layout wraps all pages; nested layouts nest
  least-specific → most-specific. `(slot)` embeds the inner content.
- ✅ Probe: root layout + `_admin` group layout nested for `/status`; `/projects` had only root.
- Layouts can be used as components: `root_layout(slot: Slot::new(view! { … }))` (docs).
- Active nav: precompute `let link = href!(handler); let current = link.is_current(cx); let url =
  link.resolve(cx);` then pass `url`/`current` to a `nav_link` component. ✅
- ⚠️ `#[layout]`'s error boundary only wraps `(slot)`; layout `<head>` errors propagate to the router
  (see §3.6). Put shared shell markup (header/nav/footer) around the boundary.
- Layouts receive route context (`cx.with`/`with(...)`) from layers/layouts/pages; a layout can read
  a page's `with(...)` values before the page runs. `metadata(cx).await?` combines layout + page
  metadata. `iter_context::<Crumb>(cx)` is useful for breadcrumbs (admin demo pattern).

### 4.4 Page metadata (`metadata` feature) ✅

Two approaches work; both are valid:

**A. Built-in `Metadata` (verified in probe)**

```rust
#[layout(with(
    Metadata::new()
        .title("NetChronicle Console")
        .description("Operate and inspect NetChronicle graph and metric state.")
))]
async fn root_layout(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                topcoat::metadata::tags()   // must be first in <head>
                <link rel="stylesheet" href=(APP_CSS)>
                <script src=(APP_JS) defer=""></script>
                topcoat::dev::script()
            </head>
            <body>…(slot)…</body>
        </html>
    })
}

#[page(with(Metadata::new().title("Search")))]
async fn search(cx: &Cx) -> Result<impl View> { … }
```

- `metadata::tags()` renders `<meta charset="utf-8">` first, then viewport, `<title>`,
  `<meta name="description">`, `og:*`, and `twitter:card` (with sensible defaults, e.g.
  `og:type=website`, viewport `width=device-width, initial-scale=1`, twitter card `summary`). ✅
  Verified output order and inherited description when a page overrides only the title.
- Pages override individual fields; unset fields inherit; `no_description()`, `no_canonical()`,
  `no_viewport()`, `no_images()` block inheritance; `Robots`/`OpenGraph`/`Twitter`/`Image`/`Url`
  builder APIs exist. `canonical(Url::Current)` / site-relative URLs require
  `.with(BaseUrl::new("https://…")?)` on the router (docs; not tested).
- `metadata(cx).await?` returns `PageMetadata`; `title()` returns **`Option<&Text>`**, not
  `Option<&str>`. `&Text` renders in `view!` and resolves translations; use `Text::resolve(cx)` or
  `.to_string()` if you need a string. ✅ Verified `if let Some(title) = page_metadata.title() {
  <p>"Page title: " (title)</p> }` rendered the page title. `Text::from("…")` / `.title("…")` takes
  strings.
- Per-request metadata: `#[page(with(Metadata::from_fn(async |cx| { … Ok(Metadata::new().title(…)) })))]`.
  ✅ Verified dynamic `<title>core-api</title>` on `/projects/1`; keep the loader infallible with a
  fallback title if the layout expects a branded 404 (see §3.6). `from_fn` takes `impl
  AsyncCxFn<Result<Metadata>>` (`async |cx|` closures work in edition 2024).
- The current frontend uses its own `PageMeta` route-context value and plain `<title>`/`<meta>` tags
  in the layout instead (also valid, and simpler if you don't need OG/Twitter inheritance). Note
  `Meta` context is built once at router build time for `with(...)`; use `BoxCxFn`/`from_fn` or a
  resolved value in the layout for per-request data.

**B. Plain `<title>` / `<meta>` tags** (used by the current console shell)

Render them directly in the root layout from route context (`try_context::<PageMeta>(cx)`), e.g.
`<title>(title)</title>`, `<meta name="description" content=(description)>`. This avoids `metadata`
feature coupling and dynamic `from_fn` head errors; you lose the built-in OG/Twitter defaults.

### 4.5 Rendering a view for tests / fragments ✅

- `ViewExt::single(self).await -> Result<ViewHandle>`: resolves a non-live view. It **panics** if the
  view is live (use `.first()` to discard live updates).
- `ViewHandle::render(&self, cx: &Cx) -> String`: HTML only (status/headers discarded).
- `ViewHandle::render_response(self, cx: &Cx) -> RenderedResponse { html, status_code, headers }`
  (requires the `router`/`http` feature — default). ✅ Verified with `(StatusCode::CREATED)` and a
  cache-control header.
- There is **no `Rendered` type** in v0.12.1; the old patterns are `.single().await?.render(cx)` and
  `.render_response(cx)`.
- ⚠️ A non-router `Cx::new()` is enough only for self-contained views/components. `href!` panics
  (needs the router's route table), and rendering an `Asset` panics without an `AssetConfig`
  ("attempted to access the asset config, but none was registered") 📖 source-verified; for full
  pages, use `Router::handle` (which supplies router context + assets + metadata route context).
- View rendering with `Asset`+`metadata::tags()`+`href!` works normally under `Router::handle`.

---

## 5. Assets, styling, UI, Tailwind

### 5.1 `asset!` — declaration & URL resolution ✅

```rust
use topcoat::asset::{Asset, asset};

// Bare path: relative to the crate root (directory containing Cargo.toml).
pub const APP_CSS: Asset = asset!("public/app.css");
pub const APP_JS: Asset = asset!("public/app.js");

// In a view:
view! {
    <link rel="stylesheet" href=(APP_CSS)>
    <script src=(APP_JS) defer=""></script>
}
```

- Path forms: `./`/`../` relative to the **source file**; `{mod}/...` relative to the module's child
  directory (`src/about.rs` → `src/about/`); bare paths relative to the crate root (`Cargo.toml`
  dir); `{out_dir}/...` from build.rs output; absolute paths as-is; `http(s)://...` downloaded and
  cached by the bundler (checksum option available). Missing local files are **compile errors**
  (docs/source). ✅ Bare paths and missing-file behavior source-verified; probe used `assets/...`,
  frontend uses `public/...` — either is fine; the source path does not determine the served URL.
- Rendering an `Asset` in a view resolves it through `AssetConfig` to:
  `/_topcoat/assets/<stem>-<16hex-hash>.<ext>` (e.g. `/ _topcoat/assets/app-85758ffd03612f7a.css`
  observed; hash is content-based). Rendering an asset missing from the loaded bundle **panics**
  ("failed to resolve asset … in the asset catalog") 📖.
- `Asset` is `Copy`; `Asset::id()` returns the deterministic `AssetId`. Options: `rename`,
  `extension`, `content_type`, `checksum: "sha256:…"` (named args to `asset!`; docs).
- Inline `asset!("…")` works too. Assets not referenced from the compiled binary are dropped from the
  bundle. `AssetConfig::hosted_at(base_url, catalog)` serves URLs from a CDN instead of the app.

### 5.2 Bundling & serving — how CSS/JS actually get served ✅

Topcoat's asset system is **not** a directory copier at runtime. `asset!` embeds a scrambled
declaration (`RawAsset`) into the binary; a bundler scans the built executable for those markers,
copies the files into an output directory with hashed names, and writes `manifest.toml`.

- **Runtime lookup:** `.assets(bundle)` registers one GET route per bundled file under
  `/_topcoat/assets/...` (served with the manifest's `Content-Type` and
  `Cache-Control: public, max-age=31536000, immutable`) and stores the `AssetConfig` in context.
  ✅ Verified both CSS and JS URLs served with `cache-control: public, max-age=31536000, immutable`,
  `content-type: text/css` / `text/javascript`; an unknown asset URL (`/_topcoat/assets/nope-123.css`)
  fell through to the branded `404` from `not_found!()` (`cache-control: no-store`, full layout).
- **`AssetBundle::load()`** looks for `<executable dir>/assets/manifest.toml`; missing → error
  (`no asset bundle at …`). `AssetBundle::load_dir(path)` loads a custom location. `TOPCOAT_ASSET_DIR`
  override is our own convention (used in probe and frontend `load_bundle`) ✅ verified.
- **Bundle output location:** next to the built executable:
  `target/debug/assets` for dev, `target/release/assets` for release. `topcoat asset bundle` (CLI)
  builds the app with the chosen profile, scans the executable, and writes there; `--out <dir>` writes
  elsewhere (then load with `load_dir` / `TOPCOAT_ASSET_DIR`); `--bin`/`--package` select the target.
  `topcoat dev` runs build + bundle automatically. `topcoat asset list` scans a binary, `topcoat asset
  clean` deletes bundles/cache. 📖 source-verified (CLI not installed here).
- **Programmatic bundling (verified, CLI-free):** the bundler lives in the `topcoat-asset` crate
  behind the `bundler` feature. Either add a small helper binary in a **separate crate** (or a
  normal dependency) that reads the built app binary and calls:
  ```rust
  // Cargo.toml of the helper: topcoat-asset = { version = "=0.12.1", features = ["bundler"] }
  use topcoat_asset::{Bundler, BundlerConfig};

  fn main() {
      let args: Vec<String> = std::env::args().skip(1).collect();
      let binary = std::fs::read(&args[0]).expect("read app binary");
      let out = &args[1];
      Bundler::new(&BundlerConfig::new())
          .bundle(&binary, out)
          .expect("bundle assets");
  }
  ```
  Run it against `target/debug/<bin>` and `target/debug/assets` (or `dist/assets` + env var).
  ✅ Verified with a helper binary against the probe app: it produced `manifest.toml` +
  `app-85758ffd03612f7a.css` + `app-34c3a06d0972740e.js`; the app then ran with
  `TOPCOAT_ASSET_DIR=dist/assets` and served the real hashed URLs. Later, copying the bundle to
  `target/debug/assets` made plain `./target/debug/topcoat-probe-core` work with no env.
  The current frontend's `scripts/bundle.sh` + `bundle-assets` helper follow this approach.
  ⚠️ **Do not add `topcoat-asset` as a dev-dependency of the app crate itself** (see §10.7).
- **`cargo run` workflow without a CLI:**
  1. `cargo build` (debug).
  2. Run the bundler helper on `target/debug/<bin>` → `target/debug/assets` (or `dist/assets` with
     `TOPCOAT_ASSET_DIR`).
  3. `cargo run` (or run the binary directly). If you edit assets and rebuild, re-run step 2.
- **Bundle freshness gotcha:** `AssetId` hashes crate name + path + options, **not file contents**.
  - Changing a file's contents without re-bundling keeps the old hash/filename; pages still resolve,
    but serve stale content.
  - Adding a new `asset!` declaration without re-bundling makes rendering that asset panic because
    its ID is missing from the catalog.
  - Re-run the bundler after any build that changes assets; in dev use `topcoat dev` or a rebuild
    script. Deploy the binary and its `assets/` directory from the same build; release bundle and
    debug bundle are separate. Do not reuse a bundle across profiles.
- **Deployment:** ship `target/release/<bin>` and `target/release/assets/` together (or `dist/assets`
  + `TOPCOAT_ASSET_DIR`). Since hashed files are immutable, a CDN/reverse proxy can cache
  `/_topcoat/assets/*` forever; HTML should not be cached or should be revalidated.
- **Tests:** `AssetBundle::load()` will look next to the **test binary** (`target/debug/deps/assets`)
  and fail. Options: load a real generated bundle with `load_dir` (e.g.
  `concat!(env!("CARGO_MANIFEST_DIR"), "/dist/assets")` if you bundle before tests), or use the
  synthetic manifest recipe in §7.3 (self-contained, no bundler/CLI). `tempfile` keeps the synthetic
  bundle alive for the router's lifetime.

### 5.3 Custom JS ✅

- Just declare `pub const APP_JS: Asset = asset!("public/app.js");`, include
  `<script src=(APP_JS) defer=""></script>`, and bundle. ✅ Verified served with
  `text/javascript`, immutable cache.
- Static files with fixed URLs (e.g. `/robots.txt`) can also be served via `fs` `.serve_dir`
  (see §3.9), or put them under `public/` and reference with `asset!`. Note: `public/` is not
  automatically served; `asset!("public/...")` bundles it under `/_topcoat/assets/...`.

### 5.4 Small progressive-enhancement JS

The console's JS is plain browser JS; no Node build. `defer=""` keeps the script from blocking parse.
Use data attributes/IDs emitted by components for hooks, and avoid hard-coded asset paths (use
`asset!`). For forms, `POST` + 303 keeps behavior correct without JS; JS can add busy states etc.
(Probe's `app.js` marks submit buttons busy.)

### 5.5 Tailwind — source-verified only (not chosen)

- Enable `tailwind` in both runtime and build deps:
  ```toml
  [dependencies]
  topcoat = { version = "=0.12.1", features = ["tailwind"] }
  [build-dependencies]
  topcoat = { version = "=0.12.1", default-features = false, features = ["tailwind"] }
  ```
  `build.rs`: `topcoat::tailwind::BuildConfig::new().render().unwrap();` (optionally
  `.input("styles.css")`). Layout: `<link rel="stylesheet" href=(tailwind::stylesheet!())>`;
  `stylesheet!` expands to `asset!("{out_dir}/tailwind.css")`, so it still needs asset bundling.
- By default `BuildConfig::render` **downloads the standalone Tailwind CLI release v4.3.2 from
  GitHub** (`tailwindlabs/tailwindcss` release asset, SHA-256 verified, cached under
  `<target>/topcoat/cache/tailwind`) — first build requires network/GitHub access; subsequent builds
  reuse the cache. A preinstalled CLI can be used via `.executable("tailwindcss")` or
  `.executable_env("TAILWIND_CLI")`. It scans literal class names in the package; classes assembled
  at runtime are not detected. It prints no `rerun-if-*` directives by default.
- **Decision for NetChronicle Console:** use handwritten CSS + `asset!`. Rationale: no build-time
  network dependency, no Node/Tailwind CLI, deterministic offline builds, full control over the
  design system, and the asset pipeline is already verified. Tailwind is only needed if you want
  Topcoat UI components unmodified (they are styled with Tailwind utilities).
- Note: our Tailwind probe build was aborted while downloading build deps; the above is from
  `docs/tailwind.md` + `crates/topcoat-tailwind` source, not a completed build.

### 5.6 Topcoat UI — source-verified only

- Copy-in component library: `topcoat ui init` writes a theme stylesheet `styles.css` and
  `components.toml`; `topcoat ui add <name>` copies `src/components/<name>.rs`, updates
  `src/components.rs` (or `src/components/mod.rs`) with `pub mod` declarations, records hashes in
  `components.toml`; `list`, `remove`, `--all`, `--overwrite`; components live in the registry crate
  (`crates/topcoat-ui/registry`, embedded in the CLI, so `ui` commands work offline once CLI is
  installed). Custom registries are supported via Cargo metadata.
- 34 components at v0.12.1: `accordion, alert, alert_dialog, avatar, badge, breadcrumb, button,
  card, checkbox, dialog, dropdown_menu, field, floating, hover_card, input, kbd, label,
  navigation_menu, pagination, popover, progress, radio_group, select, separator, sheet, sidebar,
  skeleton, spinner, switch, table, tabs, textarea, toggle, tooltip`.
- One built-in theme: `neutral` (`styles.css` imports `tailwindcss`, defines `:root`/`.dark` tokens
  such as `--background`, `--primary`, `--card`, etc., and maps them to Tailwind utilities;
  the theme references a "Geist" font). Requires Tailwind build integration to compile; the theme's
  CSS becomes the Tailwind input (`BuildConfig::new().input("styles.css")`).
- 10 components import `topcoat::icon::{icon, iconify::iconify_icon}` and reference `lucide:*`
  icons (`sidebar`, `checkbox`, `pagination`, `select`, `navigation_menu`, `dropdown_menu`,
  `alert` docs, `tooltip`, `toggle`, `breadcrumb`). Using those needs `icon-iconify` + a build.rs
  `iconify::BuildConfig::new().icon_set("lucide").stage()` (downloads/caches Iconify set) or
  editing them out. `button`, `card`, `input`, `field`, `badge`, `table`, `tabs`, `dialog`, etc.
  do not require icons.
- Components accept `attrs: attributes! { … }`, children, `variant`/`size` enum props, and expose
  `*_variants(...)` class helpers; extra classes are appended without Tailwind conflict resolution.
- Not usable as-is with handwritten CSS without rewriting their utility classes. Our recommendation
  is to build console components directly with `#[component]` + `class!` + our own CSS (as the
  probe does). If the CLI later becomes available and Tailwind is accepted, `topcoat ui init` +
  `add button card input field badge table` is the lowest-risk subset.

### 5.7 Icons & fonts (brief)

- `icon` and `font` are in default features; `IconData`/`icon(data:, label:)` and `font!` work
  offline. `icon-iconify` and `font-fontsource` need extra features; Iconify stages JSON sets at
  build time (downloads if missing; can vendor/cache with `.cache_dir`), Fontsource can use jsDelivr
  CDN or `host: Asset` for self-hosting.
- For the console we use inline SVG via `Unescaped` (or plain SVG markup) and system font stacks in
  CSS. No Iconify/Fontsource build steps, no icon-font dependency, no network at build or runtime.

---

## 6. Shared HTTP client & graceful backend failure

### 6.1 Verified pattern (probe `src/api.rs`) ✅

```rust
#[derive(Clone)]
pub struct ApiClient { http: reqwest::Client, base_url: String }

pub enum ApiError {
    Unavailable(String),                              // connect/timeout/transport
    Status { status: u16, code: String, message: String }, // parsed NetChronicle error envelope
    Decode(String),
}
// Display + std::error::Error implemented; NO manual From<ApiError> for topcoat::Error needed
// (the blanket `impl<E: Error + Send + Sync + 'static> From<E> for topcoat::Error` covers it;
//  adding your own `From` causes E0119 conflicting implementations).

impl ApiClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .connect_timeout(Duration::from_secs(2))
            .user_agent(concat!("netchronicle-console/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("reqwest client");
        Self { http, base_url: base_url.into().trim_end_matches('/').to_owned() }
    }
    pub fn from_env() -> Self {
        Self::new(std::env::var("NETCHRONICLE_API_URL").unwrap_or_else(|_| "http://127.0.0.1:8080".into()))
    }
    pub async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        let url = format!("{}{}", self.base_url, path);
        let response = self.http.get(&url).send().await.map_err(|e| {
            if e.is_timeout() { ApiError::Unavailable(format!("request to {url} timed out")) }
            else if e.is_connect() { ApiError::Unavailable(format!("could not connect to {url} (is the NetChronicle server running?)")) }
            else { ApiError::Unavailable(e.to_string()) }
        })?;
        let status = response.status();
        let body = response.bytes().await.map_err(|e| ApiError::Unavailable(e.to_string()))?;
        if !status.is_success() {
            // NetChronicle error envelope: {"error":{"code":"...","message":"..."}}
            let (code, message) = serde_json::from_slice::<ErrorEnvelope>(&body)
                .map(|e| (e.error.code, e.error.message))
                .unwrap_or_else(|_| ("unknown".into(), String::from_utf8_lossy(&body).chars().take(200).collect()));
            return Err(ApiError::Status { status: status.as_u16(), code, message });
        }
        serde_json::from_slice(&body).map_err(|e| ApiError::Decode(e.to_string()))
    }
}
```

Wire it on the router; handlers read it from context (shared by reference, `Clone` not required for
the stored value, but cloning `ApiClient`/`reqwest::Client` is cheap):

```rust
module_router!()
    .assets(assets)
    .with(ApiClient::from_env())
    .layer(LayerFn::new(None::<&'static Path>, security_headers))
    .build()
```

```rust
let api = context::<ApiClient>(cx);            // panics if not registered
let (health, stats) = tokio::join!(api.health(), api.stats());  // concurrent calls
```

- `context::<T>(cx)` keys by **exact Rust type**; `try_context::<T>(cx)` returns `Option<&T>`.
  Router `.with(value)` values must be `Send + Sync + 'static`, built once at router construction
  (for tests, `router_with(ApiClient::new(mock_url), bundle)` rebuilds with a mock); use
  `Cx::with`/layers for per-request values.
- NetChronicle API base path is `/v1/...` (`/v1/health`, `/v1/stats`, `/v1/capabilities`, …). The
  client's `base_url` is `http://127.0.0.1:8080`; `NETCHRONICLE_API_URL` override is our convention.
  Error envelope: `{"error":{"code":"...","message":"..."}}`; `ApiError::Status` parses it.
- Timeouts: reqwest `.timeout(5s)` + `.connect_timeout(2s)`; backend down on localhost fails
  immediately with connection refused. ✅ Verified `/dashboard` with backend down returned `502`
  in <1s and included the message `backend unavailable: could not connect to
  http://127.0.0.1:8080/v1/health (is the NetChronicle server running?)`.

### 6.2 Graceful backend-down UX ✅

Two verified patterns (choose per page):

1. **Degrade inside the page** (preferred for dashboards/lists): call the API, and render an error
   state with a meaningful status and retry link.
   - Probe `/dashboard`: `tokio::join!(health, stats)`; success renders stats/health; failure renders
     a `502 Bad Gateway` HTML page (still the full shell, nav, CSS) with `<div class="alert
     alert-error" role="alert">`, the connection message, an instruction, and a `Retry` link
     (`href!(dashboard)`). `cache-control: no-store` is declared in the error view. ✅
   - Probe `/status`: renders `200 OK` with an inline error alert and shell/admin layout, so the
     page remains inspectable; uses `match health` inside a single `view!`. ✅
   - For per-call errors (e.g. one widget fails), render an inline error card rather than failing the
     page: use `.boxed()` branches or `Option`/`Result` fields precomputed before building the view.
   - Don't leak raw internal error details if they may contain paths/secrets; `ApiError` maps
     transport/HTTP failures to short, safe text. `ApiError::Status` includes the backend's
     `message` (NetChronicle's error envelopes are client-safe by design).
2. **Return a router error and let `error_boundary` brand it**: `Err(service_unavailable(5).into())`
   from a page, with `ServiceUnavailableError` handled in the root/section boundary (renders 503
   through the layout). Remember: fallback must set `(StatusCode::SERVICE_UNAVAILABLE)`; the
   `Retry-After` header from the error is not carried over unless re-declared. Use this when the
   whole page cannot be served; use pattern 1 for partial/degraded UIs.

### 6.3 Per-request memoization (`#[memoize]`) ✅

For data needed by both a page and a layout/metadata/loader (or by several components), top-level
`#[memoize]` caches within one request:

```rust
use topcoat::context::{Cx, memoize};

#[memoize]
async fn load_health(cx: &Cx) -> Result<Health, ApiError> {
    context::<ApiClient>(cx).health().await
}

// In a page: returns &Result<Health, ApiError>
let health = load_health(cx).await;
match health {
    Ok(health) => { /* health: &Health */ }
    Err(error) => { /* error: &ApiError */ }
}
```

- ✅ Compiled and used in probe `/status` (backend up/down tests pass). Requirements: first arg
  `cx: &Cx`, other args `Hash`, return `Send + Sync + 'static`; cache key includes argument hashes
  and the context values the function reads; cache is per request. `#[memoize(as_ref)]` changes
  `Option<T>`/`Result<T, E>` to `Option<&T>`/`Result<&T, &E>`.
- Do not use memoize for cross-request caching; for shared state that persists, register a
  `Send + Sync` store on the router (e.g. `Mutex`/`RwLock`/cache map) or let the backend cache.

---

## 7. Testing recipes

### 7.1 Architecture prerequisite: `lib.rs` + `main.rs` ✅

Integration tests in `tests/` can only import a **library** crate. Keep the route tree and
`router()`/`router_with()` in `src/lib.rs` (with `pub mod app; pub mod client; …`), and a thin
`src/main.rs` that calls `netchronicle_console::router(state)` + `topcoat::start`. The probe follows
this exactly (`src/lib.rs`, `src/main.rs`, `tests/routes.rs`). `cargo test` runs 15 integration tests
in ~0.02 s after compile.

### 7.2 In-process requests with `Router::handle` ✅

Exact types/signatures (verified against `topcoat-router` and compiled):

```rust
use topcoat::router::{Body, Router, StatusCode, to_bytes};

// Request = http::Request<topcoat::router::Body>
fn get(uri: &str) -> http::Request<Body> {
    http::Request::builder()
        .method("GET")
        .uri(uri)
        .header("host", "127.0.0.1:3000")   // needed for OriginPolicy same-origin fallback tests
        .body(Body::empty())
        .unwrap()
}

let response: http::Response<Body> = router.handle(get("/")).await;
let status = response.status();
let (parts, body) = response.into_parts();
let bytes = to_bytes(body, usize::MAX).await.unwrap();
let html = String::from_utf8(bytes.to_vec()).unwrap();
```

- `Router::handle(&self, request: Request<Body>) -> Response<Body>`; `Router::handle_with<V:
  ContextValues>(request, values)` supplies extra context for the request (tuple or `ContextMap`),
  e.g. `router.handle_with(req, (OriginPolicy::trust_origins(["https://x"]),)).await` ✅.
- Body collection: `topcoat::router::to_bytes(body, usize::MAX)` (no extra dependency), or
  `http_body_util::BodyExt::collect`. `http = "1"` dev-dep matches topcoat's `http` 1.x.
- Form POST: `Body::from("name=Ada+Lovelace")` + header
  `content-type: application/x-www-form-urlencoded`; JSON POST: `Body::from(json)` + `application/json`.
- What `Router::handle` does **not** include: server-added headers (`content-length`, `date`) and
  HEAD body suppression. Compression is applied inside the router (`compression` feature), so
  compressible responses negotiated with `Accept-Encoding` can be compressed and carry
  `vary: accept-encoding`; this is visible over HTTP and in router-level tests (source-verified in
  `compression.rs` tests). ✅ In-process `HEAD /` returned status 200, `content-type: text/html`, and
  a full body; over real HTTP, `curl -I` showed `content-length` and no body. Test wire behavior over
  a spawned server/e2e if it matters.
- Assertions used in the probe: status, `content-type`, `cache-control`, `allow`, `location`,
  `x-api-layer`, `x-frame-options`, `x-content-type-options`, `referrer-policy`; HTML substrings for
  layout/title/escaped content; JSON body equality.
- For route modules that read body params, body types used in `#[page]`/`#[route]` must have at least
  the handler's visibility (`pub(crate) struct LoginForm` when `pub(crate) async fn submit(...)`),
  otherwise `private_interfaces` warning/error. ✅
- Tests that need a mock backend: spawn a tiny `tokio::net::TcpListener` HTTP/1.1 responder (see
  probe `tests/routes.rs::spawn_mock_backend`; returns `Connection: close` and JSON; ~40 lines) and
  build the router with `ApiClient::new(format!("http://{addr}"))`. For backend-down, point at a
  closed port (probe uses `http://127.0.0.1:1`). ✅ All verified.

### 7.3 Self-contained asset bundle for tests (recommended recipe) ✅

`Router::handle` on pages renders `asset!("public/app.css")`; that needs an `AssetConfig` in context.
To avoid requiring the CLI or a prior bundle step in `cargo test`, build a synthetic bundle in a
temp dir using public APIs:

```rust
use topcoat::asset::{AssetBundle, AssetId, AssetOptions};
use topcoat_probe_core::router_with;

fn test_bundle() -> (AssetBundle, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));

    // AssetId = FNV1a(crate_name + "\0" + location) mixed with options.
    // CRATE_NAME is the underscored lib crate name; location is the asset path
    // relative to the crate root (Cargo.toml directory).
    const OPTIONS: AssetOptions = AssetOptions::NONE;
    let css_id = AssetId::new("topcoat_probe_core", "assets/app.css", &OPTIONS);
    let js_id  = AssetId::new("topcoat_probe_core", "assets/app.js",  &OPTIONS);

    std::fs::copy(manifest_dir.join("assets/app.css"), dir.path().join("app-test.css")).unwrap();
    std::fs::copy(manifest_dir.join("assets/app.js"),  dir.path().join("app-test.js")).unwrap();

    let manifest = format!(
        "version = 1\n\n[[assets]]\nid = {}\nfile = \"app-test.css\"\nhash = \"test\"\ncontent_type = \"text/css\"\n\n[[assets]]\nid = {}\nfile = \"app-test.js\"\nhash = \"test\"\ncontent_type = \"text/javascript\"\n",
        css_id.as_u64(), js_id.as_u64(),
    );
    std::fs::write(dir.path().join("manifest.toml"), manifest).unwrap();
    (AssetBundle::load_dir(dir.path()).unwrap(), dir)
}

fn test_router(api_base: &str) -> (topcoat::router::Router, tempfile::TempDir) {
    let (bundle, dir) = test_bundle();
    (router_with(ApiClient::new(api_base), bundle), dir)
}
```

- For the NetChronicle frontend's `asset!("public/app.css")` / `asset!("public/app.js")`, the IDs are
  `AssetId::new("netchronicle_console", "public/app.css", &AssetOptions::NONE)` and
  `AssetId::new("netchronicle_console", "public/app.js", &AssetOptions::NONE)`.
  Extend the manifest for any additional `asset!` the pages under test render (e.g. an icon SVG);
  check with the bundler/manifest output if unsure. `AssetId::new` is public and documented for this.
- The synthetic bundle serves files as `/_topcoat/assets/app-test.css` etc. (content-type and cache
  headers come from the manifest entries), so tests assert `/_topcoat/assets/app-test.css`. ✅ Verified:
  home page resolved these URLs; asset endpoints returned `200`, `text/css`/`text/javascript`,
  `cache-control: public, max-age=31536000, immutable`. The real bundler's hashed names were verified
  separately with the running app (`/_topcoat/assets/app-85758ffd03612f7a.css`).
- Alternative if you already bundle for tests: `AssetBundle::load_dir(concat!(env!("CARGO_MANIFEST_DIR"),
  "/dist/assets"))` and keep `topcoat asset bundle --out dist/assets` in the test script. For
  `target/debug/assets`, derive `target/debug` from `std::env::current_exe()` (test binaries live in
  `target/debug/deps/`): `current_exe().parent().parent().join("assets")`.
- ⚠️ Avoid trying to call the real `Bundler` from an integration test by adding `topcoat-asset` as a
  dev-dependency: macro path resolution sees dev-dependencies and the **library** target's `asset!`
  then emits `::topcoat_asset::…`, which is not linked into the lib → compile error
  (`cannot find topcoat_asset in the list of imported crates`). ✅ Reproduced. Put a bundler helper in
  a separate crate, or add `topcoat-asset` (bundler) as a normal dependency, or use the synthetic
  manifest.
- `Router::handle` tests don't need `TOPCOAT_ASSET_DIR`; `AssetBundle::load()` in `main` still needs
  the real bundle at run time.

### 7.4 Rendering views/components directly ✅

```rust
use topcoat::{context::Cx, router::StatusCode, view::{ViewExt, view}};

let owned = Cx::new();
let cx = &owned;   // `view!` captures the variable named `cx`; bind a reference to reuse it

let view = view! {
    <div class="demo">
        badge(label: "New", tone: "ok")
        <p>"Hello, " ("Ada & Grace")</p>
    </div>
};
let handle = view.single().await.unwrap();
let html = handle.render(cx);
assert_eq!(html, "<div class=\"demo\"><span class=\"badge badge-ok\">New</span><p>Hello, Ada &amp; Grace</p></div>");

let handle = view! {
    (StatusCode::CREATED)
    ((http::header::CACHE_CONTROL, http::HeaderValue::from_static("no-store")))
    <p>"made"</p>
}.single().await.unwrap();
let rendered = handle.render_response(cx);
assert_eq!(rendered.status_code, Some(StatusCode::CREATED));
assert_eq!(rendered.headers.get("cache-control").unwrap(), "no-store");
assert_eq!(rendered.html, "<p>made</p>");
```

- `href!` in such views panics outside a router request (verified `#[should_panic(expected =
  "not registered")]`). `asset!` in such views needs an `AssetConfig` in `cx` (use `Router::handle`
  for those pages). `metadata::tags()`/`metadata(cx)` are route-context based; use `Router::handle`.
- `view.single()` panics on live views; `.first()` discards updates. There is no `Rendered` type.

### 7.5 HTTP-level tests (optional, source-verified recipe)

For real headers/compression/static files/HEAD, bind port 0 and use `serve_until` with a shutdown
channel (not compiled in this probe, but signatures match):

```rust
let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
let addr = listener.local_addr().unwrap();
let (tx, rx) = tokio::sync::oneshot::channel::<()>();
let server = tokio::spawn(async move {
    topcoat::serve_until(listener, router, async { let _ = rx.await; }).await
});
let html = reqwest::get(format!("http://{addr}/")).await.unwrap().text().await.unwrap();
let _ = tx.send(());
server.await.unwrap().unwrap();
```

For browser-level checks (JS, navigation, forms), the existing Playwright setup in `frontend/e2e`
covers behavior; Rust tests cover routing/rendering/CSRF/error paths.

---

## 8. Idiomatic patterns from `examples/` and `demos/admin` (v0.12.1)

Worth copying:

- `examples/error`: root `#[layout]` with `error_boundary` downcasting `NotFoundError`/`ForbiddenError`
  and a single `view!` computing `(status, heading)`; root `not_found!()`; `ok_or_not_found()?` in the
  page; `forbidden()` from an admin page; `rewrite(...)` for server-side redirects (not needed here).
- `examples/module-router`: `module_router!()` in `app.rs`, `_marketing` group layout, section
  layouts, child module pages; `href!` navigation.
- `examples/path-query-params`: `module_param!`, `#[query_params(error = bad_request)]`,
  `query_params::<T>(cx)?`, catch-all paths.
- `examples/metadata`: layout `with(Metadata::new()...)` defaults, page overrides, `metadata(cx).await?`
  read in body, `Metadata::from_fn` + `#[memoize(as_ref)]` for product data.
- `examples/context`: router `.with(value)`, child contexts in layers (`next.run(&cx.with(..), body)`),
  helpers reading context.
- `examples/tailwind`, `examples/ui`: build.rs + Tailwind + UI components (not our path).
- `demos/admin` (closest to a real console):
  - `src/app.rs`: `module_router!().discover().assets(AssetBundle::load().unwrap()).layer(CookieLayer::new()).layer(RuntimeLayer::new())`; root layout with `metadata::tags()`, Tailwind stylesheet, font, runtime script, locale/theme layers; `_admin` group for sidebar shell; `_common`, `features/*` separation.
  - `_admin.rs`: sidebar/topbar shell using route context (`Section`, `Crumb` via `BoxCxFn`), `element_id`, `signal`/`link` runtime interactions, UI components. Good reference for breadcrumbs/section active state (exact `is_current` doesn't handle nested detail routes; admin uses `Section` context in layouts/pages).
  - `components/*`: copy-in UI components; `button_variants` class helper.
  - `features/*`: business logic decoupled from routes; `require_user(cx)` etc.
  - `tests/registry_sync.rs`: verifies copied components match the UI registry hashes.
- `demos/admin` also shows the pattern of a `Section` enum in route context per page
  (`#[layout(with(Section::Orders))]` etc.) and `Metadata::from_fn` combining `Crumb`/`Section` for
  dynamic titles.

---

## 9. Recommended skeleton for `frontend/`

The existing `frontend/` crate has already grown into a superset of this (lib+bin, `app.rs`,
`_console` group, `client/`, `components/`, `public/app.css|js`, security headers, asset bundling
script). The verified minimal skeleton below is the baseline it follows; use it as a checklist.

### 9.1 Files

```text
frontend/
  Cargo.toml                 # [workspace] + topcoat = "=0.12.1"
  Cargo.lock                 # committed (own workspace)
  src/
    main.rs                  # thin: state + topcoat::start(router(state))
    lib.rs                   # pub mod app, client, components; pub use app::{router, router_with}
    app.rs                   # module_router!(), assets, state, layers, root layout, home, not_found!()
    app/                     # route modules (each module = URL segment; _group = section)
      _console.rs            # section layout (sidebar/topbar)
      _console/overview.rs
      _console/...           # pages
    components.rs            # shared #[component]s (button, badge, card, field, …) or components/
    client.rs                # ApiClient + models + ApiError + api helper functions
  public/
    app.css                  # handwritten CSS (asset!("public/app.css"))
    app.js                   # progressive enhancement (asset!("public/app.js"))
  scripts/
    bundle.sh                # cargo build + bundler helper -> target/debug/assets (or dist/assets)
  tests/
    routes.rs                # Router::handle integration tests + synthetic bundle
```

### 9.2 `src/main.rs`

```rust
use netchronicle_console::{client::ConsoleState, router};

#[tokio::main]
async fn main() {
    let state = ConsoleState::from_env();
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());
    let port = std::env::var("PORT").unwrap_or_else(|_| "3000".to_owned());
    eprintln!("NetChronicle Console: http://{host}:{port} (backend {})", state.api.base_url());

    if let Err(error) = topcoat::start(router(state)).await {
        eprintln!("server error: {error}");
        std::process::exit(1);
    }
}
```

### 9.3 `src/lib.rs`

```rust
pub mod app;
pub mod client;
pub mod components;

pub use app::{router, router_with};
```

### 9.4 `src/app.rs` (shape verified in probe)

```rust
mod _console;

use topcoat::{
    Result,
    asset::{Asset, AssetBundle, RouterBuilderAssetExt, asset},
    context::{Cx, try_context},
    router::{
        Body, HeaderName, HeaderValue, LayerFn, LayerFuture, Next, Path, Router, Slot, StatusCode,
        error::NotFoundError, header, layout, module_router, not_found, page,
        response::response_headers,
    },
    view::{View, error_boundary, view},
};
use crate::{
    client::ConsoleState,
    components::not_found_page,
};

pub const APP_CSS: Asset = asset!("public/app.css");
pub const APP_JS: Asset = asset!("public/app.js");

pub fn router(state: ConsoleState) -> Router {
    router_with(state, load_bundle())
}

pub fn router_with(state: ConsoleState, assets: AssetBundle) -> Router {
    module_router!()
        // .discover() if using runtime shards/procedures or explicit-path handlers
        .discover()
        .assets(assets)                       // serves /_topcoat/assets/* and resolves Asset in views
        .with(state)                          // shared state; read with context::<T>(cx)
        .layer(LayerFn::new(None::<&'static Path>, security_headers))
        // register RuntimeLayer after application layers if using topcoat::runtime
        .build()
}

pub fn load_bundle() -> AssetBundle {
    if let Some(dir) = std::env::var_os("TOPCOAT_ASSET_DIR") {
        return AssetBundle::load_dir(&dir).unwrap_or_else(|error| {
            panic!("failed to load asset bundle from TOPCOAT_ASSET_DIR={}: {error}", dir.display())
        });
    }
    AssetBundle::load().unwrap_or_else(|error| {
        panic!("no asset bundle next to the executable ({error}); run the asset bundling step first")
    })
}

fn security_headers<'a>(cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
    Box::pin(async move {
        let headers = response_headers(cx);
        headers.append(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
        headers.append(HeaderName::from_static("x-frame-options"), HeaderValue::from_static("DENY"));
        headers.append(HeaderName::from_static("referrer-policy"), HeaderValue::from_static("same-origin"));
        next.run(cx, body).await
    })
}

#[layout]
async fn root_layout(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    // PageMeta route context (set per page/section) drives title/description.
    let meta = try_context::<crate::ui::PageMeta>(cx).copied();
    let title = meta.map(|m| format!("{} · NetChronicle Console", m.title))
        .unwrap_or_else(|| "NetChronicle Console".to_owned());

    Ok(view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <title>(title)</title>
                <link rel="stylesheet" href=(APP_CSS)>
                <script src=(APP_JS) defer=""></script>
                topcoat::dev::script()
            </head>
            <body>
                error_boundary(
                    fallback: |error| {
                        if error.downcast_ref::<NotFoundError>().is_none() {
                            return Err(error);
                        }
                        Ok(view! {
                            (StatusCode::NOT_FOUND)
                            ((header::CACHE_CONTROL, HeaderValue::from_static("no-store")))
                            not_found_page()
                        })
                    },
                    (slot)
                )
            </body>
        </html>
    })
}

#[page]
async fn home(cx: &Cx) -> Result<impl View> { /* redirect or overview */ }

not_found!();
```

Notes:
- `not_found!()` at the root gives branded 404s through the layouts. If you use `topcoat::metadata`,
  put `topcoat::metadata::tags()` first in `<head>` and set `Metadata` via `with(...)`/`from_fn`
  instead of `PageMeta` (don't mix both unless intentional).
- `_console` group module holds the shell layout + pages; its layout can read `PageMeta`/`Section`
  route context (exact `is_current` is insufficient for nested detail routes).
- If you use `fs` static files, never combine `.public_dir("./public")` with root `not_found!()`;
  use `.serve_dir("/public/{*file}", "./public")` or keep static URLs under `asset!`.
- Error boundary should downcast the errors you render (`NotFoundError`, `ForbiddenError`,
  `ServiceUnavailableError`, optionally `BadRequestError`); rethrow all others.

### 9.5 Styling approach (recommended)

- Handwritten `public/app.css` (design tokens via CSS custom properties, light/dark via
  `data-theme`/`prefers-color-scheme`, layout, components, responsive rules) + small
  `public/app.js` (progressive enhancement).
- `asset!("public/app.css")` / `asset!("public/app.js")`; content hashes + immutable cache; loaded
  with `<link rel="stylesheet" href=(APP_CSS)>` and `<script src=(APP_JS) defer=""></script>`.
- No Tailwind/Node/icon build steps; deterministic offline builds.
- Component classes: build class strings with `class!` so absent entries are skipped and variants
  compose (`class!("btn", "btn-primary" if primary, extra)`); forward `attributes!` for callers.
- Inline SVG icons as trusted constants via `Unescaped::new_unchecked` (or plain markup); include
  `aria-hidden="true"` for decorative icons and `aria-label`/visually hidden text when meaningful.

### 9.6 Bundle workflow for `cargo run` / release

- Dev with CLI (when available): `topcoat dev` (build + bundle + reload).
- Without CLI:
  ```sh
  cargo build
  # programmatic bundler helper (separate crate or normal dep):
  cargo run --bin bundle-assets -- target/debug/netchronicle-console target/debug/assets
  cargo run          # or ./target/debug/netchronicle-console
  ```
  or bundle to `dist/assets` and set `TOPCOAT_ASSET_DIR=dist/assets`.
- Release:
  ```sh
  cargo build --release
  <bundler> target/release/netchronicle-console target/release/assets
  ```
  Ship binary + `assets/` together. `topcoat asset bundle --release` does the equivalent when CLI is
  installed.
- Re-run bundling after any asset change or new `asset!`; IDs are content-independent (see §5.2).
- `scripts/bundle.sh` should fail loudly if the built binary or output dir is missing; `.gitignore`
  should ignore `target/`, generated bundles (`dist/assets`, `target/debug/assets`), and local
  runtime files. The current frontend `.gitignore` already ignores `/target/`; add `dist/` if used.

### 9.7 Tests

- Put `tests/routes.rs` in `frontend/`; use `router_with(state, synthetic_bundle)` + `Router::handle`.
- Cover: home/layout/metadata/nav active, path params + 404 + 400, query params + 400, form
  validation + 303 PRG + safe redirect, error boundary 403/503/500 + `not_found!()`, JSON/layer
  headers/405, OriginPolicy cross-site vs same-origin vs trusted, backend up (mock TCP) and down
  (closed port) error states, assets served, HEAD/405.
- Keep a mock-backend helper in the test file (no external dependency) or use `wiremock` if preferred
  (not needed).
- E2E/Playwright covers client JS and visual behavior; Rust tests cover server semantics.

---

## 10. Gotchas checklist (verified)

Each item was hit or directly verified in the probe unless marked 📖.

1. **Handler name shadows bindings (const patterns).** `#[page] async fn home(...)` emits a
   `const home: home`. Writing `let home = href!(home);` in the same module fails with
   `expected Href<home, …>, found home` because the pattern `home` resolves to the const, not a fresh
   binding. Use `let home_link = href!(home);` (probe). Same for `search`, `login`, etc. in their own
   modules.
2. **Visibility for `href!`.** Handler structs inherit the function's visibility. A non-`pub` handler
   cannot be referenced by `href!` from another module (`E0603: struct … is private`). Intermediate
   modules also must be visible (`pub(crate) mod status;` inside `_admin` if `app` links to
   `_admin::status::page`). Make handlers `pub(crate)` (or `pub(super)` for parent-only) and modules
   `pub(crate)` where needed. Probe needed this for nav links and sibling links.
3. **`#[page]` body parameter leaks a `…Props` type.** A `pub(crate) async fn submit(Form(input):
   Form<LoginForm>)` generates `SubmitProps { body: Form<LoginForm> }` at `pub(crate)`; `LoginForm`
   must be at least as visible (`pub(crate)`) or you get `private_interfaces` warnings/errors.
4. **`view!` moves `cx`.** It always captures the variable named `cx`, even if no component uses it.
   With `let cx = Cx::new(); let v = view! { … }; v.single().await?.render(&cx)` → borrow-of-moved
   error. Use `let owned = Cx::new(); let cx = &owned;` (probe).
5. **Different `view!` types in branches.** `match`/`if` returning different `view!`s needs
   `.boxed()` (`topcoat::view::ViewExt`), or put the branch inside one `view!`. Prefer one `view!`
   with `if`/`match`; use `.boxed()` when data loading happens in Rust between branches.
6. **`href!` needs the router request context.** Rendering a view containing `href!` via
   `.single()` + `Cx::new()` panics: `page \`…\` is not registered on the router serving this
   request`. Asset rendering without `.assets(...)` panics with `attempted to access the asset config`.
   Use `Router::handle` for full pages; pre-resolve hrefs to strings for fragment-only tests.
7. **Do not add `topcoat-asset` as a dev-dependency** in a crate using `asset!`: macro path resolution
   (`proc-macro-crate`) sees dev-dependencies and emits `::topcoat_asset::…` in the library target,
   which doesn't link it → `cannot find topcoat_asset in the list of imported crates`. Use a separate
   bundler crate, a normal dependency, or the synthetic manifest test recipe.
8. **`error_boundary` only catches views inside it, only types you downcast, and doesn't set status.**
   Fallback must include `(StatusCode::…)`; return `Err(error)` to rethrow. `Retry-After` from
   `service_unavailable` is lost when the boundary renders a view. Layout `<head>` (e.g.
   `metadata::tags()`) is outside the boundary — keep metadata loaders infallible with fallbacks.
   Uncaught router errors (`BadRequestError`, `NotFoundError`, etc.) render **plain text**.
9. **`.public_dir("./public")` conflicts with `not_found!()`** at root: router build panics
   `failed to register route: conflicts with registered route \`/{*file}\``. Use
   `.serve_dir("/public/{*file}", "./public")` or `asset!`. (`fs` feature required.)
10. **Asset bundle is required at runtime and must be refreshed.** `AssetBundle::load()` fails if
    `<exe dir>/assets/manifest.toml` is missing (the probe's panic message includes the
    `topcoat asset bundle` hint). Adding an `asset!` without re-bundling panics at render; changing
    content without re-bundling serves stale bytes under the old hash. In tests the exe is under
    `target/debug/deps/`, so `AssetBundle::load()` fails — use `load_dir` or a synthetic bundle.
11. **`asset!` local paths are compile-time checked**; a missing file fails compilation. Bare paths are
    crate-root relative; `./`/`../` are source-file relative; `{mod}/` is module-child-relative.
12. **`OriginPolicy` rejects before layers.** Cross-site POST returns plain `403 forbidden` with no
    security headers and no layer effects. Non-browser requests without `Origin`/`Sec-Fetch-Site` pass;
    tests must set `Host` when testing origin matching; custom ports work because `Origin` includes
    the port; use `trust_origins` for legitimate cross-origin callers.
13. **`is_current` is exact-path; trailing slash defaults to 308 redirect; 405 has `Allow`.**
    `/projects` is not current on `/projects/1`; build section highlighting from route context or
    path prefixes. `TrailingSlash::{Redirect(default, 308), Serve, Strict}`.
14. **`Option` props need explicit `Some` unless `#[into]`; `#[default]` only fills omitted args.**
    `#[default] #[into] subtitle: Option<&str>` lets callers write `subtitle: "text"` or omit it.
15. **`metadata().title()` returns `Option<&Text>`**, not `Option<&str>`; render `&Text` in `view!`
    (`(title)` where `title: &Text`) or use `.resolve(cx)`/`.to_string()`; `Text` is not directly a
    node type (only `&Text` implements `NodeViewParts`).
16. **`Form` requires the urlencoded content type** on non-GET/HEAD; missing/wrong → plain 400
    `bad request: expected request with \`Content-Type: application/x-www-form-urlencoded\``. `Form` on
    GET/HEAD reads the query string. `Option<Form<T>>` treats absent content-type/query as `None` but
    still errors on malformed input.
17. **`query_params!` has no `#[serde(default)]` magic and can't map errors to `service_unavailable`.**
    Use `Option<T>` for optional keys; supported `error =` forms: `not_found`, `unauthorized`,
    `forbidden`, `bad_request`, `redirect`, `redirect_permanent`. Same set for `path_param!`/
    `module_param!` `else` clauses. `bad_request` messages are public; don't put secrets in them.
18. **`Router::handle` is not the wire.** No `content-length`/`date`; HEAD returns the body in-process
    (HTTP server strips it); compression headers still appear. Test status/headers/HTML, not wire
    framing.
19. **`topcoat::start` doesn't auto-increment ports** (`topcoat dev` does). `HOST`/`PORT` invalid
    values return `io::Error`; `topcoat::start` handles SIGTERM/Ctrl+C gracefully (exit 0, 30 s
    in-flight timeout).
20. **Blanket `From` for `topcoat::Error`.** Implement `std::error::Error + Send + Sync + 'static`
    for custom errors and use `?`; do **not** write `impl From<MyError> for topcoat::Error` (conflicts
    with the blanket impl, E0119). If you want a router status/body, return the `error::*` type or
    map to one.
21. **Unknown errors → bare 500** (`internal server error`), no message leak. Use
    `internal_server_error(error)` to preserve the cause for logs if needed (docs).
22. **Default features are broad; lean features need `discover` and `metadata` re-added.** If you
    disable defaults, `module_router!()`/`.discover()`/`Metadata`/asset routes need their features.
23. **`topcoat::dev::script()` is a no-op outside dev** (verified no `/dev.js` in plain run), so it can
    stay in layouts.
24. **A `#[page]`/`#[route]` handler must take `cx: &Cx` first** even if unused; compile error
    otherwise. Components likewise. `#[layout]` must take `(cx, slot: Slot<'_>)`; `#[layer]` must take
    `(cx, body: Body, next: Next<'_>)`.
25. **Module layout files:** use `src/app.rs` + `src/app/...` or `src/app/mod.rs`; declare every route
    module with `mod`; `module_router!()` only sees compiled modules. `_group` modules are URL-less;
    `segment!(rename: "...", kind: Static|Group|Param|CatchAll)` overrides; cannot combine
    `module_param!` + `segment!` in one module.
26. **`RouterBuilder::with` values are global and `Send + Sync + 'static`**; `context::<T>` panics if
    missing (use `try_context`); values shadow by exact type; per-request values via `Cx::with`/layer
    child context; route context via `with(...)`.
27. **`#[memoize]`** requires `cx: &Cx` first, hashable args, `Send + Sync + 'static` output; returns
    `&T`; context-dependent cache keys; same-argument recursion panics; cache is per request.
28. **No `Rendered` type** in 0.12.1: use `.single().await?`, `.render(cx)`, `.render_response(cx)`.
29. **`topcoat new` destination must not exist**; generated manifest lacks `[workspace]`; generated
    deps use `version = "0.12.1"` not `=0.12.1`. `--recommended` requires DB migrations and network at
    build time (Tailwind/Iconify downloads); `--minimal` is lean.
30. **Tailwind/UI need build-time downloads and build.rs**; `topcoat-cli` 0.12.1 wasn't available here
    (installed was 0.7.0). Custom CSS + `asset!` avoids all of it.
31. **Spread attributes (`(attrs)`) render in unspecified order.** ✅ Observed both `class`-first and
    `data-role`-first output across runs for the same component. Assert attribute presence with
    `contains` (or parse HTML) rather than exact tag equality in tests. Literal attributes written
    directly in `view!` render in source order; only spread/`attributes!` collections are unordered.

---

## 11. Explicitly unverified / source-only

- `topcoat-cli` v0.12.1 commands: `topcoat new`, `topcoat dev`, `topcoat fmt`, `topcoat asset
  list|bundle|clean`, `topcoat ui init|add|list|remove`. Behavior described from `crates/topcoat-cli`
  + `docs/cli/*.md`; the installed binary in this environment was v0.7.0 and the 0.12.1 `cargo install`
  did not finish. The equivalent asset bundling was verified programmatically (§5.2).
- Tailwind build: `BuildConfig::render` download/cache/scan behavior is source/docs-verified
  (`crates/topcoat-tailwind`, `docs/tailwind.md`); the probe build was killed during dependency
  downloads. Not chosen for the console.
- Topcoat UI components: registry contents, theme, CLI behavior, and icon dependencies are
  source-verified; no UI components were compiled/rendered here (they require Tailwind for styling;
  their Rust source is plain `#[component]` code and could be adapted).
- Iconify (`icon-iconify`) and Fontsource (`font-fontsource`): docs/source only; not compiled.
  `IconData::unescaped_unchecked` + `icon(...)` also docs/source only (we used `Unescaped` SVG).
- `metadata` canonical/OpenGraph/Twitter/robots/viewport builders beyond title/description inheritance
  and defaults: docs/source only; the default tag output was verified.
- `tower` feature (`TowerRoute`, `TowerLayer`, `TowerService`): docs/source only.
- `runtime` (signals, shards, procedures, live views, `RuntimeLayer`): docs/source and admin-demo
  inspection only; not exercised in this probe.
- SSE/WebSocket/multipart/OpenAPI/sitemap/session/cookie/mail/l10n: not tested here (out of scope).
- `metadata::tags()` in `Cx::new()`-only rendering and `serve_until` HTTP test recipe: reason from
  source, not compiled in the probe.

---

## 12. Appendix — probe inventory & evidence

Probe crate: `/tmp/topcoat-probe-core` (Cargo.toml has `[workspace]`, `topcoat = { version =
"=0.12.1", features = ["fs"] }`, tokio, serde, serde_json, reqwest, http; dev-deps `http-body-util`,
`tempfile`). Built with Rust 1.99.1; `cargo test` → **15 passed**.

Key files:

- `src/lib.rs`, `src/main.rs` — lib+bin split; `topcoat::start`.
- `src/app.rs` — `module_router!()`, `.assets(bundle)`, `.with(ApiClient)`, pathless
  `security_headers` layer (`LayerFn::new(None::<&'static Path>, …)`), `.serve_dir("/public/{*file}",
  "./public")`, root layout (`Metadata` defaults, `metadata::tags()`, nav with `href!`/`is_current`,
  raw SVG via `Unescaped`), `error_boundary`, `not_found!()`, `load_bundle()` with
  `TOPCOAT_ASSET_DIR`.
- `src/app/_admin.rs`, `_admin/status.rs` — group layout + `#[memoize]` backend call + `match` in
  `view!`.
- `src/app/api.rs`, `api/health.rs`, `api/echo.rs`, `api/ping.rs` — `#[layer]` with
  `response_headers`, `#[route(GET)]`, `#[route([GET, POST])]`, `Json` + `(StatusCode, Json)`.
- `src/app/errors.rs` — relative-path pages: `forbidden()`, `service_unavailable(30)`, unknown error,
  query escaping.
- `src/app/login.rs`, `welcome.rs` — `Form`, 422 validation, PRG 303 with `see_other`, safe `next`,
  `#[query_params]`, `metadata(cx)` accessor.
- `src/app/projects.rs`, `projects/project_id.rs` — `module_param!`, `#[key]` loop, `href!` with
  params, `ok_or_not_found()`, `Metadata::from_fn` dynamic title.
- `src/app/search.rs` — `#[query_params(error = bad_request)]`, `.query(PageLink{…})`, `badge` with
  `#[into]`, escaping.
- `src/app/dashboard.rs` — `tokio::join!` backend calls, `.boxed()` branches, 502 error state,
  `stat`/`badge`/`card` components.
- `src/components.rs` — `page_header` (`#[default] #[into] Option<&str>`), `card` (`Child`), `panel`
  (`Attributes` forwarding + class merge), `badge` (`#[into]`, `class!`), `tag` (`#[default(80)]`),
  `nav_link`, `text_field` (`element_id`), `project_row`, `stat`.
- `src/api.rs` — `ApiClient`, `ApiError` with NetChronicle error envelope, timeouts, `Health`/`Stats`.
- `assets/app.css`, `assets/app.js`, `public/robots.txt` — styling/JS/static sources.
- `tests/routes.rs` — 15 integration tests using `Router::handle`, synthetic `AssetBundle` via
  `AssetId::new` + `Manifest`, mock TCP backend, closed-port backend, OriginPolicy cases, view
  `.single()`/`render_response`, `#[should_panic]` for `href!` outside router. Run with
  `cargo test` (15 passed; repeated binary runs stable after asserting spread attributes with
  `contains`).

Reproduction commands (once CLI or helper is available):

```sh
cd /tmp/topcoat-probe-core
cargo test
# real bundle (programmatic helper or `topcoat asset bundle`):
#   bundle-helper target/debug/topcoat-probe-core dist/assets
TOPCOAT_ASSET_DIR=dist/assets PORT=3301 ./target/debug/topcoat-probe-core
# or place the bundle at target/debug/assets and just run the binary
```

Selected verified wire evidence:

```text
GET /                       -> 200 text/html; x-frame-options: DENY; title/meta from Metadata;
                               asset URLs /_topcoat/assets/app-<hash>.{css,js}; dev::script absent
GET /projects/1             -> 200; <title>core-api</title>; href="/projects/1"; nav not current
GET /projects/99            -> 404 branded via boundary; cache-control: no-store; title
                               "Project not found"
GET /projects/abc           -> 400 text/plain "bad request: invalid value for path parameter \"project_id\""
GET /search?q=graph&page=2  -> 200; href="/search?q=graph&amp;page=3"; Search nav is-current
GET /search?page=abc        -> 400 text/plain "bad request: invalid query value: ... (at `page`)"
GET /errors/escape?q=<b>..  -> 200; <p class="echo">&lt;b&gt;boom&lt;/b&gt;</p>
GET /errors/secret          -> 403 branded "Access denied"; layout + no-store
GET /errors/maintenance     -> 503 branded; no retry-after (boundary replaced error view)
GET /errors/boom            -> 500 text/plain "internal server error"
GET /does-not-exist         -> 404 branded via not_found!() + boundary
GET /projects/              -> 308 Permanent Redirect, location: /projects
POST /login (form)          -> 303 location: /welcome?name=Ada+Lovelace
POST /login (name=)         -> 422 re-rendered form (has-error, aria-invalid=true)
POST /api/echo JSON         -> 201 application/json {"message":"hi","count":5}; x-api-layer: probe
POST /api/echo bad JSON     -> 400; x-api-layer still present (response_headers)
DELETE /api/health          -> 405; allow: GET, HEAD; no x-api-layer; security headers present
POST /api/echo cross-site   -> 403 plain "forbidden"; no security headers/layer headers
POST /api/echo same-origin  -> 201 (Origin + Host match incl. port)
POST with trusted origin    -> 201 via Router::handle_with(..., (OriginPolicy::trust_origins([...]),))
GET /dashboard (down)       -> 502 branded error state; no-store; retry link
GET /dashboard (mock up)    -> 200; badges/stats/card from mock /v1/health + /v1/stats
GET /status (down/up)       -> 200 inline error / status panel; nested _admin shell layout
HEAD / (in-process)         -> 200; full HTML body (server strips it on the wire)
GET /public/robots.txt      -> 200 text/plain; last-modified; via fs serve_dir
SIGTERM to server           -> graceful exit code 0
```
