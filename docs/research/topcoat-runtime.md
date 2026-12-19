# Topcoat v0.12.1 browser runtime & interactivity — verified guide

> **Historical research note (2026-12-15):** this guide records Topcoat behaviour while the console
> was built. API examples written against the old change-feed fields (`since` / `next_since`) are
> superseded by the opaque `cursor` / `next_cursor` contract in [docs/api.md](../api.md); the
> current environment variables and security/CSRF/health behaviour are documented in
> [frontend/README.md](../../frontend/README.md) and [docs/operations.md](../operations.md).

> **Scope.** This document answers how to build the NetChronicle data console under
> `frontend/` with `topcoat = "=0.12.1"`: what is reliable, what is fragile, and which
> interactivity pattern fits each NetChronicle feature area.
>
> **Evidence.** Everything marked **[verified]** was exercised against a compiled scratch
> app at `/tmp/topcoat-probe-runtime` (`topcoat = "=0.12.1"`, rustc 1.99.1, Node 24,
> Playwright 1.66.0, system Chrome 159) or against the v0.12.1 source/docs cloned at
> `/tmp/topcoat-v0.12.1`. E2E scripts and logs are in
> `/tmp/topcoat-probe-runtime/browser-test/` and
> `/tmp/topcoat-research-runtime/evidence/`. Items marked **[source/docs]** were checked by
> reading the v0.12.1 source and documentation but not exercised in a browser. Items
> marked **[unverified]** were not tested and should not be assumed.
>
> Paths such as `crates/topcoat-runtime/...` refer to the v0.12.1 tree; NetChronicle paths
> are relative to this repository.

---

## 0. TL;DR

1. **Basic interactivity does not need WebSocket.** Signals, `$(...)`,
   `@event`, `:attr`, shards, procedures, forms, and client-side navigation all run over
   plain HTTP. A WebSocket is opened **only** when rendered content calls
   `connected(cx)` (e.g. a `live!` feed that stays open). Verified: no socket was opened on
   `/lab` (no `connected` marker); exactly one socket opened at `ws://<host>/feed` on the
   live-feed page. Source confirms sockets are requested only by `connected(cx)` markers
   (`render/unit.ts`, `runtime/connection.ts`).
2. **Topcoat is a server-first HTML framework, not a SPA framework.** Its expression
   vocabulary is deliberately small. Keep state and data logic in Rust handlers; use shards
   for server-rendered updates, procedures for small browser-triggered actions, forms +
   query parameters for URL state and writes, and **custom elements with shadow DOM** for
   graph/chart DOM that must survive Topcoat's morphing.
3. **Recommended split for NetChronicle**
   - **BFF proxy**: the Topcoat server proxies the NetChronicle HTTP API (`:8080`) so the
     browser only talks to the Topcoat origin. This avoids CORS, lets `OriginPolicy`
     protect every mutation, and lets one server-side poller fan out change-feed updates.
   - **Dashboard / history / jobs / forms**: server-rendered Topcoat pages + shards +
     `suspense`; native forms with PRG (POST → 303 → GET) for writes.
   - **Graph explorer**: URL query parameters are the source of truth; server renders the
     shell, no-JS fallback, and initial JSON; a custom element (`<nc-graph>`) owns SVG,
     pan/zoom, and fetches a JSON proxy route for filter changes.
   - **Relational metrics chart**: server-rendered SVG (admin-demo pattern) first; upgrade
     to a custom element only if tooltips/zoom are needed.
   - **Change feed**: **SSE (or custom-JS polling) is the safer default**; `live!` +
     `connected(cx)` over WebSocket is fine if the proxy preserves `Host` or
     `OriginPolicy::trust_origins` is configured.
4. **Five sharp edges we hit in practice**
   - The documented `@click="alert('hi')"` raw JS string is **broken** as written: it runs
     at hydration and throws on click. Use `@click="(e) => { ... }"`, `raw!`, or a Rust
     closure. (Verified in Chrome.)
   - A **runtime WebSocket handshake has no `Sec-Fetch-Site` header**. If a reverse proxy
     rewrites `Host` to an upstream address, page reruns/shards/procedures still work
     (browsers send `Sec-Fetch-Site: same-origin` on POSTs), but the runtime socket is
     rejected `403` by the default `OriginPolicy`. Preserve `Host` or add
     `OriginPolicy::trust_origins([...])`. (Verified with an HTTP and TLS proxy.)
   - **Morphing wipes custom-JS-managed light DOM** inside a shard or rerun region. Put
     custom widgets in a **custom element with shadow DOM** (verified: state and DOM
     survived shard rerenders), or re-initialize light-DOM markers with a
     `MutationObserver` that also watches `characterData` and attributes.
   - **Put all executable scripts in the shared layout.** Runtime navigation refuses to
     commit if the destination needs a script not already loaded; it falls back to a full
     page load. Verified: navigating to a page with one extra `<script>` triggered
     `POST` (attempted runtime render) + `GET` (fallback reload).
   - **Application layers must be registered before `RuntimeLayer`.** Verified:
     `.with(state)`, `.layer(ProbeLayer)`, `.layer(CookieLayer::new())`,
     `.layer(RuntimeLayer::new())` made `RuntimeLayer` outermost; page reruns reached app
     layers as rewritten `GET`s with cookies intact, while shard endpoints reached them as
     `POST`s.

---

## 1. Runtime setup, assets, and running the app

### 1.1 Dependencies and features

Minimum that worked for the probe:

```toml
[dependencies]
topcoat = { version = "=0.12.1" }                 # default features are enough for the runtime
tokio = { version = "1", features = ["rt-multi-thread", "macros", "time", "sync"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
futures-util = "0.3"                               # only needed for SSE streams
futures-core = "0.3"                               # only needed for SSE streams
```

- `topcoat`'s **default features already include** `runtime`, `router`, `discover`, `view`,
  `asset`, `serve`, `cookie`, `compression`, `font`, `icon`, `metadata`, `session`.
  `examples/live` uses default features and its `live!` + `connected(cx)` feed works, so
  **runtime WebSocket does not require the app's `websocket` feature** (the runtime crate
  itself pulls `topcoat-router/websocket`).
- Add `features = ["sse"]` only when defining `Sse` routes (our probe did).
- Add `features = ["websocket"]` only when defining your own `WebSocketUpgrade` routes.
- `#[record]`, `#[shard]`, `#[procedure]` all come from `topcoat::runtime::*` and work
  with the default feature set.

### 1.2 Router wiring (exact shape that worked)

```rust
use std::sync::Arc;
use topcoat::{
    Result,
    asset::{AssetBundle, RouterBuilderAssetExt},
    context::Cx,
    cookie::CookieLayer,
    router::{Router, RouterBuilderDiscoverExt, Slot, layout},
    runtime::RuntimeLayer,
    view::{View, view},
};

pub fn router(state: Arc<AppState>) -> Router {
    Router::builder()
        .discover()                              // collects #[page], #[layout], #[route],
                                                 // #[shard], #[procedure] (needs `discover`)
        .assets(AssetBundle::load().unwrap())    // required for runtime::script() and assets
        .with(state)                             // shared app state -> context::<Arc<AppState>>(cx)
        // Application layers FIRST (registration order matters).
        .layer(ProbeLayer)                       // pathless app layer
        .layer(CookieLayer::new())               // cookies available on reruns/shards too
        .layer(RuntimeLayer::new())              // LAST: outermost, intercepts rerun POSTs + WS
        .build()
}
```

`module_router!()` is equivalent and is what the templates/examples use:

```rust
module_router!()
    .discover()
    .assets(AssetBundle::load()?)
    .layer(RuntimeLayer::new())
    .build()
```

Notes from the probe:

- **Build the router once at startup.** `AssetBundle::load()` reads
  `<exe_dir>/assets/manifest.toml`; it panics on `.unwrap()` if the bundle is missing.
  Verified: copying the binary without its `assets/` directory aborts at startup with
  `no asset bundle at .../assets`.
- **`RuntimeLayer` goes after every application layer.** Explicit pathless layers at the
  same path run last-registered first
  (`crates/topcoat-router/src/layer.rs` layer ordering docs; verified with cookies/context).
  Consequences verified in `/tmp/topcoat-probe-runtime/src/cookie.rs`:
  - a page rerun arrives as `POST /cookie` with `X-Topcoat-Runtime: true`; `RuntimeLayer`
    rewrites it to `GET /cookie`, and the **app layer saw `GET /cookie`** with the browser's
    `Cookie` header intact;
  - a shard rerun `POST /shards/cookie-shard` is not rewritten, so the app layer saw
    `POST /shards/cookie-shard`;
  - `context::<Arc<AppState>>(cx)` and `cookies(cx)` work on pages, reruns, shards, and
    procedures with this order.
  - If an app layer needs the *original* client method/URI during a rerun, use
    `original_method(cx)` / `original_uri(cx)` (`crates/topcoat-router/src/request`), not
    `method(cx)`.
  - `#[layer]` discovered layers must have unique paths; pathless layers like
    `RuntimeLayer` must be registered explicitly with `.layer(...)`.
- `#[page]`, `#[shard]`, `#[procedure]`, `#[route]` with explicit absolute paths are
  collected by `.discover()`. Our probe used explicit paths (`#[page("/graph")]`,
  `#[shard("/shards/echo")]`, `#[procedure("/api/double")]`), so URLs are stable and easy
  to test. Without an explicit path, shard/procedure endpoints default to
  `/_topcoat/runtime/{shards,procedures}/...` and **their generated paths are unstable**
  when code moves (`crates/topcoat-runtime/grammar/src/common/endpoint_path.rs`).

### 1.3 The runtime script and `<head>`

`topcoat::runtime::script()` must be rendered once, typically in the root layout's
`<head>`:

```rust
#[layout("/")]
async fn root(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    let shared = signal(cx, || 0usize); // layout signal: shared by every page (see §8)
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <link rel="stylesheet" href=(asset!("./app.css"))>
                topcoat::runtime::script()
                <script type="module" src=(asset!("./widgets.js"))></script>
                <script type="module" src=(asset!("./feed.js"))></script>
                topcoat::dev::script()
            </head>
            <body>
                <header>/* shared header markup */</header>
                <main>(slot)</main>
            </body>
        </html>
    })
}
```

Verified rendered output and behavior:

- `runtime::script()` emits
  `<script type="module" src="/_topcoat/assets/topcoat-<hash>.js" data-topcoat-usize-bits="64"></script>`.
  The `data-topcoat-usize-bits` attribute is required by the browser runtime for integer
  expressions; it is read from `<script>` in `crates/topcoat-runtime/browser/src/surrogate/integer.ts`.
- It **asserts that `RuntimeLayer` ran** and panics with
  `"the browser runtime is not set up on this router..."` otherwise
  (`crates/topcoat/src/runtime.rs:15`). **[source/docs]**
- `dev::script()` renders **nothing** unless `TOPCOAT_DEV_URL` is set by `topcoat dev`
  (`crates/topcoat/src/dev.rs:21,67`). Verified with `cargo run`: no dev script tag appeared.
- The runtime bundle is an **ES module served from the asset bundle**, not a global API.
  It ends with `new Runtime(...).start(document)`; it exposes no supported `window.topcoat`
  API. (The only `window.topcoat` object is the tiny inline swap applier for HTML
  streaming, §7.1. Do not use that name for your code.)
- Scripts and styles are emitted as content-hashed `/_topcoat/assets/<name>-<hash>.<ext>`
  URLs (verified: `widgets-53d5...js`, `app-456d...css`, `topcoat-f8e4...js`).
- Signals declared in the layout are hoisted as an HTML comment **before `<!DOCTYPE html>`**
  (`<!--::topcoat::signal({...})--><!DOCTYPE html>...`). Browsers still parse the document
  in standards mode; not an issue in Chrome. Do not strip these comments with custom JS.

### 1.4 Assets and bundling — `cargo run` alone is not enough

- `asset!("./file")` resolves relative to the source file; `asset!("{mod}/...")` etc. per
  `docs/asset.md`. Assets are **compiled into the binary as declarations** and copied into
  a bundle directory next to the executable by the bundler.
- **Verified**: the scratch app's `cargo build` produced a binary; the asset bundle had to
  be produced separately, after which `cargo run`/the binary served the app. Bundling
  yielded `assets/manifest.toml` + 5 files:
  `extra-*.js`, `app-*.css`, `feed-*.js`, `widgets-*.js`, `topcoat-*.js`.
- The CLI (`topcoat dev` / `topcoat asset bundle`) was not installed in this session, so
  those commands are **[unverified]**. Our probe used the same `topcoat-asset` `Bundler`
  API the CLI calls (`topcoat_asset::BundlerConfig::new().cache_dir(...)` +
  `Bundler::new(&config).bundle(&binary_bytes, out_dir)`). Behavior and manifest format
  were verified; only the CLI wrapper is unverified.
- Practical implications for `frontend/`:
  - Development: `topcoat dev` builds, bundles, runs, and hot-reloads. **[unverified]**
  - Manual/CI/`cargo run`: build the binary, then run `topcoat asset bundle --release` (or
    matching profile), then run the binary with `HOST`/`PORT`. Bundles must be rebuilt
    after any JS/CSS asset change (the manifest maps fixed asset IDs to new content-hashed
    filenames; the running server loads the manifest at startup, so restart it).
  - Deploy the binary **and** its `assets/` directory from the same build; a mismatched or
    missing bundle panics at startup or at render time.
  - Runtime needs `AssetBundle::load()` even if you have no other assets, because the
    runtime script itself is an asset.
  - The bundler needs a cache directory; the CLI supplies one. When writing our own
    bundler helper we had to pass `.cache_dir(...)` explicitly (otherwise
    `BundlerConfig::new()` panics with `could not find asset cache dir for bundling`).

### 1.5 Running, `HOST`/`PORT`, and hosting

- `topcoat::start(router)` binds `HOST`/`PORT`, defaulting to `127.0.0.1:3000`
  (`crates/topcoat/src/serve.rs:100,115`). Verified:
  `HOST=127.0.0.1 PORT=4010 cargo run` served on `http://127.0.0.1:4010`, including assets
  and the runtime script; the browser runtime opened its WebSocket at
  `ws://127.0.0.1:4010/feed`.
- For custom hosting, use `topcoat::serve(listener, router)` or `Router::handle(request)`.
  On Unix, pass a `tokio::net::UnixListener` to sit behind nginx/Caddy (documented in
  `docs/router.md`).
- The app itself has **no TLS listener**; terminate TLS in the reverse proxy. The browser
  runtime automatically uses `wss:` when the page is `https:` (verified with a TLS proxy:
  socket URL was `wss://127.0.0.1:4443/feed`; see §2.3).

### 1.6 What the browser runtime actually does to your DOM

