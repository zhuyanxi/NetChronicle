//! Process configuration: defaults, environment overrides and CLI flags.
//!
//! Precedence is flag > environment > default. Every knob has a conservative
//! default so `netchronicle serve` with no arguments is a working database.
//!
//! Environment parsing is strict: an unknown boolean spelling, an unknown WAL
//! sync mode, a non-numeric number or a number outside the documented range is
//! a [`ConfigError`] naming the offending `NC_*` variable and value. Values are
//! never silently clamped. A variable that is unset, empty or whitespace-only
//! is treated as unset and falls back to the next source.
//!
//! # Environment reference
//!
//! | variable | field | default | accepted values |
//! |----------|-------|---------|-----------------|
//! | `NC_DATA_DIR` | [`ServerConfig::data_dir`] | `./netchronicle-data` | non-empty path |
//! | `NC_BIND` | [`ServerConfig::bind`] | `127.0.0.1:8080` | socket address (`IP:port`) |
//! | `NC_ANCHOR_STRIDE` | [`ServerConfig::anchor_stride`] | `8` | integer `1..=1024` |
//! | `NC_WAL_SYNC` | [`ServerConfig::wal_sync`] | `deferred` | `always` or `deferred` |
//! | `NC_CHANGE_RING` | [`ServerConfig::change_ring`] | `65536` | integer `1..=1048576` |
//! | `NC_COMPRESS_METRICS` | [`ServerConfig::compress_metrics`] | `true` | boolean |
//! | `NC_WORKERS` | [`ServerConfig::workers`] | `true` | boolean |
//! | `NC_WORKER_CONCURRENCY` | [`ServerConfig::worker_concurrency`] | `2` | integer `1..=1024` |
//! | `NC_MAX_BODY_BYTES` | [`ServerConfig::max_body_bytes`] | `33554432` | integer `1..=1073741824` |
//! | `NC_DEFAULT_LIMIT` | [`ServerConfig::default_limit`] | `1000` | integer `1..=100000` |
//! | `NC_METRICS_FLUSH_SECS` | [`ServerConfig::metrics_flush_secs`] | `10` | integer `1..=86400` |
//! | `NC_CHECKPOINT_SECS` | [`ServerConfig::checkpoint_secs`] | `60` | integer `1..=86400` |
//! | `NC_CATALOG_PERSIST_SECS` | [`ServerConfig::catalog_persist_secs`] | `30` | integer `1..=86400` |
//! | `NC_RETENTION_SECS` | [`ServerConfig::retention_secs`] | `300` | integer `1..=86400` |
//! | `NC_RETENTION_DAYS` | [`ServerConfig::retention_days`] | `7` | integer `0..=3650` (`0` disables the sweep) |
//! | `NC_LEASE_MS` | [`ServerConfig::lease_ms`] | `15000` | integer `50..=3600000` |
//! | `NC_API_TOKEN` | [`ServerConfig::api_token`] | unset | bearer token, at most 4096 bytes, no ASCII whitespace/control characters (environment-only) |
//! | `NC_CORS_ORIGINS` | [`ServerConfig::cors_origins`] | empty (CORS off) | comma-separated `*` or absolute `http(s)://host[:port]` origins |
//! | `NC_REQUEST_TIMEOUT_MS` | [`ServerConfig::request_timeout_ms`] | `30000` | integer `0..=3600000` (`0` disables the timeout) |
//! | `NC_RATE_LIMIT_RPS` | [`ServerConfig::rate_limit_rps`] | `0` (disabled) | integer `0..=100000` |
//! | `NC_RATE_LIMIT_BURST` | [`ServerConfig::rate_limit_burst`] | `0` (use rps) | integer `0..=1000000` |
//! | `NC_MAX_IN_FLIGHT` | [`ServerConfig::max_in_flight`] | `0` (disabled) | integer `0..=100000` |
//!
//! Booleans (`NC_COMPRESS_METRICS`, `NC_WORKERS`) accept, case-insensitively
//! and ignoring surrounding whitespace: `true`/`false`, `1`/`0`, `yes`/`no`,
//! `on`/`off`. Any other spelling is an error. `NC_WAL_SYNC` accepts only
//! `always` or `deferred` (case-insensitively); any other value is an error.
//!
//! `NC_API_TOKEN` is environment-only: there is intentionally no CLI flag so
//! the secret never appears in the process argument list. The raw value is
//! trimmed and a blank value disables authentication. A configured token is
//! required as `Authorization: Bearer <token>` for every `/v1/` route except
//! the three health probes, and for `/metrics`; Swagger UI and the OpenAPI
//! document stay public. Invalid-token errors name the variable and never echo
//! the token value (they report `<redacted>`), and the token is never logged
//! nor included in `info` output.
//!
//! `NC_CORS_ORIGINS` is a comma-separated allow-list; empty (the default)
//! emits no CORS headers at all. Entries are `*` or an absolute
//! `http(s)://host[:port]` origin with no path, query, fragment or userinfo.
//! The scheme and host are lower-cased, default ports (`:80` for http, `:443`
//! for https) and an optional trailing slash are removed, and duplicates are
//! dropped while preserving order. `NC_RATE_LIMIT_BURST=0` means "use the
//! refill rate" (`rps.max(1)`); the burst is ignored when rate limiting is
//! disabled (`NC_RATE_LIMIT_RPS=0`).
//!
//! `NC_LOG` is not a [`ServerConfig`] field: the binary parses it as a
//! `tracing` filter and, when it is invalid, warns on stderr and falls back to
//! `info` instead of aborting startup.

use std::fmt;
use std::net::SocketAddr;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::time::Duration;

use axum::http::Uri;
use nc_core::graph::wal::SyncMode;

/// Inclusive bounds for `NC_ANCHOR_STRIDE` (`--anchor-stride`).
pub const ANCHOR_STRIDE_RANGE: RangeInclusive<i64> = 1..=1_024;
/// Inclusive bounds for `NC_CHANGE_RING`.
pub const CHANGE_RING_RANGE: RangeInclusive<i64> = 1..=1_048_576;
/// Inclusive bounds for `NC_WORKER_CONCURRENCY`.
pub const WORKER_CONCURRENCY_RANGE: RangeInclusive<i64> = 1..=1_024;
/// Inclusive bounds for `NC_MAX_BODY_BYTES` (1 byte to 1 GiB).
pub const MAX_BODY_BYTES_RANGE: RangeInclusive<i64> = 1..=1_073_741_824;
/// Inclusive bounds for `NC_DEFAULT_LIMIT` (matches the hard API cap).
pub const DEFAULT_LIMIT_RANGE: RangeInclusive<i64> = 1..=100_000;
/// Inclusive bounds for every periodic job period (`NC_*_SECS`): 1 second to 24 hours.
pub const PERIOD_SECS_RANGE: RangeInclusive<i64> = 1..=86_400;
/// Inclusive bounds for `NC_RETENTION_DAYS` (`0` disables the retention sweep).
pub const RETENTION_DAYS_RANGE: RangeInclusive<i64> = 0..=3_650;
/// Inclusive bounds for `NC_LEASE_MS` (50 ms is the worker runtime's minimum lease).
pub const LEASE_MS_RANGE: RangeInclusive<i64> = 50..=3_600_000;
/// Inclusive bounds for `NC_REQUEST_TIMEOUT_MS` (`0` disables the timeout).
pub const REQUEST_TIMEOUT_MS_RANGE: RangeInclusive<i64> = 0..=3_600_000;
/// Inclusive bounds for `NC_RATE_LIMIT_RPS` (`0` disables rate limiting).
pub const RATE_LIMIT_RPS_RANGE: RangeInclusive<i64> = 0..=100_000;
/// Inclusive bounds for `NC_RATE_LIMIT_BURST` (`0` means "use the refill rate").
pub const RATE_LIMIT_BURST_RANGE: RangeInclusive<i64> = 0..=1_000_000;
/// Inclusive bounds for `NC_MAX_IN_FLIGHT` (`0` disables the limit).
pub const MAX_IN_FLIGHT_RANGE: RangeInclusive<i64> = 0..=100_000;
/// Longest accepted `NC_API_TOKEN` value in bytes.
pub const API_TOKEN_MAX_BYTES: usize = 4096;

