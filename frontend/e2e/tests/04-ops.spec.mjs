// Change feed, write studio, jobs and API reference against the real backend.
import { test, expect } from "@playwright/test";

const K0 = "2024-01-15T10:30:00Z";
const K20 = "2024-01-15T10:40:00Z";
const q = (params) => new URLSearchParams(params).toString();
const backend = process.env.E2E_BACKEND_URL || "http://127.0.0.1:18080";

test.describe("change feed", () => {
  test("canonical feed shows 20 events, cursor paging and the metrics caveat", async ({ page }) => {
    const response = await page.goto(`/changes?${q({ cursor: "0", limit: "100" })}`);
    expect(response.status()).toBe(200);
    await expect(page.locator("h1")).toHaveText("Change feed");
    await expect(page.locator(".badge").filter({ hasText: "cursor 0" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "next_cursor 8" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "count 20" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "latest commit_seq 8" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "20 event(s)" })).toBeVisible();
    await expect(page.locator(".feed-item")).toHaveCount(20);
    await expect(page.locator(".alert-info")).toContainText("Metrics are not in the change feed");
    await expect(page.locator(".live-bar")).toContainText("Manual snapshot");

    // Commit #5 closes api-7d9 and its incident edges in the same batch.
    const commit5 = page.locator(".feed-item").filter({ hasText: "valid_from 2024-01-15 10:35:00 UTC" });
    await expect(commit5).toHaveCount(4);
    await expect(commit5.first()).toContainText("absent");

    // Load newer advances the cursor to the end and shows the honest empty state.
    await page.getByRole("link", { name: "Load newer" }).click();
    await expect(page).toHaveURL(/cursor=8/);
    await expect(page.locator(".feed-empty")).toContainText("No changes after cursor 8");
    await expect(page.locator(".badge").filter({ hasText: "count 0" })).toBeVisible();

    // Jump to latest uses health.commit_seq as the cursor.
    await page.goto(`/changes?${q({ cursor: "0", limit: "100" })}`);
    await page.getByRole("link", { name: "Jump to latest" }).click();
    await expect(page).toHaveURL(/cursor=8/);
    await expect(page.locator(".feed-empty")).toContainText("No changes after cursor 8");
  });

  test("cursor pages inside a commit without dropping siblings", async ({ page }) => {
    await page.goto(`/changes?${q({ cursor: "0", limit: "2" })}`);
    await expect(page.locator(".badge").filter({ hasText: "count 2" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "next_cursor 1.1" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "has_more" })).toBeVisible();
    await expect(page.locator(".alert-info").filter({ hasText: "More events are available" })).toContainText(
      "next_cursor 1.1 continues from exactly the next event",
    );
    await expect(page.locator(".alert-warn")).toHaveCount(0);
    await expect(page.locator(".feed-item")).toHaveCount(2);

    // Pages of 2 walk across commit boundaries without dropping siblings:
    // (1,0-1) → (1,2-3) → (1,4)+(2,0) → (2,1-2).
    await page.getByRole("link", { name: "Load next page" }).click();
    await expect(page).toHaveURL(/cursor=1\.1/);
    await expect(page.locator(".badge").filter({ hasText: "next_cursor 1.3" })).toBeVisible();
    await expect(page.locator(".feed-item")).toHaveCount(2);
    await page.getByRole("link", { name: "Load next page" }).click();
    await expect(page).toHaveURL(/cursor=1\.3/);
    await expect(page.locator(".badge").filter({ hasText: "next_cursor 2.0" })).toBeVisible();
    await expect(page.locator(".feed-item")).toHaveCount(2);
    await expect(page.locator(".feed-item")).toContainText(["event 4", "event 0"]);
    await page.getByRole("link", { name: "Load next page" }).click();
    await expect(page).toHaveURL(/cursor=2\.0/);
    await expect(page.locator(".badge").filter({ hasText: "next_cursor 2.2" })).toBeVisible();
    await expect(page.locator(".feed-item")).toHaveCount(2);
    await expect(page.locator(".alert-warn")).toHaveCount(0);
    await expect(page.locator("main")).not.toContainText("NC-011");

    // With limit=1 the final event of commit 1 normalizes next_cursor to the
    // commit boundary "1"; the next page then starts at commit 2.
    await page.goto(`/changes?${q({ cursor: "1.3", limit: "1" })}`);
    await expect(page.locator(".badge").filter({ hasText: "next_cursor 1" })).toBeVisible();
    await expect(page.locator(".feed-item")).toHaveCount(1);
    await page.getByRole("link", { name: "Load next page" }).click();
    await expect(page).toHaveURL(/cursor=1&/);
    await expect(page.locator(".badge").filter({ hasText: "next_cursor 2.0" })).toBeVisible();
    await expect(page.locator(".feed-item")).toHaveCount(1);
  });

  test("entity and relation events link to AS OF snapshots and relation metrics", async ({ page }) => {
    await page.goto(`/changes?${q({ cursor: "0", limit: "100" })}`);
    const firstEntity = page.locator(".feed-item").first();
    await expect(firstEntity).toContainText("entity");
    await expect(firstEntity.getByRole("link", { name: "AS OF valid_from" })).toHaveAttribute(
      "href",
      `/graph?mode=as-of&t=${encodeURIComponent(K0)}`,
    );
    const firstRelation = page.locator(".feed-item").filter({ hasText: "id 1" }).filter({ hasText: "relation" }).first();
    await expect(firstRelation.getByRole("link", { name: "Metrics #1" })).toHaveAttribute("href", /\/metrics\?id=1/);
    await firstRelation.getByRole("link", { name: "Metrics #1" }).click();
    await expect(page.locator("h1")).toHaveText("Relation metrics");
    await expect(page).toHaveURL(/\/metrics\?id=1/);
  });

  test("follow mode is URL state with a clear stop control", async ({ page }) => {
    await page.goto(`/changes?${q({ cursor: "0", limit: "100" })}`);
    await page.getByRole("link", { name: "Follow mode" }).click();
    await expect(page).toHaveURL(/follow=1/);
    await expect(page).toHaveURL(/cursor=8/);
    await expect(page.locator(".live-bar")).toContainText("Follow cursor active");
    await expect(page.locator(".form-note").filter({ hasText: "automatic background polling" })).toContainText("automatic background polling is not enabled in this build");
    await page.getByRole("link", { name: "Stop following" }).click();
    await expect(page).not.toHaveURL(/follow=1/);
    await expect(page.locator(".live-bar")).toContainText("Manual snapshot");
  });
});

