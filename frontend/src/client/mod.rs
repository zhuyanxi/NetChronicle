//! HTTP client for the NetChronicle API.
//!
//! The browser never talks to NetChronicle directly: the console is a
//! server-side BFF. Every page fetches through this client, which can attach
//! an optional bearer token from the console process environment
//! (`NC_API_TOKEN`) to every backend call; the token is never accepted from
//! or rendered to the browser. Connect/request timeouts and the manual-run
//! job wait are configurable through `NC_API_CONNECT_TIMEOUT_MS`,
//! `NC_API_TIMEOUT_MS` and `NC_JOB_WAIT_MS`.

pub mod analysis;
pub mod models;

use std::fmt;
use std::time::Duration;

use reqwest::{Client, Method, Url};
use serde::Serialize;
use serde_json::Value;

use models::*;

/// Default backend URL when `NC_API_URL` is unset.
pub const DEFAULT_API_URL: &str = "http://127.0.0.1:8080";

/// Console → backend environment variables.
pub const ENV_API_URL: &str = "NC_API_URL";
pub const ENV_API_TOKEN: &str = "NC_API_TOKEN";
pub const ENV_API_CONNECT_TIMEOUT_MS: &str = "NC_API_CONNECT_TIMEOUT_MS";
pub const ENV_API_TIMEOUT_MS: &str = "NC_API_TIMEOUT_MS";
pub const ENV_JOB_WAIT_MS: &str = "NC_JOB_WAIT_MS";

/// Default timeouts in milliseconds.
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 3_000;
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 15_000;
pub const DEFAULT_JOB_WAIT_MS: u64 = 5_000;

/// Accepted range for the three millisecond timeout settings.
pub const MIN_TIMEOUT_MS: u64 = 100;
pub const MAX_TIMEOUT_MS: u64 = 600_000;

/// Longest accepted `NC_API_TOKEN` (bytes), matching the backend's validation.
pub const MAX_TOKEN_BYTES: usize = 4096;

/// How a failed backend call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiErrorKind {
    /// The backend answered with an error envelope (`{"error": {...}}`).
    Backend,
    /// The request never got a usable response (connection refused, DNS, ...).
    Transport,
    /// The request exceeded the client's connect or request timeout.
    Timeout,
    /// The backend answered 2xx with a body this client could not decode.
    Decode,
}

/// A failed API call, carrying enough context to render a useful error panel.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub kind: ApiErrorKind,
    pub status: Option<u16>,
    pub code: Option<Box<str>>,
    pub message: String,
    pub method: Box<str>,
    pub path: Box<str>,
    /// Parsed `Retry-After` response header, in seconds.
    pub retry_after: Option<u64>,
    /// `x-request-id` response header, when the backend sent one.
    pub request_id: Option<String>,
}

impl ApiError {
    pub fn is_unreachable(&self) -> bool {
        self.kind == ApiErrorKind::Transport
    }

    /// True for a client-side connect/request timeout and for a backend 408
    /// (`request_timeout`). Note that only the former maps to console 504;
    /// a backend 408 is mirrored as 408.
    pub fn is_timeout(&self) -> bool {
        self.kind == ApiErrorKind::Timeout
            || (self.kind == ApiErrorKind::Backend
                && (self.status == Some(408) || self.code.as_deref() == Some("request_timeout")))
    }

    /// 401/403: backend authentication or authorization refused the call.
    pub fn is_auth(&self) -> bool {
        matches!(self.status, Some(401 | 403))
    }

    /// Transient failures a caller may retry: transport/timeout, 408, 429,
    /// 502/503/504 and an overloaded backend.
    pub fn is_retryable(&self) -> bool {
        self.is_timeout()
            || self.is_unreachable()
            || matches!(self.status, Some(408 | 429 | 502 | 503 | 504))
    }

