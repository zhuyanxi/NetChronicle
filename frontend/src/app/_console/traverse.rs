//! `/traverse` — temporal breadth-first traversal with an optional metric
//! predicate. A metric predicate requires a non-empty aggregation window; this
//! page defaults the window to the last hour and validates that `from < to`
//! before calling the backend (which also rejects missing or empty windows).
//!
//! Everything is driven by query parameters so a traversal is shareable and
//! reloadable. The page validates its own inputs (a friendly 400 instead of a
//! raw backend rejection), builds one `POST /v1/query/traverse` request, then
//! resolves node/edge labels from an `AS OF` snapshot at the resolved instant.
//! The SVG graph shows the visited subgraph; the tables below list every
//! visited node and traversed edge and stay complete even when labels cannot
//! be resolved.

use std::collections::HashMap;

use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, page, query_params},
    view::{View, view},
};

use crate::client::models::{
    AsOfResponse, Edge, MetricPredicate, Node, PageMeta as PageInfo, Selector, TraverseRequest,
    TraverseResponse, WindowIn,
};
use crate::client::{ApiClient, ApiError, AsOfQuery, ConsoleState, encode_segment};
use crate::components::graph::{GraphEdgeInput, GraphNodeInput, LegendItem, graph_view};
use crate::components::{backend_error, error_status, kind_badge, page_header};
use crate::seed::{DEMO_PRIMARY_EDGE_ID, ScenarioLink, scenario_links};
use crate::ui::{Icon, PageMeta, icon};
use crate::util::parse::{parse_opt_u64, parse_opt_usize, selector, split_csv};
use crate::util::props::format_metric;
use crate::util::time::{format_rfc3339, format_ts, now_micros, parse_time};

const AGGS: [&str; 7] = ["avg", "mean", "sum", "max", "min", "count", "p99"];
const OPS: [&str; 10] = [">=", ">", "<=", "<", "gte", "gt", "ge", "lte", "lt", "le"];
/// Default metric names offered as links from graphs and tables.
const DEFAULT_METRIC_NAMES: [&str; 3] = ["rps", "latency_p99", "error_count"];
const MAX_LIMIT: usize = 100_000;
const DEFAULT_MAX_DEPTH: u8 = 3;

#[query_params(error = bad_request)]
struct TraverseQuery {
    start: Option<String>,
    at: Option<String>,
    wfrom: Option<String>,
    wto: Option<String>,
    tx: Option<String>,
    max_depth: Option<String>,
    direction: Option<String>,
    rel_types: Option<String>,
    metric: Option<String>,
    agg: Option<String>,
    op: Option<String>,
    value: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
}

#[derive(Debug, Clone)]
struct TraverseParams {
    // Values echoed back into the form.
    start_raw: String,
    at_input: String,
    wfrom_input: String,
    wto_input: String,
    max_depth_input: String,
    limit_input: String,
    tx_input: String,
    rel_types_input: String,
    metric_input: String,
    agg_input: String,
    op_input: String,
    value_input: String,
    // Parsed/validated values used for the request and result rendering.
    start: Option<Selector>,
    at_us: i64,
    wfrom_us: i64,
    wto_us: i64,
    tx: Option<u64>,
    max_depth: u8,
    direction: String,
    limit: Option<usize>,
    cursor: String,
    rel_types: Vec<String>,
    predicate: Option<MetricPredicate>,
}

struct TraverseLoaded {
    response: TraverseResponse,
    snapshot: Option<AsOfResponse>,
    snapshot_error: Option<ApiError>,
}

/// One row of the visited-nodes table, already resolved for display.
struct VisitedRow {
    id: u64,
    depth: u8,
    resolved: bool,
    kind: String,
    key: String,
    history_href: Option<String>,
    via: Option<u64>,
    via_href: Option<String>,
    path: Vec<String>,
}

/// One row of the traversed-edges table, already resolved for display.
struct TraversedEdgeRow {
    id: u64,
    rel_type: Option<String>,
    from: String,
    to: String,
    from_href: Option<String>,
    to_href: Option<String>,
    metrics_href: String,
}

struct PredicateSummary {
    label: String,
    window_label: String,
    window_rfc: String,
}

/// Everything the result view needs, computed before entering `view!`.
struct TraversePrepared {
    as_of_label: String,
    tx: Option<u64>,
    node_count: usize,
    edge_count: usize,
    examined: usize,
    page: PageInfo,
    pager_first: Option<String>,
    pager_previous: Option<String>,
    pager_next: Option<String>,
    page_range: String,
    predicate: Option<PredicateSummary>,
    snapshot_error: Option<String>,
    start_live: Option<bool>,
    start_history_href: Option<String>,
    path_href: String,
    as_of_href: String,
    graph_nodes: Vec<GraphNodeInput>,
    graph_edges: Vec<GraphEdgeInput>,
    legend: Vec<LegendItem>,
    empty_message: String,
    visited_rows: Vec<VisitedRow>,
    edge_rows: Vec<TraversedEdgeRow>,
}

fn enc(value: &str) -> String {
    encode_segment(value)
}

fn history_href(kind: &str, key: &str) -> String {
    format!("/history?kind={}&key={}", enc(kind), enc(key))
}

fn selector_text(kind: &str, key: &str) -> String {
    format!("{kind}:{key}")
}

/// Builds a `/traverse` URL preserving every traversal input, optionally with
/// an offset cursor for paging. Forms omit the cursor (new query = page 0);
/// pager links use the response's next/previous offset.
fn traverse_query_href(params: &TraverseParams, cursor: Option<&str>) -> String {
    let mut pairs: Vec<(&str, String)> = Vec::new();
    if let Some(start) = &params.start {
        pairs.push(("start", selector_text(&start.kind, &start.key)));
    }
    pairs.push(("at", format_rfc3339(params.at_us)));
    pairs.push(("wfrom", format_rfc3339(params.wfrom_us)));
    pairs.push(("wto", format_rfc3339(params.wto_us)));
    if let Some(tx) = params.tx {
        pairs.push(("tx", tx.to_string()));
    }
    pairs.push(("max_depth", params.max_depth.to_string()));
    pairs.push(("direction", params.direction.clone()));
    if !params.rel_types.is_empty() {
        pairs.push(("rel_types", params.rel_types.join(",")));
    }
    if let Some(pred) = &params.predicate {
        pairs.push(("metric", pred.name.clone()));
        if let Some(agg) = &pred.agg {
            pairs.push(("agg", agg.clone()));
        }
        if let Some(op) = &pred.op {
            pairs.push(("op", op.clone()));
        }
        pairs.push(("value", pred.value.to_string()));
    }
    if let Some(limit) = params.limit {
        pairs.push(("limit", limit.to_string()));
    }
    if let Some(cursor) = cursor {
        pairs.push(("cursor", cursor.to_string()));
    }
    let mut out = String::from("/traverse?");
    for (index, (key, value)) in pairs.iter().enumerate() {
        if index > 0 {
            out.push('&');
        }
        out.push_str(key);
        out.push('=');
        out.push_str(&enc(value));
    }
    out
}

