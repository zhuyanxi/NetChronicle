//! Test harness: in-process Topcoat router + a tiny mock NetChronicle backend.
//!
//! The router is driven with `Router::handle` (no TCP socket); only the
//! backend calls leave the process, and they hit an ephemeral mock server that
//! replays fixtures captured from the canonical seeded engine.
//!
//! The asset bundle is synthesised from `AssetId::new(...)` so tests do not
//! need the Topcoat CLI or a prior `scripts/bundle.sh` run.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use topcoat::asset::{AssetBundle, AssetId, AssetOptions};
use topcoat::router::{Body, HeaderMap, Router, StatusCode, to_bytes};

use netchronicle_console::client::{ApiClient, ApiConfig, ConsoleState};
use netchronicle_console::{CsrfPolicy, router_with_policy};

// ---------------------------------------------------------------------------
// Fixtures (captured from the canonical seeded backend)
// ---------------------------------------------------------------------------

pub fn fixture(name: &str) -> &'static str {
    match name {
        "health" => include_str!("../fixtures/health.json"),
        "stats" => include_str!("../fixtures/stats.json"),
        "capabilities" => include_str!("../fixtures/capabilities.json"),
        "analysis-apps" => include_str!("../fixtures/analysis-apps.json"),
        "analysis-runs" => include_str!("../fixtures/analysis-runs.json"),
        "analysis-reports" => include_str!("../fixtures/analysis-reports.json"),
        "analysis-report" => include_str!("../fixtures/analysis-report.json"),
        "jobs" => include_str!("../fixtures/jobs.json"),
        "job-metrics-flush" => include_str!("../fixtures/job-metrics-flush.json"),
        "changes" => include_str!("../fixtures/changes.json"),
        "asof-k5-metrics" => include_str!("../fixtures/asof-k5-metrics.json"),
        "asof-k5" => include_str!("../fixtures/asof-k5.json"),
        "asof-k12" => include_str!("../fixtures/asof-k12.json"),
        "during-k0-k20" => include_str!("../fixtures/during-k0-k20.json"),
        "diff-k5-k17" => include_str!("../fixtures/diff-k5-k17.json"),
        "traverse-t1" => include_str!("../fixtures/traverse-t1.json"),
        "traverse-t2" => include_str!("../fixtures/traverse-t2.json"),
        "path-p1" => include_str!("../fixtures/path-p1.json"),
        "path-p2" => include_str!("../fixtures/path-p2.json"),
        "path-p4" => include_str!("../fixtures/path-p4.json"),
        "history-api7d9" => include_str!("../fixtures/history-api7d9.json"),
        "metrics-r1-rps-raw" => include_str!("../fixtures/metrics-r1-rps-raw.json"),
        "metrics-r1-rps-step60" => include_str!("../fixtures/metrics-r1-rps-step60.json"),
        "metrics-r1-latency-raw" => include_str!("../fixtures/metrics-r1-latency-raw.json"),
        other => panic!("unknown fixture {other}"),
    }
}

