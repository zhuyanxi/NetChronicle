//! HTTP client for the NetChronicle API.
//!
//! The browser never talks to NetChronicle directly: the backend sends no
//! CORS headers and `OPTIONS` is not handled. Every page fetches server-side
//! through this client, and the few JSON endpoints the browser runtime polls
//! are proxied by the frontend process.

pub mod models;

use std::fmt;
use std::time::Duration;

use reqwest::{Client, Method, Url};
use serde::Serialize;
use serde_json::Value;

use models::*;

/// How a failed backend call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiErrorKind {
    /// The backend answered with an error envelope (`{"error": {...}}`).
    Backend,
    /// The request never got a usable response (connection, timeout, DNS).
    Transport,
    /// The backend answered 2xx with a body this client could not decode.
    Decode,
}

/// A failed API call, carrying enough context to render a useful error panel.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub kind: ApiErrorKind,
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
    pub method: String,
    pub path: String,
}

impl ApiError {
    pub fn is_unreachable(&self) -> bool {
        self.kind == ApiErrorKind::Transport
    }

    pub fn is_not_found(&self) -> bool {
        self.status == Some(404) || self.code.as_deref() == Some("not_found")
    }

    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    /// Short label such as `400 invalid_argument` or `unreachable`.
    pub fn label(&self) -> String {
        match (self.status, self.code.as_deref()) {
            (Some(status), Some(code)) => format!("{status} {code}"),
            (Some(status), None) => status.to_string(),
            (None, Some(code)) => code.to_string(),
            (None, None) => "unreachable".to_string(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ApiErrorKind::Backend => write!(f, "{} {}", self.label(), self.message),
            ApiErrorKind::Transport => write!(f, "{} {}: {}", self.method, self.path, self.message),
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

fn decode_error(method: &str, url: &Url, status: u16, body: &str) -> ApiError {
    ApiError {
        kind: ApiErrorKind::Decode,
        status: Some(status),
        code: None,
        message: format!("invalid JSON: {}", truncate_for_error(body)),
        method: method.to_string(),
        path: url.path().to_string(),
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

/// Client-side view of one backend endpoint.
#[derive(Clone)]
pub struct ApiClient {
    base: String,
    http: Client,
}

impl fmt::Debug for ApiClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiClient")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl ApiClient {
    pub fn new(base: impl Into<String>) -> Self {
        let base = base.into().trim().trim_end_matches('/').to_string();
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(15))
            .user_agent(concat!("netchronicle-console/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("building HTTP client");
        Self { base, http }
    }

    /// Uses `NC_API_URL`, defaulting to `http://127.0.0.1:8080`.
    pub fn from_env() -> Self {
        let base = std::env::var("NC_API_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "http://127.0.0.1:8080".to_string());
        Self::new(base)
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
            method: String::new(),
            path: path.to_string(),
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
        let url = self.build_url(path, query)?;
        let method_name = method.as_str().to_string();
        let path_name = path.to_string();
        let mut request = self.http.request(method, url.clone());
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(|error| ApiError {
            kind: ApiErrorKind::Transport,
            status: None,
            code: None,
            message: transport_message(&error),
            method: method_name.clone(),
            path: path_name.clone(),
        })?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(|error| ApiError {
            kind: ApiErrorKind::Transport,
            status: Some(status.as_u16()),
            code: None,
            message: format!("reading response body: {error}"),
            method: method_name.clone(),
            path: path_name.clone(),
        })?;
        let text = String::from_utf8_lossy(&bytes);
        if status.is_success() {
            serde_json::from_str::<Value>(&text)
                .map_err(|_| decode_error(&method_name, &url, status.as_u16(), &text))
        } else {
            let envelope = serde_json::from_str::<ErrorEnvelope>(&text).ok();
            match envelope {
                Some(ErrorEnvelope { error }) => Err(ApiError {
                    kind: ApiErrorKind::Backend,
                    status: Some(status.as_u16()),
                    code: Some(error.code),
                    message: error.message,
                    method: method_name,
                    path: path_name,
                }),
                None => Err(ApiError {
                    kind: ApiErrorKind::Backend,
                    status: Some(status.as_u16()),
                    code: None,
                    message: truncate_for_error(&text),
                    method: method_name,
                    path: path_name,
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
            method: "GET".to_string(),
            path: path.to_string(),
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
            method: "POST".to_string(),
            path: "/v1/query/traverse".to_string(),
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
            method: "POST".to_string(),
            path: "/v1/query/path".to_string(),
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

fn transport_message(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "request timed out".to_string()
    } else if error.is_connect() {
        "connection refused or host unreachable".to_string()
    } else {
        error.to_string()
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