/// Link to the relation metrics page for an edge, preserving the metric window
/// and whatever endpoint context is known.
fn metrics_href(
    edge_id: u64,
    src: Option<&Node>,
    dst: Option<&Node>,
    rel_type: Option<&str>,
    from: Option<&str>,
    to: Option<&str>,
) -> String {
    let mut href = format!(
        "/metrics?id={edge_id}&name=rps&names={}",
        enc(&DEFAULT_METRIC_NAMES.join(","))
    );
    if let Some(from) = from {
        href.push_str(&format!("&from={}", enc(from)));
    }
    if let Some(to) = to {
        href.push_str(&format!("&to={}", enc(to)));
    }
    if let Some(node) = src {
        href.push_str(&format!(
            "&src={}",
            enc(&selector_text(&node.kind, &node.key))
        ));
    }
    if let Some(node) = dst {
        href.push_str(&format!(
            "&dst={}",
            enc(&selector_text(&node.kind, &node.key))
        ));
    }
    if let Some(rel_type) = rel_type {
        href.push_str(&format!("&type={}", enc(rel_type)));
    }
    href
}

fn parse_depth(raw: &str, default: u8, field: &str) -> Result<u8, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(default);
    }
    match text.parse::<u16>() {
        Ok(value) if (1..=255).contains(&value) => Ok(value as u8),
        _ => Err(format!(
            "{field} must be a whole number between 1 and 255, got {text:?}"
        )),
    }
}

fn op_symbol(op: &str) -> &str {
    match op {
        "gt" | ">" => ">",
        "gte" | "ge" | ">=" => ">=",
        "lt" | "<" => "<",
        "lte" | "le" | "<=" => "<=",
        other => other,
    }
}

fn traverse_examples() -> Vec<ScenarioLink> {
    scenario_links(Some(DEMO_PRIMARY_EDGE_ID))
        .into_iter()
        .filter(|link| link.href.starts_with("/traverse"))
        .collect()
}

fn parse_params(query: &TraverseQuery, now: i64) -> (TraverseParams, Option<String>) {
    let raw = |value: &Option<String>| value.as_deref().unwrap_or("").trim().to_string();
    let mut error: Option<String> = None;
    let mut set_error = |message: String| {
        if error.is_none() {
            error = Some(message);
        }
    };

    let start_raw = raw(&query.start);
    let start = if start_raw.is_empty() {
        None
    } else {
        match selector(&start_raw, "start (kind:key)") {
            Ok((kind, key)) => Some(Selector { kind, key }),
            Err(message) => {
                set_error(message);
                None
            }
        }
    };

    let now_str = format_rfc3339(now);
    let at_raw = raw(&query.at);
    let (at_input, at_us) = if at_raw.is_empty() {
        (now_str.clone(), now)
    } else {
        match parse_time(&at_raw) {
            Ok(value) => (format_rfc3339(value), value),
            Err(message) => {
                set_error(message);
                (at_raw.clone(), now)
            }
        }
    };

    let hour_ago = now - 3_600_000_000;
    let wfrom_raw = raw(&query.wfrom);
    let wto_raw = raw(&query.wto);
    let (wfrom_input, wfrom_us) = if wfrom_raw.is_empty() {
        (format_rfc3339(hour_ago), hour_ago)
    } else {
        match parse_time(&wfrom_raw) {
            Ok(value) => (format_rfc3339(value), value),
            Err(message) => {
                set_error(message);
                (wfrom_raw.clone(), hour_ago)
            }
        }
    };
    let (wto_input, wto_us) = if wto_raw.is_empty() {
        (now_str, now)
    } else {
        match parse_time(&wto_raw) {
            Ok(value) => (format_rfc3339(value), value),
            Err(message) => {
                set_error(message);
                (wto_raw.clone(), now)
            }
        }
    };
    if wfrom_us >= wto_us {
        set_error(
            "Metric window must be non-empty: window from must be earlier than window to."
                .to_string(),
        );
    }

    let max_depth_raw = raw(&query.max_depth);
    let (max_depth_input, max_depth) =
        match parse_depth(&max_depth_raw, DEFAULT_MAX_DEPTH, "max_depth") {
            Ok(value) => (value.to_string(), value),
            Err(message) => {
                set_error(message);
                let displayed = if max_depth_raw.is_empty() {
                    DEFAULT_MAX_DEPTH.to_string()
                } else {
                    max_depth_raw.clone()
                };
                (displayed, DEFAULT_MAX_DEPTH)
            }
        };

    let direction_raw = raw(&query.direction).to_ascii_lowercase();
    let direction = match direction_raw.as_str() {
        "" | "out" => "out".to_string(),
        "in" => "in".to_string(),
        "both" => "both".to_string(),
        other => {
            set_error(format!("direction must be out, in or both, got {other:?}"));
            "out".to_string()
        }
    };

    let limit_raw = raw(&query.limit);
    let limit = if limit_raw.is_empty() {
        None
    } else {
        match parse_opt_usize("limit", Some(&limit_raw)) {
            Ok(Some(value)) if (1..=MAX_LIMIT).contains(&value) => Some(value),
            Ok(_) => {
                set_error(format!(
                    "limit must be a whole number between 1 and {MAX_LIMIT}"
                ));
                None
            }
            Err(message) => {
                set_error(message);
                None
            }
        }
    };
    let cursor = match query.cursor.as_deref().map(str::trim) {
        None | Some("") => "0".to_string(),
        Some(raw) => match parse_opt_usize("cursor", Some(raw)) {
            Ok(Some(value)) => value.to_string(),
            Ok(None) => "0".to_string(),
            Err(message) => {
                set_error(message);
                "0".to_string()
            }
        },
    };

    let tx_raw = raw(&query.tx);
    let tx = match parse_opt_u64("tx", Some(&tx_raw)) {
        Ok(value) => value,
        Err(message) => {
            set_error(message);
            None
        }
    };

    let rel_types_input = raw(&query.rel_types);
    let rel_types = split_csv(Some(&rel_types_input));

    let metric_input = raw(&query.metric);
    let value_input = raw(&query.value);
    let mut agg_input = raw(&query.agg).to_ascii_lowercase();
    if agg_input.is_empty() {
        agg_input = "avg".to_string();
    }
    let mut op_input = raw(&query.op).to_ascii_lowercase();
    if op_input.is_empty() {
        op_input = ">=".to_string();
    }

    let mut predicate: Option<MetricPredicate> = None;
    if !metric_input.is_empty() {
        let agg_ok = AGGS.contains(&agg_input.as_str());
        if !agg_ok {
            set_error(format!(
                "agg must be one of {}, got {agg_input:?}",
                AGGS.join(", ")
            ));
        }
        let op_ok = OPS.contains(&op_input.as_str());
        if !op_ok {
            set_error(format!(
                "op must be one of {}, got {op_input:?}",
                OPS.join(", ")
            ));
        }
        let parsed_value = match value_input.parse::<f64>() {
            Ok(value) if value.is_finite() => Some(value),
            _ => {
                set_error(format!(
                    "a metric predicate needs a numeric value (got {value_input:?})"
                ));
                None
            }
        };
        if agg_ok && op_ok {
            if let Some(value) = parsed_value {
                predicate = Some(MetricPredicate {
                    name: metric_input.clone(),
                    agg: Some(agg_input.clone()),
                    op: Some(op_input.clone()),
                    value,
                });
            }
        }
    }

    let params = TraverseParams {
        start_raw,
        at_input,
        wfrom_input,
        wto_input,
        max_depth_input,
        limit_input: limit_raw,
        tx_input: tx_raw,
        rel_types_input,
        metric_input,
        agg_input,
        op_input,
        value_input,
        start,
        at_us,
        wfrom_us,
        wto_us,
        tx,
        max_depth,
        direction,
        limit,
        cursor,
        rel_types,
        predicate,
    };
    (params, error)
}

