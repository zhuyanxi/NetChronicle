//! `/graph` — graph explorer for AS OF, DURING and DIFF reads.
//!
//! Query parameters drive everything, so every view is shareable, reloadable
//! and testable with plain HTTP. The SVG graph is rendered server-side; the
//! tables below it are the complete, accessible view of the same data.

use std::collections::{BTreeMap, HashMap, HashSet};

use topcoat::{
    Result,
    context::{Cx, context},
    router::{StatusCode, page, query_params},
    view::{View, view},
};

use crate::client::models::{AsOfResponse, DiffNode, DiffResponse, DuringResponse, Edge, Node};
use crate::client::{
    ApiClient, ApiError, AsOfQuery, ConsoleState, DiffQuery, DuringQuery, encode_segment,
};
use crate::components::graph::{GraphEdgeInput, GraphNodeInput, LegendItem, graph_view};
use crate::components::{
    backend_error, error_status, kind_badge, page_header, prop_changes, prop_tags,
};
use crate::ui::{Icon, PageMeta, icon, kind_tone};
use crate::util::parse::{csv, parse_opt_u64, parse_opt_usize, truthy};
use crate::util::props::format_metric;
use crate::util::time::{format_rfc3339, format_ts, normalize_input, now_micros};

#[query_params(error = bad_request)]
struct GraphQuery {
    mode: Option<String>,
    t: Option<String>,
    tx: Option<String>,
    kind: Option<String>,
    rel: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
    metrics: Option<String>,
    mfrom: Option<String>,
    mto: Option<String>,
    from: Option<String>,
    to: Option<String>,
    t1: Option<String>,
    t2: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    AsOf,
    During,
    Diff,
}

impl Mode {
    fn parse(raw: Option<&str>) -> Self {
        match raw
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("during") => Self::During,
            Some("diff") => Self::Diff,
            _ => Self::AsOf,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::AsOf => "as-of",
            Self::During => "during",
            Self::Diff => "diff",
        }
    }
}

#[derive(Debug, Clone)]
struct GraphParams {
    mode: Mode,
    t: String,
    tx: Option<u64>,
    kind: Option<String>,
    rel: Option<String>,
    limit: Option<usize>,
    cursor: String,
    overlay_requested: bool,
    overlay_active: bool,
    mfrom: String,
    mto: String,
    from: String,
    to: String,
    t1: String,
    t2: String,
}

