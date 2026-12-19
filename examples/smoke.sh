#!/usr/bin/env bash
# NetChronicle API smoke test (bash + Python 3 stdlib) - equivalent of smoke.ps1.
#
# Seeds examples/sweep.json into a fresh server, then asserts AS OF, DURING, DIFF,
# TRAVERSE (with and without a metric predicate), PATH and the ingest/stats counts.
# No browser, console or PowerShell is required.
#
# Usage:
#   BASE_URL=http://127.0.0.1:8080 examples/smoke.sh
#
# Environment:
#   BASE_URL         server base URL (default http://127.0.0.1:8080)
#   TIMEOUT_SECONDS  readiness wait for GET /v1/health (default 30)
#
# Requires: bash and python3 (3.8+). curl and jq are not needed.
set -euo pipefail

BASE_URL="${BASE_URL:-http://127.0.0.1:8080}"
TIMEOUT_SECONDS="${TIMEOUT_SECONDS:-30}"
BASE_URL="${BASE_URL%/}"

if ! command -v python3 >/dev/null 2>&1; then
  echo "FAIL: python3 is required by examples/smoke.sh" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

exec python3 - "$BASE_URL" "$TIMEOUT_SECONDS" "$SCRIPT_DIR/sweep.json" <<'PY'
"""NetChronicle API-only smoke test: seed one sweep, assert all five queries.

Equivalent to examples/smoke.ps1. Standard library only.
"""

import json
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

BASE = sys.argv[1].rstrip("/")
SWEEP_PATH = sys.argv[3]

try:
    TIMEOUT = float(sys.argv[2])
except ValueError:
    sys.exit("FAIL: TIMEOUT_SECONDS must be a number, got %r" % sys.argv[2])
if TIMEOUT <= 0:
    sys.exit("FAIL: TIMEOUT_SECONDS must be > 0, got %r" % sys.argv[2])

T0 = 1700000000000000
T1 = T0 + 90000000

checks = 0


class SmokeFailure(Exception):
    """An assertion or request failed; the message is the user-facing reason."""


def check(condition, label, hint=None):
    """Print PASS for one assertion, or raise a readable failure."""
    global checks
    if not condition:
        raise SmokeFailure(label if hint is None else "%s - %s" % (label, hint))
    checks += 1
    print("PASS %02d %s" % (checks, label))


def fail(message):
    raise SmokeFailure(message)


def section(title):
    print("\n-- %s --" % title)


def http(method, path, body=None):
    url = BASE + path
    headers = {"Accept": "application/json"}
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            payload = response.read()
    except urllib.error.HTTPError as error:
        detail = error.read().decode("utf-8", "replace").strip()
        fail("%s %s -> HTTP %s: %s" % (method, path, error.code, detail[:500] or error.reason))
    except urllib.error.URLError as error:
        fail("%s %s -> connection error: %s" % (method, path, error.reason))
    try:
        return json.loads(payload)
    except ValueError as error:
        fail("%s %s -> response is not JSON: %s" % (method, path, error))


def get(path):
    return http("GET", path)


def post(path, body):
    return http("POST", path, body)


def ids(items):
    return [item["id"] for item in items]


def wait_for_ready():
    print("waiting for %s/v1/health (up to %gs) ..." % (BASE, TIMEOUT))
    started = time.monotonic()
    last = "no response yet"
    while time.monotonic() - started < TIMEOUT:
        try:
            with urllib.request.urlopen(BASE + "/v1/health", timeout=2) as response:
                health = json.loads(response.read())
            if health.get("status") == "ok":
                print("server is ready after %.1fs" % (time.monotonic() - started))
                return health
            last = "status=%r" % (health.get("status"),)
        except Exception as error:  # refused, timeout, HTTP error, or bad JSON: keep polling
            last = "%s: %s" % (type(error).__name__, error)
        time.sleep(0.25)
    fail(
        "backend at %s did not become ready at /v1/health within %gs (%s). "
        "Start it on a fresh data directory first, e.g.: "
        "NC_RETENTION_DAYS=0 ./target/release/netchronicle serve "
        "--data-dir /tmp/nc-smoke-data --bind 127.0.0.1:8080 --no-workers"
        % (BASE, TIMEOUT, last)
    )


