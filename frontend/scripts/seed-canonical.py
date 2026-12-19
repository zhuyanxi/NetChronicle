#!/usr/bin/env python3
"""Canonical NetChronicle frontend seed + verification.

Usage:
  python3 seed.py --base http://127.0.0.1:18080            # seed only
  python3 seed.py --base http://127.0.0.1:18080 --out ./seed-json
  python3 seed.py --base http://127.0.0.1:18080 --verify   # seed, then assert canonical results

Timeline (UTC): BASE = 2024-01-15T10:30:00Z = 1705314600000000 us; STEP = 30 s = 30000000 us.
Run against a FRESH data dir; use `NC_RETENTION_DAYS=0` (or no workers) because the
default 7-day retention.gc would delete 2024 metric segments.

If NC_API_TOKEN is set in the environment, every request (seed and verify) carries
Authorization: Bearer <token>; the token is never printed or logged.
"""
import argparse, json, os, pathlib, sys, urllib.request, urllib.error

BASE = 1705314600000000
STEP = 30_000_000
K = lambda k: BASE + k * STEP

C = lambda key: ("container", key)
S = lambda key: ("service", key)
API7_BASE = {"pod": "api-7d9f", "namespace": "prod", "node": "k8s-03", "image": "registry/api:1.4.2"}
API7_RESTARTED = dict(API7_BASE, restarted=True)
API8_BASE = {"pod": "api-8c1a", "namespace": "prod", "node": "k8s-04", "image": "registry/api:1.4.2", "phase": "Pending"}
API8_R1 = {"pod": "api-8c1a", "namespace": "prod", "node": "k8s-04", "image": "registry/api:1.4.2", "phase": "Running", "restarts": 1}
API8_R2 = {"pod": "api-8c1a", "namespace": "prod", "node": "k8s-04", "image": "registry/api:1.4.2", "phase": "Running", "restarts": 2}
DB1 = {"pod": "db-1", "namespace": "prod", "node": "k8s-07", "image": "registry/db:15.2", "role": "primary"}
CACHE1 = {"pod": "cache-1", "namespace": "prod", "node": "k8s-02", "image": "registry/cache:7.0", "role": "replica"}
CHECKOUT = {"namespace": "prod", "owner": "payments", "tier": "critical"}

def ent(key, valid_from, props, op=None):
    e = {"kind": "container" if key.startswith("docker://") else "service", "key": key,
         "valid_from": valid_from, "props": props, "observed_at": valid_from}
    if op: e["op"] = op
    return e

def rel(src, dst, typ, vt, props, observed_at=None):
    return {"src": {"kind": src[0], "key": src[1]}, "dst": {"kind": dst[0], "key": dst[1]},
            "type": typ, "valid_from": vt, "props": props,
            "observed_at": vt if observed_at is None else observed_at}

def batch(src, dst, typ, start_k, metrics):
    return {"src": {"kind": src[0], "key": src[1]}, "dst": {"kind": dst[0], "key": dst[1]},
            "type": typ, "start": K(start_k), "step_us": STEP, "metrics": metrics}