Understanding this is required before adding custom JS. From
`crates/topcoat-runtime/browser/src/` (verified by inspecting rendered HTML and runtime
behavior):

- Server markup contains comment markers and `data-topcoat-*` attributes:
  - `<!--::topcoat::signal({...})-->` — signal declarations (JSON, escaped in the comment).
  - `<!--::topcoat::dep("<id>")-->` — server-read signal dependency.
  - `<!--::topcoat::expr::start("<js>")--> ... <!--::topcoat::expr::end-->` — reactive text.
  - `<!--::topcoat::region::start("<id>")--> ... <!--::topcoat::region::end("<id>")-->` —
    `live!` regions.
  - `<!--::topcoat::shard::start("<path>", "<identity>", ["<arg js>", ...])--> ... <!--::topcoat::shard::end("<identity>")-->`
    — shards.
  - `<!--::topcoat::connect-->` — content requests a runtime WebSocket.
  - `data-topcoat-on:<event>="<js>"` — event handlers.
  - `data-topcoat-bind:<attr>="<js>"` — bindings.
  - `data-topcoat-link="<never|intent|viewport>"` — runtime navigation.
- On load, the module hydrates the document: attaches listeners, runs binding effects,
  registers signals, and starts watches. On a page rerun or shard response it **morphs**
  matching elements in place (same tag/position, or by persistent `id`) to preserve focus,
  scroll, and form state. It does **not** re-execute `<script>` elements.
- Custom JS must not remove or rewrite markers/`data-topcoat-*` attributes inside runtime
  regions, and must expect morph to update text/attributes/children of matched elements.

---

## 2. WebSocket, `OriginPolicy`, TLS, and reverse proxies

### 2.1 When is a WebSocket actually used?

| Content | Transport | Verified |
|---|---|---|
| `signal`, `$(...)`, `@event`, `:attr` | none (browser only) | ✅ |
| `#[shard]` initial render | inline in page HTTP response | ✅ |
| `#[shard]` rerun | `POST` to shard endpoint, NDJSON response | ✅ |
| Page rerun (server-read signal) | `POST` to page URL + `X-Topcoat-Runtime: true`, NDJSON response | ✅ |
| `#[procedure]` call | `POST` to procedure endpoint, JSON surrogate response | ✅ |
| `#[route]` / `#[page]` forms | ordinary HTTP | ✅ |
| `runtime::link` navigation / prefetch | `POST` destination with runtime header, NDJSON; prefetch cached | ✅ |
| `live!` without `connected(cx)` | HTTP streaming only (HTML or NDJSON frames) | ✅ |
| `live!` with `connected(cx)` | HTTP first, then **one runtime WebSocket per document**, page/shard rerun over it | ✅ |
| Custom JS `EventSource` (SSE) | plain HTTP `GET` stream | ✅ |

Verified: `/lab`, `/graph`, `/forms`, `/nav/a`, `/cookie` opened **zero** WebSockets. `/feed`
opened one at `ws://127.0.0.1:4010/feed`, subprotocol `topcoat-runtime`; leaving that page
closed the socket. If a browser or proxy blocks WebSockets, everything except
`connected(cx)` updates still works; a `live!` page simply stays at its HTTP-rendered state.

### 2.2 Runtime WebSocket protocol (useful for debugging/proxies)

From `crates/topcoat-runtime/src/layer/socket.rs` and the browser `connection.ts`
(verified by capturing frames with Playwright and by curl handshake):

- URL: the **page's current URL** (e.g. `/feed`); protocol subprotocol `topcoat-runtime`;
  scheme is `wss:` if the page is `https:`, else `ws:`.
- Server accepts `GET` with `Sec-WebSocket-Protocol: topcoat-runtime` and runs renders as
  frames. Each render request is a JSON text message from the browser:
  ```json
  {"run":1,"method":"POST","path":"/feed","headers":{"Content-Type":"application/json","X-Topcoat-Runtime":"true"},"body":"{\"signals\":{...}}"}
  ```
  Server messages:
  ```json
  {"run":1,"frame":{"t":"snapshot","html":"..."}}
  {"run":1,"frame":{"t":"swap","region":"<region id>","html":"..."}}
  {"run":1,"frame":{"t":"redirect","location":"..."}}
  {"run":1,"frame":{"t":"error","status":400}}
  ```
- Only `Content-Type`, `X-Topcoat-Identity`, and `X-Topcoat-Runtime` may be supplied by a
  run; other headers come from the WebSocket handshake (`allowed_header`,
  `socket.rs:112`). Redirects after content starts are delivered as frames.
- Default limit: **64 concurrent renders per connection**, excess gets `429`
  (`RuntimeLayer::new().max_runs_per_connection(n)` raises it; `layer.rs:63`). A connected
  page or shard is a render. **[source/docs; 429 path unverified]**
- On close, the browser retries with backoff `1s, 2s, 4s, ...` capped at `30s`
  (`connection.ts:53-54,187-188`); each successful reconnect re-runs the connected
  page/shard from scratch (`connected(cx)` becomes true again). Verified two handshake
  attempts within ~1.5s through a proxy that rejected upgrades; body-restart semantics are
  **[source/docs]**.

### 2.3 `OriginPolicy` — rules and configuration

The router checks `OriginPolicy` **before layers/routes** for non-safe requests and
WebSocket handshakes (`crates/topcoat-router/src/origin.rs`). Default: verify.

Verified matrix on `POST /api/origin-default` (default policy), `curl` with no cookies:

| Request headers | Result |
|---|---|
| no `Origin`, no `Sec-Fetch-Site` (curl, non-browser) | **200** |
| `Origin: http://127.0.0.1:4010` + `Sec-Fetch-Site: same-origin` | **200** |
| `Origin: http://127.0.0.1:4010` only (host fallback) | **200** |
| `Origin: http://evil.example` + `Sec-Fetch-Site: cross-site` | **403** |
| `Origin: http://127.0.0.1:4010`, `Host: proxy.example` (no SFS) | **403** |
| `Origin: https://proxy.example`, `Host: proxy.example` | **200** |
| `Origin: https://app.example`, `Host: internal:4010`, `Sec-Fetch-Site: same-origin` | **200** |
| `Origin: https://evil.example`, `Host: internal:4010`, `Sec-Fetch-Site: same-origin` | **200** (SFS is trusted; spoofable by non-browser clients) |
| `GET`/`HEAD`/`OPTIONS` (safe methods) | not checked (always allowed) |
| WebSocket upgrade from evil origin (`Origin` + `Sec-Fetch-Site: cross-site`) | **403** |
| WebSocket upgrade same-origin (`Origin` matching `Host`) | **101** `sec-websocket-protocol: topcoat-runtime` |
| Shard `POST /shards/echo` from evil origin | **403** (default policy) |
| Procedure `POST /api/double` from evil origin | **403** (default policy) |
| Shard/procedure `POST` without `Origin` (curl) | **200** (non-browser clients pass) |

Overrides, all verified via probe routes:

```rust
#[route(POST "/api/origin-disabled", with(OriginPolicy::dangerous_disable()))]
async fn origin_disabled(cx: &Cx) -> Result<&'static str> { Ok("disabled-ok") }

#[route(POST "/api/origin-trusted", with(OriginPolicy::trust_origins(["https://trusted.example"])))]
async fn origin_trusted(cx: &Cx) -> Result<&'static str> { Ok("trusted-ok") }
```

- `dangerous_disable()` returned 200 for both trust and evil origins.
- `trust_origins(["https://trusted.example"])` returned 200 for `trusted.example`
  (cross-site) and 403 for `evil.example`; same-origin still passed via SFS.
- Router-wide configuration (verified with the runtime WebSocket): build the router with
  `.with(OriginPolicy::trust_origins([origin]))`. A second probe server started with
  `TRUST_ORIGIN=http://127.0.0.1:4022` accepted the runtime WebSocket through a
  Host-rewriting proxy at `:4022`; without it, the same setup got `403` on the handshake.
- `trust_origins` compares the full serialized `Origin` (scheme + host + non-default port,
  case-insensitive, no trailing slash) against the request's `Origin`. For a browser at
  `https://app.example`, pass `"https://app.example"`, not `"app.example"`.
- For tests:
  - Browser tests served from the same origin work with the default policy (browser sends
    `Sec-Fetch-Site: same-origin`; verified through proxy and TLS proxy).
  - Curl / in-process tests without `Origin` pass (non-browser).
  - If you test a cross-origin frontend, either proxy it same-origin, add
    `trust_origins`, or opt out on test-only routes with `dangerous_disable()`.
  - `OriginPolicy` is **not authentication** and does not stop non-browser clients (curl
    with no Origin passes; SFS can be spoofed). Add auth/session checks inside shards,
    procedures, and proxy routes as needed.

### 2.4 Reverse proxy and TLS findings (tested with Node proxies)

We ran the probe app on `:4010` behind:
- `:4020` HTTP proxy **preserving `Host`**;
- `:4021` HTTP proxy **rewriting `Host` to `127.0.0.1:4010`**;
- `:4022` HTTP proxy rewriting `Host` to a second app instance started with
  `TRUST_ORIGIN=http://127.0.0.1:4022`;
- `:4443` HTTPS proxy terminating TLS (self-signed cert) and preserving the original `Host`.

Results (Chrome, same-origin to the proxy):

| Setup | Page rerun / shard / procedure / fetch POST | Runtime WebSocket | Live update |
|---|---|---|---|
| HTTP proxy, `Host` preserved | 200 (SFS `same-origin`) | **101**, connected | ✅ |
| HTTP proxy, `Host` rewritten | 200 (SFS `same-origin`) | **403** ×2 attempts, closed | ❌ (static page only) |
| HTTP proxy, `Host` rewritten + router `trust_origins` | 200 | **101**, connected | ✅ |
| HTTPS proxy, `Host` preserved | 200; `wss:` used automatically | **101**, `wss://...` | ✅ |

Proxy log evidence:
- All browser POSTs carried `Sec-Fetch-Site: same-origin` and `Origin: http://...`/`https://...`.
- **WebSocket upgrade requests carried `Origin` but no `Sec-Fetch-Site` header**, and the
  upstream saw the rewritten `Host` → default policy compared `Origin` host to `Host` and
  rejected with 403. The browser console showed
  `WebSocket connection to 'ws://127.0.0.1:4021/feed' failed: ... 403`.

Practical deployment rules:

1. **Preserve the original `Host`** to the Topcoat app (nginx: `proxy_set_header Host $host;`
   — note `$http_host` preserves the port; Caddy does this by default), and forward
   `Upgrade`/`Connection` for the runtime WebSocket over HTTP/1.1.
2. If your platform rewrites `Host`, configure
   `Router::builder().with(OriginPolicy::trust_origins(["https://your.app"]))` (or disable
   on a dedicated layer) and make sure the WebSocket upgrade path is proxied.
3. TLS termination works with `wss:` automatically when `Host` is preserved. If the proxy
   adds a default port to `Host` while `Origin` omits it (e.g. `Host: app:443` vs
   `Origin: https://app`), the WebSocket fallback comparison can fail; preserve the
   browser-visible host exactly or use `trust_origins`.
4. Topcoat routes and asset URLs are rooted at `/` (`/_topcoat/assets/...`,
   `href!` paths, `location.origin + location.pathname`). Mounting under a subpath is
   **[unverified]** and likely needs proxy rewrites.
5. For SSE or polling, none of the WebSocket caveats apply (SSE is a safe `GET`, and JSON
   polling fetches send SFS `same-origin`).

---

## 3. Reactivity primitives

### 3.1 Signals

```rust
use topcoat::runtime::{Event, signal};

let count = signal(cx, || 0u32);            // initial value comes from this closure
let query = signal(cx, || String::new());
```

- On the server, `signal(cx, init)` computes the initial value (or restores a matching
  value sent by the browser from a previous render). It hoists a declaration marker into
  the response. **Values restored from the browser are untrusted client input** — the
  runtime deserializes them only if they fit the Rust type, otherwise `init` runs; valid
  forged values are accepted. Verified by manually POSTing a rerun body:
  - forging `count` (`u32`) to `42` caused the server to render `42`;
  - sending a bogus type for the shared `usize` signal fell back to `0`.
  Validate/clamp on the server (`min`, allowlists, etc.), exactly as the `double` procedure
  does in our probe.
- **Identity** comes from the call site (`Location::caller()`) plus the context identity
  (component identity, keyed loop, etc.). Same call site + same identity across renders ⇒
  same signal, value restored. Different pages/modules have different call sites ⇒
  **page-local signals reset on navigation**; a signal in a shared layout has the same
  call site on every page and **persists across runtime navigation and page reruns**
  (verified: shared counter kept `2` across `/nav/a` → `/nav/b`, back, query link, and a
  page rerun). Page-local `draft` reset from `nav-a` to `nav-b` and on return.
- Rules for loops/helpers: use `#[key(item.id)]` on `view!` loops that contain components,
  signals, or live regions; for ordinary helper functions called multiple times, pass
  `&cx.keyed(item.id)` (or `cx.keyed(())` for distinct call sites). Missing/ambiguous
  identity panics when a component consumes it. **[source/docs]**
- Reads: `.get()` (clones, tracked), `.read()` (borrows, tracked), `.get_untracked()` /
  `.read_untracked()` (no dependency), `.set(v)`, `.toggle()` (bool),
  `.increment()`/`.decrement()` (numeric), `.push_str(s)` (String) — the short writes only
  work in browser expressions (they panic on the server).
- **Server reads cause rerenders; browser reads in `$()` do not.** A signal read on the
  server (`let x = sig.get()` in the page/shard body, including layout code in that
  render) adds a dependency marker; when the browser changes it, the enclosing unit
  re-renders: the page (if the page owns the read) or just the shard (if only the shard
  reads it). Verified:
  - `descending` read in the page body → toggling sent `POST /lab` with
    `X-Topcoat-Runtime: true` and rerendered the whole page;
  - `limit` (a page signal passed to a shard) read only inside the shard → incrementing it
    sent `POST /shards/echo` and left the page untouched;
  - `count`, `name`, `open`, etc. read only inside `$()` → no server request at all.
- Values must implement the runtime's `Surrogated` vocabulary: integers, `f64`, `bool`,
  `String`, `Option<T>`, `Result<T, E>`, `Vec<T>`/arrays/slices, tuples, `#[record]`
  structs, `Signal<T>` handles (as shard arguments), and `Expr<T>` captures.
- **Signal read on server = user input.** `#[shard]` arguments and restored signal values
  are all client-controlled. Authorize and validate inside every shard/procedure.

### 3.2 Server reruns in detail

When a server-read signal changes, the browser's `PageUnit` sends:

```
POST <current URL path + query>
Content-Type: application/json
X-Topcoat-Runtime: true
Accept: application/x-ndjson
Body: {"signals": { "<signal-id>": <dehydrated surrogate>, ... }}
```

`RuntimeLayer` rewrites this to `GET` at the same path/query with a `SignalValues` context
value, strips the runtime/content headers, and lets layers/page/layout run. Verified with
Playwright:

- Request URL unchanged (`/lab`), method `POST`, header `x-topcoat-runtime: true`, response
  `content-type: application/x-ndjson`; first frame is `snapshot` with the full document
  HTML (only `document.body` children are morphed in).
- `window.__ncBoot` stayed `1` (no document reload); page-local and layout signals
  survived; edited bound inputs kept their text; the `Expr::dynamic()` input was cleared;
  status select/checked checkbox/count all survived; `element_id` values were identical
  before/after.
- The response can also contain `swap` frames for `live!` regions created during the
  rerun, and a mid-stream `redirect` frame if a redirect happens after rendering started.
- Server-rendered signals absent from the new content are deleted; a signal declared again
  keeps its value (signals are adopted across the morph). **[source/docs + verified]**
- Multiple signal changes in the same browser tick are batched into one request; a newer
  rerun cancels the previous in-flight one. **[source/docs]**

**Prefer a shard over a page rerun** when only part of the page depends on the changing
signal. Page reruns re-run all server loads and send every signal in the document; use them
only for page-level state such as a sort order or an explicitly triggered refresh.

### 3.3 `$(...)` / `expr!` vocabulary, verified

Inside `view!`, `$(expr)` (equivalent to `expr!(...)`) evaluates once on the server and
compiles a JavaScript expression for browser updates. `Expr<T>` values can be captured by
name. `@event` and `:attr` also accept `$(...)`.

Supported in expressions (runtime-verified in the probe unless marked *compile-only*):

```rust
$(count.get() + 1u32)                                  // same-type integer arithmetic
$(ratio.get() * 2.0 + 0.5)                             // f64
$(if count.get() >= 3u32 { "three or more" } else { "fewer than three" })
$(name.get().trim().to_owned())                        // String methods
$(name.get().len())                                    // byte length → usize
$(name.get().contains("Chronicle"))
$(name.get().starts_with("  Net"))
$(selected.get().is_some())
$(if selected.get().is_some() { selected.get().unwrap() } else { "none".to_owned() })
$((count.get(), " items"))                             // tuple; renders concatenated
$((count.get(), 2usize).0 + 1usize)                    // tuple field access .0
$(options.index(index.get()).to_owned())               // Vec index (panics if OOB)
$(items.get(n.get()).is_some())                        // Vec get → Option (*compile-only*)
$(items[n.get()].to_owned())                           // indexing syntax (*compile-only*)
$(true.then(|| "yes").unwrap())                        // bool::then / then_some (*compile-only*)
$(res.get().ok().unwrap())                             // Result::ok/err/is_ok/... (*compile-only*)
$({ let x = count.get(); x + 1u32 })                   // block + plain let
$(raw!("String(${name}.get()).trim().toUpperCase()", name.get().trim().to_uppercase()))
```

Supported types/methods (from `docs/runtime/expr.md` plus our compile probes):

- `f64`: `+ - * /`, comparisons, unary `-`; floats are `f64`; literal floats are `f64`.
- Integers: `+ - * / %`, comparisons, unary `-` for signed; **unsuffixed integer literals
  are `usize`**; operands must have the **same type**; arithmetic panics on overflow or
  division by zero in both debug and release; full precision is kept in the browser.
- `bool`: `!`, equality, `then`, `then_some`.
- `String`/`&str`: `len`, `is_empty`, `trim`, `trim_start`, `trim_end`, `starts_with`,
  `ends_with`, `contains`, `to_owned`, comparisons (code-point order; `len` is UTF-8
  bytes).
- `Option<T>`: `is_some`, `is_none`, `unwrap`, `expect`. (No `unwrap_or`!)
- `Result<T, E>`: `is_ok`, `is_err`, `ok`, `err`, `unwrap`, `expect`, `unwrap_err`,
  `expect_err`.
- `Vec<T>`/arrays/slices: `len`, `is_empty`, `get`, `index`, `first`, `last`, `to_vec`,
  `to_owned`, `as_slice`, `clone`. (No `push`/`sort`/iterator methods!)
- Tuples: literals, `.0`/`.1`, `clone`; no comparisons.
- `#[record]` structs: struct literal construction, field access; no comparisons/rendering
  of the record itself; `clone` only when the record derives `Clone`.
- `Signal<T>`: `get`, `set`, `toggle`, `increment`, `decrement`, `push_str`.
- `Event` fields/methods (see §3.4).

Supported syntax: literals, unary/binary operators above, method calls, field access,
indexing, `Some`/`None`/`Ok`/`Err`, tuple literals, record struct literals, blocks with
plain-identifier `let` bindings, `if`/`else`, closures (optionally `async`), `.await`,
`loop`, `while`, `break`, `continue`, `return`, and `raw!` (the only expression macro).

**Verified non-supported forms** (compile probes in
`/tmp/topcoat-research-runtime/evidence/expr_compile_round{1,2}.log`):

| Expression | Result |
|---|---|
| `text.get().to_lowercase()` | compile error: no method on `StringSurrogate` |
| `text.get() + "!"` | compile error: cannot add `&StrSurrogate` to `StringSurrogate` |
| `count.get() + 1u32` when `count` is `usize` | compile error: mismatched types |
| `match n.get() { ... }` | compile error: unsupported expression |
| `for x in items { ... }` inside a block | compile error: unsupported expression |
| `if let Some(v) = opt.get() { ... }` | compile error: unsupported expression |
| `let (a, b) = ...` / `let _ = ...` / destructuring | compile error: unsupported pattern |
| `let mut x = ...; x = ...` | compile error: unsupported expression |
| `count.get() as u32` | compile error: unsupported expression |
| `format!("{}", n.get())` | compile error: unsupported expression macro |
| `opt.get().unwrap_or(...)` | compile error: no method `unwrap_or` on `OptionSurrogate` |
| `item.get() == item.get()` (record) | compile error (records cannot be compared) |
| `e.target.dataset` | compile error: no field on `EventTarget` |
| `e.key.to_lowercase()` | compile error: no method on `StringSurrogate` |
| `format!`/`to_string()` on a number | compile error / trait bound failure |
| mixed `if` branches (`"yes"` vs `"".to_owned()`) | compile error: incompatible types |
| `Item { count: 1 }` when field is `u32` | compile error: expected `u32`, found `usize`; write `1u32` |
| `(|x: usize| x + 1)(n.get())` | compile error: closures are not callable in expressions (`.call` is for procedures) |

Works / gotchas:

- `Some::<u32>(1u32)`, `Ok::<u32, String>(1u32)`, `None::<u32>` compile; generic arguments
  are only supported for these constructors.
- `if` branches must unify to the same type; use `.to_owned()` consistently.
- Event handlers need `|e: Event|` when accessing fields (`|e|` fails with “type annotations
  needed”); `|_e|` works untyped.
- **Known Rust/JS mismatches** (`crates/topcoat-runtime/coherence/known-mismatches.toml`):
  `return` inside an `if` exits the inner generated function in JS; `break`/`continue`
  inside an `if` fail to compile in JS; captured non-finite `f64` (`NaN`, `±inf`) serializes
  as `null`/unit; `Some(())` becomes `None` in JS. Avoid these shapes. **[source/docs]**
- The expression compiler runs the Rust fallback **during initial render**. Writes
  (`sig.set`, `.increment()`) panic if evaluated on the server; procedures panic if called
  during render; `raw!` without a Rust fallback panics if evaluated server-side.
- For anything outside the vocabulary, use `raw!` or a custom JS asset; do not fight the
  vocabulary.

### 3.4 Events and event typing

```rust
use topcoat::runtime::Event;

<button @click=$(|_e| count.increment())>"+1"</button>
<input @input=$(|e: Event| name.set(e.target.value))>
<a href="/never" @click=$(|e: Event| { e.prevent_default(); prevented.increment(); })>
    "prevent"
</a>
<button @click=$(async |_e| {
    let value = double(count.get()).await;
    doubled.set(value);
})>"double on server"</button>
```

- `@name=...` writes `data-topcoat-on:name`; the browser compiles the value with
  `new Function("cx", "return <value>;")` and calls the result with an `Event` wrapper per
  event (`dom/event.ts`).
- Event wrapper API (fields/methods checked by compile probes; runtime-verified fields are
  `target.value`, `target.checked`, `key`, and `prevent_default()`): fields `target.value`,
  `target.checked`, `target.id`, `target.name`, `target.text_content`, `key`, `code`,
  `event_type`, `input_type`, `data`, `button`, `buttons`, `client_x/y`, `page_x/y`,
  `offset_x/y`, `movement_x/y`, `delta_x/y/z`, `ctrl_key`, `shift_key`, `alt_key`,
  `meta_key`, `repeat`, `is_composing`, `time_stamp`, `current_target`; methods
  `prevent_default()`, `stop_propagation()`, `stop_immediate_propagation()`. There is **no
  `dataset`, `closest`, `matches`, `ownerDocument`, `files`, etc.** For richer DOM work use
  `raw!` or a custom element.
- Use `|e: Event|` when reading event fields; `|_e|` is fine if unused. `e.key == "Enter"`
  and `e.client_x + e.delta_y` compile (string comparisons use the surrogate `eq`).
- **Raw JS string handlers:** the documented `@click="alert('hi')"` form is **broken**.
  Verified in Chrome:
  - `@click="(e) => { window.__x = (window.__x ?? 0) + 1; }"` → works; handler is a proper
    function expression.
  - `@click="window.__docString = (window.__docString ?? 0) + 1"` → the statement ran
    **during hydration** (`window.__docString === 1` before any click), then clicking threw
    `TypeError: o is not a function` because the compile returned a number, not a function.
  - Recommended alternatives: a Rust closure/`async` closure (`@click=$(...)`), a JS
    **function expression** string (`@click="(e) => { ... }"`), or `raw!` inside a Rust
    handler.
- Async event handlers are browser-only; an unhandled rejection (outer procedure `Err`,
  fetch failure, thrown expression) becomes an uncaught `pageerror` and does not update
  state. Verified: a procedure returning `Err(bad_request(...))` produced a 400 text/plain
  response and the page raised `Error: Procedure call failed: 400 Bad Request`; the
  assigned signal was not updated. Return `Ok(Err(client_message))` for client-handled
  failures.
- **Avoid `@submit` for ordinary writes** unless you are deliberately handling submission
  in JS; native form POST is simpler and works without JS (§9).

### 3.5 Bind attributes and `.dynamic()`

```rust
<input :value=$(name.get()) @input=$(|e: Event| name.set(e.target.value))>
<div
    :hidden=$(!open.get())
    :class=$(if open.get() { "on" } else { "off" })
    :data-open=$(if open.get() { "true" } else { "false" })
>"panel"</div>
<button :disabled=$(!open.get())>"enabled when open"</button>
<select :value=$(status.get()) @change=$(|e: Event| status.set(e.target.value))>
    <option value="all" selected=(initial_status == "all")>"all"</option>
    <option value="open" selected=(initial_status == "open")>"open"</option>
</select>
<input type="checkbox" :checked=$(checked.get()) @change=$(|e: Event| checked.set(e.target.checked))>
```

- `:attr=$(expr)` (or `:attr=(expr)`): the server renders the initial attribute value; if
  the expression reads a signal it also emits `data-topcoat-bind:attr="<js>"`, and an
  effect updates the attribute/property when dependencies change. A static expression
  renders a plain attribute with no binding.
- Properties updated as **DOM properties** in addition to attributes: `value`, `checked`,
  `selected`, `indeterminate` (`dom/binding.ts:12`). This is why `:value` on
  `<input>`/`<select>` and `:checked` on checkboxes work.
- Boolean attributes: `true` → attribute present with empty value; `false`/`null`/absent →
  attribute removed. For ARIA/enumerated attributes that require the strings `"true"` /
  `"false"`, return strings explicitly (`:aria-expanded=$(if open.get() { "true" } else { "false" })`).
- **Defaults vs live values.** After a rerun/morph, plain `value`/`checked`/`selected`
  attributes are defaults: an input the user has edited keeps the user's state; one not
  edited follows the new default. Binding with a signal preserves state across reruns;
  `Expr::dynamic()` forces the value every render even without a signal:
  ```rust
  let draft = Expr::from(String::new()).dynamic();
  // <input :value=(draft)>  — cleared on every page/shard render
  ```
  Verified: typed text in the dynamic input disappeared after a page rerun, while a
  `:value=$(draft.get())` input kept `"draft-persists"`, and the status select/checkbox
  kept their values.
- `class=(class!("base", optional, "on" if active))` is the static class API; for a
  reactive class string, bind `:class=$(if ... { "on" } else { "off" })` (both branches
  `&str`). `class!` values are rendered by the server; they are not reactive unless wrapped
  in `$(...)`.
- `element_id(cx)` gives stable per-component IDs across rerenders. Verified: `label[for]`
  and input IDs were identical before and after a page rerun. In keyed loops, pass a keyed
  context (`element_id(&cx.keyed(item.id))`) for per-item IDs. **[source/docs]**

### 3.6 `raw!` — the escape hatch

Syntax inside `$(...)` / `@event` / `:attr`:

```rust
// Value position: Rust fallback is required on the server; JS must be equivalent.
$(raw!("String(${name}.get()).trim().toUpperCase()", name.get().trim().to_uppercase()))

// Event handler: browser-only; fallback optional (using () keeps types simple).
@click=$(|_e: Event| raw!("void (window.__ncRawHandler = (window.__ncRawHandler ?? 0) + 1)", ()))

// Browser-only fetch + reload from a handler (verified).
@click=$(async |_e| raw!(
    "void fetch('/api/cookie-set', { method: 'POST' }).then(() => location.reload())",
    ()
))
```

- `${ident}` interpolates an expression-scope identifier (a captured signal becomes a
  `WriteSignal` proxy; a captured value becomes its surrogate; locals become JS locals).
  Interpolation only accepts a single identifier — no arbitrary expressions.
- **No fallback (`raw!("...")`)** compiles in event-handler bodies (browser-only) but
  **fails to compile in a rendered value/binding expression** (`the trait bound !: Surrogate
  is not satisfied`, verified). Always provide a Rust fallback for `$()`/`:attr=` values,
  and make sure it reads the signals the JS depends on (`docs/runtime/expr.md`).
- `raw!` is not a way to inject arbitrary HTML; it evaluates a JS expression. For arbitrary
  client behavior, write a JS asset (§8).

---

## 4. Shards (`#[shard]`)

A shard is a server-rendered component with its own POST endpoint. It renders inline on the
first page load and re-renders on the server when its inputs change in the browser.