fn build_request(params: &TraverseParams) -> TraverseRequest {
    TraverseRequest {
        start: params.start.iter().cloned().collect(),
        at: Some(format_rfc3339(params.at_us)),
        window: Some(WindowIn {
            from: format_rfc3339(params.wfrom_us),
            to: format_rfc3339(params.wto_us),
        }),
        tx: params.tx,
        max_depth: Some(params.max_depth),
        direction: Some(params.direction.clone()),
        rel_types: if params.rel_types.is_empty() {
            None
        } else {
            Some(params.rel_types.clone())
        },
        metric: params.predicate.clone(),
        limit: params.limit,
        cursor: Some(params.cursor.clone()),
        offset: None,
    }
}

async fn load_traverse(
    api: &ApiClient,
    params: &TraverseParams,
) -> Result<TraverseLoaded, ApiError> {
    let response = api.traverse(&build_request(params)).await?;
    // Labels for the visited ids come from the snapshot at the resolved
    // instant. A failure here must not hide the traversal itself.
    let snapshot_query = AsOfQuery {
        t: Some(format_rfc3339(response.as_of)),
        tx: response.tx,
        limit: Some(MAX_LIMIT),
        ..Default::default()
    };
    let (snapshot, snapshot_error) = match api.as_of(&snapshot_query).await {
        Ok(snapshot) => (Some(snapshot), None),
        Err(error) => (None, Some(error)),
    };
    Ok(TraverseLoaded {
        response,
        snapshot,
        snapshot_error,
    })
}

