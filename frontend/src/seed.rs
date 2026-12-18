//! The canonical demo scenario written through the public HTTP API.
//!
//! The payloads in `seed/` are the deterministic fixture documented in
//! [`docs/frontend-api-inventory.md`] (§5): five entities (four `docker://`
//! containers plus the `checkout` service), seven relations across `calls`,
//! `routes_to` and `queries`, an api-7d9 failure and restart, a reopened edge,
//! a failover route, and 21 metric series (372 points) over twenty 30-second
//! windows.
//!
//! Timeline relative to `K(0) = 2024-01-15T10:30:00Z`:
//!
//! | instant | event |
//! |---------|-------|
//! | K(0)  | 5 entities, 6 relations, metrics begin |
//! | K(3)  | api-8c1 reports `phase: Running, restarts: 1` |
//! | K(6)  | api-8c1 reports `restarts: 2` |
//! | K(8)  | traverse instant with metric predicate |
//! | K(10) | api-7d9 deleted; R1, R2 and R5 close in the same commit |
//! | K(12) | while api-7d9 is gone: 4 nodes, 3 edges |
//! | K(14) | api-7d9 recreated with `restarted: true` |
//! | K(15) | R1 reopened (`gen: 2`) |
//! | K(16) | failover route R7 `checkout -> api-8c1` |
//! | K(18) | after restart + failover: 5 nodes, 5 edges |
//! | K(20) | metric window ends |

use serde_json::Value;

use crate::client::ApiClient;
use crate::client::models::{Edge, MetricsWriteResponse, Node};
use crate::util::time::{DEMO_BASE_US, DEMO_STEP_US, demo_time};

/// Steps (30-second windows) after the base where the topology is intact.
pub const DEMO_BEFORE_FAILURE_STEPS: i64 = 5;
/// Traverse instant used by the canonical query T2.
pub const DEMO_TRAVERSE_AT_STEPS: i64 = 8;
/// `api-7d9` is deleted at this instant.
pub const DEMO_DELETE_STEPS: i64 = 10;
/// A representative instant while `api-7d9` is absent.
pub const DEMO_AFTER_DELETE_STEPS: i64 = 12;
/// `api-7d9` is recreated here.
pub const DEMO_RECREATE_STEPS: i64 = 14;
/// The direct `calls` edge reopens here with `gen: 2`.
pub const DEMO_REOPEN_STEPS: i64 = 15;
/// The failover route `checkout -> api-8c1` appears here.
pub const DEMO_FAILOVER_STEPS: i64 = 16;
/// A representative instant after restart, reopen and failover.
pub const DEMO_AFTER_RESTART_STEPS: i64 = 18;
/// Number of 30-second metric windows in the scenario.
pub const DEMO_WINDOW_STEPS: i64 = 20;

/// Entity keys of the scenario (containers first, then the service).
pub const DEMO_CONTAINER_KEYS: [&str; 4] = [
    "docker://api-7d9",
    "docker://api-8c1",
    "docker://db-1",
    "docker://cache-1",
];
pub const DEMO_SERVICE_KEY: &str = "checkout";

/// The relation id of `api-7d9 -> db-1` (`calls`) on a fresh data directory.
pub const DEMO_PRIMARY_EDGE_ID: u64 = 1;

// Payloads are checked in as JSON so the scenario matches the audit fixture
// byte-for-byte and can be replayed with `scripts/seed-canonical.py`.
const P01_ENTITIES: &str = include_str!("../seed/01-entities.json");
const P02_RELATIONS: &str = include_str!("../seed/02-relations.json");
const P03_RESTARTS1: &str = include_str!("../seed/03-api8c1-restarts1.json");
const P04_RESTARTS2: &str = include_str!("../seed/04-api8c1-restarts2.json");
const P05_DELETE: &str = include_str!("../seed/05-delete-api7d9.json");
const P06_RECREATE: &str = include_str!("../seed/06-recreate-api7d9.json");
const P07_REOPEN: &str = include_str!("../seed/07-reopen-r1.json");
const P08_FAILOVER: &str = include_str!("../seed/08-failover-checkout-api8c1.json");
const P09_METRICS_BASE: &str = include_str!("../seed/09-metrics-base.json");
const P10_METRICS_FAILOVER: &str = include_str!("../seed/10-metrics-failover.json");

