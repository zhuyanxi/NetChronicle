// Traverse, path finder, entity history and relation metrics against the
// canonical seeded scenario (real backend).
import { test, expect } from "@playwright/test";

const K = (steps) => new Date((1705314600 + steps * 30) * 1000).toISOString().replace(".000Z", "Z");
const K0 = K(0);
const K5 = K(5);
const K8 = K(8);
const K10 = K(10);
const K12 = K(12);
const K20 = K(20);
const q = (params) => new URLSearchParams(params).toString();

const traverseT2 = `/traverse?${q({
  start: "container:docker://api-7d9",
  at: K8,
  wfrom: K0,
  wto: K10,
  max_depth: "2",
  direction: "out",
  rel_types: "calls",
  metric: "rps",
  agg: "avg",
  op: ">=",
  value: "180",
})}`;

const pathP2 = `/path?${q({
  src: "container:docker://api-7d9",
  dst: "container:docker://db-1",
  at: K5,
  wfrom: K0,
  wto: K10,
  max_depth: "8",
  direction: "out",
  weight: "metric",
  metric: "latency_p99",
  agg: "avg",
})}`;

const metricsBase = `/metrics?${q({
  id: "1",
  name: "rps",
  from: "1705314600000000",
  to: "1705315200000000",
  names: "rps,latency_p99,error_count",
  src: "container:docker://api-7d9",
  dst: "container:docker://db-1",
  type: "calls",
})}`;

test.describe("traverse", () => {
  test("scenario T2 follows only the edge whose avg(rps) passes 180", async ({ page }) => {
    const response = await page.goto(traverseT2);
    expect(response.status()).toBe(200);
    await expect(page.locator("h1")).toHaveText("Traverse");
    const summary = page.locator('[aria-label="Traversal summary"]');
    await expect(summary.locator(".badge").filter({ hasText: "AS OF 2024-01-15 10:34:00 UTC" })).toBeVisible();
    await expect(summary.locator(".badge").filter({ hasText: "2 nodes" })).toBeVisible();
    await expect(summary.locator(".badge").filter({ hasText: "1 edges" })).toBeVisible();
    await expect(summary.locator(".badge").filter({ hasText: "rps avg >= 180" })).toBeVisible();
    await expect(page.locator(".alert-info")).toContainText("Metric predicate: rps avg >= 180");
    await expect(page.locator(".alert-info")).toContainText("Edges with no samples in that window are skipped");

    // Visited subgraph: start + cache-1, one highlighted edge.
    const svg = page.locator("svg.graph-svg");
    await expect(svg.locator("a.graph-node")).toHaveCount(2);
    await expect(svg.locator("a.graph-edge")).toHaveCount(1);
    await expect(svg.locator(".node-tone-start")).toHaveCount(1);
    await expect(svg.locator(".node-tone-highlight")).toHaveCount(1);
    await expect(svg.locator(".edge-tone-highlight")).toHaveCount(1);

    const nodesRegion = page.getByRole("region", { name: "Visited nodes" });
    await expect(nodesRegion.locator("tbody tr")).toHaveCount(2);
    await expect(nodesRegion.locator("tbody tr").first()).toContainText("docker://api-7d9");
    await expect(nodesRegion.locator("tbody tr").nth(1)).toContainText("docker://cache-1");
    await expect(nodesRegion.locator("tbody tr").nth(1)).toContainText("#2");
    await expect(nodesRegion.locator("tbody tr").nth(1)).toContainText("docker://api-7d9 → docker://cache-1");

    const edgesRegion = page.getByRole("region", { name: "Traversed edges" });
    await expect(edgesRegion.locator("tbody tr")).toHaveCount(1);
    await expect(edgesRegion.locator("tbody")).toContainText("calls");
    await expect(edgesRegion.getByRole("link", { name: "Metrics" })).toHaveAttribute(
      "href",
      /\/metrics\?id=2&name=rps/,
    );

    // Following the via-edge link opens that edge's metrics series.
    await nodesRegion.getByRole("link", { name: "#2" }).click();
    await expect(page.locator("h1")).toHaveText("Relation metrics");
    await expect(page).toHaveURL(/\/metrics\?id=2&name=rps/);
  });

  test("without a metric predicate every live edge is followed", async ({ page }) => {
    await page.goto(
      `/traverse?${q({ start: "container:docker://api-7d9", at: K8, max_depth: "2", direction: "out" })}`,
    );
    await expect(page.locator('[aria-label="Traversal summary"] .badge').filter({ hasText: "3 nodes" })).toBeVisible();
    await expect(page.locator("svg.graph-svg a.graph-node")).toHaveCount(3);
    await expect(page.locator("svg.graph-svg a.graph-edge")).toHaveCount(2);
    await expect(page.getByRole("region", { name: "Visited nodes" }).locator("tbody")).toContainText("docker://db-1");
    await expect(page.getByRole("region", { name: "Visited nodes" }).locator("tbody")).toContainText("docker://cache-1");
  });

  test("empty form explains how to start and validation rejects inverted windows", async ({ page }) => {
    await page.goto("/traverse");
    await expect(page.getByRole("heading", { name: "Start from an entity" })).toBeVisible();
    await expect(page.locator("#traverse-start")).toBeVisible();

    const inverted = `/traverse?${q({
      start: "container:docker://api-7d9",
      at: K8,
      wfrom: K10,
      wto: K0,
      metric: "rps",
      value: "180",
    })}`;
    const response = await page.goto(inverted);
    expect(response.status()).toBe(400);
    await expect(page.locator(".alert-warn")).toContainText("Check the query fields");
    await expect(page.locator(".alert-warn")).toContainText("Metric window must be non-empty");
    await expect(page.locator("#traverse-start")).toHaveValue("container:docker://api-7d9");
  });

  test("a missing start entity surfaces the backend 404 with Retry", async ({ page }) => {
    const response = await page.goto(
      `/traverse?${q({ start: "container:docker://missing", at: K8 })}`,
    );
    expect(response.status()).toBe(404);
    await expect(page.locator(".alert-warn")).toContainText("entity container:docker://missing not found");
    await expect(page.getByRole("link", { name: "Retry" })).toBeVisible();
  });
});