```rust
#[shard("/shards/echo")]
pub async fn echo_shard(cx: &Cx, query: String, limit: Signal<usize>) -> Result<impl View> {
    let limit_now = limit.get().min(100);        // tracked read → change rerenders this shard
    let internal = signal(cx, || 0usize);        // shard-owned state, restored on reruns
    let internal_now = internal.get();
    // ... load from upstream API here ...
    Ok(view! {
        <div id="echo-shard" class="shard">
            <p>"query=" <b>(query)</b> ", limit=" <b>(limit_now)</b> ", internal=" <b>(internal_now)</b></p>
            for row in rows { <li>(row)</li> }
            <button @click=$(|_e| internal.increment())>"+1"</button>
        </div>
    })
}

// Caller: omit cx; each parameter accepts T or Expr<T>, and Signal<T> accepts a signal handle.
let query = signal(cx, || String::new());
let limit = signal(cx, || 2usize);
search_results(query: $(query.get()), limit: limit)   // explicit paths recommended
```

### 4.1 Arguments and reactivity — verified details

- The first parameter is `cx: &Cx`; additional parameters must be expression-vocabulary
  types (or `Signal<T>`). Pass either a fixed value, `$(expr)`/`Expr<T>`, or a `Signal<T>`
  handle directly (`limit: limit`). Fixed values and expressions are both allowed; args are
  **not required to be `$(...)`**.
- Changes to signals read by argument expressions **or by the shard body** trigger a shard
  rerun. A `Signal<T>` argument passed as a handle does **not** by itself make the shard
  depend on it; a tracked `get()`/`read()` inside the shard creates the dependency, while
  `get_untracked()`/`read_untracked()` reads the current value without making changes
  trigger a rerun. Verified with `limit: limit` + `limit.get()`: clicking a page button
  that increments `limit` sent `POST /shards/echo` (not `/lab`) and updated the shard.
- Shard-owned signals (`signal(cx, ...)` created in the shard body) survive reruns: the
  browser sends their current values with each shard request and the server restores them.
  Verified: `internal` stayed `0` on query changes and became `1` after clicking the shard
  button.
- Verified request wire format for a rerun:
  ```
  POST /shards/echo
  Content-Type: application/json
  X-Topcoat-Identity: <invocation identity from the shard-start comment>
  Accept: application/x-ndjson
  {"args":["db",{"t":"Signal","id":"<limit id>","v":{"t":"usize","bits":64,"v":"2"}}],
   "signals":{"<internal id>":{"t":"usize","bits":64,"v":"0"}}}
  ```
  Note: **`Signal<T>` arguments are serialized inside `args` as `{t:"Signal", id, v}`**, while
  shard-owned signals go in `signals`. The identity header pairs the new fragment with the
  existing invocation. Without the header the server still renders the shard but picks a
  fresh identity (internal signals then have different IDs and do not resume); a malformed
  identity returns `400 bad request: expected x-topcoat-identity to be an identity`
  (verified with curl).
- Response: with `Accept: application/x-ndjson`, one JSON object per line — `snapshot`
  (initial fragment) followed by `swap` frames for `live!` regions inside the shard. Without
  that Accept header, the endpoint returns `text/html` containing just the shard fragment
  (useful for curl tests, but still needs the identity header for stable signal IDs).
- **Latest wins / abort:** a new request aborts any pending earlier one. Verified: typing
  `db-1x` character by character sent 5 POSTs, 4 were `net::ERR_ABORTED` in the browser,
  and the last response determined the final UI. The server may still finish aborted
  renders; **debounce user input** for expensive upstream queries (see §8.4).
- **No built-in loading state:** old content remains visible until the new response
  arrives; rapid updates can churn requests. Two working loading patterns:
  1. **Wrap slow children in `suspense(fallback: ..., child)` inside the shard.** Verified:
     a 700 ms child produced frames
     `snapshot` (fallback `<p id="suspense-loading">loading…</p>`) then
     `swap` (final rows); the browser visibly showed the fallback on initial load and on
     shard reruns, then the result.
     ```rust
     #[shard("/shards/suspense")]
     pub async fn suspense_shard(cx: &Cx, query: String) -> Result<impl View> {
         Ok(view! {
             <div id="suspense-shard">
                 suspense(
                     fallback: view! { <p id="suspense-loading">"loading…"</p> },
                     slow_rows(query: query)     // async component that sleeps/loads
                 )
             </div>
         })
     }
     ```
  2. Put a `live!` region inside the shard; its updates stream with the shard's response
     (`shard.rs` docs/tests; not browser-tested separately). **[source/docs]**
- **Errors:** if the shard handler returns `Err` / non-2xx, the browser logs an error and
  keeps the existing content; there is no built-in error UI. Handle upstream failures
  inside the shard (render an error/empty state) or wrap in `error_boundary`.
  **[source/docs for non-2xx; pattern verified by failure on procedures]**
- **Morphing:** on rerun, existing elements are matched by position/tag or `id` and updated
  in place. Give reorderable list items stable `id`s (and use `#[key(...)]` in loops). Any
  **light DOM rendered by custom JS inside the shard region is removed** when the new
  fragment does not contain those nodes; custom elements with shadow DOM survive (see §8).
- **Guards/authorization:** a shard request runs **without the page or layouts**, so page
  guards and layout auth do not run. Authorize and validate inside the shard (verified:
  direct curl to `/shards/echo` returned shard HTML with no page/layout; docs explicit).
- **Paths:** explicit absolute paths (`#[shard("/search/results")]`) are stable; route
  groups like `"/(api)/search/results"` are stripped from the URL. Default generated paths
  are unstable and should not be used in tests/bookmarks.
- **No URL update:** a shard rerun does not change the address bar. If filters must be
  shareable/testable, keep them in query params (§9) or update the URL with custom JS
  (`history.replaceState`) as in the graph probe.

### 4.2 When to use a shard

Use a shard for **server-rendered output that changes in response to client state**, when
the inputs are simple values/signals and the result is HTML: search/filter result lists,
filtered tables, selection detail panels, pagination, summary cards, dashboard tiles. Do
not use shards for:
- arbitrary JSON/visualization data for custom JS (use a JSON route or embed initial data);
- mutations/writes (they re-run on input changes and are not idempotent);
- large structured query bodies (traverse/path) where URL state matters;
- custom-JS-managed DOM unless it is shadow-DOM/custom-element isolated.

---

## 5. Procedures (`#[procedure]`)

```rust
#[procedure("/api/double")]
pub async fn double(cx: &Cx, value: u32) -> Result<u32> {
    let value = value.min(500);                  // client input: validate/clamp
    Ok(value * 2)
}

#[record]
#[derive(Clone)]
pub struct OrderItem { pub item: String, pub quantity: u32 }

#[record]
#[derive(Clone)]
pub struct Receipt { pub number: u64, pub summary: String }

// Client-handled validation errors: outer Result = transport, inner Result = data.
#[procedure("/api/order")]
pub async fn place_order(cx: &Cx, order: OrderItem) -> Result<Result<Receipt, String>> {
    if !(1..=10).contains(&order.quantity) {
        return Ok(Err("orders are limited to 10 items".to_owned()));
    }
    Ok(Ok(Receipt { number: 1, summary: format!("{} x {}", order.quantity, order.item) }))
}
```

```rust
let count = signal(cx, || 0u32);
let doubled = signal(cx, || 0u32);
<button @click=$(async |_e| {
    let value = double(count.get()).await;
    doubled.set(value);
})>"double count on server"</button>
```

### 5.1 Verified behavior

- Call from a runtime expression like an async Rust function, omitting `cx`; the browser
  POSTs arguments and awaits the JSON response. Must be called in an async context
  (`async |_e| { ... .await }`). Server-side evaluation of a call panics
  (`procedure.rs:45`: `"procedures cannot be executed on the server"`); only call them
  inside event handlers / browser-only expressions. **[source/docs + compile]**
- Wire format is **surrogate JSON**, not plain JSON:
  - `POST /api/double`, body `[{"t":"u32","bits":32,"v":"2"}]` → response
    `{"t":"u32","bits":32,"v":"4"}` (verified).
  - Record argument: `[{"t":"Record","v":{"item":"tea","quantity":{"t":"u32","bits":32,"v":"3"}}}]` (verified).
  - No-argument procedure: arguments serialize as `[]` (`Arguments<()>`, verified `ping`
    succeeded; body shape from `arguments.rs`).
  - A procedure returning `Ok(Err(msg))` sends an inner `Result` surrogate; the browser
    gets a `Result` value it can inspect/store. Verified: placing an invalid order rendered
    `"Could not place the order: orders are limited to 10 items"` through a server-read
    signal and page rerun.
  - A procedure returning outer `Err` sends a non-2xx (our `bad_request` produced
    `400 text/plain`); the browser expression **throws** and cannot inspect the error
    (verified uncaught `Error: Procedure call failed: 400 Bad Request`). Return
    `Result<Result<T, E>>` when the client must handle failures.
- Direct endpoints bypass page/layout guards; authorize and validate inside the procedure.
  A malformed shard body returns 400 before the shard runs (verified by curl); procedure
  bodies use the same JSON-extractor path (`crates/topcoat-runtime/grammar/src/procedure.rs`),
  and valid forged arguments reach the handler (verified by curl to `/api/double`; valid
  forged signal values were verified on page reruns).
- Explicit paths are stable; default procedure paths are generated and unstable.
- Types: arguments and `Ok` value must use the expression vocabulary (including records,
  options, results, collections, tuples); no `impl View`/HTML, no arbitrary JSON object
  (`serde_json::Value`), no `Signal` semantics. `Result<T>` must have a vocabulary `T`.
- Body limit: buffered extractors (including the procedure body) default to **2 MiB**;
  override with `BodyLimit::max(...)` on the route/router/layer if needed. **[source/docs]**
- Calls automatically invalidate the prefetch cache (`topcoat:invalidate-prefetches`).
  Verified: hover prefetched `/nav/a`, then calling `/api/ping` caused the subsequent nav
  click to issue a fresh `POST /nav/a` instead of reusing the stale prefetch.

### 5.2 When to use a procedure vs shard vs form/navigation

- **Procedure**: browser-triggered action with small, typed arguments and a typed result —
  ping/health check, validate-and-preview, append a change, trigger a job (if you want
  in-place feedback), small record submission (e.g. a modal form), refreshing a value.
  Good when you want the result in JS (to update a signal or show a message) without
  navigating.
- **Shard**: server-rendered HTML for a region based on signals — lists, tables, detail
  panels.
- **Form POST + 303 PRG (or GET form)**: durable writes, multi-field forms, payloads that
  are arbitrary/structured JSON, navigation-friendly UX, shareable/testable state. A
  browser form submission is a normal full-page navigation; it is not intercepted by the
  runtime. Prefer this for NetChronicle entities/relations/metrics writes and job triggers.
- **`#[route]` JSON endpoint + custom JS fetch**: arbitrary JSON payloads, large data,
  custom visualizations, streaming, or write playgrounds; avoids procedure vocabulary and
  surrogate encoding limits.

---

## 6. `#[record]` and passing JSON from server to client

```rust
use topcoat::runtime::record;

#[record]
#[derive(Clone)]
pub struct OrderItem { pub item: String, pub quantity: u32 }

let order = signal(cx, || OrderItem { item: "coffee".to_owned(), quantity: 1u32 });
// read: order.read().item.to_owned(), order.get().quantity
// write: order.set(OrderItem { item: e.target.value, quantity: current.quantity })
// pass: place_order(order.get()).await
```

Rules and verified behavior:

- `#[record]` on a named-field struct with no generics; every field must be an expression
  vocabulary type (including nested records, `Vec<Record>`, `Option<Record>`).
- Construct with all fields (`..base` update syntax unsupported); access fields by name;
  borrow via `record.read().field`; `clone` requires `#[derive(Clone)]` (needed for
  `Signal::get`). Records cannot be compared or rendered directly. Integer literals for
  `u32` fields need a suffix (`1u32`), because unsuffixed literals are `usize` (verified
  compile error). Reserved field names (`clone`, `then`, `constructor`) are rejected.
  **[source/docs]**
- **Exposure:** capturing a record in an expression/signal serializes **all fields**
  (the docs state private fields are included too) into the HTML signal declaration.
  Verified rendered declaration:
  `{"t":"signal","id":"...","v":{"t":"Record","v":{"item":"coffee","quantity":{"t":"u32","bits":32,"v":"1"}}}}`.
  Never put secrets/tokens/internal-only data in records or signals. Treat records received
  from the browser (procedure args, restored signals) as untrusted input and validate them
  (our `place_order` checks quantity range and empty item; both are reachable by a direct
  procedure POST).
- Record wire encoding is tagged (`{"t":"Record","v":{...}}`); this is internal runtime
  format. External JS calling procedures/shards must reproduce it — another reason to use
  ordinary JSON routes for custom JS.

### 6.1 Passing JSON data to client JS — options and verified pitfalls

| Technique | Verified | Use for |
|---|---|---|
| `data-*=(json_string)` on an element | ✅ escaped safely by `view!`; browser decodes attribute value | small/medium payloads (config, initial graph); avoid hundreds of KB |
| `<script type="application/json">` with a custom unescaped `NodeViewParts` wrapper | ✅ safe when `<` and `&` are escaped as `\u003c`/`\u0026`; plain `(json)` interpolation is **broken** | larger initial payloads; read via `JSON.parse(el.textContent)` |
| JSON route (`#[route(GET "/api/...")] -> Result<Json<T>>`) + custom JS `fetch` | ✅ | graph/chart data, large payloads, refreshable data, custom JS |
| `#[record]`/signals in `$(...)` | ✅ | small structured state consumed by runtime expressions |
| `raw!` with `${...}` | ✅ | one-off JS expressions; not for bulk data |

Verified rendering results from `/tmp/topcoat-probe-runtime/src/bin/json_probe.rs`:

```rust
struct RawJson(String);
impl NodeViewParts for RawJson {
    fn into_view_parts(self, _cx: &Cx, parts: &mut PartsWriter<'_>) {
        parts.push_str_unescaped(&self.0); // trusted, already escaped for <script>
    }
}

let json = serde_json::to_string(&payload)?;
let script_safe = json.replace('<', "\\u003c").replace('&', "\\u0026");
// <script type="application/json" id="graph-data">(RawJson(script_safe))</script>
```

- Plain interpolation inside a script element escapes the JSON to HTML entities that the
  HTML raw-text parser does **not** decode, yielding invalid JSON:
  `<script ...>{"label":"a &lt;/script&gt;..."}</script>` (verified).
