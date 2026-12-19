//! Read endpoints: AS OF, DURING, DIFF, TRAVERSE, PATH, history and metrics.

use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use nc_core::graph::store::Direction;
use nc_core::graph::ChangeCursor;
use nc_core::metrics::store::{AggKind, Owner};
use nc_core::model::EntityRef;
use nc_core::query::{MetricPredicate, PathWeight, TimeContext};
use serde_json::{json, Value};

use crate::api::dto::{
    split_list, AsOfParams, ChangeParams, DiffParams, DuringParams, EntitySelector, HistoryParams,
    MetricParams, PathRequest, TraverseRequest,
};
use crate::api::error::ApiError;
use crate::api::extract::{ApiJson, ApiPath, ApiQuery};
use crate::api::schema::{
    AsOfResponse, ChangesResponse, DiffResponse, DuringResponse, ErrorEnvelope, HistoryResponse,
    PathResponse, RelationMetricsResponse, TraverseResponse,
};
use crate::state::AppState;

fn direction(name: &Option<String>) -> Result<Direction, ApiError> {
    Ok(match name.as_deref().unwrap_or("out") {
        "out" | "outgoing" => Direction::Out,
        "in" | "incoming" => Direction::In,
        "both" | "either" => Direction::Both,
        other => {
            return Err(ApiError::bad_request(format!(
                "unknown direction '{other}', expected out, in or both"
            )))
        }
    })
}

fn agg(name: &Option<String>, default: AggKind) -> Result<AggKind, ApiError> {
    match name {
        None => Ok(default),
        Some(n) => AggKind::parse(n).ok_or_else(|| {
            ApiError::bad_request(format!(
                "unknown aggregation '{n}', expected avg, sum, min, max, count or p99"
            ))
        }),
    }
}

/// Parses the shared query-page cursor.
///
/// Query result pages use a non-negative integer offset as an opaque cursor
/// token (`"0"` is the first page). `offset` is accepted as a numeric alias;
/// both together must agree. This is deliberately separate from the NC-011
/// change-feed cursor (`commit_seq[.event_index]`): change events are addressed
/// by commit position, while query rows are a deterministic list addressed by
/// offset.
fn parse_page_cursor(cursor: Option<&str>, offset: Option<usize>) -> Result<usize, ApiError> {
    let from_cursor = match cursor {
        None => None,
        Some(raw) => {
            if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ApiError::bad_request(format!(
                    "invalid page cursor '{raw}': expected a non-negative integer offset"
                )));
            }
            Some(raw.parse::<usize>().map_err(|_| {
                ApiError::bad_request(format!("page cursor '{raw}' is out of range"))
            })?)
        }
    };
    match (from_cursor, offset) {
        (Some(cursor), Some(offset)) if cursor != offset => Err(ApiError::bad_request(
            "cursor and offset disagree; supply only one",
        )),
        (Some(cursor), _) => Ok(cursor),
        (None, Some(offset)) => Ok(offset),
        (None, None) => Ok(0),
    }
}

/// Adds the shared pagination metadata to a response body.
///
/// `total` is the complete row count (before paging), `count` is the number of
/// rows in this page. `truncated` is kept as an alias of `has_more` for older
/// clients and is true only when another row actually exists: an exact-fit page
/// is never marked truncated.
fn with_page(mut body: Value, offset: usize, limit: usize, total: usize, count: usize) -> Value {
    let next = if offset.saturating_add(count) < total {
        Some(offset.saturating_add(count))
    } else {
        None
    };
    let has_more = next.is_some();
    let meta = json!({
        "cursor": offset.to_string(),
        "next_cursor": next.map(|value| value.to_string()),
        "offset": offset,
        "next_offset": next,
        "limit": limit,
        "total": total,
        "count": count,
        "has_more": has_more,
        "truncated": has_more,
    });
    if let (Value::Object(map), Value::Object(meta)) = (&mut body, meta) {
        map.extend(meta);
    }
    body
}

/// Slices the deterministic `nodes ++ edges` row stream for one page.
fn page_rows<'a, T, U>(
    nodes: &'a [T],
    edges: &'a [U],
    offset: usize,
    limit: usize,
) -> (&'a [T], &'a [U]) {
    let total = nodes.len().saturating_add(edges.len());
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let node_start = start.min(nodes.len());
    let node_end = end.min(nodes.len());
    let edge_start = start.saturating_sub(nodes.len()).min(edges.len());
    let edge_end = end.saturating_sub(nodes.len()).min(edges.len());
    (&nodes[node_start..node_end], &edges[edge_start..edge_end])
}

fn render_node(n: &nc_core::query::NodeRow) -> Value {
    json!({
        "id": n.id,
        "kind": n.kind,
        "key": n.key,
        "valid_from": n.vt_from,
        "valid_to": n.vt_to,
        "props": n.props,
    })
}

fn render_edge(e: &nc_core::query::EdgeRow) -> Value {
    json!({
        "id": e.id,
        "src": e.src,
        "dst": e.dst,
        "type": e.rel_type,
        "valid_from": e.vt_from,
        "valid_to": e.vt_to,
        "props": e.props,
        "metrics": e.metrics,
    })
}