fn payload(source: &str) -> Value {
    serde_json::from_str(source).expect("embedded seed payload is valid JSON")
}

/// Summary of the writes performed by [`seed_demo`].
#[derive(Debug, Clone)]
pub struct SeedReport {
    pub entities_commit: u64,
    pub relations_commit: u64,
    pub restarts1_commit: u64,
    pub restarts2_commit: u64,
    pub delete_commit: u64,
    pub recreate_commit: u64,
    pub reopen_commit: u64,
    pub failover_commit: u64,
    pub metrics_base: MetricsWriteResponse,
    pub metrics_failover: MetricsWriteResponse,
}

impl SeedReport {
    pub fn metrics_accepted(&self) -> u64 {
        self.metrics_base.accepted + self.metrics_failover.accepted
    }

    pub fn skipped_unknown_relations(&self) -> u64 {
        self.metrics_base.skipped_unknown_relations
            + self.metrics_failover.skipped_unknown_relations
    }

    /// Human-readable one-line summary used in the write studio flash.
    pub fn summary(&self) -> String {
        format!(
            "8 graph commits (entities {}→{}, relations {}→{}, delete {}, recreate {}, reopen {}, failover {}); metrics accepted: {} points across {} series",
            self.entities_commit,
            self.reopen_commit,
            self.relations_commit,
            self.failover_commit,
            self.delete_commit,
            self.recreate_commit,
            self.reopen_commit,
            self.failover_commit,
            self.metrics_accepted(),
            self.metrics_base.series_touched + self.metrics_failover.series_touched,
        )
    }
}

/// Writes the whole canonical scenario through the public HTTP API, in order.
///
/// Each graph batch commits once; deterministic IDs and commit sequences only
/// hold on a fresh data directory (re-running appends versions).
pub async fn seed_demo(api: &ApiClient) -> Result<SeedReport, crate::client::ApiError> {
    let entities = api.post_entities(&payload(P01_ENTITIES)).await?;
    let relations = api.post_relations(&payload(P02_RELATIONS)).await?;
    let restarts1 = api.post_entities(&payload(P03_RESTARTS1)).await?;
    let restarts2 = api.post_entities(&payload(P04_RESTARTS2)).await?;
    let delete = api.post_entities(&payload(P05_DELETE)).await?;
    let recreate = api.post_entities(&payload(P06_RECREATE)).await?;
    let reopen = api.post_relations(&payload(P07_REOPEN)).await?;
    let failover = api.post_relations(&payload(P08_FAILOVER)).await?;
    let metrics_base = api.post_metrics(&payload(P09_METRICS_BASE)).await?;
    let metrics_failover = api.post_metrics(&payload(P10_METRICS_FAILOVER)).await?;
    Ok(SeedReport {
        entities_commit: entities.commit_seq,
        relations_commit: relations.commit_seq,
        restarts1_commit: restarts1.commit_seq,
        restarts2_commit: restarts2.commit_seq,
        delete_commit: delete.commit_seq,
        recreate_commit: recreate.commit_seq,
        reopen_commit: reopen.commit_seq,
        failover_commit: failover.commit_seq,
        metrics_base,
        metrics_failover,
    })
}

/// True when a graph snapshot contains the scenario's entities (used to show
/// timeline shortcuts on the overview, whether the data came from the seed
/// button, the audit fixture, or a test).
pub fn looks_like_demo(nodes: &[Node]) -> bool {
    let has = |kind: &str, key: &str| {
        nodes
            .iter()
            .any(|node| node.kind == kind && node.key == key)
    };
    DEMO_CONTAINER_KEYS.iter().all(|key| has("container", key)) && has("service", DEMO_SERVICE_KEY)
}

/// Finds the relation id for `api-7d9 -> db-1` in a snapshot, if present.
pub fn demo_edge_id(nodes: &[Node], edges: &[Edge]) -> Option<u64> {
    let api = nodes.iter().find(|n| n.key == "docker://api-7d9")?.id;
    let db = nodes.iter().find(|n| n.key == "docker://db-1")?.id;
    edges
        .iter()
        .find(|e| e.src == api && e.dst == db && e.rel_type == "calls")
        .map(|e| e.id)
}