- Unescaped JSON without replacing `</script>` is an XSS/breakout bug:
  verified output contained a literal `</script><img src=x onerror=...>`. Always escape
  `<` (and `&`) when embedding JSON in a script, or use a `data-*` attribute / JSON route.
- `data-*` attributes are safely entity-escaped and decoded by the browser: `"` and `&`
  are entity-escaped, `<` may remain literal inside the quoted attribute (safe there);
  use them for modest data (`<nc-graph data-graph=(json)>` in our probe). For larger
  graphs, have the custom element fetch `/api/graph?...` (our probe does both: initial
  `data-graph` for first paint, API for interactive changes).
- `serde_json` does not escape `<`, `&`, or `</script>` by default.

---

## 7. `live!` / `emit!`, WebSocket, and SSE

### 7.1 `live!` regions

```rust
use topcoat::{
    context::{Cx, context},
    runtime::connected,
    view::{View, emit, live, view},
};

#[page("/feed")]
async fn page(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <h1>"Change feed"</h1>
        (live! {
            let state = context::<Arc<AppState>>(cx);
            let mut rx = state.feed_tx.subscribe();   // subscribe before reading
            loop {
                let items = state.feed_items();
                let token = emit! {
                    <p>"count: " <b id="feed-count">(items.len())</b></p>
                    <ul id="feed-list">for item in items.iter().rev().take(20) { <li>(item)</li> }</ul>
                }?;
                if !connected(cx) {
                    break Ok(token);                  // HTTP pass: emit once and end
                }
                match rx.recv().await {               // connected: wait for updates
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break Ok(token),
                }
            }
        })
    })
}
```

Verified semantics:

- `live!` body is async Rust; `emit!` renders markup that **replaces** the region each
  time. It must emit at least once; the first emission blocks the initial HTML. The body's
  return type is `Result<EmitToken>`; intermediate emissions use `?`; a trailing
  emission can be returned directly.
- With `connected(cx)`:
  - during the HTTP render it returns `false` → emit current content and return;
  - the runtime sees `<!--::topcoat::connect-->` and opens the document WebSocket, reruns
    the page/shard with `connected(cx) == true`; the loop then waits indefinitely;
  - updates arrive as `swap` frames over the socket; verified in Chrome: WS opened at
    `/feed`, initial `snapshot`, then `swap` frames on procedure append and on an external
    POST to `/api/feed/raw`, with no page reload;
  - leaving the page closed the socket; when the connection drops, browser retries with
    backoff and the live body restarts from the beginning. Read current state and track
    your cursor (e.g. `commit_seq`) outside the live body; **never start durable jobs in
    the live body** — they would restart on every reconnect. **[source/docs + retry
    verified]**
  - `connected_untracked(cx)` checks the mode without requesting a connection.
  - `RuntimeLayer` default 64 concurrent renders per socket; extra runs get 429.
    **[source/docs]**
- Without `connected(cx)`, `live!` streams only over the HTTP response and must end.
  Verified with curl for `<p>loading…</p>` → 800 ms → `<p>done</p>`:
  - Direct HTML response starts with the initial content, then (once per response) an
    inline `<script>` defining `window.topcoat ??= { swap(id) { ... } }`, then for each
    update `<template data-topcoat-swap="<region>"><new content></template><script>topcoat.swap("<region>")</script>`;
  - Runtime navigation to the same page requests NDJSON frames instead: `snapshot` (with
    initial content) then `swap` frames (verified in Chrome: early status `loading…`,
    final `done after 800ms`, no reload, `window.topcoat` undefined);
  - `window.topcoat` is reserved by HTML streaming; do not overwrite it in custom JS.
- `view::suspense(fallback, child)` and `error_boundary(fallback, child)` work with live
  streaming; `suspense` never shows the fallback if the child resolves immediately
  (`docs/view/live.md`). **[error_boundary unverified; suspense verified for shards]**
- Regions need stable identity; use `#[key(item)]` in `view!` loops that contain live
  regions. **[source/docs]**
- Errors after streaming started cannot change the HTTP status; handle them inside the
  region (`match emit! { ... }`) or via `error_boundary`. **[source/docs]**

### 7.2 SSE (`sse` feature)

```rust
use futures_core::Stream;
use futures_util::stream;
use topcoat::router::content::sse::{Event, KeepAlive, Sse};

#[route(GET "/sse/changes")]
pub async fn changes(cx: &Cx) -> Result<Sse<impl Stream<Item = Result<Event>> + use<>>> {
    let state = context::<Arc<AppState>>(cx);
    let rx = state.feed_tx.subscribe();
    let events = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(item) => {
                    let event = Event::new().event("change").json_data(&ChangeEvent { item, at_ms });
                    return Some((event, rx));      // json_data returns Result<Event>; propagate
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return None,
            }
        }
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(5))))
}
```

```js
// Custom element (feed.js) loaded once from the shared layout.
const source = new EventSource("/sse/changes");
source.addEventListener("change", (e) => {
  const data = JSON.parse(e.data);
  appendRow(data.item);
});
source.addEventListener("error", () => { /* EventSource reconnects automatically */ });
```

Verified in Chrome (SSE page reached through runtime navigation and direct load):

- `GET /sse/changes` streams `event: change` + JSON data; `EventSource` opened
  automatically (`readyState`, `open` event observed), appended events on external
  `POST /api/feed/raw` and on its own fetch-triggered append; page did not reload;
- SSE is plain HTTP GET: no WebSocket, no runtime dependency, no `OriginPolicy` check
  (safe method), works behind Host-rewriting proxies;
- `last_event_id(cx)` supports EventSource resume (`Last-Event-ID`) — use it to send
  `id: <commit_seq>` and resume; our probe did **not** implement resume, so that part is
  **[source/docs / unverified]**.
- Keep-alive events hold idle streams open (`KeepAlive::new()`); interval configured.

### 7.3 `live!`+WS vs SSE vs polling

| | `live!` + `connected(cx)` (WS) | SSE + `EventSource` | Custom JS polling |
|---|---|---|---|
| Transport | HTTP first render, then WebSocket | HTTP GET stream | periodic `fetch` |
| Topcoat-native | ✅ HTML swaps, Rust loops | route + custom element | JSON route + custom element |
| Browser JS needed | only runtime script | custom element/JS | custom element/JS |
| Proxy friendliness | ⚠️ WS handshake lacks SFS; preserve Host or `trust_origins`; forward Upgrade over HTTP/1.1 | ✅ safe GET; works through simple proxies | ✅ |
| Reconnect/resume | auto-reconnect, body restarts; carry cursor in shared state | browser auto-reconnect; `Last-Event-ID` available | your loop |
| Fan-out efficiency | one WS per connected page/shard; upstream loads per run unless shared broadcaster | one upstream poller + broadcast to many streams | one fetch per client interval |
| Backpressure/limits | 64 concurrent runs/socket; abort/restart | long-lived HTTP connections, keep-alive | none |
| Best for | live server-rendered HTML where JS is undesirable; dashboards in Topcoat style | **change feed / job status / metrics auto-refresh (recommended)** | simplest fallback, low-rate updates, or when proxies are hostile to streaming |

For NetChronicle's change feed specifically: **prefer SSE or polling**. The feed is
one-way, cursor-based (`since`/`next_since`), and the API has no push endpoint; a Topcoat
server-side poller (or per-client loop) calling `GET /v1/changes?since=<next_since>` and
fanning out over SSE fits naturally and avoids the WebSocket/proxy failure mode. Keep
`since` in shared server state or per-connection loop state; handle ring gaps (`since` older
than the bounded ring ⇒ re-snapshot) as documented in `docs/api.md`.

---

## 8. Client-side navigation, custom JS, and morphing

### 8.1 `runtime::link`, prefetch, and full reloads

```rust
use topcoat::runtime::{PrefetchMode, link, link_attrs, prefetch_mode};

link(href: href!(graph::page), "Graph")                                  // default Intent prefetch
link(href: href!(b::page).query([("tab", 2)]), "B?tab=2")
link(href: href!(b::page), prefetch: PrefetchMode::Never, "B (no prefetch)")

<a (link_attrs(cx, href!(b::page), PrefetchMode::Never))>"B via link_attrs"</a>
<a href=(href!(b::page))>"Plain anchor (full reload)"</a>
```

Verified with Playwright:

- `link` renders an ordinary `<a href=... data-topcoat-link="intent|never|viewport">`.
  `link_attrs` produces the same attributes for your own anchor; verified `link_attrs`
  navigated client-side (`boot` stayed `1`).
- **Prefetch:** default `Intent` starts loading after ~80 ms hover, on focus, or touch
  (`navigation.ts:12`); `Never` waits for click; `Viewport` uses `IntersectionObserver`
  **[source/docs]**. Verified:
  - hovering a `Never` link produced no request;
  - hovering an `Intent` link produced `POST /nav/b` with
    `X-Topcoat-Runtime: true`, `Accept: application/x-ndjson`; clicking reused it (zero
    extra requests);
  - the prefetch cache holds up to 8 entries / 2 concurrent loads with a 30 s TTL
    (`prefetch.ts:5-9`); `Cache-Control: no-store`/`no-cache` disables reuse.
- **Prefetch runs the destination page handler on the server** with the current signal
  values. Keep page renders free of mutations; avoid costly upstream calls on
  prefetch-heavy links (`PrefetchMode::Never` for graph/traverse/history pages; or set a
  router default via `.with(PrefetchMode::Never)` and opt in where cheap).
- **Prefetch invalidation:** procedure calls automatically clear prefetches (verified);
  custom JS can dispatch `window.dispatchEvent(new Event("topcoat:invalidate-prefetches"))`
  and the next navigation re-fetches (verified: hover + dispatch + click produced 2 POSTs).
  `form` POSTs / full reloads naturally drop the cache.
- **Signals:** signals declared on both pages keep values if their call site/identity
  matches (layout/shared components). Page-local signals reset. Verified layout counter
  stayed `2`; page-local draft reset to `nav-b`/`nav-a`; history back to A re-initialized
  A's draft.
- **History/scroll/focus:** pushState/replaceState; back/forward rerender traversed pages;
  new pages scroll to top or fragment; saved scroll positions restored; focus moved to
  fragment target or body. Verified URL/back behavior; scroll/focus details from docs.
- **Plain anchors** and links without `data-topcoat-link` cause a normal full page load
  (verified: boot counter incremented, layout signals reset).
- **When navigation falls back to a full reload** (`navigation.ts:299-311`, verified):
  - the destination has an executable script (`src` or inline) that is not already loaded
    in the document. Verified: `/nav/c` contains `<script src=extra.js>`; clicking a
    runtime link to it issued `POST /nav/c` (attempt) then `GET /nav/c` full reload
    (`boot` incremented, script executed). `scripts` in the document are compared by
    `classic/module` + URL/inline text; scripts inserted during a page update do not run;
  - doctype or `<base>` differs;
  - response is not runtime frames (e.g. a redirect to an external origin, a non-NDJSON
    response, an aborted/error response);
  - modifier clicks, cross-origin links, `target` other than `_self`, `download`, etc.
    are left to the browser.
  - **Consequence:** put all custom JS `<script type="module" src=(asset!(...))>` in the
    shared layout (same scripts on every page) if you want every link to stay client-side.
    Keep page-specific scripts out, or accept full reloads for those routes.
- **Redirects:** a runtime navigation response containing a `redirect` frame navigates
  internally via `navigate`; external origin → `location.assign`; forms/PRG still do normal
  HTTP redirects (full reload). **[source/docs + forms verified]**
- Fragment links on the current page use normal browser behavior; `href!().fragment("x")`
  supported. `is_current(cx)` highlights active nav (a link without query stays current
  under any query; with query requires identical query). **[source/docs]**
- Navigating to a page with a `live!` stream works: the destination snapshot arrives,
  then swaps; leaving a connected page closes the WS (verified).

### 8.2 Including custom JS

- Put shared scripts in the layout `<head>` as module scripts:
  `<script type="module" src=(asset!("./widgets.js"))></script>`.
  Asset URLs are content-hashed and served from `/_topcoat/assets/...`; changing the file
  changes the hash/filename (verified) and requires re-bundling + server restart.
- Page-specific classic `<script src=(asset!("./extra.js"))></script>` inside `view!` works
  in the initial HTML (verified), but note:
  - it executes **during HTML parsing**, so `document.getElementById(...)` for later
    elements may be null unless you listen for `DOMContentLoaded`/use `defer`/`type="module"`;
    our `extra.js` initially failed to find its target and was fixed by deferring to
    `DOMContentLoaded` (verified);
  - it forces full reloads for runtime navigation to that page (above).
- `view!` escapes text, so do not inline complex JS (with `<`, `&`, quotes) inside
  `<script>` in a view; use `asset!` files. If you must embed data, use a `data-*`
  attribute or the escaped JSON script pattern in §6.1.
- The runtime exposes no public JS API. Integrate through:
  1. **Custom elements + shadow DOM** (preferred for graphs/charts/interactive widgets);
  2. **Hidden Topcoat-bound inputs** for custom JS → signals (verified);
  3. **Standard DOM events / attributes / URL** for Topcoat → custom JS;
  4. **JSON routes** (`fetch`) for data and writes.

### 8.3 Pattern A (recommended for graph/charts): custom element + shadow DOM

Probe: `<nc-graph id="graph-root" data-api="/api/graph" data-graph=(json) data-at=... data-mode=... data-q=...>`
with no-JS fallback form/list inside (verified visible when JS disabled; hidden by shadow
DOM when upgraded). The custom element owns:

- its own shadow root (CSS + SVG + controls + status);
- pan/zoom state (`transform` on an SVG `<g>`), wheel zoom, pointer drag, node hit-testing;
- debounced filter controls → `history.replaceState(..., "/graph?" + params)` + `fetch("/api/graph?...")`;
- initial data from `data-graph`, updated data from the API;
- node selection → sets `#graph-selected` hidden input value and dispatches `input`;
- `observedAttributes` for `data-graph`/`data-at`/`data-mode`/`data-q` so a server-driven
  attribute change re-renders.

Verified:

- initial SVG rendered from embedded JSON; wheel zoom changed scale to 1.15; drag panned;
  node click sent `POST /shards/graph-selection` with
  `args:["api-1"]`; hidden Topcoat signal updated; selection shard re-rendered and page
  stayed `boot=1`;
- mode change fetched `/api/graph?at=...&mode=during`, replaced SVG, updated URL
  `/graph?at=...&mode=during`, no reload; debounced `q` typing issued exactly one API
  request; reloading the shared URL server-rendered matching initial state and fallback;
- **shadow DOM survived shard morphs**: `<nc-ping>` inside the selection shard kept its
  instance/connected count (`connected=1`) and updated its label when the shard rerendered,
  while `<span data-nc-ping>` in a light-DOM shard was reset to server text and needed
  re-init;