/// Everything the process needs to know before it opens the data directory.
///
/// Defaults, environment variable and accepted range for every field are
/// documented both on the field and in the [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Root of the data directory.
    ///
    /// Default `./netchronicle-data`; env `NC_DATA_DIR`; must be a non-empty
    /// path (leading/trailing spaces are preserved).
    pub data_dir: PathBuf,
    /// Listen address.
    ///
    /// Default `127.0.0.1:8080`; env `NC_BIND`; must parse as a socket address
    /// such as `127.0.0.1:8080` or `[::1]:8080`.
    pub bind: String,
    /// Versions between two anchors in a version chain.
    ///
    /// Default `8`; env `NC_ANCHOR_STRIDE` (flag `--anchor-stride`); integer
    /// `1..=1024`.
    pub anchor_stride: u32,
    /// fsync policy for the graph write-ahead log.
    ///
    /// Default `deferred`; env `NC_WAL_SYNC` (`always` or `deferred`); flag
    /// `--sync-wal` selects `always`.
    pub wal_sync: SyncMode,
    /// Change-feed entries kept in memory.
    ///
    /// Default `65536`; env `NC_CHANGE_RING`; integer `1..=1048576`.
    pub change_ring: usize,
    /// zstd-compress metric segments.
    ///
    /// Default `true`; env `NC_COMPRESS_METRICS`; boolean.
    pub compress_metrics: bool,
    /// Run the background worker runtime.
    ///
    /// Default `true`; env `NC_WORKERS`; boolean; flag `--no-workers` sets false.
    pub workers: bool,
    /// Maximum concurrently executing job runs.
    ///
    /// Default `2`; env `NC_WORKER_CONCURRENCY`; integer `1..=1024`.
    pub worker_concurrency: usize,
    /// Request body ceiling in bytes.
    ///
    /// Default `33554432` (32 MiB); env `NC_MAX_BODY_BYTES`; integer
    /// `1..=1073741824` (1 GiB).
    pub max_body_bytes: usize,
    /// Default page size for list endpoints.
    ///
    /// Default `1000`; env `NC_DEFAULT_LIMIT`; integer `1..=100000` (the API's
    /// hard page-size cap).
    pub default_limit: usize,
    /// Period of the metric flush job, in seconds.
    ///
    /// Default `10`; env `NC_METRICS_FLUSH_SECS`; integer `1..=86400`.
    pub metrics_flush_secs: i64,
    /// Period of the graph checkpoint job, in seconds.
    ///
    /// Default `60`; env `NC_CHECKPOINT_SECS`; integer `1..=86400`.
    pub checkpoint_secs: i64,
    /// Period of the catalog persist job, in seconds.
    ///
    /// Default `30`; env `NC_CATALOG_PERSIST_SECS`; integer `1..=86400`.
    pub catalog_persist_secs: i64,
    /// Period of the retention job, in seconds.
    ///
    /// Default `300`; env `NC_RETENTION_SECS`; integer `1..=86400`.
    pub retention_secs: i64,
    /// Metric retention horizon in days (0 disables the sweep).
    ///
    /// Default `7`; env `NC_RETENTION_DAYS`; integer `0..=3650`.
    pub retention_days: i64,
    /// Lease duration the worker runtime holds on the scheduler.
    ///
    /// Default `15000`; env `NC_LEASE_MS`; integer `50..=3600000`.
    pub lease_ms: i64,
    /// Optional bearer token protecting the HTTP API.
    ///
    /// Default `None` (authentication disabled); env `NC_API_TOKEN`
    /// (environment-only, no CLI flag). The raw value is trimmed; an empty
    /// value means unset. A non-empty token may be at most 4096 bytes and must
    /// not contain ASCII whitespace or control characters. The token is never
    /// logged, never printed by `info`, and never included in an error message.
    pub api_token: Option<String>,
    /// CORS allow-list of normalized origins.
    ///
    /// Default empty (CORS disabled; no CORS headers are emitted); env
    /// `NC_CORS_ORIGINS`. Comma-separated entries are `*` or an absolute
    /// `http(s)://host[:port]` origin; trailing slashes are stripped and
    /// duplicates are removed while preserving order.
    pub cors_origins: Vec<String>,
    /// Per-request timeout in milliseconds (`0` disables it).
    ///
    /// Default `30000`; env `NC_REQUEST_TIMEOUT_MS`; integer
    /// `0..=3600000`. On expiry the server answers 408, though a write already
    /// executing on a blocking thread may still complete.
    pub request_timeout_ms: u64,
    /// Per-IP token-bucket refill rate in requests per second.
    ///
    /// Default `0` (disabled); env `NC_RATE_LIMIT_RPS`; integer `0..=100000`.
    pub rate_limit_rps: u32,
    /// Per-IP token-bucket burst capacity.
    ///
    /// Default `0`, meaning "use the refill rate"; env `NC_RATE_LIMIT_BURST`;
    /// integer `0..=1000000`. Ignored when `rate_limit_rps` is `0`. Use
    /// [`Self::effective_rate_limit_burst`] for the capacity actually used.
    pub rate_limit_burst: u32,
    /// Maximum number of concurrently executing HTTP requests.
    ///
    /// Default `0` (disabled); env `NC_MAX_IN_FLIGHT`; integer `0..=100000`.
    /// Health probes are exempt from this limit.
    pub max_in_flight: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            data_dir: PathBuf::from("./netchronicle-data"),
            bind: "127.0.0.1:8080".to_string(),
            anchor_stride: 8,
            wal_sync: SyncMode::Deferred,
            change_ring: 65_536,
            compress_metrics: true,
            workers: true,
            worker_concurrency: 2,
            max_body_bytes: 32 * 1024 * 1024,
            default_limit: 1_000,
            metrics_flush_secs: 10,
            checkpoint_secs: 60,
            catalog_persist_secs: 30,
            retention_secs: 300,
            retention_days: 7,
            lease_ms: 15_000,
            api_token: None,
            cors_origins: Vec::new(),
            request_timeout_ms: 30_000,
            rate_limit_rps: 0,
            rate_limit_burst: 0,
            max_in_flight: 0,
        }
    }
}