test.describe("write studio", () => {
  test("renders tabs, sample payload and write semantics", async ({ page }) => {
    const response = await page.goto("/write");
    expect(response.status()).toBe(200);
    await expect(page.locator("h1")).toHaveText("Write studio");
    await expect(page.locator(".tab")).toHaveCount(3);
    const editor = page.locator("#write-payload");
    await expect(editor).toBeVisible();
    await expect(editor).toHaveValue(/docker:\/\/api-7d9/);
    await expect(page.locator("main")).toContainText("POST /v1/entities");
    await expect(page.locator("main")).toContainText("Graph writes are not idempotent");
    await expect(page.locator("main")).toContainText("Metrics ACK is buffered, not durable");
    await expect(page.getByRole("button", { name: "Send entities batch" })).toBeVisible();

    // Sample payload disclosure + copy button.
    await page.locator("details.sample-details summary").click();
    await expect(page.locator("details.sample-details .code-block pre")).toBeVisible();
    await expect(page.locator("details.sample-details .copy-button")).toBeVisible();

    // Tabs switch the form and endpoint without a page reload.
    await page.getByRole("link", { name: /Relations/ }).click();
    await expect(page.locator("h1")).toHaveText("Write studio");
    await expect(page.locator("#write-payload")).toHaveValue(/"relations"/);
    await expect(page.getByRole("button", { name: "Send relations batch" })).toBeVisible();

    await page.getByRole("link", { name: /Metrics/ }).click();
    await expect(page.locator("#write-payload")).toHaveValue(/"series"/);
    await expect(page.getByRole("button", { name: "Send metrics batch" })).toBeVisible();
  });

  test("invalid JSON returns 400 and keeps the draft", async ({ page }) => {
    await page.goto("/write");
    await page.locator("#write-payload").fill("{not json");
    const [response] = await Promise.all([
      page.waitForResponse((res) => res.url().endsWith("/write") && res.request().method() === "POST"),
      page.getByRole("button", { name: "Send entities batch" }).click(),
    ]);
    expect(response.status()).toBe(400);
    await expect(page.locator(".alert-error")).toContainText("Invalid JSON payload");
    await expect(page.locator(".alert-error")).toContainText("Nothing was sent to the backend");
    await expect(page.locator("#write-payload")).toHaveValue("{not json");
  });

  test("entity batch commits, shows a flash, and is visible in overview + backend", async ({ page, request }) => {
    await page.goto("/write");
    const payload = JSON.stringify({
      entities: [
        {
          kind: "container",
          key: "e2e-entity-1",
          valid_from: "2024-01-15T11:00:00Z",
          props: { pod: "e2e", namespace: "prod" },
          observed_at: "2024-01-15T11:00:00Z",
        },
      ],
    });
    await page.locator("#write-payload").fill(payload);
    await page.getByRole("button", { name: "Send entities batch" }).click();
    await expect(page).toHaveURL(/saved=entities/);
    await expect(page).toHaveURL(/commit=9/);
    const alert = page.locator(".alert-ok");
    await expect(alert).toContainText("Entities batch accepted");
    await expect(alert).toContainText("commit_seq 9");
    await expect(alert).toContainText("accepted 1");
    await expect(alert).toContainText("new_entities 1");

    const history = await request.get(`${backend}/v1/entities/container/e2e-entity-1/history?from=0&to=9999999999999999`);
    expect(history.status()).toBe(200);
    expect(await history.text()).toContain("e2e-entity-1");

    // Overview reflects the new entity and the change feed gained a commit.
    await page.goto("/");
    await expect(page.locator(".stat-card").filter({ hasText: "Entities" })).toContainText("6");
    await page.goto(`/changes?${q({ cursor: "0", limit: "100" })}`);
    await expect(page.locator(".badge").filter({ hasText: "count 21" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "next_cursor 9" })).toBeVisible();
  });

  test("relation and metrics batches write through and appear in the API", async ({ page, request }) => {
    // Relation write: cache-1 -> api-8c1 queries.
    await page.goto("/write?tab=relations");
    const relation = JSON.stringify({
      relations: [
        {
          src: { kind: "container", key: "docker://cache-1" },
          dst: { kind: "container", key: "docker://api-8c1" },
          type: "queries",
          valid_from: "2024-01-15T11:00:00Z",
          props: { protocol: "TCP" },
          observed_at: "2024-01-15T11:00:00Z",
        },
      ],
    });
    await page.locator("#write-payload").fill(relation);
    await page.getByRole("button", { name: "Send relations batch" }).click();
    await expect(page).toHaveURL(/saved=relations/);
    await expect(page.locator(".alert-ok")).toContainText("Relations batch accepted");
    await expect(page.locator(".alert-ok")).toContainText("commit_seq 10");
    await expect(page.locator(".alert-ok")).toContainText("new_relations 1");

    const asOf = await request.get(`${backend}/v1/graph/as-of?t=2024-01-15T11%3A00%3A00Z`);
    expect(asOf.status()).toBe(200);
    const graph = await asOf.json();
    expect(graph.edges.some((edge) => edge.type === "queries")).toBe(true);

    // Metrics write: a single columnar sample on edge #1 at 11:00:00.
    await page.goto("/write?tab=metrics");
    const metrics = JSON.stringify({
      series: [
        {
          src: { kind: "container", key: "docker://api-7d9" },
          dst: { kind: "container", key: "docker://db-1" },
          type: "calls",
          start: "2024-01-15T11:00:00Z",
          step_us: 30000000,
          metrics: { rps: [999], latency_p99: [9.5], error_count: [1] },
        },
      ],
    });
    await page.locator("#write-payload").fill(metrics);
    await page.getByRole("button", { name: "Send metrics batch" }).click();
    await expect(page).toHaveURL(/saved=metrics/);
    await expect(page.locator(".alert-ok")).toContainText("Metrics batch accepted (buffered)");
    await expect(page.locator(".alert-ok")).toContainText("accepted 3 point values");
    await expect(page.locator(".alert-ok")).toContainText("skipped_unknown_relations 0");

    // The buffered sample is immediately readable through the metrics endpoint.
    await page.goto(
      `/metrics?${q({ id: "1", name: "rps", from: "2024-01-15T11:00:00Z", to: "2024-01-15T11:00:30Z" })}`,
    );
    await expect(page.locator("main")).toContainText("999");
    await expect(page.getByRole("region", { name: "Data table" }).locator("tbody tr")).toHaveCount(1);
  });

  test("the seed action re-runs the canonical scenario and reports success", async ({ page, request }) => {
    await page.goto("/write");
    await page.getByRole("button", { name: "Seed canonical demo scenario" }).click();
    await expect(page).toHaveURL(/seeded=1/);
    await expect(page.locator(".alert-ok")).toContainText("Demo scenario written");
    // Seeding appends eight more graph commits on top of prior writes.
    const health = await (await request.get(`${backend}/v1/health`)).json();
    expect(health.commit_seq).toBeGreaterThanOrEqual(17);
  });
});

