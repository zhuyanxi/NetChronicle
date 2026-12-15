//! `/path` — cheapest route between two entities at a valid instant.
//!
//! Supports hop-count weighting (`weight=hops`) and metric weighting
//! (`weight=metric`, with a metric, aggregation and non-empty window). The page
//! validates its inputs, detects the known NC-009 hops/route disagreement, and
//! renders the resolved route as a graph plus a step-by-step table.

use std::collections::HashMap;

use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, page, query_params},
    view::{View, view},
};

use crate::client::models::{
    AsOfResponse, Edge, Node, PathRequest, PathResponse, Selector, WindowIn,
};
use crate::client::{ApiClient, ApiError, AsOfQuery, ConsoleState, encode_segment};
use crate::components::graph::{GraphEdgeInput, GraphNodeInput, LegendItem, graph_view};
use crate::components::{backend_error, error_status, kind_badge, page_header};
use crate::ui::{Icon, PageMeta, icon};
use crate::util::parse::{parse_opt_u64, selector, split_csv};
use crate::util::props::format_metric;
use crate::util::time::{format_rfc3339, format_ts, now_micros, parse_time};

const AGGS: [&str; 7] = ["avg", "mean", "sum", "max", "min", "count", "p99"];
const DEFAULT_METRIC_NAMES: [&str; 3] = ["rps", "latency_p99", "error_count"];
const MAX_LIMIT: usize = 100_000;
const DEFAULT_MAX_DEPTH: u8 = 8;
const MAX_DEPTH: u8 = 255;

#[query_params(error = bad_request)]
struct PathQuery {
    src: Option<String>,
    dst: Option<String>,
    at: Option<String>,
    wfrom: Option<String>,
    wto: Option<String>,
    tx: Option<String>,
    max_depth: Option<String>,
    direction: Option<String>,
    rel_types: Option<String>,
    weight: Option<String>,
    metric: Option<String>,
    agg: Option<String>,
}

#[derive(Debug, Clone)]
struct PathParams {
    // Values echoed back into the form.
    src_raw: String,
    dst_raw: String,
    at_input: String,
    wfrom_input: String,
    wto_input: String,
    max_depth_input: String,
    tx_input: String,
    rel_types_input: String,
    weight: String,
    metric_input: String,
    agg_input: String,
    // Parsed/validated values.
    src: Option<Selector>,
    dst: Option<Selector>,
    at_us: i64,
    window: Option<(i64, i64)>,
    tx: Option<u64>,
    max_depth: u8,
    direction: String,
    rel_types: Vec<String>,
}

struct PathLoaded {
    response: PathResponse,
    snapshot: Option<AsOfResponse>,
    snapshot_error: Option<ApiError>,
}

/// Display information for one entity id on the route.
#[derive(Debug, Clone)]
struct NodeCell {
    id: u64,
    resolved: bool,
    kind: String,
    key: String,
    history_href: Option<String>,
}

/// One step of the route table: from node, edge, to node.
struct PathStepRow {
    step: usize,
    edge_id: u64,
    rel_type: Option<String>,
    from: NodeCell,
    to: NodeCell,
    metrics_href: String,
}

/// Everything the result view needs, computed before entering `view!`.
struct PathPrepared {
    found: bool,
    as_of_label: String,
    tx: Option<u64>,
    hops: u32,
    route_edges: usize,
    cost: String,
    weight_label: String,
    cost_note: String,
    constraints: String,
    nc009: bool,
    snapshot_error: Option<String>,
    as_of_href: String,
    traverse_href: String,
    src_history_href: Option<String>,
    dst_history_href: Option<String>,
    wider_depth_href: String,
    src_display: String,
    dst_display: String,
    liveness_note: String,
    graph_nodes: Vec<GraphNodeInput>,
    graph_edges: Vec<GraphEdgeInput>,
    legend: Vec<LegendItem>,
    empty_message: String,
    steps: Vec<PathStepRow>,
}

fn enc(value: &str) -> String {
    encode_segment(value)
}

fn selector_text(kind: &str, key: &str) -> String {
    format!("{kind}:{key}")
}

fn history_href(kind: &str, key: &str) -> String {
    format!("/history?kind={}&key={}", enc(kind), enc(key))
}