    pub fn is_not_found(&self) -> bool {
        self.status == Some(404) || self.code.as_deref() == Some("not_found")
    }

    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    /// Short label such as `400 invalid_argument`, `timeout` or `unreachable`.
    pub fn label(&self) -> String {
        match (self.status, self.code.as_deref()) {
            (Some(status), Some(code)) => format!("{status} {code}"),
            (Some(status), None) => status.to_string(),
            (None, Some(code)) => code.to_string(),
            (None, None) if self.kind == ApiErrorKind::Timeout => "timeout".to_string(),
            (None, None) => "unreachable".to_string(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ApiErrorKind::Backend => write!(f, "{} {}", self.label(), self.message),
            ApiErrorKind::Transport | ApiErrorKind::Timeout => {
                write!(f, "{} {}: {}", self.method, self.path, self.message)
            }
            ApiErrorKind::Decode => {
                write!(
                    f,
                    "{} {} returned an unexpected body: {}",
                    self.method, self.path, self.message
                )
            }
        }
    }
}

impl std::error::Error for ApiError {}

fn decode_error(
    method: &str,
    url: &Url,
    status: u16,
    body: &str,
    request_id: Option<String>,
) -> ApiError {
    ApiError {
        kind: ApiErrorKind::Decode,
        status: Some(status),
        code: None,
        message: format!("invalid JSON: {}", truncate_for_error(body)),
        method: method.into(),
        path: url.path().into(),
        retry_after: None,
        request_id,
    }
}

fn truncate_for_error(body: &str) -> String {
    let body = body.trim();
    if body.is_empty() {
        return "(empty body)".to_string();
    }
    let mut out: String = body.chars().take(240).collect();
    if body.chars().count() > 240 {
        out.push('…');
    }
    out
}

/// Encode one path segment (kind, key, ...). Slashes inside entity keys such
/// as `docker://api-7d9` must reach the backend as `%2F`, which the backend's
/// path extractor decodes back to `/`.
pub fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Console → backend client configuration (URL, optional bearer token and
/// the three millisecond timeouts). `Debug` never prints the token.
#[derive(Clone)]
pub struct ApiConfig {
    pub base_url: String,
    pub token: Option<String>,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub job_wait_timeout: Duration,
}

impl fmt::Debug for ApiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiConfig")
            .field("base_url", &self.base_url)
            .field("auth_configured", &self.token.is_some())
            .field("connect_timeout_ms", &self.connect_timeout.as_millis())
            .field("request_timeout_ms", &self.request_timeout.as_millis())
            .field("job_wait_timeout_ms", &self.job_wait_timeout.as_millis())
            .finish()
    }
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_API_URL.to_string(),
            token: None,
            connect_timeout: Duration::from_millis(DEFAULT_CONNECT_TIMEOUT_MS),
            request_timeout: Duration::from_millis(DEFAULT_REQUEST_TIMEOUT_MS),
            job_wait_timeout: Duration::from_millis(DEFAULT_JOB_WAIT_MS),
        }
    }
}

impl ApiConfig {
    /// Reads `NC_API_URL`, `NC_API_TOKEN` and the three timeout variables.
    /// Invalid timeout values warn on stderr and fall back to their defaults;
    /// an invalid or empty token is ignored with a warning that never prints
    /// the value.
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Pure environment loader used by tests: every value comes from `lookup`.
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let base_url = lookup(ENV_API_URL)
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_API_URL.to_string());
        let token = lookup(ENV_API_TOKEN).and_then(|raw| normalize_token(&raw));
        let connect_timeout = timeout_from_lookup(
            &lookup,
            ENV_API_CONNECT_TIMEOUT_MS,
            DEFAULT_CONNECT_TIMEOUT_MS,
        );
        let request_timeout =
            timeout_from_lookup(&lookup, ENV_API_TIMEOUT_MS, DEFAULT_REQUEST_TIMEOUT_MS);
        let job_wait_timeout = timeout_from_lookup(&lookup, ENV_JOB_WAIT_MS, DEFAULT_JOB_WAIT_MS);
        Self {
            base_url,
            token,
            connect_timeout,
            request_timeout,
            job_wait_timeout,
        }
    }
}

fn timeout_from_lookup<F>(lookup: &F, name: &str, default_ms: u64) -> Duration
where
    F: Fn(&str) -> Option<String>,
{
    let Some(raw) = lookup(name) else {
        return Duration::from_millis(default_ms);
    };
    match parse_timeout_ms(&raw) {
        Ok(ms) => Duration::from_millis(ms),
        Err(reason) => {
            eprintln!("warning: {name}={raw:?} {reason}; using default {default_ms} ms");
            Duration::from_millis(default_ms)
        }
    }
}

/// Parses a millisecond timeout in the accepted `100..=600000` range.
pub fn parse_timeout_ms(raw: &str) -> Result<u64, &'static str> {
    let value = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| "is not a positive integer number of milliseconds")?;
    if value < MIN_TIMEOUT_MS {
        return Err("is below the 100 ms minimum");
    }
    if value > MAX_TIMEOUT_MS {
        return Err("is above the 600000 ms maximum");
    }
    Ok(value)
}

/// Validates an optional bearer token. Invalid values are ignored; the value
/// is never printed or returned in the warning.
fn normalize_token(raw: &str) -> Option<String> {
    let token = raw.trim();
    if token.is_empty() {
        return None;
    }
    if token.len() > MAX_TOKEN_BYTES || !token.bytes().all(|byte| (0x21..=0x7E).contains(&byte)) {
        eprintln!(
            "warning: NC_API_TOKEN is invalid (expected 1..=4096 printable ASCII bytes without \
             whitespace or control characters); ignoring it"
        );
        return None;
    }
    Some(token.to_string())
}

/// Parses a `Retry-After` header: integer seconds or an HTTP-date. Returns
/// whole seconds to wait (0 for a date in the past).
fn parse_retry_after(raw: &str) -> Option<u64> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds);
    }
    let when = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    Some((when.timestamp() - chrono::Utc::now().timestamp()).max(0) as u64)
}

