//! Route tree, root HTML layout, assets and shared security headers.
//!
//! `module_router!()` is called in this module, so this module maps to `/` and
//! every child module contributes one kebab-cased URL segment (groups prefixed
//! with `_` add no segment). The console shell and its pages live under
//! `_console`; `theme` is a small POST endpoint.

mod _console;
mod theme;

use topcoat::{
    Result,
    asset::{Asset, AssetBundle, RouterBuilderAssetExt, asset},
    context::{Cx, try_context},
    cookie::CookieLayer,
    router::{
        Body, HeaderName, HeaderValue, LayerFn, LayerFuture, Next, Path, Router,
        RouterBuilderDiscoverExt, Slot, StatusCode, error::NotFoundError, header, layout,
        module_router, response::response_headers,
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
    router_with(state, load_bundle())
}

/// Builds the router with an explicit state and asset bundle (used by tests).
pub fn router_with(state: ConsoleState, assets: AssetBundle) -> Router {
    module_router!()
        // Registers runtime shards/procedures and explicit-path handlers.
        .discover()
        .assets(assets)
        // Shared application state: read with context::<ConsoleState>(cx).
        .with(state)
        // Cookie jar for the theme preference.
        .layer(CookieLayer::new())
        .layer(LayerFn::new(None::<&'static Path>, security_headers))
        .build()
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
