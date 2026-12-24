#!/usr/bin/env python3
"""HTTP smoke checks for the NetChronicle Console against a running stack.

Reads E2E_BASE_URL / E2E_BACKEND_URL from the environment (or --base / --backend)
and verifies that every console page renders against the seeded canonical
scenario, that the write and job flows work end-to-end through the frontend,
and that the theme cookie and error handling behave.

If NC_API_TOKEN is set, every request (including direct backend calls) carries
Authorization: Bearer <token>, and extra auth-mode checks assert that the
backend refuses unauthenticated requests with the unified 401 envelope while
the health probes stay public. The token is never printed.

Stdlib only. Exits non-zero on the first failure.
"""

import argparse
import html
import json
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

FAILURES = []
CHECKS = 0
AUTH_TOKEN = os.environ.get("NC_API_TOKEN", "").strip()


def request(base, path, method="GET", body=None, headers=None, include_auth=True):
    url = base.rstrip("/") + path
    data = None
    hdrs = {"accept": "text/html,application/json"}
    if include_auth and AUTH_TOKEN:
        hdrs["authorization"] = "Bearer " + AUTH_TOKEN
    if headers:
        hdrs.update(headers)
    if body is not None:
        if isinstance(body, (dict, list)):
            data = json.dumps(body).encode()
            hdrs.setdefault("content-type", "application/json")
        else:
            data = body.encode()
    req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    try:
        with urllib.request.urlopen(req, timeout=20) as resp:
            return resp.status, dict(resp.headers), resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as error:
        return error.code, dict(error.headers), error.read().decode("utf-8", "replace")


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def request_no_redirect(base, path, body=None, headers=None, include_auth=True):
    opener = urllib.request.build_opener(NoRedirect)
    url = base.rstrip("/") + path
    data = body.encode() if body is not None else None
    hdrs = {"accept": "text/html"}
    if include_auth and AUTH_TOKEN:
        hdrs["authorization"] = "Bearer " + AUTH_TOKEN
    if headers:
        hdrs.update(headers)
    if body is not None:
        hdrs.setdefault("content-type", "application/x-www-form-urlencoded")
    req = urllib.request.Request(url, data=data, headers=hdrs, method="POST")
    try:
        with opener.open(req, timeout=20) as resp:
            return resp.status, dict(resp.headers), resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as error:
        return error.code, dict(error.headers), error.read().decode("utf-8", "replace")


def text_of(body):
    """Tag-stripped, whitespace-collapsed text for prose assertions."""
    body = re.sub(r"<script.*?</script>|<style.*?</style>", " ", body, flags=re.S)
    body = re.sub(r"<[^>]+>", " ", body)
    return re.sub(r"\s+", " ", html.unescape(body))


def has(body, needle):
    return needle in body or needle in text_of(body)


def check(name, condition, detail=""):
    global CHECKS
    CHECKS += 1
    if condition:
        print(f"  ok   {name}")
    else:
        print(f"  FAIL {name}: {detail}")
        FAILURES.append(f"{name}: {detail}")


def page_check(base, path, needles, status=200, name=None):
    code, headers, body = request(base, path)
    label = name or f"GET {path}"
    check(f"{label} -> {status}", code == status, f"got {code}")
    check(f"{label} is HTML", headers.get("content-type", "").startswith("text/html"), headers.get("content-type", ""))
    for needle in needles:
        check(f"{label} contains {needle!r}", has(body, needle), f"body length {len(body)}")
    return body