def main():
    print("NetChronicle API smoke test against %s" % BASE)

    section("sweep.json fixture")
    try:
        with open(SWEEP_PATH, "r", encoding="utf-8") as handle:
            sweep = json.load(handle)
    except OSError as error:
        fail("cannot read %s: %s" % (SWEEP_PATH, error))
    point_count = sum(
        len(values)
        for series in sweep.get("series", [])
        for values in series.get("metrics", {}).values()
    )
    check(
        len(sweep.get("entities", [])) == 4
        and len(sweep.get("relations", [])) == 4
        and len(sweep.get("series", [])) == 4,
        "sweep.json -> 4 entities, 4 relations, 4 metric series blocks",
    )
    check(point_count == 64, "sweep.json -> 64 metric points (4 relations x 4 metrics x 4 samples)")

    section("readiness")
    health = wait_for_ready()
    check(health.get("status") == "ok", 'GET /v1/health -> status == "ok"')

    section("fresh data directory")
    before = get("/v1/stats")
    fresh_hint = (
        "data directory is not fresh: start the server on a new empty --data-dir for "
        "each run (recommended: NC_RETENTION_DAYS=0); got entities=%s relations=%s "
        "versions=%s series=%s"
        % (
            before["graph"]["entities"],
            before["graph"]["relations"],
            before["graph"]["versions"],
            before["metrics"]["series"],
        )
    )
    check(before["graph"]["entities"] == 0, "GET /v1/stats (before ingest) -> graph.entities == 0", fresh_hint)
    check(before["graph"]["relations"] == 0, "GET /v1/stats (before ingest) -> graph.relations == 0", fresh_hint)
    check(before["graph"]["versions"] == 0, "GET /v1/stats (before ingest) -> graph.versions == 0", fresh_hint)
    check(before["metrics"]["series"] == 0, "GET /v1/stats (before ingest) -> metrics.series == 0", fresh_hint)

    section("ingest sweep.json (entities -> relations -> metrics)")

    entities = post("/v1/entities", {"entities": sweep["entities"]})
    check(entities.get("accepted") == 4, "POST /v1/entities -> accepted == 4")
    check(entities.get("commit_seq") == 1, "POST /v1/entities -> commit_seq == 1")
    check(entities.get("new_entities") == 4, "POST /v1/entities -> new_entities == 4")
    check(entities.get("entity_ids") == [1, 2, 3, 4], "POST /v1/entities -> entity_ids == [1,2,3,4]")

    relations = post("/v1/relations", {"relations": sweep["relations"]})
    check(relations.get("accepted") == 4, "POST /v1/relations -> accepted == 4")
    check(relations.get("commit_seq") == 2, "POST /v1/relations -> commit_seq == 2")
    check(relations.get("new_relations") == 4, "POST /v1/relations -> new_relations == 4")
    check(relations.get("relation_ids") == [1, 2, 3, 4], "POST /v1/relations -> relation_ids == [1,2,3,4]")

    metrics = post("/v1/metrics", {"series": sweep["series"]})
    check(metrics.get("accepted") == 64, "POST /v1/metrics -> accepted == 64")
    check(metrics.get("series_created") == 16, "POST /v1/metrics -> series_created == 16")
    check(metrics.get("series_touched") == 16, "POST /v1/metrics -> series_touched == 16")
    check(metrics.get("skipped_unknown_relations") == 0, "POST /v1/metrics -> skipped_unknown_relations == 0")

    section("stats after ingest")
    stats = get("/v1/stats")
    check(stats["graph"]["entities"] == 4, "GET /v1/stats -> graph.entities == 4")
    check(stats["graph"]["relations"] == 4, "GET /v1/stats -> graph.relations == 4")
    check(stats["graph"]["versions"] == 8, "GET /v1/stats -> graph.versions == 8")
    check(stats["graph"]["commit_seq"] == 2, "GET /v1/stats -> graph.commit_seq == 2 (metrics do not bump it)")
    check(stats["metrics"]["series"] == 16, "GET /v1/stats -> metrics.series == 16")

    section("metric window [t0,t1) -> avg(rps) per relation")
    # relation ids: 1 api-7d9->db-1, 2 api-7d9->cache-1, 3 api-8c1->db-1, 4 api-8c1->cache-1
    # The window is half-open, so the sample at t1 is excluded: each avg covers 3 points.
    expected_avg = [(1, 123.0), (2, 133.0), (3, 143.0), (4, 153.0)]
    sample_counts = []
    for rel_id, expected in expected_avg:
        query = urllib.parse.urlencode({"name": "rps", "from": T0, "to": T1})
        payload = get("/v1/relations/%d/metrics?%s" % (rel_id, query))
        actual = payload["summary"]["avg"]
        sample_counts.append(payload["summary"]["count"])
        check(
            actual == expected,
            "GET /v1/relations/%d/metrics rps -> avg == %.1f" % (rel_id, expected),
            "window [t0,t1) is half-open; got avg=%r" % (actual,),
        )
    check(sample_counts == [3, 3, 3, 3], "relation rps window [t0,t1) -> 3 samples per relation (t1 excluded)")

    section("AS OF t1")
    as_of = get("/v1/graph/as-of?" + urllib.parse.urlencode({"t": T1}))
    check(as_of["node_count"] == 4, "AS OF t1 -> node_count == 4")
    check(as_of["edge_count"] == 4, "AS OF t1 -> edge_count == 4")
    check(ids(as_of["nodes"]) == [1, 2, 3, 4], "AS OF t1 -> node ids == [1,2,3,4]")
    check(ids(as_of["edges"]) == [1, 2, 3, 4], "AS OF t1 -> edge ids == [1,2,3,4]")

    section("DURING [t0,t1)")
    during = get("/v1/graph/during?" + urllib.parse.urlencode({"from": T0, "to": T1}))
    check(during["node_count"] == 4, "DURING [t0,t1) -> node_count == 4")
    check(during["edge_count"] == 4, "DURING [t0,t1) -> edge_count == 4")
    check(ids(during["nodes"]) == [1, 2, 3, 4], "DURING [t0,t1) -> node ids == [1,2,3,4]")
    check(ids(during["edges"]) == [1, 2, 3, 4], "DURING [t0,t1) -> edge ids == [1,2,3,4]")

    section("DIFF t0 -> t1")
    diff = get("/v1/graph/diff?" + urllib.parse.urlencode({"t1": T0, "t2": T1}))
    summary = diff["summary"]
    zero_fields = (
        "nodes_added", "nodes_removed", "nodes_changed",
        "edges_added", "edges_removed", "edges_changed",
    )
    check(all(summary.get(name) == 0 for name in zero_fields), "DIFF t0 -> t1 -> summary is all zero")
    check(
        diff["total"] == 0 and ids(diff["nodes"]) == [] and ids(diff["edges"]) == [],
        "DIFF t0 -> t1 -> no node or edge deltas",
    )

    section("TRAVERSE from api-7d9 with rps avg >= 130, window [t0,t1)")
    traverse_body = {
        "start": [{"kind": "container", "key": "docker://api-7d9"}],
        "at": T1,
        "window": {"from": T0, "to": T1},
        "max_depth": 3,
        "metric": {"name": "rps", "agg": "avg", "op": ">=", "value": 130},
    }
    filtered = post("/v1/query/traverse", traverse_body)
    check(filtered["count"] == 2, "TRAVERSE metric -> count == 2")
    check(filtered["total"] == 2, "TRAVERSE metric -> total == 2")
    check(ids(filtered["nodes"]) == [1, 4], "TRAVERSE metric -> node ids == [1,4]")
    check(filtered["edges"] == [2], "TRAVERSE metric -> edges == [2] (api-7d9 -> cache-1 only)")
    check(filtered["examined"] == 2, "TRAVERSE metric -> examined == 2")
    check(filtered["truncated"] is False, "TRAVERSE metric -> truncated == false")
    reached = filtered["nodes"][1]
    check(
        reached["id"] == 4
        and reached["depth"] == 1
        and reached["via"] == 2
        and reached["path"] == [1, 4],
        "TRAVERSE metric -> cache-1 (id 4) reached via edge 2 at depth 1, path [1,4]",
    )

    section("TRAVERSE from api-7d9 without a metric filter")
    unfiltered_body = dict(traverse_body)
    del unfiltered_body["metric"]
    unfiltered = post("/v1/query/traverse", unfiltered_body)
    check(unfiltered["count"] == 3, "TRAVERSE unfiltered -> count == 3")
    check(unfiltered["total"] == 3, "TRAVERSE unfiltered -> total == 3")
    check(ids(unfiltered["nodes"]) == [1, 3, 4], "TRAVERSE unfiltered -> node ids == [1,3,4]")
    check(unfiltered["edges"] == [1, 2], "TRAVERSE unfiltered -> edges == [1,2]")
    check(unfiltered["examined"] == 2, "TRAVERSE unfiltered -> examined == 2")
    check(unfiltered["truncated"] is False, "TRAVERSE unfiltered -> truncated == false")

    section("PATH api-7d9 -> db-1 at t1")
    path = post(
        "/v1/query/path",
        {
            "src": {"kind": "container", "key": "docker://api-7d9"},
            "dst": {"kind": "container", "key": "docker://db-1"},
            "at": T1,
        },
    )
    check(path["found"] is True, "PATH api-7d9 -> db-1 -> found == true")
    check(path["hops"] == 1, "PATH api-7d9 -> db-1 -> hops == 1")
    check(path["cost"] == 1.0, "PATH api-7d9 -> db-1 -> cost == 1.0")
    check(path["nodes"] == [1, 3], "PATH api-7d9 -> db-1 -> nodes == [1,3]")
    check(path["edges"] == [1], "PATH api-7d9 -> db-1 -> edges == [1]")

    section("stats after queries")
    final_stats = get("/v1/stats")
    check(
        final_stats["graph"]["entities"] == 4
        and final_stats["graph"]["relations"] == 4
        and final_stats["graph"]["versions"] == 8
        and final_stats["graph"]["commit_seq"] == 2
        and final_stats["metrics"]["series"] == 16,
        "GET /v1/stats -> counts unchanged (entities 4, relations 4, versions 8, commit_seq 2, series 16)",
    )

    print("")
    print(
        "PASS %d/%d checks - sweep verified: 4 entities, 4 relations, 16 series, 64 metric points"
        % (checks, checks)
    )


if __name__ == "__main__":
    try:
        main()
    except SmokeFailure as error:
        print("", file=sys.stderr)
        print("FAIL after %d passed check(s): %s" % (checks, error), file=sys.stderr)
        sys.exit(1)
    except KeyboardInterrupt:
        print("FAIL: interrupted", file=sys.stderr)
        sys.exit(130)
PY