- no-JS fallback: native GET form and node list were visible; submitting the form did a
  normal GET with matching query params.

Minimal skeleton:

```js
class NcGraph extends HTMLElement {
  static observedAttributes = ["data-graph", "data-at", "data-mode", "data-q"];
  constructor() {
    super();
    this.attachShadow({ mode: "open" });
    this.shadowRoot.innerHTML = `<style>/*...*/</style><div data-role="controls"></div><svg></svg>`;
    // listeners for controls, wheel, pointerdown/move/up, node click
  }
  connectedCallback() { /* read data-graph or fetch data-api, render */ }
  attributeChangedCallback(name, oldValue, newValue) { /* re-render on data changes */ }
  async load(params) {
    const res = await fetch(`${this.getAttribute("data-api")}?${params}`, { cache: "no-store" });
    this.payload = await res.json();
    this.render();
  }
  select(id) {
    const hidden = document.getElementById("graph-selected");
    hidden.value = id;
    hidden.dispatchEvent(new Event("input", { bubbles: true })); // Topcoat @input listener
  }
}
customElements.define("nc-graph", NcGraph);
```

Why shadow DOM: Topcoat's morph walks the light DOM and reconciles matched elements; a
shadow root is invisible to that walk. The custom element's light DOM (fallback) can be
morphed/replaced without disturbing the shadow root, and the element instance survives if
matched by id/tag. If the server sends a new `data-graph`, `attributeChangedCallback` lets
you update state. This is the pattern we verified that preserves custom DOM and
interaction state across shard updates. Page reruns use the same morph/hydrate path and
match elements by id/tag, so the same mechanism should apply to a page rerun; that specific
combination was not separately browser-tested (see §13).

### 8.4 Pattern B: light-DOM markers + `MutationObserver` (and its gotcha)

Probe: `<span data-nc-ping="shard">pending custom JS</span>` inside a shard. `widgets.js`
found uninitialized markers and set text/`data-nc-ready`.

**Gotcha verified:** with `MutationObserver` configured only for `childList` + attributes
filtered to `["data-nc-ping", "id"]`, the marker was **not** re-initialized after a shard
rerun. Morph retained the same `<span>` element and changed only its **text node** and
removed `data-nc-ready`; neither mutation matched the observer config. After configuring:

```js
new MutationObserver(scheduleScan).observe(document.documentElement, {
  childList: true, subtree: true, attributes: true, characterData: true,
});
```

the marker was re-initialized (`js-ready`). Suggested design for plain markers:

- Prefer custom elements/shadow DOM where possible;
- otherwise give each marker a server-rendered "version"/data attribute that changes when
  content changes and observe it, or observe `characterData` (as above) and keep the scan
  cheap (a few markers, rAF-batched);
- do not write into nodes that carry Topcoat markers/attributes; add your own data
  attributes/children only inside your marker element.

### 8.5 Debounce bridge (custom JS → hidden Topcoat input → shard)

Topcoat has no built-in debounce. Verified pattern:

```rust
<input id="debounced-input" type="search" data-nc-debounce="debounced-target">
<input
    id="debounced-target"
    type="hidden"
    :value=$(debounced_query.get())
    @input=$(|e: Event| debounced_query.set(e.target.value))
>
debounced_shard(query: $(debounced_query.get()))
```

```js
const timers = new Map();
document.addEventListener("input", (event) => {
  const target = event.target;
  const targetId = target?.dataset?.ncDebounce;
  if (!targetId) return;
  clearTimeout(timers.get(targetId));
  timers.set(targetId, setTimeout(() => {
    const hidden = document.getElementById(targetId);
    hidden.value = target.value;
    hidden.dispatchEvent(new Event("input", { bubbles: true }));
  }, 250));
});
```

Verified: typing `db-1` quickly into the visible input produced **one** shard POST; without
debounce, five rapid keystrokes produced five POSTs (four aborted in the browser) — fine
for cheap local queries, wasteful for graph/API queries. The hidden input must exist in the
DOM and its `@input` handler listens on the hidden element itself.

### 8.6 Graph/chart implementation decision

Use **custom JS + custom element + JSON API** for:
- interactive graph exploration (pan/zoom/drag/click/hover, layout, many nodes, filtering
  without full HTML round-trips);
- charts needing tooltips, crosshairs, zoom, legends, or client-side rescaling;
- anything requiring Canvas/WebGL, DOM measurement, or libraries.

Use **server-rendered SVG in `view!`** for:
- small static sparklines/bars/timelines where no interaction is needed (Topcoat views
  support inline SVG markup and `demos/admin/src/components/chart.rs` builds line/bar charts
  in Rust; we did not run a server-SVG chart in the probe — this is a
  **[source/docs]** recommendation, though rendering SVG in `view!` is the same mechanism
  as any other markup);
- progressive enhancement: render an SVG or table fallback on the server, replace/enhance
  with a custom element if desired.

Avoid:
- trying to express graph layout or canvas drawing in `$(...)`; the event/expression
  vocabulary has no DOM measurement, `dataset`, canvas, or arbitrary JS;
- putting custom-JS-owned SVG in a shard's light DOM unless you accept re-init/state loss;
- embedding a large graph only in a `data-*` attribute; use the JSON route (initial
  payload may still be embedded for first paint if size is modest);
- mutating Topcoat's marker comments/`data-topcoat-*` elements inside custom widgets.

---

## 9. Forms, URL state, and PRG

### 9.1 GET filters: shareable state in the URL

```rust
#[query_params(error = redirect("?"))]
#[derive(Default)]
pub struct FilterQuery {
    q: Option<String>,
    status: Option<String>,
    page: Option<u32>,       // invalid ?page=abc redirects to /forms?
    saved: Option<u8>,
    error: Option<String>,
}

#[page("/forms")]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let query = query_params::<FilterQuery>(cx)?;
    let q = query.q.clone().unwrap_or_default();
    let status = query.status.clone().unwrap_or_default();
    // ... filter server data ...
    let link_open = href!(page).query(FilterLink {
        q: (!q.is_empty()).then(|| q.clone()),
        status: Some("open".to_owned()),
        ..FilterLink::default()
    });
    Ok(view! {
        <form method="get" action=(href!(page))>
            <input type="search" name="q" value=(q.clone())>
            <select name="status">
                <option value="" selected=(status.is_empty())>"any"</option>
                <option value="open" selected=(status == "open")>"open"</option>
                <option value="closed" selected=(status == "closed")>"closed"</option>
            </select>
            <button type="submit">"Apply"</button>
        </form>
        <a href=(link_open)>"open only"</a>
        // ...
    })
}
```

Verified:

- Native GET form submission reloads with `/forms?q=api&status=open&page=1`; filters are
  shareable/testable and work without JS.
- `href!(page).query(serializable)` builds query strings; `Option::None` fields are omitted
  by the serializer; empty/absent values parse as `None`; an unparsable `page` with
  `error = redirect("?")` redirects to `/forms?` and clears the query.
- Spaces encode as `+` (`error=name+is+required`), decoded back by `query_params`.
- `Form` extractor reads URL-encoded bodies on non-GET (`content-type:
  application/x-www-form-urlencoded` verified); body limit 2 MiB for buffered extractors.
- Prefer `href!` over string concatenation. **Gotcha verified:** appending `"&saved=1"` to
  a `href!(page).query(FilterLink { q: None, status: None })` produced `/forms&error=...`
  (no `?`) because an all-`None` query serialized to nothing. Put every parameter in one
  `Serialize` struct (or chain `.query([...]).query([...])`) instead:
  ```rust
  href!(page).query(FilterLink { error: Some("name is required".into()), ..Default::default() })
  ```
- `FilterLink` above is a separate `Serialize` struct containing `q`, `status`, and optional
  `saved`/`error` fields (and `Default`), so every redirect/link builds a complete valid query.
- Query params are cached/memoized per request; read them once via `query_params::<T>(cx)?`.
- `#[page]` handlers in a module can use `module_param!`/`path_param!` for entity kind/key
  and relation IDs; invalid path params can return `bad_request`/`not_found` via `else`
  clauses. **[source/docs]**

### 9.2 POST → 303 → GET (PRG) for writes

```rust
#[route(POST "/forms/submit")]
pub async fn submit(cx: &Cx, Form(input): Form<SubmissionForm>) -> Result<SeeOther> {
    let name = input.name.trim().to_owned();
    if name.is_empty() {
        return Ok(see_other(href!(page).query(FilterLink {
            error: Some("name is required".to_owned()), ..Default::default()
        }).resolve(cx)));
    }
    // ... validate, call upstream API, persist ...
    Ok(see_other(href!(page).query(FilterLink {
        q: Some(name), saved: Some(1), ..Default::default()
    }).resolve(cx)))
}
```

Verified:

- Browser form POST sends `application/x-www-form-urlencoded`; handler returns `303 See
  Other` with `Location: /forms?q=my-service&saved=1`; browser follows with GET; reload
  does not resubmit; `saved=1` renders a banner; `q` repopulates the filter and list.
- Invalid input returned `303 Location: /forms?error=name+is+required`; page rendered the
  error and preserved state; no submission added.
- Per-row `<form method="post">` with hidden ID + 303 back to the page works for
  delete/action buttons (verified).
- Native form submissions are **full page loads**; runtime signals reset to initial values.
  Put durable state (filters, selected IDs, pages, job name, write result) in the URL.
  For in-place submission + result without reload, use custom JS `fetch` to a JSON route
  (verified pattern) or a procedure; do not expect runtime navigation to intercept forms.
- Alternative to 303: `Err(rewrite(target_with_query, Body::empty()).method(Method::GET)
  .with(FlashValue).into())` re-dispatches server-side to a GET at the shareable URL with a
  context value (no second HTTP round trip). **[source/docs; not tested]**
- `see_other` = 303; `redirect` = 307. Use 303 for PRG.
- `OriginPolicy` applies to form POSTs: same-origin browser posts pass; cross-origin form
  posts from other sites get 403 (good CSRF default). Non-browser curl posts without
  Origin pass.

### 9.3 Cookies

- Add `.layer(CookieLayer::new())` before `RuntimeLayer`; verified cookies are available
  on pages, page reruns, and shard endpoints.
- Set cookies with `Cookie::build(("name", "value")).path("/").build()` or defaults; a
  bare `cookies(cx).add(("name", "value"))` at `/api/...` defaults to path `/api` and will
  **not** be sent to `/forms` (verified: cookie was set for `/api` and the `/cookie` page
  saw none until `.path("/")` was added). Use explicit `Path=/` for session-ish cookies.
- Cookies are shared with the runtime's `fetch` calls (same-origin); shard/page reruns
  carry them (verified). `CookieLayer` must be registered before `RuntimeLayer`.

---

## 10. Decision matrix

| Need | Recommended pattern | Why / evidence |
|---|---|---|
| Server-rendered data page (health, stats, history, jobs list, entity metrics) | `#[page]` + components + `suspense`; GET query params for filters | No JS needed, shareable URLs, testable with curl; verified. |
| Filter/search results in place | `#[shard]` with signals; debounce input via §8.5; `suspense` fallback for slow loads | Only region re-renders; verified inputs/signals/abort/suspense. |
| Page-level state (sort order, toggles, explicit refresh) | Server-read signal → page rerun | Simple; preserves signals; verified; heavier than shard. |
| Durable write (entities/relations/metrics, job trigger) | Native POST form → 303 PRG to shareable GET; validate server-side | Works without JS, reload-safe, URL state; verified. |
| Small browser-triggered action needing typed result | `#[procedure]` with vocabulary types; outer/inner `Result`; validate | No HTML round-trip; verified; avoid for arbitrary JSON/large payloads. |
| Arbitrary JSON payload / write playground / custom JS write | `#[route(POST "/api/...")]` with `Json<T>` (+ `BodyLimit`); custom JS fetch | No surrogate/vocabulary limits; verified JSON routes; validate & authorize. |
| Interactive graph (AS OF/DURING/DIFF) | URL params + custom element + shadow DOM + `/api/graph` JSON; shard only for server-rendered detail panel | Pan/zoom/selection/filtering survive morphs; verified; no-JS fallback. |
| Interactive chart (tooltips/zoom) | Custom element + JSON, or server SVG + custom progressive enhancement | Custom element verified; server SVG is the demos/admin pattern (not browser-tested here); avoid `$()` DOM work. |
| Static/small sparkline or timeline | Server-rendered SVG in `view!` | Simple, no JS; `demos/admin` uses this pattern (not browser-tested in the probe). |
| Live change feed | **SSE** (preferred) or polling; `live!`+`connected(cx)` if WS is reliable | SSE/polling proxy-friendly; WS verified but proxy-sensitive. |
| Dashboard auto-refresh | SSE/polling or `live!`+`connected` with shared poller | Avoid per-client WS when proxy may rewrite Host. |
| Client-side navigation between pages | `runtime::link` + prefetch; shared layout scripts; `PrefetchMode::Never` for expensive pages | Verified; prefetch runs handler on server; avoid stale after writes (procedures auto-invalidate). |
| Page needing special JS | Move JS into shared layout (custom element) so navigation commits | Verified fallback reload otherwise. |
| No-JS fallback | Server page + GET forms + fallback content inside custom elements | Verified for graph; good for accessibility/robustness. |

### 10.1 Per-feature recommendations for NetChronicle

Assume a Topcoat BFF (`frontend/`) with a server-side HTTP client to NetChronicle at
`NC_API_URL` (default `http://127.0.0.1:8080`) and JSON proxy routes under `/api/*`.

#### Dashboard overview (`/`)

- Server-render cards from `GET /v1/health`, `GET /v1/stats`, recent jobs (`GET /v1/jobs`,
  `recent_runs`), and recent change-feed entries (`GET /v1/changes?since=...&limit=...`).
- Wrap slow/independent cards in `suspense(fallback: skeleton, card())`; use
  `error_boundary` or explicit error views for upstream failures (`health` can be
  `degraded`; show `warnings`, `metrics_reconciliation.issues`).
- Auto-refresh: either an SSE endpoint fed by a shared server-side poller, or a custom
  element polling `/api/dashboard` every 2–5 s, or `live!` + `connected(cx)` with one
  server-side broadcast. For a small number of operator tabs, `live!`+connected is
  acceptable; prefer SSE if the proxy may rewrite `Host`.
- Do not fetch per-card independently from the browser directly to `:8080` (CORS);
  proxy through one `/api/dashboard` call to keep payload small and consistent.
- Links to graph/entities should use `runtime::link` with `PrefetchMode::Never` if the
  destination does expensive upstream work; hover prefetch otherwise.

#### Graph explorer (`/graph`) — AS OF / DURING / DIFF