/// One shortcut into the scenario timeline, shown on the overview.
#[derive(Debug, Clone)]
pub struct ScenarioLink {
    pub title: String,
    pub detail: String,
    pub href: String,
}

fn enc(value: &str) -> String {
    crate::client::encode_segment(value)
}

fn qt(us: i64) -> String {
    enc(&crate::util::time::format_rfc3339(us))
}

fn k(steps: i64) -> String {
    qt(demo_time(steps))
}

/// Builds the scenario shortcut links. `edge_id` is the relation id of
/// `api-7d9 -> db-1`; the metrics shortcut is omitted when unknown.
pub fn scenario_links(edge_id: Option<u64>) -> Vec<ScenarioLink> {
    let api7 = enc("container:docker://api-7d9");
    let db = enc("container:docker://db-1");
    let checkout = enc("service:checkout");
    let k0 = k(0);
    let k20 = k(DEMO_WINDOW_STEPS);

    let mut links = vec![
        ScenarioLink {
            title: "Before the failure".into(),
            detail: "K(5) · 5 nodes · 6 edges".into(),
            href: format!("/graph?mode=as-of&t={}", k(DEMO_BEFORE_FAILURE_STEPS)),
        },
        ScenarioLink {
            title: "While api-7d9 is gone".into(),
            detail: "K(12) · 4 nodes · 3 edges".into(),
            href: format!("/graph?mode=as-of&t={}", k(DEMO_AFTER_DELETE_STEPS)),
        },
        ScenarioLink {
            title: "After restart and failover".into(),
            detail: "K(18) · 5 nodes · 5 edges".into(),
            href: format!("/graph?mode=as-of&t={}", k(DEMO_AFTER_RESTART_STEPS)),
        },
        ScenarioLink {
            title: "Diff the two states".into(),
            detail: "K(5) → K(17) · edges +1/−2/~1".into(),
            href: format!(
                "/graph?mode=diff&t1={}&t2={}",
                k(DEMO_BEFORE_FAILURE_STEPS),
                k(17)
            ),
        },
        ScenarioLink {
            title: "Traverse with rps ≥ 180".into(),
            detail: "api-7d9 at K(8) · follows only cache-1".into(),
            href: format!(
                "/traverse?start={api7}&at={}&wfrom={k0}&wto={}&max_depth=2&direction=out&rel_types=calls&metric=rps&agg=avg&op=%3E%3D&value=180",
                k(DEMO_TRAVERSE_AT_STEPS),
                k(DEMO_DELETE_STEPS)
            ),
        },
        ScenarioLink {
            title: "Metric-weighted path".into(),
            detail: "api-7d9 → db-1 via cache-1 · cost 8.675".into(),
            href: format!(
                "/path?src={api7}&dst={db}&at={}&wfrom={k0}&wto={}&max_depth=8&direction=out&rel_types=calls&weight=metric&metric=latency_p99&agg=avg",
                k(DEMO_BEFORE_FAILURE_STEPS),
                k(DEMO_DELETE_STEPS)
            ),
        },
        ScenarioLink {
            title: "Failover route".into(),
            detail: "checkout → db-1 at K(17) via api-8c1".into(),
            href: format!(
                "/path?src={checkout}&dst={db}&at={}&max_depth=8&direction=out&weight=hops",
                k(17)
            ),
        },
        ScenarioLink {
            title: "api-7d9 version history".into(),
            detail: "present → absent → restarted".into(),
            href: format!(
                "/history?kind=container&key={}&from={k0}&to={k20}",
                enc("docker://api-7d9")
            ),
        },
    ];
    if let Some(edge_id) = edge_id {
        links.push(ScenarioLink {
            title: "rps on api-7d9 → db-1".into(),
            detail: "20 points · 30 s cadence".into(),
            href: format!(
                "/metrics?id={edge_id}&name=rps&from={k0}&to={k20}&names=rps%2Clatency_p99%2Cerror_count&src={api7}&dst={db}&type=calls"
            ),
        });
    }
    links.push(ScenarioLink {
        title: "Feed after the seed".into(),
        detail: "20 change events across 8 commits".into(),
        href: "/changes?cursor=0&limit=100".into(),
    });
    links
}

