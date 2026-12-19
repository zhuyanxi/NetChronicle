//! Route tree, root HTML layout, assets and shared security headers.
//!
//! `module_router!()` is called in this module, so this module maps to `/` and
//! every child module contributes one kebab-cased URL segment (groups prefixed
//! with `_` add no segment). The console shell and its pages live under
//! `_console`; `theme` is a small POST endpoint.
//!
//! State-changing console requests (POST/PUT/PATCH/DELETE) pass a CSRF/origin
//! guard layer before any handler runs: a present `Origin` must match the
//! request `Host` (or an entry in `NC_CONSOLE_ALLOWED_ORIGINS`), and
//! `Sec-Fetch-Site: cross-site` is always refused with 403. Same-origin
//! browser forms and header-less HTTP clients (curl, tests) pass unchanged.

mod _console;
mod theme;

use topcoat::{
    Result,
    asset::{Asset, AssetBundle, RouterBuilderAssetExt, asset},
    context::{Cx, try_context},
    cookie::CookieLayer,
    router::{
        Body, HeaderName, HeaderValue, Layer, LayerFn, LayerFuture, Method, Next, OriginPolicy,
        Path, Router, RouterBuilderDiscoverExt, Slot, StatusCode, error::NotFoundError, header,
        layout, module_router, request, response::Response, response::response_headers,
    },
    view::{View, error_boundary, view},
};

use crate::client::ConsoleState;
use crate::components::not_found_page;
use crate::ui::PageMeta;

/// Application stylesheet (design tokens, shell, components).
pub const APP_CSS: Asset = asset!("public/app.css");
/// Small monogram favicon.
pub const FAVICON: Asset = asset!("public/favicon.svg");
/// Progressive-enhancement script: graph pan/zoom, chart readout, dialogs,
/// form state, copy buttons and live-feed polling.
pub const APP_JS: Asset = asset!("public/app.js");

/// Builds the router against the environment's backend URL and the asset
/// bundle next to the executable.
pub fn router(state: ConsoleState) -> Router {
    router_with_policy(state, load_bundle(), CsrfPolicy::from_env())
}

/// Builds the router with an explicit state and asset bundle (used by tests).
pub fn router_with(state: ConsoleState, assets: AssetBundle) -> Router {
    router_with_policy(state, assets, CsrfPolicy::from_env())
}

/// Builds the router with an explicit state, asset bundle and CSRF/origin
/// policy (used by integration tests for allowed-origin cases).
pub fn router_with_policy(state: ConsoleState, assets: AssetBundle, csrf: CsrfPolicy) -> Router {
    module_router!()
        // Registers runtime shards/procedures and explicit-path handlers.
        .discover()
        .assets(assets)
        // Shared application state: read with context::<ConsoleState>(cx).
        .with(state)
        // The console applies its own origin guard below (which also honours
        // NC_CONSOLE_ALLOWED_ORIGINS); turn off the framework default so the
        // semantics and the 403 page live in one place.
        .with(OriginPolicy::dangerous_disable())
        // Cookie jar for the theme preference.
        .layer(CookieLayer::new())
        .layer(crate::oidc::SessionLayer)
        .layer(CsrfGuard { policy: csrf })
        // Registered last, so it wraps the guard and attaches the shared
        // security headers to guard rejections too.
        .layer(LayerFn::new(None::<&'static Path>, security_headers))
        .build()
}

/// Origins allowed to submit state-changing console forms in addition to the
/// request's own Host. Loaded from `NC_CONSOLE_ALLOWED_ORIGINS` (comma
/// separated, optional). Entries may be full origins
/// (`https://console.example.com`) or bare authorities (`console.example.com:8443`).
#[derive(Debug, Clone, Default)]
pub struct CsrfPolicy {
    allowed_origins: Vec<String>,
}

impl CsrfPolicy {
    pub fn new<I, S>(allowed_origins: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut origins: Vec<String> = allowed_origins
            .into_iter()
            .map(Into::into)
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty())
            .collect();
        origins.sort();
        origins.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
        Self {
            allowed_origins: origins,
        }
    }

    /// Parses `NC_CONSOLE_ALLOWED_ORIGINS`. Empty/unset means same-host only.
    pub fn from_env() -> Self {
        match std::env::var("NC_CONSOLE_ALLOWED_ORIGINS") {
            Ok(raw) => Self::new(raw.split(',')),
            Err(_) => Self::default(),
        }
    }

    pub fn allowed_origins(&self) -> &[String] {
        &self.allowed_origins
    }

    /// True when `origin` matches the request Host (same-origin) or an
    /// explicitly allowed origin. `null` and malformed origins are refused.
    pub fn accepts(&self, origin: &str, host: Option<&str>) -> bool {
        let origin = origin.trim();
        if origin.is_empty() || origin.eq_ignore_ascii_case("null") {
            return false;
        }
        if self.allowed_origins.iter().any(|allowed| {
            if allowed.contains("://") {
                origin.trim_end_matches('/').eq_ignore_ascii_case(allowed)
            } else {
                reqwest::Url::parse(origin)
                    .ok()
                    .is_some_and(|url| origin_authority(&url).eq_ignore_ascii_case(allowed))
            }
        }) {
            return true;
        }
        host.is_some_and(|host| origin_matches_host(origin, host))
    }
}

/// The configured state-changing-request guard. `Origin` is compared against
/// the request Host (plus the optional allow-list); `Sec-Fetch-Site:
/// cross-site` is always refused. Requests with neither header pass (curl,
/// tests, non-browser clients).
struct CsrfGuard {
    policy: CsrfPolicy,
}

impl Layer for CsrfGuard {
    fn path(&self) -> Option<&Path> {
        None
    }

    fn handle<'a>(&'a self, cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        Box::pin(async move {
            if let Some(reason) = csrf_rejection(&self.policy, cx) {
                return Ok(csrf_forbidden_response(reason));
            }
            next.run(cx, body).await
        })
    }
}