- URL is the source of truth: e.g.
  `/graph?mode=as_of&at=...&kind=service,datastore&rel=calls&limit=1000` or
  `/graph?mode=during&from=...&to=...` or `/graph?mode=diff&t1=...&t2=...`.
- Page handler: validate `mode` and timestamps, call the matching upstream endpoint
  (`/v1/graph/as-of|during|diff`), render:
  - shell + mode-specific controls (no-JS native GET form) inside a `<nc-graph>` custom
    element;
  - initial payload embedded as a `data-graph` attribute (modest size) and/or an escaped
    JSON script; for large graphs, the `<nc-graph>` fetches `/api/graph?...` immediately
    and on changes;
  - fallback node/edge table/list inside the custom element for no-JS.
- `<nc-graph>` (shared module asset) handles pan/zoom, node selection, mode/time/filter
  controls, `history.replaceState` URL sync, debounced fetch to `/api/graph`, and renders
  mode-specific visual states (diff added/removed/changed, during window, metric tags).
- Selection details: either render from the payload in JS, or bridge click → hidden
  `:value` input → shard (`/shards/graph-selection`) for server-rendered entity detail
  (verified). If entity details need a fresh upstream call, prefer the JSON route/JS or a
  shard with its own authorization/validation — remember shard endpoints bypass page
  guards.
- Keep graph page free of server-read signals (no full page reruns while panning);
  page-level "reload" can be a plain form/link or runtime navigation with new query params.
- Use `PrefetchMode::Never` for links to `/graph` with expensive query parameters, or set
  router default `PrefetchMode::Never` and opt in on cheap pages.

#### Traverse form (`/traverse`)

- Fields: `start` selectors (kind/key pairs), `at`, optional metric window (`from`,`to`),
  `max_depth`, `direction` (`out|in|both`), `rel_types` (comma-separated), optional metric
  predicate (`name`, `agg`, `op`, `value`), `limit`, `tx`.
- Recommend **native form POST → Topcoat handler → 303 PRG to a shareable GET URL**
  encoding the same inputs, then GET renders the result by calling
  `POST /v1/query/traverse`. This avoids re-running an expensive query on refresh, keeps
  results shareable/testable (`/traverse?start=...&at=...&max_depth=3...`), and needs no JS.
- Alternative for in-place UX: custom JS fetch `POST /api/traverse` (JSON proxy), show
  loading/progress state, update URL with `history.replaceState`. Choose one; don't mix
  form GET mutation semantics.
- Validate/parse comma-separated lists and selectors server-side; reject unknown
  direction/agg/op before calling upstream; surface the API error envelope
  (`error.code`, `error.message`) clearly.
- Result rendering: server-rendered table (nodes with depth/via/path, edges, `examined`,
  `truncated`) + optional `<nc-graph>` custom element visualizing `nodes`/`edges` from
  embedded/JSON payload. Note `/v1/query/traverse` returns only node/edge IDs and paths,
  so map IDs to known nodes/edges or show IDs/links to entity history.
- If live-refreshing results matters, a shard could render the table from signals; but
  URL-based form + page is simpler and robust for structured POST queries.

#### Path form (`/path`)

- Same pattern as traverse: form POST → 303 GET with `src_kind`, `src_key`, `dst_kind`,
  `dst_key`, `at`, `max_depth`, `direction`, `rel_types`, `weight`, `metric`, `agg`; GET
  calls `POST /v1/query/path` and renders `found`, `hops`, `cost`, node/edge sequence, or a
  clear "no path" state (404/200? API returns `found:false`; render that).
- Shareable URL and server validation; optional custom element for path highlight in a
  graph view. Don't use procedures (query is structured/large; no need for JS result).
- If the user edits `weight`/`metric`, set clearly which fields are required when
  `weight=metric` (API requires `metric`/`agg`).

#### Entity history (`/entities/{kind}/{key}`)

- GET page using path parameters for `kind`/`key` and query params for `from`, `to`, `tx`.
  Validate kind/key (non-empty, encode path segments) before building the upstream URL.
