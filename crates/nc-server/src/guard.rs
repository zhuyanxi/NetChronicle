//! The outer HTTP request pipeline.
//!
//! One `from_fn_with_state` middleware wraps the whole router (including the
//! fallback and Swagger UI) and applies, in order:
//!
//! 1. a fresh `x-request-id`, a timer and the in-flight gauge;
//! 2. CORS: allowed origins get `Access-Control-Allow-Origin`; a preflight
//!    `OPTIONS` with `Access-Control-Request-Method` returns 204 before auth,
//!    rate limiting, concurrency or timeout; a disallowed `Origin` is a 403
//!    `cors_origin_denied` (also for preflight);
//! 3. per-IP token-bucket rate limiting (health probes exempt) -> 429
//!    `rate_limited` with `Retry-After`;
//! 4. a bounded in-flight semaphore (health probes exempt) -> 503 `overloaded`
//!    with `Retry-After: 1`;
//! 5. optional bearer authentication for `/v1/*` (except the three health
//!    probes) and `/metrics` -> 401 `unauthorized` / `invalid_token` with a
//!    `WWW-Authenticate: Bearer` challenge;
//! 6. the request timeout around the downstream handler -> 408
//!    `request_timeout`.
//!
//! Every response (including early errors, preflight and timeouts) gets the
//! `x-request-id` echoed, `x-content-type-options: nosniff`, the applicable
//! CORS/rate-limit headers, one structured access-log line and runtime metric
//! updates. Authorization headers and the configured token are never logged.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, MatchedPath, Request, State};
use axum::http::header;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use tokio::sync::OwnedSemaphorePermit;

use crate::config::normalize_origin;
use crate::state::AppState;

/// Header carrying the per-request correlation id.
pub const REQUEST_ID_HEADER: &str = "x-request-id";
const CORS_ALLOW_METHODS: &str = "GET, POST, OPTIONS";
const CORS_ALLOW_HEADERS: &str = "authorization, content-type, accept";
const CORS_MAX_AGE: &str = "600";

struct RequestInfo {
    request_id: String,
    method: Method,
    path: String,
    route: String,
    peer: String,
    origin: Option<HeaderValue>,
    is_health_limit_exempt: bool,
}

/// Response headers decided by the pipeline and applied uniformly at the end.
#[derive(Default)]
struct AppliedHeaders {
    cors_configured: bool,
    allow_origin: Option<HeaderValue>,
    rate_limit: Option<(u32, u32)>,
}

/// The outer middleware entry point.
pub async fn guard(State(st): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let started = Instant::now();
    let request_id = new_request_id();
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let route = route_label(
        req.extensions()
            .get::<MatchedPath>()
            .map(MatchedPath::as_str),
    );
    let peer = peer_key(&req);
    let origin = req.headers().get(header::ORIGIN).cloned();
    let is_health_limit_exempt = is_health_probe(&method, &path);
    let info = RequestInfo {
        request_id,
        method,
        path,
        route,
        peer,
        origin,
        is_health_limit_exempt,
    };

    let in_flight = st.observe.metrics().request_started();
    let mut applied = AppliedHeaders::default();
    let response = dispatch(&st, req, next, &info, &mut applied).await;
    let elapsed = started.elapsed();
    let status = response.status();
    let mut response = response;
    apply_common_headers(response.headers_mut(), &info, &applied);

    st.observe
        .metrics()
        .record_http(info.method.as_str(), &info.route, status.as_u16(), elapsed);

    tracing::info!(
        request_id = %info.request_id,
        method = %info.method,
        path = %info.path,
        route = %info.route,
        status = status.as_u16(),
        duration_ms = elapsed.as_secs_f64() * 1000.0,
        peer = %info.peer,
        "http request"
    );

    drop(in_flight);
    response
}

