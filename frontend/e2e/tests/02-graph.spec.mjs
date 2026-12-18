// Graph explorer: AS OF / DURING / DIFF, metric overlay, zoom/pan, links.
import { test, expect } from "@playwright/test";

const K = (steps) => new Date((1705314600 + steps * 30) * 1000).toISOString().replace(".000Z", "Z");
const K5 = K(5);
const K12 = K(12);
const K17 = K(17);
const K20 = K(20);
const q = (params) => new URLSearchParams(params).toString();

const asOfWithMetrics = `/graph?${q({
  mode: "as-of",
  t: K5,
  metrics: "1",
  mfrom: K(0),
  mto: K20,
})}`;

test.describe("graph explorer", () => {
  test("AS OF snapshot renders graph, tables and edge metrics overlay", async ({ page }) => {
    const response = await page.goto(asOfWithMetrics);
    expect(response.status()).toBe(200);
    await expect(page.locator("h1")).toHaveText("Graph explorer");
    await expect(page.locator(".badge").filter({ hasText: "AS OF 2024-01-15 10:32:30 UTC" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "5 nodes · 6 edges" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "metrics overlay" })).toBeVisible();

    // SVG graph: five nodes, six edges, each an accessible link.
    const svg = page.locator("svg.graph-svg");
    await expect(svg).toBeVisible();
    await expect(svg.locator("a.graph-node")).toHaveCount(5);
    await expect(svg.locator("a.graph-edge")).toHaveCount(6);
    await expect(svg.locator("a.graph-node[aria-label*='docker://api-7d9']")).toBeVisible();
    await expect(svg.locator("a.graph-edge[aria-label*='calls']").first()).toBeVisible();
    // Kind colours and labels.
    await expect(svg.locator(".node-tone-container")).toHaveCount(4);
    await expect(svg.locator(".node-tone-service")).toHaveCount(1);
    await expect(svg.locator(".node-label").filter({ hasText: "api-7d9" })).toBeVisible();

    // Nodes table.
    const nodesRegion = page.getByRole("region", { name: "Nodes at this instant" });
    await expect(nodesRegion.locator("tbody tr")).toHaveCount(5);
    // Sorted by id: #1 api-7d9 first.
    await expect(nodesRegion.locator("tbody tr").first()).toContainText("docker://api-7d9");
    await expect(nodesRegion.locator("tbody tr").nth(1)).toContainText("docker://api-8c1");
    // Actions link into entity history.
    await expect(nodesRegion.getByRole("link", { name: "History" }).first()).toHaveAttribute(
      "href",
      "/history?kind=container&key=docker%3A%2F%2Fapi-7d9",
    );

    // Edges table + metrics overlay tags.
    const edgesRegion = page.getByRole("region", { name: "Relations at this instant" });
    await expect(edgesRegion.locator("tbody tr")).toHaveCount(6);
    await expect(edgesRegion.locator("tbody")).toContainText("rps.avg");
    await expect(edgesRegion.locator("tbody")).toContainText("error_count.max");
    await expect(edgesRegion.locator("tbody")).toContainText("docker://api-7d9");
    await expect(edgesRegion.locator("tbody")).toContainText("calls");

    // Metrics link from the table opens the relation metrics page for edge #1.
    await nodesRegion.getByRole("link", { name: "History" }).first().click();
    await expect(page.locator("h1")).toHaveText("Entity history");
    await page.goBack();
    await page.goto(asOfWithMetrics);
    await edgesRegion.getByRole("link", { name: "Metrics" }).first().click();
    await expect(page.locator("h1")).toHaveText("Relation metrics");
    await expect(page).toHaveURL(/\/metrics\?id=1/);
  });

  test("clicking a graph node opens its history and a graph edge opens metrics", async ({ page }) => {
    await page.goto(`/graph?${q({ mode: "as-of", t: K5 })}`);
    await page.locator("a.graph-node[href*='docker%3A%2F%2Fapi-7d9']").click();
    await expect(page.locator("h1")).toHaveText("Entity history");
    await expect(page).toHaveURL(/\/history\?kind=container&key=docker%3A%2F%2Fapi-7d9/);
    await page.goto(`/graph?${q({ mode: "as-of", t: K5 })}`);
    await page.locator("a.graph-edge[href*='id=1']").click();
    await expect(page.locator("h1")).toHaveText("Relation metrics");
    await expect(page).toHaveURL(/\/metrics\?id=1&name=rps/);
  });

  test("graph zoom controls and drag panning transform the SVG and reset cleanly", async ({ page }) => {
    await page.goto(`/graph?${q({ mode: "as-of", t: K5 })}`);
    const svg = page.locator("svg.graph-svg");
    const canvas = page.locator(".graph-canvas");

    await expect(svg).toHaveCSS("transform", "none");
    await page.getByRole("button", { name: "Zoom in" }).click();
    await page.getByRole("button", { name: "Zoom in" }).click();
    let transform = await svg.evaluate((element) => element.style.transform);
    expect(transform).toContain("scale(1.5625");

    // Drag from an empty spot of the canvas pans without triggering a link.
    await canvas.scrollIntoViewIfNeeded();
    const box = await canvas.boundingBox();
    // Start in the empty lower-right part of the canvas (nodes cluster around
    // the centre; this point stays clear at the current zoom level).
    await page.mouse.move(box.x + box.width - 110, box.y + box.height - 90);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width - 10, box.y + box.height - 20, { steps: 6 });
    await page.mouse.up();
    transform = await svg.evaluate((element) => element.style.transform);
    expect(transform).toContain("translate(100px, 70px)");
    await expect(canvas).toHaveAttribute("data-zoomed", "true");

    await page.getByRole("button", { name: "Reset zoom and pan" }).click();
    await expect(svg).toHaveCSS("transform", "none");
    await expect(canvas).not.toHaveAttribute("data-zoomed", "true");
  });

  test("DURING returns elements that existed anywhere in the window", async ({ page }) => {
    await page.goto(`/graph?${q({ mode: "during", from: K(0), to: K20 })}`);
    await expect(page.locator("h1")).toHaveText("Graph explorer");
    await expect(page.locator(".badge").filter({ hasText: "DURING [2024-01-15 10:30:00 UTC, 2024-01-15 10:40:00 UTC)" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "5 nodes · 7 edges existed at some point" })).toBeVisible();
    await expect(page.locator(".alert-info")).toContainText("DURING returns the earliest positive-length overlapping version per element");
    await expect(page.locator(".alert-info")).toContainText("effective interval");
    await expect(page.locator("svg.graph-svg a.graph-node")).toHaveCount(5);
    await expect(page.locator("svg.graph-svg a.graph-edge")).toHaveCount(7);
    await expect(page.getByRole("region", { name: "Nodes present during the window" }).locator("tbody tr")).toHaveCount(5);
    await expect(page.getByRole("region", { name: "Relations present during the window" }).locator("tbody tr")).toHaveCount(7);
    // Window-end shortcut jumps to AS OF.
    await page.getByRole("link", { name: "AS OF window end" }).first().click();
    await expect(page.locator(".badge").filter({ hasText: "AS OF 2024-01-15 10:40:00 UTC" })).toBeVisible();

    // Belief tx=1 is before the relation commits: the five seed entities
    // existed, but no edges did. The selected belief is shown and preserved
    // in the AS OF window-end link and table action links.
    await page.goto(`/graph?${q({ mode: "during", from: K(0), to: K20, tx: "1" })}`);
    await expect(page.locator("#graph-tx")).toHaveValue("1");
    await expect(page.locator(".badge").filter({ hasText: "tx 1" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "5 nodes · 0 edges existed at some point" })).toBeVisible();
    await expect(page.locator(".alert-info")).toContainText("resolved at belief tx 1");
    await expect(page.getByRole("region", { name: "Nodes present during the window" }).locator("tbody tr")).toHaveCount(5);
    await expect(page.getByRole("region", { name: "Relations present during the window" }).locator("tbody tr")).toHaveCount(0);
    await expect(
      page.getByRole("region", { name: "Nodes present during the window" }).getByRole("link", { name: "History" }).first(),
    ).toHaveAttribute("href", /tx=1/);
    await page.getByRole("link", { name: "AS OF window end" }).first().click();
    await expect(page).toHaveURL(/tx=1/);
    await expect(page.locator(".badge").filter({ hasText: "tx 1" })).toBeVisible();
  });

  test("DIFF shows added, removed and changed nodes and edges", async ({ page }) => {
    await page.goto(`/graph?${q({ mode: "diff", t1: K5, t2: K17 })}`);
    await expect(page.locator(".badge").filter({ hasText: "DIFF 2024-01-15 10:32:30 UTC → 2024-01-15 10:38:30 UTC" })).toBeVisible();
    await expect(page.locator(".diff-stat").filter({ hasText: "2 nodes changed" })).toBeVisible();
    await expect(page.locator(".diff-stat").filter({ hasText: "1 edges added" })).toBeVisible();
    await expect(page.locator(".diff-stat").filter({ hasText: "2 edges removed" })).toBeVisible();
    await expect(page.locator(".diff-stat").filter({ hasText: "1 edges changed" })).toBeVisible();

    // Node diff rows + property changes.
    const nodesRegion = page.getByRole("region", { name: "Node changes" });
    await expect(nodesRegion.locator("tbody tr")).toHaveCount(2);
    await expect(nodesRegion.locator("tbody")).toContainText("docker://api-7d9");
    await expect(nodesRegion.locator("tbody")).toContainText("docker://api-8c1");
    await expect(nodesRegion.locator("tbody")).toContainText("restarted");
    await expect(nodesRegion.locator("tbody")).toContainText("1");
    await expect(nodesRegion.locator("tbody")).toContainText("2");

    // Edge diff rows.
    const edgesRegion = page.getByRole("region", { name: "Relation changes" });
    await expect(edgesRegion.locator("tbody tr")).toHaveCount(4);
    await expect(edgesRegion.locator("tbody")).toContainText("routes_to");
    await expect(edgesRegion.locator("tbody")).toContainText("calls");

    // Graph diff states: 2 changed nodes, 1 added / 2 removed / 1 changed edge.
    const svg = page.locator("svg.graph-svg");
    await expect(svg.locator(".node-tone-changed")).toHaveCount(2);
    await expect(svg.locator(".edge-tone-added")).toHaveCount(1);
    await expect(svg.locator(".edge-tone-removed")).toHaveCount(2);
    await expect(svg.locator(".edge-tone-changed")).toHaveCount(1);
    await expect(svg.locator(".edge-tone-muted")).toHaveCount(3);

    // Reverse diff swaps the instants.
    await page.getByRole("link", { name: "Reverse diff" }).click();
    const url = new URL(page.url());
    expect(url.searchParams.get("t1")).toBe(K17);
    expect(url.searchParams.get("t2")).toBe(K5);

    // Belief tx=1 predates all relation commits and the later updates: DIFF
    // compares two empty-change snapshots at that belief and shows tx 1.
    await page.goto(`/graph?${q({ mode: "diff", t1: K5, t2: K17, tx: "1" })}`);
    await expect(page.locator("#graph-tx")).toHaveValue("1");
    await expect(page.locator(".badge").filter({ hasText: "tx 1" })).toBeVisible();
    await expect(page.locator(".empty-title")).toHaveText("No structural or property changes");
    await expect(page.locator(".diff-stat").filter({ hasText: "0 nodes changed" })).toBeVisible();
    await expect(page.getByRole("link", { name: "AS OF t2" })).toHaveAttribute("href", /tx=1/);

    // Reverse diff keeps the belief commit while swapping the instants.
    await page.getByRole("link", { name: "Reverse diff" }).click();
    const txUrl = new URL(page.url());
    expect(txUrl.searchParams.get("t1")).toBe(K17);
    expect(txUrl.searchParams.get("t2")).toBe(K5);
    expect(txUrl.searchParams.get("tx")).toBe("1");
    await expect(page.locator(".badge").filter({ hasText: "tx 1" })).toBeVisible();
  });

  test("metric overlay warns when the window is incomplete", async ({ page }) => {
    await page.goto(`/graph?${q({ mode: "as-of", t: K5, metrics: "1" })}`);
    await expect(page.locator(".alert-warn")).toContainText("Metric overlay needs a window");
    await expect(page.locator(".badge").filter({ hasText: "metrics overlay" })).toHaveCount(0);
  });

  test("DURING form validates required fields and the ARIA bridge updates", async ({ page }) => {
    await page.goto(`/graph?${q({ mode: "during", from: K(0), to: K20 })}`);
    const from = page.locator("#graph-from");
    // Required-empty fields start exposed as valid (aria-invalid="false"), not
    // flagged before the user interacts.
    await expect(from).toHaveAttribute("aria-invalid", "false");
    await from.fill("");
    await page.getByRole("button", { name: "Run query" }).click();
    // Native validation blocks submission; the bridge marks the field invalid.
    await expect(from).toHaveAttribute("aria-invalid", "true");
    await expect(page.locator("#status-announcer")).toContainText("invalid fields");
    await from.fill(K(0));
    await expect(from).toHaveAttribute("aria-invalid", "false");
  });

  test("query pages walk combined rows deterministically without false truncation", async ({ page }) => {
    // 5 nodes + 6 edges = 11 combined rows; limit=3 cuts inside the nodes.
    await page.goto(`/graph?${q({ mode: "as-of", t: K5, limit: "3" })}`);
    await expect(page.locator(".badge").filter({ hasText: "rows 1–3 of 11" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "more pages" })).toBeVisible();
    await expect(page.getByRole("region", { name: "Nodes at this instant" }).locator("tbody tr")).toHaveCount(3);
    await expect(page.getByRole("region", { name: "Relations at this instant" }).locator("tbody tr")).toHaveCount(0);
    await expect(page.locator("main")).not.toContainText("false positive");
    await expect(page.locator("main")).not.toContainText("truncated · raise limit");

    await page.getByRole("link", { name: "Next page" }).click();
    await expect(page).toHaveURL(/cursor=3/);
    await expect(page.locator(".badge").filter({ hasText: "rows 4–6 of 11" })).toBeVisible();
    await expect(page.getByRole("region", { name: "Nodes at this instant" }).locator("tbody tr")).toHaveCount(2);
    await expect(page.getByRole("region", { name: "Relations at this instant" }).locator("tbody tr")).toHaveCount(1);
    await expect(page.getByRole("link", { name: "Previous page" })).toBeVisible();
    await expect(page.getByRole("link", { name: "First page" })).toBeVisible();

    await page.getByRole("link", { name: "Next page" }).click();
    await expect(page).toHaveURL(/cursor=6/);
    await expect(page.locator(".badge").filter({ hasText: "rows 7–9 of 11" })).toBeVisible();
    await expect(page.getByRole("region", { name: "Nodes at this instant" }).locator("tbody tr")).toHaveCount(0);
    await expect(page.getByRole("region", { name: "Relations at this instant" }).locator("tbody tr")).toHaveCount(3);

    await page.getByRole("link", { name: "Next page" }).click();
    await expect(page).toHaveURL(/cursor=9/);
    await expect(page.locator(".badge").filter({ hasText: "rows 10–11 of 11" })).toBeVisible();
    await expect(page.getByRole("link", { name: "Next page" })).toHaveCount(0);
    await expect(page.locator(".badge").filter({ hasText: "more pages" })).toHaveCount(0);

    // Exact fit is not truncated and offers no next link.
    await page.goto(`/graph?${q({ mode: "as-of", t: K5, limit: "11" })}`);
    await expect(page.locator(".badge").filter({ hasText: "rows 1–11 of 11" })).toBeVisible();
    await expect(page.getByRole("link", { name: "Next page" })).toHaveCount(0);
    await expect(page.locator("main")).not.toContainText("truncated");

    // DIFF delta rows paginate the same way; the summary keeps full counts.
    await page.goto(`/graph?${q({ mode: "diff", t1: K5, t2: K17, limit: "2" })}`);
    await expect(page.locator(".badge").filter({ hasText: "rows 1–2 of 6" })).toBeVisible();
    await expect(page.locator(".diff-stat").filter({ hasText: "2 nodes changed" })).toBeVisible();
    await expect(page.locator(".diff-stat").filter({ hasText: "2 edges removed" })).toBeVisible();
    await page.getByRole("link", { name: "Next page" }).click();
    await expect(page).toHaveURL(/cursor=2/);
    await expect(page.locator(".badge").filter({ hasText: "rows 3–4 of 6" })).toBeVisible();
    const diffNodes = page.getByRole("region", { name: "Node changes" });
    await expect(diffNodes.locator("tbody tr")).toHaveCount(0);
    await expect(page.getByRole("region", { name: "Relation changes" }).locator("tbody tr")).toHaveCount(2);
  });
});