/// A `NC_*` value that could not be parsed or lies outside its allowed range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    key: String,
    value: String,
    detail: String,
}

impl ConfigError {
    fn new(key: impl Into<String>, value: impl Into<String>, detail: impl Into<String>) -> Self {
        ConfigError {
            key: key.into(),
            value: value.into(),
            detail: detail.into(),
        }
    }

    /// The environment variable that carried the invalid value.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The raw value exactly as it was read (before trimming).
    pub fn value(&self) -> &str {
        &self.value
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid {}={:?}: {}", self.key, self.value, self.detail)
    }
}

impl std::error::Error for ConfigError {}

fn parse_bool(key: &str, raw: &str) -> Result<bool, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(ConfigError::new(
            key,
            raw,
            "expected a boolean: true/false, 1/0, yes/no, or on/off",
        )),
    }
}

fn parse_wal_sync(raw: &str) -> Result<SyncMode, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "always" => Ok(SyncMode::Always),
        "deferred" => Ok(SyncMode::Deferred),
        _ => Err(ConfigError::new(
            "NC_WAL_SYNC",
            raw,
            "expected `always` or `deferred`",
        )),
    }
}

fn parse_integer(key: &str, raw: &str, range: RangeInclusive<i64>) -> Result<i64, ConfigError> {
    let parsed: i64 = raw.trim().parse().map_err(|_| {
        ConfigError::new(
            key,
            raw,
            format!("expected an integer in {}..={}", range.start(), range.end()),
        )
    })?;
    if !range.contains(&parsed) {
        return Err(ConfigError::new(
            key,
            raw,
            format!(
                "value {parsed} is outside the allowed range {}..={}",
                range.start(),
                range.end()
            ),
        ));
    }
    Ok(parsed)
}

fn parse_bind(key: &str, raw: &str) -> Result<String, ConfigError> {
    let trimmed = raw.trim();
    match trimmed.parse::<SocketAddr>() {
        Ok(_) => Ok(trimmed.to_string()),
        Err(err) => Err(ConfigError::new(
            key,
            raw,
            format!("expected a socket address like 127.0.0.1:8080 ({err})"),
        )),
    }
}

/// Validates and trims an `NC_API_TOKEN` value without ever echoing it.
///
/// The error value is always `<redacted>`; only the byte length is reported.
fn parse_api_token(raw: &str) -> Result<Option<String>, ConfigError> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(None);
    }
    validate_token_value(value)?;
    Ok(Some(value.to_string()))
}

fn validate_token_value(token: &str) -> Result<(), ConfigError> {
    let fail = |detail: String| ConfigError::new("NC_API_TOKEN", "<redacted>", detail);
    if token.len() > API_TOKEN_MAX_BYTES {
        return Err(fail(format!(
            "token must be at most {API_TOKEN_MAX_BYTES} bytes (got {} bytes)",
            token.len()
        )));
    }
    if token
        .bytes()
        .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err(fail(
            "token must not contain ASCII whitespace or control characters".to_string(),
        ));
    }
    Ok(())
}

/// Canonicalizes a CORS origin to `scheme://host[:port]`.
///
/// Accepts only absolute `http://` / `https://` origins with a host and an
/// optional port. A single trailing slash is tolerated and removed; paths,
/// queries, fragments, userinfo, whitespace and control characters are
/// rejected. The scheme and host are lower-cased and default ports are
/// dropped so matching is exact and deterministic. `*` is handled by the
/// caller (`NC_CORS_ORIGINS` allows it; a request `Origin` never does).
pub(crate) fn normalize_origin(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("origin must not be empty".to_string());
    }
    let (scheme, rest) = trimmed
        .split_once("://")
        .ok_or_else(|| "origin must start with http:// or https://".to_string())?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("origin scheme must be http or https".to_string());
    }
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty() {
        return Err("origin must include a host".to_string());
    }
    if authority.contains('/') {
        return Err("origin must not include a path".to_string());
    }
    if authority.contains('?') || authority.contains('#') {
        return Err("origin must not include a query or fragment".to_string());
    }
    if authority.contains('@') {
        return Err("origin must not include userinfo".to_string());
    }
    if authority
        .bytes()
        .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err("origin must not contain whitespace or control characters".to_string());
    }
    let candidate = format!("{scheme}://{authority}");
    let uri: Uri = candidate
        .parse()
        .map_err(|err| format!("not a valid absolute origin: {err}"))?;
    // An absolute URI without a path reports either "" or "/" depending on
    // how it was parsed; both are the root here because any real path would
    // have contained a second '/' or a '?'/'#' and been rejected above.
    if !matches!(uri.path(), "" | "/") || uri.query().is_some() {
        return Err("origin must not include a path, query or fragment".to_string());
    }
    let parsed = uri
        .authority()
        .ok_or_else(|| "origin must include a host".to_string())?;
    let host = parsed.host();
    if host.is_empty() {
        return Err("origin must include a host".to_string());
    }
    // `Authority::port_u16` collapses invalid/out-of-range ports to `None`,
    // which would silently turn `https://host:99999` into `https://host`.
    // Parse the suffix after the host ourselves so bad ports are rejected.
    let suffix = &parsed.as_str()[host.len()..];
    let port = if suffix.is_empty() {
        None
    } else if let Some(port_text) = suffix.strip_prefix(':') {
        if port_text.is_empty() {
            return Err("origin has an empty port".to_string());
        }
        let port: u16 = port_text
            .parse()
            .map_err(|_| "origin has an invalid port".to_string())?;
        Some(port)
    } else {
        return Err("origin has an invalid authority".to_string());
    };
    let mut normalized = format!("{scheme}://{}", host.to_ascii_lowercase());
    if let Some(port) = port {
        let default_port = (scheme == "http" && port == 80) || (scheme == "https" && port == 443);
        if !default_port {
            normalized.push(':');
            normalized.push_str(&port.to_string());
        }
    }
    Ok(normalized)
}

fn parse_cors_origins(raw: &str) -> Result<Vec<String>, ConfigError> {
    let mut origins = Vec::new();
    for item in raw.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let normalized = if item == "*" {
            "*".to_string()
        } else {
            normalize_origin(item).map_err(|detail| {
                ConfigError::new(
                    "NC_CORS_ORIGINS",
                    item,
                    format!("invalid CORS origin: {detail}"),
                )
            })?
        };
        if !origins.contains(&normalized) {
            origins.push(normalized);
        }
    }
    Ok(origins)
}

fn validate_integer(key: &str, value: i64, range: RangeInclusive<i64>) -> Result<(), ConfigError> {
    if range.contains(&value) {
        Ok(())
    } else {
        Err(ConfigError::new(
            key,
            value.to_string(),
            format!(
                "value is outside the allowed range {}..={}",
                range.start(),
                range.end()
            ),
        ))
    }
}