fn parse_params(query: &GraphQuery, now: i64) -> (GraphParams, Option<String>) {
    let mode = Mode::parse(query.mode.as_deref());
    let now_str = format_rfc3339(now);
    let hour_ago = format_rfc3339(now - 3_600_000_000);
    let mut error: Option<String> = None;
    let mut set_error = |message: String| {
        if error.is_none() {
            error = Some(message);
        }
    };

    let tx = match parse_opt_u64("tx", query.tx.as_deref()) {
        Ok(value) => value,
        Err(message) => {
            set_error(message);
            None
        }
    };
    let limit = match parse_opt_usize("limit", query.limit.as_deref()) {
        Ok(Some(0)) => {
            set_error("limit must be at least 1 (the engine clamps 0 to 1)".to_string());
            Some(0)
        }
        Ok(Some(value)) if value > 100_000 => {
            set_error("limit must be at most 100000".to_string());
            Some(value)
        }
        Ok(value) => value,
        Err(message) => {
            set_error(message);
            None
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

    let t_raw = normalize_input(query.t.as_deref().unwrap_or(""));
    let t = if t_raw.is_empty() {
        now_str.clone()
    } else {
        t_raw
    };

    let from_raw = normalize_input(query.from.as_deref().unwrap_or(""));
    let from = if from_raw.is_empty() {
        if query
            .t
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        {
            t.clone()
        } else {
            hour_ago.clone()
        }
    } else {
        from_raw
    };
    let to_raw = normalize_input(query.to.as_deref().unwrap_or(""));
    let to = if to_raw.is_empty() {
        now_str.clone()
    } else {
        to_raw
    };

    let t1_raw = normalize_input(query.t1.as_deref().unwrap_or(""));
    let t1 = if t1_raw.is_empty() {
        if query
            .t
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        {
            t.clone()
        } else {
            hour_ago.clone()
        }
    } else {
        t1_raw
    };
    let t2_raw = normalize_input(query.t2.as_deref().unwrap_or(""));
    let t2 = if t2_raw.is_empty() { now_str } else { t2_raw };

    let mfrom = normalize_input(query.mfrom.as_deref().unwrap_or(""));
    let mto = normalize_input(query.mto.as_deref().unwrap_or(""));
    let overlay_requested = truthy(query.metrics.as_deref());
    let overlay_active = overlay_requested && !mfrom.is_empty() && !mto.is_empty();

    let params = GraphParams {
        mode,
        t,
        tx,
        kind: csv(query.kind.as_deref()),
        rel: csv(query.rel.as_deref()),
        limit,
        cursor,
        overlay_requested,
        overlay_active,
        mfrom,
        mto,
        from,
        to,
        t1,
        t2,
    };
    (params, error)
}

enum GraphData {
    AsOf {
        response: AsOfResponse,
        overlay: bool,
    },
    During {
        response: DuringResponse,
    },
    Diff {
        response: DiffResponse,
        before: AsOfResponse,
        after: AsOfResponse,
    },
}

async fn load_graph(api: &ApiClient, params: &GraphParams) -> Result<GraphData, ApiError> {
    match params.mode {
        Mode::AsOf => {
            let mut response = api
                .as_of(&AsOfQuery {
                    t: Some(params.t.clone()),
                    tx: params.tx,
                    kind: params.kind.clone(),
                    rel: params.rel.clone(),
                    limit: params.limit,
                    cursor: Some(params.cursor.clone()),
                    metrics: params.overlay_active,
                    from: Some(params.mfrom.clone()),
                    to: Some(params.mto.clone()),
                })
                .await?;
            response.nodes.sort_by_key(|node| node.id);
            response.edges.sort_by_key(|edge| edge.id);
            Ok(GraphData::AsOf {
                response,
                overlay: params.overlay_active,
            })
        }
        Mode::During => {
            let mut response = api
                .during(&DuringQuery {
                    from: params.from.clone(),
                    to: params.to.clone(),
                    kind: params.kind.clone(),
                    rel: params.rel.clone(),
                    limit: params.limit,
                    cursor: Some(params.cursor.clone()),
                    tx: params.tx,
                })
                .await?;
            response.nodes.sort_by_key(|node| node.id);
            response.edges.sort_by_key(|edge| edge.id);
            Ok(GraphData::During { response })
        }
        Mode::Diff => {
            let diff_query = DiffQuery {
                t1: params.t1.clone(),
                t2: params.t2.clone(),
                kind: params.kind.clone(),
                rel: params.rel.clone(),
                limit: params.limit,
                cursor: Some(params.cursor.clone()),
                tx: params.tx,
            };
            let before_query = AsOfQuery {
                t: Some(params.t1.clone()),
                tx: params.tx,
                kind: params.kind.clone(),
                rel: params.rel.clone(),
                ..Default::default()
            };
            let after_query = AsOfQuery {
                t: Some(params.t2.clone()),
                tx: params.tx,
                kind: params.kind.clone(),
                rel: params.rel.clone(),
                ..Default::default()
            };
            let (diff, before, after) = tokio::join!(
                api.diff(&diff_query),
                api.as_of(&before_query),
                api.as_of(&after_query),
            );
            let mut response = diff?;
            response.nodes.sort_by_key(|node| node.id);
            response.edges.sort_by_key(|edge| edge.id);
            let mut before = before?;
            before.nodes.sort_by_key(|node| node.id);
            before.edges.sort_by_key(|edge| edge.id);
            let mut after = after?;
            after.nodes.sort_by_key(|node| node.id);
            after.edges.sort_by_key(|edge| edge.id);
            Ok(GraphData::Diff {
                response,
                before,
                after,
            })
        }
    }
}

fn enc(value: &str) -> String {
    encode_segment(value)
}

fn tx_suffix(tx: Option<u64>) -> String {
    tx.map(|tx| format!("&tx={tx}")).unwrap_or_default()
}

fn history_href(kind: &str, key: &str, tx: Option<u64>) -> String {
    format!(
        "/history?kind={}&key={}{}",
        enc(kind),
        enc(key),
        tx_suffix(tx)
    )
}

fn selector_string(kind: &str, key: &str) -> String {
    format!("{kind}:{key}")
}

fn traverse_href(kind: &str, key: &str, at: &str, tx: Option<u64>) -> String {
    format!(
        "/traverse?start={}&at={}&max_depth=3&direction=out{}",
        enc(&selector_string(kind, key)),
        enc(at),
        tx_suffix(tx)
    )
}

fn path_from_href(kind: &str, key: &str, at: &str, tx: Option<u64>) -> String {
    format!(
        "/path?src={}&at={}{}",
        enc(&selector_string(kind, key)),
        enc(at),
        tx_suffix(tx)
    )
}

fn path_to_href(kind: &str, key: &str, at: &str, tx: Option<u64>) -> String {
    format!(
        "/path?dst={}&at={}{}",
        enc(&selector_string(kind, key)),
        enc(at),
        tx_suffix(tx)
    )
}

fn metric_bases(edge: &Edge) -> Vec<String> {
    let mut names: Vec<String> = edge
        .metrics
        .as_ref()
        .map(|metrics| {
            metrics
                .keys()
                .filter_map(|key| key.rsplit_once('.').map(|(name, _)| name.to_string()))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names.dedup();
    if names.is_empty() {
        vec![
            "rps".to_string(),
            "latency_p99".to_string(),
            "error_count".to_string(),
        ]
    } else {
        names
    }
}

fn metrics_href(
    edge: &Edge,
    src: Option<&NodeRef>,
    dst: Option<&NodeRef>,
    from: Option<&str>,
    to: Option<&str>,
) -> String {
    let names = metric_bases(edge);
    let name = if names.iter().any(|n| n == "rps") {
        "rps".to_string()
    } else {
        names.first().cloned().unwrap_or_else(|| "rps".to_string())
    };
    let mut href = format!(
        "/metrics?id={}&name={}&names={}",
        edge.id,
        enc(&name),
        enc(&names.join(","))
    );
    if let Some(from) = from.filter(|value| !value.is_empty()) {
        href.push_str(&format!("&from={}", enc(from)));
    }
    if let Some(to) = to.filter(|value| !value.is_empty()) {
        href.push_str(&format!("&to={}", enc(to)));
    }
    if let Some(src) = src {
        href.push_str(&format!(
            "&src={}",
            enc(&selector_string(&src.kind, &src.key))
        ));
    }
    if let Some(dst) = dst {
        href.push_str(&format!(
            "&dst={}",
            enc(&selector_string(&dst.kind, &dst.key))
        ));
    }
    href.push_str(&format!("&type={}", enc(&edge.rel_type)));
    href
}

#[derive(Debug, Clone)]
struct NodeRef {
    id: u64,
    kind: String,
    key: String,
}

impl NodeRef {
    fn from_node(node: &Node) -> Self {
        Self {
            id: node.id,
            kind: node.kind.clone(),
            key: node.key.clone(),
        }
    }
}

fn node_refs(nodes: &[Node]) -> HashMap<u64, NodeRef> {
    nodes
        .iter()
        .map(|node| (node.id, NodeRef::from_node(node)))
        .collect()
}

fn kind_legend(nodes: &[Node]) -> Vec<LegendItem> {
    let mut seen: Vec<(String, &'static str)> = Vec::new();
    let mut tones: HashSet<&'static str> = HashSet::new();
    for node in nodes {
        let tone = kind_tone(&node.kind);
        if tones.insert(tone) {
            seen.push((node.kind.clone(), tone));
        }
    }
    seen.sort_by(|a, b| a.0.cmp(&b.0));
    let mut items: Vec<LegendItem> = seen
        .into_iter()
        .map(|(kind, tone)| {
            let class: &'static str = match tone {
                "container" => "legend-swatch container",
                "service" => "legend-swatch service",
                "db" => "legend-swatch db",
                "cache" => "legend-swatch cache",
                _ => "legend-swatch other",
            };
            LegendItem::new(kind, class)
        })
        .collect();
    items.push(LegendItem::new("relation", "legend-line"));
    items
}

fn overlay_edge_label(edge: &Edge, overlay: bool) -> String {
    if !overlay {
        return edge.rel_type.clone();
    }
    let Some(metrics) = &edge.metrics else {
        return format!("{} · no metrics", edge.rel_type);
    };
    if metrics.is_empty() {
        return format!("{} · no metrics", edge.rel_type);
    }
    for preferred in ["rps.avg", "latency_p99.avg"] {
        if let Some(value) = metrics.get(preferred) {
            let short = preferred.trim_end_matches(".avg");
            return format!("{} · {} {}", edge.rel_type, short, format_metric(*value));
        }
    }
    if let Some((key, value)) = metrics
        .iter()
        .find(|(key, _)| key.ends_with(".avg"))
        .or_else(|| metrics.iter().next())
    {
        return format!(
            "{} · {} {}",
            edge.rel_type,
            key.trim_end_matches(".avg"),
            format_metric(*value)
        );
    }
    edge.rel_type.clone()
}

fn as_of_graph(
    response: &AsOfResponse,
    params: &GraphParams,
    refs: &HashMap<u64, NodeRef>,
) -> (
    Vec<GraphNodeInput>,
    Vec<GraphEdgeInput>,
    Vec<LegendItem>,
    String,
) {
    let at = format_rfc3339(response.as_of);
    let (from, to) = if params.overlay_active {
        (Some(params.mfrom.as_str()), Some(params.mto.as_str()))
    } else {
        (None, None)
    };
    let nodes: Vec<GraphNodeInput> = response
        .nodes
        .iter()
        .map(|node| {
            GraphNodeInput::from_node(node, history_href(&node.kind, &node.key, params.tx))
                .with_aria(format!("{} {}, open history", node.kind, node.key))
        })
        .collect();
    let edges: Vec<GraphEdgeInput> = response
        .edges
        .iter()
        .filter_map(|edge| {
            let src = refs.get(&edge.src);
            let dst = refs.get(&edge.dst);
            let tone =
                if params.overlay_active && edge.metrics.as_ref().is_none_or(|m| m.is_empty()) {
                    "muted"
                } else {
                    "default"
                };
            let label = overlay_edge_label(edge, params.overlay_active);
            let src_key = src.map(|n| n.key.as_str()).unwrap_or("?");
            let dst_key = dst.map(|n| n.key.as_str()).unwrap_or("?");
            Some(
                GraphEdgeInput::from_edge(edge, metrics_href(edge, src, dst, from, to))
                    .with_label(label)
                    .with_tone(tone)
                    .with_aria(format!(
                        "{} edge from {} to {}, open relation metrics",
                        edge.rel_type, src_key, dst_key
                    )),
            )
        })
        .collect();
    let legend = kind_legend(&response.nodes);
    let empty = if response.nodes.is_empty() {
        format!("No nodes exist at {at}. Adjust the instant or the filters.")
    } else if response.edges.is_empty() {
        format!(
            "{} node(s) at {at}, but no live relations between them.",
            response.nodes.len()
        )
    } else {
        String::new()
    };
    (nodes, edges, legend, empty)
}

fn during_graph(
    response: &DuringResponse,
    refs: &HashMap<u64, NodeRef>,
    tx: Option<u64>,
) -> (
    Vec<GraphNodeInput>,
    Vec<GraphEdgeInput>,
    Vec<LegendItem>,
    String,
) {
    let at = format_rfc3339(response.window.to);
    let from = format_rfc3339(response.window.from);
    let to = format_rfc3339(response.window.to);
    let nodes: Vec<GraphNodeInput> = response
        .nodes
        .iter()
        .map(|node| {
            GraphNodeInput::from_node(node, history_href(&node.kind, &node.key, tx))
                .with_aria(format!("{} {}, open history", node.kind, node.key))
        })
        .collect();
    let edges: Vec<GraphEdgeInput> = response
        .edges
        .iter()
        .filter_map(|edge| {
            let src = refs.get(&edge.src);
            let dst = refs.get(&edge.dst);
            let src_key = src.map(|n| n.key.as_str()).unwrap_or("?");
            let dst_key = dst.map(|n| n.key.as_str()).unwrap_or("?");
            Some(
                GraphEdgeInput::from_edge(
                    edge,
                    metrics_href(edge, src, dst, Some(&from), Some(&to)),
                )
                .with_aria(format!(
                    "{} edge from {} to {}, open relation metrics",
                    edge.rel_type, src_key, dst_key
                )),
            )
        })
        .collect();
    let legend = kind_legend(&response.nodes);
    let empty = if response.nodes.is_empty() {
        "No elements existed at any point in this window.".to_string()
    } else if response.edges.is_empty() {
        format!(
            "{} node(s) existed in this window, but no relations overlapped it.",
            response.nodes.len()
        )
    } else {
        String::new()
    };
    let _ = at;
    (nodes, edges, legend, empty)
}

fn diff_graph(
    response: &DiffResponse,
    before: &AsOfResponse,
    after: &AsOfResponse,
    tx: Option<u64>,
) -> (
    Vec<GraphNodeInput>,
    Vec<GraphEdgeInput>,
    Vec<LegendItem>,
    String,
    BTreeMap<u64, NodeRef>,
) {
    let t1 = format_rfc3339(response.t1);
    let t2 = format_rfc3339(response.t2);

    // Union of nodes present at either instant plus anything named in the diff.
    let mut refs: BTreeMap<u64, NodeRef> = BTreeMap::new();
    for node in before.nodes.iter().chain(after.nodes.iter()) {
        refs.entry(node.id)
            .or_insert_with(|| NodeRef::from_node(node));
    }
    for node in &response.nodes {
        refs.entry(node.id).or_insert_with(|| NodeRef {
            id: node.id,
            kind: node.kind.clone(),
            key: node.key.clone(),
        });
    }

    let diff_node_state: HashMap<u64, &DiffNode> =
        response.nodes.iter().map(|node| (node.id, node)).collect();
    let mut nodes: Vec<GraphNodeInput> = Vec::new();
    // Render every node that exists at either instant, or appears in the diff,
    // with its diff state; unchanged nodes keep their kind colour for context.
    let mut ids: Vec<u64> = refs.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        let Some(node) = refs.get(&id) else { continue };
        let tone: &'static str = match diff_node_state.get(&id) {
            Some(diff) if !diff.present_before && diff.present_after => "added",
            Some(diff) if diff.present_before && !diff.present_after => "removed",
            Some(diff) if !diff.changes.is_empty() => "changed",
            _ => match kind_tone(&node.kind) {
                "container" => "container",
                "service" => "service",
                "db" => "db",
                "cache" => "cache",
                _ => "default",
            },
        };
        let badge: Option<String> = match diff_node_state.get(&id) {
            Some(diff) if !diff.present_before && diff.present_after => Some("+".into()),
            Some(diff) if diff.present_before && !diff.present_after => Some("−".into()),
            Some(diff) if !diff.changes.is_empty() => Some("~".into()),
            _ => None,
        };
        let href = format!(
            "/history?kind={}&key={}&from={}&to={}{}",
            enc(&node.kind),
            enc(&node.key),
            enc(&t1),
            enc(&t2),
            tx_suffix(tx)
        );
        let mut input = GraphNodeInput::from_node(
            &Node {
                id: node.id,
                kind: node.kind.clone(),
                key: node.key.clone(),
                valid_from: 0,
                valid_to: None,
                props: Default::default(),
            },
            href,
        )
        .with_tone(tone)
        .with_aria(format!("{} {}, open history", node.kind, node.key));
        if let Some(badge) = badge {
            input = input.with_badge(badge);
        }
        nodes.push(input);
    }

    // Union of edges from both snapshots + the diff, so added/removed edges
    // render next to the surviving context.
    let mut all_edges: BTreeMap<u64, Edge> = BTreeMap::new();
    for edge in before.edges.iter().chain(after.edges.iter()) {
        all_edges.entry(edge.id).or_insert_with(|| edge.clone());
    }
    let diff_edge_state: HashMap<u64, &crate::client::models::DiffEdge> =
        response.edges.iter().map(|edge| (edge.id, edge)).collect();
    let mut edges: Vec<GraphEdgeInput> = Vec::new();
    for (id, edge) in &all_edges {
        let src = refs.get(&edge.src);
        let dst = refs.get(&edge.dst);
        let tone: &'static str = match diff_edge_state.get(id) {
            Some(diff) if !diff.present_before && diff.present_after => "added",
            Some(diff) if diff.present_before && !diff.present_after => "removed",
            Some(diff) if !diff.changes.is_empty() => "changed",
            _ => "muted",
        };
        let suffix = match tone {
            "added" => " +",
            "removed" => " −",
            "changed" => " ~",
            _ => "",
        };
        let label = format!("{}{}", edge.rel_type, suffix);
        let href = metrics_href(edge, src, dst, Some(&t1), Some(&t2));
        let src_key = src.map(|n| n.key.as_str()).unwrap_or("?");
        let dst_key = dst.map(|n| n.key.as_str()).unwrap_or("?");
        edges.push(
            GraphEdgeInput::from_edge(edge, href)
                .with_label(label)
                .with_tone(tone)
                .with_aria(format!(
                    "{} edge from {} to {}, open relation metrics",
                    edge.rel_type, src_key, dst_key
                )),
        );
    }
    // Include diff edges whose endpoints are not in either snapshot (defensive).
    for diff in &response.edges {
        if all_edges.contains_key(&diff.id) {
            continue;
        }
        let tone: &'static str = if !diff.present_before && diff.present_after {
            "added"
        } else if diff.present_before && !diff.present_after {
            "removed"
        } else {
            "changed"
        };
        let edge = Edge {
            id: diff.id,
            src: diff.src,
            dst: diff.dst,
            rel_type: diff.rel_type.clone(),
            valid_from: 0,
            valid_to: None,
            props: Default::default(),
            metrics: None,
        };
        let src = refs.get(&diff.src);
        let dst = refs.get(&diff.dst);
        edges.push(
            GraphEdgeInput::from_edge(&edge, metrics_href(&edge, src, dst, Some(&t1), Some(&t2)))
                .with_label(format!(
                    "{}{}",
                    diff.rel_type,
                    if tone == "added" { " +" } else { " −" }
                ))
                .with_tone(tone),
        );
    }

    let legend = vec![
        LegendItem::new("added", "legend-swatch added"),
        LegendItem::new("removed", "legend-swatch removed"),
        LegendItem::new("changed", "legend-swatch changed"),
        LegendItem::new("unchanged", "legend-swatch other"),
        LegendItem::new("added edge", "legend-line added"),
        LegendItem::new("removed edge", "legend-line removed"),
        LegendItem::new("changed edge", "legend-line changed"),
        LegendItem::new("existing edge", "legend-line"),
    ];
    let empty = if before.nodes.is_empty() && after.nodes.is_empty() {
        format!("No elements exist at either {t1} or {t2}.")
    } else {
        String::new()
    };
    (nodes, edges, legend, empty, refs)
}

