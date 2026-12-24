//! Synthetic k6 and Prometheus exports with percentiles known by construction.
#![allow(dead_code)]

use nc_analysis::import::import;
use nc_analysis::input::RunInput;
use nc_analysis::model::Run;
use nc_analysis::normalize::normalize;
use nc_analysis::store::{SealedRun, Store};
use serde_json::{json, Value};

const START: i64 = 1_766_000_000;
const WINDOW_SECS: i64 = 600;
const SCRAPE_SECS: i64 = 15;

/// Cumulative requests per 100 000 for the bounds in [`BOUNDS`].
pub type Shape = [f64; 7];
pub const BOUNDS: [&str; 7] = ["0.005", "0.01", "0.025", "0.05", "0.1", "0.25", "+Inf"];

pub const P99_12MS: Shape = [
    60_000.0, 98_900.0, 99_650.0, 100_000.0, 100_000.0, 100_000.0, 100_000.0,
];
pub const P99_39MS: Shape = [
    40_000.0, 80_000.0, 98_160.0, 99_660.0, 100_000.0, 100_000.0, 100_000.0,
];
pub const P99_45MS: Shape = [
    30_000.0, 70_000.0, 95_000.0, 100_000.0, 100_000.0, 100_000.0, 100_000.0,
];
pub const P99_85MS: Shape = [
    20_000.0, 50_000.0, 80_000.0, 97_600.0, 99_600.0, 100_000.0, 100_000.0,
];

#[derive(Clone)]
pub struct Call {
    pub client: &'static str,
    pub server: &'static str,
    pub connection: &'static str,
    pub requests: f64,
    pub error_ratio: f64,
    pub shape: Shape,
}

pub fn call(
    client: &'static str,
    server: &'static str,
    connection: &'static str,
    requests: f64,
    error_ratio: f64,
    shape: Shape,
) -> Call {
    Call {
        client,
        server,
        connection,
        requests,
        error_ratio,
        shape,
    }
}

#[derive(Clone)]
pub struct Scenario {
    pub manifest: Value,
    pub k6: Value,
    pub calls: Vec<Call>,
}

fn series(name: &str, call: &Call, le: Option<&str>, total: f64) -> Value {
    let mut metric = json!({
        "__name__": name,
        "client": call.client,
        "server": call.server,
        "connection_type": call.connection,
        "instance": "metrics-generator-0",
    });
    if let Some(le) = le {
        metric["le"] = json!(le);
    }
    let steps = WINDOW_SECS / SCRAPE_SECS;
    let values: Vec<Value> = (0..=steps)
        .map(|step| {
            let value = total * step as f64 / steps as f64;
            json!([START + step * SCRAPE_SECS, value.to_string()])
        })
        .collect();
    json!({ "metric": metric, "values": values })
}

impl Scenario {
    pub fn prometheus(&self) -> Value {
        let mut result = Vec::new();
        for call in &self.calls {
            result.push(series(
                "traces_service_graph_request_total",
                call,
                None,
                call.requests,
            ));
            if call.error_ratio > 0.0 {
                result.push(series(
                    "traces_service_graph_request_failed_total",
                    call,
                    None,
                    call.requests * call.error_ratio,
                ));
            }
            for (le, share) in BOUNDS.iter().zip(call.shape) {
                result.push(series(
                    "traces_service_graph_request_server_seconds_bucket",
                    call,
                    Some(le),
                    call.requests * share / 100_000.0,
                ));
            }
        }
        json!({ "status": "success", "data": { "resultType": "matrix", "result": result } })
    }

    pub fn files(&self) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let bytes = |value: &Value| serde_json::to_vec_pretty(value).unwrap();
        (
            bytes(&self.manifest),
            bytes(&self.k6),
            bytes(&self.prometheus()),
        )
    }

    pub fn input(&self) -> RunInput {
        let (manifest, k6, prometheus) = self.files();
        import(&manifest, &k6, &[prometheus]).unwrap()
    }

    pub fn run(&self) -> Run {
        normalize(self.input()).unwrap()
    }

    pub fn seal(&self, store: &Store) -> SealedRun {
        let run = self.run();
        store.seal(&run).unwrap();
        let header = &run.header;
        store
            .load_run(
                &header.workspace,
                &header.app,
                &header.run_id,
                header.revision,
            )
            .unwrap()
    }
}

