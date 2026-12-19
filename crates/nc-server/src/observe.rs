//! Runtime observability: request/job metrics, rate limiting and the
//! Prometheus text exposition served at `GET /metrics`.
//!
//! All counters live in bounded maps keyed by low-cardinality labels:
//!
//! * HTTP: `(method, route template, status)` and `(method, route template)`;
//!   unmatched paths collapse to `"unmatched"` and never use the raw path;
//! * queries: a fixed list of read/query route templates;
//! * jobs: registered job names (unknown names collapse to `"other"`) and the
//!   terminal status `succeeded`/`failed` (anything else becomes `"other"`).
//!
//! The per-IP rate limiter is a token bucket. Buckets are bounded to
//! [`MAX_RATE_ENTRIES`] entries: idle buckets are pruned first, then the least
//! recently refilled bucket is evicted when a new peer arrives at the cap.
//! Peer keys are IP strings (or `"unknown"` when no `ConnectInfo` is present,
//! as in oneshot tests).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::config::ServerConfig;
use crate::state::AppState;

/// Fixed set of read/query routes exported as `netchronicle_query_duration_seconds`.
pub const QUERY_ROUTES: [&str; 9] = [
    "/v1/graph/as-of",
    "/v1/graph/during",
    "/v1/graph/diff",
    "/v1/query/traverse",
    "/v1/query/path",
    "/v1/entities/{kind}/{key}/history",
    "/v1/relations/{id}/metrics",
    "/v1/changes",
    "/v1/changes/stream",
];

/// True when a matched route template is one of [`QUERY_ROUTES`].
pub fn is_query_route(route: &str) -> bool {
    QUERY_ROUTES.contains(&route)
}

/// Maximum number of per-peer token buckets retained before pruning.
pub const MAX_RATE_ENTRIES: usize = 4096;

/// Buckets idle for longer than this are pruned when the map is at capacity.
const RATE_IDLE_TTL: Duration = Duration::from_secs(300);

/// Outcome of one rate-limit check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateDecision {
    /// Whether the request may proceed.
    pub allowed: bool,
    /// Whole tokens left after this request (`0` when rejected).
    pub remaining: u32,
    /// Whole seconds to wait before retrying (`0` when allowed).
    pub retry_after_secs: u64,
}

/// One per-peer token bucket.
#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: f64,
    last_refill: Instant,
}