/// Link to the relation metrics page for a route edge, preserving whichever
/// context is known.
#[allow(clippy::too_many_arguments)]
fn metrics_href(
    edge_id: u64,
    src: Option<&NodeCell>,
    dst: Option<&NodeCell>,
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
    if let Some(src) = src.filter(|cell| cell.resolved) {
        href.push_str(&format!(
            "&src={}",
            enc(&selector_text(&src.kind, &src.key))
        ));
    }
    if let Some(dst) = dst.filter(|cell| cell.resolved) {
        href.push_str(&format!(
            "&dst={}",
            enc(&selector_text(&dst.kind, &dst.key))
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

fn parse_params(query: &PathQuery, now: i64) -> (PathParams, Option<String>) {
    let raw = |value: &Option<String>| value.as_deref().unwrap_or("").trim().to_string();
    let mut error: Option<String> = None;
    let mut set_error = |message: String| {
        if error.is_none() {
            error = Some(message);
        }
    };

    let src_raw = raw(&query.src);
    let dst_raw = raw(&query.dst);
    // A fresh visit with neither selector shows guidance instead of an error;
    // as soon as one side is supplied the missing side is a validation error.
    let both_empty = src_raw.is_empty() && dst_raw.is_empty();
    let src = if both_empty {
        None
    } else {
        match selector(&src_raw, "src (kind:key)") {
            Ok((kind, key)) => Some(Selector { kind, key }),
            Err(message) => {
                set_error(message);
                None
            }
        }
    };
    let dst = if both_empty {
        None
    } else {
        match selector(&dst_raw, "dst (kind:key)") {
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
        (now_str, now)
    } else {
        match parse_time(&at_raw) {
            Ok(value) => (format_rfc3339(value), value),
            Err(message) => {
                set_error(message);
                (at_raw.clone(), now)
            }
        }
    };

    let wfrom_raw = raw(&query.wfrom);
    let wto_raw = raw(&query.wto);
    let (wfrom_input, wto_input, window) = match (wfrom_raw.as_str(), wto_raw.as_str()) {
        ("", "") => (String::new(), String::new(), None),
        ("", _) | (_, "") => {
            set_error("Set both window bounds (from and to), or leave both empty.".to_string());
            (wfrom_raw.clone(), wto_raw.clone(), None)
        }
        _ => match (parse_time(&wfrom_raw), parse_time(&wto_raw)) {
            (Ok(from), Ok(to)) => {
                if from >= to {
                    set_error(
                        "Metric window must be non-empty: window from must be earlier than window to."
                            .to_string(),
                    );
                    (wfrom_raw.clone(), wto_raw.clone(), None)
                } else {
                    (format_rfc3339(from), format_rfc3339(to), Some((from, to)))
                }
            }
            (Err(message), _) | (_, Err(message)) => {
                set_error(message);
                (wfrom_raw.clone(), wto_raw.clone(), None)
            }
        },
    };

    let weight_raw = raw(&query.weight).to_ascii_lowercase();
    let weight = match weight_raw.as_str() {
        "" | "hops" | "hop" => "hops".to_string(),
        "metric" => "metric".to_string(),
        other => {
            set_error(format!("weight must be hops or metric, got {other:?}"));
            "hops".to_string()
        }
    };

    let metric_input = raw(&query.metric);
    let mut agg_input = raw(&query.agg).to_ascii_lowercase();
    if agg_input.is_empty() {
        agg_input = "avg".to_string();
    }
    if weight == "metric" {
        if metric_input.is_empty() {
            set_error(
                "weight = metric requires a metric name (for example latency_p99).".to_string(),
            );
        }
        if !AGGS.contains(&agg_input.as_str()) {
            set_error(format!(
                "agg must be one of {}, got {agg_input:?}",
                AGGS.join(", ")
            ));
        }
        if window.is_none() && wfrom_raw.is_empty() && wto_raw.is_empty() {
            set_error(
                "weight = metric requires a non-empty window: set Window from and Window to with from earlier than to. Without samples every edge costs 1.0."
                    .to_string(),
            );
        }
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

    let params = PathParams {
        src_raw,
        dst_raw,
        at_input,
        wfrom_input,
        wto_input,
        max_depth_input,
        tx_input: tx_raw,
        rel_types_input,
        weight,
        metric_input,
        agg_input,
        src,
        dst,
        at_us,
        window,
        tx,
        max_depth,
        direction,
        rel_types,
    };
    (params, error)
}

fn build_request(params: &PathParams) -> PathRequest {
    let metric_mode = params.weight == "metric";
    PathRequest {
        src: params.src.clone().unwrap_or_default(),
        dst: params.dst.clone().unwrap_or_default(),
        at: Some(format_rfc3339(params.at_us)),
        window: params.window.map(|(from, to)| WindowIn {
            from: format_rfc3339(from),
            to: format_rfc3339(to),
        }),
        tx: params.tx,
        max_depth: Some(params.max_depth),
        direction: Some(params.direction.clone()),
        rel_types: if params.rel_types.is_empty() {
            None
        } else {
            Some(params.rel_types.clone())
        },
        weight: Some(params.weight.clone()),
        metric: if metric_mode {
            Some(params.metric_input.clone())
        } else {
            None
        },
        agg: if metric_mode {
            Some(params.agg_input.clone())
        } else {
            None
        },
    }
}

async fn load_path(api: &ApiClient, params: &PathParams) -> Result<PathLoaded, ApiError> {
    let response = api.path(&build_request(params)).await?;
    let mut snapshot = None;
    let mut snapshot_error = None;
    // The snapshot resolves labels for a found route and endpoint liveness for
    // a missing one, so it is fetched in both cases; a failure never hides the
    // path result itself.
    let snapshot_query = AsOfQuery {
        t: Some(format_rfc3339(response.as_of)),
        tx: response.tx,
        limit: Some(MAX_LIMIT),
        ..Default::default()
    };
    match api.as_of(&snapshot_query).await {
        Ok(as_of) => snapshot = Some(as_of),
        Err(error) => snapshot_error = Some(error),
    }
    Ok(PathLoaded {
        response,
        snapshot,
        snapshot_error,
    })
}

/// Builds a link to this page with the same constraints and a different depth
/// bound.
fn path_self_href(params: &PathParams, max_depth: u8) -> String {
    let mut href = format!(
        "/path?src={}&dst={}&at={}&max_depth={}&direction={}&weight={}",
        enc(&params
            .src
            .as_ref()
            .map(|s| selector_text(&s.kind, &s.key))
            .unwrap_or_default()),
        enc(&params
            .dst
            .as_ref()
            .map(|s| selector_text(&s.kind, &s.key))
            .unwrap_or_default()),
        enc(&format_rfc3339(params.at_us)),
        max_depth,
        enc(&params.direction),
        enc(&params.weight),
    );
    if let Some((from, to)) = params.window {
        href.push_str(&format!(
            "&wfrom={}&wto={}",
            enc(&format_rfc3339(from)),
            enc(&format_rfc3339(to))
        ));
    }
    if let Some(tx) = params.tx {
        href.push_str(&format!("&tx={tx}"));
    }
    if !params.rel_types.is_empty() {
        href.push_str(&format!("&rel_types={}", enc(&params.rel_types.join(","))));
    }
    if params.weight == "metric" {
        href.push_str(&format!(
            "&metric={}&agg={}",
            enc(&params.metric_input),
            enc(&params.agg_input)
        ));
    }
    href
}

/// Resolves the route into graph inputs, summary strings and step rows.
fn prepare_path(data: &PathLoaded, params: &PathParams) -> PathPrepared {
    let response = &data.response;
    let as_of_rfc = format_rfc3339(response.as_of);
    let as_of_label = format_ts(response.as_of);

    let metric_mode = params.weight == "metric";
    let weight_label = if metric_mode {
        format!("metric {} ({})", params.metric_input, params.agg_input)
    } else {
        "hops".to_string()
    };
    let cost_note = if metric_mode {
        match params.window {
            Some((from, to)) => format!(
                "Metric-weighted: cost is the sum of per-edge {} ({}) over the window [{}, {}); an edge with no samples in the window costs 1.0 (missing telemetry).",
                params.metric_input,
                params.agg_input,
                format_ts(from),
                format_ts(to)
            ),
            None => {
                "Metric-weighted: a metric window is required; without one every edge costs 1.0."
                    .to_string()
            }
        }
    } else {
        "Hop-weighted: cost equals the number of edges (each edge costs 1.0).".to_string()
    };
    let window_from = params.window.map(|(from, _)| format_rfc3339(from));
    let window_to = params.window.map(|(_, to)| format_rfc3339(to));

    let src_display = params
        .src
        .as_ref()
        .map(|src| selector_text(&src.kind, &src.key))
        .unwrap_or_else(|| params.src_raw.clone());
    let dst_display = params
        .dst
        .as_ref()
        .map(|dst| selector_text(&dst.kind, &dst.key))
        .unwrap_or_else(|| params.dst_raw.clone());
    let src_history_href = params
        .src
        .as_ref()
        .map(|src| history_href(&src.kind, &src.key));
    let dst_history_href = params
        .dst
        .as_ref()
        .map(|dst| history_href(&dst.kind, &dst.key));
    let as_of_href = format!("/graph?mode=as-of&t={}", enc(&as_of_rfc));

    let mut traverse_href = format!(
        "/traverse?start={}&at={}&max_depth=3&direction={}",
        enc(&params
            .src
            .as_ref()
            .map(|s| selector_text(&s.kind, &s.key))
            .unwrap_or_default()),
        enc(&as_of_rfc),
        enc(&params.direction)
    );
    if !params.rel_types.is_empty() {
        traverse_href.push_str(&format!("&rel_types={}", enc(&params.rel_types.join(","))));
    }
    let wider_depth_href = path_self_href(params, MAX_DEPTH);

    let rel_desc = if params.rel_types.is_empty() {
        "all relation types".to_string()
    } else {
        format!("relation types {}", params.rel_types.join(", "))
    };
    let mut constraints = format!(
        "direction {} · {} · max_depth {} · weight {}",
        params.direction, rel_desc, params.max_depth, weight_label
    );
    if let Some(tx) = params.tx {
        constraints.push_str(&format!(" · tx {tx}"));
    }
    if metric_mode {
        match params.window {
            Some((from, to)) => {
                constraints.push_str(&format!(
                    " · window [{}, {})",
                    format_ts(from),
                    format_ts(to)
                ));
            }
            None => constraints.push_str(" · no window"),
        }
    }

    let nc009 = response.found && response.hops as usize != response.edges.len();
    let snapshot_error = data
        .snapshot_error
        .as_ref()
        .map(|error| format!("{} · {}", error.label(), error.message));
    let liveness_note = match &data.snapshot {
        Some(snapshot) => {
            let src_live = params.src.as_ref().map(|src| {
                snapshot
                    .nodes
                    .iter()
                    .any(|node| node.kind == src.kind && node.key == src.key)
            });
            let dst_live = params.dst.as_ref().map(|dst| {
                snapshot
                    .nodes
                    .iter()
                    .any(|node| node.kind == dst.kind && node.key == dst.key)
            });
            match (src_live, dst_live) {
                (Some(src_live), Some(dst_live)) => format!(
                    "Endpoint liveness at {}: source {} is {}, destination {} is {}.",
                    as_of_label,
                    src_display,
                    if src_live { "live" } else { "not live" },
                    dst_display,
                    if dst_live { "live" } else { "not live" }
                ),
                _ => String::new(),
            }
        }
        None => String::new(),
    };

    let mut graph_nodes: Vec<GraphNodeInput> = Vec::new();
    let mut graph_edges: Vec<GraphEdgeInput> = Vec::new();
    let mut legend: Vec<LegendItem> = Vec::new();
    let mut steps: Vec<PathStepRow> = Vec::new();
    let mut empty_message = String::new();

    if response.found {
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
        if let (Some(src), Some(&first)) = (params.src.as_ref(), response.nodes.first()) {
            identities
                .entry(first)
                .or_insert_with(|| (src.kind.clone(), src.key.clone()));
        }
        if let (Some(dst), Some(&last)) = (params.dst.as_ref(), response.nodes.last()) {
            identities
                .entry(last)
                .or_insert_with(|| (dst.kind.clone(), dst.key.clone()));
        }
        let cell_for = |id: u64| -> NodeCell {
            match identities.get(&id) {
                Some((kind, key)) => NodeCell {
                    id,
                    resolved: true,
                    kind: kind.clone(),
                    key: key.clone(),
                    history_href: Some(history_href(kind, key)),
                },
                None => NodeCell {
                    id,
                    resolved: false,
                    kind: String::new(),
                    key: format!("#{id}"),
                    history_href: None,
                },
            }
        };

        let total_nodes = response.nodes.len();
        for (index, id) in response.nodes.iter().enumerate() {
            let cell = cell_for(*id);
            let position = index + 1;
            let tone: &'static str = if index == 0 {
                "start"
            } else if index + 1 == total_nodes {
                "end"
            } else {
                "highlight"
            };
            let node_input = if let Some(node) = nodes_by_id.get(id).copied() {
                let href = cell
                    .history_href
                    .clone()
                    .unwrap_or_else(|| "/graph".to_string());
                GraphNodeInput::from_node(node, href)
                    .with_tone(tone)
                    .with_badge(position.to_string())
                    .with_aria(format!(
                        "{} {} at route position {}, open history",
                        node.kind, node.key, position
                    ))
            } else if cell.resolved {
                let synthetic = Node {
                    id: cell.id,
                    kind: cell.kind.clone(),
                    key: cell.key.clone(),
                    valid_from: 0,
                    valid_to: None,
                    props: Default::default(),
                };
                let href = cell
                    .history_href
                    .clone()
                    .unwrap_or_else(|| "/graph".to_string());
                GraphNodeInput::from_node(&synthetic, href)
                    .with_tone(tone)
                    .with_badge(position.to_string())
                    .with_aria(format!(
                        "{} {} at route position {}, open history",
                        cell.kind, cell.key, position
                    ))
            } else {
                GraphNodeInput {
                    id: cell.id,
                    kind: "unknown".to_string(),
                    key: cell.key.clone(),
                    label: cell.key.clone(),
                    sub: "unresolved".to_string(),
                    tone,
                    badge: Some(position.to_string()),
                    href: "/graph".to_string(),
                    aria: format!(
                        "node {} at route position {}, snapshot labels unavailable, open graph explorer",
                        cell.id, position
                    ),
                }
            };
            graph_nodes.push(node_input);
        }

        for (index, edge_id) in response.edges.iter().enumerate() {
            let eid = *edge_id;
            let from_cell = response
                .nodes
                .get(index)
                .map(|id| cell_for(*id))
                .unwrap_or_else(|| cell_for(0));
            let to_cell = response
                .nodes
                .get(index + 1)
                .map(|id| cell_for(*id))
                .unwrap_or_else(|| cell_for(0));

            let snapshot_edge = edges_by_id.get(&eid).copied();
            let rel_type = snapshot_edge.map(|edge| edge.rel_type.clone());
            let metrics = match snapshot_edge {
                Some(edge) => {
                    let edge_from = cell_for(edge.src);
                    let edge_to = cell_for(edge.dst);
                    metrics_href(
                        eid,
                        Some(&edge_from),
                        Some(&edge_to),
                        Some(edge.rel_type.as_str()),
                        window_from.as_deref(),
                        window_to.as_deref(),
                    )
                }
                None => metrics_href(
                    eid,
                    Some(&from_cell),
                    Some(&to_cell),
                    None,
                    window_from.as_deref(),
                    window_to.as_deref(),
                ),
            };

            if let Some(edge) = snapshot_edge {
                graph_edges.push(
                    GraphEdgeInput::from_edge(edge, metrics.clone())
                        .with_tone("path")
                        .with_label(edge.rel_type.clone())
                        .with_aria(format!(
                            "{} route edge from {} to {}, open relation metrics",
                            edge.rel_type, from_cell.key, to_cell.key
                        )),
                );
            } else if from_cell.id != 0 && to_cell.id != 0 {
                graph_edges.push(GraphEdgeInput {
                    id: eid,
                    src: from_cell.id,
                    dst: to_cell.id,
                    rel_type: "unknown".to_string(),
                    label: format!("route edge #{}", eid),
                    tone: "path",
                    href: metrics.clone(),
                    aria: format!(
                        "route edge {} from {} to {}, open relation metrics",
                        eid, from_cell.key, to_cell.key
                    ),
                });
            }

            steps.push(PathStepRow {
                step: index + 1,
                edge_id: eid,
                rel_type,
                from: from_cell,
                to: to_cell,
                metrics_href: metrics,
            });
        }

        legend.push(LegendItem::new("start", "legend-swatch start"));
        if total_nodes > 1 {
            legend.push(LegendItem::new("end", "legend-swatch end"));
        }
        if total_nodes > 2 {
            legend.push(LegendItem::new("via", "legend-swatch highlight"));
        }
        if !graph_edges.is_empty() {
            legend.push(LegendItem::new("route edge", "legend-line path"));
        }
        if graph_nodes.is_empty() {
            empty_message = format!("No route nodes were returned at {as_of_label}.");
        }
    }

    PathPrepared {
        found: response.found,
        as_of_label,
        tx: response.tx,
        hops: response.hops,
        route_edges: response.edges.len(),
        cost: format_metric(response.cost),
        weight_label,
        cost_note,
        constraints,
        nc009,
        snapshot_error,
        as_of_href,
        traverse_href,
        src_history_href,
        dst_history_href,
        wider_depth_href,
        src_display,
        dst_display,
        liveness_note,
        graph_nodes,
        graph_edges,
        legend,
        empty_message,
        steps,
    }
}

#[page(with(PageMeta::path()))]
async fn page(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let query = query_params::<PathQuery>(cx)?;
    let now = now_micros();
    let (params, parse_error) = parse_params(&query, now);
    let has_selector = params.src.is_some() || params.dst.is_some();
    let loaded: Option<Result<PathLoaded, ApiError>> = if parse_error.is_some() || !has_selector {
        None
    } else {
        Some(load_path(&state.api, &params).await)
    };
    let prepared: Option<Result<PathPrepared, ApiError>> = match &loaded {
        Some(Ok(data)) => Some(Ok(prepare_path(data, &params))),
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
    Ok(view! {
        (status)
        page_header(
            meta: PageMeta::path(),
            <a class="btn btn-ghost" href="/graph">
                (icon(Icon::Graph))
                "Graph explorer"
            </a>
            <a class="btn" href="/traverse">
                (icon(Icon::Route))
                "Traverse"
            </a>
        )

        <form method="get" action="/path" class="card" data-validate="true">
            <div class="card-head">
                <div class="card-head-text">
                    <h2 class="card-title">"Path query"</h2>
                    <p class="card-desc">"Find the cheapest route between two entities at a valid instant. Weight is either hop count or an aggregated edge metric over a window."</p>
                </div>
            </div>
            <div class="card-body">
                <div class="form-grid form-grid-wide">
                    <div class="field">
                        <label class="field-label" for="path-src">"Source" <span class="req">"*"</span></label>
                        <input
                            class="input input-mono"
                            id="path-src"
                            name="src"
                            type="text"
                            value=(params.src_raw.as_str())
                            placeholder="container:docker://api-7d9"
                            autocomplete="off"
                            spellcheck="false"
                            required=(true)
                        >
                        <span class="field-hint">"kind:key — for example container:docker://api-7d9."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="path-dst">"Destination" <span class="req">"*"</span></label>
                        <input
                            class="input input-mono"
                            id="path-dst"
                            name="dst"
                            type="text"
                            value=(params.dst_raw.as_str())
                            placeholder="container:docker://db-1"
                            autocomplete="off"
                            spellcheck="false"
                            required=(true)
                        >
                        <span class="field-hint">"kind:key — for example container:docker://db-1 or service:checkout."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="path-at">"Valid instant (at)"</label>
                        <input
                            class="input input-mono"
                            id="path-at"
                            name="at"
                            type="text"
                            value=(params.at_input.as_str())
                            placeholder="2024-01-15T10:32:30Z"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"The graph state the route uses: RFC 3339 UTC, epoch microseconds, or now. Default now "(format_ts(now))" — the clock at request time."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="path-max-depth">"Max depth"</label>
                        <input
                            class="input input-mono"
                            id="path-max-depth"
                            name="max_depth"
                            type="number"
                            min="1"
                            max="255"
                            step="1"
                            value=(params.max_depth_input.as_str())
                            inputmode="numeric"
                        >
                        <span class="field-hint">"Maximum hops allowed (1–255). Default 8."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="path-direction">"Direction"</label>
                        <select class="select" id="path-direction" name="direction">
                            <option value="out" selected=(params.direction == "out")>"out — follow outgoing edges"</option>
                            <option value="in" selected=(params.direction == "in")>"in — follow incoming edges"</option>
                            <option value="both" selected=(params.direction == "both")>"both — follow edges either way"</option>
                        </select>
                        <span class="field-hint">"Default out. Use both for an undirected route."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="path-rel-types">"Relation types" <span class="optional">"comma separated"</span></label>
                        <input
                            class="input input-mono"
                            id="path-rel-types"
                            name="rel_types"
                            type="text"
                            value=(params.rel_types_input.as_str())
                            placeholder="calls,routes_to"
                            autocomplete="off"
                            spellcheck="false"
                        >
                        <span class="field-hint">"Only route across these relation types. Empty = all types."</span>
                    </div>
                    <div class="field">
                        <label class="field-label" for="path-tx">"Belief (tx)" <span class="optional">"optional"</span></label>
                        <input
                            class="input input-mono"
                            id="path-tx"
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
                        <label class="field-label" for="path-weight">"Weight"</label>
                        <select class="select" id="path-weight" name="weight">
                            <option value="hops" selected=(params.weight == "hops")>"hops — fewest edges"</option>
                            <option value="metric" selected=(params.weight == "metric")>"metric — lowest aggregated edge metric"</option>
                        </select>
                        <span class="field-hint">"Metric weighting needs a metric name and a window; edges without samples cost 1.0."</span>
                    </div>
                </div>

                <fieldset class="fieldset">
                    <legend>"Metric weighting and window"</legend>
                    <div class="form-grid form-grid-wide">
                        <div class="field">
                            <label class="field-label" for="path-metric">"Metric" <span class="optional">"required when weight = metric"</span></label>
                            <input
                                class="input input-mono"
                                id="path-metric"
                                name="metric"
                                type="text"
                                value=(params.metric_input.as_str())
                                placeholder="latency_p99"
                                autocomplete="off"
                                spellcheck="false"
                            >
                            <span class="field-hint">"Edge metric to minimise; for example rps or latency_p99. Ignored for hop weighting."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="path-agg">"Aggregation"</label>
                            <select class="select" id="path-agg" name="agg">
                                <option value="avg" selected=(params.agg_input == "avg")>"avg — arithmetic mean"</option>
                                <option value="mean" selected=(params.agg_input == "mean")>"mean — alias of avg"</option>
                                <option value="sum" selected=(params.agg_input == "sum")>"sum"</option>
                                <option value="max" selected=(params.agg_input == "max")>"max"</option>
                                <option value="min" selected=(params.agg_input == "min")>"min"</option>
                                <option value="count" selected=(params.agg_input == "count")>"count — points in window"</option>
                                <option value="p99" selected=(params.agg_input == "p99")>"p99 — nearest-rank"</option>
                            </select>
                            <span class="field-hint">"Aggregation applied per edge before Dijkstra sums the weights."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="path-wfrom">"Window from" <span class="optional">"required for metric weight"</span></label>
                            <input
                                class="input input-mono"
                                id="path-wfrom"
                                name="wfrom"
                                type="text"
                                value=(params.wfrom_input.as_str())
                                placeholder="2024-01-15T10:30:00Z"
                                autocomplete="off"
                                spellcheck="false"
                            >
                            <span class="field-hint">"Inclusive start of [from, to). Leave both window fields empty for hop count."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="path-wto">"Window to" <span class="optional">"required for metric weight"</span></label>
                            <input
                                class="input input-mono"
                                id="path-wto"
                                name="wto"
                                type="text"
                                value=(params.wto_input.as_str())
                                placeholder="2024-01-15T10:35:00Z"
                                autocomplete="off"
                                spellcheck="false"
                            >
                            <span class="field-hint">"Exclusive end; must be later than window from."</span>
                        </div>
                    </div>
                    <p class="form-note">"Metric weight requires a metric name and a non-empty window. Without a window the engine charges 1.0 per edge, which silently degrades to hop count; edges with no samples in the window are also charged 1.0."</p>
                </fieldset>

                <div class="form-actions">
                    <button class="btn btn-primary" type="submit">
                        (icon(Icon::Search))
                        "Find path"
                    </button>
                    <a class="btn btn-ghost" href="/path">"Reset"</a>
                    <span class="form-note">"Times accept RFC 3339 UTC, epoch microseconds or now. Selectors are kind:key."</span>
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
        } else if let Some(result) = &prepared {
            match result {
                Err(error) => {
                    backend_error(error: error)
                    <div class="row wrap">
                        <a class="btn" href="/history">"Browse entities"</a>
                        <a class="btn btn-ghost" href="/graph">"Graph explorer"</a>
                    </div>
                    <p class="table-note">
                        "Selectors are kind:key and must resolve to an existing entity identity. The backend returns 404 when an endpoint was never written."
                    </p>
                }
                Ok(prep) => {
                    <div class="row wrap between" aria-label="Path summary">
                        <div class="row wrap">
                            if prep.found {
                                <span class="badge badge-ok">"route found"</span>
                            } else {
                                <span class="badge badge-warn">"no route found"</span>
                            }
                            <span class="badge badge-lime">(format!("AS OF {}", prep.as_of_label))</span>
                            if let Some(tx) = prep.tx {
                                <span class="badge badge-info">(format!("tx {tx}"))</span>
                            }
                            if prep.nc009 {
                                <span class="badge badge-warn">"hops vs route length disagree"</span>
                            }
                        </div>
                        <div class="row wrap">
                            <a class="chip" href=(prep.traverse_href.as_str())>
                                (icon(Icon::Route))
                                "Traverse from source"
                            </a>
                            if let Some(href) = &prep.src_history_href {
                                <a class="chip" href=(href.as_str())>
                                    (icon(Icon::Clock))
                                    "Source history"
                                </a>
                            }
                            if let Some(href) = &prep.dst_history_href {
                                <a class="chip" href=(href.as_str())>
                                    (icon(Icon::Clock))
                                    "Destination history"
                                </a>
                            }
                            <a class="chip" href=(prep.as_of_href.as_str())>
                                (icon(Icon::Graph))
                                "AS OF this instant"
                            </a>
                        </div>
                    </div>

                    <div class="result-summary" aria-label="Path result summary">
                        <div class="result-cell">
                            <span class="label">"Found"</span>
                            <span class="value">(if prep.found { "yes" } else { "no" })</span>
                        </div>
                        <div class="result-cell">
                            <span class="label">"Hops"</span>
                            <span class="value">(prep.hops)</span>
                        </div>
                        <div class="result-cell">
                            <span class="label">"Route edges"</span>
                            <span class="value">(prep.route_edges)</span>
                        </div>
                        <div class="result-cell">
                            <span class="label">"Cost"</span>
                            <span class="value">(prep.cost.as_str())</span>
                        </div>
                        <div class="result-cell">
                            <span class="label">"Weight"</span>
                            <span class="value">(prep.weight_label.as_str())</span>
                        </div>
                        <div class="result-cell">
                            <span class="label">"Valid instant"</span>
                            <span class="value">(prep.as_of_label.as_str())</span>
                        </div>
                    </div>

                    <p class="form-note">(prep.cost_note.as_str())</p>

                    if prep.nc009 {
                        <div class="alert alert-warn" role="alert">
                            (icon(Icon::Alert))
                            <div class="alert-body">
                                <p class="alert-title">"hops vs route length disagree; route is approximate (known metric-weighted path issue)"</p>
                                <p>
                                    "The engine reported "
                                    (prep.hops)
                                    " hop(s) but returned "
                                    (prep.route_edges)
                                    " edge(s) in the route. This is the known NC-009 defect: when max_depth binds during metric-weighted search, the summary can describe the optimal route while the nodes and edges describe a different chain. The step table below renders the returned route; treat the summary as approximate and derive displayed hop count from the route edges."
                                </p>
                            </div>
                        </div>
                    }

                    if let Some(message) = &prep.snapshot_error {
                        <div class="alert alert-warn" role="status">
                            (icon(Icon::Alert))
                            <div class="alert-body">
                                <p class="alert-title">"Labels could not be resolved from an AS OF snapshot"</p>
                                <p>
                                    "The path query succeeded, but the follow-up snapshot at "
                                    (prep.as_of_label.as_str())
                                    " failed ("
                                    (message.as_str())
                                    "). The tables below show #ids where kind/key labels are unknown; the route data itself is complete."
                                </p>
                            </div>
                        </div>
                    }

                    if prep.found {
                        graph_view(
                            nodes: &prep.graph_nodes,
                            edges: &prep.graph_edges,
                            legend: &prep.legend,
                            empty_message: prep.empty_message.as_str(),
                            show_edge_labels: true,
                        )

                        <section class="card" aria-labelledby="path-steps-title">
                            <div class="card-head">
                                <div class="card-head-text">
                                    <h2 class="card-title" id="path-steps-title">"Route steps"</h2>
                                    <p class="card-desc">"The returned route in source-to-destination order: from node, edge, to node. Each edge links to its relation metrics."</p>
                                </div>
                                <span class="badge badge-neutral">(prep.steps.len())" steps"</span>
                            </div>
                            <div class="card-body">
                                if prep.steps.is_empty() {
                                    <p class="table-note">"The route has no edges: source and destination resolve to the same node. The single route node is drawn above."</p>
                                } else {
                                    <div class="table-region" role="region" aria-label="Route steps table" tabindex="0">
                                        <table class="data-table">
                                            <caption>"Route steps from source to destination"</caption>
                                            <thead>
                                                <tr>
                                                    <th scope="col">"Step"</th>
                                                    <th scope="col">"From"</th>
                                                    <th scope="col">"Edge"</th>
                                                    <th scope="col">"To"</th>
                                                </tr>
                                            </thead>
                                            <tbody>
                                                for row in &prep.steps {
                                                    <tr>
                                                        <th scope="row" class="num">(row.step)</th>
                                                        <td>
                                                            if row.from.resolved {
                                                                kind_badge(kind: row.from.kind.as_str())
                                                                if let Some(href) = &row.from.history_href {
                                                                    <a class="cell-key" href=(href.as_str()) title=(row.from.key.as_str())>(row.from.key.as_str())</a>
                                                                } else {
                                                                    <span class="mono">(row.from.key.as_str())</span>
                                                                }
                                                            } else {
                                                                <span class="mono">(row.from.key.as_str())</span>
                                                                <span class="subtle xsmall">" unresolved"</span>
                                                            }
                                                        </td>
                                                        <td>
                                                            if let Some(rel_type) = &row.rel_type {
                                                                <span class="badge badge-neutral">(rel_type.as_str())</span>
                                                            } else {
                                                                <span class="subtle xsmall">"unknown type"</span>
                                                            }
                                                            <a class="mono" href=(row.metrics_href.as_str()) title="Open relation metrics for this edge">(format!("#{}", row.edge_id))</a>
                                                        </td>
                                                        <td>
                                                            if row.to.resolved {
                                                                kind_badge(kind: row.to.kind.as_str())
                                                                if let Some(href) = &row.to.history_href {
                                                                    <a class="cell-key" href=(href.as_str()) title=(row.to.key.as_str())>(row.to.key.as_str())</a>
                                                                } else {
                                                                    <span class="mono">(row.to.key.as_str())</span>
                                                                }
                                                            } else {
                                                                <span class="mono">(row.to.key.as_str())</span>
                                                                <span class="subtle xsmall">" unresolved"</span>
                                                            }
                                                        </td>
                                                    </tr>
                                                }
                                            </tbody>
                                        </table>
                                    </div>
                                }
                            </div>
                            <div class="card-foot">
                                <span>"Route constraints: "(prep.constraints.as_str())</span>
                                <a href=(prep.wider_depth_href.as_str())>"Retry with max_depth 255"</a>
                            </div>
                        </section>
                    } else {
                        <div class="empty" aria-labelledby="path-no-route-title">
                            <span class="empty-icon">(icon(Icon::Flag))</span>
                            <h2 class="empty-title" id="path-no-route-title">"No route found"</h2>
                            <p class="empty-body">
                                "Both selectors resolve to existing entity identities, but no route satisfies the current constraints at this valid instant."
                            </p>
                            if !prep.liveness_note.is_empty() {
                                <p class="empty-body">(prep.liveness_note.as_str())</p>
                            }
                            <ul class="small">
                                <li>"An endpoint may not be live at this instant (deleted, not created yet, or hidden by the belief commit tx)."</li>
                                <li>"Direction, relation types or max_depth may exclude the only route. The current constraints are: "(prep.constraints.as_str())</li>
                                <li>"For weight = metric, the window must be set and contain samples; missing samples cost 1.0, so they do not block a route, but without a window every edge costs 1.0 and the result matches hop weighting."</li>
                            </ul>
                            <div class="empty-actions">
                                <a class="btn" href=(prep.as_of_href.as_str())>
                                    (icon(Icon::Graph))
                                    "AS OF at this instant"
                                </a>
                                <a class="btn" href=(prep.traverse_href.as_str())>
                                    (icon(Icon::Route))
                                    "Traverse from source"
                                </a>
                                <a class="btn btn-ghost" href=(prep.wider_depth_href.as_str())>"Retry with max_depth 255"</a>
                                if let Some(href) = &prep.src_history_href {
                                    <a class="btn btn-ghost" href=(href.as_str())>"Source history"</a>
                                }
                                if let Some(href) = &prep.dst_history_href {
                                    <a class="btn btn-ghost" href=(href.as_str())>"Destination history"</a>
                                }
                            </div>
                            <p class="table-note">
                                "Source: "(prep.src_display.as_str())" · Destination: "(prep.dst_display.as_str())
                            </p>
                        </div>
                    }
                }
            }
        } else {
            <div class="empty">
                <span class="empty-icon">(icon(Icon::Search))</span>
                <h2 class="empty-title" id="path-guidance-title">"Choose a source and a destination"</h2>
                <p class="empty-body">
                    "Enter both selectors as kind:key (for example container:docker://api-7d9 and container:docker://db-1) to find a route. The form above also accepts an optional metric window and weight; hop weighting needs neither."
                </p>
                <div class="empty-actions">
                    <a class="btn btn-primary" href="/graph">
                        (icon(Icon::Graph))
                        "Browse the graph"
                    </a>
                    <a class="btn" href="/traverse">"Traverse instead"</a>
                </div>
            </div>
        }
    })
}