/// Parses a change-feed cursor token: `<commit>` or `<commit>.<index>`.
fn parse_feed_cursor(token: &str) -> Option<(u64, u32)> {
    let (commit, index) = match token.split_once('.') {
        Some((commit, index)) => {
            if index.contains('.') {
                return None;
            }
            (commit, Some(index))
        }
        None => (token, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(commit) {
        return None;
    }
    let commit: u64 = commit.parse().ok()?;
    let index = match index {
        None => u32::MAX,
        Some(index) => {
            if !digits(index) {
                return None;
            }
            let value: u64 = index.parse().ok()?;
            if value >= u32::MAX as u64 {
                return None;
            }
            value as u32
        }
    };
    Some((commit, index))
}

fn page_args(
    cursor: Option<&str>,
    offset: Option<&str>,
    limit: Option<&str>,
    default_limit: usize,
) -> (usize, usize) {
    let offset = offset
        .and_then(|value| value.parse::<usize>().ok())
        .or_else(|| cursor.and_then(|value| value.parse::<usize>().ok()))
        .unwrap_or(0);
    let limit = limit
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(default_limit)
        .clamp(1, 100_000);
    (offset, limit)
}

fn set_page_meta(
    value: &mut serde_json::Value,
    offset: usize,
    limit: usize,
    total: usize,
    count: usize,
) {
    let next = offset.saturating_add(count) < total;
    let next_cursor = next.then(|| (offset + count).to_string());
    value["cursor"] = serde_json::json!(offset.to_string());
    value["next_cursor"] = serde_json::json!(next_cursor);
    value["offset"] = serde_json::json!(offset);
    value["next_offset"] = serde_json::json!(next_cursor.as_ref().map(|_| offset + count));
    value["limit"] = serde_json::json!(limit);
    value["total"] = serde_json::json!(total);
    value["count"] = serde_json::json!(count);
    value["has_more"] = serde_json::json!(next);
    value["truncated"] = serde_json::json!(next);
}

/// Pages the combined `nodes ++ edges` stream of an AS OF / DURING / DIFF
/// fixture exactly like the backend contract.
fn paginate_graph_fixture(
    mut value: serde_json::Value,
    cursor: Option<&str>,
    offset: Option<&str>,
    limit: Option<&str>,
) -> serde_json::Value {
    let nodes = value["nodes"].as_array().cloned().unwrap_or_default();
    let edges = value["edges"].as_array().cloned().unwrap_or_default();
    let total_nodes = nodes.len();
    let total_edges = edges.len();
    let total = total_nodes + total_edges;
    let (offset, limit) = page_args(cursor, offset, limit, 1000);
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let page_nodes: Vec<_> = nodes
        .iter()
        .skip(start.min(total_nodes))
        .take(end.min(total_nodes).saturating_sub(start.min(total_nodes)))
        .cloned()
        .collect();
    let page_edges: Vec<_> = edges
        .iter()
        .skip(start.saturating_sub(total_nodes).min(total_edges))
        .take(
            end.saturating_sub(total_nodes)
                .saturating_sub(start.saturating_sub(total_nodes))
                .min(total_edges),
        )
        .cloned()
        .collect();
    let count = page_nodes.len() + page_edges.len();
    value["node_count"] = serde_json::json!(page_nodes.len());
    value["edge_count"] = serde_json::json!(page_edges.len());
    value["total_nodes"] = serde_json::json!(total_nodes);
    value["total_edges"] = serde_json::json!(total_edges);
    value["nodes"] = serde_json::json!(page_nodes);
    value["edges"] = serde_json::json!(page_edges);
    set_page_meta(&mut value, offset, limit, total, count);
    value
}

fn paginate_history_fixture(
    mut value: serde_json::Value,
    cursor: Option<&str>,
    offset: Option<&str>,
    limit: Option<&str>,
) -> serde_json::Value {
    let versions = value["versions"].as_array().cloned().unwrap_or_default();
    let total = versions.len();
    let (offset, limit) = page_args(cursor, offset, limit, 1000);
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let page = versions[start..end].to_vec();
    let count = page.len();
    value["version_count"] = serde_json::json!(total);
    value["versions"] = serde_json::json!(page);
    set_page_meta(&mut value, offset, limit, total, count);
    value
}

fn paginate_traverse_fixture(mut value: serde_json::Value, body: &str) -> serde_json::Value {
    let request: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let offset = request["cursor"]
        .as_str()
        .and_then(|value| value.parse::<usize>().ok())
        .or_else(|| request["offset"].as_u64().map(|value| value as usize))
        .unwrap_or(0);
    let limit = request["limit"]
        .as_u64()
        .map(|v| v as usize)
        .unwrap_or(1000)
        .clamp(1, 100_000);
    let nodes = value["nodes"].as_array().cloned().unwrap_or_default();
    let total = nodes.len();
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let page_nodes = nodes[start..end].to_vec();
    let page_edges: Vec<serde_json::Value> = page_nodes
        .iter()
        .filter_map(|node| node["via"].as_u64().map(serde_json::Value::from))
        .collect();
    let count = page_nodes.len();
    value["nodes"] = serde_json::json!(page_nodes);
    value["edges"] = serde_json::json!(page_edges);
    set_page_meta(&mut value, offset, limit, total, count);
    value
}

// ---------------------------------------------------------------------------
// Mock backend
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct MockRequest {
    pub method: String,
    pub target: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl MockRequest {
    pub fn query(&self, key: &str) -> Option<&str> {
        self.query.get(key).map(String::as_str)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub struct MockResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
    /// Extra response headers (for example `retry-after`, `x-request-id`).
    pub headers: Vec<(String, String)>,
}

impl MockResponse {
    pub fn json(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.into(),
            headers: Vec::new(),
        }
    }

    pub fn ok(body: impl Into<String>) -> Self {
        Self::json(200, body)
    }

    pub fn error(status: u16, code: &str, message: &str) -> Self {
        let body = serde_json::json!({ "error": { "code": code, "message": message } });
        Self::json(status, body.to_string())
    }

    pub fn html(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "text/html; charset=utf-8",
            body: body.into(),
            headers: Vec::new(),
        }
    }

    /// Adds one extra response header.
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

struct MockState {
    handler: Box<dyn Fn(&MockRequest) -> MockResponse + Send + Sync>,
    requests: Arc<Mutex<Vec<MockRequest>>>,
}

#[derive(Clone)]
pub struct MockBackend {
    pub base_url: String,
    pub requests: Arc<Mutex<Vec<MockRequest>>>,
}

impl MockBackend {
    pub fn requests(&self) -> Vec<MockRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub fn clear_requests(&self) {
        self.requests.lock().unwrap().clear();
    }

    pub fn paths(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| request.path.clone())
            .collect()
    }
}

/// Starts a mock backend on an ephemeral loopback port.
pub fn start_mock(
    handler: impl Fn(&MockRequest) -> MockResponse + Send + Sync + 'static,
) -> MockBackend {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::new(MockState {
        handler: Box::new(handler),
        requests: requests.clone(),
    });

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock backend");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let addr = listener.local_addr().expect("mock address");
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("mock runtime");
        runtime.block_on(async move {
            let listener = TcpListener::from_std(listener).expect("tokio listener");
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let state = state.clone();
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_length = 0usize;
                    loop {
                        let Ok(read) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if read == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&chunk[..read]);
                        if header_end.is_none()
                            && let Some(position) = find_header_end(&buffer)
                        {
                            header_end = Some(position);
                            let text = String::from_utf8_lossy(&buffer[..position]);
                            for line in text.lines() {
                                if let Some((name, value)) = line.split_once(':')
                                    && name.eq_ignore_ascii_case("content-length")
                                {
                                    content_length = value.trim().parse::<usize>().unwrap_or(0);
                                }
                            }
                        }
                        if let Some(position) = header_end {
                            let body_start = position + 4;
                            if buffer.len() >= body_start + content_length {
                                break;
                            }
                        }
                    }
                    let Some(position) = header_end else {
                        return;
                    };
                    let head = String::from_utf8_lossy(&buffer[..position]).to_string();
                    let mut lines = head.lines();
                    let request_line = lines.next().unwrap_or_default();
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET").to_string();
                    let target = parts.next().unwrap_or("/").to_string();
                    let mut request_headers: HashMap<String, String> = HashMap::new();
                    for line in head.lines().skip(1) {
                        if let Some((name, value)) = line.split_once(':') {
                            request_headers.insert(
                                name.trim().to_ascii_lowercase(),
                                value.trim().to_string(),
                            );
                        }
                    }
                    let (path, query_raw) = match target.split_once('?') {
                        Some((path, query)) => (path.to_string(), query.to_string()),
                        None => (target.clone(), String::new()),
                    };
                    let mut query = HashMap::new();
                    for pair in query_raw.split('&') {
                        if pair.is_empty() {
                            continue;
                        }
                        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                        query.insert(percent_decode(key), percent_decode(value));
                    }
                    let body = String::from_utf8_lossy(
                        &buffer[position + 4..position + 4 + content_length.min(buffer.len().saturating_sub(position + 4))],
                    )
                    .to_string();
                    let request = MockRequest {
                        method: method.clone(),
                        target: target.clone(),
                        path: path.clone(),
                        query,
                        headers: request_headers,
                        body,
                    };
                    state.requests.lock().unwrap().push(request.clone());
                    let response = (state.handler)(&request);
                    let reason = reason_phrase(response.status);
                    let mut extra_headers = String::new();
                    for (name, value) in &response.headers {
                        extra_headers.push_str(&format!("{name}: {value}\r\n"));
                    }
                    let payload = format!(
                        "HTTP/1.1 {} {}\r\ncontent-type: {}\r\n{extra_headers}content-length: {}\r\nconnection: close\r\ncache-control: no-store\r\n\r\n{}",
                        response.status,
                        reason,
                        response.content_type,
                        response.body.len(),
                        response.body
                    );
                    let _ = stream.write_all(payload.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
    });

    MockBackend {
        base_url: format!("http://{addr}"),
        requests,
    }
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let high = (bytes[i + 1] as char).to_digit(16);
                let low = (bytes[i + 2] as char).to_digit(16);
                if let (Some(high), Some(low)) = (high, low) {
                    out.push((high * 16 + low) as u8);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        303 => "See Other",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    }
}

/// Canonical fixture router: routes requests based on method, path, query and
/// body so tests can exercise real page flows without a running engine.
pub fn canonical_handler(request: &MockRequest) -> MockResponse {
    let method = request.method.as_str();
    let path = request.path.as_str();
    match (method, path) {
        ("GET", "/v1/health") => MockResponse::ok(fixture("health")),
        ("GET", "/v1/health/live") => MockResponse::ok(
            r#"{"status":"ok","live":true,"shutting_down":false,"version":"0.1.0","worker_id":"host-80592","started_at":1797343551706000,"uptime_seconds":123}"#,
        ),
        ("GET", "/v1/health/ready") => {
            let mut value: serde_json::Value = serde_json::from_str(fixture("health")).unwrap();
            value["status"] = serde_json::json!("ready");
            MockResponse::ok(value.to_string())
        }
        ("GET", "/v1/stats") => MockResponse::ok(fixture("stats")),
        ("GET", "/v1/capabilities") => MockResponse::ok(fixture("capabilities")),
        ("GET", "/v1/jobs") => MockResponse::ok(fixture("jobs")),
        ("GET", "/v1/jobs/metrics.flush") => MockResponse::ok(fixture("job-metrics-flush")),
        ("POST", "/v1/jobs/metrics.flush/run") => {
            MockResponse::ok(r#"{"queued":true,"run_id":43,"job":"metrics.flush"}"#)
        }
        ("GET", "/v1/changes") => {
            let raw = request
                .query("cursor")
                .or_else(|| request.query("since"))
                .unwrap_or("0");
            let Some((cursor_commit, cursor_index)) = parse_feed_cursor(raw) else {
                return MockResponse::error(
                    400,
                    "invalid_argument",
                    &format!("invalid cursor '{raw}'"),
                );
            };
            let limit = request
                .query("limit")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(1000);
            let parsed: serde_json::Value = serde_json::from_str(fixture("changes")).unwrap();
            let all = parsed["changes"].as_array().cloned().unwrap_or_default();
            let mut filtered: Vec<serde_json::Value> = all
                .iter()
                .filter(|change| {
                    let commit = change["commit_seq"].as_u64().unwrap_or(0);
                    let index = change["event_index"].as_u64().unwrap_or(0) as u32;
                    (commit, index) > (cursor_commit, cursor_index)
                })
                .cloned()
                .collect();
            let has_more = filtered.len() > limit;
            filtered.truncate(limit);
            let cursor = if cursor_index == u32::MAX {
                cursor_commit.to_string()
            } else {
                format!("{cursor_commit}.{cursor_index}")
            };
            let next_cursor = match filtered.last() {
                Some(last) => {
                    let commit = last["commit_seq"].as_u64().unwrap_or(0);
                    let index = last["event_index"].as_u64().unwrap_or(0) as u32;
                    let more_in_commit = all.iter().any(|change| {
                        change["commit_seq"].as_u64() == Some(commit)
                            && change["event_index"].as_u64().unwrap_or(0) as u32 > index
                    });
                    if more_in_commit {
                        format!("{commit}.{index}")
                    } else {
                        commit.to_string()
                    }
                }
                None => cursor.clone(),
            };
            let oldest_cursor = all.first().map(|first| {
                let commit = first["commit_seq"].as_u64().unwrap_or(0);
                let index = first["event_index"].as_u64().unwrap_or(0) as u32;
                if index > 0 {
                    format!("{commit}.{}", index - 1)
                } else {
                    commit.saturating_sub(1).to_string()
                }
            });
            let body = serde_json::json!({
                "cursor": cursor,
                "next_cursor": next_cursor,
                "count": filtered.len(),
                "has_more": has_more,
                "gap": false,
                "oldest_cursor": oldest_cursor,
                "changes": filtered,
            });
            MockResponse::ok(body.to_string())
        }
        ("GET", "/v1/graph/as-of") => {
            let t = request.query("t").unwrap_or("");
            let metrics = request.query("metrics").unwrap_or("");
            let raw = if metrics == "true"
                && request.query("from").is_some()
                && request.query("to").is_some()
            {
                fixture("asof-k5-metrics")
            } else if t.contains("10:36:00") || t.contains("1705314960000000") {
                fixture("asof-k12")
            } else {
                fixture("asof-k5")
            };
            let mut value: serde_json::Value = serde_json::from_str(raw).unwrap();
            if let Some(tx) = request.query("tx").and_then(|raw| raw.parse::<u64>().ok()) {
                value["tx"] = serde_json::json!(tx);
            }
            let value = paginate_graph_fixture(
                value,
                request.query("cursor"),
                request.query("offset"),
                request.query("limit"),
            );
            MockResponse::ok(value.to_string())
        }
        ("GET", "/v1/graph/during") => {
            let mut value: serde_json::Value =
                serde_json::from_str(fixture("during-k0-k20")).unwrap();
            if let Some(tx) = request.query("tx").and_then(|raw| raw.parse::<u64>().ok()) {
                value["tx"] = serde_json::json!(tx);
            }
            let value = paginate_graph_fixture(
                value,
                request.query("cursor"),
                request.query("offset"),
                request.query("limit"),
            );
            MockResponse::ok(value.to_string())
        }
        ("GET", "/v1/graph/diff") => {
            let mut value: serde_json::Value =
                serde_json::from_str(fixture("diff-k5-k17")).unwrap();
            if let Some(tx) = request.query("tx").and_then(|raw| raw.parse::<u64>().ok()) {
                value["tx"] = serde_json::json!(tx);
            }
            let value = paginate_graph_fixture(
                value,
                request.query("cursor"),
                request.query("offset"),
                request.query("limit"),
            );
            MockResponse::ok(value.to_string())
        }
        ("POST", "/v1/query/traverse") => {
            let value: serde_json::Value = if request.body.contains("\"metric\"") {
                serde_json::from_str(fixture("traverse-t2")).unwrap()
            } else {
                serde_json::from_str(fixture("traverse-t1")).unwrap()
            };
            let value = paginate_traverse_fixture(value, &request.body);
            MockResponse::ok(value.to_string())
        }
        ("POST", "/v1/query/path") => {
            if request.body.contains("\"weight\":\"metric\"") {
                MockResponse::ok(fixture("path-p2"))
            } else if request.body.contains("10:36:00") || request.body.contains("1705314960000000")
            {
                MockResponse::ok(fixture("path-p4"))
            } else {
                MockResponse::ok(fixture("path-p1"))
            }
        }
        ("GET", path) if path.starts_with("/v1/entities/") && path.ends_with("/history") => {
            if path.contains("api-7d9") {
                let value: serde_json::Value =
                    serde_json::from_str(fixture("history-api7d9")).unwrap();
                let mut value = value;
                if let Some(tx) = request.query("tx").and_then(|raw| raw.parse::<u64>().ok()) {
                    value["tx"] = serde_json::json!(tx);
                }
                let value = paginate_history_fixture(
                    value,
                    request.query("cursor"),
                    request.query("offset"),
                    request.query("limit"),
                );
                MockResponse::ok(value.to_string())
            } else {
                MockResponse::error(404, "not_found", "entity container:missing not found")
            }
        }
        ("GET", path) if path.starts_with("/v1/relations/") && path.ends_with("/metrics") => {
            let id = path
                .trim_start_matches("/v1/relations/")
                .trim_end_matches("/metrics");
            if id != "1" {
                return MockResponse::error(404, "not_found", "series on relation not found");
            }
            match (
                request.query("name").unwrap_or(""),
                request.query("step").unwrap_or(""),
            ) {
                ("rps", "") => MockResponse::ok(fixture("metrics-r1-rps-raw")),
                ("rps", _) => MockResponse::ok(fixture("metrics-r1-rps-step60")),
                ("latency_p99", "") => MockResponse::ok(fixture("metrics-r1-latency-raw")),
                (name, _) => {
                    MockResponse::error(404, "not_found", &format!("series {name} on relation 1"))
                }
            }
        }
        ("POST", "/v1/entities") => {
            if request.body.contains("trigger_error") {
                MockResponse::error(400, "invalid_argument", "entities must not be empty")
            } else {
                MockResponse::ok(
                    r#"{"commit_seq":9,"accepted":2,"new_entities":1,"entity_ids":[4097,4098]}"#,
                )
            }
        }
        ("POST", "/v1/relations") => {
            if request.body.contains("trigger_error") {
                MockResponse::error(404, "not_found", "entity container:missing not found")
            } else {
                MockResponse::ok(
                    r#"{"commit_seq":10,"accepted":1,"new_relations":1,"relation_ids":[4097]}"#,
                )
            }
        }
        ("POST", "/v1/metrics") => {
            if request.body.contains("trigger_error") {
                MockResponse::error(
                    400,
                    "invalid_argument",
                    "provide at least one of samples[] or series[]",
                )
            } else {
                MockResponse::ok(
                    r#"{"accepted":4,"series_touched":1,"series_created":1,"skipped_unknown_relations":0,"unknown_relation_examples":[]}"#,
                )
            }
        }
        ("GET", "/v1/analysis/apps") => MockResponse::ok(fixture("analysis-apps")),
        ("GET", "/v1/analysis/runs") => MockResponse::ok(fixture("analysis-runs")),
        ("GET", "/v1/analysis/reports") => MockResponse::ok(fixture("analysis-reports")),
        _ => MockResponse::error(
            404,
            "route_not_found",
            "see GET /v1/capabilities for the supported surface",
        ),
    }
}

// ---------------------------------------------------------------------------
// Router harness
// ---------------------------------------------------------------------------

pub struct TestApp {
    pub router: Router,
    pub backend: MockBackend,
    _assets: TempDir,
}

impl TestApp {
    pub fn new() -> Self {
        Self::with_handler(canonical_handler)
    }

    pub fn with_handler(
        handler: impl Fn(&MockRequest) -> MockResponse + Send + Sync + 'static,
    ) -> Self {
        Self::with_handler_and_policy(handler, CsrfPolicy::default())
    }

    /// Router with the canonical fixture handler and an explicit CSRF policy.
    pub fn with_policy(policy: CsrfPolicy) -> Self {
        Self::with_handler_and_policy(canonical_handler, policy)
    }

    /// Router with an explicit handler and CSRF/origin policy.
    pub fn with_handler_and_policy(
        handler: impl Fn(&MockRequest) -> MockResponse + Send + Sync + 'static,
        policy: CsrfPolicy,
    ) -> Self {
        Self::build(handler, policy, |_| {})
    }

    /// Router whose client uses a customised `ApiConfig` (token, timeouts).
    pub fn with_handler_config(
        handler: impl Fn(&MockRequest) -> MockResponse + Send + Sync + 'static,
        configure: impl FnOnce(&mut ApiConfig),
    ) -> Self {
        Self::build(handler, CsrfPolicy::default(), configure)
    }

    /// Router whose client sends `Authorization: Bearer <token>`.
    pub fn with_handler_and_token(
        handler: impl Fn(&MockRequest) -> MockResponse + Send + Sync + 'static,
        token: &str,
    ) -> Self {
        let token = token.to_string();
        Self::with_handler_config(handler, move |config| {
            config.token = Some(token.clone());
        })
    }

    fn build(
        handler: impl Fn(&MockRequest) -> MockResponse + Send + Sync + 'static,
        policy: CsrfPolicy,
        configure: impl FnOnce(&mut ApiConfig),
    ) -> Self {
        let backend = start_mock(handler);
        let (bundle, dir) = test_bundle();
        let mut config = ApiConfig {
            base_url: backend.base_url.clone(),
            ..ApiConfig::default()
        };
        configure(&mut config);
        let state = ConsoleState::new(ApiClient::with_config(config));
        let router = router_with_policy(state, bundle, policy);
        Self {
            router,
            backend,
            _assets: dir,
        }
    }

    /// Router whose backend port refuses connections.
    pub fn without_backend() -> Self {
        let (bundle, dir) = test_bundle();
        let state = ConsoleState::new(ApiClient::new("http://127.0.0.1:1"));
        let router = router_with_policy(state, bundle, CsrfPolicy::default());
        let backend = start_mock(canonical_handler); // unused, keeps the type simple
        Self {
            router,
            backend,
            _assets: dir,
        }
    }

    pub async fn get(&self, uri: &str) -> Response {
        self.send(request("GET", uri, None, None)).await
    }

    pub async fn get_with_headers(&self, uri: &str, headers: &[(&str, &str)]) -> Response {
        self.send(request_with_headers("GET", uri, None, None, headers))
            .await
    }

    pub async fn post_form(&self, uri: &str, form: &str) -> Response {
        self.send(request(
            "POST",
            uri,
            Some("application/x-www-form-urlencoded"),
            Some(form),
        ))
        .await
    }

    pub async fn post_form_with_headers(
        &self,
        uri: &str,
        form: &str,
        headers: &[(&str, &str)],
    ) -> Response {
        self.send(request_with_headers(
            "POST",
            uri,
            Some("application/x-www-form-urlencoded"),
            Some(form),
            headers,
        ))
        .await
    }

    pub async fn send(&self, request: http::Request<Body>) -> Response {
        let response = self.router.handle(request).await;
        let status = response.status();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX)
            .await
            .expect("read response body");
        Response {
            status,
            headers: parts.headers,
            body: String::from_utf8_lossy(&bytes).to_string(),
        }
    }
}

pub struct Response {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    pub fn contains(&self, needle: &str) -> bool {
        self.body.contains(needle)
    }

    pub fn expect_contains(&self, needle: &str) -> &Self {
        assert!(
            self.contains(needle),
            "expected response (status {}) to contain {needle:?}\n--- body (first 4000 chars) ---\n{}",
            self.status,
            self.body.chars().take(4000).collect::<String>()
        );
        self
    }

    pub fn expect_not_contains(&self, needle: &str) -> &Self {
        assert!(
            !self.contains(needle),
            "expected response (status {}) NOT to contain {needle:?}",
            self.status
        );
        self
    }
}

fn request(
    method: &str,
    uri: &str,
    content_type: Option<&str>,
    body: Option<&str>,
) -> http::Request<Body> {
    request_with_headers(method, uri, content_type, body, &[])
}

fn request_with_headers(
    method: &str,
    uri: &str,
    content_type: Option<&str>,
    body: Option<&str>,
    headers: &[(&str, &str)],
) -> http::Request<Body> {
    let mut builder = http::Request::builder().method(method).uri(uri);
    if !headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("host"))
    {
        builder = builder.header("host", "127.0.0.1:3000");
    }
    if let Some(content_type) = content_type
        && !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
    {
        builder = builder.header("content-type", content_type);
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder
        .body(match body {
            Some(body) => Body::from(body.to_owned()),
            None => Body::empty(),
        })
        .expect("request")
}

/// Builds the asset bundle in a temp dir from the real `public/` files and the
/// deterministic `AssetId` values the compiled binary embeds for them.
fn test_bundle() -> (AssetBundle, TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = String::from("version = 1\n");
    for (path, file, hash, content_type) in [
        ("public/app.css", "app.css", "app-css", "text/css"),
        ("public/app.js", "app.js", "app-js", "text/javascript"),
        (
            "public/favicon.svg",
            "favicon.svg",
            "favicon",
            "image/svg+xml",
        ),
    ] {
        let id = AssetId::new("netchronicle_console", path, &AssetOptions::NONE);
        let bytes = std::fs::read(manifest_dir.join(path)).expect("read asset file");
        std::fs::write(dir.path().join(file), bytes).expect("write test asset");
        manifest.push_str(&format!(
            "\n[[assets]]\nid = {}\nfile = \"{file}\"\nhash = \"{hash}\"\ncontent_type = \"{content_type}\"\n",
            id.as_u64()
        ));
    }
    std::fs::write(dir.path().join("manifest.toml"), manifest).expect("write manifest");
    let bundle = AssetBundle::load_dir(dir.path()).expect("load synthetic bundle");
    (bundle, dir)
}