- Server-render version intervals (`versions[]` with `valid_from`/`valid_to`, `present`,
  `props`, `commit_seq`, `ingested_at`), an SVG timeline (`present:false` intervals marked
  as gaps), and links to related entities (`props` keys/values are strings/business keys;
  don't assume IDs).
- Window controls: native GET form (`from`, `to`, `tx`) → shareable URL; optional
  quick-range `runtime::link`s with `.query(...)` (e.g. last 1h/6h/24h). `query_params`
  with `redirect("?")` handles invalid timestamps.
- If auto-refresh is wanted for live entities, use SSE/polling; otherwise static GET.
- Avoid shards for the initial entity lookup; if you add an inline props filter, a shard
  with a signal is fine and keeps the URL state untouched (or sync URL via JS).

#### Relation metrics chart (`/relations/{id}/metrics`)

- GET page with path param `id` and query params `name` (required), `from`, `to`, `step`.
  Call upstream `GET /v1/relations/{id}/metrics`.
- Server-render summary (`count`, `sum`, `avg`, `min`, `max`, `p50`, `p99`) and an SVG
  chart (line/bar, following `demos/admin` chart components; source pattern, not
  browser-tested in the probe). Choose `step` for
  downsampling; distinguish `resolution: "raw"` vs `"step"` points (`count/avg/min/max`).
- Filters via GET form + `href!().query(...)` links (metric name, window, step) — shareable
  and testable. Invalid/missing metric → `400`/`404` mapped from upstream error envelope.
- Upgrade to `<nc-metrics-chart>` custom element for tooltips, crosshair, zoom, legend,
  or large series; it fetches `/api/relations/{id}/metrics?...` and keeps controls in
  shadow DOM. Do not embed huge raw point arrays in a `data-*` attribute; fetch JSON.
- Live updates (optional): poll or SSE the same proxy route; avoid re-fetching raw points
  at high frequency — prefer step buckets.

#### Change feed (`/changes`)

- Always paginate/advance with `since=next_since`; the feed is a bounded in-memory ring
  (default 65536); if `since` is older than the ring, reload a snapshot instead of looping.
- **Recommended default**: Topcoat SSE route backed by a shared server-side poller (or a
  per-connection loop with a 1–2 s interval) that calls `GET /v1/changes?since=<next_since>`
  and emits events with `id: <commit_seq>`; a `<nc-change-feed>` custom element opens
  `EventSource`, prepends entries, and offers a "pause/resume" toggle. Initial page render
  embeds the latest page of changes as fallback. This works behind proxies that rewrite
  `Host`, needs no WebSocket, and gives the feed automatic reconnect.
- **Alternative**: `live!` + `connected(cx)` with a shared broadcast channel; good if you
  already use Topcoat-native live regions and can preserve `Host`/configure
  `trust_origins`. Remember connected loops restart on reconnect — keep `since`/backlog
  in shared state, not local variables; don't run upstream jobs in the loop.
- **Simplest fallback**: `<nc-change-feed>`/custom JS polls `GET /api/changes?since=...`
  every 2–5 s and updates its list. Polling is the most proxy-agnostic; it is fine for an
  operator console.
- Display `commit_seq`, `kind`, `id`, `valid_from`, `absent`; link entity changes to
  `/entities/{kind}/{id}` where possible (the feed gives IDs, not kind/key pairs — resolve
  or show IDs).

#### Write playground (`/write`)

- Support batches for `POST /v1/entities`, `/v1/relations`, `/v1/metrics` (point or
  columnar). Because these are arbitrary JSON structures, **do not use `#[procedure]`**:
  procedure args are vocabulary types with surrogate encoding, and Topcoat expression
  types cannot represent arbitrary JSON; buffered bodies also default to 2 MiB.
- Options:
  1. **Form POST to a Topcoat JSON proxy route** with a `<textarea name="payload">`; the
     handler parses/validates JSON server-side, chooses the endpoint, forwards, and returns
     a 303 PRG to `/write?result=...` (or renders the result page directly with status);
     show `commit_seq`, `accepted`, IDs, or API error envelope. Good without JS, easy to test.
  2. **Custom JS editor + `fetch("/api/write", {method:"POST", body: json})`**: shows
     loading/errors in place, preserves the editor content on error, and can update a
     result panel; validated on the server as well. Good for iterative operators.
- Configure `BodyLimit` if batches can exceed 2 MiB; validate/allowlist endpoints and
  content types; never expose the upstream API unauthenticated; preserve NetChronicle's
  error envelope (`error.code`, `error.message`) in the UI.
- Surface metrics durability nuance from `docs/api.md`: `accepted` is not a durability ACK
  until `metrics.flush` seals a segment; show hints/link to Jobs for `metrics.flush`.
- For native form POST, remember full-page reload; for JSON fetch, update URL/result via
  custom element or hidden signals. Use `OriginPolicy` default (same-origin) rather than
  disabling it.

#### Jobs page (`/jobs`)

- Server-render `GET /v1/jobs` (jobs + `recent_runs`), plus per-job detail
  `GET /v1/jobs/{name}` when selected.
- Actions: each "Run now" is a `<form method="post" action=(href!(run_job, name: job.name))>`
  → handler calls `POST /v1/jobs/{name}/run`, then `303` to `/jobs?ran=<name>` (PRG) showing
  `queued`, `run_id`, or API error. Do not use `<a href>`/GET for mutations.
- Job runs are async and single-flight/worker-dependent; refresh the list by polling/SSE
  (or a "refresh" PRG/link) rather than assuming immediate completion. Display
  `last_status`, `last_error`, `next_run_at`, `last_run_at`, and worker/trigger details.
- A shard can render the jobs table from a server-read signal for manual refresh, but
  triggering a run via procedure is only worth it if you want in-place feedback and can
  accept the procedure argument vocabulary (simple job name string is fine); PRG is more
  robust for non-idempotent enqueue actions and reload safety. If using procedure, have the
  response return the new job state and invalidate/refresh the table.
- Avoid triggering expensive jobs while a prefetch/render is running (page renders should
  be side-effect free).

### 10.2 App-level architecture suggestion

- **Topcoat as BFF**:
  - Pages and HTML fragments rendered by Topcoat; all browser traffic same-origin to the
    Topcoat server.
  - JSON proxy routes under `/api/*` (`graph`, `traverse`, `path`, `history`, `metrics`,
    `changes`, `write`, `jobs`) using a shared HTTP client and error mapping; validate
    inputs and forward relevant headers/trace IDs.
  - A shared upstream poller task (if using SSE/live dashboards) with a
    `tokio::sync::broadcast` channel; never let each browser tab independently hammer the
    API for the same data.
  - Auth/session checks in a layout/page **and** inside every shard/procedure/JSON write
    route (guards are not inherited by shard/procedure endpoints).
- **Client JS organization**:
  - Shared module assets in the layout: `widgets.js` (custom elements: `nc-graph`,
    `nc-change-feed`, `nc-metrics-chart`, debounce bridge, marker scanner), optional
    `feed.js`, CSS asset.
  - Each custom element self-contained (shadow DOM + its own data fetch/URL sync), with
    server-rendered fallback inside the element for no-JS.
  - Use one event/delegation layer for any light-DOM enhancements; re-init via broad
    MutationObserver or avoid light-DOM ownership.
- **URL/state model**:
  - Page-level query parameters for mode/time filters, entity IDs, tab/selection,
    pagination, job result; use `#[query_params]` + `href!().query()`, and native GET forms.
  - Graph/metrics custom elements keep query params in sync with `history.replaceState`
    so links remain shareable.
  - For in-place shard filters that don't need shareable URLs, signals are fine; page is
    shareable at its initial URL, matching `demos/admin`'s documented tradeoff.

---

## 11. What NOT to do / fragile areas

**Expression & event layer**

1. Do not use the documented `@click="alert('hi')"` raw JS string form; it runs at
   hydration and throws on click. Use `@click="(e) => { ... }"`, `raw!`, or `@click=$(...)`.
2. Do not expect arbitrary Rust inside `$(...)`: no `match`, `for`, `if let`, `let mut`,
   destructuring, casts, `format!`, `to_lowercase`, `unwrap_or`, string concat, iterator
   methods, or DOM APIs. Use `raw!`/custom JS or server Rust.
3. Do not omit `: Event` on event closure arguments if you access event fields
   (`|e| e.target.value` fails to compile).
4. Do not use `return`/`break`/`continue` inside `if` in expressions; do not capture
   `NaN`/`±inf` floats (known Rust/JS mismatches).
5. Do not use `raw!` without a Rust fallback in rendered value/binding expressions; it
   fails compilation. Fallback-less `raw!` is only safe in browser-only handler bodies.
6. Do not write to signals/procedures during server render (they panic); do not compare
   or render records directly; use integer suffixes for record/typed fields.
7. Do not put secrets in signals or records: all fields (including private) are serialized
   into HTML. Do not trust restored signal values; validate/clamp.

**Shards/procedures/security**

8. Do not rely on page/layout guards or auth for shard/procedure endpoints; they run
   standalone. Authorize and validate inside each endpoint.
9. Do not let shards/procedures accept arbitrary JSON or large payloads; they use the
   expression vocabulary and surrogate encoding, and buffered bodies default to 2 MiB.
10. Do not call shards/procedures directly from custom JS expecting plain JSON; they need
    surrogate/tagged JSON and (shards) a base64url `X-Topcoat-Identity` header. Use ordinary
    JSON routes for custom JS.
11. Do not rely on default generated shard/procedure paths; set explicit stable paths.
12. Do not expect shard errors to render an error UI or preserve old content forever
    without handling; no built-in loading spinner either — use `suspense` or `live!`.
13. Do not run expensive upstream queries on every keystroke; debounce (custom JS bridge or
    a short control like select/blur) and use `Signal`/abort behavior accordingly.
14. Do not use shards for URL state; they never change the address bar. Keep shareable
    filters in query params/forms.
15. Do not put custom-JS-managed light DOM inside a shard/rerun region without shadow DOM
    or full re-init; morph will strip/replace it. Do not mutate Topcoat markers or
    `data-topcoat-*` attributes.
16. Do not rely on `Signal<T>` shard arguments to trigger reruns without reading them in
    the shard; use tracked `get()`/`read()`. Remember `Signal` args serialize as `{t:"Signal"}`
    in `args`, not `signals`.

**Navigation, scripts, morphing**

17. Do not put page-specific executable scripts on pages if you want runtime navigation
    there; any destination script not already loaded forces a full reload (and resets
    signals). Keep scripts in the shared layout.
18. Do not assume scripts inserted during a runtime page update execute; they do not.
19. Do not assume page-local signals survive navigation; only matching layout/shared
    signals do. Do not assume `Expr::dynamic()` is needed by default; it clears user input
    every render.
20. Do not use classic body scripts that query later elements without waiting for
    `DOMContentLoaded`/using `defer`/`type="module"`.
21. Do not name a global `window.topcoat`; it is used by HTML streaming swaps. Use a
    namespace (e.g. `window.nc`). Do not rely on the runtime exposing a JS API.

**Proxies, WebSocket, OriginPolicy**

22. Do not assume WS works behind a proxy that rewrites `Host`; the handshake lacks
    `Sec-Fetch-Site`, so default `OriginPolicy` returns 403. Preserve `Host` or configure
    `OriginPolicy::trust_origins([...])` app-wide (or on a layer covering the page route);
    forward `Upgrade`/`Connection` over HTTP/1.1.
23. Do not treat `OriginPolicy` as authentication; non-browser clients without `Origin`
    pass, and `Sec-Fetch-Site` is client-supplied. Do not disable it casually
    (`dangerous_disable`); use `trust_origins` when needed.
24. Do not assume a WebSocket is required for interactivity; only `connected(cx)`/long-lived
    `live!` needs it. Prefer SSE/polling for one-way feeds.
25. Do not start durable jobs inside a `live!` body; reconnects restart the body. Hold
    cursors/backlog in shared state.
26. Do not run the browser directly against `:8080` API if CORS/auth are not set up; proxy
    through Topcoat same-origin.

**Build, forms, cookies, data**

27. Do not run the binary without its matching `assets/` bundle; `cargo run` alone does not
    bundle, and `AssetBundle::load()` panics. Re-bundle after JS/CSS changes and restart.
    `topcoat dev` handles this during development (CLI unverified here).
28. Do not append query parameters with raw `+ "&..."` onto `href!(...).query(...)`; put
    all fields in one `Serialize` struct (all-`None` query serializes to empty). Encode
    non-ASCII/`&` correctly.
29. Do not forget cookie `Path=/`; default path is the route path.
30. Do not embed JSON via plain `(json)` inside `<script>` (entities corrupt JSON) or
    unescaped `</script>` (XSS). Use `data-*` attributes, escaped JSON script with
    `RawJson`, or a JSON API route.
31. Do not use GET for mutations or `<a href>` for job runs; use POST forms + PRG (or
    JSON fetch for in-place). Do not assume form POSTs preserve runtime signals.
32. Do not prefetch expensive pages blindly (default Intent prefetches on hover); set
    `PrefetchMode::Never` for graph/traverse/history or heavy routes. Prefetch re-runs page
    handlers server-side.
33. Do not expect runtime navigation to handle external origins, `target=_blank`,
    downloads, or modifier clicks; those use normal browser behavior.

---

## 12. Browser testing setup (verified)

### 12.1 What worked

```sh
# in a test directory, e.g. frontend/tests or /tmp/.../browser-test
npm init -y
npm install -D @playwright/test@1.66.0
npx playwright test
```

`playwright.config.mjs`:

```js
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./e2e",
  timeout: 30_000,
  use: {
    // System Chrome 159 is installed on this machine and works out of the box.
    channel: "chrome",
    headless: true,
    baseURL: "http://127.0.0.1:4010",
    ignoreHTTPSErrors: true, // only if testing a TLS proxy
  },
});
```

- **Use `channel: "chrome"`** (or `executablePath` to
  `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`). The default Playwright
  Chromium build was **not** present in the cache for 1.66.0
  (`chromium_headless_shell-1259` missing; cache had `-1255`), so `chromium.launch({})`
  failed until `npx playwright install chromium` is run. System Chrome worked immediately.
- A plain `playwright` (not `@playwright/test`) script also works: `chromium.launch({
  channel: "chrome", headless: true })`. Both were exercised.
- Start the app with a prebuilt binary + asset bundle on a test port before tests, e.g.
  `HOST=127.0.0.1 PORT=4010 ./target/debug/topcoat-probe`; **restart it between test suites
  that assert fresh server state** (our feed/forms tests depend on in-memory state; a
  shared server leaked entries between runs). For CI, use `webServer` in the Playwright
  config with a wrapper script that builds, bundles assets (matching profile), and runs
  the binary; wait for a health/HTTP response. `topcoat dev` as `webServer` is
  **[unverified]**.
- **Do not run browser tests without a bundle**: with `AssetBundle::load().unwrap()` the
  server aborts at startup when `assets/manifest.toml` is missing (verified), and missing
  entries panic at render time. `topcoat asset bundle` (or equivalent) must run after
  `cargo build`; our scratch used the Bundler API directly.
- Alternative test layers:
  - **In-process Rust tests**: call `Router::handle(request)` with `http::Request` for
    pages, forms, shards, procedures, JSON routes; topcoat's own tests show the patterns
    (`crates/topcoat-runtime/macro/tests/{shard,procedure,page_rerun}.rs`). Shard requests
    need the `X-Topcoat-Identity` from the inline marker and surrogate JSON; page reruns
    need `X-Topcoat-Runtime: true`. This is fast and covers server logic/validation.
  - **curl** smoke checks: HTML markers/attributes, assets (`/_topcoat/assets/...`), origin
    policy, WS handshake, SSE (`curl -N`), form PRG (303+Location). Verified extensively
    here.
  - **Playwright** for actual browser behavior: hydration, signals, shard/procedure
    networks, morph preservation, custom elements/shadow DOM, pan/zoom, WS/SSE, navigation,
    prefetch, forms, no-JS fallback. This is the only layer that caught the raw-JS-string
    bug, the MutationObserver characterData gap, and the proxy WS 403.

### 12.2 Playwright specifics we needed

- **Shadow DOM**: Playwright CSS locators pierce open shadow roots by default; e.g.
  `page.locator('#graph-root g.node[data-node-id="api-1"]').click()` worked. For reading
  custom-element state, `page.evaluate(() => document.querySelector('#graph-root').shadowRoot...)`
  is straightforward.
- **WebSocket frames**: in Playwright 1.66, `page.on("websocket", ws => ws.on("framereceived", f => ...))`
  delivers objects `{ payload: "<text>" }` (not strings/Buffers) in the environment we
  tested — handle `f.payload`. Verified first server frame was
  `{"run":1,"frame":{"t":"snapshot","html":"..."}}` and browser→server messages were
  `{"run":1,"method":"POST","path":"/feed",...}`.
- **WS handshake inspection**: proxy logs captured `Origin`, `Host`, and absence of
  `Sec-Fetch-Site` on the upgrade. Playwright itself doesn't expose upgrade request
  headers; a tiny Node reverse proxy is the easiest way to inspect/forward them.
- **Streaming HTML**: `page.goto(url, { waitUntil: "commit" })` + waiting for the first
  status element lets you observe the `loading…` state before the server finishes; with
  `domcontentloaded` you may already see the final state. `curl -N` is best for inspecting
  raw HTML swap envelopes/NDJSON frames.
- **Avoid state bleed**: each `browser.newPage()` in our scripts got a fresh cookie jar;
  server-side in-memory state (form submissions, feed items) persists across pages and
  tests — restart the server or make assertions relative.
- **Boot counter pattern**: `sessionStorage` boot counter (`window.__ncBoot`) is a handy
  oracle for “full reload vs runtime navigation/rerun”: it increments on full load, stays
  constant on runtime navigation, page reruns, shards, and procedures. Verified across
  many tests (reload = +1; SPA nav/rerun = same).
- **No-JS test**: `browser.newContext({ javaScriptEnabled: false })` verified the graph's
  fallback form/list worked; useful for progressive-enhancement regressions.
- **TLS proxy test**: `newContext({ ignoreHTTPSErrors: true })` + self-signed cert; verified
  `wss://...` and runtime navigation over HTTPS.

### 12.3 Suggested test matrix for the NetChronicle frontend

1. Rust unit/in-process: query-param parsing, form validation/PRG locations, proxy error
   mapping, shard/procedure authorization and validation, JSON proxy payload shaping.
2. Curl/browser smoke: pages render with layout/assets/runtime script; `/_topcoat/assets/*`
   200; OriginPolicy matrix; WS handshake & SSE content type; form 303.
3. Playwright e2e:
   - graph: initial render, no-JS fallback, pan/zoom, node select → detail, mode/time
     change → API + URL, debounced filter, shared URL reload;
   - forms: GET filters, POST → 303 → GET, invalid input, delete/run actions, reload safety;
   - dashboard: suspense loading, SSE/poll updates, upstream error state;
   - history/metrics: path params + query windows, chart/table rendering, empty/error states;
   - write: valid/invalid JSON, error envelope display, large payload limit;
   - jobs: run now PRG, status refresh;
   - navigation: shared layout signal, page-local reset, prefetch Never/Intent, script
     fallback (if any page-specific script remains);
   - proxy test: at least one e2e run through the intended deployment proxy (or a local
     proxy) to catch the WS/`Host`/`Sec-Fetch-Site` failure mode;
   - accessibility/no-JS: fallback forms, labels, `element_id` stability.

---

## 13. Unverified / caveats

Explicitly **not** exercised in this research (do not rely on them without a quick probe):

- `topcoat dev` / `topcoat new` / `topcoat asset bundle` CLI workflows and hot reload
  (`dev::script()` live refresh, rebuild behavior). We verified the underlying asset
  bundler API, manifest format, and `dev::script()` source behavior only.
- `PrefetchMode::Viewport` (IntersectionObserver path); only `Intent` and `Never` were
  browser-tested.
- `RuntimeLayer::max_runs_per_connection` 429 behavior.
- `connected(cx)` reconnect body restart with cursor state (retries observed; restart
  semantics from source/docs).
- `live!` inside a shard (source tests only), concurrent `emit!` ordering, and
  `error_boundary`.
- `#[shard]` `Signal<T>` untracked reads (`get_untracked`); we tested tracked reads.
- SSE `Last-Event-ID` resume and keep-alive behavior under long idle; our SSE probe had no
  resume implementation.
- `rewrite` POST→GET with context; only 303 PRG was tested.
- Module routing (`module_router!`) with runtime; our probe used `Router::builder().discover()`.
  The examples use `module_router!()` with the same builder calls.
- `#[page(POST)]`, `not_found!`, route context/metadata/l10n, `Form` with array/complex
  fields, `Multipart`, `BodyLimit` actual 2 MiB overflow behavior.
- `href!().fragment`, `.is_current`, `.absolute`, dynamic href targets in lists.
- `#[key]` state identity in loops with stateful components (compile-only in probe; docs).
- Custom element surviving a **full page rerun** (we verified shard morph and the morph
  source is shared; page reruns use the same morph/hydrate path, plus `attributeChangedCallback`
  behavior verified on `data-label` in shards).
- `dangerous_disable` applied specifically to WebSocket handshakes (we verified route-level
  disable on POSTs and router-wide `trust_origins` on WS).
- TLS proxy with **Host rewrite** + `trust_origins` (we verified HTTP+rewrite+trust and
  TLS+Host-preserved separately; combining them should work but was not run).
- Large-payload behavior for `data-*` attributes vs JSON script/API (no hard limit tested;
  keep initial payloads modest and fetch larger graphs).
- `topcoat` own `websocket` feature disabled while using runtime WS: examples/live and
  the feature graph indicate default features suffice, but our scratch app enabled
  `websocket` alongside `sse`. (Runtime WS worked; if you want zero doubt, keep default
  features and test without it.)
- Cross-origin Vite/dev-server proxy setups; we tested reverse proxies same-origin only.
- NetChronicle API itself: CORS headers, auth, exact error envelopes/edge cases, and
  upstream latency/rate limits (see `docs/api.md` and `docs/testing.md`). The frontend
  proxy should map the documented error envelope and handle 503/`unavailable` and
  `truncated` results.

---

## 14. Probe inventory & source references

Scratch app: `/tmp/topcoat-probe-runtime/`

| File | Purpose |
|---|---|
| `src/main.rs` | Router wiring, layer order, OriginPolicy probe routes, layout, shared signal |
| `src/lab.rs` | Signals, expressions, raw!/JS strings, bindings, shard, debounced shard, suspense, procedures, records |
| `src/graph.rs` | Graph page, JSON API, selection shard, custom element mount, URL params |
| `src/feed.rs` | `live!`+connected WS page, SSE route/page, HTTP streaming page, feed procedures |
| `src/forms.rs` | GET filters, `query_params`, POST PRG, validation redirect, delete |
| `src/nav.rs` | Runtime links, prefetch modes, link_attrs, query link, page-specific script fallback |
| `src/cookie.rs` | CookieLayer + app layer ordering, page rerun and shard layer observations |
| `src/widgets.js` | `nc-graph` custom element (SVG, pan/zoom, fetch, URL sync, selection), `nc-ping`, debounce bridge, marker observer |
| `src/feed.js` | `nc-sse-feed` custom element + EventSource |
| `src/extra.js` | Page-specific script on `/nav/c` |
| `src/app.css` | Probe styles |
| `src/bin/expr_probe.rs`, `raw_probe.rs`, `json_probe.rs` | Compile/render probes |
| `browser-test/*.mjs` | Playwright scripts (lab, graph, nav, forms, feed, cookie, suspense, proxy, TLS, expression/event probes) |
| `helper/` | Standalone `topcoat_asset::Bundler` helper (equivalent to `topcoat asset bundle`) |
| `proxy.mjs`, `tls-proxy.mjs` | Host-preserving / Host-rewriting HTTP & HTTPS proxies used for §2.4 |

Evidence logs: `/tmp/topcoat-research-runtime/evidence/` (Playwright outputs, expression
compile matrices).

Topcoat v0.12.1 references (clone at `/tmp/topcoat-v0.12.1`):

- Runtime docs: `docs/runtime.md`, `docs/runtime/{expr,link,procedure,record,shard}.md`,
  `docs/view/live.md`, `docs/router/{content,error,query_params,href}.md`,
  `docs/asset.md`, `docs/router.md` (§Cross-origin requests, §Auto-discovery), `llms.txt`.
- Runtime crate: `crates/topcoat-runtime/src/{lib,layer,layer/rerun,layer/socket,connection,expr,js,signal,procedure,shard,link,event_handler,bind_attribute,arguments}.rs`,
  `crates/topcoat-runtime/grammar/src/expr.rs` and `expr/*.rs`,
  `crates/topcoat-runtime/coherence/known-mismatches.toml`.
- Browser runtime: `crates/topcoat-runtime/browser/src/{runtime.ts,render/{connection,frame,request,unit,page,shard,navigation,prefetch}.ts,dom/{hydrate,event,binding,markers}.ts,surrogate/*.ts,expression/*.ts}`.
- Router/views: `crates/topcoat-router/src/{origin.rs,content/view.rs,content/sse/*,content/websocket/*,href.rs}`, `crates/topcoat/src/{serve.rs,runtime.rs,dev.rs}`.
- Examples/demos: `examples/{runtime,live,sse,websocket,toasty-todo,path-query-params}`, `demos/admin` (shards, suspense, server SVG charts, pagination signals, liveness).