test.describe("jobs and workers", () => {
  test("lists four scheduled jobs and runs metrics.flush via Run now", async ({ page }) => {
    const response = await page.goto("/jobs");
    expect(response.status()).toBe(200);
    await expect(page.locator("h1")).toHaveText("Jobs & workers");
    await expect(page.locator(".job-card")).toHaveCount(4);
    for (const name of ["metrics.flush", "graph.checkpoint", "catalog.persist", "retention.gc"]) {
      await expect(page.locator(".job-card").filter({ hasText: name }).first()).toBeVisible();
    }
    await expect(page.locator(".job-card").filter({ hasText: "metrics.flush" }).first()).toContainText("10 s");
    const runsBefore = await page.locator(".run-item").count();

    await page.getByRole("button", { name: "Run now: metrics.flush" }).click();
    await expect(page).toHaveURL(/ran=metrics\.flush/);
    await expect(page).toHaveURL(/status=succeeded/);
    await expect(page.locator(".alert-ok")).toContainText("Manual run succeeded");
    await expect(page.locator(".alert-ok")).toContainText("metrics.flush");
    await expect(page.locator(".alert-warn").filter({ hasText: "timed out" })).toHaveCount(0);

    // The manual run appears in the recent-runs list. Scheduled runs for the
    // same job can interleave every 10 seconds, so match by trigger rather
    // than assuming the manual run is the very first row.
    await expect(page.locator(".run-item").filter({ hasText: "metrics.flush" }).first()).toBeVisible();
    const manualRun = page.locator(".run-item").filter({ hasText: "manual" }).first();
    await expect(manualRun).toBeVisible();
    await expect(manualRun).toContainText("metrics.flush");
    await expect(manualRun).toContainText("succeeded");
    const runsAfter = await page.locator(".run-item").count();
    expect(runsAfter).toBeGreaterThan(0);
    expect(runsAfter).toBeGreaterThanOrEqual(runsBefore);
  });

  test("the run page can be reloaded without re-submitting (PRG)", async ({ page }) => {
    await page.goto("/jobs");
    await page.getByRole("button", { name: "Run now: catalog.persist" }).click();
    await expect(page).toHaveURL(/ran=catalog\.persist/);
    const status = new URL(page.url()).searchParams.get("status");
    expect(status).toBe("succeeded");
    await page.reload();
    await expect(page.locator(".alert-ok")).toContainText("Manual run succeeded");
    await expect(page.locator(".alert-ok")).toContainText("catalog.persist");
  });
});