/// Lossy `usize -> i64` conversion used only for range validation: values that
/// do not fit are mapped to `i64::MAX` and therefore rejected by the range.
fn bound(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl ServerConfig {
    /// Resolves every field from a key lookup, falling back to [`Default`].
    ///
    /// This is the pure core of [`Self::try_from_env`]: tests pass a closure
    /// over a map instead of mutating process-global environment variables.
    /// Any present, non-empty value is validated strictly and the first
    /// invalid value is returned as a [`ConfigError`] naming the variable and
    /// the raw value. Values are never silently clamped.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        // Unset, empty and whitespace-only variables are treated as unset.
        let get = |key: &str| lookup(key).filter(|value| !value.trim().is_empty());
        let mut c = ServerConfig::default();

        if let Some(raw) = get("NC_DATA_DIR") {
            c.data_dir = PathBuf::from(raw);
        }
        if let Some(raw) = get("NC_BIND") {
            c.bind = parse_bind("NC_BIND", &raw)?;
        }
        if let Some(raw) = get("NC_ANCHOR_STRIDE") {
            c.anchor_stride = parse_integer("NC_ANCHOR_STRIDE", &raw, ANCHOR_STRIDE_RANGE)? as u32;
        }
        if let Some(raw) = get("NC_WAL_SYNC") {
            c.wal_sync = parse_wal_sync(&raw)?;
        }
        if let Some(raw) = get("NC_CHANGE_RING") {
            c.change_ring = parse_integer("NC_CHANGE_RING", &raw, CHANGE_RING_RANGE)? as usize;
        }
        if let Some(raw) = get("NC_COMPRESS_METRICS") {
            c.compress_metrics = parse_bool("NC_COMPRESS_METRICS", &raw)?;
        }
        if let Some(raw) = get("NC_WORKERS") {
            c.workers = parse_bool("NC_WORKERS", &raw)?;
        }
        if let Some(raw) = get("NC_WORKER_CONCURRENCY") {
            c.worker_concurrency =
                parse_integer("NC_WORKER_CONCURRENCY", &raw, WORKER_CONCURRENCY_RANGE)? as usize;
        }
        if let Some(raw) = get("NC_MAX_BODY_BYTES") {
            c.max_body_bytes =
                parse_integer("NC_MAX_BODY_BYTES", &raw, MAX_BODY_BYTES_RANGE)? as usize;
        }
        if let Some(raw) = get("NC_DEFAULT_LIMIT") {
            c.default_limit =
                parse_integer("NC_DEFAULT_LIMIT", &raw, DEFAULT_LIMIT_RANGE)? as usize;
        }
        if let Some(raw) = get("NC_METRICS_FLUSH_SECS") {
            c.metrics_flush_secs = parse_integer("NC_METRICS_FLUSH_SECS", &raw, PERIOD_SECS_RANGE)?;
        }
        if let Some(raw) = get("NC_CHECKPOINT_SECS") {
            c.checkpoint_secs = parse_integer("NC_CHECKPOINT_SECS", &raw, PERIOD_SECS_RANGE)?;
        }
        if let Some(raw) = get("NC_CATALOG_PERSIST_SECS") {
            c.catalog_persist_secs =
                parse_integer("NC_CATALOG_PERSIST_SECS", &raw, PERIOD_SECS_RANGE)?;
        }
        if let Some(raw) = get("NC_RETENTION_SECS") {
            c.retention_secs = parse_integer("NC_RETENTION_SECS", &raw, PERIOD_SECS_RANGE)?;
        }
        if let Some(raw) = get("NC_RETENTION_DAYS") {
            c.retention_days = parse_integer("NC_RETENTION_DAYS", &raw, RETENTION_DAYS_RANGE)?;
        }
        if let Some(raw) = get("NC_LEASE_MS") {
            c.lease_ms = parse_integer("NC_LEASE_MS", &raw, LEASE_MS_RANGE)?;
        }
        if let Some(raw) = get("NC_API_TOKEN") {
            c.api_token = parse_api_token(&raw)?;
        }
        if let Some(raw) = get("NC_CORS_ORIGINS") {
            c.cors_origins = parse_cors_origins(&raw)?;
        }
        if let Some(raw) = get("NC_REQUEST_TIMEOUT_MS") {
            c.request_timeout_ms =
                parse_integer("NC_REQUEST_TIMEOUT_MS", &raw, REQUEST_TIMEOUT_MS_RANGE)? as u64;
        }
        if let Some(raw) = get("NC_RATE_LIMIT_RPS") {
            c.rate_limit_rps =
                parse_integer("NC_RATE_LIMIT_RPS", &raw, RATE_LIMIT_RPS_RANGE)? as u32;
        }
        if let Some(raw) = get("NC_RATE_LIMIT_BURST") {
            c.rate_limit_burst =
                parse_integer("NC_RATE_LIMIT_BURST", &raw, RATE_LIMIT_BURST_RANGE)? as u32;
        }
        if let Some(raw) = get("NC_MAX_IN_FLIGHT") {
            c.max_in_flight = parse_integer("NC_MAX_IN_FLIGHT", &raw, MAX_IN_FLIGHT_RANGE)? as u32;
        }

        c.validate()?;
        Ok(c)
    }

    /// Resolves the configuration from the process environment.
    ///
    /// Fails on the first invalid non-empty `NC_*` value instead of falling
    /// back to a default. `NC_LOG` is handled separately by the binary.
    pub fn try_from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Strict, result-returning spelling of the former infallible `from_env`.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::try_from_env()
    }

    /// Checks every field against its documented invariant.
    ///
    /// [`Self::from_lookup`] already enforces these bounds while parsing;
    /// calling `validate` again after CLI flags have been merged over an
    /// environment-derived configuration keeps programmatic construction
    /// honest too.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let data_dir = self.data_dir.to_string_lossy();
        if data_dir.trim().is_empty() {
            return Err(ConfigError::new(
                "NC_DATA_DIR",
                data_dir.as_ref(),
                "data directory path must not be empty",
            ));
        }
        if data_dir.contains('\0') {
            return Err(ConfigError::new(
                "NC_DATA_DIR",
                data_dir.as_ref(),
                "path must not contain a NUL byte",
            ));
        }
        let bind = self.bind.trim();
        if bind.is_empty() || bind.parse::<SocketAddr>().is_err() {
            return Err(ConfigError::new(
                "NC_BIND",
                &self.bind,
                "expected a socket address like 127.0.0.1:8080",
            ));
        }

        validate_integer(
            "NC_ANCHOR_STRIDE",
            i64::from(self.anchor_stride),
            ANCHOR_STRIDE_RANGE,
        )?;
        validate_integer("NC_CHANGE_RING", bound(self.change_ring), CHANGE_RING_RANGE)?;
        validate_integer(
            "NC_WORKER_CONCURRENCY",
            bound(self.worker_concurrency),
            WORKER_CONCURRENCY_RANGE,
        )?;
        validate_integer(
            "NC_MAX_BODY_BYTES",
            bound(self.max_body_bytes),
            MAX_BODY_BYTES_RANGE,
        )?;
        validate_integer(
            "NC_DEFAULT_LIMIT",
            bound(self.default_limit),
            DEFAULT_LIMIT_RANGE,
        )?;
        validate_integer(
            "NC_METRICS_FLUSH_SECS",
            self.metrics_flush_secs,
            PERIOD_SECS_RANGE,
        )?;
        validate_integer(
            "NC_CHECKPOINT_SECS",
            self.checkpoint_secs,
            PERIOD_SECS_RANGE,
        )?;
        validate_integer(
            "NC_CATALOG_PERSIST_SECS",
            self.catalog_persist_secs,
            PERIOD_SECS_RANGE,
        )?;
        validate_integer("NC_RETENTION_SECS", self.retention_secs, PERIOD_SECS_RANGE)?;
        validate_integer(
            "NC_RETENTION_DAYS",
            self.retention_days,
            RETENTION_DAYS_RANGE,
        )?;
        validate_integer("NC_LEASE_MS", self.lease_ms, LEASE_MS_RANGE)?;
        if let Some(token) = self.api_token.as_deref() {
            if token.trim().is_empty() {
                return Err(ConfigError::new(
                    "NC_API_TOKEN",
                    "<redacted>",
                    "token must not be empty or whitespace-only",
                ));
            }
            if token != token.trim() {
                return Err(ConfigError::new(
                    "NC_API_TOKEN",
                    "<redacted>",
                    "token must not have leading or trailing whitespace",
                ));
            }
            validate_token_value(token)?;
        }
        for origin in &self.cors_origins {
            if origin == "*" {
                continue;
            }
            if let Err(detail) = normalize_origin(origin) {
                return Err(ConfigError::new(
                    "NC_CORS_ORIGINS",
                    origin,
                    format!("invalid CORS origin: {detail}"),
                ));
            }
        }
        validate_integer(
            "NC_REQUEST_TIMEOUT_MS",
            i64::try_from(self.request_timeout_ms).unwrap_or(i64::MAX),
            REQUEST_TIMEOUT_MS_RANGE,
        )?;
        validate_integer(
            "NC_RATE_LIMIT_RPS",
            i64::from(self.rate_limit_rps),
            RATE_LIMIT_RPS_RANGE,
        )?;
        validate_integer(
            "NC_RATE_LIMIT_BURST",
            i64::from(self.rate_limit_burst),
            RATE_LIMIT_BURST_RANGE,
        )?;
        validate_integer(
            "NC_MAX_IN_FLIGHT",
            i64::from(self.max_in_flight),
            MAX_IN_FLIGHT_RANGE,
        )?;
        Ok(())
    }

    /// Effective token-bucket capacity for the configured rate limit.
    ///
    /// Returns `0` when rate limiting is disabled (`rate_limit_rps == 0`);
    /// otherwise the configured burst, or the refill rate when the burst is
    /// zero (never less than one token).
    pub fn effective_rate_limit_burst(&self) -> u32 {
        if self.rate_limit_rps == 0 {
            0
        } else if self.rate_limit_burst == 0 {
            self.rate_limit_rps.max(1)
        } else {
            self.rate_limit_burst
        }
    }

    /// Job schedule expressed as (name, kind, period).
    pub fn job_schedule(&self) -> Vec<(&'static str, &'static str, i64)> {
        vec![
            ("metrics.flush", "metrics_flush", self.metrics_flush_secs),
            ("graph.checkpoint", "graph_checkpoint", self.checkpoint_secs),
            (
                "catalog.persist",
                "catalog_persist",
                self.catalog_persist_secs,
            ),
            ("retention.gc", "retention_gc", self.retention_secs),
        ]
    }

    /// Metric retention window as a duration.
    pub fn retention_window(&self) -> Duration {
        Duration::from_secs((self.retention_days.max(0) as u64) * 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a lookup closure over a fixed `(key, value)` table.
    fn config_from(pairs: &[(&str, &str)]) -> Result<ServerConfig, ConfigError> {
        ServerConfig::from_lookup(|key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        })
    }

    fn error_from(pairs: &[(&str, &str)]) -> ConfigError {
        config_from(pairs).expect_err("configuration should have been rejected")
    }

    #[test]
    fn defaults_match_the_documented_values() {
        let cfg = ServerConfig::from_lookup(|_| None).expect("defaults are valid");
        assert_eq!(cfg, ServerConfig::default());
        assert_eq!(cfg.data_dir, PathBuf::from("./netchronicle-data"));
        assert_eq!(cfg.bind, "127.0.0.1:8080");
        assert_eq!(cfg.anchor_stride, 8);
        assert_eq!(cfg.wal_sync, SyncMode::Deferred);
        assert_eq!(cfg.change_ring, 65_536);
        assert!(cfg.compress_metrics);
        assert!(cfg.workers);
        assert_eq!(cfg.worker_concurrency, 2);
        assert_eq!(cfg.max_body_bytes, 32 * 1024 * 1024);
        assert_eq!(cfg.default_limit, 1_000);
        assert_eq!(cfg.metrics_flush_secs, 10);
        assert_eq!(cfg.checkpoint_secs, 60);
        assert_eq!(cfg.catalog_persist_secs, 30);
        assert_eq!(cfg.retention_secs, 300);
        assert_eq!(cfg.retention_days, 7);
        assert_eq!(cfg.lease_ms, 15_000);
        assert_eq!(cfg.api_token, None);
        assert!(cfg.cors_origins.is_empty());
        assert_eq!(cfg.request_timeout_ms, 30_000);
        assert_eq!(cfg.rate_limit_rps, 0);
        assert_eq!(cfg.rate_limit_burst, 0);
        assert_eq!(cfg.max_in_flight, 0);
        assert_eq!(cfg.effective_rate_limit_burst(), 0);
    }

    #[test]
    fn every_field_has_an_environment_override() {
        let cfg = config_from(&[
            ("NC_DATA_DIR", "/srv/netchronicle"),
            ("NC_BIND", "0.0.0.0:9100"),
            ("NC_ANCHOR_STRIDE", "16"),
            ("NC_WAL_SYNC", "always"),
            ("NC_CHANGE_RING", "128"),
            ("NC_COMPRESS_METRICS", "false"),
            ("NC_WORKERS", "off"),
            ("NC_WORKER_CONCURRENCY", "4"),
            ("NC_MAX_BODY_BYTES", "4096"),
            ("NC_DEFAULT_LIMIT", "50"),
            ("NC_METRICS_FLUSH_SECS", "11"),
            ("NC_CHECKPOINT_SECS", "61"),
            ("NC_CATALOG_PERSIST_SECS", "31"),
            ("NC_RETENTION_SECS", "301"),
            ("NC_RETENTION_DAYS", "0"),
            ("NC_LEASE_MS", "2000"),
            ("NC_API_TOKEN", "  s3cr3t-token  "),
            (
                "NC_CORS_ORIGINS",
                " https://Console.Example/ , http://localhost:5173, https://console.example ",
            ),
            ("NC_REQUEST_TIMEOUT_MS", "1200"),
            ("NC_RATE_LIMIT_RPS", "25"),
            ("NC_RATE_LIMIT_BURST", "60"),
            ("NC_MAX_IN_FLIGHT", "16"),
        ])
        .expect("all values are valid");

        assert_eq!(cfg.data_dir, PathBuf::from("/srv/netchronicle"));
        assert_eq!(cfg.bind, "0.0.0.0:9100");
        assert_eq!(cfg.anchor_stride, 16);
        assert_eq!(cfg.wal_sync, SyncMode::Always);
        assert_eq!(cfg.change_ring, 128);
        assert!(!cfg.compress_metrics);
        assert!(!cfg.workers);
        assert_eq!(cfg.worker_concurrency, 4);
        assert_eq!(cfg.max_body_bytes, 4096);
        assert_eq!(cfg.default_limit, 50);
        assert_eq!(cfg.metrics_flush_secs, 11);
        assert_eq!(cfg.checkpoint_secs, 61);
        assert_eq!(cfg.catalog_persist_secs, 31);
        assert_eq!(cfg.retention_secs, 301);
        assert_eq!(cfg.retention_days, 0);
        assert_eq!(cfg.lease_ms, 2000);
        assert_eq!(cfg.api_token.as_deref(), Some("s3cr3t-token"));
        assert_eq!(
            cfg.cors_origins,
            ["https://console.example", "http://localhost:5173"]
        );
        assert_eq!(cfg.request_timeout_ms, 1200);
        assert_eq!(cfg.rate_limit_rps, 25);
        assert_eq!(cfg.rate_limit_burst, 60);
        assert_eq!(cfg.max_in_flight, 16);
        assert_eq!(cfg.effective_rate_limit_burst(), 60);
    }

    #[test]
    fn boolean_spellings_are_tolerant_but_strict() {
        for raw in ["true", "TRUE", " True ", "1", "yes", "YES", "on", "On"] {
            let cfg = config_from(&[("NC_WORKERS", raw), ("NC_COMPRESS_METRICS", raw)])
                .unwrap_or_else(|err| panic!("{raw:?} should be true: {err}"));
            assert!(cfg.workers, "{raw:?} => workers true");
            assert!(cfg.compress_metrics, "{raw:?} => compress_metrics true");
        }
        for raw in ["false", "FALSE", " false ", "0", "no", "NO", "off", "OFF"] {
            let cfg = config_from(&[("NC_WORKERS", raw), ("NC_COMPRESS_METRICS", raw)])
                .unwrap_or_else(|err| panic!("{raw:?} should be false: {err}"));
            assert!(!cfg.workers, "{raw:?} => workers false");
            assert!(!cfg.compress_metrics, "{raw:?} => compress_metrics false");
        }
        for raw in ["maybe", "2", "truthy", "y", "n", "enabled", "disabled"] {
            for key in ["NC_WORKERS", "NC_COMPRESS_METRICS"] {
                let err = error_from(&[(key, raw)]);
                assert_eq!(err.key(), key, "{raw:?} must name {key}");
                assert!(
                    err.to_string().contains("boolean"),
                    "{raw:?} should explain the boolean expectation: {err}"
                );
            }
        }
    }

    #[test]
    fn wal_sync_accepts_only_always_or_deferred() {
        assert_eq!(
            config_from(&[("NC_WAL_SYNC", "always")]).unwrap().wal_sync,
            SyncMode::Always
        );
        assert_eq!(
            config_from(&[("NC_WAL_SYNC", " ALWAYS ")])
                .unwrap()
                .wal_sync,
            SyncMode::Always
        );
        assert_eq!(
            config_from(&[("NC_WAL_SYNC", "Deferred")])
                .unwrap()
                .wal_sync,
            SyncMode::Deferred
        );
        for raw in ["bogus", "true", "1", "fsync", "always-ish"] {
            let err = error_from(&[("NC_WAL_SYNC", raw)]);
            assert_eq!(err.key(), "NC_WAL_SYNC");
            assert!(err.to_string().contains("always"));
            assert!(err.to_string().contains("deferred"));
        }
    }

    #[test]
    fn empty_and_whitespace_values_fall_back_to_defaults() {
        let cfg = config_from(&[
            ("NC_DATA_DIR", "   "),
            ("NC_BIND", " "),
            ("NC_ANCHOR_STRIDE", ""),
            ("NC_WAL_SYNC", "\t"),
            ("NC_CHANGE_RING", " "),
            ("NC_COMPRESS_METRICS", ""),
            ("NC_WORKERS", "  "),
            ("NC_WORKER_CONCURRENCY", ""),
            ("NC_MAX_BODY_BYTES", ""),
            ("NC_DEFAULT_LIMIT", " "),
            ("NC_METRICS_FLUSH_SECS", ""),
            ("NC_CHECKPOINT_SECS", ""),
            ("NC_CATALOG_PERSIST_SECS", ""),
            ("NC_RETENTION_SECS", ""),
            ("NC_RETENTION_DAYS", ""),
            ("NC_LEASE_MS", ""),
            ("NC_API_TOKEN", " \t "),
            ("NC_CORS_ORIGINS", " , "),
            ("NC_REQUEST_TIMEOUT_MS", ""),
            ("NC_RATE_LIMIT_RPS", ""),
            ("NC_RATE_LIMIT_BURST", ""),
            ("NC_MAX_IN_FLIGHT", ""),
        ])
        .expect("blank values mean unset");
        assert_eq!(cfg, ServerConfig::default());
    }

    #[test]
    fn numeric_spellings_are_strict() {
        for raw in ["abc", "1.5", "1_000", "", " 64x"] {
            if raw.trim().is_empty() {
                continue;
            }
            let err = error_from(&[("NC_ANCHOR_STRIDE", raw)]);
            assert_eq!(err.key(), "NC_ANCHOR_STRIDE");
            assert!(
                err.to_string().contains("1..=1024"),
                "error should name the range: {err}"
            );
        }
        for raw in ["-1", "0", "1025", "99999999999999999999999"] {
            let err = error_from(&[("NC_ANCHOR_STRIDE", raw)]);
            assert_eq!(err.key(), "NC_ANCHOR_STRIDE");
            assert!(err.to_string().contains("1..=1024"), "{err}");
        }
    }

    #[test]
    fn anchor_stride_range_accepts_both_boundaries() {
        assert_eq!(
            config_from(&[("NC_ANCHOR_STRIDE", "1")])
                .unwrap()
                .anchor_stride,
            1
        );
        assert_eq!(
            config_from(&[("NC_ANCHOR_STRIDE", "1024")])
                .unwrap()
                .anchor_stride,
            1024
        );
    }

    #[test]
    fn out_of_range_numbers_are_rejected_with_the_range() {
        let cases: [(&str, &str, &str); 23] = [
            ("NC_CHANGE_RING", "0", "1..=1048576"),
            ("NC_CHANGE_RING", "1048577", "1..=1048576"),
            ("NC_WORKER_CONCURRENCY", "0", "1..=1024"),
            ("NC_WORKER_CONCURRENCY", "1025", "1..=1024"),
            ("NC_MAX_BODY_BYTES", "0", "1..=1073741824"),
            ("NC_MAX_BODY_BYTES", "1073741825", "1..=1073741824"),
            ("NC_DEFAULT_LIMIT", "0", "1..=100000"),
            ("NC_DEFAULT_LIMIT", "100001", "1..=100000"),
            ("NC_METRICS_FLUSH_SECS", "0", "1..=86400"),
            ("NC_CHECKPOINT_SECS", "86401", "1..=86400"),
            ("NC_LEASE_MS", "49", "50..=3600000"),
            ("NC_REQUEST_TIMEOUT_MS", "-1", "0..=3600000"),
            ("NC_REQUEST_TIMEOUT_MS", "3600001", "0..=3600000"),
            ("NC_REQUEST_TIMEOUT_MS", "nope", "0..=3600000"),
            ("NC_RATE_LIMIT_RPS", "-1", "0..=100000"),
            ("NC_RATE_LIMIT_RPS", "100001", "0..=100000"),
            ("NC_RATE_LIMIT_RPS", "1.5", "0..=100000"),
            ("NC_RATE_LIMIT_BURST", "-1", "0..=1000000"),
            ("NC_RATE_LIMIT_BURST", "1000001", "0..=1000000"),
            ("NC_RATE_LIMIT_BURST", "x", "0..=1000000"),
            ("NC_MAX_IN_FLIGHT", "-1", "0..=100000"),
            ("NC_MAX_IN_FLIGHT", "100001", "0..=100000"),
            ("NC_MAX_IN_FLIGHT", "many", "0..=100000"),
        ];
        for (key, raw, range) in cases {
            let err = error_from(&[(key, raw)]);
            assert_eq!(err.key(), key);
            assert!(
                err.to_string().contains(range),
                "{key}={raw} should name {range}: {err}"
            );
        }
    }

    #[test]
    fn remaining_ranges_accept_their_defaults_and_boundaries() {
        let cases: [(&str, &str); 8] = [
            ("NC_CHANGE_RING", "1"),
            ("NC_CHANGE_RING", "1048576"),
            ("NC_WORKER_CONCURRENCY", "1"),
            ("NC_WORKER_CONCURRENCY", "1024"),
            ("NC_MAX_BODY_BYTES", "1"),
            ("NC_MAX_BODY_BYTES", "1073741824"),
            ("NC_DEFAULT_LIMIT", "1"),
            ("NC_DEFAULT_LIMIT", "100000"),
        ];
        for (key, raw) in cases {
            config_from(&[(key, raw)])
                .unwrap_or_else(|err| panic!("{key}={raw} should be accepted: {err}"));
        }
        assert_eq!(
            config_from(&[("NC_METRICS_FLUSH_SECS", "1")])
                .unwrap()
                .metrics_flush_secs,
            1
        );
        assert_eq!(
            config_from(&[("NC_METRICS_FLUSH_SECS", "86400")])
                .unwrap()
                .metrics_flush_secs,
            86_400
        );
        assert_eq!(
            config_from(&[("NC_CHECKPOINT_SECS", "86400")])
                .unwrap()
                .checkpoint_secs,
            86_400
        );
        assert_eq!(
            config_from(&[("NC_CATALOG_PERSIST_SECS", "1")])
                .unwrap()
                .catalog_persist_secs,
            1
        );
        assert_eq!(
            config_from(&[("NC_RETENTION_SECS", "86400")])
                .unwrap()
                .retention_secs,
            86_400
        );
        assert_eq!(
            config_from(&[("NC_RETENTION_DAYS", "0")])
                .unwrap()
                .retention_days,
            0
        );
        assert_eq!(
            config_from(&[("NC_RETENTION_DAYS", "3650")])
                .unwrap()
                .retention_days,
            3_650
        );
        assert_eq!(config_from(&[("NC_LEASE_MS", "50")]).unwrap().lease_ms, 50);
        assert_eq!(
            config_from(&[("NC_LEASE_MS", "3600000")]).unwrap().lease_ms,
            3_600_000
        );
        for (key, raw) in [
            ("NC_RETENTION_DAYS", "-1"),
            ("NC_RETENTION_DAYS", "3651"),
            ("NC_CHECKPOINT_SECS", "0"),
            ("NC_CATALOG_PERSIST_SECS", "0"),
            ("NC_RETENTION_SECS", "0"),
            ("NC_LEASE_MS", "3600001"),
        ] {
            let err = error_from(&[(key, raw)]);
            assert_eq!(err.key(), key, "{key}={raw}");
        }
    }

    #[test]
    fn bind_must_be_a_socket_address() {
        let cfg = config_from(&[("NC_BIND", " 0.0.0.0:9100 ")]).unwrap();
        assert_eq!(cfg.bind, "0.0.0.0:9100");
        let cfg = config_from(&[("NC_BIND", "[::1]:8080")]).unwrap();
        assert_eq!(cfg.bind, "[::1]:8080");
        for raw in [
            "not-an-address",
            "127.0.0.1",
            "localhost:8080",
            "127.0.0.1:99999",
        ] {
            let err = error_from(&[("NC_BIND", raw)]);
            assert_eq!(err.key(), "NC_BIND");
            assert!(err.to_string().contains("socket address"), "{err}");
        }
    }

    #[test]
    fn validate_rejects_programmatic_out_of_range_values() {
        let cfg = ServerConfig {
            anchor_stride: 0,
            ..ServerConfig::default()
        };
        let err = cfg
            .validate()
            .expect_err("0 anchor stride must be rejected");
        assert_eq!(err.key(), "NC_ANCHOR_STRIDE");
        assert!(err.to_string().contains("1..=1024"));

        let cfg = ServerConfig {
            worker_concurrency: 4096,
            ..ServerConfig::default()
        };
        assert_eq!(cfg.validate().unwrap_err().key(), "NC_WORKER_CONCURRENCY");

        let cfg = ServerConfig {
            bind: "localhost:8080".to_string(),
            ..ServerConfig::default()
        };
        assert_eq!(cfg.validate().unwrap_err().key(), "NC_BIND");

        let cfg = ServerConfig {
            data_dir: PathBuf::new(),
            ..ServerConfig::default()
        };
        assert_eq!(cfg.validate().unwrap_err().key(), "NC_DATA_DIR");

        ServerConfig::default().validate().expect("defaults valid");
    }

    #[test]
    fn retention_window_and_job_schedule_follow_the_config() {
        let mut cfg = ServerConfig::default();
        assert_eq!(cfg.retention_window(), Duration::from_secs(7 * 86_400));
        cfg.retention_days = 0;
        assert_eq!(cfg.retention_window(), Duration::from_secs(0));
        cfg.metrics_flush_secs = 11;
        cfg.checkpoint_secs = 61;
        cfg.catalog_persist_secs = 31;
        cfg.retention_secs = 301;
        assert_eq!(
            cfg.job_schedule(),
            vec![
                ("metrics.flush", "metrics_flush", 11),
                ("graph.checkpoint", "graph_checkpoint", 61),
                ("catalog.persist", "catalog_persist", 31),
                ("retention.gc", "retention_gc", 301),
            ]
        );
    }

    #[test]
    fn api_token_is_trimmed_and_errors_never_echo_it() {
        let cfg = config_from(&[("NC_API_TOKEN", "  bearer-secret-123  ")]).unwrap();
        assert_eq!(cfg.api_token.as_deref(), Some("bearer-secret-123"));
        assert_eq!(
            config_from(&[("NC_API_TOKEN", "   ")]).unwrap().api_token,
            None
        );
        assert_eq!(
            config_from(&[("NC_API_TOKEN", "")]).unwrap().api_token,
            None
        );

        for raw in [
            "secret value",
            "secret\ttab",
            "secret\nbreak",
            "secret\0byte",
        ] {
            let err = error_from(&[("NC_API_TOKEN", raw)]);
            assert_eq!(err.key(), "NC_API_TOKEN");
            assert_eq!(err.value(), "<redacted>");
            let message = err.to_string();
            assert!(message.contains("NC_API_TOKEN"), "{message}");
            assert!(message.contains("<redacted>"), "{message}");
            assert!(
                !message.contains("secret"),
                "token material must not leak into the error: {message}"
            );
        }

        let longest = "a".repeat(API_TOKEN_MAX_BYTES);
        assert_eq!(
            config_from(&[("NC_API_TOKEN", &longest)])
                .unwrap()
                .api_token
                .as_deref(),
            Some(longest.as_str())
        );

        let too_long = "b".repeat(API_TOKEN_MAX_BYTES + 1);
        let err = error_from(&[("NC_API_TOKEN", &too_long)]);
        assert_eq!(err.key(), "NC_API_TOKEN");
        assert_eq!(err.value(), "<redacted>");
        let message = err.to_string();
        assert!(message.contains("4096"), "{message}");
        assert!(
            !message.contains(&"b".repeat(64)),
            "a long token must not leak into the error: {message}"
        );
    }

    #[test]
    fn cors_origins_are_normalized_deduplicated_and_strict() {
        let cfg = config_from(&[(
            "NC_CORS_ORIGINS",
            " https://Console.Example/ , http://localhost:5173, https://console.example,*, \
             http://host:80, https://host:443, http://[::1]:3000/, , ",
        )])
        .unwrap();
        assert_eq!(
            cfg.cors_origins,
            [
                "https://console.example",
                "http://localhost:5173",
                "*",
                "http://host",
                "https://host",
                "http://[::1]:3000",
            ]
        );
        assert_eq!(
            config_from(&[("NC_CORS_ORIGINS", "*")])
                .unwrap()
                .cors_origins,
            ["*"]
        );
        assert!(config_from(&[("NC_CORS_ORIGINS", " , ")])
            .unwrap()
            .cors_origins
            .is_empty());

        for raw in [
            "console.example",
            "ftp://console.example",
            "https://console.example/path",
            "https://console.example?x=1",
            "https://console.example#frag",
            "https://user@console.example",
            "https://",
            "http://host:",
            "https://console.example//",
            "https://console.example:99999",
            " https://console.example/app ",
        ] {
            let err = error_from(&[("NC_CORS_ORIGINS", raw)]);
            assert_eq!(err.key(), "NC_CORS_ORIGINS", "{raw:?}");
            assert!(
                err.to_string().contains("origin"),
                "error should explain the origin expectation: {err}"
            );
        }
    }

    #[test]
    fn security_numeric_knobs_accept_boundaries_and_effective_burst_follows_rps() {
        for (key, raw) in [
            ("NC_REQUEST_TIMEOUT_MS", "0"),
            ("NC_REQUEST_TIMEOUT_MS", "3600000"),
            ("NC_RATE_LIMIT_RPS", "0"),
            ("NC_RATE_LIMIT_RPS", "100000"),
            ("NC_RATE_LIMIT_BURST", "0"),
            ("NC_RATE_LIMIT_BURST", "1000000"),
            ("NC_MAX_IN_FLIGHT", "0"),
            ("NC_MAX_IN_FLIGHT", "100000"),
        ] {
            config_from(&[(key, raw)])
                .unwrap_or_else(|err| panic!("{key}={raw} should be accepted: {err}"));
        }
        assert_eq!(
            config_from(&[("NC_REQUEST_TIMEOUT_MS", "0")])
                .unwrap()
                .request_timeout_ms,
            0
        );
        assert_eq!(
            config_from(&[("NC_REQUEST_TIMEOUT_MS", "3600000")])
                .unwrap()
                .request_timeout_ms,
            3_600_000
        );

        let rps_only = config_from(&[("NC_RATE_LIMIT_RPS", "10")]).unwrap();
        assert_eq!(rps_only.effective_rate_limit_burst(), 10);
        let explicit_burst =
            config_from(&[("NC_RATE_LIMIT_RPS", "10"), ("NC_RATE_LIMIT_BURST", "25")]).unwrap();
        assert_eq!(explicit_burst.effective_rate_limit_burst(), 25);
        let disabled = config_from(&[("NC_RATE_LIMIT_BURST", "25")]).unwrap();
        assert_eq!(disabled.effective_rate_limit_burst(), 0);
    }

    #[test]
    fn validate_rejects_programmatic_security_out_of_range_values() {
        let cases: [(&str, ServerConfig); 4] = [
            (
                "NC_REQUEST_TIMEOUT_MS",
                ServerConfig {
                    request_timeout_ms: 3_600_001,
                    ..ServerConfig::default()
                },
            ),
            (
                "NC_RATE_LIMIT_RPS",
                ServerConfig {
                    rate_limit_rps: 100_001,
                    ..ServerConfig::default()
                },
            ),
            (
                "NC_RATE_LIMIT_BURST",
                ServerConfig {
                    rate_limit_burst: 1_000_001,
                    ..ServerConfig::default()
                },
            ),
            (
                "NC_MAX_IN_FLIGHT",
                ServerConfig {
                    max_in_flight: 100_001,
                    ..ServerConfig::default()
                },
            ),
        ];
        for (key, cfg) in cases {
            assert_eq!(cfg.validate().unwrap_err().key(), key);
        }

        let err = ServerConfig {
            api_token: Some("token with space".to_string()),
            ..ServerConfig::default()
        }
        .validate()
        .unwrap_err();
        assert_eq!(err.key(), "NC_API_TOKEN");
        assert!(!err.to_string().contains("token with space"));

        let err = ServerConfig {
            cors_origins: vec!["https://console.example/path".to_string()],
            ..ServerConfig::default()
        }
        .validate()
        .unwrap_err();
        assert_eq!(err.key(), "NC_CORS_ORIGINS");

        ServerConfig {
            api_token: Some("secret".to_string()),
            cors_origins: vec!["https://console.example/".to_string(), "*".to_string()],
            request_timeout_ms: 0,
            rate_limit_rps: 100_000,
            rate_limit_burst: 1_000_000,
            max_in_flight: 100_000,
            ..ServerConfig::default()
        }
        .validate()
        .expect("valid security settings should pass validation");
    }
}