/// GET /v1/graph/as-of
#[utoipa::path(
    get,
    path = "/v1/graph/as-of",
    tag = "Graph",
    summary = "Read the graph at one valid-time instant",
    params(
        ("t" = Option<String>, Query, description = "Valid time: RFC 3339, epoch microseconds, or now", example = json!("2024-01-15T10:35:00Z")),
        ("tx" = Option<u64>, Query, description = "Transaction sequence to read as believed then"),
        ("kind" = Option<String>, Query, description = "Comma-separated entity kinds"),
        ("rel" = Option<String>, Query, description = "Comma-separated relation types"),
        ("limit" = Option<usize>, Query, description = "Page size over the combined nodes-then-edges row stream (clamped to 1..=100000)"),
        ("cursor" = Option<String>, Query, description = "Opaque page cursor (non-negative integer offset; default 0)"),
        ("offset" = Option<usize>, Query, description = "Numeric alias for cursor"),
        ("metrics" = Option<bool>, Query, description = "Attach aggregated edge metrics"),
        ("from" = Option<String>, Query, description = "Metric window start (required when metrics=true)"),
        ("to" = Option<String>, Query, description = "Metric window end (required when metrics=true; from < to)")
    ),
    responses(
        (status = 200, description = "Graph snapshot with deterministic pagination metadata", body = AsOfResponse),
        (status = 400, description = "Invalid timestamp, window, cursor or limit", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (corrupt segment, snapshot or IO failure)", body = ErrorEnvelope)
    )
)]
pub async fn get_as_of(
    State(st): State<Arc<AppState>>,
    ApiQuery(p): ApiQuery<AsOfParams>,
) -> Result<Json<Value>, ApiError> {
    let now = st.now_micros();
    let at = crate::api::dto::resolve_opt(&p.t, now)?;
    let kinds = split_list(&p.kind);
    let rels = split_list(&p.rel);
    let limit = st.limit(p.limit);
    let offset = parse_page_cursor(p.cursor.as_deref(), p.offset)?;
    let with_metrics = p.metrics.unwrap_or(false);
    let window = match (&p.from, &p.to) {
        (Some(f), Some(t)) => {
            let from = f.resolve(now)?;
            let to = t.resolve(now)?;
            if from >= to {
                return Err(ApiError::bad_request("window must be non-empty: from < to"));
            }
            Some((from, to))
        }
        (None, None) => {
            if with_metrics {
                return Err(ApiError::bad_request(
                    "metrics=true requires both from and to (a non-empty window)",
                ));
            }
            None
        }
        _ => {
            return Err(ApiError::bad_request(
                "from and to must be supplied together (and metrics=true requires both)",
            ));
        }
    };
    let tx = p.tx;

    let db = st.db.clone();
    let (resolved_at, page_nodes, page_edges, total_nodes, total_edges, total, count) =
        tokio::task::spawn_blocking(move || -> Result<_, ApiError> {
            let engine = db.query();
            // Read the complete deterministic result set so total/has_more are
            // exact, but compute the metric overlay only after slicing to the
            // requested page. Overlaying all edges first made the cost
            // proportional to the whole graph instead of the page (NC-016).
            let g = engine.as_of(
                TimeContext {
                    at: Some(at),
                    window,
                    tx,
                },
                &kinds,
                &rels,
                usize::MAX,
                false,
            )?;
            let total_nodes = g.nodes.len();
            let total_edges = g.edges.len();
            let total = total_nodes.saturating_add(total_edges);
            let (page_nodes, page_edges) = page_rows(&g.nodes, &g.edges, offset, limit);
            let page_nodes = page_nodes.to_vec();
            let mut page_edges = page_edges.to_vec();
            if with_metrics {
                if let Some((from, to)) = window {
                    for edge in &mut page_edges {
                        edge.metrics = Some(engine.metric_snapshot(edge.id, from, to));
                    }
                }
            }
            let count = page_nodes.len().saturating_add(page_edges.len());
            Ok((
                g.resolved_at,
                page_nodes,
                page_edges,
                total_nodes,
                total_edges,
                total,
                count,
            ))
        })
        .await
        .map_err(|e| ApiError::internal(format!("join error: {e}")))??;

    let body = json!({
        "as_of": resolved_at,
        "tx": tx,
        "node_count": page_nodes.len(),
        "edge_count": page_edges.len(),
        "total_nodes": total_nodes,
        "total_edges": total_edges,
        "nodes": page_nodes.iter().map(render_node).collect::<Vec<_>>(),
        "edges": page_edges.iter().map(render_edge).collect::<Vec<_>>(),
    });
    Ok(Json(with_page(body, offset, limit, total, count)))
}

