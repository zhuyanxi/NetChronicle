//! Write endpoints: topology events and metric samples.
//!
//! These are the only endpoints a collector has to implement. Everything is
//! batched and idempotent by construction:
//!
//! * a vertex is addressed by (kind, key), never by a client generated id, so
//!   re-sending the same observation appends a version instead of duplicating
//!   an entity;
//! * a *recorded* version is immutable - correcting the past means appending a
//!   new version at the corrected valid time, which the engine places in the
//!   right position in the chain;
//! * the whole batch shares one commit sequence, so a snapshot taken anywhere
//!   sees either all of it or none of it.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use nc_core::graph::store::{EntityEvent, RelationEvent};
use nc_core::metrics::store::MetricSample;
use nc_core::model::{EntityRef, Props};
use serde_json::{json, Value};

use crate::api::dto::{
    EntitiesRequest, EntityEventDto, MetricsRequest, RelationEventDto, RelationsRequest,
};
use crate::api::error::ApiError;
use crate::api::extract::ApiJson;
use crate::api::schema::{EntitiesResponse, ErrorEnvelope, MetricsResponse, RelationsResponse};
use crate::state::AppState;

fn props_of(props: &Option<BTreeMap<String, nc_core::PropValue>>) -> Option<Props> {
    props
        .as_ref()
        .map(|p| p.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

fn is_delete(op: &Option<String>, has_props: bool) -> Result<bool, ApiError> {
    match op.as_deref() {
        Some("delete") => Ok(true),
        Some("upsert") | Some("put") | Some("create") => Ok(false),
        Some(other) => Err(ApiError::bad_request(format!(
            "unknown op '{other}', expected upsert or delete"
        ))),
        // No explicit op: a payload without properties means "it is gone".
        None => Ok(!has_props),
    }
}

fn to_entity_event(dto: &EntityEventDto, now: i64) -> Result<EntityEvent, ApiError> {
    if dto.kind.trim().is_empty() || dto.key.trim().is_empty() {
        return Err(ApiError::bad_request(
            "entity kind and key must be non-empty",
        ));
    }
    let vt_from = crate::api::dto::resolve_opt(&dto.valid_from, now)?;
    let vt_to = match &dto.valid_to {
        Some(s) => Some(s.resolve(now)?),
        None => None,
    };
    let delete = is_delete(&dto.op, dto.props.is_some())?;
    Ok(EntityEvent {
        entity: EntityRef::new(dto.kind.clone(), dto.key.clone()),
        vt_from,
        vt_to,
        props: if delete {
            None
        } else {
            Some(props_of(&dto.props).unwrap_or_default())
        },
        ingest_ts: crate::api::dto::resolve_opt(&dto.observed_at, now)?,
    })
}

fn to_relation_event(dto: &RelationEventDto, now: i64) -> Result<RelationEvent, ApiError> {
    if dto.rel_type.trim().is_empty() {
        return Err(ApiError::bad_request("relation type must be non-empty"));
    }
    if dto.src.kind.trim().is_empty() || dto.src.key.trim().is_empty() {
        return Err(ApiError::bad_request("relation src must have kind and key"));
    }
    if dto.dst.kind.trim().is_empty() || dto.dst.key.trim().is_empty() {
        return Err(ApiError::bad_request("relation dst must have kind and key"));
    }
    let vt_from = crate::api::dto::resolve_opt(&dto.valid_from, now)?;
    let vt_to = match &dto.valid_to {
        Some(s) => Some(s.resolve(now)?),
        None => None,
    };
    let delete = is_delete(&dto.op, dto.props.is_some())?;
    Ok(RelationEvent {
        src: dto.src.clone(),
        dst: dto.dst.clone(),
        rel_type: dto.rel_type.clone(),
        vt_from,
        vt_to,
        props: if delete {
            None
        } else {
            Some(props_of(&dto.props).unwrap_or_default())
        },
        ingest_ts: crate::api::dto::resolve_opt(&dto.observed_at, now)?,
        auto_create_entities: dto.auto_create_entities.unwrap_or(true),
    })
}

/// POST /v1/entities
#[utoipa::path(
    post,
    path = "/v1/entities",
    tag = "Ingest",
    summary = "Write entity versions",
    description = "Batch entity mutations under one commit sequence. Entity identity is (kind, key).",
    request_body(
        content = EntitiesRequest,
        content_type = "application/json",
        description = "Entity events to upsert or delete",
        example = json!({"entities":[{"kind":"container","key":"docker://api-7d9","valid_from":"2024-01-15T10:30:00Z","props":{"namespace":"prod","image":"registry/api:1.4.2"},"op":"upsert"}]})
    ),
    responses(
        (status = 200, description = "Batch committed; entities, versions and commit sequence", body = EntitiesResponse),
        (status = 400, description = "Invalid entity event, timestamp or enum value", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 413, description = "Request body exceeds max_body_bytes", body = ErrorEnvelope),
        (status = 415, description = "Content-Type is not application/json", body = ErrorEnvelope),
        (status = 422, description = "Syntactically valid JSON body with a wrong shape, wrong field types or a missing required field", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (WAL append or snapshot failure)", body = ErrorEnvelope)
    )
)]
pub async fn post_entities(
    State(st): State<Arc<AppState>>,
    ApiJson(req): ApiJson<EntitiesRequest>,
) -> Result<Json<Value>, ApiError> {
    if req.entities.is_empty() {
        return Err(ApiError::bad_request("entities must not be empty"));
    }
    let now = st.now_micros();
    let mut events = Vec::with_capacity(req.entities.len());
    for dto in &req.entities {
        events.push(to_entity_event(dto, now)?);
    }

    let db = st.db.clone();
    let result = tokio::task::spawn_blocking(move || db.ingest_graph(&events, &[]))
        .await
        .map_err(|e| ApiError::internal(format!("join error: {e}")))??;

    Ok(Json(json!({
        "commit_seq": result.commit_seq,
        "accepted": result.entity_ops,
        "new_entities": result.new_entities,
        "entity_ids": result.entity_ids,
    })))
}

/// POST /v1/relations
#[utoipa::path(
    post,
    path = "/v1/relations",
    tag = "Ingest",
    summary = "Write relation versions",
    description = "Batch relation mutations. Each relation is identified by (src, dst, type).",
    request_body(
        content = RelationsRequest,
        content_type = "application/json",
        description = "Relation events to upsert or delete",
        example = json!({"relations":[{"src":{"kind":"container","key":"docker://api-7d9"},"dst":{"kind":"container","key":"docker://db-1"},"type":"calls","valid_from":"2024-01-15T10:30:00Z","props":{"protocol":"TCP"},"auto_create_entities":true}]})
    ),
    responses(
        (status = 200, description = "Batch committed; relations, versions and commit sequence", body = RelationsResponse),
        (status = 400, description = "Invalid relation event, timestamp or enum value", body = ErrorEnvelope),
        (status = 404, description = "Endpoint entity not found and auto_create_entities=false", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 413, description = "Request body exceeds max_body_bytes", body = ErrorEnvelope),
        (status = 415, description = "Content-Type is not application/json", body = ErrorEnvelope),
        (status = 422, description = "Syntactically valid JSON body with a wrong shape, wrong field types or a missing required field", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (WAL append or snapshot failure)", body = ErrorEnvelope)
    )
)]
pub async fn post_relations(
    State(st): State<Arc<AppState>>,
    ApiJson(req): ApiJson<RelationsRequest>,
) -> Result<Json<Value>, ApiError> {
    if req.relations.is_empty() {
        return Err(ApiError::bad_request("relations must not be empty"));
    }
    let now = st.now_micros();
    let mut events = Vec::with_capacity(req.relations.len());
    for dto in &req.relations {
        events.push(to_relation_event(dto, now)?);
    }

    let db = st.db.clone();
    let result = tokio::task::spawn_blocking(move || db.ingest_graph(&[], &events))
        .await
        .map_err(|e| ApiError::internal(format!("join error: {e}")))??;

    Ok(Json(json!({
        "commit_seq": result.commit_seq,
        "accepted": result.relation_ops,
        "new_relations": result.new_relations,
        "relation_ids": result.relation_ids,
    })))
}