/// Returns a short rejection reason for a cross-origin/cross-site state-changing
/// request, or `None` when the request may proceed.
fn csrf_rejection(policy: &CsrfPolicy, cx: &Cx) -> Option<&'static str> {
    let state_changing = matches!(
        request::method(cx),
        &Method::POST | &Method::PUT | &Method::PATCH | &Method::DELETE
    );
    if !state_changing {
        return None;
    }
    let headers = request::headers(cx);
    if headers
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .is_some_and(|value| value.eq_ignore_ascii_case("cross-site"))
    {
        return Some("Sec-Fetch-Site: cross-site");
    }
    if let Some(origin) = headers.get("origin") {
        let host = headers
            .get("host")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
            .or_else(|| {
                request::uri(cx)
                    .authority()
                    .map(|value| value.as_str().to_string())
            });
        let origin = origin.to_str().unwrap_or("");
        if !policy.accepts(origin, host.as_deref()) {
            return Some("Origin does not match the console host");
        }
    }
    None
}

fn csrf_forbidden_response(reason: &str) -> Response {
    let body = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>403 · Request blocked · NetChronicle Console</title>\n</head>\n<body>\n<main>\n\
         <h1>Request blocked</h1>\n\
         <p>The console refused this state-changing request: {reason}. No state was changed.</p>\n\
         <p>Browser forms must come from the same host as the console. If the console runs behind \
         a reverse proxy that changes Host/Origin, add the browser origin to \
         NC_CONSOLE_ALLOWED_ORIGINS and restart the console.</p>\n\
         <p><a href=\"/\">Return to the console</a></p>\n</main>\n</body>\n</html>\n"
    );
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::FORBIDDEN;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn origin_authority(url: &reqwest::Url) -> String {
    match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_string(),
        (None, _) => String::new(),
    }
}

fn strip_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host)
}

/// Splits a `Host` header authority into a bracket-stripped hostname and an
/// effective port (using the Origin scheme's default when the header omits it).
fn host_authority_parts(host: &str, scheme: &str) -> (String, Option<u16>) {
    let default_port = if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        80
    };
    let host = host.trim();
    if let Some(rest) = host.strip_prefix('[')
        && let Some((name, after)) = rest.split_once(']')
    {
        let port = after
            .strip_prefix(':')
            .and_then(|port| port.parse::<u16>().ok())
            .or(Some(default_port));
        return (name.to_ascii_lowercase(), port);
    }
    if host.matches(':').count() == 1
        && let Some((name, port)) = host.split_once(':')
        && let Ok(port) = port.parse::<u16>()
    {
        return (name.to_ascii_lowercase(), Some(port));
    }
    (
        strip_brackets(host).to_ascii_lowercase(),
        Some(default_port),
    )
}

/// Same-origin check: scheme/host/effective-port of the Origin must equal the
/// request Host (default ports normalised by the Origin scheme).
fn origin_matches_host(origin: &str, host: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(origin) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(origin_host) = url.host_str() else {
        return false;
    };
    let origin_port = url.port_or_known_default();
    let (host_name, host_port) = host_authority_parts(host, url.scheme());
    strip_brackets(origin_host).eq_ignore_ascii_case(&host_name) && origin_port == host_port
}