/// Resolves visited nodes and traversed edges into graph inputs and table rows.
fn prepare_traverse(data: &TraverseLoaded, params: &TraverseParams) -> TraversePrepared {
    let response = &data.response;
    let window_from = format_rfc3339(params.wfrom_us);
    let window_to = format_rfc3339(params.wto_us);
    let as_of_rfc = format_rfc3339(response.as_of);
    let as_of_label = format_ts(response.as_of);

    let nodes_by_id: HashMap<u64, &Node> = data
        .snapshot
        .as_ref()
        .map(|snapshot| snapshot.nodes.iter().map(|node| (node.id, node)).collect())
        .unwrap_or_default();
    let edges_by_id: HashMap<u64, &Edge> = data
        .snapshot
        .as_ref()
        .map(|snapshot| snapshot.edges.iter().map(|edge| (edge.id, edge)).collect())
        .unwrap_or_default();

    let mut identities: HashMap<u64, (String, String)> = HashMap::new();
    if let Some(snapshot) = &data.snapshot {
        for node in &snapshot.nodes {
            identities.insert(node.id, (node.kind.clone(), node.key.clone()));
        }
    }
    let start_id = response
        .nodes
        .iter()
        .find(|node| node.depth == 0)
        .map(|node| node.id);
    if let (Some(start), Some(id)) = (params.start.as_ref(), start_id) {
        identities
            .entry(id)
            .or_insert_with(|| (start.kind.clone(), start.key.clone()));
    }
    let start_live: Option<bool> = data.snapshot.as_ref().map(|snapshot| {
        if let Some(id) = start_id {
            snapshot.nodes.iter().any(|node| node.id == id)
        } else if let Some(start) = params.start.as_ref() {
            snapshot
                .nodes
                .iter()
                .any(|node| node.kind == start.kind && node.key == start.key)
        } else {
            false
        }
    });

    let label_of = |id: u64| -> String {
        identities
            .get(&id)
            .map(|(kind, key)| selector_text(kind, key))
            .unwrap_or_else(|| format!("#{id}"))
    };
    let history_of = |id: u64| -> Option<String> {
        identities
            .get(&id)
            .map(|(kind, key)| history_href(kind, key))
    };

    let edge_href = |eid: u64| -> String {
        match edges_by_id.get(&eid).copied() {
            Some(edge) => {
                let src_node = nodes_by_id.get(&edge.src).copied();
                let dst_node = nodes_by_id.get(&edge.dst).copied();
                metrics_href(
                    eid,
                    src_node,
                    dst_node,
                    Some(edge.rel_type.as_str()),
                    Some(window_from.as_str()),
                    Some(window_to.as_str()),
                )
            }
            None => metrics_href(
                eid,
                None,
                None,
                None,
                Some(window_from.as_str()),
                Some(window_to.as_str()),
            ),
        }
    };

    // Traversal endpoints for edges when the snapshot could not resolve them:
    // BFS `via` + `path` still tell us which hop the edge represents.
    let mut via_child: HashMap<u64, u64> = HashMap::new();
    let mut via_parent: HashMap<u64, u64> = HashMap::new();
    for node in &response.nodes {
        if let Some(via) = node.via {
            via_child.entry(via).or_insert(node.id);
            if node.path.len() >= 2 {
                if let Some(parent) = node.path.get(node.path.len() - 2) {
                    via_parent.entry(via).or_insert(*parent);
                }
            }
        }
    }

    let mut visited_rows: Vec<VisitedRow> = Vec::with_capacity(response.nodes.len());
    for node in &response.nodes {
        let identity = identities.get(&node.id);
        let (resolved, kind, key, history) = match identity {
            Some((kind, key)) => (
                true,
                kind.clone(),
                key.clone(),
                Some(history_href(kind, key)),
            ),
            None => (false, String::new(), format!("#{}", node.id), None),
        };
        let path = node
            .path
            .iter()
            .map(|id| {
                identities
                    .get(id)
                    .map(|(_, key)| key.clone())
                    .unwrap_or_else(|| format!("#{id}"))
            })
            .collect();
        let via_href = node.via.map(|eid| edge_href(eid));
        visited_rows.push(VisitedRow {
            id: node.id,
            depth: node.depth,
            resolved,
            kind,
            key,
            history_href: history,
            via: node.via,
            via_href,
            path,
        });
    }

    let mut edge_ids: Vec<u64> = response.edges.clone();
    edge_ids.sort_unstable();
    let mut edge_rows: Vec<TraversedEdgeRow> = Vec::with_capacity(edge_ids.len());
    for eid in edge_ids {
        if let Some(edge) = edges_by_id.get(&eid).copied() {
            edge_rows.push(TraversedEdgeRow {
                id: eid,
                rel_type: Some(edge.rel_type.clone()),
                from: label_of(edge.src),
                to: label_of(edge.dst),
                from_href: history_of(edge.src),
                to_href: history_of(edge.dst),
                metrics_href: edge_href(eid),
            });
        } else {
            let parent = via_parent.get(&eid).copied();
            let child = via_child.get(&eid).copied();
            edge_rows.push(TraversedEdgeRow {
                id: eid,
                rel_type: None,
                from: parent
                    .map(|id| label_of(id))
                    .unwrap_or_else(|| "—".to_string()),
                to: child
                    .map(|id| label_of(id))
                    .unwrap_or_else(|| "—".to_string()),
                from_href: parent.and_then(|id| history_of(id)),
                to_href: child.and_then(|id| history_of(id)),
                metrics_href: edge_href(eid),
            });
        }
    }

    // Graph: visited nodes only, traversed edges only.
    let mut graph_nodes: Vec<GraphNodeInput> = Vec::with_capacity(visited_rows.len());
    for row in &visited_rows {
        let tone: &'static str = if row.depth == 0 { "start" } else { "highlight" };
        let node_input = if let Some(node) = nodes_by_id.get(&row.id).copied() {
            let href = row
                .history_href
                .clone()
                .unwrap_or_else(|| "/graph".to_string());
            GraphNodeInput::from_node(node, href)
                .with_tone(tone)
                .with_badge(row.depth.to_string())
                .with_aria(format!(
                    "{} {} at depth {}, open history",
                    node.kind, node.key, row.depth
                ))
        } else if row.resolved {
            // A dead or not-yet-created start: identity is known from the
            // selector even though the snapshot omits it.
            let synthetic = Node {
                id: row.id,
                kind: row.kind.clone(),
                key: row.key.clone(),
                valid_from: 0,
                valid_to: None,
                props: Default::default(),
            };
            let href = row
                .history_href
                .clone()
                .unwrap_or_else(|| "/graph".to_string());
            GraphNodeInput::from_node(&synthetic, href)
                .with_tone(tone)
                .with_badge(row.depth.to_string())
                .with_aria(format!(
                    "{} {} at depth {}, open history",
                    row.kind, row.key, row.depth
                ))
        } else {
            let label = format!("#{}", row.id);
            GraphNodeInput {
                id: row.id,
                kind: "unknown".to_string(),
                key: label.clone(),
                label: label.clone(),
                sub: "unresolved".to_string(),
                tone,
                badge: Some(row.depth.to_string()),
                href: "/graph".to_string(),
                aria: format!(
                    "node {} at depth {}, snapshot labels unavailable, open graph explorer",
                    row.id, row.depth
                ),
            }
        };
        graph_nodes.push(node_input);
    }

    let mut graph_edges: Vec<GraphEdgeInput> = Vec::new();
    for row in &edge_rows {
        let src = match edges_by_id.get(&row.id).copied() {
            Some(edge) => Some(edge.src),
            None => via_parent.get(&row.id).copied(),
        };
        let dst = match edges_by_id.get(&row.id).copied() {
            Some(edge) => Some(edge.dst),
            None => via_child.get(&row.id).copied(),
        };
        let (Some(src), Some(dst)) = (src, dst) else {
            continue;
        };
        if let Some(edge) = edges_by_id.get(&row.id).copied() {
            graph_edges.push(
                GraphEdgeInput::from_edge(edge, row.metrics_href.clone())
                    .with_tone("highlight")
                    .with_label(edge.rel_type.clone())
                    .with_aria(format!(
                        "{} edge from {} to {}, open relation metrics",
                        edge.rel_type, row.from, row.to
                    )),
            );
        } else {
            graph_edges.push(GraphEdgeInput {
                id: row.id,
                src,
                dst,
                rel_type: "unknown".to_string(),
                label: format!("relation #{}", row.id),
                tone: "highlight",
                href: row.metrics_href.clone(),
                aria: format!(
                    "traversed edge {} from {} to {}, open relation metrics",
                    row.id, row.from, row.to
                ),
            });
        }
    }

    let mut legend = vec![LegendItem::new("start", "legend-swatch start")];
    if response.nodes.iter().any(|node| node.depth > 0) {
        legend.push(LegendItem::new("visited", "legend-swatch highlight"));
    }
    if !graph_edges.is_empty() {
        legend.push(LegendItem::new("traversed edge", "legend-line highlight"));
    }

    let empty_message = if response.nodes.is_empty() {
        format!("No nodes were visited at {as_of_label}.")
    } else if graph_edges.is_empty() {
        format!(
            "Only the start node was reached at {as_of_label}; no live edge matched the filters or metric predicate."
        )
    } else {
        String::new()
    };

    let start_selector = params
        .start
        .as_ref()
        .map(|start| selector_text(&start.kind, &start.key))
        .unwrap_or_default();
    let path_href = format!(
        "/path?src={}&at={}&direction={}",
        enc(&start_selector),
        enc(&as_of_rfc),
        enc(&params.direction)
    );
    let as_of_href = format!("/graph?mode=as-of&t={}", enc(&as_of_rfc));
    let start_history_href = params
        .start
        .as_ref()
        .map(|start| history_href(&start.kind, &start.key));

    let predicate = params.predicate.as_ref().map(|pred| {
        let agg = pred.agg.as_deref().unwrap_or("avg");
        let op = op_symbol(pred.op.as_deref().unwrap_or(">="));
        PredicateSummary {
            label: format!("{} {} {} {}", pred.name, agg, op, format_metric(pred.value)),
            window_label: format!(
                "[{}, {})",
                format_ts(params.wfrom_us),
                format_ts(params.wto_us)
            ),
            window_rfc: format!(
                "{} → {} (half-open, independent of at)",
                format_rfc3339(params.wfrom_us),
                format_rfc3339(params.wto_us)
            ),
        }
    });
    let snapshot_error = data
        .snapshot_error
        .as_ref()
        .map(|error| format!("{} · {}", error.label(), error.message));
    let meta = response.page.clone();
    let page_range = if meta.total == 0 {
        "0 nodes".to_string()
    } else if meta.count == 0 {
        format!("no nodes at this cursor · {} total", meta.total)
    } else {
        let start = meta.offset.saturating_add(1).min(meta.total);
        let end = meta.offset.saturating_add(meta.count).min(meta.total);
        format!("nodes {start}–{end} of {}", meta.total)
    };
    let pager_first = (meta.offset > 0).then(|| traverse_query_href(params, Some("0")));
    let pager_previous = if meta.offset > 0 {
        let previous = meta.offset.saturating_sub(meta.limit.max(1));
        Some(traverse_query_href(params, Some(&previous.to_string())))
    } else {
        None
    };
    let pager_next = meta
        .next_cursor
        .as_deref()
        .map(|cursor| traverse_query_href(params, Some(cursor)));
    TraversePrepared {
        as_of_label,
        tx: response.tx,
        node_count: response.nodes.len(),
        edge_count: response.edges.len(),
        examined: response.examined,
        page: meta,
        pager_first,
        pager_previous,
        pager_next,
        page_range,
        predicate,
        snapshot_error,
        start_live,
        start_history_href,
        path_href,
        as_of_href,
        graph_nodes,
        graph_edges,
        legend,
        empty_message,
        visited_rows,
        edge_rows,
    }
}

