use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(
    paths(
        super::admin::health,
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
        super::query::get_changes
    ),
    tags(
        (name = "Ingest", description = "Batch entity, relation and metric writes"),
        (name = "Graph", description = "Temporal graph snapshots and history"),
        (name = "Queries", description = "Temporal traversal and path queries"),
        (name = "Operations", description = "Health, capabilities, metrics and job control")
    ),
    servers((url = "/", description = "Current NetChronicle server")),
    info(
        title = "NetChronicle API",
        version = env!("CARGO_PKG_VERSION"),
        description = "Temporal property graph API for infrastructure observability."
    )
)]
pub(super) struct ApiDoc;
