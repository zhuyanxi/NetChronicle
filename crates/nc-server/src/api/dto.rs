//! Wire types for the HTTP API.
//!
//! Timestamps are microseconds since the Unix epoch everywhere. The [TimeSpec]
//! helper also accepts RFC 3339 strings and the literal "now", because a human
//! debugging a production incident should not have to convert epoch
//! microseconds by hand while doing it.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use nc_core::model::{EntityRef, PropValue, Tick};
use serde::{Deserialize, Serialize};

/// A timestamp supplied as micros, an epoch string, an RFC 3339 string or "now".
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum TimeSpec {
    /// Microseconds since the Unix epoch.
    Micros(i64),
    /// Microseconds as text, RFC 3339, YYYY-MM-DD, or "now".
    Text(String),
}

impl TimeSpec {
    /// Resolves the spec against a reference clock.
    pub fn resolve(&self, now: Tick) -> Result<Tick, String> {
        match self {
            TimeSpec::Micros(v) => Ok(*v),
            TimeSpec::Text(s) => parse_time_text(s, now),
        }
    }
}

/// Parses a human timestamp into microseconds since the epoch.
pub fn parse_time_text(s: &str, now: Tick) -> Result<Tick, String> {
    let t = s.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("now") {
        return Ok(now);
    }
    if let Ok(v) = t.parse::<i64>() {
        return Ok(v);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(t) {
        return Ok(dt.with_timezone(&Utc).timestamp_micros());
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(t, fmt) {
            return Ok(Utc.from_utc_datetime(&ndt).timestamp_micros());
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(t, "%Y-%m-%d") {
        let ndt = d
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| "bad date".to_string())?;
        return Ok(Utc.from_utc_datetime(&ndt).timestamp_micros());
    }
    Err(format!("cannot parse timestamp: {s}"))
}

/// Resolves an optional spec, defaulting to the reference clock.
pub fn resolve_opt(spec: &Option<TimeSpec>, now: Tick) -> Result<Tick, String> {
    match spec {
        Some(s) => s.resolve(now),
        None => Ok(now),
    }
}

/// One vertex mutation.
#[derive(Debug, Clone, Deserialize)]
pub struct EntityEventDto {
    /// Node kind, e.g. "container".
    pub kind: String,
    /// Business key, e.g. "docker://b3f1".
    pub key: String,
    /// Valid time the fact became true.
    #[serde(default)]
    pub valid_from: Option<TimeSpec>,
    /// Valid time the fact stopped being true.
    #[serde(default)]
    pub valid_to: Option<TimeSpec>,
    /// Property map. Ignored when op is "delete".
    #[serde(default)]
    pub props: Option<BTreeMap<String, PropValue>>,
    /// "upsert" (default) or "delete".
    #[serde(default)]
    pub op: Option<String>,
    /// Wall clock of the observation (defaults to now).
    #[serde(default)]
    pub observed_at: Option<TimeSpec>,
}

/// One edge mutation.
#[derive(Debug, Clone, Deserialize)]
pub struct RelationEventDto {
    /// Source vertex identity.
    pub src: EntityRef,
    /// Destination vertex identity.
    pub dst: EntityRef,
    /// Relation type.
    #[serde(rename = "type")]
    pub rel_type: String,
    /// Valid time the edge appeared.
    #[serde(default)]
    pub valid_from: Option<TimeSpec>,
    /// Valid time the edge disappeared.
    #[serde(default)]
    pub valid_to: Option<TimeSpec>,
    /// Property map. Ignored when op is "delete".
    #[serde(default)]
    pub props: Option<BTreeMap<String, PropValue>>,
    /// "upsert" (default) or "delete".
    #[serde(default)]
    pub op: Option<String>,
    /// Wall clock of the observation.
    #[serde(default)]
    pub observed_at: Option<TimeSpec>,
    /// Create missing endpoints implicitly (default true).
    #[serde(default)]
    pub auto_create_entities: Option<bool>,
}

/// Body of POST /v1/entities.
#[derive(Debug, Clone, Deserialize)]
pub struct EntitiesRequest {
    /// Mutations to apply atomically.
    pub entities: Vec<EntityEventDto>,
}

/// Body of POST /v1/relations.
#[derive(Debug, Clone, Deserialize)]
pub struct RelationsRequest {
    /// Mutations to apply atomically.
    pub relations: Vec<RelationEventDto>,
}

/// A point-form metric sample.
#[derive(Debug, Clone, Deserialize)]
pub struct SampleDto {
    /// Source vertex.
    pub src: EntityRef,
    /// Destination vertex.
    pub dst: EntityRef,
    /// Relation type.
    #[serde(rename = "type")]
    pub rel_type: String,
    /// Observation timestamp.
    pub ts: TimeSpec,
    /// Metric name to value.
    pub metrics: BTreeMap<String, f64>,
}

/// A columnar metric batch: one array per metric, one step apart.
#[derive(Debug, Clone, Deserialize)]
pub struct SeriesBatchDto {
    /// Source vertex.
    pub src: EntityRef,
    /// Destination vertex.
    pub dst: EntityRef,
    /// Relation type.
    #[serde(rename = "type")]
    pub rel_type: String,
    /// Timestamp of the first element.
    pub start: TimeSpec,
    /// Spacing between elements in microseconds.
    #[serde(default = "default_step")]
    pub step_us: i64,
    /// Metric name to array of values.
    pub metrics: BTreeMap<String, Vec<f64>>,
}

fn default_step() -> i64 {
    30_000_000
}

/// Body of POST /v1/metrics.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MetricsRequest {
    /// Point-form samples.
    #[serde(default)]
    pub samples: Vec<SampleDto>,
    /// Columnar batches, cheaper for a 30 second sweep.
    #[serde(default)]
    pub series: Vec<SeriesBatchDto>,
}

/// A vertex reference by identity or dense id.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EntitySelector {
    /// Kind.
    #[serde(default)]
    pub kind: Option<String>,
    /// Business key.
    #[serde(default)]
    pub key: Option<String>,
    /// Dense id.
    #[serde(default)]
    pub id: Option<u64>,
}