async fn dispatch(
    st: &Arc<AppState>,
    req: Request,
    next: Next,
    info: &RequestInfo,
    applied: &mut AppliedHeaders,
) -> Response {
    let cfg = st.config.as_ref();

    // 2. CORS. Configured, but no Origin header: continue and only emit
    // `Vary: Origin` on the response.
    if !cfg.cors_origins.is_empty() {
        applied.cors_configured = true;
        if let Some(origin) = &info.origin {
            match allowed_origin(&cfg.cors_origins, origin) {
                Some(allow) => {
                    applied.allow_origin = Some(allow);
                    let preflight = info.method == Method::OPTIONS
                        && req
                            .headers()
                            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
                    if preflight {
                        return preflight_response();
                    }
                }
                None => {
                    return json_error(
                        StatusCode::FORBIDDEN,
                        "cors_origin_denied",
                        "origin is not allowed by NC_CORS_ORIGINS",
                    );
                }
            }
        }
    }

    // 3. Rate limit (health probes are exempt but still counted and logged).
    if !info.is_health_limit_exempt && cfg.rate_limit_rps > 0 {
        let decision = st.observe.rate_limit(&info.peer);
        applied.rate_limit = Some((cfg.rate_limit_rps, decision.remaining));
        if !decision.allowed {
            let mut response = json_error(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "rate limit exceeded; retry later",
            );
            insert_number_header(
                response.headers_mut(),
                "retry-after",
                decision.retry_after_secs.max(1),
            );
            return response;
        }
    }

    // 4. Concurrency cap. The permit is held until the response (or timeout)
    // is produced.
    let mut permit: Option<OwnedSemaphorePermit> = None;
    if !info.is_health_limit_exempt && cfg.max_in_flight > 0 {
        match st.observe.try_acquire_permit() {
            Some(acquired) => permit = Some(acquired),
            None => {
                let mut response = json_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "overloaded",
                    "too many concurrent requests; retry later",
                );
                insert_number_header(response.headers_mut(), "retry-after", 1);
                return response;
            }
        }
    }

    // 5. Bearer auth for /v1/* (except health) and /metrics. Swagger UI and
    // the OpenAPI document stay public.
    if let Some(expected) = cfg.api_token.as_deref() {
        if is_protected_path(&info.path) {
            if let Some(failure) = bearer_failure(req.headers(), expected) {
                let (code, message, challenge) = match failure {
                    BearerFailure::Missing => (
                        "unauthorized",
                        "bearer token required",
                        "Bearer realm=\"netchronicle\"",
                    ),
                    BearerFailure::Invalid => (
                        "invalid_token",
                        "invalid bearer token",
                        "Bearer realm=\"netchronicle\", error=\"invalid_token\"",
                    ),
                };
                let mut response = json_error(StatusCode::UNAUTHORIZED, code, message);
                response.headers_mut().insert(
                    header::WWW_AUTHENTICATE,
                    HeaderValue::from_static(challenge),
                );
                return response;
            }
        }
    }

    // 6. Timeout wraps only the downstream handler.
    let response = if cfg.request_timeout_ms > 0 {
        let timeout = Duration::from_millis(cfg.request_timeout_ms);
        match tokio::time::timeout(timeout, next.run(req)).await {
            Ok(response) => response,
            Err(_) => json_error(
                StatusCode::REQUEST_TIMEOUT,
                "request_timeout",
                format!("request exceeded {} ms", cfg.request_timeout_ms),
            ),
        }
    } else {
        next.run(req).await
    };
    drop(permit);
    response
}

fn apply_common_headers(headers: &mut HeaderMap, info: &RequestInfo, applied: &AppliedHeaders) {
    if let Ok(value) = HeaderValue::from_str(&info.request_id) {
        headers.insert(REQUEST_ID_HEADER, value);
    }
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    if applied.cors_configured {
        add_vary_origin(headers);
        if let Some(origin) = &applied.allow_origin {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
        }
    }
    if let Some((limit, remaining)) = applied.rate_limit {
        insert_number_header(headers, "x-ratelimit-limit", u64::from(limit));
        insert_number_header(headers, "x-ratelimit-remaining", u64::from(remaining));
    }
}