/// True for loopback bind hosts: `localhost` (and `*.localhost`), `127.0.0.0/8`
/// and `::1`. Anything else (including `0.0.0.0`, `::`, a LAN IP or hostname)
/// is non-loopback and triggers the startup warning.
pub fn host_is_loopback(host: &str) -> bool {
    let host = host.trim();
    let host = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

/// Loads the Topcoat asset bundle. `TOPCOAT_ASSET_DIR` overrides the default
/// location next to the executable (the bundler writes `assets/` there).
pub fn load_bundle() -> AssetBundle {
    if let Some(dir) = std::env::var_os("TOPCOAT_ASSET_DIR") {
        return AssetBundle::load_dir(&dir).unwrap_or_else(|error| {
            panic!(
                "failed to load the asset bundle from TOPCOAT_ASSET_DIR={}: {error}",
                dir.display()
            )
        });
    }
    AssetBundle::load().unwrap_or_else(|error| {
        panic!(
            "no asset bundle next to the executable ({error}); \
             run `./scripts/bundle.sh` (or `cargo run --bin bundle-assets -- <binary> <out-dir>`) first"
        )
    })
}

/// Adds conservative security headers to every response, including errors and
/// unmatched URLs. `response_headers(cx)` keeps them attached when a handler
/// turns an error into a response.
fn security_headers<'a>(cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
    Box::pin(async move {
        let headers = response_headers(cx);
        headers.append(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        );
        headers.append(
            HeaderName::from_static("x-frame-options"),
            HeaderValue::from_static("DENY"),
        );
        headers.append(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("same-origin"),
        );
        next.run(cx, body).await
    })
}

/// Root document layout. The console shell (`_console`) renders inside `<body>`.
/// A fallback error boundary turns a `NotFoundError` that never reached the
/// shell into a branded 404 and rethrows anything else (which becomes a 500).
#[layout]
async fn root_layout(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    let meta = try_context::<PageMeta>(cx).copied();
    let title = match meta {
        Some(meta) => format!("{} · NetChronicle Console", meta.title),
        None => "NetChronicle Console".to_string(),
    };
    let description = meta
        .map(|meta| meta.tagline)
        .unwrap_or("Operator console for the NetChronicle temporal property graph database.");
    let theme_mode = crate::theme::current(cx);

    Ok(view! {
        <!DOCTYPE html>
        <html lang="en" data-theme=(theme_mode.attr())>
            <head>
                <meta charset="utf-8">
                <meta name="color-scheme" content="light dark">
                <meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
                <meta name="description" content=(description)>
                <title>(title)</title>
                <link rel="icon" href=(FAVICON) type="image/svg+xml">
                <link rel="stylesheet" href=(APP_CSS)>
                <script src=(APP_JS) defer=""></script>
            </head>
            <body>
                <a class="skip-link" href="#main">"Skip to main content"</a>
                <div id="status-announcer" class="visually-hidden" role="status" aria-live="polite" aria-atomic="true"></div>
                error_boundary(
                    fallback: |error| {
                        if error.downcast_ref::<NotFoundError>().is_none() {
                            return Err(error);
                        }
                        Ok(view! {
                            (StatusCode::NOT_FOUND)
                            ((header::CACHE_CONTROL, HeaderValue::from_static("no-store")))
                            <div class="content">
                                not_found_page()
                            </div>
                        })
                    },
                    (slot)
                )
            </body>
        </html>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csrf_policy_accepts_same_host_and_rejects_cross_origin() {
        let policy = CsrfPolicy::default();
        assert!(policy.accepts("http://127.0.0.1:3000", Some("127.0.0.1:3000")));
        assert!(policy.accepts("http://localhost:3000", Some("localhost:3000")));
        assert!(policy.accepts("http://example.com:80", Some("example.com")));
        assert!(policy.accepts("https://example.com", Some("example.com:443")));
        assert!(policy.accepts("http://[::1]:3000", Some("[::1]:3000")));
        assert!(!policy.accepts("https://evil.example", Some("127.0.0.1:3000")));
        assert!(!policy.accepts("http://127.0.0.1:4000", Some("127.0.0.1:3000")));
        assert!(!policy.accepts("null", Some("127.0.0.1:3000")));
        assert!(!policy.accepts("not an origin", Some("127.0.0.1:3000")));
        assert!(!policy.accepts("http://127.0.0.1:3000", None));
    }

    #[test]
    fn csrf_policy_honours_configured_origins_and_bare_authorities() {
        let policy = CsrfPolicy::new([
            "https://console.example.com/",
            "console.internal:8443",
            "  ",
        ]);
        assert_eq!(
            policy.allowed_origins(),
            ["console.internal:8443", "https://console.example.com"]
        );
        assert!(policy.accepts("https://console.example.com", Some("127.0.0.1:3000")));
        assert!(policy.accepts("https://console.internal:8443", Some("127.0.0.1:3000")));
        assert!(!policy.accepts("https://evil.example", Some("127.0.0.1:3000")));
        assert!(!policy.accepts("https://console.example.com.evil", Some("127.0.0.1:3000")));
    }

    #[test]
    fn host_is_loopback_classifies_bind_addresses() {
        for loopback in [
            "127.0.0.1",
            "127.0.0.2",
            "::1",
            "[::1]",
            "localhost",
            "LOCALHOST",
            "console.localhost",
        ] {
            assert!(host_is_loopback(loopback), "{loopback}");
        }
        for external in [
            "0.0.0.0",
            "::",
            "192.168.1.4",
            "console.example.com",
            "localhost.evil",
            "",
        ] {
            assert!(!host_is_loopback(external), "{external}");
        }
    }
}