/// A metric predicate on an edge.
#[derive(Debug, Clone, Deserialize)]
pub struct MetricFilterDto {
    /// Metric name.
    pub name: String,
    /// Aggregation, defaults to avg.
    #[serde(default)]
    pub agg: Option<String>,
    /// Comparison, defaults to >=.
    #[serde(default)]
    pub op: Option<String>,
    /// Threshold.
    pub value: f64,
}

/// A valid-time window.
#[derive(Debug, Clone, Deserialize)]
pub struct WindowDto {
    /// Window start.
    pub from: TimeSpec,
    /// Window end.
    pub to: TimeSpec,
}

/// Body of POST /v1/query/traverse.
#[derive(Debug, Clone, Deserialize)]
pub struct TraverseRequest {
    /// Starting vertices.
    pub start: Vec<EntitySelector>,
    /// Valid-time instant to walk.
    #[serde(default)]
    pub at: Option<TimeSpec>,
    /// Valid-time window used by metric predicates.
    #[serde(default)]
    pub window: Option<WindowDto>,
    /// Transaction-time belief.
    #[serde(default)]
    pub tx: Option<u64>,
    /// Maximum hops.
    #[serde(default)]
    pub max_depth: Option<u8>,
    /// out | in | both.
    #[serde(default)]
    pub direction: Option<String>,
    /// Restrict to these relation types.
    #[serde(default)]
    pub rel_types: Option<Vec<String>>,
    /// Traverse only edges whose metric satisfies this predicate.
    #[serde(default)]
    pub metric: Option<MetricFilterDto>,
    /// Result cap.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Opaque page cursor over visited nodes (non-negative integer offset; default `"0"`).
    #[serde(default)]
    pub cursor: Option<String>,
    /// Numeric alias for `cursor`; pass at most one of `cursor` / `offset`.
    #[serde(default)]
    pub offset: Option<usize>,
}

/// Body of POST /v1/query/path.
#[derive(Debug, Clone, Deserialize)]
pub struct PathRequest {
    /// Source vertex.
    pub src: EntitySelector,
    /// Destination vertex.
    pub dst: EntitySelector,
    /// Valid-time instant.
    #[serde(default)]
    pub at: Option<TimeSpec>,
    /// Metric window.
    #[serde(default)]
    pub window: Option<WindowDto>,
    /// Transaction-time belief.
    #[serde(default)]
    pub tx: Option<u64>,
    /// Hop bound.
    #[serde(default)]
    pub max_depth: Option<u8>,
    /// out | in | both.
    #[serde(default)]
    pub direction: Option<String>,
    /// Restrict to these relation types.
    #[serde(default)]
    pub rel_types: Option<Vec<String>>,
    /// "hops" (default) or "metric".
    #[serde(default)]
    pub weight: Option<String>,
    /// Metric name when weight is "metric".
    #[serde(default)]
    pub metric: Option<String>,
    /// Aggregation for the metric weight.
    #[serde(default)]
    pub agg: Option<String>,
}

/// Query parameters of GET /v1/graph/as-of.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AsOfParams {
    /// Instant to read.
    #[serde(default)]
    pub t: Option<TimeSpec>,
    /// Transaction-time belief.
    #[serde(default)]
    pub tx: Option<u64>,
    /// Comma separated kinds.
    #[serde(default)]
    pub kind: Option<String>,
    /// Comma separated relation types.
    #[serde(default)]
    pub rel: Option<String>,
    /// Page size.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Opaque page cursor (non-negative integer offset; default `"0"`).
    #[serde(default)]
    pub cursor: Option<String>,
    /// Numeric alias for `cursor`; pass at most one of `cursor` / `offset`.
    #[serde(default)]
    pub offset: Option<usize>,
    /// Attach aggregated metrics, requires from and to.
    #[serde(default)]
    pub metrics: Option<bool>,
    /// Metric window start.
    #[serde(default)]
    pub from: Option<TimeSpec>,
    /// Metric window end.
    #[serde(default)]
    pub to: Option<TimeSpec>,
}