struct RawResponse {
    url: Url,
    status: u16,
    headers: reqwest::header::HeaderMap,
    body: Vec<u8>,
    request_id: Option<String>,
}

/// Client-side view of one backend endpoint.
#[derive(Clone)]
pub struct ApiClient {
    base: String,
    http: Client,
    token: Option<String>,
    connect_timeout: Duration,
    request_timeout: Duration,
    job_wait_timeout: Duration,
}

impl fmt::Debug for ApiClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiClient")
            .field("base", &self.base)
            .field("auth_configured", &self.token.is_some())
            .field("connect_timeout_ms", &self.connect_timeout.as_millis())
            .field("request_timeout_ms", &self.request_timeout.as_millis())
            .field("job_wait_timeout_ms", &self.job_wait_timeout.as_millis())
            .finish()
    }
}

impl ApiClient {
    /// Default client: no token, 3 s connect / 15 s request / 5 s job wait.
    /// Kept for existing tests and callers that do not read the environment.
    pub fn new(base: impl Into<String>) -> Self {
        Self::with_config(ApiConfig {
            base_url: base.into(),
            ..ApiConfig::default()
        })
    }

    /// Builds a client from an explicit [`ApiConfig`].
    pub fn with_config(config: ApiConfig) -> Self {
        let base = config.base_url.trim().trim_end_matches('/').to_string();
        let http = Client::builder()
            .connect_timeout(config.connect_timeout)
            .timeout(config.request_timeout)
            .user_agent(concat!("netchronicle-console/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("building HTTP client");
        Self {
            base,
            http,
            token: config.token,
            connect_timeout: config.connect_timeout,
            request_timeout: config.request_timeout,
            job_wait_timeout: config.job_wait_timeout,
        }
    }

    /// Uses `NC_API_URL` (default `http://127.0.0.1:8080`), the optional
    /// `NC_API_TOKEN` and the three timeout variables.
    pub fn from_env() -> Self {
        Self::with_config(ApiConfig::from_env())
    }

    pub fn auth_configured(&self) -> bool {
        self.token.is_some()
    }

    pub fn connect_timeout(&self) -> Duration {
        self.connect_timeout
    }

    pub fn request_timeout(&self) -> Duration {
        self.request_timeout
    }

    /// How long `/jobs` polls a queued manual run before showing the timeout
    /// flash (`NC_JOB_WAIT_MS`, default 5000 ms).
    pub fn job_wait_timeout(&self) -> Duration {
        self.job_wait_timeout
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// URL for the human-facing Swagger UI served by the backend.
    pub fn swagger_url(&self) -> String {
        format!("{}/swagger", self.base)
    }

    /// URL for the backend OpenAPI document.
    pub fn openapi_url(&self) -> String {
        format!("{}/api-doc/openapi.json", self.base)
    }

    fn build_url(&self, path: &str, query: &[(&str, String)]) -> Result<Url, ApiError> {
        let raw = format!("{}{}", self.base, path);
        let mut url = Url::parse(&raw).map_err(|error| ApiError {
            kind: ApiErrorKind::Transport,
            status: None,
            code: None,
            message: format!("invalid backend URL {raw:?}: {error}"),
            method: "".into(),
            path: path.into(),
            retry_after: None,
            request_id: None,
        })?;
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (key, value) in query {
                pairs.append_pair(key, value);
            }
        }
        Ok(url)
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Value, ApiError> {
        let method_name = method.as_str().to_string();
        let raw = self.request(method, path, query, body).await?;
        let text = String::from_utf8_lossy(&raw.body);
        serde_json::from_str::<Value>(&text)
            .map_err(|_| decode_error(&method_name, &raw.url, raw.status, &text, raw.request_id))
    }

    /// Sends one request and returns the body of a successful response as is.
    async fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<RawResponse, ApiError> {
        let url = self.build_url(path, query)?;
        let method_name = method.as_str().to_string();
        let path_name = path.to_string();
        let mut request = self.http.request(method, url.clone());
        if let Ok(token) = crate::oidc::ACCESS_TOKEN.try_with(Clone::clone) {
            request = request.bearer_auth(token);
        } else if let Some(token) = &self.token {
            // Server-side only: the browser never sees this credential.
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request
            .send()
            .await
            .map_err(|error| transport_error(&error, &method_name, &path_name))?;
        let status = response.status();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(parse_retry_after);
        let request_id = response
            .headers()
            .get("x-request-id")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let headers = response.headers().clone();
        let bytes = response.bytes().await.map_err(|error| {
            if error.is_timeout() {
                ApiError {
                    kind: ApiErrorKind::Timeout,
                    status: None,
                    code: None,
                    message: "request timed out while reading the response body".to_string(),
                    method: method_name.clone().into(),
                    path: path_name.clone().into(),
                    retry_after,
                    request_id: request_id.clone(),
                }
            } else {
                ApiError {
                    kind: ApiErrorKind::Transport,
                    status: Some(status.as_u16()),
                    code: None,
                    message: format!("reading response body: {error}"),
                    method: method_name.clone().into(),
                    path: path_name.clone().into(),
                    retry_after,
                    request_id: request_id.clone(),
                }
            }
        })?;
        if status.is_success() {
            Ok(RawResponse {
                url,
                status: status.as_u16(),
                headers,
                body: bytes.to_vec(),
                request_id,
            })
        } else {
            let text = String::from_utf8_lossy(&bytes);
            let envelope = serde_json::from_str::<ErrorEnvelope>(&text).ok();
            match envelope {
                Some(ErrorEnvelope { error }) => Err(ApiError {
                    kind: ApiErrorKind::Backend,
                    status: Some(status.as_u16()),
                    code: Some(error.code.into()),
                    message: error.message,
                    method: method_name.into(),
                    path: path_name.into(),
                    retry_after,
                    request_id,
                }),
                None => Err(ApiError {
                    kind: ApiErrorKind::Backend,
                    status: Some(status.as_u16()),
                    code: None,
                    message: truncate_for_error(&text),
                    method: method_name.into(),
                    path: path_name.into(),
                    retry_after,
                    request_id,
                }),
            }
        }
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, ApiError> {
        self.send(Method::GET, path, query, None).await
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value, ApiError> {
        self.send(Method::POST, path, &[], Some(body)).await
    }

    fn decode<T: serde::de::DeserializeOwned>(
        &self,
        value: Value,
        path: &str,
    ) -> Result<T, ApiError> {
        serde_json::from_value(value).map_err(|error| ApiError {
            kind: ApiErrorKind::Decode,
            status: Some(200),
            code: None,
            message: error.to_string(),
            method: "GET".into(),
            path: path.into(),
            retry_after: None,
            request_id: None,
        })
    }

    // -- operational endpoints ------------------------------------------------

    pub async fn health(&self) -> Result<Health, ApiError> {
        let value = self.get("/v1/health", &[]).await?;
        self.decode(value, "/v1/health")
    }

    pub async fn stats(&self) -> Result<Stats, ApiError> {
        let value = self.get("/v1/stats", &[]).await?;
        self.decode(value, "/v1/stats")
    }

    pub async fn capabilities(&self) -> Result<Capabilities, ApiError> {
        let value = self.get("/v1/capabilities", &[]).await?;
        self.decode(value, "/v1/capabilities")
    }

    pub async fn jobs(&self) -> Result<JobsResponse, ApiError> {
        let value = self.get("/v1/jobs", &[]).await?;
        self.decode(value, "/v1/jobs")
    }

    pub async fn job(&self, name: &str) -> Result<JobDetail, ApiError> {
        let path = format!("/v1/jobs/{}", encode_segment(name));
        let value = self.get(&path, &[]).await?;
        self.decode(value, &path)
    }

    pub async fn run_job(&self, name: &str) -> Result<RunJobResponse, ApiError> {
        let path = format!("/v1/jobs/{}/run", encode_segment(name));
        let value = self.send(Method::POST, &path, &[], None).await?;
        self.decode(value, &path)
    }

    /// Polls a queued manual run until it reaches a terminal status or the
    /// timeout elapses. Used when background workers are enabled; with
    /// `--no-workers` the run response already carries the terminal result.
    pub async fn wait_for_run(
        &self,
        job: &str,
        run_id: u64,
        timeout: Duration,
    ) -> Result<Option<JobRun>, ApiError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let detail = self.job(job).await?;
            if let Some(run) = detail.runs.into_iter().find(|run| run.id == run_id)
                && !matches!(
                    run.status.as_str(),
                    "queued" | "pending" | "running" | "claimed"
                )
            {
                return Ok(Some(run));
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(None);
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
    }

    // -- reads -----------------------------------------------------------------

    pub async fn as_of(&self, query: &AsOfQuery) -> Result<AsOfResponse, ApiError> {
        let pairs = query.to_pairs();
        let value = self.get("/v1/graph/as-of", &pairs).await?;
        self.decode(value, "/v1/graph/as-of")
    }

    pub async fn during(&self, query: &DuringQuery) -> Result<DuringResponse, ApiError> {
        let pairs = query.to_pairs();
        let value = self.get("/v1/graph/during", &pairs).await?;
        self.decode(value, "/v1/graph/during")
    }

    pub async fn diff(&self, query: &DiffQuery) -> Result<DiffResponse, ApiError> {
        let pairs = query.to_pairs();
        let value = self.get("/v1/graph/diff", &pairs).await?;
        self.decode(value, "/v1/graph/diff")
    }

    pub async fn traverse(&self, request: &TraverseRequest) -> Result<TraverseResponse, ApiError> {
        let body = serde_json::to_value(request).map_err(|error| ApiError {
            kind: ApiErrorKind::Decode,
            status: None,
            code: None,
            message: format!("serializing traverse request: {error}"),
            method: "POST".into(),
            path: "/v1/query/traverse".into(),
            retry_after: None,
            request_id: None,
        })?;
        let value = self.post("/v1/query/traverse", &body).await?;
        self.decode(value, "/v1/query/traverse")
    }

    pub async fn path(&self, request: &PathRequest) -> Result<PathResponse, ApiError> {
        let body = serde_json::to_value(request).map_err(|error| ApiError {
            kind: ApiErrorKind::Decode,
            status: None,
            code: None,
            message: format!("serializing path request: {error}"),
            method: "POST".into(),
            path: "/v1/query/path".into(),
            retry_after: None,
            request_id: None,
        })?;
        let value = self.post("/v1/query/path", &body).await?;
        self.decode(value, "/v1/query/path")
    }

    pub async fn entity_history(
        &self,
        kind: &str,
        key: &str,
        options: EntityHistoryQuery<'_>,
    ) -> Result<HistoryResponse, ApiError> {
        let path = format!(
            "/v1/entities/{}/{}/history",
            encode_segment(kind),
            encode_segment(key)
        );
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(from) = options.from.filter(|value| !value.trim().is_empty()) {
            query.push(("from", from.to_string()));
        }
        if let Some(to) = options.to.filter(|value| !value.trim().is_empty()) {
            query.push(("to", to.to_string()));
        }
        if let Some(tx) = options.tx {
            query.push(("tx", tx.to_string()));
        }
        if let Some(cursor) = options.cursor.filter(|value| !value.is_empty()) {
            query.push(("cursor", cursor.to_string()));
        }
        if let Some(limit) = options.limit {
            query.push(("limit", limit.to_string()));
        }
        let value = self.get(&path, &query).await?;
        self.decode(value, &path)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn relation_metrics(
        &self,
        relation_id: u64,
        name: &str,
        from: &str,
        to: &str,
        step: Option<i64>,
    ) -> Result<MetricsResponse, ApiError> {
        let path = format!("/v1/relations/{relation_id}/metrics");
        let mut query: Vec<(&str, String)> = vec![
            ("name", name.to_string()),
            ("from", from.to_string()),
            ("to", to.to_string()),
        ];
        if let Some(step) = step.filter(|step| *step > 0) {
            query.push(("step", step.to_string()));
        }
        let value = self.get(&path, &query).await?;
        self.decode(value, &path)
    }

    pub async fn changes(
        &self,
        cursor: Option<&str>,
        limit: Option<usize>,
    ) -> Result<ChangesResponse, ApiError> {
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(cursor) = cursor {
            query.push(("cursor", cursor.to_string()));
        }
        if let Some(limit) = limit {
            query.push(("limit", limit.to_string()));
        }
        let value = self.get("/v1/changes", &query).await?;
        self.decode(value, "/v1/changes")
    }

    // -- writes ----------------------------------------------------------------

    pub async fn post_entities(&self, body: &Value) -> Result<EntitiesWriteResponse, ApiError> {
        let value = self.post("/v1/entities", body).await?;
        self.decode(value, "/v1/entities")
    }

    pub async fn post_relations(&self, body: &Value) -> Result<RelationsWriteResponse, ApiError> {
        let value = self.post("/v1/relations", body).await?;
        self.decode(value, "/v1/relations")
    }

    pub async fn post_metrics(&self, body: &Value) -> Result<MetricsWriteResponse, ApiError> {
        let value = self.post("/v1/metrics", body).await?;
        self.decode(value, "/v1/metrics")
    }
}

/// Classifies a reqwest transport failure: a timeout becomes
/// [`ApiErrorKind::Timeout`] (rendered as 504), while connection/DNS/protocol
/// failures stay [`ApiErrorKind::Transport`] (rendered as 502).
fn transport_error(error: &reqwest::Error, method: &str, path: &str) -> ApiError {
    let (kind, message) = if error.is_timeout() {
        (ApiErrorKind::Timeout, "request timed out".to_string())
    } else if error.is_connect() {
        (
            ApiErrorKind::Transport,
            "connection refused or host unreachable".to_string(),
        )
    } else {
        (ApiErrorKind::Transport, error.to_string())
    };
    ApiError {
        kind,
        status: None,
        code: None,
        message,
        method: method.into(),
        path: path.into(),
        retry_after: None,
        request_id: None,
    }
}

#[derive(Debug, serde::Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Debug, serde::Deserialize)]
struct ErrorBody {
    code: String,
    message: String,
}

/// Query options for `GET /v1/entities/{kind}/{key}/history`.
#[derive(Debug, Clone, Copy, Default)]
pub struct EntityHistoryQuery<'a> {
    pub from: Option<&'a str>,
    pub to: Option<&'a str>,
    pub tx: Option<u64>,
    pub cursor: Option<&'a str>,
    pub limit: Option<usize>,
}

/// Query parameters for `GET /v1/graph/as-of`.
#[derive(Debug, Clone, Default)]
pub struct AsOfQuery {
    pub t: Option<String>,
    pub tx: Option<u64>,
    pub kind: Option<String>,
    pub rel: Option<String>,
    pub limit: Option<usize>,
    /// Opaque offset cursor over the combined nodes-then-edges row stream.
    pub cursor: Option<String>,
    pub metrics: bool,
    pub from: Option<String>,
    pub to: Option<String>,
}

impl AsOfQuery {
    fn to_pairs(&self) -> Vec<(&'static str, String)> {
        let mut pairs = Vec::new();
        if let Some(t) = &self.t {
            pairs.push(("t", t.clone()));
        }
        if let Some(tx) = self.tx {
            pairs.push(("tx", tx.to_string()));
        }
        if let Some(kind) = &self.kind {
            pairs.push(("kind", kind.clone()));
        }
        if let Some(rel) = &self.rel {
            pairs.push(("rel", rel.clone()));
        }
        if let Some(limit) = self.limit {
            pairs.push(("limit", limit.to_string()));
        }
        if let Some(cursor) = &self.cursor {
            pairs.push(("cursor", cursor.clone()));
        }
        if self.metrics
            && let (Some(from), Some(to)) = (&self.from, &self.to)
        {
            pairs.push(("metrics", "true".to_string()));
            pairs.push(("from", from.clone()));
            pairs.push(("to", to.clone()));
        }
        pairs
    }
}

/// Query parameters for `GET /v1/graph/during`.
#[derive(Debug, Clone, Default)]
pub struct DuringQuery {
    pub from: String,
    pub to: String,
    pub kind: Option<String>,
    pub rel: Option<String>,
    pub limit: Option<usize>,
    /// Opaque offset cursor over the combined nodes-then-edges row stream.
    pub cursor: Option<String>,
    /// Transaction-time belief; filters topology only (metrics have no tx).
    pub tx: Option<u64>,
}

impl DuringQuery {
    fn to_pairs(&self) -> Vec<(&'static str, String)> {
        let mut pairs = vec![("from", self.from.clone()), ("to", self.to.clone())];
        if let Some(kind) = &self.kind {
            pairs.push(("kind", kind.clone()));
        }
        if let Some(rel) = &self.rel {
            pairs.push(("rel", rel.clone()));
        }
        if let Some(limit) = self.limit {
            pairs.push(("limit", limit.to_string()));
        }
        if let Some(cursor) = &self.cursor {
            pairs.push(("cursor", cursor.clone()));
        }
        if let Some(tx) = self.tx {
            pairs.push(("tx", tx.to_string()));
        }
        pairs
    }
}

/// Query parameters for `GET /v1/graph/diff`.
#[derive(Debug, Clone, Default)]
pub struct DiffQuery {
    pub t1: String,
    pub t2: String,
    pub kind: Option<String>,
    pub rel: Option<String>,
    pub limit: Option<usize>,
    /// Opaque offset cursor over node deltas then edge deltas.
    pub cursor: Option<String>,
    /// Transaction-time belief applied to both snapshots and endpoint liveness.
    pub tx: Option<u64>,
}

impl DiffQuery {
    fn to_pairs(&self) -> Vec<(&'static str, String)> {
        let mut pairs = vec![("t1", self.t1.clone()), ("t2", self.t2.clone())];
        if let Some(kind) = &self.kind {
            pairs.push(("kind", kind.clone()));
        }
        if let Some(rel) = &self.rel {
            pairs.push(("rel", rel.clone()));
        }
        if let Some(limit) = self.limit {
            pairs.push(("limit", limit.to_string()));
        }
        if let Some(cursor) = &self.cursor {
            pairs.push(("cursor", cursor.clone()));
        }
        if let Some(tx) = self.tx {
            pairs.push(("tx", tx.to_string()));
        }
        pairs
    }
}

/// State shared across requests: the backend client plus the configured URL.
#[derive(Debug, Clone)]
pub struct ConsoleState {
    pub api: ApiClient,
}

impl ConsoleState {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub fn from_env() -> Self {
        Self::new(ApiClient::from_env())
    }
}

/// Serialize a body once; helper for pages that forward raw JSON payloads.
pub fn json_body<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        }
    }

    #[test]
    fn api_config_defaults_match_the_documented_values() {
        let config = ApiConfig::from_lookup(lookup(&[]));
        assert_eq!(config.base_url, DEFAULT_API_URL);
        assert_eq!(config.token, None);
        assert_eq!(config.connect_timeout, Duration::from_millis(3_000));
        assert_eq!(config.request_timeout, Duration::from_millis(15_000));
        assert_eq!(config.job_wait_timeout, Duration::from_millis(5_000));
    }

    #[test]
    fn api_config_reads_url_token_and_timeouts_from_the_environment() {
        let config = ApiConfig::from_lookup(lookup(&[
            ("NC_API_URL", " http://backend.example:9000/ "),
            ("NC_API_TOKEN", "  secret-token-value  "),
            ("NC_API_CONNECT_TIMEOUT_MS", "250"),
            ("NC_API_TIMEOUT_MS", "120000"),
            ("NC_JOB_WAIT_MS", "9000"),
        ]));
        assert_eq!(config.base_url, "http://backend.example:9000");
        assert_eq!(config.token.as_deref(), Some("secret-token-value"));
        assert_eq!(config.connect_timeout, Duration::from_millis(250));
        assert_eq!(config.request_timeout, Duration::from_millis(120_000));
        assert_eq!(config.job_wait_timeout, Duration::from_millis(9_000));
    }

    #[test]
    fn api_config_invalid_timeouts_warn_and_fall_back_to_defaults() {
        let config = ApiConfig::from_lookup(lookup(&[
            ("NC_API_CONNECT_TIMEOUT_MS", "abc"),
            ("NC_API_TIMEOUT_MS", "0"),
            ("NC_JOB_WAIT_MS", "600001"),
        ]));
        assert_eq!(config.connect_timeout, Duration::from_millis(3_000));
        assert_eq!(config.request_timeout, Duration::from_millis(15_000));
        assert_eq!(config.job_wait_timeout, Duration::from_millis(5_000));

        // Boundary values are accepted unchanged.
        let config = ApiConfig::from_lookup(lookup(&[
            ("NC_API_CONNECT_TIMEOUT_MS", "100"),
            ("NC_API_TIMEOUT_MS", "600000"),
            ("NC_JOB_WAIT_MS", "600000"),
        ]));
        assert_eq!(config.connect_timeout, Duration::from_millis(100));
        assert_eq!(config.request_timeout, Duration::from_millis(600_000));
        assert_eq!(config.job_wait_timeout, Duration::from_millis(600_000));
    }

    #[test]
    fn parse_timeout_ms_accepts_only_the_documented_range() {
        assert_eq!(parse_timeout_ms("100"), Ok(100));
        assert_eq!(parse_timeout_ms(" 600000 "), Ok(600_000));
        for invalid in ["", "0", "99", "600001", "-5", "abc", "3.5", "1e3"] {
            assert!(parse_timeout_ms(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn api_config_ignores_empty_and_invalid_tokens() {
        let empty = ApiConfig::from_lookup(lookup(&[("NC_API_TOKEN", "   ")]));
        assert_eq!(empty.token, None);
        let malformed = ApiConfig::from_lookup(lookup(&[("NC_API_TOKEN", "two words")]));
        assert_eq!(malformed.token, None);
        let control = ApiConfig::from_lookup(lookup(&[("NC_API_TOKEN", "line\nbreak")]));
        assert_eq!(control.token, None);
        let oversized_token = "x".repeat(4097);
        let oversized =
            ApiConfig::from_lookup(lookup(&[("NC_API_TOKEN", oversized_token.as_str())]));
        assert_eq!(oversized.token, None);
    }

    #[test]
    fn parse_retry_after_accepts_seconds_and_http_dates() {
        assert_eq!(parse_retry_after("7"), Some(7));
        assert_eq!(parse_retry_after(" 0 "), Some(0));
        assert_eq!(parse_retry_after("Sun, 06 Nov 1994 08:49:37 GMT"), Some(0));
        assert_eq!(parse_retry_after("not a delay"), None);
        assert_eq!(parse_retry_after(""), None);

        let future = chrono::Utc::now() + chrono::Duration::seconds(30);
        let header = future.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        let seconds = parse_retry_after(&header).expect("future HTTP date");
        assert!((25..=30).contains(&seconds), "seconds={seconds}");
    }

    #[test]
    fn api_client_new_keeps_legacy_defaults_without_reading_the_environment() {
        let client = ApiClient::new("http://127.0.0.1:1/");
        assert_eq!(client.base_url(), "http://127.0.0.1:1");
        assert!(!client.auth_configured());
        assert_eq!(client.connect_timeout(), Duration::from_millis(3_000));
        assert_eq!(client.request_timeout(), Duration::from_millis(15_000));
        assert_eq!(client.job_wait_timeout(), Duration::from_millis(5_000));
    }

    #[test]
    fn api_client_and_config_debug_redact_the_token() {
        let config = ApiConfig {
            base_url: "http://127.0.0.1:9".to_string(),
            token: Some("super-secret-token-value".to_string()),
            ..ApiConfig::default()
        };
        let client = ApiClient::with_config(config.clone());
        let client_debug = format!("{client:?}");
        assert!(client_debug.contains("auth_configured: true"));
        assert!(client_debug.contains("request_timeout_ms: 15000"));
        assert!(!client_debug.contains("super-secret-token-value"));
        let config_debug = format!("{config:?}");
        assert!(config_debug.contains("auth_configured: true"));
        assert!(!config_debug.contains("super-secret-token-value"));
    }

    #[test]
    fn api_error_helpers_classify_timeout_auth_and_retryable_failures() {
        let timeout = ApiError {
            kind: ApiErrorKind::Timeout,
            status: None,
            code: None,
            message: "request timed out".into(),
            method: "GET".into(),
            path: "/v1/health".into(),
            retry_after: None,
            request_id: None,
        };
        assert!(timeout.is_timeout());
        assert!(!timeout.is_unreachable());
        assert!(timeout.is_retryable());
        assert_eq!(timeout.label(), "timeout");
        assert_eq!(timeout.to_string(), "GET /v1/health: request timed out");

        let backend_timeout = ApiError {
            kind: ApiErrorKind::Backend,
            status: Some(408),
            code: Some("request_timeout".into()),
            message: "request deadline exceeded".into(),
            method: "GET".into(),
            path: "/v1/stats".into(),
            retry_after: None,
            request_id: None,
        };
        assert!(backend_timeout.is_timeout());
        assert!(backend_timeout.is_retryable());

        let unauthorized = ApiError {
            kind: ApiErrorKind::Backend,
            status: Some(401),
            code: Some("unauthorized".into()),
            message: "authentication required".into(),
            method: "GET".into(),
            path: "/v1/stats".into(),
            retry_after: None,
            request_id: Some("req-1".to_string()),
        };
        assert!(unauthorized.is_auth());
        assert!(!unauthorized.is_retryable());
        assert_eq!(unauthorized.request_id.as_deref(), Some("req-1"));
        assert_eq!(unauthorized.label(), "401 unauthorized");

        let rate_limited = ApiError {
            kind: ApiErrorKind::Backend,
            status: Some(429),
            code: Some("rate_limited".into()),
            message: "slow down".into(),
            method: "GET".into(),
            path: "/v1/stats".into(),
            retry_after: Some(5),
            request_id: None,
        };
        assert!(rate_limited.is_retryable());
        assert!(!rate_limited.is_auth());
        assert_eq!(rate_limited.retry_after, Some(5));

        let unavailable = ApiError {
            kind: ApiErrorKind::Backend,
            status: Some(503),
            code: Some("unavailable".into()),
            message: "storage unavailable".into(),
            method: "GET".into(),
            path: "/v1/stats".into(),
            retry_after: Some(1),
            request_id: None,
        };
        assert!(unavailable.is_retryable());
        assert!(!unavailable.is_auth());

        let not_found = ApiError {
            kind: ApiErrorKind::Backend,
            status: Some(404),
            code: Some("not_found".into()),
            message: "missing".into(),
            method: "GET".into(),
            path: "/v1/stats".into(),
            retry_after: None,
            request_id: None,
        };
        assert!(not_found.is_not_found());
        assert!(!not_found.is_retryable());
    }

    #[test]
    fn health_accepts_new_fields_and_legacy_payloads_with_defaults() {
        // Pre-NC-021 payload: none of the new fields are present.
        let legacy = r#"{"status":"ok","version":"0.1.0","worker_id":"w","started_at":1,"commit_seq":2,"metadata_ok":true,"metrics_ok":true,"workers_enabled":false}"#;
        let health: Health = serde_json::from_str(legacy).expect("legacy health must decode");
        assert!(health.is_ok());
        assert!(!health.live);
        assert!(!health.ready);
        assert!(!health.is_ready());
        assert!(health.is_live(), "legacy is_ok() is the liveness fallback");
        assert!(!health.storage_ok);
        assert!(!health.shutting_down);
        assert!(health.storage.issues.is_empty());
        assert!(health.security.cors_origins.is_empty());
        assert_eq!(health.limits.max_body_bytes, 0);
        assert!(!health.checks.liveness);

        // Updated fixture: every new field is populated.
        let health: Health = serde_json::from_str(include_str!("../../tests/fixtures/health.json"))
            .expect("fixture health must decode");
        assert!(health.is_ok());
        assert!(health.live);
        assert!(health.ready);
        assert!(health.is_ready());
        assert!(health.storage_ok);
        assert!(health.storage.ok);
        assert!(!health.storage.snapshot_present);
        assert_eq!(health.storage.snapshot_commit_seq, None);
        assert_eq!(health.storage.segments, 0);
        assert_eq!(health.storage.wal_records, 8);
        assert!(!health.security.bearer_token_required);
        assert_eq!(health.limits.request_timeout_ms, 30_000);
        assert!(health.checks.storage);

        // A shutting-down engine is never ready, even if `ready` lags behind.
        let mut shutting_down = health.clone();
        shutting_down.shutting_down = true;
        assert!(!shutting_down.is_ready());
    }
}