/// Per-peer token-bucket rate limiter.
struct RateLimiter {
    rps: u32,
    capacity: u32,
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl RateLimiter {
    fn new(rps: u32, capacity: u32) -> Self {
        RateLimiter {
            rps: rps.max(1),
            capacity: capacity.max(1),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    fn check(&self, peer: &str) -> RateDecision {
        self.check_at(peer, Instant::now())
    }

    fn check_at(&self, peer: &str, now: Instant) -> RateDecision {
        let mut buckets = self.buckets.lock();
        if !buckets.contains_key(peer) && buckets.len() >= MAX_RATE_ENTRIES {
            Self::prune(&mut buckets, now);
        }
        let bucket = buckets.entry(peer.to_string()).or_insert(Bucket {
            tokens: f64::from(self.capacity),
            last_refill: now,
        });
        let elapsed = now
            .saturating_duration_since(bucket.last_refill)
            .as_secs_f64();
        if elapsed > 0.0 {
            bucket.tokens =
                (bucket.tokens + elapsed * f64::from(self.rps)).min(f64::from(self.capacity));
            bucket.last_refill = now;
        }
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            RateDecision {
                allowed: true,
                remaining: bucket.tokens.floor() as u32,
                retry_after_secs: 0,
            }
        } else {
            let missing = 1.0 - bucket.tokens;
            let wait = (missing / f64::from(self.rps)).ceil().max(1.0) as u64;
            RateDecision {
                allowed: false,
                remaining: 0,
                retry_after_secs: wait,
            }
        }
    }

    /// Keeps the bucket map bounded: drop idle entries, then evict the least
    /// recently refilled entries until there is room for the new peer.
    fn prune(buckets: &mut HashMap<String, Bucket>, now: Instant) {
        buckets
            .retain(|_, bucket| now.saturating_duration_since(bucket.last_refill) < RATE_IDLE_TTL);
        while buckets.len() >= MAX_RATE_ENTRIES {
            let oldest = buckets
                .iter()
                .min_by_key(|(_, bucket)| bucket.last_refill)
                .map(|(peer, _)| peer.clone());
            match oldest {
                Some(peer) => {
                    buckets.remove(&peer);
                }
                None => break,
            }
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.buckets.lock().len()
    }
}

/// Cumulative HTTP duration/count pair.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct DurationStat {
    count: u64,
    sum_seconds: f64,
}

impl DurationStat {
    fn observe(&mut self, elapsed: Duration) {
        self.count = self.count.saturating_add(1);
        self.sum_seconds += elapsed.as_secs_f64();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct HttpRouteKey {
    method: String,
    route: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct HttpRequestKey {
    method: String,
    route: String,
    status: u16,
}

/// Thread-safe in-process runtime counters behind `/metrics`.
pub struct RuntimeMetrics {
    http_requests: Mutex<BTreeMap<HttpRequestKey, u64>>,
    http_durations: Mutex<BTreeMap<HttpRouteKey, DurationStat>>,
    in_flight: AtomicI64,
    query_durations: Mutex<BTreeMap<String, DurationStat>>,
    job_runs: Mutex<BTreeMap<(String, String), u64>>,
    job_durations: Mutex<BTreeMap<String, DurationStat>>,
}

impl RuntimeMetrics {
    fn new(known_jobs: &BTreeSet<String>) -> Self {
        let mut query_durations = BTreeMap::new();
        for route in QUERY_ROUTES {
            query_durations.insert(route.to_string(), DurationStat::default());
        }
        let mut job_runs = BTreeMap::new();
        let mut job_durations = BTreeMap::new();
        for job in known_jobs {
            for status in ["succeeded", "failed"] {
                job_runs.insert((job.clone(), status.to_string()), 0);
            }
            job_durations.insert(job.clone(), DurationStat::default());
        }
        RuntimeMetrics {
            http_requests: Mutex::new(BTreeMap::new()),
            http_durations: Mutex::new(BTreeMap::new()),
            in_flight: AtomicI64::new(0),
            query_durations: Mutex::new(query_durations),
            job_runs: Mutex::new(job_runs),
            job_durations: Mutex::new(job_durations),
        }
    }

    /// Increments the in-flight gauge; the returned guard decrements it on drop.
    pub fn request_started(&self) -> InFlightGuard<'_> {
        self.in_flight.fetch_add(1, Ordering::Relaxed);
        InFlightGuard {
            gauge: &self.in_flight,
        }
    }

    /// Records one finished HTTP request.
    pub fn record_http(&self, method: &str, route: &str, status: u16, elapsed: Duration) {
        let request_key = HttpRequestKey {
            method: method.to_string(),
            route: route.to_string(),
            status,
        };
        *self.http_requests.lock().entry(request_key).or_insert(0) += 1;
        let route_key = HttpRouteKey {
            method: method.to_string(),
            route: route.to_string(),
        };
        self.http_durations
            .lock()
            .entry(route_key)
            .or_default()
            .observe(elapsed);
        if is_query_route(route) {
            self.query_durations
                .lock()
                .entry(route.to_string())
                .or_default()
                .observe(elapsed);
        }
    }

    /// Records one finished job run. `job` and `status` must already be
    /// normalized to bounded values.
    fn record_job(&self, job: &str, status: &str, elapsed: Duration) {
        *self
            .job_runs
            .lock()
            .entry((job.to_string(), status.to_string()))
            .or_insert(0) += 1;
        self.job_durations
            .lock()
            .entry(job.to_string())
            .or_default()
            .observe(elapsed);
    }

    /// Current number of in-flight requests (never negative).
    pub fn in_flight(&self) -> i64 {
        self.in_flight.load(Ordering::Relaxed).max(0)
    }
}

/// Decrements the in-flight gauge when dropped, including on early errors and
/// timeouts.
pub struct InFlightGuard<'a> {
    gauge: &'a AtomicI64,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.gauge.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Shared runtime protection + metrics state owned by [`AppState`].
pub struct RuntimeObservability {
    metrics: RuntimeMetrics,
    rate_limiter: Option<RateLimiter>,
    concurrency: Option<Arc<Semaphore>>,
    known_jobs: BTreeSet<String>,
}

impl RuntimeObservability {
    /// Builds the runtime state from the effective configuration.
    pub fn new(config: &ServerConfig) -> Self {
        let known_jobs: BTreeSet<String> = config
            .job_schedule()
            .iter()
            .map(|(name, _, _)| (*name).to_string())
            .collect();
        let burst = config.effective_rate_limit_burst();
        let rate_limiter = if config.rate_limit_rps > 0 {
            Some(RateLimiter::new(config.rate_limit_rps, burst))
        } else {
            None
        };
        let concurrency = if config.max_in_flight > 0 {
            Some(Arc::new(Semaphore::new(config.max_in_flight as usize)))
        } else {
            None
        };
        RuntimeObservability {
            metrics: RuntimeMetrics::new(&known_jobs),
            rate_limiter,
            concurrency,
            known_jobs,
        }
    }

    /// The runtime counters.
    pub fn metrics(&self) -> &RuntimeMetrics {
        &self.metrics
    }

    /// Consumes one token for `peer`; always allowed when rate limiting is off.
    pub fn rate_limit(&self, peer: &str) -> RateDecision {
        match self.rate_limiter.as_ref() {
            Some(limiter) => limiter.check(peer),
            None => RateDecision {
                allowed: true,
                remaining: 0,
                retry_after_secs: 0,
            },
        }
    }

    /// Tries to take one concurrency permit; `None` means overloaded.
    ///
    /// Returns `None` only when a limit is configured and exhausted. When no
    /// limit is configured this returns `None` too; callers must check
    /// [`Self::concurrency_enabled`] first.
    pub fn try_acquire_permit(&self) -> Option<OwnedSemaphorePermit> {
        self.concurrency.as_ref()?.clone().try_acquire_owned().ok()
    }

    /// True when a maximum in-flight limit is configured.
    pub fn concurrency_enabled(&self) -> bool {
        self.concurrency.is_some()
    }

    /// Records a terminal job outcome with bounded job/status labels.
    pub fn record_job(&self, job: &str, status: &str, elapsed: Duration) {
        let job = if self.known_jobs.contains(job) {
            job
        } else {
            "other"
        };
        let status = match status {
            "succeeded" | "failed" => status,
            _ => "other",
        };
        self.metrics.record_job(job, status, elapsed);
    }
}

fn escape_label(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn format_float(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let fixed = format!("{value:.9}");
    let trimmed = fixed.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn push_help_type(out: &mut String, name: &str, help: &str, kind: &str) {
    out.push_str("# HELP ");
    out.push_str(name);
    out.push(' ');
    out.push_str(help);
    out.push('\n');
    out.push_str("# TYPE ");
    out.push_str(name);
    out.push(' ');
    out.push_str(kind);
    out.push('\n');
}

fn push_sample(out: &mut String, name: &str, labels: &[(&str, &str)], value: &str) {
    out.push_str(name);
    if !labels.is_empty() {
        out.push('{');
        for (index, (key, value)) in labels.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(key);
            out.push_str("=\"");
            out.push_str(&escape_label(value));
            out.push('"');
        }
        out.push('}');
    }
    out.push(' ');
    out.push_str(value);
    out.push('\n');
}

fn push_summary(
    out: &mut String,
    name: &str,
    help: &str,
    label_names: &[&str],
    samples: impl IntoIterator<Item = (Vec<(String, String)>, DurationStat)>,
) {
    push_help_type(out, name, help, "summary");
    for (labels, stat) in samples {
        let pairs: Vec<(&str, &str)> = label_names
            .iter()
            .zip(labels.iter())
            .map(|(name, (_, value))| (*name, value.as_str()))
            .collect();
        push_sample(
            out,
            &format!("{name}_sum"),
            &pairs,
            &format_float(stat.sum_seconds),
        );
        push_sample(
            out,
            &format!("{name}_count"),
            &pairs,
            &stat.count.to_string(),
        );
    }
}

/// Renders the Prometheus text exposition for `GET /metrics`.
///
/// The document is deterministic (sorted series), uses `# HELP`/`# TYPE`
/// metadata for every family, and is newline-terminated.
pub fn render_prometheus(state: &AppState) -> String {
    let stats = state.db.stats();
    let recovery_healthy = state.db.metrics_recovery().healthy();
    let metrics = state.observe.metrics();
    let http_requests = metrics.http_requests.lock().clone();
    let http_durations = metrics.http_durations.lock().clone();
    let query_durations = metrics.query_durations.lock().clone();
    let job_runs = metrics.job_runs.lock().clone();
    let job_durations = metrics.job_durations.lock().clone();
    let in_flight = metrics.in_flight();
    let uptime_seconds = state.uptime_seconds();

    let mut out = String::new();

    push_help_type(
        &mut out,
        "netchronicle_build_info",
        "NetChronicle build information.",
        "gauge",
    );
    push_sample(
        &mut out,
        "netchronicle_build_info",
        &[("version", nc_core::VERSION)],
        "1",
    );

    push_help_type(
        &mut out,
        "netchronicle_uptime_seconds",
        "Process uptime in seconds.",
        "gauge",
    );
    push_sample(
        &mut out,
        "netchronicle_uptime_seconds",
        &[],
        &uptime_seconds.to_string(),
    );

    push_help_type(
        &mut out,
        "netchronicle_http_requests_total",
        "Total HTTP requests handled, by method, matched route and status.",
        "counter",
    );
    for (key, count) in &http_requests {
        push_sample(
            &mut out,
            "netchronicle_http_requests_total",
            &[
                ("method", key.method.as_str()),
                ("route", key.route.as_str()),
                ("status", &key.status.to_string()),
            ],
            &count.to_string(),
        );
    }

    push_summary(
        &mut out,
        "netchronicle_http_request_duration_seconds",
        "HTTP request duration in seconds, by method and matched route.",
        &["method", "route"],
        http_durations.into_iter().map(|(key, stat)| {
            (
                vec![
                    ("method".to_string(), key.method),
                    ("route".to_string(), key.route),
                ],
                stat,
            )
        }),
    );

    push_help_type(
        &mut out,
        "netchronicle_http_requests_in_flight",
        "HTTP requests currently being handled.",
        "gauge",
    );
    push_sample(
        &mut out,
        "netchronicle_http_requests_in_flight",
        &[],
        &in_flight.to_string(),
    );

    push_summary(
        &mut out,
        "netchronicle_query_duration_seconds",
        "Read/query request duration in seconds, by query route.",
        &["route"],
        query_durations
            .into_iter()
            .map(|(route, stat)| (vec![("route".to_string(), route)], stat)),
    );

    push_help_type(
        &mut out,
        "netchronicle_job_runs_total",
        "Total terminal job runs, by job name and status.",
        "counter",
    );
    for ((job, status), count) in &job_runs {
        push_sample(
            &mut out,
            "netchronicle_job_runs_total",
            &[("job", job.as_str()), ("status", status.as_str())],
            &count.to_string(),
        );
    }

    push_summary(
        &mut out,
        "netchronicle_job_duration_seconds",
        "Job execution duration in seconds, by job name.",
        &["job"],
        job_durations
            .into_iter()
            .map(|(job, stat)| (vec![("job".to_string(), job)], stat)),
    );

    let gauges: [(&str, &str, u64); 6] = [
        (
            "netchronicle_graph_entities",
            "Vertices ever seen in the graph.",
            stats.entities as u64,
        ),
        (
            "netchronicle_graph_relations",
            "Relations ever seen in the graph.",
            stats.relations as u64,
        ),
        (
            "netchronicle_graph_versions",
            "Total graph versions across all chains.",
            stats.versions,
        ),
        (
            "netchronicle_graph_anchors",
            "Full-snapshot graph anchor versions.",
            stats.anchors,
        ),
        (
            "netchronicle_graph_commit_seq",
            "Current graph commit sequence.",
            stats.commit_seq,
        ),
        (
            "netchronicle_graph_wal_bytes",
            "Bytes currently held by the graph write-ahead log.",
            stats.wal_bytes,
        ),
    ];
    for (name, help, value) in gauges {
        push_help_type(&mut out, name, help, "gauge");
        push_sample(&mut out, name, &[], &value.to_string());
    }

    let metric_gauges: [(&str, &str, u64); 4] = [
        (
            "netchronicle_metric_series",
            "Live metric series.",
            stats.series as u64,
        ),
        (
            "netchronicle_metric_segments",
            "Sealed metric segments on disk.",
            stats.segments as u64,
        ),
        (
            "netchronicle_metric_buffered_points",
            "Metric points buffered but not yet sealed.",
            stats.buffered_points as u64,
        ),
        (
            "netchronicle_metric_segment_bytes",
            "Bytes held by metric segment files.",
            stats.segment_bytes,
        ),
    ];
    for (name, help, value) in metric_gauges {
        push_help_type(&mut out, name, help, "gauge");
        push_sample(&mut out, name, &[], &value.to_string());
    }

    push_help_type(
        &mut out,
        "netchronicle_metrics_recovery_healthy",
        "Whether startup metric reconciliation reported no issues (1 = healthy).",
        "gauge",
    );
    push_sample(
        &mut out,
        "netchronicle_metrics_recovery_healthy",
        &[],
        if recovery_healthy { "1" } else { "0" },
    );

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_bucket_allows_burst_then_limits_and_refills_over_time() {
        let limiter = RateLimiter::new(2, 2);
        let t0 = Instant::now();
        let first = limiter.check_at("peer-a", t0);
        assert!(first.allowed);
        assert_eq!(first.remaining, 1);
        let second = limiter.check_at("peer-a", t0);
        assert!(second.allowed);
        assert_eq!(second.remaining, 0);
        let third = limiter.check_at("peer-a", t0);
        assert!(!third.allowed);
        assert_eq!(third.remaining, 0);
        assert_eq!(third.retry_after_secs, 1);

        // Half a second refills exactly one token at 2 rps.
        let after_half = limiter.check_at("peer-a", t0 + Duration::from_millis(500));
        assert!(after_half.allowed, "{after_half:?}");
        assert_eq!(after_half.remaining, 0);

        // Peers are independent.
        let other = limiter.check_at("peer-b", t0);
        assert!(other.allowed);
        assert_eq!(other.remaining, 1);
    }

    #[test]
    fn token_bucket_retry_after_rounds_up_to_whole_seconds() {
        let limiter = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        assert!(limiter.check_at("peer", t0).allowed);
        let denied = limiter.check_at("peer", t0 + Duration::from_millis(200));
        assert!(!denied.allowed);
        assert_eq!(denied.retry_after_secs, 1);

        let allowed = limiter.check_at("peer", t0 + Duration::from_millis(1100));
        assert!(allowed.allowed);
    }

    #[test]
    fn rate_limiter_bucket_map_stays_bounded_under_many_peers() {
        let limiter = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        let total = MAX_RATE_ENTRIES + 200;
        for index in 0..total {
            let peer = format!("peer-{index}");
            let now = t0 + Duration::from_millis(index as u64);
            let decision = limiter.check_at(&peer, now);
            assert!(decision.allowed, "first request for {peer} is allowed");
        }
        assert!(
            limiter.len() <= MAX_RATE_ENTRIES,
            "bucket map must stay bounded, got {}",
            limiter.len()
        );
        assert!(limiter.len() >= MAX_RATE_ENTRIES - 1);
    }

    #[test]
    fn idle_buckets_are_pruned_when_the_map_is_full() {
        let limiter = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        for index in 0..MAX_RATE_ENTRIES {
            limiter.check_at(&format!("old-{index}"), t0);
        }
        assert_eq!(limiter.len(), MAX_RATE_ENTRIES);
        // Far in the future every old bucket is idle (>300s) and is pruned.
        let later = t0 + Duration::from_secs(3_600);
        let decision = limiter.check_at("new-peer", later);
        assert!(decision.allowed);
        assert!(
            limiter.len() < MAX_RATE_ENTRIES,
            "old buckets should be pruned"
        );
    }

    #[test]
    fn http_and_query_metrics_record_by_template_and_jobs_normalize() {
        let cfg = ServerConfig::default();
        let obs = RuntimeObservability::new(&cfg);
        let metrics = obs.metrics();

        let _in_flight = metrics.request_started();
        assert_eq!(metrics.in_flight(), 1);
        metrics.record_http("GET", "/v1/graph/as-of", 200, Duration::from_millis(5));
        metrics.record_http("GET", "/v1/graph/as-of", 500, Duration::from_millis(15));
        metrics.record_http("GET", "/unmatched", 404, Duration::from_millis(1));
        drop(_in_flight);
        assert_eq!(metrics.in_flight(), 0);

        assert_eq!(metrics.http_requests.lock().len(), 3);
        let as_of = metrics
            .http_durations
            .lock()
            .get(&HttpRouteKey {
                method: "GET".into(),
                route: "/v1/graph/as-of".into(),
            })
            .copied()
            .expect("as-of duration");
        assert_eq!(as_of.count, 2);
        assert!((as_of.sum_seconds - 0.020).abs() < 1e-9);
        assert_eq!(metrics.query_durations.lock()["/v1/graph/as-of"].count, 2);
        assert_eq!(metrics.query_durations.lock()["/v1/changes"].count, 0);
        assert_eq!(metrics.query_durations.lock().len(), QUERY_ROUTES.len());

        obs.record_job("metrics.flush", "succeeded", Duration::from_millis(10));
        obs.record_job("custom.job", "exploded", Duration::from_millis(2));
        let runs = metrics.job_runs.lock();
        assert_eq!(
            runs[&("metrics.flush".to_string(), "succeeded".to_string())],
            1
        );
        assert_eq!(
            runs[&("metrics.flush".to_string(), "failed".to_string())],
            0
        );
        assert_eq!(runs[&("other".to_string(), "other".to_string())], 1);
        drop(runs);
        let durations = metrics.job_durations.lock();
        assert_eq!(durations["metrics.flush"].count, 1);
        assert_eq!(durations["other"].count, 1);
    }

    #[test]
    fn label_values_are_escaped_and_floats_are_stable() {
        assert_eq!(escape_label("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
        assert_eq!(format_float(0.0), "0");
        assert_eq!(format_float(1.5), "1.5");
        assert_eq!(format_float(0.000_000_001), "0.000000001");
        assert_eq!(format_float(f64::NAN), "0");

        let mut out = String::new();
        push_sample(&mut out, "netchronicle_test", &[("route", "a\"b\n")], "1");
        assert_eq!(
            out, "netchronicle_test{route=\"a\\\"b\\n\"} 1\n",
            "labels must be escaped"
        );
    }
}