def payloads():
    r1 = {"rps": [120 + 10 * k for k in range(20)],
          "latency_p99": [25.0 + 0.5 * k for k in range(20)],
          "error_count": [0, 0, 1, 0, 2, 0, 1, 0, 0, 1, 3, 3, 5, 8, 6, 4, 3, 2, 1, 0]}
    r2 = {"rps": [160 + 10 * k for k in range(20)],
          "latency_p99": [6.0 + 0.1 * k for k in range(20)],
          "error_count": [0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 1, 2, 1, 0, 0, 0, 0, 0, 0, 0]}
    r3 = {"rps": [140 + 10 * k for k in range(20)],
          "latency_p99": [10.0 + 0.2 * k for k in range(20)],
          "error_count": [0, 0, 0, 1, 0, 0, 1, 0, 0, 0, 1, 1, 2, 1, 0, 0, 0, 0, 0, 0]}
    r4 = {"rps": [150 + 10 * k for k in range(20)],
          "latency_p99": [11.0 + 0.2 * k for k in range(20)],
          "error_count": [0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0]}
    r5 = {"rps": [40 + 2 * k for k in range(20)],
          "latency_p99": [3.0 + 0.1 * k for k in range(20)], "error_count": [0] * 20}
    r6 = {"rps": [90 + 5 * k for k in range(20)],
          "latency_p99": [2.0 + 0.05 * k for k in range(20)], "error_count": [0] * 20}
    r7 = {"rps": [50, 80, 110, 140], "latency_p99": [3.0, 3.5, 4.0, 4.5], "error_count": [0, 0, 0, 0]}
    return [
        ("01-entities", "/v1/entities", {"entities": [
            ent("docker://api-7d9", K(0), API7_BASE),
            ent("docker://api-8c1", K(0), API8_BASE),
            ent("docker://db-1", K(0), DB1),
            ent("docker://cache-1", K(0), CACHE1),
            ent("checkout", K(0), CHECKOUT)]}),
        ("02-relations", "/v1/relations", {"relations": [
            rel(C("docker://api-7d9"), C("docker://db-1"), "calls", K(0), {"protocol": "TCP", "port": 5432}),
            rel(C("docker://api-7d9"), C("docker://cache-1"), "calls", K(0), {"protocol": "TCP", "port": 6379}),
            rel(C("docker://api-8c1"), C("docker://db-1"), "calls", K(0), {"protocol": "TCP", "port": 5432}),
            rel(C("docker://api-8c1"), C("docker://cache-1"), "calls", K(0), {"protocol": "TCP", "port": 6379}),
            rel(S("checkout"), C("docker://api-7d9"), "routes_to", K(0), {"scheme": "http", "weight": 100}),
            rel(C("docker://cache-1"), C("docker://db-1"), "queries", K(0), {"protocol": "TCP", "port": 5432})]}),
        ("03-api8c1-restarts1", "/v1/entities", {"entities": [ent("docker://api-8c1", K(3), API8_R1)]}),
        ("04-api8c1-restarts2", "/v1/entities", {"entities": [ent("docker://api-8c1", K(6), API8_R2)]}),
        ("05-delete-api7d9", "/v1/entities", {"entities": [ent("docker://api-7d9", K(10), None, op="delete")]}),
        ("06-recreate-api7d9", "/v1/entities", {"entities": [ent("docker://api-7d9", K(14), API7_RESTARTED)]}),
        ("07-reopen-r1", "/v1/relations", {"relations": [
            rel(C("docker://api-7d9"), C("docker://db-1"), "calls", K(15), {"protocol": "TCP", "port": 5432, "gen": 2})]}),
        ("08-failover-r7", "/v1/relations", {"relations": [
            rel(S("checkout"), C("docker://api-8c1"), "routes_to", K(16), {"scheme": "http", "weight": 100, "failover": True})]}),
        ("09-metrics-base", "/v1/metrics", {"series": [
            batch(C("docker://api-7d9"), C("docker://db-1"), "calls", 0, r1),
            batch(C("docker://api-7d9"), C("docker://cache-1"), "calls", 0, r2),
            batch(C("docker://api-8c1"), C("docker://db-1"), "calls", 0, r3),
            batch(C("docker://api-8c1"), C("docker://cache-1"), "calls", 0, r4),
            batch(S("checkout"), C("docker://api-7d9"), "routes_to", 0, r5),
            batch(C("docker://cache-1"), C("docker://db-1"), "queries", 0, r6)]}),
        ("10-metrics-failover", "/v1/metrics", {"series": [
            batch(S("checkout"), C("docker://api-8c1"), "routes_to", 16, r7)]}),
    ]