fn scenario(run_id: &str, version: &str, k6: Value, calls: Vec<Call>) -> Scenario {
    let mut services: Vec<String> = calls
        .iter()
        .flat_map(|call| [call.client, call.server])
        .map(|name| format!("shop/{name}"))
        .collect();
    services.sort();
    services.dedup();
    let measured = 1.0;
    Scenario {
        manifest: json!({
            "schema": "netchronicle.k6-prometheus/v1",
            "header": {
                "workspace": "demo",
                "app": "shop",
                "run_id": run_id,
                "version": version,
                "scenario": { "id": "checkout-peak", "config_digest": "sha256:synthetic-script" },
                "environment": {
                    "app_version": version,
                    "k8s_nodes": "12x c6.4xlarge",
                    "mysql": "8.0.40",
                },
                "experiment_variables": ["app_version"],
                "load": {
                    "target_ccu": 100_000,
                    "actual_ccu": 100_000,
                    "request_mix": { "browse": 0.7, "checkout": 0.3 },
                },
                "window": {
                    "from_us": START * 1_000_000,
                    "to_us": (START + WINDOW_SECS) * 1_000_000,
                },
                "coverage": { "metrics": measured },
            },
            "default_namespace": "shop",
            "entry_service": "shop/web",
            "expected_services": services,
            "k6": { "reference": "synthetic k6 summary", "steady_state": "whole_run" },
            "prometheus": {
                "reference": "synthetic service graph export",
                "sampling_ratio": 1.0,
                "missing_failures_mean_zero": true,
            },
        }),
        k6,
        calls,
    }
}

pub fn k6_summary(p99_ms: f64, error_rate: f64, requests: u64) -> Value {
    json!({ "metrics": {
        "http_req_duration": { "avg": p99_ms / 4.0, "p(95)": p99_ms / 2.0, "p(99)": p99_ms },
        "http_req_failed": { "passes": 0, "fails": requests, "value": error_rate },
        "http_reqs": { "count": requests, "rate": requests as f64 / 600.0 },
    }})
}

/// Version 1.8.0: API P99 45 ms, DB P99 12 ms, 0.05% errors.
pub fn baseline() -> Scenario {
    scenario(
        "load-1.8.0",
        "1.8.0",
        k6_summary(60.0, 0.0005, 1_200_000),
        vec![
            call("web", "api", "", 1_200_000.0, 0.0005, P99_45MS),
            call("api", "mysql", "database", 2_400_000.0, 0.0, P99_12MS),
            call("api", "cache", "", 1_200_000.0, 0.0, P99_12MS),
            call("orders", "mysql", "database", 300_000.0, 0.0, P99_12MS),
            call("admin", "orders", "", 30_000.0, 0.0, P99_12MS),
            call("orders", "legacy-tax", "", 60_000.0, 0.0, P99_12MS),
        ],
    )
}

/// Version 1.9.0: API P99 85 ms, DB P99 39 ms, 0.42% errors, two new calls
/// and one removed.
pub fn candidate() -> Scenario {
    scenario(
        "load-1.9.0",
        "1.9.0",
        k6_summary(110.0, 0.0042, 1_200_000),
        vec![
            call("web", "api", "", 1_200_000.0, 0.0042, P99_85MS),
            call("api", "mysql", "database", 2_400_000.0, 0.0, P99_39MS),
            call("api", "cache", "", 1_200_000.0, 0.0, P99_12MS),
            call("orders", "mysql", "database", 300_000.0, 0.0, P99_39MS),
            call("admin", "orders", "", 30_000.0, 0.0, P99_12MS),
            call("api", "recommend", "", 1_200_000.0, 0.0, P99_45MS),
            call("recommend", "mysql", "database", 1_800_000.0, 0.0, P99_39MS),
        ],
    )
}