fn add_vary_origin(headers: &mut HeaderMap) {
    let already = headers.get_all(header::VARY).iter().any(|value| {
        value
            .to_str()
            .map(|text| {
                text.split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("origin"))
            })
            .unwrap_or(false)
    });
    if !already {
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
    }
}

fn insert_number_header(headers: &mut HeaderMap, name: &'static str, value: u64) {
    if let Ok(value) = HeaderValue::from_str(&value.to_string()) {
        headers.insert(name, value);
    }
}

fn json_error(status: StatusCode, code: &'static str, message: impl Into<String>) -> Response {
    let body = Json(json!({
        "error": {
            "code": code,
            "message": message.into(),
        }
    }));
    (status, body).into_response()
}

fn preflight_response() -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static(CORS_ALLOW_METHODS),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(CORS_ALLOW_HEADERS),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static(CORS_MAX_AGE),
    );
    response
}

/// Returns the `Access-Control-Allow-Origin` value when `origin_header` is
/// allowed, otherwise `None`.
///
/// A configured `*` allows any origin and is sent as `*`; otherwise the exact
/// request `Origin` value is echoed after normalizing both sides for matching.
fn allowed_origin(configured: &[String], origin_header: &HeaderValue) -> Option<HeaderValue> {
    if configured.iter().any(|origin| origin == "*") {
        return Some(HeaderValue::from_static("*"));
    }
    let requested = normalize_origin(origin_header.to_str().ok()?).ok()?;
    let allowed = configured.iter().any(|origin| {
        normalize_origin(origin)
            .map(|candidate| candidate == requested)
            .unwrap_or(false)
    });
    if allowed {
        Some(origin_header.clone())
    } else {
        None
    }
}

fn is_health_path(path: &str) -> bool {
    matches!(path, "/v1/health" | "/v1/health/live" | "/v1/health/ready")
}

fn is_health_probe(method: &Method, path: &str) -> bool {
    *method == Method::GET && is_health_path(path)
}

/// Auth-protected paths: all of `/v1/*` except the health probes, plus
/// `/metrics`. Swagger UI, the OpenAPI document and any non-API path are not
/// protected here.
fn is_protected_path(path: &str) -> bool {
    path == "/metrics" || (path.starts_with("/v1/") && !is_health_path(path))
}

fn route_label(matched: Option<&str>) -> String {
    match matched {
        Some(route) if route.starts_with("/tenants/") => route[9..]
            .find('/')
            .map(|offset| route[9 + offset..].to_owned())
            .unwrap_or_else(|| "unmatched".to_owned()),
        Some(route) if !route.is_empty() => route.to_string(),
        _ => "unmatched".to_string(),
    }
}