#[page(with(PageMeta::traverse()))]
async fn page(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let query = query_params::<TraverseQuery>(cx)?;
    let now = now_micros();
    let (params, parse_error) = parse_params(&query, now);
    let has_start = params.start.is_some();
    let loaded: Option<Result<TraverseLoaded, ApiError>> = if parse_error.is_some() || !has_start {
        None
    } else {
        Some(load_traverse(&state.api, &params).await)
    };
    let prepared: Option<Result<TraversePrepared, ApiError>> = match &loaded {
        Some(Ok(data)) => Some(Ok(prepare_traverse(data, &params))),
        Some(Err(error)) => Some(Err(error.clone())),
        None => None,
    };
    let status = if parse_error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        match &prepared {
            Some(Err(error)) => error_status(error),
            _ => StatusCode::OK,
        }
    };
    let examples = traverse_examples();

    Ok(view! {
        (status)
        page_header(
            meta: PageMeta::traverse(),
            <a class="btn btn-ghost" href="/graph">
                (icon(Icon::Graph))
                "Graph explorer"
            </a>
            <a class="btn" href="/path">
                (icon(Icon::Flag))
                "Path finder"
            </a>
        )

        <form method="get" action="/traverse" class="card" data-validate="true">
            <div class="card-head">
                <div class="card-head-text">
                    <h2 class="card-title">"Traversal query"</h2>
                    <p class="card-desc">"Walk the graph as it was at a valid instant. Direction, relation types, depth and an optional metric predicate narrow the walk."</p>
                </div>
            </div>
            <div class="card-body">
                <div class="form-grid form-grid-wide">
                    <div class="field">
                        <label class="field-label" for="traverse-start">"Start entity" <span class="req">"*"</span></label>
                        <input
                            class="input input-mono"
                            id="traverse-start"
                            name="start"
                            type="text"
                            value=(params.start_raw.as_str())
                            placeholder="container:docker://api-7d9"
                            autocomplete="off"
                            spellcheck="false"
                            required=(true)
                        >
                        <span class="field-hint">"kind:key — for example container:docker://api-7d9 or service:checkout. Required to run a traversal."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="traverse-at">"Valid instant (at)"</label>
                        <input
                            class="input input-mono"
                            id="traverse-at"
                            name="at"
                            type="text"
                            value=(params.at_input.as_str())
                            placeholder="2024-01-15T10:34:00Z"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"The graph state the walk uses: RFC 3339 UTC, epoch microseconds, or now. Default now "(format_ts(now))" — the clock at request time."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="traverse-wfrom">"Metric window from"</label>
                        <input
                            class="input input-mono"
                            id="traverse-wfrom"
                            name="wfrom"
                            type="text"
                            value=(params.wfrom_input.as_str())
                            placeholder="2024-01-15T10:30:00Z"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Inclusive start of the half-open window [from, to). Default now − 1 hour."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="traverse-wto">"Metric window to"</label>
                        <input
                            class="input input-mono"
                            id="traverse-wto"
                            name="wto"
                            type="text"
                            value=(params.wto_input.as_str())
                            placeholder="2024-01-15T10:35:00Z"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Exclusive end; must be later than the window start. A metric predicate needs samples inside this window."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="traverse-max-depth">"Max depth"</label>
                        <input
                            class="input input-mono"
                            id="traverse-max-depth"
                            name="max_depth"
                            type="number"
                            min="1"
                            max="255"
                            step="1"
                            value=(params.max_depth_input.as_str())
                            inputmode="numeric"
                        >
                        <span class="field-hint">"Hops from the start (1–255). Default 3."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="traverse-direction">"Direction"</label>
                        <select class="select" id="traverse-direction" name="direction">
                            <option value="out" selected=(params.direction == "out")>"out — follow outgoing edges"</option>
                            <option value="in" selected=(params.direction == "in")>"in — follow incoming edges"</option>
                            <option value="both" selected=(params.direction == "both")>"both — follow edges either way"</option>
                        </select>
                        <span class="field-hint">"Which side of an edge is followed from the current node. Default out."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="traverse-limit">"Limit" <span class="optional">"nodes per page · default 1000"</span></label>
                        <input
                            class="input input-mono"
                            id="traverse-limit"
                            name="limit"
                            type="number"
                            min="1"
                            max="100000"
                            step="1"
                            value=(params.limit_input.as_str())
                            inputmode="numeric"
                        >
                        <span class="field-hint">"Visited nodes per page (1–100000). Unique start vertices count toward this limit and must not exceed it; follow the next-page link to continue."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="traverse-tx">"Belief (tx)" <span class="optional">"optional"</span></label>
                        <input
                            class="input input-mono"
                            id="traverse-tx"
                            name="tx"
                            type="number"
                            min="0"
                            step="1"
                            value=(params.tx_input.as_str())
                            inputmode="numeric"
                            placeholder="latest"
                        >
                        <span class="field-hint">"Read the graph as believed at commit N. Empty = latest."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="traverse-rel-types">"Relation types" <span class="optional">"comma separated"</span></label>
                        <input
                            class="input input-mono"
                            id="traverse-rel-types"
                            name="rel_types"
                            type="text"
                            value=(params.rel_types_input.as_str())
                            placeholder="calls,routes_to"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Follow only these relation types. Empty = all types."</span>
                    </div>
                </div>

                <fieldset class="fieldset">
                    <legend>"Metric predicate (optional)"</legend>
                    <div class="form-grid form-grid-wide">
                        <div class="field">
                            <label class="field-label" for="traverse-metric">"Metric name" <span class="optional">"optional"</span></label>
                            <input
                                class="input input-mono"
                                id="traverse-metric"
                                name="metric"
                                type="text"
                                value=(params.metric_input.as_str())
                                placeholder="rps"
                                autocomplete="off"
                                spellcheck="false"
                            >
                            <span class="field-hint">"Leave empty to follow every live edge matching the filters. A predicate is only applied when a name is set."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="traverse-agg">"Aggregation"</label>
                            <select class="select" id="traverse-agg" name="agg">
                                <option value="avg" selected=(params.agg_input == "avg")>"avg — arithmetic mean"</option>
                                <option value="mean" selected=(params.agg_input == "mean")>"mean — alias of avg"</option>
                                <option value="sum" selected=(params.agg_input == "sum")>"sum"</option>
                                <option value="max" selected=(params.agg_input == "max")>"max"</option>
                                <option value="min" selected=(params.agg_input == "min")>"min"</option>
                                <option value="count" selected=(params.agg_input == "count")>"count — points in window"</option>
                                <option value="p99" selected=(params.agg_input == "p99")>"p99 — nearest-rank"</option>
                            </select>
                            <span class="field-hint">"Aggregated over the metric window. count with at least 1 checks that an edge has samples."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="traverse-op">"Comparison"</label>
                            <select class="select" id="traverse-op" name="op">
                                <option value=">=" selected=(params.op_input == ">=")>"at least (>=)"</option>
                                <option value=">" selected=(params.op_input == ">")>"greater than (>)"</option>
                                <option value="<=" selected=(params.op_input == "<=")>"at most (<=)"</option>
                                <option value="<" selected=(params.op_input == "<")>"less than"</option>
                                <option value="gte" selected=(params.op_input == "gte")>"gte — alias of >="</option>
                                <option value="gt" selected=(params.op_input == "gt")>"gt — alias of >"</option>
                                <option value="ge" selected=(params.op_input == "ge")>"ge — alias of >="</option>
                                <option value="lte" selected=(params.op_input == "lte")>"lte — alias of <="</option>
                                <option value="lt" selected=(params.op_input == "lt")>"lt — alias of <"</option>
                                <option value="le" selected=(params.op_input == "le")>"le — alias of <="</option>
                            </select>
                            <span class="field-hint">"Compared against the threshold value. Default at least (>=)."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="traverse-value">"Threshold value"</label>
                            <input
                                class="input input-mono"
                                id="traverse-value"
                                name="value"
                                type="number"
                                step="any"
                                value=(params.value_input.as_str())
                                inputmode="decimal"
                                placeholder="180"
                            >
                            <span class="field-hint">"Required when a metric name is set. Edges with no samples in the window never pass."</span>
                        </div>
                    </div>
                    <p class="form-note">"Edges are followed only when the edge is live at the valid instant and its aggregate over the window passes. A metric predicate requires a non-empty window (the backend rejects missing or inverted windows). This form defaults the window to the last hour; for historical data set both window bounds explicitly."</p>
                </fieldset>

                <div class="form-actions">
                    <button class="btn btn-primary" type="submit">
                        (icon(Icon::Search))
                        "Run traversal"
                    </button>
                    <a class="btn btn-ghost" href="/traverse">"Reset"</a>
                    <span class="form-note">"Times accept RFC 3339 UTC, epoch microseconds or now. The start selector is kind:key."</span>
                </div>
            </div>
        </form>

        if let Some(message) = &parse_error {
            <div class="alert alert-warn" role="alert">
                (icon(Icon::Alert))
                <div class="alert-body">
                    <p class="alert-title">"Check the query fields"</p>
                    <p>(message.as_str())</p>
                </div>
            </div>
        } else if !has_start {
            <section class="card" aria-labelledby="traverse-empty-title">
                <div class="card-body">
                    <div class="empty">
                        <span class="empty-icon">(icon(Icon::Route))</span>
                        <h2 class="empty-title" id="traverse-empty-title">"Start from an entity"</h2>
                        <p class="empty-body">
                            "Enter a start selector (kind:key) above to walk the graph. The walk reads the graph as it was at the valid instant and follows live edges according to direction, depth, relation types and the optional metric predicate over its window."
                        </p>
                        <p class="empty-body">
                            "Without a metric name every live edge matching the filters is followed. With a metric name a non-empty window is required for samples to match; this form defaults it to the last hour."
                        </p>
                        <div class="empty-actions">
                            <a class="btn" href="/graph">
                                (icon(Icon::Graph))
                                "Open graph explorer"
                            </a>
                            <a class="btn btn-ghost" href="/history">
                                (icon(Icon::Clock))
                                "Browse entities"
                            </a>
                        </div>
                        if !examples.is_empty() {
                            <div class="stack-sm">
                                <p class="form-note">"With the canonical demo scenario loaded, try:"</p>
                                <div class="scenario-grid">
                                    for link in &examples {
                                        <a class="scenario-link" href=(link.href.as_str())>
                                            <span class="when">(link.detail.as_str())</span>
                                            <span class="what">(link.title.as_str())</span>
                                        </a>
                                    }
                                </div>
                            </div>
                        }
                    </div>
                </div>
            </section>
        } else if let Some(result) = &prepared {
            match result {
                Err(error) => {
                    backend_error(error: error)
                    <div class="row wrap">
                        <a class="btn" href="/history">"Browse entities"</a>
                        <a class="btn btn-ghost" href="/graph">"Graph explorer"</a>
                    </div>
                }
                Ok(prep) => {
                    <div class="row wrap between" aria-label="Traversal summary">
                        <div class="row wrap">
                            <span class="badge badge-lime">(format!("AS OF {}", prep.as_of_label))</span>
                            if let Some(tx) = prep.tx {
                                <span class="badge badge-info">(format!("tx {tx}"))</span>
                            } else {
                                <span class="badge badge-neutral">"latest belief"</span>
                            }
                            <span class="badge badge-neutral">(format!("{} nodes", prep.node_count))</span>
                            <span class="badge badge-neutral">(format!("{} edges", prep.edge_count))</span>
                            <span class="badge badge-neutral">(format!("examined {}", prep.examined))</span>
                            if let Some(pred) = &prep.predicate {
                                <span class="badge badge-gold">(pred.label.as_str())</span>
                            }
                            <span class="badge badge-neutral">(prep.page_range.as_str())</span>
                            if prep.page.has_more {
                                <span class="badge badge-info">"more pages"</span>
                            }
                        </div>
                        <div class="row wrap">
                            <a class="chip" href=(prep.path_href.as_str())>
                                (icon(Icon::Flag))
                                "Path from start"
                            </a>
                            if let Some(href) = &prep.start_history_href {
                                <a class="chip" href=(href.as_str())>
                                    (icon(Icon::Clock))
                                    "Start history"
                                </a>
                            }
                            <a class="chip" href=(prep.as_of_href.as_str())>
                                (icon(Icon::Graph))
                                "AS OF this instant"
                            </a>
                        </div>
                    </div>

                    if prep.page.total > 0 {
                        <div class="row wrap between pager" role="navigation" aria-label="Result pages">
                            <span class="subtle xsmall">(prep.page_range.as_str())</span>
                            <div class="row wrap">
                                if let Some(href) = &prep.pager_first {
                                    <a class="btn btn-sm btn-ghost" href=(href.as_str())>"First page"</a>
                                }
                                if let Some(href) = &prep.pager_previous {
                                    <a class="btn btn-sm btn-ghost" href=(href.as_str())>"Previous page"</a>
                                }
                                if let Some(href) = &prep.pager_next {
                                    <a class="btn btn-sm btn-primary" href=(href.as_str())>"Next page"(icon(Icon::ArrowRight))</a>
                                }
                            </div>
                        </div>
                    }

                    if let Some(message) = &prep.snapshot_error {
                        <div class="alert alert-warn" role="status">
                            (icon(Icon::Alert))
                            <div class="alert-body">
                                <p class="alert-title">"Labels could not be resolved from an AS OF snapshot"</p>
                                <p>
                                    "The traversal succeeded, but the follow-up snapshot at "
                                    (prep.as_of_label.as_str())
                                    " failed ("
                                    (message.as_str())
                                    "). The tables below show #ids where kind/key labels are unknown; the traversal data itself is complete."
                                </p>
                            </div>
                        </div>
                    }

                    if let Some(pred) = &prep.predicate {
                        <div class="alert alert-info" role="note">
                            (icon(Icon::Info))
                            <div class="alert-body">
                                <p class="alert-title">"Metric predicate: "(pred.label.as_str())</p>
                                <p>
                                    "A hop is only followed when the edge is live at the valid instant and its aggregate over the metric window "
                                    (pred.window_label.as_str())
                                    " passes the comparison. Edges with no samples in that window are skipped; use aggregation count with at least 1 to require samples."
                                </p>
                                <p class="xsmall">"window: "(pred.window_rfc.as_str())</p>
                            </div>
                        </div>
                    } else {
                        <p class="table-note">
                            "No metric predicate was applied: every live edge matching direction, relation types and depth was followed. Fill in Metric name and Threshold value to filter hops by an edge metric."
                        </p>
                    }

                    if prep.start_live == Some(false) {
                        <div class="alert alert-warn" role="status">
                            (icon(Icon::Alert))
                            <div class="alert-body">
                                <p class="alert-title">"Start node is not in the follow-up snapshot"</p>
                                <p>
                                    "The traversal succeeded, but the AS OF snapshot at "
                                    (prep.as_of_label.as_str())
                                    " does not contain the start node. The API rejects a start that is absent at the requested at/tx with 404, so this usually means the snapshot and traversal used a different instant or belief."
                                </p>
                                <p class="xsmall">
                                    "Check "<a href=(prep.as_of_href.as_str())>"AS OF at this instant"</a>" or the entity history for when it existed."
                                </p>
                            </div>
                        </div>
                    }

                    if prep.edge_count == 0 {
                        <div class="alert alert-info" role="note">
                            (icon(Icon::Info))
                            <div class="alert-body">
                                <p class="alert-title">"No edges were followed"</p>
                                <p>
                                    "Only the start node is in the result. Check that the start is live at the valid instant, that direction and relation types include the edges you expect, that max_depth allows the hop, and (when a metric predicate is set) that the metric window contains samples passing the comparison."
                                </p>
                            </div>
                        </div>
                    }

                    graph_view(
                        nodes: &prep.graph_nodes,
                        edges: &prep.graph_edges,
                        legend: &prep.legend,
                        empty_message: prep.empty_message.as_str(),
                        show_edge_labels: true,
                    )

                    <section class="card" aria-labelledby="traverse-nodes-title">
                        <div class="card-head">
                            <div class="card-head-text">
                                <h2 class="card-title" id="traverse-nodes-title">"Visited nodes"</h2>
                                <p class="card-desc">"Breadth-first order, including the start node at depth 0. Keys link to entity history; the via edge links to relation metrics."</p>
                            </div>
                            <span class="badge badge-neutral">(prep.node_count)" rows"</span>
                        </div>
                        <div class="card-body">
                            if prep.visited_rows.is_empty() {
                                <p class="table-note">"The traversal returned no nodes."</p>
                            } else {
                                <div class="table-region" role="region" aria-label="Visited nodes table" tabindex="0">
                                    <table class="data-table">
                                        <caption>"Visited nodes in breadth-first order (depth, id, node, via edge, path)"</caption>
                                        <thead>
                                            <tr>
                                                <th scope="col">"Depth"</th>
                                                <th scope="col">"ID"</th>
                                                <th scope="col">"Node"</th>
                                                <th scope="col">"Via edge"</th>
                                                <th scope="col">"Path"</th>
                                            </tr>
                                        </thead>
                                        <tbody>
                                            for row in &prep.visited_rows {
                                                <tr>
                                                    <td class="num">(row.depth)</td>
                                                    <th scope="row" class="mono">(row.id)</th>
                                                    <td>
                                                        if row.resolved {
                                                            kind_badge(kind: row.kind.as_str())
                                                            if let Some(href) = &row.history_href {
                                                                <a class="cell-key" href=(href.as_str()) title=(row.key.as_str())>(row.key.as_str())</a>
                                                            } else {
                                                                <span class="mono">(row.key.as_str())</span>
                                                            }
                                                        } else {
                                                            <span class="mono">(row.key.as_str())</span>
                                                            <span class="subtle xsmall">" unresolved"</span>
                                                        }
                                                    </td>
                                                    <td>
                                                        if let Some(via) = row.via {
                                                            if let Some(href) = &row.via_href {
                                                                <a class="mono" href=(href.as_str()) title="Open relation metrics for the via edge">(format!("#{via}"))</a>
                                                            } else {
                                                                <span class="mono">(format!("#{via}"))</span>
                                                            }
                                                        } else {
                                                            <span class="subtle xsmall">"start"</span>
                                                        }
                                                    </td>
                                                    <td class="mono xsmall">
                                                        for (index, label) in row.path.iter().enumerate() {
                                                            if index > 0 {
                                                                <span aria-hidden="true">" → "</span>
                                                            }
                                                            <span>(label.as_str())</span>
                                                        }
                                                    </td>
                                                </tr>
                                            }
                                        </tbody>
                                    </table>
                                </div>
                            }
                        </div>
                    </section>

                    <section class="card" aria-labelledby="traverse-edges-title">
                        <div class="card-head">
                            <div class="card-head-text">
                                <h2 class="card-title" id="traverse-edges-title">"Traversed edges"</h2>
                                <p class="card-desc">"Each edge used to reach a new node, in id order. The metrics link opens the relation series with the same window."</p>
                            </div>
                            <span class="badge badge-neutral">(prep.edge_rows.len())" rows"</span>
                        </div>
                        <div class="card-body">
                            if prep.edge_rows.is_empty() {
                                <p class="table-note">"No edges were traversed."</p>
                            } else {
                                <div class="table-region" role="region" aria-label="Traversed edges table" tabindex="0">
                                    <table class="data-table">
                                        <caption>"Edges traversed by the breadth-first walk"</caption>
                                        <thead>
                                            <tr>
                                                <th scope="col">"ID"</th>
                                                <th scope="col">"Type"</th>
                                                <th scope="col">"From → To"</th>
                                                <th scope="col">"Actions"</th>
                                            </tr>
                                        </thead>
                                        <tbody>
                                            for row in &prep.edge_rows {
                                                <tr>
                                                    <th scope="row" class="mono">(row.id)</th>
                                                    <td>
                                                        if let Some(rel_type) = &row.rel_type {
                                                            <span class="badge badge-neutral">(rel_type.as_str())</span>
                                                        } else {
                                                            <span class="subtle xsmall">"unknown"</span>
                                                        }
                                                    </td>
                                                    <td class="mono xsmall">
                                                        if let Some(href) = &row.from_href {
                                                            <a href=(href.as_str())>(row.from.as_str())</a>
                                                        } else {
                                                            <span>(row.from.as_str())</span>
                                                        }
                                                        <span aria-hidden="true">" → "</span>
                                                        if let Some(href) = &row.to_href {
                                                            <a href=(href.as_str())>(row.to.as_str())</a>
                                                        } else {
                                                            <span>(row.to.as_str())</span>
                                                        }
                                                    </td>
                                                    <td>
                                                        <div class="table-actions">
                                                            <a class="btn btn-sm btn-ghost" href=(row.metrics_href.as_str())>"Metrics"</a>
                                                        </div>
                                                    </td>
                                                </tr>
                                            }
                                        </tbody>
                                    </table>
                                </div>
                            }
                        </div>
                        <div class="card-foot">
                            <span>"The metric window is independent of the traversal instant: an edge is only followed if it is live at the valid instant and its metric window passes the predicate."</span>
                        </div>
                    </section>
                }
            }
        }
    })
}