test.describe("path finder", () => {
  test("metric-weighted path P2 routes via cache-1 for cost 8.675", async ({ page }) => {
    const response = await page.goto(pathP2);
    expect(response.status()).toBe(200);
    await expect(page.locator("h1")).toHaveText("Path finder");
    const summary = page.locator('[aria-label="Path summary"]');
    await expect(summary.locator(".badge").filter({ hasText: "route found" })).toBeVisible();
    await expect(summary.locator(".badge").filter({ hasText: "AS OF 2024-01-15 10:32:30 UTC" })).toBeVisible();
    const cell = (label) =>
      page.locator('[aria-label="Path result summary"] .result-cell').filter({
        has: page.locator(".label", { hasText: new RegExp(`^${label}$`) }),
      });
    await expect(cell("Cost")).toContainText("8.675");
    await expect(cell("Hops")).toContainText("2");
    await expect(cell("Route edges")).toContainText("2");
    await expect(cell("Weight")).toContainText("metric latency_p99");
    await expect(page.locator(".form-note").filter({ hasText: "Metric-weighted" })).toContainText("latency_p99");
    // The backend guarantees hops/nodes/edges describe one route; the old
    // inconsistency warning no longer exists.
    await expect(page.locator(".badge-warn").filter({ hasText: "hops vs route length disagree" })).toHaveCount(0);

    const svg = page.locator("svg.graph-svg");
    await expect(svg.locator("a.graph-node")).toHaveCount(3);
    await expect(svg.locator("a.graph-edge")).toHaveCount(2);
    await expect(svg.locator(".node-tone-start")).toHaveCount(1);
    await expect(svg.locator(".node-tone-end")).toHaveCount(1);

    const steps = page.getByRole("region", { name: "Route steps table" });
    await expect(steps.locator("tbody tr")).toHaveCount(2);
    await expect(steps.locator("tbody tr").first()).toContainText("docker://api-7d9");
    await expect(steps.locator("tbody tr").first()).toContainText("calls");
    await expect(steps.locator("tbody tr").first()).toContainText("docker://cache-1");
    await expect(steps.locator("tbody tr").nth(1)).toContainText("queries");
    await expect(steps.locator("tbody tr").nth(1)).toContainText("docker://db-1");
    await expect(steps.getByRole("link", { name: /#2/ })).toHaveAttribute("href", /\/metrics\?id=2/);
    await expect(steps.getByRole("link", { name: /#6/ })).toHaveAttribute("href", /\/metrics\?id=6/);
  });

  test("hop-weighted path is direct, live disconnected pairs have no route, absent endpoints are 404", async ({ page }) => {
    await page.goto(
      `/path?${q({
        src: "container:docker://api-7d9",
        dst: "container:docker://db-1",
        at: K5,
        max_depth: "8",
        direction: "out",
        rel_types: "calls",
        weight: "hops",
      })}`,
    );
    await expect(page.locator('[aria-label="Path summary"] .badge').filter({ hasText: "route found" })).toBeVisible();
    const cell = (label) =>
      page.locator('[aria-label="Path result summary"] .result-cell').filter({
        has: page.locator(".label", { hasText: new RegExp(`^${label}$`) }),
      });
    await expect(cell("Hops")).toContainText("1");
    await expect(cell("Cost")).toContainText("1");
    await expect(cell("Weight")).toContainText("hops");
    await expect(page.getByRole("region", { name: "Route steps table" }).locator("tbody tr")).toHaveCount(1);

    // Both endpoints are live but no directed route exists: found=false.
    const response = await page.goto(
      `/path?${q({
        src: "container:docker://db-1",
        dst: "service:checkout",
        at: K5,
        max_depth: "8",
        direction: "out",
      })}`,
    );
    expect(response.status()).toBe(200);
    await expect(page.locator('[aria-label="Path summary"] .badge').filter({ hasText: "no route found" })).toBeVisible();
    await expect(page.getByRole("heading", { name: "No route found" })).toBeVisible();
    await expect(
      page
        .locator('[aria-label="Path result summary"] .result-cell')
        .filter({ has: page.locator(".label", { hasText: /^Found$/ }) }),
    ).toContainText("no");
    await expect(page.locator(".empty").filter({ hasText: "No route found" })).toContainText("weight hops");

    // api-7d9 is absent at K12: the API rejects a start/destination that does
    // not exist at the requested instant with 404, not a fabricated route.
    const absent = await page.goto(
      `/path?${q({
        src: "container:docker://api-7d9",
        dst: "container:docker://db-1",
        at: K12,
        max_depth: "8",
        direction: "out",
      })}`,
    );
    expect(absent.status()).toBe(404);
    await expect(page.locator(".alert-warn")).toContainText("not present at the requested time");
    await expect(page.getByRole("link", { name: "Retry" })).toBeVisible();
  });

  test("validation rejects missing selectors and metric weight without a metric", async ({ page }) => {
    const missing = await page.goto("/path?src=container:docker://api-7d9");
    expect(missing.status()).toBe(400);
    await expect(page.locator(".alert-warn")).toContainText("Check the query fields");
    await expect(page.locator(".alert-warn")).toContainText("dst (kind:key) is required");

    const noMetric = await page.goto(
      `/path?${q({ src: "container:docker://api-7d9", dst: "container:docker://db-1", weight: "metric" })}`,
    );
    expect(noMetric.status()).toBe(400);
    await expect(page.locator(".alert-warn")).toContainText("weight = metric requires a metric name");

    const noWindow = await page.goto(
      `/path?${q({
        src: "container:docker://api-7d9",
        dst: "container:docker://db-1",
        weight: "metric",
        metric: "latency_p99",
      })}`,
    );
    expect(noWindow.status()).toBe(400);
    await expect(page.locator(".alert-warn")).toContainText("weight = metric requires a non-empty window");
  });

  test("the failover route at K17 goes through api-8c1", async ({ page }) => {
    await page.goto(
      `/path?${q({
        src: "service:checkout",
        dst: "container:docker://db-1",
        at: K(17),
        max_depth: "8",
        direction: "out",
        weight: "hops",
      })}`,
    );
    await expect(page.locator('[aria-label="Path summary"] .badge').filter({ hasText: "route found" })).toBeVisible();
    const steps = page.getByRole("region", { name: "Route steps table" });
    await expect(steps.locator("tbody")).toContainText("docker://api-8c1");
    await expect(steps.locator("tbody")).toContainText("routes_to");
    await expect(steps.locator("tbody")).toContainText("calls");
  });
});

test.describe("entity history", () => {
  const historyUri = `/history?${q({
    kind: "container",
    key: "docker://api-7d9",
    from: "1705314600000000",
    to: "1705315200000000",
  })}`;

  test("api-7d9 timeline shows present, absent and restarted versions", async ({ page }) => {
    const response = await page.goto(historyUri);
    expect(response.status()).toBe(200);
    await expect(page.locator("h1")).toHaveText("Entity history");
    await expect(page.locator(".badge").filter({ hasText: "3 versions" })).toBeVisible();
    await expect(page.locator("main")).toContainText("docker://api-7d9");

    const items = page.locator(".timeline-item");
    await expect(items).toHaveCount(3);
    await expect(items.nth(0)).toContainText("present");
    await expect(items.nth(0)).toContainText("commit #1");
    await expect(items.nth(0)).toContainText("api-7d9f");
    await expect(items.nth(1)).toContainText("absent");
    await expect(items.nth(1)).toContainText("commit #5");
    await expect(items.nth(1)).toContainText("Disappearance marker");
    await expect(items.nth(2)).toContainText("present");
    await expect(items.nth(2)).toContainText("commit #6");
    await expect(items.nth(2)).toContainText("restarted");
    await expect(items.nth(2)).toContainText("Compared with previous present version #0");
    await expect(page.locator(".alert-info")).toContainText("Zero-length versions are omitted");
    await expect(page.locator(".alert-info")).toContainText("Rows are not clipped to the window");

    // "AS OF this version" jumps to the graph at that version's valid_from.
    await items.nth(1).getByRole("link", { name: "AS OF this version" }).click();
    await expect(page.locator("h1")).toHaveText("Graph explorer");
    await expect(page.locator(".badge").filter({ hasText: "AS OF 2024-01-15 10:35:00 UTC" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "4 nodes · 3 edges" })).toBeVisible();
  });

  test("the entity picker lists live entities and opens history", async ({ page }) => {
    await page.goto("/history");
    await expect(page.getByRole("heading", { name: "Choose an entity" })).toBeVisible();
    await expect(page.getByRole("heading", { name: "Live entities" })).toBeVisible();
    const table = page.getByRole("region", { name: "Live entities table" });
    await expect(table.locator("tbody")).toContainText("docker://api-7d9");
    await expect(table.locator("tbody")).toContainText("checkout");
    await table.getByRole("link", { name: "Open history" }).first().click();
    await expect(page.locator("h1")).toHaveText("Entity history");
    await expect(page.locator(".timeline-item").first()).toContainText("present");
  });

  test("unknown entity returns 404 with the backend message", async ({ page }) => {
    const response = await page.goto(
      `/history?${q({ kind: "container", key: "docker://missing", from: "0", to: "1705315200000000" })}`,
    );
    expect(response.status()).toBe(404);
    await expect(page.locator(".alert-warn")).toContainText("entity container:docker://missing not found");
    await expect(page.getByRole("link", { name: "Retry" })).toBeVisible();
  });
});

test.describe("relation metrics", () => {
  test("R1 rps chart, summary, hover readout and accessible table", async ({ page }) => {
    const response = await page.goto(metricsBase);
    expect(response.status()).toBe(200);
    await expect(page.locator("h1")).toHaveText("Relation metrics");
    await expect(page.locator(".badge").filter({ hasText: "Relation #1" })).toBeVisible();
    await expect(page.locator("main")).toContainText("container:docker://api-7d9");
    await expect(page.locator("main")).toContainText("container:docker://db-1");
    await expect(page.locator("main")).toContainText("calls");

    // Summary stats.
    const summary = page.locator(".metric-grid, .metric-cell").first();
    await expect(summary).toBeVisible();
    await expect(page.locator("main")).toContainText("avg");
    await expect(page.locator("main")).toContainText("215");
    await expect(page.locator("main")).toContainText("p99");
    await expect(page.locator("main")).toContainText("310");
    await expect(page.locator("main")).toContainText("Time boundary");
    await expect(page.locator("main")).toContainText("no tx parameter");

    // Server-rendered SVG chart with accessible name/description.
    const svg = page.locator("svg.chart-svg");
    await expect(svg).toBeVisible();
    await expect(svg).toHaveAttribute("role", "img");
    await expect(svg.locator("title")).toContainText("rps over time");
    await expect(svg.locator("desc")).toContainText("Line chart of rps over time");
    await expect(page.locator("figure.chart-figure figcaption")).toContainText("All times UTC");
    await expect(page.locator("svg.chart-svg .chart-line")).toHaveCount(1);

    // Data table alternative: 20 raw points.
    const tableRegion = page.getByRole("region", { name: "Data table" });
    await expect(tableRegion.locator("tbody tr")).toHaveCount(20);
    await expect(tableRegion.locator("tbody tr").first()).toContainText("2024-01-15 10:30:00 UTC");
    await expect(tableRegion.locator("tbody tr").first()).toContainText("120");
    await expect(tableRegion.locator("tbody tr").last()).toContainText("310");

    // Hover over a chart point updates the readout (k=5 -> 10:32:30, rps 170).
    const hit = page.locator("[data-chart-hit]").nth(5);
    await hit.hover();
    const readout = page.locator("[data-chart-readout-text]");
    await expect(readout).toContainText("2024-01-15 10:32:30 UTC");
    await expect(readout).toContainText("rps = 170");
    await expect(page.locator("[data-chart-dot]").nth(5)).toHaveClass(/is-active/);

    // Metric-name chips preserve the query context and switch the series.
    const chip = page.locator("a.chip").filter({ hasText: "latency_p99" }).first();
    await chip.click();
    await expect(page).toHaveURL(/name=latency_p99/);
    await expect(page.locator("svg.chart-svg title")).toContainText("latency_p99 over time");
    await expect(page.locator("main")).toContainText("29.75");
    await expect(page.getByRole("region", { name: "Data table" }).locator("tbody tr")).toHaveCount(20);
  });

  test("step mode renders buckets and 60 s aggregation", async ({ page }) => {
    await page.goto(
      `/metrics?${q({
        id: "1",
        name: "rps",
        from: "1705314600000000",
        to: "1705315200000000",
        step: "60000000",
      })}`,
    );
    await expect(page.locator("main")).toContainText("avg");
    await expect(page.locator("main")).toContainText("215");
    const tableRegion = page.getByRole("region", { name: "Data table" });
    await expect(tableRegion.locator("tbody tr")).toHaveCount(10);
    await expect(page.locator("main")).toContainText("step");
    // Bucket table exposes count / avg / min / max columns.
    await expect(tableRegion.locator("thead")).toContainText(/avg/i);
    await expect(tableRegion.locator("thead")).toContainText(/min/i);
    await expect(tableRegion.locator("thead")).toContainText(/max/i);
  });

  test("missing series is a 404 error state and the picker lists relations", async ({ page }) => {
    const response = await page.goto(
      `/metrics?${q({ id: "1", name: "nope", from: "1705314600000000", to: "1705315200000000" })}`,
    );
    expect(response.status()).toBe(404);
    await expect(page.locator(".alert-warn")).toContainText("series nope on relation 1");
    await expect(page.getByRole("link", { name: "Retry" })).toBeVisible();

    await page.goto("/metrics");
    await expect(page.getByRole("heading", { name: "Choose a relation" })).toBeVisible();
    await expect(page.getByRole("heading", { name: "Live relations" })).toBeVisible();
    const table = page.getByRole("region", { name: "Live relations table" });
    await expect(table.locator("tbody")).toContainText("docker://api-7d9");
    await expect(table.locator("tbody tr")).toHaveCount(5);
    await expect(table.getByRole("link", { name: "Open metrics" }).first()).toHaveAttribute("href", /\/metrics\?id=1/);
  });

  test("traverse and history pages paginate deterministically", async ({ page }) => {
    await page.goto(
      `/traverse?${q({
        start: "container:docker://api-7d9",
        at: K8,
        max_depth: "2",
        direction: "out",
        limit: "1",
      })}`,
    );
    await expect(page.locator(".badge").filter({ hasText: "nodes 1–1 of 3" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "more pages" })).toBeVisible();
    await expect(page.locator("main")).not.toContainText("false positive");
    await expect(page.locator("main")).not.toContainText("Traversal may be truncated");
    await page.getByRole("link", { name: "Next page" }).click();
    await expect(page).toHaveURL(/cursor=1/);
    await expect(page).toHaveURL(/limit=1/);
    await expect(page.locator(".badge").filter({ hasText: "nodes 2–2 of 3" })).toBeVisible();
    await expect(page.getByRole("link", { name: "First page" })).toBeVisible();
    await expect(page.getByRole("link", { name: "Previous page" })).toBeVisible();
    await page.getByRole("link", { name: "Next page" }).click();
    await expect(page).toHaveURL(/cursor=2/);
    await expect(page.locator(".badge").filter({ hasText: "nodes 3–3 of 3" })).toBeVisible();
    await expect(page.getByRole("link", { name: "Next page" })).toHaveCount(0);

    const historyUrl = `/history?${q({
      kind: "container",
      key: "docker://api-7d9",
      from: "0",
      to: "1705315200000000",
      limit: "1",
    })}`;
    await page.goto(historyUrl);
    await expect(page.locator(".badge").filter({ hasText: "3 versions" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "versions 1–1 of 3" })).toBeVisible();
    await page.getByRole("link", { name: "Next page" }).click();
    await expect(page).toHaveURL(/cursor=1/);
    await expect(page.locator(".badge").filter({ hasText: "versions 2–2 of 3" })).toBeVisible();
    await page.getByRole("link", { name: "Next page" }).click();
    await expect(page).toHaveURL(/cursor=2/);
    await expect(page.locator(".badge").filter({ hasText: "versions 3–3 of 3" })).toBeVisible();
    await expect(page.getByRole("link", { name: "Next page" })).toHaveCount(0);
  });
});