EXPECTED_POST = [
    {"accepted": 5, "commit_seq": 1, "entity_ids": [1, 2, 3, 4, 5], "new_entities": 5},
    {"accepted": 6, "commit_seq": 2, "new_relations": 6, "relation_ids": [1, 2, 3, 4, 5, 6]},
    {"accepted": 1, "commit_seq": 3, "entity_ids": [2], "new_entities": 0},
    {"accepted": 1, "commit_seq": 4, "entity_ids": [2], "new_entities": 0},
    {"accepted": 1, "commit_seq": 5, "entity_ids": [1], "new_entities": 0},
    {"accepted": 1, "commit_seq": 6, "entity_ids": [1], "new_entities": 0},
    {"accepted": 1, "commit_seq": 7, "new_relations": 0, "relation_ids": [1]},
    {"accepted": 1, "commit_seq": 8, "new_relations": 1, "relation_ids": [7]},
    {"accepted": 360, "metric_tx": 1, "series_created": 18, "series_touched": 18, "skipped_unknown_relations": 0, "unknown_relation_examples": []},
    {"accepted": 12, "metric_tx": 2, "series_created": 3, "series_touched": 3, "skipped_unknown_relations": 0, "unknown_relation_examples": []},
]

def call(base, method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    headers = {"content-type": "application/json"} if data else {}
    token = os.environ.get("NC_API_TOKEN", "").strip()
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(base.rstrip("/") + path, data=data, method=method,
                                 headers=headers)
    try:
        with urllib.request.urlopen(req) as r:
            return r.status, json.loads(r.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read())

def check(cond, msg, got=None):
    if not cond:
        print(f"FAIL: {msg}" + (f" (got {json.dumps(got)})" if got is not None else ""))
        sys.exit(1)

def seed(base, out=None):
    ps = payloads()
    if out:
        d = pathlib.Path(out); d.mkdir(parents=True, exist_ok=True)
        for name, _, body in ps:
            (d / f"{name}.json").write_text(json.dumps(body, indent=2) + "\n")
    for (name, path, body), expected in zip(ps, EXPECTED_POST):
        status, resp = call(base, "POST", path, body)
        print(f"{name} -> {status} {json.dumps(resp, sort_keys=True)}")
        check(status == 200, f"{name} status {status}")
        check(resp == expected, f"{name} response mismatch", resp)

def verify(base):
    get = lambda p: call(base, "GET", p)[1]
    post = lambda p, b: call(base, "POST", p, b)[1]

    g = get(f"/v1/graph/as-of?t={K(18)}")
    check((g["node_count"], g["edge_count"]) == (5, 5), "as-of K18 counts", (g["node_count"], g["edge_count"]))
    check((g["total"], g["count"], g["has_more"], g["truncated"], g["cursor"], g["next_cursor"]) ==
          (10, 10, False, False, "0", None), "as-of pagination metadata", g)
    check(sorted(e["id"] for e in g["edges"]) == [1, 3, 4, 6, 7], "as-of K18 edge ids")
    check([n for n in g["nodes"] if n["id"] == 1][0]["props"]["restarted"] is True, "api-7d9 restarted prop")
    gp = get(f"/v1/graph/as-of?t={K(18)}&limit=3")
    check(([n["id"] for n in gp["nodes"]], [e["id"] for e in gp["edges"]],
           gp["has_more"], gp["next_cursor"], gp["count"], gp["total"]) ==
          ([1, 2, 3], [], True, "3", 3, 10), "as-of page inside nodes", gp)
    gp2 = get(f"/v1/graph/as-of?t={K(18)}&limit=3&cursor=3")
    check(([n["id"] for n in gp2["nodes"]], [e["id"] for e in gp2["edges"]],
           gp2["has_more"], gp2["next_cursor"]) == ([4, 5], [1], True, "6"), "as-of page 2", gp2)

    g = get(f"/v1/graph/as-of?t={K(10)}")
    check((g["node_count"], g["edge_count"]) == (4, 3), "as-of deletion instant", (g["node_count"], g["edge_count"]))

    g = get(f"/v1/graph/as-of?t={K(18)}&tx=2")
    check((g["node_count"], g["edge_count"]) == (5, 6), "as-of K18 tx=2", (g["node_count"], g["edge_count"]))
    check([n for n in g["nodes"] if n["id"] == 2][0]["props"]["phase"] == "Pending", "tx=2 api-8c1 Pending")

    d = get(f"/v1/graph/during?from={K(11)}&to={K(13)}")
    check((d["node_count"], d["edge_count"]) == (4, 3), "during outage", (d["node_count"], d["edge_count"]))
    d = get(f"/v1/graph/during?from={K(0)}&to={K(20)}")
    check((d["node_count"], d["edge_count"]) == (5, 7), "during full span", (d["node_count"], d["edge_count"]))
    a8 = [n for n in d["nodes"] if n["id"] == 2][0]
    check(a8["props"]["phase"] == "Pending" and a8["valid_from"] == K(0), "during earliest-overlap quirk", a8)

    df = get(f"/v1/graph/diff?t1={K(5)}&t2={K(17)}")
    check(df["summary"] == {"nodes_added": 0, "nodes_removed": 0, "nodes_changed": 2,
                            "edges_added": 1, "edges_removed": 2, "edges_changed": 1}, "diff summary", df["summary"])

    h = get(f"/v1/entities/container/docker%3A%2F%2Fapi-7d9/history?from={K(0)}&to={K(20)}")
    check(h["version_count"] == 3, "history api-7d9 count", h["version_count"])
    check([(v["present"], v["valid_from"], v["valid_to"], v["ingested_at"]) for v in h["versions"]] ==
          [(True, K(0), K(10), K(0)), (False, K(10), K(14), K(10)), (True, K(14), None, K(14))],
          "history api-7d9 timeline", h["versions"])

    m = get(f"/v1/relations/1/metrics?name=rps&from={K(0)}&to={K(20)}")
    check(m["summary"] == {"avg": 215.0, "count": 20, "max": 310.0, "min": 120.0,
                           "p50": 210.0, "p99": 310.0, "sum": 4300.0}, "R1 rps summary", m["summary"])
    ms = get(f"/v1/relations/1/metrics?name=rps&from={K(0)}&to={K(20)}&step=60000000")
    check(ms["series"]["resolution"] == "step" and len(ms["series"]["points"]) == 10, "R1 rps step series")
    m7 = get(f"/v1/relations/7/metrics?name=rps&from={K(16)}&to={K(20)}")
    check(m7["summary"] == {"avg": 95.0, "count": 4, "max": 140.0, "min": 50.0,
                            "p50": 80.0, "p99": 140.0, "sum": 380.0}, "R7 rps summary", m7["summary"])

    am = get(f"/v1/graph/as-of?t={K(18)}&metrics=true&from={K(16)}&to={K(20)}")
    e1 = [e for e in am["edges"] if e["id"] == 1][0]["metrics"]
    check(e1 == {"error_count.avg": 1.5, "error_count.max": 3.0, "error_count.p99": 3.0,
                 "latency_p99.avg": 33.75, "latency_p99.max": 34.5, "latency_p99.p99": 34.5,
                 "rps.avg": 295.0, "rps.max": 310.0, "rps.p99": 310.0}, "as-of metrics R1", e1)

    t = post("/v1/query/traverse", {"start": [{"kind": "container", "key": "docker://api-7d9"}],
                                    "at": K(8), "max_depth": 2})
    check((len(t["nodes"]), sorted(t["edges"]), t["examined"]) == (3, [1, 2], 3), "traverse T1", t)
    t = post("/v1/query/traverse", {"start": [{"kind": "container", "key": "docker://api-7d9"}],
                                    "at": K(8), "window": {"from": K(0), "to": K(10)}, "max_depth": 2,
                                    "metric": {"name": "rps", "agg": "avg", "op": ">=", "value": 180}})
    check(([n["id"] for n in t["nodes"]], t["edges"]) == ([1, 4], [2]), "traverse T2 metric", t)
    t = post("/v1/query/traverse", {"start": [{"kind": "container", "key": "docker://api-7d9"}],
                                    "at": K(12), "max_depth": 2})
    status, t = call(base, "POST", "/v1/query/traverse",
                     {"start": [{"kind": "container", "key": "docker://api-7d9"}],
                      "at": K(12), "max_depth": 2})
    check(status == 404 and t.get("error", {}).get("code") == "not_found" and
          "not present at the requested time" in t.get("error", {}).get("message", ""),
          "traverse dead start -> 404", t)

    p = post("/v1/query/path", {"src": {"kind": "container", "key": "docker://api-7d9"},
                                "dst": {"kind": "container", "key": "docker://db-1"}, "at": K(5)})
    check((p["found"], p["hops"], p["cost"], p["nodes"], p["edges"]) == (True, 1, 1.0, [1, 3], [1]), "path hops", p)
    p = post("/v1/query/path", {"src": {"kind": "container", "key": "docker://api-7d9"},
                                "dst": {"kind": "container", "key": "docker://db-1"}, "at": K(5),
                                "window": {"from": K(0), "to": K(10)}, "weight": "metric",
                                "metric": "latency_p99", "agg": "avg"})
    check((p["found"], p["hops"], p["cost"], p["nodes"], p["edges"]) == (True, 2, 8.675, [1, 4, 3], [2, 6]), "path metric", p)
    p = post("/v1/query/path", {"src": {"kind": "container", "key": "docker://api-7d9"},
                                "dst": {"kind": "container", "key": "docker://db-1"}, "at": K(12)})
    status, p = call(base, "POST", "/v1/query/path",
                     {"src": {"kind": "container", "key": "docker://api-7d9"},
                      "dst": {"kind": "container", "key": "docker://db-1"}, "at": K(12)})
    check(status == 404 and p.get("error", {}).get("code") == "not_found", "path dead -> 404", p)

    c = get("/v1/changes?since=0")
    check((c["count"], c["next_cursor"], c["has_more"], c["gap"]) == (20, "8", False, False),
          "changes page", (c["count"], c["next_cursor"], c["has_more"], c["gap"]))
    check(c["cursor"] == "0" and c["oldest_cursor"] == "0", "changes cursors", c)
    check(len([x for x in c["changes"] if x["commit_seq"] == 5]) == 4, "changes commit 5 cascade")
    c5 = [x for x in c["changes"] if x["commit_seq"] == 5]
    check([(x["kind"], x["id"], x["absent"]) for x in c5] ==
          [("entity", 1, True), ("relation", 1, True), ("relation", 2, True), ("relation", 5, True)],
          "changes commit 5 events", c5)

    st = get("/v1/stats")
    check((st["graph"]["entities"], st["graph"]["relations"], st["graph"]["versions"], st["graph"]["commit_seq"]) ==
          (5, 7, 20, 8), "stats graph", st["graph"])
    check((st["metrics"]["series"], st["metrics"]["points_ingested_since_start"]) == (21, 372), "stats metrics", st["metrics"])
    hh = get("/v1/health")
    check(hh["status"] == "ok" and hh["commit_seq"] == 8 and hh["metadata_ok"] is True and hh["metrics_ok"] is True,
          "health", {k: hh[k] for k in ("status", "commit_seq", "metadata_ok", "metrics_ok")})
    print("ALL CANONICAL ASSERTIONS PASSED")

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:18080")
    ap.add_argument("--out")
    ap.add_argument("--verify", action="store_true")
    a = ap.parse_args()
    seed(a.base, a.out)
    if a.verify:
        verify(a.base)

if __name__ == "__main__":
    main()