/// Builds a `/graph` URL for `mode` with all filters, optionally carrying a
/// page cursor. Forms omit the cursor so a new query starts at page 0; tabs
/// keep the cursor only for the active mode; pager links pass the next cursor.
fn query_href(mode: Mode, params: &GraphParams, cursor: Option<&str>) -> String {
    let mut href = match mode {
        Mode::AsOf => {
            let mut href = format!("/graph?mode=as-of&t={}", enc(&params.t));
            if let Some(tx) = params.tx {
                href.push_str(&format!("&tx={tx}"));
            }
            if let Some(kind) = &params.kind {
                href.push_str(&format!("&kind={}", enc(kind)));
            }
            if let Some(rel) = &params.rel {
                href.push_str(&format!("&rel={}", enc(rel)));
            }
            if let Some(limit) = params.limit {
                href.push_str(&format!("&limit={limit}"));
            }
            if params.overlay_active {
                href.push_str(&format!(
                    "&metrics=1&mfrom={}&mto={}",
                    enc(&params.mfrom),
                    enc(&params.mto)
                ));
            }
            href
        }
        Mode::During => {
            let mut href = format!(
                "/graph?mode=during&from={}&to={}",
                enc(&params.from),
                enc(&params.to)
            );
            if let Some(tx) = params.tx {
                href.push_str(&format!("&tx={tx}"));
            }
            if let Some(kind) = &params.kind {
                href.push_str(&format!("&kind={}", enc(kind)));
            }
            if let Some(rel) = &params.rel {
                href.push_str(&format!("&rel={}", enc(rel)));
            }
            if let Some(limit) = params.limit {
                href.push_str(&format!("&limit={limit}"));
            }
            href
        }
        Mode::Diff => {
            let mut href = format!(
                "/graph?mode=diff&t1={}&t2={}",
                enc(&params.t1),
                enc(&params.t2)
            );
            if let Some(tx) = params.tx {
                href.push_str(&format!("&tx={tx}"));
            }
            if let Some(kind) = &params.kind {
                href.push_str(&format!("&kind={}", enc(kind)));
            }
            if let Some(rel) = &params.rel {
                href.push_str(&format!("&rel={}", enc(rel)));
            }
            if let Some(limit) = params.limit {
                href.push_str(&format!("&limit={limit}"));
            }
            href
        }
    };
    if let Some(cursor) = cursor {
        href.push_str(&format!("&cursor={}", enc(cursor)));
    }
    href
}