/// Renders the scenario's base as an RFC 3339 string (for tests and docs).
pub fn base_rfc3339() -> String {
    crate::util::time::format_rfc3339(DEMO_BASE_US)
}

/// One scenario step in microseconds.
pub fn step_micros() -> i64 {
    DEMO_STEP_US
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_payloads_parse_and_match_the_timeline() {
        let entities = payload(P01_ENTITIES);
        assert_eq!(entities["entities"].as_array().unwrap().len(), 5);
        assert_eq!(entities["entities"][0]["valid_from"], DEMO_BASE_US);
        assert_eq!(entities["entities"][4]["kind"], "service");

        let relations = payload(P02_RELATIONS);
        assert_eq!(relations["relations"].as_array().unwrap().len(), 6);

        let delete = payload(P05_DELETE);
        assert_eq!(delete["entities"][0]["op"], "delete");
        assert_eq!(
            delete["entities"][0]["valid_from"],
            demo_time(DEMO_DELETE_STEPS)
        );

        let reopen = payload(P07_REOPEN);
        assert_eq!(
            reopen["relations"][0]["valid_from"],
            demo_time(DEMO_REOPEN_STEPS)
        );
        assert_eq!(reopen["relations"][0]["props"]["gen"], 2);

        let failover = payload(P08_FAILOVER);
        assert_eq!(failover["relations"][0]["type"], "routes_to");

        let metrics_base = payload(P09_METRICS_BASE);
        let series = metrics_base["series"].as_array().unwrap();
        assert_eq!(series.len(), 6);
        for entry in series {
            assert_eq!(entry["step_us"], DEMO_STEP_US);
            for name in ["rps", "latency_p99", "error_count"] {
                assert_eq!(entry["metrics"][name].as_array().unwrap().len(), 20);
            }
        }
        let r1 = &series[0]["metrics"]["rps"];
        assert_eq!(r1[0], 120);
        assert_eq!(r1[19], 310);

        let failover_metrics = payload(P10_METRICS_FAILOVER);
        let series = failover_metrics["series"].as_array().unwrap();
        assert_eq!(series.len(), 1);
        assert_eq!(series[0]["start"], demo_time(DEMO_FAILOVER_STEPS));
        assert_eq!(series[0]["metrics"]["rps"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn scenario_timeline_is_consistent() {
        assert_eq!(base_rfc3339(), "2024-01-15T10:30:00Z");
        assert_eq!(demo_time(DEMO_BEFORE_FAILURE_STEPS), 1_705_314_750_000_000);
        assert_eq!(demo_time(DEMO_DELETE_STEPS), 1_705_314_900_000_000);
        assert_eq!(demo_time(DEMO_AFTER_RESTART_STEPS), 1_705_315_140_000_000);
        assert_eq!(demo_time(DEMO_WINDOW_STEPS), 1_705_315_200_000_000);
        assert_eq!(step_micros(), 30_000_000);
    }

    #[test]
    fn scenario_links_cover_every_query_surface() {
        let links = scenario_links(Some(DEMO_PRIMARY_EDGE_ID));
        for needle in [
            "/graph?mode=as-of",
            "/graph?mode=diff",
            "/traverse?",
            "/path?",
            "/history?",
            "/metrics?",
            "/changes?",
        ] {
            assert!(
                links.iter().any(|link| link.href.starts_with(needle)),
                "missing scenario link for {needle}"
            );
        }
        // Keys and timestamps must be percent-encoded in URLs.
        let traverse = links
            .iter()
            .find(|link| link.href.starts_with("/traverse?"))
            .unwrap();
        assert!(traverse.href.contains("docker%3A%2F%2Fapi-7d9"));
        assert!(traverse.href.contains("2024-01-15T10%3A34%3A00Z"));
        assert!(!traverse.href.contains("+"));
    }
}