def api_error_check(backend, path, method, body, headers, expected_status, expected_code, name):
    """Asserts one backend failure is a JSON envelope with the right status/code."""
    status, response_headers, text = request(
        backend, path, method=method, body=body, headers=headers
    )
    try:
        payload = json.loads(text)
    except Exception:
        payload = None
    error = payload.get("error", {}) if isinstance(payload, dict) else {}
    ok = (
        status == expected_status
        and response_headers.get("content-type", "").startswith("application/json")
        and error.get("code") == expected_code
        and isinstance(error.get("message"), str)
        and bool(error.get("message"))
    )
    check(
        name,
        ok,
        f"got status={status} content-type={response_headers.get('content-type')} body={text[:240]}",
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--base", default=os.environ.get("E2E_BASE_URL", "http://127.0.0.1:3099"))
    parser.add_argument("--backend", default=os.environ.get("E2E_BACKEND_URL", "http://127.0.0.1:18080"))
    args = parser.parse_args()
    base = args.base
    backend = args.backend
    print(f"smoke: frontend={base} backend={backend}")

    # 1. Every page renders meaningful content for the seeded scenario.
    page_check(base, "/", [
        "Operations overview", "Demo timeline shortcuts", "Before the failure",
        "While api-7d9 is gone", "After restart and failover", "Metric series",
        "Engine ok", "metrics.flush",
        "14 anchors · 70.0% full snapshots · 4 absent markers",
        "Liveness", "Readiness", "Storage check", "Shutting down",
        "snapshot absent", "WAL", "missing segments: none",
    ])
    page_check(base, "/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&metrics=1&mfrom=2024-01-15T10%3A30%3A00Z&mto=2024-01-15T10%3A40%3A00Z", [
        "Graph explorer", "AS OF 2024-01-15 10:32:30 UTC", "5 nodes · 6 edges",
        "graph-svg", "Nodes at this instant", "Relations at this instant", "rps.avg",
    ])
    page_check(base, "/graph?mode=during&from=2024-01-15T10%3A30%3A00Z&to=2024-01-15T10%3A40%3A00Z", [
        "DURING [2024-01-15 10:30:00 UTC", "5 nodes · 7 edges",
        "earliest positive-length overlapping version", "effective interval",
    ])
    page_check(base, "/graph?mode=during&from=2024-01-15T10%3A30%3A00Z&to=2024-01-15T10%3A40%3A00Z&tx=1", [
        "DURING [2024-01-15 10:30:00 UTC", "tx 1", "5 nodes · 0 edges",
        "resolved at belief tx 1",
    ], name="GET /graph during tx=1")
    page_check(base, "/graph?mode=diff&t1=2024-01-15T10%3A32%3A30Z&t2=2024-01-15T10%3A38%3A30Z", [
        "DIFF 2024-01-15 10:32:30 UTC", "2 nodes changed", "2 edges removed",
        "Node changes", "Relation changes", "Reverse diff",
    ])
    page_check(base, "/graph?mode=diff&t1=2024-01-15T10%3A32%3A30Z&t2=2024-01-15T10%3A38%3A30Z&tx=1", [
        "DIFF 2024-01-15 10:32:30 UTC", "tx 1", "No structural or property changes",
        "0 nodes changed",
    ], name="GET /graph diff tx=1")
    page_check(base, "/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&limit=0", [
        "Check the query fields", "limit must be at least 1",
    ], status=400, name="GET /graph invalid limit")
    page_check(base, "/graph?mode=as-of&t=2024-01-15T10%3A32%3A30Z&limit=3", [
        "rows 1–3 of 11", "more pages", "Next page", "cursor=3",
    ], name="GET /graph as-of page 1")
    page_check(base, "/graph?mode=diff&t1=2024-01-15T10%3A32%3A30Z&t2=2024-01-15T10%3A38%3A30Z&limit=2", [
        "rows 1–2 of 6", "more pages", "Next page",
    ], name="GET /graph diff page 1")
    page_check(base, "/graph?mode=as-of&t=not-a-time", [
        "cannot parse timestamp", "Retry",
    ], status=400, name="GET /graph invalid time")

    page_check(base, "/traverse?start=container%3Adocker%3A%2F%2Fapi-7d9&at=2024-01-15T10%3A34%3A00Z&wfrom=2024-01-15T10%3A30%3A00Z&wto=2024-01-15T10%3A35%3A00Z&max_depth=2&direction=out&rel_types=calls&metric=rps&agg=avg&op=%3E%3D&value=180", [
        "Traverse", "Metric predicate: rps avg >= 180", "2 nodes", "1 edges",
        "docker://api-7d9", "docker://cache-1", "Visited nodes", "Traversed edges",
    ], name="GET /traverse (scenario T2)")
    page_check(base, "/traverse?start=container%3Adocker%3A%2F%2Fapi-7d9&at=2024-01-15T10%3A34%3A00Z&max_depth=2&direction=out&limit=1", [
        "nodes 1–1 of 3", "more pages", "Next page", "Visited nodes",
    ], name="GET /traverse page 1")

    page_check(base, "/path?src=container%3Adocker%3A%2F%2Fapi-7d9&dst=container%3Adocker%3A%2F%2Fdb-1&at=2024-01-15T10%3A32%3A30Z&wfrom=2024-01-15T10%3A30%3A00Z&wto=2024-01-15T10%3A35%3A00Z&max_depth=8&direction=out&weight=metric&metric=latency_p99&agg=avg", [
        "Path finder", "8.675", "cache-1",
    ], name="GET /path (scenario P2)")

    page_check(base, "/path?src=container%3Adocker%3A%2F%2Fdb-1&dst=service%3Acheckout&at=2024-01-15T10%3A32%3A30Z", [
        "Path finder", "No route found", "no route found", "db-1",
    ], name="GET /path (live endpoints, no route)")
    page_check(base, "/path?src=container%3Adocker%3A%2F%2Fapi-7d9&dst=container%3Adocker%3A%2F%2Fdb-1&at=2024-01-15T10%3A36%3A00Z", [
        "not present at the requested time", "Retry",
    ], status=404, name="GET /path (absent endpoint at K12 -> 404)")

    page_check(base, "/path?src=container%3Adocker%3A%2F%2Fapi-7d9&dst=container%3Adocker%3A%2F%2Fdb-1&weight=metric&metric=latency_p99", [
        "Check the query fields", "weight = metric requires a non-empty window",
    ], status=400, name="GET /path metric without window")

    page_check(base, "/history?kind=container&key=docker%3A%2F%2Fapi-7d9&from=1705314600000000&to=1705315200000000", [
        "Entity history", "docker://api-7d9", "present", "absent", "restarted",
        "Zero-length versions are omitted",
    ], name="GET /history api-7d9")
    page_check(base, "/history?kind=container&key=docker%3A%2F%2Fapi-7d9&from=1705314600000000&to=1705315200000000&limit=1", [
        "3 versions", "versions 1–1 of 3", "more pages", "Next page",
    ], name="GET /history page 1")

    page_check(base, "/metrics?id=1&name=rps&from=1705314600000000&to=1705315200000000&names=rps%2Clatency_p99%2Cerror_count&src=container%3Adocker%3A%2F%2Fapi-7d9&dst=container%3Adocker%3A%2F%2Fdb-1&type=calls", [
        "Relation metrics", "avg", "215", "chart-svg", "Data table", "docker://api-7d9",
        "Time boundary", "no tx parameter",
    ], name="GET /metrics R1 rps")

    page_check(base, "/metrics?id=1&name=rps&from=1705314600000000&to=1705315200000000&step=60000000", [
        "Relation metrics", "step", "215", "10 rows",
    ], name="GET /metrics R1 rps step=60s")

    page_check(base, "/changes?cursor=0&limit=100", [
        "Change feed", "cursor 0", "next_cursor 8", "count 20", "entity", "relation", "20 event(s)",
    ], name="GET /changes")

    page_check(base, "/changes?cursor=0&limit=2", [
        "next_cursor 1.1", "count 2", "has_more", "More events are available",
    ], name="GET /changes page inside commit")

    page_check(base, "/analysis", [
        "Release comparison", "No load-test runs yet", "Import the first run",
    ], name="GET /analysis")

    page_check(base, "/jobs", [
        "Jobs & workers", "metrics.flush", "graph.checkpoint", "catalog.persist", "retention.gc",
        "Run now",
    ], name="GET /jobs")

    page_check(base, "/write", [
        "Write studio", "Seed canonical demo scenario", "POST /v1/entities", "json-editor",
        "docker://api-7d9",
    ], name="GET /write")

    api_needles = [
        "API reference", "Capabilities", "Swagger", "OpenAPI", "/v1/query/traverse",
        "Endpoint reference", "26 endpoints", "Single writer", "Metric windows",
        "DURING and history", "Change feed cursor and gaps", "Topology tx and metric time",
        "no tx parameter", "Query pagination and ordering", "Errors and validation",
        "Job endpoints", "Docs endpoints", "typed component schemas", "ErrorEnvelope",
        "Security and limits", "CORS is disabled", "NC_API_TOKEN", "Console credential",
        "Request body limit", "Request timeout", "Rate limit", "Max in flight",
        "Health probes", "Prometheus metrics", "GET /metrics",
        "/v1/health/live", "/v1/health/ready", "x-request-id", "Retry-After",
        "401 unauthorized", "403 cors_origin_denied", "408 request_timeout",
        "429 rate_limited", "503 unavailable or overloaded", "26 JSON endpoints",
        "Bearer authentication is enabled" if AUTH_TOKEN else "Bearer authentication is disabled",
    ]
    page_check(base, "/api", api_needles, name="GET /api")

    # Unified JSON error envelopes across extractor rejections and validation.
    json_header = {"content-type": "application/json", "accept": "application/json"}
    api_error_check(backend, "/v1/entities", "POST", "{", json_header, 400, "invalid_argument",
                    "extractor: malformed JSON -> 400 envelope")
    api_error_check(backend, "/v1/entities", "POST", '{"entities":"nope"}', json_header, 422, "invalid_body",
                    "extractor: wrong JSON shape -> 422 envelope")
    api_error_check(backend, "/v1/entities", "POST", '{"entities":[]}', {"accept": "application/json"},
                    415, "unsupported_media_type", "extractor: missing content-type -> 415 envelope")
    api_error_check(backend, "/v1/graph/diff", "GET", None, None, 400, "invalid_argument",
                    "extractor: missing query -> 400 envelope")
    api_error_check(backend, "/v1/relations/nope/metrics?name=rps&from=0&to=10", "GET", None, None,
                    400, "invalid_argument", "extractor: invalid path param -> 400 envelope")
    api_error_check(backend, "/v1/graph/as-of", "POST", "{}", json_header, 405, "method_not_allowed",
                    "router: wrong method -> 405 envelope")
    api_error_check(backend, "/v1/graph/as-of?metrics=true", "GET", None, None, 400, "invalid_argument",
                    "validation: metrics=true without window -> 400 envelope")
    api_error_check(backend, "/v1/entities/container/x/history?from=2000&to=1000", "GET", None, None,
                    400, "invalid_argument", "validation: inverted history window -> 400 envelope")

    page_check(base, "/does-not-exist", [
        "This page is not in the chronicle", "app-shell",
    ], status=404, name="GET unknown route")

    # 2. Static assets are hashed and served.
    code, headers, home = request(base, "/")
    for needle, ctype in [('<link rel="stylesheet" href="', "text/css"), ('<script src="', "text/javascript")]:
        start = home.find(needle) + len(needle)
        url = home[start:home.find('"', start)]
        code, hdrs, _ = request(base, url.replace(base, ""))
        check(f"asset {url} served", code == 200 and hdrs.get("content-type") == ctype, f"{code} {hdrs.get('content-type')}")
        check(f"asset {url} immutable", "immutable" in hdrs.get("cache-control", ""), hdrs.get("cache-control", ""))

    # 3. Theme POST sets a cookie and 303-redirects.
    code, headers, _ = request_no_redirect(base, "/theme", "theme=dark&return_to=%2Fgraph")
    check("POST /theme -> 303", code == 303, f"got {code}")
    check("POST /theme sets theme=dark cookie", "theme=dark" in headers.get("set-cookie", ""), headers.get("set-cookie", ""))
    check("POST /theme redirects back", headers.get("location") == "/graph", headers.get("location", ""))
    code, _, dark = request(base, "/", headers={"cookie": "theme=dark"})
    check("dark theme rendered from cookie", 'data-theme="dark"' in dark, "missing data-theme")

    # 4. Write studio: submit an entity batch, then verify it through the API.
    run_tag = "smoke-" + os.environ.get("NC_SMOKE_TAG", "1")
    payload = json.dumps({"entities": [{"kind": "container", "key": run_tag, "valid_from": "2024-01-15T11:00:00Z", "props": {"pod": "smoke", "namespace": "prod"}}]})
    form = urllib.parse.urlencode({"action": "entities", "tab": "entities", "payload": payload})
    code, headers, _ = request_no_redirect(base, "/write", form)
    check("POST /write entities -> 303", code == 303, f"got {code}: {headers}")
    location = headers.get("location", "")
    check("POST /write redirects with saved summary", "saved=entities" in location and "commit=" in location, location)
    code, _, done = request(base, location)
    check("write result flash rendered", code == 200 and "accepted" in done.lower(), f"{code}")
    code, _, body = request(backend, f"/v1/entities/container/{run_tag}/history?from=0&to=9999999999999999")
    check("written entity persisted in backend", code == 200 and run_tag in body, f"{code} {body[:200]}")

    # Invalid JSON is rejected with a styled 400 and the draft is preserved.
    bad = urllib.parse.urlencode({"action": "entities", "tab": "entities", "payload": "{not json"})
    code, _, body = request_no_redirect(base, "/write", bad)
    check("POST /write invalid JSON -> 400", code == 400, f"got {code}")
    check("invalid JSON error is rendered", "JSON" in body or "json" in body, body[:300])
    check("draft payload preserved on error", "{not json" in body, "draft missing")

    # 5. Jobs: run metrics.flush through the console and see the flash + run row.
    code, headers, _ = request_no_redirect(base, "/jobs", "job=metrics.flush")
    check("POST /jobs run -> 303", code == 303, f"got {code}")
    location = headers.get("location", "")
    check("POST /jobs redirects with run status", "ran=metrics.flush" in location, location)
    code, _, jobs_page = request(base, location)
    check("job run flash rendered", code == 200 and ("succeeded" in jobs_page or "queued" in jobs_page), f"{code}")

    # 6. Backend is healthy and seeded as expected.
    code, _, health = request(backend, "/v1/health")
    health_json = json.loads(health)
    check("backend health ok", code == 200 and health_json["status"] == "ok", health[:200])
    code, _, stats = request(backend, "/v1/stats")
    stats_json = json.loads(stats)
    check("backend has canonical topology", stats_json["graph"]["entities"] >= 5 and stats_json["graph"]["relations"] == 7, str(stats_json.get("graph")))
    check("backend serves metric series", stats_json["metrics"]["series"] >= 21, str(stats_json.get("metrics")))

    # 7. NC-021 health probes, security mode, Prometheus metrics and auth mode.
    code, headers, live_raw = request(backend, "/v1/health/live", include_auth=False)
    live = json.loads(live_raw) if code == 200 else {}
    check("GET /v1/health/live -> 200 (public)", code == 200, f"got {code}")
    check(
        "liveness payload has status/live/shutting_down/version/worker_id/started_at/uptime_seconds",
        live.get("status") == "ok"
        and live.get("live") is True
        and live.get("shutting_down") is False
        and all(k in live for k in ("version", "worker_id", "started_at", "uptime_seconds")),
        str(live)[:240],
    )
    check("x-request-id header on health response", bool(headers.get("x-request-id")),
          str(headers)[:200])

    code, _, ready_raw = request(backend, "/v1/health/ready", include_auth=False)
    ready = json.loads(ready_raw) if code == 200 else {}
    check("GET /v1/health/ready -> 200 (public)", code == 200, f"got {code}")
    check(
        "readiness payload is the full health payload with status ready",
        ready.get("status") == "ready"
        and ready.get("ready") is True
        and all(k in ready for k in ("storage", "security", "limits", "checks",
                                      "metadata_ok", "commit_seq", "warnings")),
        str(ready)[:240],
    )

    check(
        "health carries NC-021 liveness/readiness/storage/security/limits/checks fields",
        health_json.get("status") == "ok"
        and health_json.get("live") is True
        and health_json.get("ready") is True
        and health_json.get("storage_ok") is True
        and health_json.get("shutting_down") is False
        and isinstance(health_json.get("storage"), dict)
        and "issues" in health_json["storage"]
        and isinstance(health_json.get("security"), dict)
        and "bearer_token_required" in health_json["security"]
        and isinstance(health_json.get("limits"), dict)
        and "max_body_bytes" in health_json["limits"]
        and isinstance(health_json.get("checks"), dict)
        and health_json["checks"].get("liveness") is True,
        str(health_json)[:300],
    )
    check(
        "health reports the live auth mode",
        health_json.get("security", {}).get("bearer_token_required") is bool(AUTH_TOKEN),
        str(health_json.get("security"))[:200],
    )

    metrics_code, metrics_headers, metrics_body = request(backend, "/metrics", include_auth=False)
    if AUTH_TOKEN:
        check("/metrics without token -> 401 when auth is enabled", metrics_code == 401,
              f"got {metrics_code}")
        metrics_code, metrics_headers, metrics_body = request(backend, "/metrics")
        check("/metrics with bearer token -> 200", metrics_code == 200, f"got {metrics_code}")
    else:
        check("/metrics -> 200 (public by default)", metrics_code == 200, f"got {metrics_code}")
    check(
        "/metrics is Prometheus text",
        metrics_headers.get("content-type", "").startswith("text/plain")
        and "netchronicle_" in metrics_body,
        f"{metrics_headers.get('content-type')} {metrics_body[:120]}",
    )

    if AUTH_TOKEN:
        status, hdrs, text = request(backend, "/v1/stats", include_auth=False)
        try:
            payload = json.loads(text)
        except Exception:
            payload = {}
        error = payload.get("error", {}) if isinstance(payload, dict) else {}
        check(
            "direct backend /v1/stats without token -> 401 JSON envelope",
            status == 401
            and hdrs.get("content-type", "").startswith("application/json")
            and error.get("code") in ("unauthorized", "invalid_token")
            and bool(error.get("message")),
            f"got {status} {text[:240]}",
        )
        check(
            "401 response carries WWW-Authenticate: Bearer",
            "bearer" in hdrs.get("www-authenticate", "").lower(),
            str(hdrs.get("www-authenticate")),
        )
        status, _, _ = request(backend, "/v1/capabilities", include_auth=False)
        check("direct backend /v1/capabilities without token -> 401", status == 401,
              f"got {status}")
        status, _, _ = request(backend, "/v1/stats")
        check("direct backend /v1/stats with bearer token -> 200", status == 200,
              f"got {status}")
        for public_path in ("/v1/health", "/v1/health/live", "/v1/health/ready"):
            status, _, _ = request(backend, public_path, include_auth=False)
            check(f"{public_path} stays public with auth enabled", status == 200,
                  f"got {status}")
    else:
        status, _, _ = request(backend, "/v1/stats", include_auth=False)
        check("direct backend /v1/stats stays open without a token (default)", status == 200,
              f"got {status}")

    print(f"\n{CHECKS - len(FAILURES)}/{CHECKS} smoke checks passed")
    if FAILURES:
        print("FAILURES:")
        for failure in FAILURES:
            print(" -", failure)
        return 1
    print("SMOKE OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