fn tab_href(mode: Mode, params: &GraphParams) -> String {
    let cursor = if mode == params.mode {
        Some(params.cursor.as_str())
    } else {
        None
    };
    query_href(mode, params, cursor)
}

fn page_href(params: &GraphParams, offset: usize) -> String {
    let cursor = offset.to_string();
    query_href(params.mode, params, Some(cursor.as_str()))
}

/// Pager state derived from the response's shared page metadata.
struct Pager {
    first: Option<String>,
    previous: Option<String>,
    next: Option<String>,
    range: String,
    has_more: bool,
    total: usize,
}

impl Pager {
    fn from_page(params: &GraphParams, meta: &crate::client::models::PageMeta) -> Self {
        let start = meta.offset;
        let end = meta.offset.saturating_add(meta.count);
        let previous = (start > 0).then(|| {
            let prev = start.saturating_sub(meta.limit.max(1));
            page_href(params, prev)
        });
        let next = meta.next_cursor.as_deref().map(|_| page_href(params, end));
        let first = (start > 0).then(|| page_href(params, 0));
        let range = if meta.total == 0 {
            "0 rows".to_string()
        } else if meta.count == 0 {
            format!("no rows at this cursor · {} total rows", meta.total)
        } else {
            format!(
                "rows {}–{} of {}",
                start.saturating_add(1).min(meta.total),
                end.min(meta.total),
                meta.total
            )
        };
        Self {
            first,
            previous,
            next,
            range,
            has_more: meta.has_more,
            total: meta.total,
        }
    }
}

fn diff_state_label(present_before: bool, present_after: bool) -> (&'static str, &'static str) {
    if !present_before && present_after {
        ("added", "badge badge-ok")
    } else if present_before && !present_after {
        ("removed", "badge badge-coral")
    } else {
        ("changed", "badge badge-gold")
    }
}