fn peer_key(req: &Request) -> String {
    req.extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

fn new_request_id() -> String {
    use rand::RngCore;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    let mut id = String::with_capacity(32);
    for byte in bytes {
        id.push(HEX[usize::from(byte >> 4)] as char);
        id.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    id
}

enum BearerFailure {
    Missing,
    Invalid,
}

/// Validates `Authorization: Bearer <token>` without logging or echoing it.
fn bearer_failure(headers: &HeaderMap, expected: &str) -> Option<BearerFailure> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some(value) = values.next() else {
        return Some(BearerFailure::Missing);
    };
    if values.next().is_some() {
        return Some(BearerFailure::Invalid);
    }
    match bearer_candidate(value.as_bytes()) {
        Some(candidate) if constant_time_eq(candidate, expected.as_bytes()) => None,
        _ => Some(BearerFailure::Invalid),
    }
}

/// Extracts the credential from `[Bb]earer <token>` (scheme case-insensitive).
fn bearer_candidate(mut value: &[u8]) -> Option<&[u8]> {
    value = trim_ascii_whitespace(value);
    let separator = value
        .iter()
        .position(|byte| *byte == b' ' || *byte == b'\t')?;
    let (scheme, rest) = value.split_at(separator);
    if !scheme.eq_ignore_ascii_case(b"bearer") {
        return None;
    }
    let candidate = trim_ascii_whitespace(rest);
    if candidate.is_empty() {
        return None;
    }
    Some(candidate)
}

fn trim_ascii_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some((first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = bytes.split_last() {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

/// Byte equality that does not short-circuit on the first mismatch.
///
/// The length check is unavoidable; the comparison loop always touches every
/// byte so a mismatch position cannot be timed. Tokens are at most 4096 bytes.
pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left_byte, right_byte) in left.iter().zip(right.iter()) {
        diff |= left_byte ^ right_byte;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use axum::Router;
    use http_body_util::BodyExt;
    use serde_json::Value;
    use tower::ServiceExt;

    use crate::config::ServerConfig;

    fn state_with(configure: impl FnOnce(&mut ServerConfig)) -> (tempfile::TempDir, Arc<AppState>) {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = ServerConfig {
            data_dir: dir.path().join("data"),
            workers: false,
            ..ServerConfig::default()
        };
        configure(&mut cfg);
        let state = AppState::open(cfg).unwrap();
        (dir, state)
    }

    fn slow_router(state: Arc<AppState>, delay_ms: u64) -> Router {
        Router::new()
            .route(
                "/slow",
                get(move || async move {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    "slow-ok"
                }),
            )
            .route("/v1/health", get(|| async { "health-ok" }))
            .layer(axum::middleware::from_fn_with_state(state, guard))
    }

    async fn body_text(response: Response) -> String {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    #[test]
    fn request_ids_are_fresh_32_char_lowercase_hex() {
        let first = new_request_id();
        let second = new_request_id();
        assert_eq!(first.len(), 32);
        assert_eq!(second.len(), 32);
        assert_ne!(first, second);
        assert!(first
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
    }

    #[test]
    fn constant_time_comparison_matches_only_identical_tokens() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"secret!"));
        assert!(!constant_time_eq(b"", b"x"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn bearer_header_parsing_covers_scheme_and_token_failures() {
        let mut headers = HeaderMap::new();
        assert!(matches!(
            bearer_failure(&headers, "s3cret"),
            Some(BearerFailure::Missing)
        ));

        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("s3cret"));
        assert!(matches!(
            bearer_failure(&headers, "s3cret"),
            Some(BearerFailure::Invalid)
        ));

        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Basic s3cret"),
        );
        assert!(matches!(
            bearer_failure(&headers, "s3cret"),
            Some(BearerFailure::Invalid)
        ));

        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer wrong"),
        );
        assert!(matches!(
            bearer_failure(&headers, "s3cret"),
            Some(BearerFailure::Invalid)
        ));

        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer   s3cret"),
        );
        assert!(bearer_failure(&headers, "s3cret").is_none());
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer s3cret"),
        );
        assert!(bearer_failure(&headers, "s3cret").is_none());
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer "));
        assert!(matches!(
            bearer_failure(&headers, "s3cret"),
            Some(BearerFailure::Invalid)
        ));

        // Duplicate Authorization headers are never accepted.
        let mut duplicate = HeaderMap::new();
        duplicate.append(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer s3cret"),
        );
        duplicate.append(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer s3cret"),
        );
        assert!(matches!(
            bearer_failure(&duplicate, "s3cret"),
            Some(BearerFailure::Invalid)
        ));
    }

    #[test]
    fn path_classification_protects_api_and_metrics_only() {
        assert!(is_protected_path("/v1/stats"));
        assert!(is_protected_path("/v1/jobs/metrics.flush/run"));
        assert!(is_protected_path("/metrics"));
        assert!(!is_protected_path("/v1/health"));
        assert!(!is_protected_path("/v1/health/live"));
        assert!(!is_protected_path("/v1/health/ready"));
        assert!(!is_protected_path("/swagger/"));
        assert!(!is_protected_path("/api-doc/openapi.json"));
        assert!(!is_protected_path("/v1"));
        assert!(!is_protected_path("/other"));

        assert!(is_health_probe(&Method::GET, "/v1/health"));
        assert!(is_health_probe(&Method::GET, "/v1/health/live"));
        assert!(is_health_probe(&Method::GET, "/v1/health/ready"));
        assert!(!is_health_probe(&Method::POST, "/v1/health"));
        assert!(!is_health_probe(&Method::GET, "/v1/health/deep"));
    }

    #[test]
    fn route_only_matched_route_templates_are_used() {
        assert_eq!(route_label(Some("/v1/graph/as-of")), "/v1/graph/as-of");
        assert_eq!(route_label(None), "unmatched");
        assert_eq!(route_label(Some("")), "unmatched");
    }

    #[tokio::test]
    async fn timeout_returns_408_envelope_and_releases_the_slot() {
        let (_d, state) = state_with(|cfg| {
            cfg.request_timeout_ms = 50;
            cfg.max_in_flight = 1;
        });
        let app = slow_router(state, 500);

        let request = || Request::builder().uri("/slow").body(Body::empty()).unwrap();
        let first = app.clone().oneshot(request()).await.unwrap();
        assert_eq!(first.status(), StatusCode::REQUEST_TIMEOUT);
        assert_eq!(first.headers()["x-request-id"].to_str().unwrap().len(), 32);
        let text = body_text(first).await;
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["error"]["code"], "request_timeout");
        assert_eq!(value["error"]["message"], "request exceeded 50 ms");

        // The concurrency permit was released when the timeout fired: a second
        // request times out again instead of being rejected as overloaded.
        let second = app.clone().oneshot(request()).await.unwrap();
        assert_eq!(second.status(), StatusCode::REQUEST_TIMEOUT);
    }

    #[tokio::test]
    async fn timeout_disabled_lets_the_slow_handler_finish() {
        let (_d, state) = state_with(|cfg| cfg.request_timeout_ms = 0);
        let app = slow_router(state, 20);
        let response = app
            .oneshot(Request::builder().uri("/slow").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_text(response).await, "slow-ok");
    }

    #[tokio::test]
    async fn concurrency_cap_returns_503_overloaded_with_retry_after() {
        let (_d, state) = state_with(|cfg| {
            cfg.max_in_flight = 1;
            cfg.request_timeout_ms = 0;
        });
        let app = slow_router(state, 150);
        let request = || Request::builder().uri("/slow").body(Body::empty()).unwrap();

        let first = app.clone().oneshot(request());
        let second = app.clone().oneshot(request());
        let (first, second) = tokio::join!(first, second);
        let first = first.unwrap();
        let second = second.unwrap();
        let (ok, overloaded) = if first.status() == StatusCode::OK {
            (first, second)
        } else {
            (second, first)
        };
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(overloaded.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(overloaded.headers()["retry-after"], "1");
        assert_eq!(
            overloaded.headers()["x-request-id"].to_str().unwrap().len(),
            32
        );
        let value: Value = serde_json::from_str(&body_text(overloaded).await).unwrap();
        assert_eq!(value["error"]["code"], "overloaded");
        assert_eq!(
            value["error"]["message"],
            "too many concurrent requests; retry later"
        );

        // The permit is released after the slow request completes.
        let third = app.clone().oneshot(request()).await.unwrap();
        assert_eq!(third.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn health_probe_bypasses_concurrency_cap() {
        let (_d, state) = state_with(|cfg| {
            cfg.max_in_flight = 1;
            cfg.request_timeout_ms = 0;
        });
        let app = slow_router(state, 150);
        let slow = app
            .clone()
            .oneshot(Request::builder().uri("/slow").body(Body::empty()).unwrap());
        let health = app.clone().oneshot(
            Request::builder()
                .uri("/v1/health")
                .body(Body::empty())
                .unwrap(),
        );
        let (slow, health) = tokio::join!(slow, health);
        assert_eq!(slow.unwrap().status(), StatusCode::OK);
        let health = health.unwrap();
        assert_eq!(health.status(), StatusCode::OK);
        assert_eq!(body_text(health).await, "health-ok");
    }
}