/// POST /v1/metrics
///
/// Accepts point form and columnar form in the same batch. Samples whose
/// relation is unknown are counted and reported rather than silently dropped,
/// because a client whose relation mapping drifted must be able to notice.
#[utoipa::path(
    post,
    path = "/v1/metrics",
    tag = "Ingest",
    summary = "Append relation metric samples",
    description = "Accepts point samples and columnar series. Values are numeric; unknown relations are reported in the response.",
    request_body(
        content = MetricsRequest,
        content_type = "application/json",
        description = "Point-form samples and/or columnar series",
        example = json!({"series":[{"src":{"kind":"container","key":"docker://api-7d9"},"dst":{"kind":"container","key":"docker://db-1"},"type":"calls","start":"2024-01-15T10:30:00Z","step_us":30000000,"metrics":{"rps":[120.5,118.2,131.0],"latency_p99":[8.2,7.9,9.4],"error_count":[0,0,1]}}]})
    ),
    responses(
        (status = 200, description = "Samples accepted; unknown relations are counted", body = MetricsResponse),
        (status = 400, description = "Invalid metric request, timestamp or empty samples/series", body = ErrorEnvelope),
        (status = 405, description = "Method not allowed for this route (Allow header lists allowed methods)", body = ErrorEnvelope),
        (status = 413, description = "Request body exceeds max_body_bytes", body = ErrorEnvelope),
        (status = 415, description = "Content-Type is not application/json", body = ErrorEnvelope),
        (status = 422, description = "Syntactically valid JSON body with a wrong shape, wrong field types or a missing required field", body = ErrorEnvelope),
        (status = 500, description = "Internal error", body = ErrorEnvelope),
        (status = 503, description = "Storage unavailable (metric segment or catalog failure)", body = ErrorEnvelope)
    )
)]
pub async fn post_metrics(
    State(st): State<Arc<AppState>>,
    ApiJson(req): ApiJson<MetricsRequest>,
) -> Result<Json<Value>, ApiError> {
    if req.samples.is_empty() && req.series.is_empty() {
        return Err(ApiError::bad_request(
            "provide at least one of samples[] or series[]",
        ));
    }
    let now = st.now_micros();

    // Resolve every relation reference in one pass.
    let mut keys: Vec<(EntityRef, EntityRef, String)> = Vec::new();
    for s in &req.samples {
        keys.push((s.src.clone(), s.dst.clone(), s.rel_type.clone()));
    }
    for s in &req.series {
        keys.push((s.src.clone(), s.dst.clone(), s.rel_type.clone()));
    }

    let resolved: Vec<Option<u64>> = {
        let graph = st.db.graph();
        graph
            .resolve_relations(&keys)
            .into_iter()
            .map(|r| r.map(|id| id.0))
            .collect()
    };

    let mut samples: Vec<MetricSample> = Vec::with_capacity(req.samples.len());
    let mut unknown: Vec<String> = Vec::new();
    let mut skipped = 0u64;

    for (i, s) in req.samples.iter().enumerate() {
        let Some(Some(rel_id)) = resolved.get(i).copied() else {
            skipped += 1;
            if unknown.len() < 5 {
                unknown.push(format!("{}->{}:{}", s.src, s.dst, s.rel_type));
            }
            continue;
        };
        let ts = s.ts.resolve(now)?;
        for (name, value) in &s.metrics {
            samples.push(MetricSample {
                owner: nc_core::metrics::store::Owner::Relation(nc_core::RelationId(rel_id)),
                metric: name.clone(),
                ts,
                value: *value,
            });
        }
    }

    let base = req.samples.len();
    for (j, s) in req.series.iter().enumerate() {
        let Some(Some(rel_id)) = resolved.get(base + j).copied() else {
            skipped += 1;
            if unknown.len() < 5 {
                unknown.push(format!("{}->{}:{}", s.src, s.dst, s.rel_type));
            }
            continue;
        };
        let start = s.start.resolve(now)?;
        let step = if s.step_us <= 0 {
            30_000_000
        } else {
            s.step_us
        };
        for (name, values) in &s.metrics {
            for (k, v) in values.iter().enumerate() {
                samples.push(MetricSample {
                    owner: nc_core::metrics::store::Owner::Relation(nc_core::RelationId(rel_id)),
                    metric: name.clone(),
                    ts: start + (k as i64) * step,
                    value: *v,
                });
            }
        }
    }

    let db = st.db.clone();
    let (accepted, metric_tx) = if samples.is_empty() {
        (nc_core::metrics::store::MetricIngestResult::default(), None)
    } else {
        tokio::task::spawn_blocking(move || db.ingest_metrics_durable(&samples))
            .await
            .map_err(|e| ApiError::internal(format!("join error: {e}")))??
    };

    Ok(Json(json!({
        "accepted": accepted.accepted,
        "metric_tx": metric_tx,
        "series_touched": accepted.series_touched,
        "series_created": accepted.series_created,
        "skipped_unknown_relations": skipped,
        "unknown_relation_examples": unknown,
    })))
}