/// Query parameters of GET /v1/graph/during.
#[derive(Debug, Clone, Deserialize)]
pub struct DuringParams {
    /// Window start.
    pub from: TimeSpec,
    /// Window end.
    pub to: TimeSpec,
    /// Transaction-time belief; filters topology only (metrics have no transaction time).
    #[serde(default)]
    pub tx: Option<u64>,
    /// Comma separated kinds.
    #[serde(default)]
    pub kind: Option<String>,
    /// Comma separated relation types.
    #[serde(default)]
    pub rel: Option<String>,
    /// Page size.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Opaque page cursor (non-negative integer offset; default `"0"`).
    #[serde(default)]
    pub cursor: Option<String>,
    /// Numeric alias for `cursor`; pass at most one of `cursor` / `offset`.
    #[serde(default)]
    pub offset: Option<usize>,
}

/// Query parameters of GET /v1/graph/diff.
#[derive(Debug, Clone, Deserialize)]
pub struct DiffParams {
    /// First instant.
    pub t1: TimeSpec,
    /// Second instant.
    pub t2: TimeSpec,
    /// Transaction-time belief applied to both snapshots and endpoint liveness;
    /// metrics have no transaction time.
    #[serde(default)]
    pub tx: Option<u64>,
    /// Comma separated kinds.
    #[serde(default)]
    pub kind: Option<String>,
    /// Comma separated relation types.
    #[serde(default)]
    pub rel: Option<String>,
    /// Page size over node deltas followed by edge deltas.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Opaque page cursor (non-negative integer offset; default `"0"`).
    #[serde(default)]
    pub cursor: Option<String>,
    /// Numeric alias for `cursor`; pass at most one of `cursor` / `offset`.
    #[serde(default)]
    pub offset: Option<usize>,
}

/// Query parameters of GET /v1/relations/{id}/metrics.
///
/// Metric samples are valid-time only and latest-wins; there is no `tx`
/// parameter on this endpoint (transaction time applies to topology only).
#[derive(Debug, Clone, Deserialize)]
pub struct MetricParams {
    /// Metric name.
    pub name: String,
    /// Window start.
    pub from: TimeSpec,
    /// Window end.
    pub to: TimeSpec,
    /// Bucket width in microseconds (0 or absent means raw points).
    #[serde(default)]
    pub step: Option<i64>,
}

/// Query parameters of GET /v1/entities/{kind}/{key}/history.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HistoryParams {
    /// Window start.
    #[serde(default)]
    pub from: Option<TimeSpec>,
    /// Window end.
    #[serde(default)]
    pub to: Option<TimeSpec>,
    /// Transaction-time belief.
    #[serde(default)]
    pub tx: Option<u64>,
    /// Page size over resolved versions.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Opaque page cursor (non-negative integer offset; default `"0"`).
    #[serde(default)]
    pub cursor: Option<String>,
    /// Numeric alias for `cursor`; pass at most one of `cursor` / `offset`.
    #[serde(default)]
    pub offset: Option<usize>,
}

/// Query parameters of GET /v1/changes.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChangeParams {
    /// Opaque change-feed cursor: `<commit_seq>` or
    /// `<commit_seq>.<event_index>`. Omitted means `"0"` (start of the feed).
    #[serde(default)]
    pub cursor: Option<String>,
    /// Legacy alias for `cursor`; a plain number keeps the old
    /// `commit_seq > since` meaning. Pass only one of `cursor` / `since`.
    #[serde(default)]
    pub since: Option<String>,
    /// Page size.
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Splits a comma separated query parameter.
pub fn split_list(v: &Option<String>) -> Vec<String> {
    match v {
        None => Vec::new(),
        Some(s) => s
            .split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_supported_time_shape() {
        assert_eq!(
            parse_time_text("1700000000000000", 0).unwrap(),
            1_700_000_000_000_000
        );
        assert_eq!(parse_time_text("now", 42).unwrap(), 42);
        assert_eq!(
            parse_time_text("1970-01-01T00:00:01Z", 0).unwrap(),
            1_000_000
        );
        assert_eq!(parse_time_text("1970-01-01", 0).unwrap(), 0);
        assert_eq!(
            parse_time_text("1970-01-01T00:00:02", 0).unwrap(),
            2_000_000
        );
        assert!(parse_time_text("not a time", 0).is_err());
    }

    #[test]
    fn offset_timestamps_are_normalised() {
        let utc = parse_time_text("2024-01-15T10:00:00Z", 0).unwrap();
        let plus8 = parse_time_text("2024-01-15T18:00:00+08:00", 0).unwrap();
        assert_eq!(utc, plus8);
    }

    #[test]
    fn comma_lists_are_trimmed() {
        assert_eq!(split_list(&Some(" a, b ,,c ".into())), vec!["a", "b", "c"]);
        assert!(split_list(&None).is_empty());
    }
}