test.describe("API reference", () => {
  test("shows capabilities, 19 endpoints, dynamic security, Swagger/OpenAPI links and caveats", async ({ page }) => {
    const response = await page.goto("/api");
    expect(response.status()).toBe(200);
    await expect(page.locator("h1")).toHaveText("API reference");
    await expect(page.locator("main")).toContainText("Backend connection");
    await expect(page.locator("main")).toContainText("Capabilities");
    await expect(page.locator("main")).toContainText("Job endpoints");
    await expect(page.locator("main")).toContainText("Docs endpoints");
    await expect(page.locator("main")).toContainText("/v1/jobs/{name}/run");
    await expect(page.locator("main")).toContainText("typed component schemas");
    await expect(page.locator("main")).toContainText("ErrorEnvelope");
    await expect(page.locator("main")).not.toContainText("lacks component schemas");
    await expect(page.locator("main")).not.toContainText("omits jobs");
    await expect(page.locator("main")).toContainText("microseconds_since_epoch");
    await expect(page.locator("main")).toContainText("Bitemporal");
    await expect(page.locator("main")).toContainText("half_open");
    await expect(page.locator("main")).toContainText("Design notes and known caveats");
    await expect(page.locator("main")).toContainText("Change feed cursor and gaps");
    await expect(page.locator("main")).toContainText("has_more");
    await expect(page.locator("main")).toContainText("DURING and history");
    await expect(page.locator("main")).toContainText("Topology tx and metric time");
    await expect(page.locator("main")).toContainText("no tx parameter");
    await expect(page.locator("main")).toContainText("Query pagination and ordering");
    await expect(page.locator("main")).toContainText("Errors and validation");
    await expect(page.locator("main")).toContainText("method_not_allowed");
    await expect(page.locator("main")).toContainText("Metric windows");
    await expect(page.locator("main")).toContainText("retention.gc");
    await expect(page.locator("main")).toContainText("NC_RETENTION_DAYS=0");
    // NC-021: security/limits are derived from GET /v1/health, never static.
    await expect(page.locator("main")).toContainText("Security and limits");
    await expect(page.locator("main")).toContainText("Console credential");
    await expect(page.locator("main")).toContainText("Request body limit");
    await expect(page.locator("main")).toContainText("Request timeout");
    await expect(page.locator("main")).toContainText("Rate limit");
    await expect(page.locator("main")).toContainText("Max in flight");
    await expect(page.locator("main")).toContainText("Health probes");
    await expect(page.locator("main")).toContainText("Prometheus metrics");
    await expect(page.locator("main")).toContainText("GET /metrics");
    await expect(page.locator("main")).toContainText("x-request-id");
    await expect(page.locator("main")).toContainText("Retry-After");
    await expect(page.locator("main")).toContainText("/v1/health/live");
    await expect(page.locator("main")).toContainText("/v1/health/ready");
    const authEnabled = Boolean(process.env.NC_API_TOKEN);
    await expect(page.locator("main")).toContainText(
      authEnabled ? "Bearer authentication is enabled" : "Bearer authentication is disabled",
    );
    await expect(page.locator("main")).toContainText(
      authEnabled ? "configured (server-side)" : "not configured",
    );
    await expect(page.locator("main")).toContainText("CORS is disabled");
    await expect(page.locator("main")).not.toContainText("are unauthenticated and send no CORS headers");
    await expect(page.locator("main")).not.toContainText("No CORS");

    const swagger = page.getByRole("link", { name: /Open Swagger UI/ });
    await expect(swagger).toHaveAttribute("href", `${backend}/swagger`);
    const openapi = page.getByRole("link", { name: /Open OpenAPI JSON/ });
    await expect(openapi).toHaveAttribute("href", `${backend}/api-doc/openapi.json`);

    const table = page.getByRole("region", { name: "Endpoint reference table" });
    await expect(table.locator("tbody tr")).toHaveCount(19);
    await expect(table.locator("tbody")).toContainText("/v1/graph/as-of");
    await expect(table.locator("tbody")).toContainText("/v1/query/traverse");
    await expect(table.locator("tbody")).toContainText("/v1/entities/{kind}/{key}/history");
    await expect(table.locator("tbody")).toContainText("/v1/changes");
    await expect(table.locator("tbody")).toContainText("/v1/health/live");
    await expect(table.locator("tbody")).toContainText("/v1/health/ready");
  });

  test("copy buttons copy the OpenAPI URL and announce the result", async ({ page, context }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);
    await page.goto("/api");
    const copy = page.locator(".copy-button").first();
    await expect(copy).toBeVisible();
    await copy.click();
    await expect(page.locator("#status-announcer")).toContainText(/Copied to clipboard|Clipboard unavailable/);
    const text = await page.evaluate(() => navigator.clipboard.readText());
    expect(text).toContain("/api-doc/openapi.json");
  });

  test("backend failures share one JSON error envelope across extractor and method errors", async ({ request }) => {
    const json = { "content-type": "application/json", accept: "application/json" };
    const checks = [
      {
        name: "malformed JSON",
        response: await request.post(`${backend}/v1/entities`, { headers: json, data: Buffer.from("{") }),
        status: 400,
        code: "invalid_argument",
      },
      {
        name: "wrong JSON shape",
        response: await request.post(`${backend}/v1/entities`, { headers: json, data: JSON.stringify({ entities: "nope" }) }),
        status: 422,
        code: "invalid_body",
      },
      {
        name: "missing content type",
        response: await request.post(`${backend}/v1/entities`, { headers: { accept: "application/json" }, data: Buffer.from('{"entities":[]}') }),
        status: 415,
        code: "unsupported_media_type",
      },
      {
        name: "missing required query",
        response: await request.get(`${backend}/v1/graph/diff`),
        status: 400,
        code: "invalid_argument",
      },
      {
        name: "invalid path parameter",
        response: await request.get(`${backend}/v1/relations/nope/metrics?name=rps&from=0&to=10`),
        status: 400,
        code: "invalid_argument",
      },
      {
        name: "wrong method",
        response: await request.post(`${backend}/v1/graph/as-of`, { headers: json, data: JSON.stringify({}) }),
        status: 405,
        code: "method_not_allowed",
      },
      {
        name: "metrics overlay without window",
        response: await request.get(`${backend}/v1/graph/as-of?metrics=true`),
        status: 400,
        code: "invalid_argument",
      },
      {
        name: "inverted history window",
        response: await request.get(`${backend}/v1/entities/container/x/history?from=2000&to=1000`),
        status: 400,
        code: "invalid_argument",
      },
    ];
    for (const item of checks) {
      expect(item.response.status(), item.name).toBe(item.status);
      expect(item.response.headers()["content-type"], item.name).toContain("application/json");
      const body = await item.response.json();
      expect(body.error?.code, item.name).toBe(item.code);
      expect(body.error?.message, item.name).toBeTruthy();
    }
  });

  test("console rejects cross-origin and cross-site state-changing posts", async ({ request, baseURL }) => {
    const origin = new URL(baseURL).origin;
    const crossOrigin = await request.post("/theme", {
      headers: { origin: "https://evil.example" },
      form: { theme: "dark", return_to: "/" },
    });
    expect(crossOrigin.status()).toBe(403);
    const crossOriginBody = await crossOrigin.text();
    expect(crossOriginBody).toContain("Request blocked");
    expect(crossOriginBody).toContain("No state was changed");
    expect(crossOrigin.headers()["set-cookie"]).toBeUndefined();

    const crossSite = await request.post("/theme", {
      headers: { origin, "sec-fetch-site": "cross-site" },
      form: { theme: "dark", return_to: "/" },
    });
    expect(crossSite.status()).toBe(403);
    expect(await crossSite.text()).toContain("Sec-Fetch-Site: cross-site");
    expect(crossSite.headers()["set-cookie"]).toBeUndefined();

    const crossOriginWrite = await request.post("/write", {
      headers: { origin: "https://evil.example" },
      form: { action: "entities", tab: "entities", payload: "{}" },
    });
    expect(crossOriginWrite.status()).toBe(403);
  });

  test("auth-enabled stack refuses anonymous backend calls while the console stays usable", async ({ page }) => {
    test.skip(!process.env.NC_API_TOKEN, "requires NC_API_TOKEN");
    // Plain fetch does not inherit the config's extraHTTPHeaders, so these
    // requests really are anonymous (unlike the `request` fixture).
    const denied = await fetch(`${backend}/v1/stats`);
    expect(denied.status).toBe(401);
    const body = await denied.json();
    expect(["unauthorized", "invalid_token"]).toContain(body.error?.code);
    expect(denied.headers.get("www-authenticate")).toMatch(/Bearer/i);
    expect((await fetch(`${backend}/metrics`)).status).toBe(401);
    for (const path of ["/v1/health", "/v1/health/live", "/v1/health/ready"]) {
      expect((await fetch(`${backend}${path}`)).status, path).toBe(200);
    }
    const response = await page.goto("/");
    expect(response.status()).toBe(200);
    await expect(page.locator(".topbar-status")).toContainText("Engine ok");
  });
});
