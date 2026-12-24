use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(
    paths(
        super::admin::health,
        super::admin::health_live,
        super::admin::health_ready,
        super::admin::stats,
        super::admin::capabilities,
        super::admin::list_jobs,
        super::admin::get_job,
        super::admin::run_job,
        super::ingest::post_entities,
        super::ingest::post_relations,
        super::ingest::post_metrics,
        super::query::get_as_of,
        super::query::get_during,
        super::query::get_diff,
        super::query::post_traverse,
        super::query::post_path,
        super::query::get_entity_history,
        super::query::get_relation_metrics,
        super::query::get_changes,
        super::analysis::list_apps,
        super::analysis::list_runs,
        super::analysis::seal_run,
        super::analysis::import_k6_prometheus,
        super::analysis::list_reports,
        super::analysis::create_report,
        super::analysis::get_report
    ),
    tags(
        (name = "Ingest", description = "Batch entity, relation and metric writes"),
        (name = "Graph", description = "Temporal graph snapshots and history"),
        (name = "Queries", description = "Temporal traversal and path queries"),
        (name = "Analysis", description = "Sealed load-test runs and comparison reports"),
        (name = "Operations", description = "Health, capabilities, metrics and job control")
    ),
    servers((url = "/", description = "Current NetChronicle server")),
    info(
        title = "NetChronicle API",
        version = env!("CARGO_PKG_VERSION"),
        description = "Temporal property graph API for infrastructure observability. Request and response bodies are typed component schemas (with required fields, enums and pagination metadata); every non-2xx JSON API response uses the shared ErrorEnvelope (the readiness probe's 503 is a full health payload). Path-level responses list handler statuses; cross-cutting middleware refusals (401/403/408/429 and 503 overloaded) use the same ErrorEnvelope and are described in docs/api.md rather than repeated per path. The document has no bearer securityScheme, so Swagger Try it out cannot attach NC_API_TOKEN. The OpenAPI document describes the same 26 JSON operations reported by GET /v1/capabilities; GET /metrics is the Prometheus text exposition outside OpenAPI."
    )
)]
pub(super) struct ApiDoc;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openapi_document_builds_with_typed_components() {
        let doc = ApiDoc::openapi();
        let spec = serde_json::to_value(doc).unwrap();
        let paths = spec["paths"].as_object().unwrap();
        let operations: usize = paths
            .values()
            .map(|item| item.as_object().unwrap().len())
            .sum();
        assert_eq!(operations, 26, "26 JSON operations must be documented");

        let schemas = spec["components"]["schemas"].as_object().unwrap();
        assert!(schemas.contains_key("ErrorEnvelope"));
        assert!(schemas.contains_key("AsOfResponse"));
        assert!(schemas.contains_key("StatsResponse"));
        assert!(schemas.contains_key("TraverseRequest"));
        assert!(schemas.contains_key("PathRequest"));
        assert_eq!(
            schemas["ErrorEnvelope"]["required"],
            serde_json::json!(["error"])
        );
        assert_eq!(
            schemas["ErrorEnvelope"]["properties"]["error"]["required"],
            serde_json::json!(["code", "message"])
        );
        assert_eq!(
            schemas["ErrorEnvelope"]["properties"]["error"]["properties"]["code"]["type"],
            "string"
        );
        assert_eq!(
            schemas["EntitiesRequest"]["required"],
            serde_json::json!(["entities"])
        );
        assert_eq!(
            schemas["Direction"]["enum"],
            serde_json::json!(["out", "in", "both"])
        );
        assert_eq!(
            spec["paths"]["/v1/relations/{id}/metrics"]["get"]["parameters"][0]["name"],
            "id"
        );
    }
}