#[page(with(PageMeta::graph()))]
async fn page(cx: &Cx) -> Result<impl View> {
    let state = context::<ConsoleState>(cx);
    let query = query_params::<GraphQuery>(cx)?;
    let now = now_micros();
    let (params, parse_error) = parse_params(&query, now);
    let loaded: Option<Result<GraphData, ApiError>> = if parse_error.is_some() {
        None
    } else {
        Some(load_graph(&state.api, &params).await)
    };
    let status = if parse_error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        match &loaded {
            Some(Err(error)) => error_status(error),
            _ => StatusCode::OK,
        }
    };

    let as_of_href = tab_href(Mode::AsOf, &params);
    let during_href = tab_href(Mode::During, &params);
    let diff_href = tab_href(Mode::Diff, &params);
    let reload_href = query_href(params.mode, &params, Some(params.cursor.as_str()));
    let now_str = format_rfc3339(now);
    let hour_ago = format_rfc3339(now - 3_600_000_000);
    let reset_href = format!("/graph?mode={}", params.mode.as_str());
    let tx_value = params.tx.map(|v| v.to_string()).unwrap_or_default();
    let limit_value = params.limit.map(|v| v.to_string()).unwrap_or_default();
    let kind_value = params.kind.clone().unwrap_or_default();
    let rel_value = params.rel.clone().unwrap_or_default();
    let overlay_warning = params.overlay_requested && !params.overlay_active;

    Ok(view! {
        (status)
        page_header(
            meta: PageMeta::graph(),
            <a class="btn btn-ghost" href=(reload_href.as_str())>
                (icon(Icon::Refresh))
                "Reload"
            </a>
            <a class="btn" href="/write">
                (icon(Icon::Spark))
                "Seed demo data"
            </a>
        )

        <div class="tabs" role="navigation" aria-label="Graph query mode">
            <a
                class="tab"
                href=(as_of_href.as_str())
                aria-current=(if params.mode == Mode::AsOf { Some("page") } else { None })
            >
                "AS OF"
                <span class="tab-count">"snapshot"</span>
            </a>
            <a
                class="tab"
                href=(during_href.as_str())
                aria-current=(if params.mode == Mode::During { Some("page") } else { None })
            >
                "DURING"
                <span class="tab-count">"window"</span>
            </a>
            <a
                class="tab"
                href=(diff_href.as_str())
                aria-current=(if params.mode == Mode::Diff { Some("page") } else { None })
            >
                "DIFF"
                <span class="tab-count">"compare"</span>
            </a>
        </div>

        <form method="get" action="/graph" class="card" data-validate="true">
            <input type="hidden" name="mode" value=(params.mode.as_str())>
            <div class="card-body">
                if params.mode == Mode::AsOf {
                    <div class="form-grid form-grid-wide">
                        <div class="field">
                            <label class="field-label" for="graph-t">"Valid time (AS OF)"</label>
                            <input
                                class="input input-mono"
                                id="graph-t"
                                name="t"
                                type="text"
                                value=(params.t.as_str())
                                placeholder="2024-01-15T10:30:00Z"
                                autocomplete="off"
                                spellcheck="false"
                                required=(true)
                            >
                            <span class="field-hint">"RFC 3339 UTC, epoch microseconds, or now. Resolved: "(format_ts(now))</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-tx">"Belief (tx)" <span class="optional">"optional"</span></label>
                            <input
                                class="input input-mono"
                                id="graph-tx"
                                name="tx"
                                type="number"
                                min="0"
                                step="1"
                                value=(tx_value.as_str())
                                inputmode="numeric"
                                placeholder="latest"
                            >
                            <span class="field-hint">"Read topology and props as believed at commit N. Empty = latest. The metric overlay still uses latest stored samples (valid time only), not tx."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-kind">"Kinds" <span class="optional">"comma separated"</span></label>
                            <input class="input" id="graph-kind" name="kind" type="text" value=(kind_value.as_str()) placeholder="container,service" autocomplete="off" spellcheck="false">
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-rel">"Relation types" <span class="optional">"comma separated"</span></label>
                            <input class="input" id="graph-rel" name="rel" type="text" value=(rel_value.as_str()) placeholder="calls,routes_to" autocomplete="off" spellcheck="false">
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-limit">"Limit" <span class="optional">"rows per page · default 1000"</span></label>
                            <input class="input input-mono" id="graph-limit" name="limit" type="number" min="1" max="100000" step="1" value=(limit_value.as_str()) inputmode="numeric">
                        </div>
                    </div>
                    <fieldset class="fieldset">
                        <legend>"Metric overlay on edges (optional)"</legend>
                        <label class="input-check">
                            <input type="checkbox" name="metrics" value="1" checked=(params.overlay_requested)>
                            <span>"Attach aggregated metrics (avg / max / p99) to each edge; requires both window bounds."</span>
                        </label>
                        <div class="form-grid form-grid-wide">
                            <div class="field">
                                <label class="field-label" for="graph-mfrom">"Metric window from"</label>
                                <input class="input input-mono" id="graph-mfrom" name="mfrom" type="text" value=(params.mfrom.as_str()) placeholder="2024-01-15T10:30:00Z" autocomplete="off" spellcheck="false">
                            </div>
                            <div class="field">
                                <label class="field-label" for="graph-mto">"Metric window to"</label>
                                <input class="input input-mono" id="graph-mto" name="mto" type="text" value=(params.mto.as_str()) placeholder="2024-01-15T10:40:00Z" autocomplete="off" spellcheck="false">
                            </div>
                        </div>
                    </fieldset>
                } else if params.mode == Mode::During {
                    <div class="form-grid form-grid-wide">
                        <div class="field">
                            <label class="field-label" for="graph-from">"Window from" <span class="req">"*"</span></label>
                            <input class="input input-mono" id="graph-from" name="from" type="text" value=(params.from.as_str()) placeholder="2024-01-15T10:30:00Z" autocomplete="off" spellcheck="false" required=(true)>
                            <span class="field-hint">"Inclusive start of the half-open window [from, to)."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-to">"Window to" <span class="req">"*"</span></label>
                            <input class="input input-mono" id="graph-to" name="to" type="text" value=(params.to.as_str()) placeholder="2024-01-15T10:40:00Z" autocomplete="off" spellcheck="false" required=(true)>
                            <span class="field-hint">"Exclusive end. Must be later than from."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-tx">"Belief (tx)" <span class="optional">"optional"</span></label>
                            <input class="input input-mono" id="graph-tx" name="tx" type="number" min="0" step="1" value=(tx_value.as_str()) inputmode="numeric" placeholder="latest">
                            <span class="field-hint">"Read versions, effective intervals, endpoint lifetimes and props as believed at commit N. Empty = latest. Topology only; metrics are not part of DURING."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-kind-d">"Kinds" <span class="optional">"comma separated"</span></label>
                            <input class="input" id="graph-kind-d" name="kind" type="text" value=(kind_value.as_str()) placeholder="container,service" autocomplete="off" spellcheck="false">
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-rel-d">"Relation types" <span class="optional">"comma separated"</span></label>
                            <input class="input" id="graph-rel-d" name="rel" type="text" value=(rel_value.as_str()) placeholder="calls,routes_to" autocomplete="off" spellcheck="false">
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-limit-d">"Limit" <span class="optional">"rows per page · default 1000"</span></label>
                            <input class="input input-mono" id="graph-limit-d" name="limit" type="number" min="1" max="100000" step="1" value=(limit_value.as_str()) inputmode="numeric">
                        </div>
                    </div>
                } else {
                    <div class="form-grid form-grid-wide">
                        <div class="field">
                            <label class="field-label" for="graph-t1">"First instant (t1)" <span class="req">"*"</span></label>
                            <input class="input input-mono" id="graph-t1" name="t1" type="text" value=(params.t1.as_str()) placeholder="2024-01-15T10:32:30Z" autocomplete="off" spellcheck="false" required=(true)>
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-t2">"Second instant (t2)" <span class="req">"*"</span></label>
                            <input class="input input-mono" id="graph-t2" name="t2" type="text" value=(params.t2.as_str()) placeholder="2024-01-15T10:39:00Z" autocomplete="off" spellcheck="false" required=(true)>
                            <span class="field-hint">"Must differ from t1. The comparison is t2 relative to t1."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-tx">"Belief (tx)" <span class="optional">"optional"</span></label>
                            <input class="input input-mono" id="graph-tx" name="tx" type="number" min="0" step="1" value=(tx_value.as_str()) inputmode="numeric" placeholder="latest">
                            <span class="field-hint">"Both t1/t2 snapshots and the diff use this belief commit. Empty = latest. DIFF compares topology and props only; metrics have no transaction time."</span>
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-kind-x">"Kinds" <span class="optional">"comma separated"</span></label>
                            <input class="input" id="graph-kind-x" name="kind" type="text" value=(kind_value.as_str()) placeholder="container,service" autocomplete="off" spellcheck="false">
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-rel-x">"Relation types" <span class="optional">"comma separated"</span></label>
                            <input class="input" id="graph-rel-x" name="rel" type="text" value=(rel_value.as_str()) placeholder="calls,routes_to" autocomplete="off" spellcheck="false">
                        </div>
                        <div class="field">
                            <label class="field-label" for="graph-limit-x">"Limit" <span class="optional">"rows per page · default 1000"</span></label>
                            <input class="input input-mono" id="graph-limit-x" name="limit" type="number" min="1" max="100000" step="1" value=(limit_value.as_str()) inputmode="numeric">
                        </div>
                    </div>
                }
                <div class="form-actions">
                    <button class="btn btn-primary" type="submit">
                        (icon(Icon::Search))
                        "Run query"
                    </button>
                    <a class="btn btn-ghost" href=(reset_href.as_str())>"Reset"</a>
                    <span class="form-note">
                        "Times accept RFC 3339 UTC, epoch microseconds or now. limit caps the page's combined rows: nodes (ascending id) first, then edges (ascending id); follow the next-page link to continue without duplicates."
                    </span>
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
        } else if let Some(result) = &loaded {
            match result {
                Ok(data) => {
                    match data {
                        GraphData::AsOf { response, overlay } => {
                            let refs = node_refs(&response.nodes);
                            let (nodes, edges, legend, empty_message) = as_of_graph(response, &params, &refs);
                            let resolved = format_ts(response.as_of);
                            let at = format_rfc3339(response.as_of);
                            let from = if params.overlay_active { Some(params.mfrom.as_str()) } else { None };
                            let to = if params.overlay_active { Some(params.mto.as_str()) } else { None };
                            let pager = Pager::from_page(&params, &response.page);

                            <div class="row wrap between" aria-label="Query summary">
                                <div class="row wrap">
                                    <span class="badge badge-lime">(format!("AS OF {resolved}"))</span>
                                    if let Some(tx) = response.tx {
                                        <span class="badge badge-info">(format!("tx {tx}"))</span>
                                    } else {
                                        <span class="badge badge-neutral">"latest belief"</span>
                                    }
                                    <span class="badge badge-neutral">(format!("{} nodes · {} edges", response.node_count, response.edge_count))</span>
                                    if *overlay {
                                        <span class="badge badge-gold">"metrics overlay"</span>
                                    }
                                    <span class="badge badge-neutral">(pager.range.as_str())</span>
                                    if pager.has_more {
                                        <span class="badge badge-info">"more pages"</span>
                                    }
                                </div>
                                <div class="row wrap">
                                    <a class="chip" href=(format!("/graph?mode=as-of&t={}", enc(&now_str)))>"Now"</a>
                                    <a class="chip" href=(format!("/graph?mode=as-of&t={}", enc(&hour_ago)))>"−1 hour"</a>
                                    <a class="chip" href=(format!("/graph?mode=during&from={}&to={}", enc(&hour_ago), enc(&now_str)))>"DURING last hour"</a>
                                </div>
                            </div>

                            if pager.total > 0 {
                                <div class="row wrap between pager" role="navigation" aria-label="Result pages">
                                    <span class="subtle xsmall">(pager.range.as_str())</span>
                                    <div class="row wrap">
                                        if let Some(href) = &pager.first {
                                            <a class="btn btn-sm btn-ghost" href=(href.as_str())>"First page"</a>
                                        }
                                        if let Some(href) = &pager.previous {
                                            <a class="btn btn-sm btn-ghost" href=(href.as_str())>"Previous page"</a>
                                        }
                                        if let Some(href) = &pager.next {
                                            <a class="btn btn-sm btn-primary" href=(href.as_str())>"Next page"(icon(Icon::ArrowRight))</a>
                                        }
                                    </div>
                                </div>
                            }

                            if overlay_warning && !*overlay {
                                <div class="alert alert-warn" role="status">
                                    (icon(Icon::Alert))
                                    <div class="alert-body">
                                        <p class="alert-title">"Metric overlay needs a window"</p>
                                        <p>"Both metric window fields are required; the snapshot below was fetched without metrics."</p>
                                    </div>
                                </div>
                            }

                            graph_view(
                                nodes: &nodes,
                                edges: &edges,
                                legend: &legend,
                                empty_message: empty_message.as_str(),
                                show_edge_labels: true,
                            )

                            <section class="card" aria-labelledby="asof-nodes-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="asof-nodes-title">"Nodes at this instant"</h2>
                                        <p class="card-desc">"Each row is one live vertex with its resolved valid interval."</p>
                                    </div>
                                    <span class="badge badge-neutral">(response.nodes.len())" rows"</span>
                                </div>
                                <div class="card-body">
                                    if response.nodes.is_empty() {
                                        <p class="table-note">"No nodes matched this snapshot."</p>
                                    } else {
                                        <div class="table-region" role="region" aria-label="Nodes table" tabindex="0">
                                            <table class="data-table">
                                                <caption class="visually-hidden">"Nodes present at the AS OF instant"</caption>
                                                <thead>
                                                    <tr>
                                                        <th scope="col">"ID"</th>
                                                        <th scope="col">"Kind"</th>
                                                        <th scope="col">"Key"</th>
                                                        <th scope="col">"Valid interval"</th>
                                                        <th scope="col">"Properties"</th>
                                                        <th scope="col">"Actions"</th>
                                                    </tr>
                                                </thead>
                                                <tbody>
                                                    for node in &response.nodes {
                                                        <tr>
                                                            <th scope="row" class="mono">(node.id)</th>
                                                            <td>kind_badge(kind: node.kind.as_str())</td>
                                                            <td><a class="cell-key" href=(history_href(&node.kind, &node.key, params.tx)) title=(node.key.as_str())>(node.key.as_str())</a></td>
                                                            <td class="mono xsmall nowrap">
                                                                (format_ts(node.valid_from))
                                                                <br>
                                                                "→ "(node.valid_to.map(format_ts).unwrap_or_else(|| "open".to_string()))
                                                            </td>
                                                            <td>prop_tags(props: &node.props)</td>
                                                            <td>
                                                                <div class="table-actions">
                                                                    <a class="btn btn-sm btn-ghost" href=(history_href(&node.kind, &node.key, params.tx))>"History"</a>
                                                                    <a class="btn btn-sm btn-ghost" href=(traverse_href(&node.kind, &node.key, &at, params.tx))>"Traverse"</a>
                                                                    <a class="btn btn-sm btn-ghost" href=(path_from_href(&node.kind, &node.key, &at, params.tx)) title="Use as path source">"From"</a>
                                                                    <a class="btn btn-sm btn-ghost" href=(path_to_href(&node.kind, &node.key, &at, params.tx)) title="Use as path destination">"To"</a>
                                                                </div>
                                                            </td>
                                                        </tr>
                                                    }
                                                </tbody>
                                            </table>
                                        </div>
                                    }
                                </div>
                            </section>

                            <section class="card" aria-labelledby="asof-edges-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="asof-edges-title">"Relations at this instant"</h2>
                                        <p class="card-desc">"Edges whose endpoints are both live, with optional metric aggregates over the overlay window."</p>
                                    </div>
                                    <span class="badge badge-neutral">(response.edges.len())" rows"</span>
                                </div>
                                <div class="card-body">
                                    if response.edges.is_empty() {
                                        <p class="table-note">"No relations matched this snapshot."</p>
                                    } else {
                                        <div class="table-region" role="region" aria-label="Relations table" tabindex="0">
                                            <table class="data-table">
                                                <caption class="visually-hidden">"Relations present at the AS OF instant"</caption>
                                                <thead>
                                                    <tr>
                                                        <th scope="col">"ID"</th>
                                                        <th scope="col">"Type"</th>
                                                        <th scope="col">"From → To"</th>
                                                        <th scope="col">"Valid interval"</th>
                                                        <th scope="col">"Properties"</th>
                                                        <th scope="col">"Metrics"</th>
                                                        <th scope="col">"Actions"</th>
                                                    </tr>
                                                </thead>
                                                <tbody>
                                                    for edge in &response.edges {
                                                        let src = refs.get(&edge.src);
                                                        let dst = refs.get(&edge.dst);
                                                        <tr>
                                                            <th scope="row" class="mono">(edge.id)</th>
                                                            <td><span class="badge badge-neutral">(edge.rel_type.as_str())</span></td>
                                                            <td class="mono xsmall">
                                                                if let Some(src) = src {
                                                                    <a href=(history_href(&src.kind, &src.key, params.tx))>(src.key.as_str())</a>
                                                                } else {
                                                                    <span>"#"(edge.src)</span>
                                                                }
                                                                <span aria-hidden="true">" → "</span>
                                                                if let Some(dst) = dst {
                                                                    <a href=(history_href(&dst.kind, &dst.key, params.tx))>(dst.key.as_str())</a>
                                                                } else {
                                                                    <span>"#"(edge.dst)</span>
                                                                }
                                                            </td>
                                                            <td class="mono xsmall nowrap">
                                                                (format_ts(edge.valid_from))
                                                                <br>
                                                                "→ "(edge.valid_to.map(format_ts).unwrap_or_else(|| "open".to_string()))
                                                            </td>
                                                            <td>prop_tags(props: &edge.props)</td>
                                                            <td>
                                                                if let Some(metrics) = &edge.metrics {
                                                                    if metrics.is_empty() {
                                                                        <span class="subtle xsmall">"no samples in window"</span>
                                                                    } else {
                                                                        <div class="prop-tags">
                                                                            for (key, value) in metrics {
                                                                                <span class="prop-tag">
                                                                                    <span class="prop-key">(key.as_str())</span>
                                                                                    <span class="prop-val">(format_metric(*value))</span>
                                                                                </span>
                                                                            }
                                                                        </div>
                                                                    }
                                                                } else {
                                                                    <span class="subtle xsmall">"—"</span>
                                                                }
                                                            </td>
                                                            <td>
                                                                <div class="table-actions">
                                                                    <a class="btn btn-sm btn-ghost" href=(metrics_href(edge, src, dst, from, to))>"Metrics"</a>
                                                                    if let Some(src) = src {
                                                                        <a class="btn btn-sm btn-ghost" href=(traverse_href(&src.kind, &src.key, &at, params.tx))>"Traverse"</a>
                                                                    }
                                                                </div>
                                                            </td>
                                                        </tr>
                                                    }
                                                </tbody>
                                            </table>
                                        </div>
                                    }
                                </div>
                            </section>

                        }
                        GraphData::During { response } => {
                            let refs = node_refs(&response.nodes);
                            let (nodes, edges, legend, empty_message) =
                                during_graph(response, &refs, response.tx);
                            let from = format_rfc3339(response.window.from);
                            let to = format_rfc3339(response.window.to);
                            let from_label = format_ts(response.window.from);
                            let to_label = format_ts(response.window.to);
                            let at_to = format!(
                                "/graph?mode=as-of&t={}{}",
                                enc(&to),
                                tx_suffix(response.tx)
                            );
                            let pager = Pager::from_page(&params, &response.page);

                            <div class="row wrap between" aria-label="Query summary">
                                <div class="row wrap">
                                    <span class="badge badge-lime">(format!("DURING [{from_label}, {to_label})"))</span>
                                    if let Some(tx) = response.tx {
                                        <span class="badge badge-info">(format!("tx {tx}"))</span>
                                    } else {
                                        <span class="badge badge-neutral">"latest belief"</span>
                                    }
                                    <span class="badge badge-neutral">(format!("{} nodes · {} edges existed at some point", response.node_count, response.edge_count))</span>
                                    <span class="badge badge-neutral">(pager.range.as_str())</span>
                                    if pager.has_more {
                                        <span class="badge badge-info">"more pages"</span>
                                    }
                                </div>
                                <div class="row wrap">
                                    <a class="chip" href=(at_to.as_str())>"AS OF window end"</a>
                                </div>
                            </div>

                            if pager.total > 0 {
                                <div class="row wrap between pager" role="navigation" aria-label="Result pages">
                                    <span class="subtle xsmall">(pager.range.as_str())</span>
                                    <div class="row wrap">
                                        if let Some(href) = &pager.first {
                                            <a class="btn btn-sm btn-ghost" href=(href.as_str())>"First page"</a>
                                        }
                                        if let Some(href) = &pager.previous {
                                            <a class="btn btn-sm btn-ghost" href=(href.as_str())>"Previous page"</a>
                                        }
                                        if let Some(href) = &pager.next {
                                            <a class="btn btn-sm btn-primary" href=(href.as_str())>"Next page"(icon(Icon::ArrowRight))</a>
                                        }
                                    </div>
                                </div>
                            }

                            <div class="alert alert-info" role="note">
                                (icon(Icon::Info))
                                <div class="alert-body">
                                    <p class="alert-title">"DURING returns the earliest positive-length overlapping version per element"</p>
                                    <p>
                                        "It answers “did this element exist at any point in the window?”, not “what was the state at the end?”. Rows are not clipped to the window. A relation row requires both endpoints to be live over its effective interval (the relation interval intersected with both endpoint lifetimes), so edges whose endpoints are dead throughout the window are omitted. Use "
                                        <a href=(at_to.as_str())>"AS OF at the window end"</a>
                                        " or entity history for the end state and full version chain."
                                    </p>
                                    if let Some(tx) = response.tx {
                                        <p>
                                            "Versions, effective intervals, endpoint lifetimes and properties are resolved at belief tx "
                                            (tx)
                                            "; an older belief can show a predecessor interval that was later superseded."
                                        </p>
                                    }
                                </div>
                            </div>

                            graph_view(
                                nodes: &nodes,
                                edges: &edges,
                                legend: &legend,
                                empty_message: empty_message.as_str(),
                                show_edge_labels: true,
                            )

                            <section class="card" aria-labelledby="during-nodes-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="during-nodes-title">"Nodes present during the window"</h2>
                                        <p class="card-desc">"Properties come from the earliest positive-length version overlapping the window. Intervals are resolved version bounds, not clipped to the window; open history for the full chain."</p>
                                    </div>
                                    <span class="badge badge-neutral">(response.nodes.len())" rows"</span>
                                </div>
                                <div class="card-body">
                                    if response.nodes.is_empty() {
                                        <p class="table-note">"No nodes overlapped this window."</p>
                                    } else {
                                        <div class="table-region" role="region" aria-label="Nodes table" tabindex="0">
                                            <table class="data-table">
                                                <caption class="visually-hidden">"Nodes that existed at any point in the window"</caption>
                                                <thead>
                                                    <tr>
                                                        <th scope="col">"ID"</th>
                                                        <th scope="col">"Kind"</th>
                                                        <th scope="col">"Key"</th>
                                                        <th scope="col">"Resolved interval (not clipped)"</th>
                                                        <th scope="col">"Properties (earliest overlapping version)"</th>
                                                        <th scope="col">"Actions"</th>
                                                    </tr>
                                                </thead>
                                                <tbody>
                                                    for node in &response.nodes {
                                                        <tr>
                                                            <th scope="row" class="mono">(node.id)</th>
                                                            <td>kind_badge(kind: node.kind.as_str())</td>
                                                            <td><a class="cell-key" href=(history_href(&node.kind, &node.key, params.tx)) title=(node.key.as_str())>(node.key.as_str())</a></td>
                                                            <td class="mono xsmall nowrap">
                                                                (format_ts(node.valid_from))
                                                                <br>
                                                                "→ "(node.valid_to.map(format_ts).unwrap_or_else(|| "open".to_string()))
                                                            </td>
                                                            <td>prop_tags(props: &node.props)</td>
                                                            <td>
                                                                <div class="table-actions">
                                                                    <a class="btn btn-sm btn-ghost" href=(history_href(&node.kind, &node.key, params.tx))>"History"</a>
                                                                    <a class="btn btn-sm btn-ghost" href=(traverse_href(&node.kind, &node.key, &to, params.tx))>"Traverse"</a>
                                                                    <a class="btn btn-sm btn-ghost" href=(path_from_href(&node.kind, &node.key, &to, params.tx))>"From"</a>
                                                                    <a class="btn btn-sm btn-ghost" href=(path_to_href(&node.kind, &node.key, &to, params.tx))>"To"</a>
                                                                </div>
                                                            </td>
                                                        </tr>
                                                    }
                                                </tbody>
                                            </table>
                                        </div>
                                    }
                                </div>
                            </section>

                            <section class="card" aria-labelledby="during-edges-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="during-edges-title">"Relations present during the window"</h2>
                                        <p class="card-desc">"Edges with a positive-length effective interval overlapping [from, to). The effective interval intersects the relation version with both endpoint lifetimes, so edges whose endpoints are dead throughout the window are omitted; intervals are not clipped to the window."</p>
                                    </div>
                                    <span class="badge badge-neutral">(response.edges.len())" rows"</span>
                                </div>
                                <div class="card-body">
                                    if response.edges.is_empty() {
                                        <p class="table-note">"No relations overlapped this window."</p>
                                    } else {
                                        <div class="table-region" role="region" aria-label="Relations table" tabindex="0">
                                            <table class="data-table">
                                                <caption class="visually-hidden">"Relations that existed at any point in the window"</caption>
                                                <thead>
                                                    <tr>
                                                        <th scope="col">"ID"</th>
                                                        <th scope="col">"Type"</th>
                                                        <th scope="col">"From → To"</th>
                                                        <th scope="col">"Effective interval (not clipped)"</th>
                                                        <th scope="col">"Properties"</th>
                                                        <th scope="col">"Actions"</th>
                                                    </tr>
                                                </thead>
                                                <tbody>
                                                    for edge in &response.edges {
                                                        let src = refs.get(&edge.src);
                                                        let dst = refs.get(&edge.dst);
                                                        <tr>
                                                            <th scope="row" class="mono">(edge.id)</th>
                                                            <td><span class="badge badge-neutral">(edge.rel_type.as_str())</span></td>
                                                            <td class="mono xsmall">
                                                                if let Some(src) = src {
                                                                    <a href=(history_href(&src.kind, &src.key, params.tx))>(src.key.as_str())</a>
                                                                } else {
                                                                    <span>"#"(edge.src)</span>
                                                                }
                                                                <span aria-hidden="true">" → "</span>
                                                                if let Some(dst) = dst {
                                                                    <a href=(history_href(&dst.kind, &dst.key, params.tx))>(dst.key.as_str())</a>
                                                                } else {
                                                                    <span>"#"(edge.dst)</span>
                                                                }
                                                            </td>
                                                            <td class="mono xsmall nowrap">
                                                                (format_ts(edge.valid_from))
                                                                <br>
                                                                "→ "(edge.valid_to.map(format_ts).unwrap_or_else(|| "open".to_string()))
                                                            </td>
                                                            <td>prop_tags(props: &edge.props)</td>
                                                            <td>
                                                                <div class="table-actions">
                                                                    <a class="btn btn-sm btn-ghost" href=(metrics_href(edge, src, dst, Some(&from), Some(&to)))>"Metrics"</a>
                                                                </div>
                                                            </td>
                                                        </tr>
                                                    }
                                                </tbody>
                                            </table>
                                        </div>
                                    }
                                </div>
                            </section>

                        }
                        GraphData::Diff { response, before, after } => {
                            let (nodes, edges, legend, empty_message, refs) =
                                diff_graph(response, before, after, response.tx);
                            let t1 = format_rfc3339(response.t1);
                            let t2 = format_rfc3339(response.t2);
                            let t1_label = format_ts(response.t1);
                            let t2_label = format_ts(response.t2);
                            let summary = &response.summary;
                            let changed = !response.nodes.is_empty() || !response.edges.is_empty();
                            let pager = Pager::from_page(&params, &response.page);
                            let reverse_href = format!(
                                "/graph?mode=diff&t1={}&t2={}{}{}{}{}",
                                enc(&t2),
                                enc(&t1),
                                params.kind.as_deref().map(|k| format!("&kind={}", enc(k))).unwrap_or_default(),
                                params.rel.as_deref().map(|r| format!("&rel={}", enc(r))).unwrap_or_default(),
                                tx_suffix(response.tx),
                                params.limit.map(|l| format!("&limit={l}")).unwrap_or_default(),
                            );

                            <div class="row wrap between" aria-label="Diff summary">
                                <div class="row wrap">
                                    <span class="badge badge-lime">(format!("DIFF {t1_label} → {t2_label}"))</span>
                                    if let Some(tx) = response.tx {
                                        <span class="badge badge-info">(format!("tx {tx}"))</span>
                                    } else {
                                        <span class="badge badge-neutral">"latest belief"</span>
                                    }
                                    <span class="diff-stat added"><span class="n">(summary.nodes_added)</span>" nodes added"</span>
                                    <span class="diff-stat removed"><span class="n">(summary.nodes_removed)</span>" nodes removed"</span>
                                    <span class="diff-stat changed"><span class="n">(summary.nodes_changed)</span>" nodes changed"</span>
                                    <span class="diff-stat added"><span class="n">(summary.edges_added)</span>" edges added"</span>
                                    <span class="diff-stat removed"><span class="n">(summary.edges_removed)</span>" edges removed"</span>
                                    <span class="diff-stat changed"><span class="n">(summary.edges_changed)</span>" edges changed"</span>
                                    <span class="badge badge-neutral">(pager.range.as_str())</span>
                                    if pager.has_more {
                                        <span class="badge badge-info">"more pages"</span>
                                    }
                                </div>
                                <div class="row wrap">
                                    <a class="chip" href=(reverse_href.as_str())>"Reverse diff"(icon(Icon::Refresh))</a>
                                    <a class="chip" href=(format!("/graph?mode=as-of&t={}{}", enc(&t2), tx_suffix(response.tx)))>"AS OF t2"</a>
                                </div>
                            </div>

                            if pager.total > 0 {
                                <div class="row wrap between pager" role="navigation" aria-label="Result pages">
                                    <span class="subtle xsmall">(pager.range.as_str())</span>
                                    <div class="row wrap">
                                        if let Some(href) = &pager.first {
                                            <a class="btn btn-sm btn-ghost" href=(href.as_str())>"First page"</a>
                                        }
                                        if let Some(href) = &pager.previous {
                                            <a class="btn btn-sm btn-ghost" href=(href.as_str())>"Previous page"</a>
                                        }
                                        if let Some(href) = &pager.next {
                                            <a class="btn btn-sm btn-primary" href=(href.as_str())>"Next page"(icon(Icon::ArrowRight))</a>
                                        }
                                    </div>
                                </div>
                            }

                            if !changed {
                                <div class="empty">
                                    <span class="empty-icon">(icon(Icon::Check))</span>
                                    <h2 class="empty-title">"No structural or property changes"</h2>
                                    <p class="empty-body">"The topology and every compared property are identical at both instants (within the current filters)."</p>
                                </div>
                            } else {
                                graph_view(
                                    nodes: &nodes,
                                    edges: &edges,
                                    legend: &legend,
                                    empty_message: empty_message.as_str(),
                                    show_edge_labels: true,
                                )
                            }

                            <section class="card" aria-labelledby="diff-nodes-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="diff-nodes-title">"Node changes"</h2>
                                        <p class="card-desc">"Added, removed and property-changed vertices between t1 and t2."</p>
                                    </div>
                                    <span class="badge badge-neutral">(response.nodes.len())" rows"</span>
                                </div>
                                <div class="card-body">
                                    if response.nodes.is_empty() {
                                        <p class="table-note">"No node changes in this comparison."</p>
                                    } else {
                                        <div class="table-region" role="region" aria-label="Node changes table" tabindex="0">
                                            <table class="data-table">
                                                <caption class="visually-hidden">"Node differences between t1 and t2"</caption>
                                                <thead>
                                                    <tr>
                                                        <th scope="col">"State"</th>
                                                        <th scope="col">"ID"</th>
                                                        <th scope="col">"Kind"</th>
                                                        <th scope="col">"Key"</th>
                                                        <th scope="col">"Property changes"</th>
                                                        <th scope="col">"Actions"</th>
                                                    </tr>
                                                </thead>
                                                <tbody>
                                                    for node in &response.nodes {
                                                        let (state, state_class) = diff_state_label(node.present_before, node.present_after);
                                                        <tr>
                                                            <td><span class=(state_class)>(state)</span></td>
                                                            <th scope="row" class="mono">(node.id)</th>
                                                            <td>kind_badge(kind: node.kind.as_str())</td>
                                                            <td><a class="cell-key" href=(history_href(&node.kind, &node.key, params.tx)) title=(node.key.as_str())>(node.key.as_str())</a></td>
                                                            <td>prop_changes(changes: &node.changes)</td>
                                                            <td>
                                                                <div class="table-actions">
                                                                    <a class="btn btn-sm btn-ghost" href=(history_href(&node.kind, &node.key, params.tx))>"History"</a>
                                                                    <a class="btn btn-sm btn-ghost" href=(traverse_href(&node.kind, &node.key, &t2, params.tx))>"Traverse"</a>
                                                                </div>
                                                            </td>
                                                        </tr>
                                                    }
                                                </tbody>
                                            </table>
                                        </div>
                                    }
                                </div>
                            </section>

                            <section class="card" aria-labelledby="diff-edges-title">
                                <div class="card-head">
                                    <div class="card-head-text">
                                        <h2 class="card-title" id="diff-edges-title">"Relation changes"</h2>
                                        <p class="card-desc">"Edges added, removed or with changed properties between t1 and t2. Removed edges may still have historical metric series."</p>
                                    </div>
                                    <span class="badge badge-neutral">(response.edges.len())" rows"</span>
                                </div>
                                <div class="card-body">
                                    if response.edges.is_empty() {
                                        <p class="table-note">"No relation changes in this comparison."</p>
                                    } else {
                                        <div class="table-region" role="region" aria-label="Relation changes table" tabindex="0">
                                            <table class="data-table">
                                                <caption class="visually-hidden">"Relation differences between t1 and t2"</caption>
                                                <thead>
                                                    <tr>
                                                        <th scope="col">"State"</th>
                                                        <th scope="col">"ID"</th>
                                                        <th scope="col">"Type"</th>
                                                        <th scope="col">"From → To"</th>
                                                        <th scope="col">"Property changes"</th>
                                                        <th scope="col">"Actions"</th>
                                                    </tr>
                                                </thead>
                                                <tbody>
                                                    for edge in &response.edges {
                                                        let (state, state_class) = diff_state_label(edge.present_before, edge.present_after);
                                                        let src = refs.get(&edge.src);
                                                        let dst = refs.get(&edge.dst);
                                                        <tr>
                                                            <td><span class=(state_class)>(state)</span></td>
                                                            <th scope="row" class="mono">(edge.id)</th>
                                                            <td><span class="badge badge-neutral">(edge.rel_type.as_str())</span></td>
                                                            <td class="mono xsmall">
                                                                if let Some(src) = src {
                                                                    <a href=(history_href(&src.kind, &src.key, params.tx))>(src.key.as_str())</a>
                                                                } else {
                                                                    <span>"#"(edge.src)</span>
                                                                }
                                                                <span aria-hidden="true">" → "</span>
                                                                if let Some(dst) = dst {
                                                                    <a href=(history_href(&dst.kind, &dst.key, params.tx))>(dst.key.as_str())</a>
                                                                } else {
                                                                    <span>"#"(edge.dst)</span>
                                                                }
                                                            </td>
                                                            <td>prop_changes(changes: &edge.changes)</td>
                                                            <td>
                                                                <div class="table-actions">
                                                                    <a class="btn btn-sm btn-ghost" href=(metrics_href(&Edge { id: edge.id, src: edge.src, dst: edge.dst, rel_type: edge.rel_type.clone(), valid_from: 0, valid_to: None, props: Default::default(), metrics: None }, src, dst, Some(&t1), Some(&t2)))>"Metrics"</a>
                                                                </div>
                                                            </td>
                                                        </tr>
                                                    }
                                                </tbody>
                                            </table>
                                        </div>
                                    }
                                </div>
                            </section>
                        }
                    }
                }
                Err(error) => {
                    backend_error(error: error)
                }
            }
        }
    })
}