/// GET /v1/graph/during
#[utoipa::path(
    get,
    path = "/v1/graph/during",
    tag = "Graph",
    summary = "Read graph elements present during a window",
    params(
        ("from" = String, Query, description = "Window start, inclusive", example = json!("2024-01-15T10:30:00Z")),
        ("to" = String, Query, description = "Window end, exclusive", example = json!("2024-01-15T10:45:00Z")),
        ("tx" = Option<u64>, Query, description = "Transaction-time belief: versions, intervals, endpoint lifetimes and props as believed at commit N (default: latest)"),
        ("kind" = Option<String>, Query, description = "Comma-separated entity kinds"),
        ("rel" = Option<String>, Query, description = "Comma-separated relation types"),
        ("limit" = Option<usize>, Query, description = "Page size over the combined nodes-then-edges row stream (clamped to 1..=100000)"),
        ("cursor" = Option<String>, Query, description = "Opaque page cursor (non-negative integer offset; default 0)"),
        ("offset" = Option<usize>, Query, description = "Numeric alias for cursor")
    ),
    responses(
        (status = 200, description = "Graph elements that overlap the window, with pagination metadata", body = DuringResponse),
        (status = 400, description = "Invalid time window, cursor or limit", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (corrupt segment, snapshot or IO failure)", body = ErrorEnvelope)
    )
)]
pub async fn get_during(
    State(st): State<Arc<AppState>>,
    ApiQuery(p): ApiQuery<DuringParams>,
) -> Result<Json<Value>, ApiError> {
    let now = st.now_micros();
    let from = p.from.resolve(now)?;
    let to = p.to.resolve(now)?;
    if from >= to {
        return Err(ApiError::bad_request("window must be non-empty: from < to"));
    }
    let kinds = split_list(&p.kind);
    let rels = split_list(&p.rel);
    let limit = st.limit(p.limit);
    let offset = parse_page_cursor(p.cursor.as_deref(), p.offset)?;
    let tx = p.tx;

    let db = st.db.clone();
    let g = tokio::task::spawn_blocking(move || {
        db.query()
            .during_with_tx(from, to, tx, &kinds, &rels, usize::MAX)
    })
    .await
    .map_err(|e| ApiError::internal(format!("join error: {e}")))??;

    let (page_nodes, page_edges) = page_rows(&g.nodes, &g.edges, offset, limit);
    let total = g.nodes.len().saturating_add(g.edges.len());
    let count = page_nodes.len().saturating_add(page_edges.len());
    let body = json!({
        "window": { "from": from, "to": to },
        "tx": tx,
        "node_count": page_nodes.len(),
        "edge_count": page_edges.len(),
        "total_nodes": g.nodes.len(),
        "total_edges": g.edges.len(),
        "nodes": page_nodes.iter().map(render_node).collect::<Vec<_>>(),
        "edges": page_edges.iter().map(render_edge).collect::<Vec<_>>(),
    });
    Ok(Json(with_page(body, offset, limit, total, count)))
}

/// GET /v1/graph/diff
#[utoipa::path(
    get,
    path = "/v1/graph/diff",
    tag = "Graph",
    summary = "Compare graph state at two instants",
    params(
        ("t1" = String, Query, description = "First valid-time instant", example = json!("2024-01-15T10:30:00Z")),
        ("t2" = String, Query, description = "Second valid-time instant", example = json!("2024-01-15T11:00:00Z")),
        ("tx" = Option<u64>, Query, description = "Transaction-time belief applied to both snapshots and endpoint liveness (default: latest)"),
        ("kind" = Option<String>, Query, description = "Comma-separated entity kinds"),
        ("rel" = Option<String>, Query, description = "Comma-separated relation types"),
        ("limit" = Option<usize>, Query, description = "Page size over node deltas then edge deltas (clamped to 1..=100000)"),
        ("cursor" = Option<String>, Query, description = "Opaque page cursor (non-negative integer offset; default 0)"),
        ("offset" = Option<usize>, Query, description = "Numeric alias for cursor")
    ),
    responses(
        (status = 200, description = "Structural and property differences with summary and pagination metadata", body = DiffResponse),
        (status = 400, description = "Invalid or identical instants, cursor or limit", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (corrupt segment, snapshot or IO failure)", body = ErrorEnvelope)
    )
)]
pub async fn get_diff(
    State(st): State<Arc<AppState>>,
    ApiQuery(p): ApiQuery<DiffParams>,
) -> Result<Json<Value>, ApiError> {
    let now = st.now_micros();
    let t1 = p.t1.resolve(now)?;
    let t2 = p.t2.resolve(now)?;
    let kinds = split_list(&p.kind);
    let rels = split_list(&p.rel);
    let offset = parse_page_cursor(p.cursor.as_deref(), p.offset)?;
    let limit = st.limit(p.limit);
    let tx = p.tx;

    let db = st.db.clone();
    let d = tokio::task::spawn_blocking(move || db.query().diff_with_tx(t1, t2, tx, &kinds, &rels))
        .await
        .map_err(|e| ApiError::internal(format!("join error: {e}")))??;

    let total_nodes = d.nodes.len();
    let total_edges = d.edges.len();
    let total = total_nodes.saturating_add(total_edges);
    let (page_nodes, page_edges) = page_rows(&d.nodes, &d.edges, offset, limit);
    let count = page_nodes.len().saturating_add(page_edges.len());
    let body = json!({
        "t1": t1,
        "t2": t2,
        "tx": tx,
        "summary": {
            "nodes_added": d.nodes_added,
            "nodes_removed": d.nodes_removed,
            "nodes_changed": d.nodes_changed,
            "edges_added": d.edges_added,
            "edges_removed": d.edges_removed,
            "edges_changed": d.edges_changed,
        },
        "total_nodes": total_nodes,
        "total_edges": total_edges,
        "nodes": page_nodes.iter().map(|n| json!({
            "id": n.id,
            "kind": n.kind,
            "key": n.key,
            "present_before": n.present_before,
            "present_after": n.present_after,
            "changes": n.changes.iter().map(|c| json!({
                "key": c.key, "before": c.before, "after": c.after,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "edges": page_edges.iter().map(|e| json!({
            "id": e.id,
            "src": e.src,
            "dst": e.dst,
            "type": e.rel_type,
            "present_before": e.present_before,
            "present_after": e.present_after,
            "changes": e.changes.iter().map(|c| json!({
                "key": c.key, "before": c.before, "after": c.after,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    Ok(Json(with_page(body, offset, limit, total, count)))
}

fn resolve_selectors(
    db: &nc_core::Database,
    selectors: &[EntitySelector],
    at: i64,
    tx: Option<u64>,
) -> Result<Vec<u64>, ApiError> {
    let mut out = Vec::with_capacity(selectors.len());
    for s in selectors {
        let kind_raw = s.kind.as_deref().filter(|kind| !kind.is_empty());
        let key_raw = s.key.as_deref().filter(|key| !key.is_empty());
        let (id, label) = match (s.id, kind_raw, key_raw) {
            (Some(id), None, None) => (id, format!("#{id}")),
            (Some(id), Some(kind), Some(key)) => {
                let resolved = db
                    .graph()
                    .entity_id(&EntityRef::new(kind, key))
                    .ok_or_else(|| ApiError::not_found(format!("entity {kind}:{key} not found")))?;
                if resolved.0 != id {
                    return Err(ApiError::bad_request(format!(
                        "selector id {id} does not match {kind}:{key} (resolved to id {})",
                        resolved.0
                    )));
                }
                (id, format!("{kind}:{key}"))
            }
            (Some(_), _, _) => {
                return Err(ApiError::bad_request(
                    "selector must supply either id alone or both kind and key",
                ));
            }
            (None, Some(kind), Some(key)) => {
                let resolved = db
                    .graph()
                    .entity_id(&EntityRef::new(kind, key))
                    .ok_or_else(|| ApiError::not_found(format!("entity {kind}:{key} not found")))?;
                (resolved.0, format!("{kind}:{key}"))
            }
            _ => {
                return Err(ApiError::bad_request(
                    "selector needs either id or kind+key",
                ));
            }
        };
        let identity_exists = db
            .graph()
            .read(|graph| graph.entities.contains_key(&nc_core::EntityId(id)));
        if !identity_exists {
            return Err(ApiError::not_found(format!("entity {label} not found")));
        }
        if db
            .graph()
            .entity_at(nc_core::EntityId(id), at, tx)
            .is_none()
        {
            return Err(ApiError::not_found(format!(
                "entity {label} is not present at the requested time (at={at}, tx={tx:?})"
            )));
        }
        out.push(id);
    }
    Ok(out)
}

fn resolve_one(
    db: &nc_core::Database,
    s: &EntitySelector,
    at: i64,
    tx: Option<u64>,
) -> Result<u64, ApiError> {
    Ok(resolve_selectors(db, std::slice::from_ref(s), at, tx)?[0])
}

/// POST /v1/query/traverse
#[utoipa::path(
    post,
    path = "/v1/query/traverse",
    tag = "Queries",
    summary = "Traverse the graph as it existed at a given time",
    description = "Breadth-first traversal supports direction, hop limits, relation filters and optional metric predicates. A metric predicate requires a non-empty window.",
    request_body(
        content = TraverseRequest,
        content_type = "application/json",
        description = "Traversal start points and temporal/query options",
        example = json!({"start":[{"kind":"container","key":"docker://api-7d9"}],"at":"2024-01-15T10:35:00Z","window":{"from":"2024-01-15T10:30:00Z","to":"2024-01-15T10:40:00Z"},"max_depth":3,"direction":"out","rel_types":["calls"],"metric":{"name":"rps","agg":"avg","op":">=","value":100},"limit":1000})
    ),
    responses(
        (status = 200, description = "Traversal result with visited nodes, via edges, start_count and pagination metadata", body = TraverseResponse),
        (status = 400, description = "Invalid traversal options, cursor, window or enum value", body = ErrorEnvelope),
        (status = 404, description = "Start entity not found or not present at the requested at/tx", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 413, description = "Request body exceeds max_body_bytes", body = ErrorEnvelope),
        (status = 415, description = "Content-Type is not application/json", body = ErrorEnvelope),
        (status = 422, description = "Syntactically valid JSON body with a wrong shape, wrong field types or a missing required field", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (corrupt segment, snapshot or IO failure)", body = ErrorEnvelope)
    )
)]
pub async fn post_traverse(
    State(st): State<Arc<AppState>>,
    ApiJson(req): ApiJson<TraverseRequest>,
) -> Result<Json<Value>, ApiError> {
    if req.start.is_empty() {
        return Err(ApiError::bad_request("start must not be empty"));
    }
    let now = st.now_micros();
    let at = crate::api::dto::resolve_opt(&req.at, now)?;
    let window = match &req.window {
        Some(w) => {
            let from = w.from.resolve(now)?;
            let to = w.to.resolve(now)?;
            if from >= to {
                return Err(ApiError::bad_request("window must be non-empty: from < to"));
            }
            Some((from, to))
        }
        None => None,
    };
    let dir = direction(&req.direction)?;
    let rel_types = req.rel_types.clone().unwrap_or_default();
    let limit = st.limit(req.limit);
    let offset = parse_page_cursor(req.cursor.as_deref(), req.offset)?;
    let max_depth = req.max_depth.unwrap_or(3);
    let tx = req.tx;

    let predicate = match &req.metric {
        None => None,
        Some(m) => {
            if m.name.trim().is_empty() {
                return Err(ApiError::bad_request("metric name must not be empty"));
            }
            Some(MetricPredicate {
                metric: m.name.clone(),
                agg: agg(&m.agg, AggKind::Avg)?,
                op: nc_core::query::CmpOp::parse(m.op.as_deref().unwrap_or(">=")).ok_or_else(
                    || {
                        ApiError::bad_request(
                            "unknown comparison operator, expected >, >=, < or <=",
                        )
                    },
                )?,
                value: m.value,
            })
        }
    };
    if predicate.is_some() && window.is_none() {
        return Err(ApiError::bad_request(
            "metric predicate requires a non-empty window",
        ));
    }

    let db = st.db.clone();
    let resolved = resolve_selectors(&db, &req.start, at, tx)?;
    let mut seen_starts = std::collections::HashSet::new();
    let mut starts: Vec<u64> = Vec::new();
    for start in resolved {
        if seen_starts.insert(start) {
            starts.push(start);
        }
    }
    if starts.len() > limit {
        return Err(ApiError::bad_request(format!(
            "start count {} exceeds limit {limit}; raise limit or split the request",
            starts.len()
        )));
    }
    let total_start_count = starts.len();
    let out = tokio::task::spawn_blocking(move || {
        db.query().traverse(
            &starts,
            TimeContext {
                at: Some(at),
                window,
                tx,
            },
            max_depth,
            dir,
            &rel_types,
            predicate.as_ref(),
            // Traverse the complete reachable set once so `total`, `has_more`
            // and the offset pages are exact; the handler slices the page.
            usize::MAX,
        )
    })
    .await
    .map_err(|e| ApiError::internal(format!("join error: {e}")))??;

    let total = out.nodes.len();
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let page_nodes = &out.nodes[start..end];
    // Each non-start page node carries exactly its `via` edge; this keeps
    // `edges` aligned with the returned nodes and never adds an edge whose
    // child node was cut by the page limit.
    let page_edges: Vec<u64> = page_nodes.iter().filter_map(|node| node.via).collect();
    let count = page_nodes.len();
    let body = json!({
        "as_of": at,
        "tx": tx,
        "examined": out.examined,
        "start_count": total_start_count,
        "nodes": page_nodes.iter().map(|n| json!({
            "id": n.id, "depth": n.depth, "via": n.via, "path": n.path,
        })).collect::<Vec<_>>(),
        "edges": page_edges,
    });
    Ok(Json(with_page(body, offset, limit, total, count)))
}

/// POST /v1/query/path
#[utoipa::path(
    post,
    path = "/v1/query/path",
    tag = "Queries",
    summary = "Find a least-cost path between two entities",
    description = "Path weight can be hop count or an aggregate of a relation metric over a non-empty window; max_depth bounds the number of hops. Metric weight treats missing telemetry as cost 1.0 and clamps negative aggregates to 0.0.",
    request_body(
        content = PathRequest,
        content_type = "application/json",
        description = "Source, destination and path options",
        example = json!({"src":{"kind":"container","key":"docker://api-7d9"},"dst":{"kind":"container","key":"docker://db-1"},"at":"2024-01-15T10:35:00Z","window":{"from":"2024-01-15T10:30:00Z","to":"2024-01-15T10:40:00Z"},"max_depth":8,"direction":"out","rel_types":["calls"],"weight":"metric","metric":"latency_p99","agg":"avg"})
    ),
    responses(
        (status = 200, description = "Cheapest path or found=false", body = PathResponse),
        (status = 400, description = "Invalid path options, cursor, window or enum value", body = ErrorEnvelope),
        (status = 404, description = "Source or destination entity not found or not present at the requested at/tx", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 413, description = "Request body exceeds max_body_bytes", body = ErrorEnvelope),
        (status = 415, description = "Content-Type is not application/json", body = ErrorEnvelope),
        (status = 422, description = "Syntactically valid JSON body with a wrong shape, wrong field types or a missing required field", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (corrupt segment, snapshot or IO failure)", body = ErrorEnvelope)
    )
)]
pub async fn post_path(
    State(st): State<Arc<AppState>>,
    ApiJson(req): ApiJson<PathRequest>,
) -> Result<Json<Value>, ApiError> {
    let now = st.now_micros();
    let at = crate::api::dto::resolve_opt(&req.at, now)?;
    let window = match &req.window {
        Some(w) => {
            let from = w.from.resolve(now)?;
            let to = w.to.resolve(now)?;
            if from >= to {
                return Err(ApiError::bad_request("window must be non-empty: from < to"));
            }
            Some((from, to))
        }
        None => None,
    };
    let dir = direction(&req.direction)?;
    let rel_types = req.rel_types.clone().unwrap_or_default();
    let max_depth = req.max_depth.unwrap_or(8);
    let tx = req.tx;

    let weight = match req.weight.as_deref().unwrap_or("hops") {
        "hops" | "hop" => PathWeight::Hops,
        "metric" => {
            let metric = req
                .metric
                .clone()
                .ok_or_else(|| ApiError::bad_request("weight=metric requires metric"))?;
            if metric.trim().is_empty() {
                return Err(ApiError::bad_request(
                    "weight=metric requires a non-empty metric name",
                ));
            }
            if window.is_none() {
                return Err(ApiError::bad_request(
                    "weight=metric requires a non-empty window",
                ));
            }
            PathWeight::Metric {
                metric,
                agg: agg(&req.agg, AggKind::Avg)?,
            }
        }
        other => {
            return Err(ApiError::bad_request(format!(
                "unknown weight '{other}', expected hops or metric"
            )))
        }
    };

    let db = st.db.clone();
    let src = resolve_one(&db, &req.src, at, tx)?;
    let dst = resolve_one(&db, &req.dst, at, tx)?;
    let out = tokio::task::spawn_blocking(move || {
        db.query().path(
            src,
            dst,
            TimeContext {
                at: Some(at),
                window,
                tx,
            },
            max_depth,
            dir,
            &rel_types,
            &weight,
        )
    })
    .await
    .map_err(|e| ApiError::internal(format!("join error: {e}")))??;

    Ok(Json(json!({
        "as_of": at,
        "tx": tx,
        "found": out.found,
        "hops": out.hops,
        "cost": out.cost,
        "nodes": out.nodes,
        "edges": out.edges,
    })))
}

/// GET /v1/entities/{kind}/{key}/history
#[utoipa::path(
    get,
    path = "/v1/entities/{kind}/{key}/history",
    tag = "Graph",
    summary = "Read an entity's version history",
    params(
        ("kind" = String, Path, description = "Entity kind"),
        ("key" = String, Path, description = "Entity business key"),
        ("from" = Option<String>, Query, description = "History window start"),
        ("to" = Option<String>, Query, description = "History window end (default: now)"),
        ("tx" = Option<u64>, Query, description = "Transaction-time belief"),
        ("limit" = Option<usize>, Query, description = "Page size over resolved versions (clamped to 1..=100000)"),
        ("cursor" = Option<String>, Query, description = "Opaque page cursor (non-negative integer offset; default 0)"),
        ("offset" = Option<usize>, Query, description = "Numeric alias for cursor")
    ),
    responses(
        (status = 200, description = "Resolved entity versions and the effective window", body = HistoryResponse),
        (status = 400, description = "Invalid window, cursor or limit", body = ErrorEnvelope),
        (status = 404, description = "Entity not found", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (corrupt segment, snapshot or IO failure)", body = ErrorEnvelope)
    )
)]
pub async fn get_entity_history(
    State(st): State<Arc<AppState>>,
    ApiPath((kind, key)): ApiPath<(String, String)>,
    ApiQuery(p): ApiQuery<HistoryParams>,
) -> Result<Json<Value>, ApiError> {
    let now = st.now_micros();
    let from = crate::api::dto::resolve_opt(&p.from, now - 3_600_000_000)?;
    // The default window is exactly [now - 1h, now]. `now + 1` used to make a
    // version starting at `now` visible, but it echoed a future timestamp and
    // contradicted the documented default.
    let to = crate::api::dto::resolve_opt(&p.to, now)?;
    if from >= to {
        return Err(ApiError::bad_request("window must be non-empty: from < to"));
    }
    let offset = parse_page_cursor(p.cursor.as_deref(), p.offset)?;
    let limit = st.limit(p.limit);
    let tx = p.tx;

    let db = st.db.clone();
    let out = tokio::task::spawn_blocking(move || {
        let id = db
            .graph()
            .entity_id(&EntityRef::new(kind.clone(), key.clone()))
            .ok_or_else(|| ApiError::not_found(format!("entity {kind}:{key} not found")))?;
        let versions = db.graph().read(|g| {
            g.entities
                .get(&id)
                .map(|rec| rec.chain.intervals_in(from, to, tx))
                .unwrap_or_default()
        });
        Ok::<_, ApiError>((
            kind,
            key,
            versions
                .into_iter()
                .map(|v| {
                    json!({
                        "index": v.index,
                        "valid_from": v.vt_from,
                        "valid_to": v.vt_to,
                        "commit_seq": v.commit_seq,
                        "ingested_at": v.ingest_ts,
                        "present": v.present,
                        "props": v.props,
                    })
                })
                .collect::<Vec<_>>(),
        ))
    })
    .await
    .map_err(|e| ApiError::internal(format!("join error: {e}")))??;

    let total = out.2.len();
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let page = out.2[start..end].to_vec();
    let count = page.len();
    let body = json!({
        "kind": out.0,
        "key": out.1,
        "window": { "from": from, "to": to },
        "tx": tx,
        "version_count": total,
        "versions": page,
    });
    Ok(Json(with_page(body, offset, limit, total, count)))
}

/// GET /v1/relations/{id}/metrics
#[utoipa::path(
    get,
    path = "/v1/relations/{id}/metrics",
    tag = "Graph",
    summary = "Read and aggregate a relation metric series",
    params(
        ("id" = u64, Path, description = "Dense relation id"),
        ("name" = String, Query, description = "Metric name", example = json!("rps")),
        ("from" = String, Query, description = "Window start", example = json!("2024-01-15T10:30:00Z")),
        ("to" = String, Query, description = "Window end", example = json!("2024-01-15T11:00:00Z")),
        ("step" = Option<i64>, Query, description = "Bucket width in microseconds; omit for raw points"),
        ("metric_tx" = Option<u64>, Query, description = "Inclusive metric revision returned by POST /v1/metrics, independent of topology tx")
    ),
    responses(
        (status = 200, description = "Metric summary and points or downsampled buckets", body = RelationMetricsResponse),
        (status = 400, description = "Invalid metric window, step or name", body = ErrorEnvelope),
        (status = 404, description = "Relation or metric series not found", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (corrupt segment, snapshot or IO failure)", body = ErrorEnvelope)
    )
)]
pub async fn get_relation_metrics(
    State(st): State<Arc<AppState>>,
    ApiPath(rel_id): ApiPath<u64>,
    ApiQuery(p): ApiQuery<MetricParams>,
) -> Result<Json<Value>, ApiError> {
    let now = st.now_micros();
    let from = p.from.resolve(now)?;
    let to = p.to.resolve(now)?;
    if from >= to {
        return Err(ApiError::bad_request("window must be non-empty: from < to"));
    }
    if p.step.is_some_and(|step| step < 0) {
        return Err(ApiError::bad_request(
            "step must be a non-negative number of microseconds",
        ));
    }
    if p.name.trim().is_empty() {
        return Err(ApiError::bad_request("metric name must not be empty"));
    }
    let step = p.step.unwrap_or(0);

    let catalog = st.meta.clone();
    let db = st.db.clone();
    let name = p.name.clone();
    let out = tokio::task::spawn_blocking(move || {
        let owner = Owner::Relation(nc_core::RelationId(rel_id));
        let sid = db
            .metrics()
            .find_series(owner, &name)
            .ok_or_else(|| ApiError::not_found(format!("series {name} on relation {rel_id}")))?;
        let rollup = p.metric_tx.map(|revision| catalog.metric_rollup(sid, from, to, revision, step)).transpose()?.flatten();
        let points = match p.metric_tx {
            Some(_) if rollup.is_some() => Vec::new(),
            Some(revision) => catalog.metric_history(sid, from, to, revision)?,
            None => db.metrics().range(sid, from, to)?,
        };
        if step > 0 {
            let (buckets, agg) = match rollup {
                Some((buckets, summary)) => (buckets, Some(summary)),
                None => (nc_core::metrics::store::MetricStore::bucket_points(&points, from, step)?, nc_core::metrics::store::Aggregate::of(&points)),
            };
            Ok::<_, ApiError>((json!({
                "resolution": "step",
                "step_us": step,
                "points": buckets.iter().map(|b| json!({
                    "ts": b.ts, "count": b.count, "avg": b.avg, "min": b.min, "max": b.max,
                })).collect::<Vec<_>>(),
            }), agg))
        } else {
            let agg = nc_core::metrics::store::Aggregate::of(&points);
            Ok::<_, ApiError>((json!({
                "resolution": "raw",
                "points": points.iter().map(|pt| json!({ "ts": pt.ts, "value": pt.value })).collect::<Vec<_>>(),
            }), agg))
        }
    })
    .await
    .map_err(|e| ApiError::internal(format!("join error: {e}")))??;

    Ok(Json(json!({
        "relation_id": rel_id,
        "metric": p.name,
        "metric_tx": p.metric_tx,
        "window": { "from": from, "to": to },
        "summary": out.1.map(|a| json!({
            "count": a.count, "sum": a.sum, "avg": a.avg,
            "min": a.min, "max": a.max, "p50": a.p50, "p99": a.p99,
        })),
        "series": out.0,
    })))
}

/// GET /v1/changes
#[utoipa::path(
    get,
    path = "/v1/changes",
    tag = "Graph",
    summary = "Read the incremental change feed",
    params(
        ("cursor" = Option<String>, Query, description = "Opaque feed cursor: '<commit_seq>' (after all events of that commit) or '<commit_seq>.<event_index>' (after one event); '0' starts at the oldest retained event"),
        ("since" = Option<String>, Query, description = "Deprecated alias for cursor; a plain number means commit_seq > since"),
        ("limit" = Option<usize>, Query, description = "Maximum number of changes in this page")
    ),
    responses(
        (status = 200, description = "Changes, next cursor, has_more/gap flags and oldest servable cursor", body = ChangesResponse),
        (status = 400, description = "Invalid cursor or conflicting cursor/since", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (corrupt segment, snapshot or IO failure)", body = ErrorEnvelope)
    )
)]
pub async fn get_changes(
    State(st): State<Arc<AppState>>,
    ApiQuery(p): ApiQuery<ChangeParams>,
) -> Result<Json<Value>, ApiError> {
    let cursor = resolve_change_cursor(&p)?;
    let limit = st.limit(p.limit);
    let db = st.db.clone();
    let page = tokio::task::spawn_blocking(move || db.graph().change_page(cursor, limit))
        .await
        .map_err(|e| ApiError::internal(format!("join error: {e}")))?;

    Ok(Json(json!({
        "cursor": page.cursor.token(),
        "next_cursor": page.next_cursor.token(),
        "count": page.changes.len(),
        "has_more": page.has_more,
        "gap": page.gap,
        "oldest_cursor": page.oldest_cursor.map(|cursor| cursor.token()),
        "changes": page.changes.iter().map(|c| json!({
            "commit_seq": c.commit_seq,
            "event_index": c.event_index,
            "ingested_at": c.ingest_ts,
            "kind": match c.kind { nc_core::graph::ChangeKind::Entity => "entity", nc_core::graph::ChangeKind::Relation => "relation" },
            "id": c.id,
            "valid_from": c.vt_from,
            "absent": c.absent,
        })).collect::<Vec<_>>(),
    })))
}

pub async fn stream_changes(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    ApiQuery(mut params): ApiQuery<ChangeParams>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use std::time::Duration;

    static CONNECTIONS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(128);
    if let Some(last) = headers.get("last-event-id") {
        params.cursor = Some(
            last.to_str()
                .map_err(|_| ApiError::bad_request("invalid Last-Event-ID"))?
                .to_owned(),
        );
        params.since = None;
    }
    resolve_change_cursor(&params)?;
    params.limit = Some(state.limit(params.limit).clamp(1, 512));
    let permit = CONNECTIONS
        .try_acquire()
        .map_err(|_| nc_core::NcError::Unavailable("change stream capacity reached".into()))?;
    let shutdown = state.subscribe_shutdown();
    let stream = futures_util::stream::unfold(
        (state, Some(params), permit),
        move |(state, params, permit)| {
            let mut shutdown = shutdown.clone();
            async move {
                let mut params = params?;
                while !state.is_shutting_down() {
                    let Json(page) = get_changes(State(state.clone()), ApiQuery(params.clone()))
                        .await
                        .ok()?;
                    let gap = page["gap"] == true;
                    if gap || page["count"] != 0 {
                        let next = page["next_cursor"].as_str()?.to_owned();
                        let event = if gap {
                            Event::default().event("gap")
                        } else {
                            Event::default().event("changes").id(&next)
                        }
                        .data(page.to_string());
                        params.cursor = Some(next);
                        params.since = None;
                        return Some((
                            Ok::<_, std::convert::Infallible>(event),
                            (state, (!gap).then_some(params), permit),
                        ));
                    }
                    tokio::select! {
                        _ = shutdown.changed() => return None,
                        _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                    }
                }
                None
            }
        },
    );
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

/// Resolves the canonical cursor from `cursor` / legacy `since`.
///
/// A permissive legacy alias keeps old links working: `since=8` still means
/// "after every event of commit 8". Supplying both with different positions is
/// a client error rather than a silent precedence choice.
fn resolve_change_cursor(p: &ChangeParams) -> Result<ChangeCursor, ApiError> {
    let parse = |token: &str| {
        ChangeCursor::parse(token).map_err(|err| ApiError::bad_request(err.to_string()))
    };
    let from_cursor = p.cursor.as_deref().map(parse).transpose()?;
    let from_since = p.since.as_deref().map(parse).transpose()?;
    match (from_cursor, from_since) {
        (Some(cursor), Some(since)) if cursor != since => Err(ApiError::bad_request(
            "cursor and since disagree; supply only cursor",
        )),
        (Some(cursor), _) => Ok(cursor),
        (None, Some(since)) => Ok(since),
        (None, None) => Ok(ChangeCursor::start()),
    }
}
