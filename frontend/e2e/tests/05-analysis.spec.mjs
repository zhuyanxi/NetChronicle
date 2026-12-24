// Release comparison: import two runs, compare, drill down and export.
import { test, expect } from "@playwright/test";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const runs = process.env.E2E_RUNS_DIR;
const backend = process.env.E2E_BACKEND_URL || "http://127.0.0.1:18080";

const files = (run) => ({
  manifest: path.join(runs, run, "manifest.json"),
  k6: path.join(runs, run, "k6.json"),
  prometheus: path.join(runs, run, "prometheus.json"),
});

async function importRun(page, { manifest, k6, prometheus }) {
  await page.goto("/analysis/import");
  await page.getByLabel(/Manifest/).setInputFiles(manifest);
  await page.getByLabel(/k6 summary/).setInputFiles(k6);
  await page.getByLabel(/Prometheus exports/).setInputFiles(prometheus);
  await page.getByRole("button", { name: "Import and seal" }).click();
}

async function compare(page, baseline, candidate) {
  await page.goto("/analysis?workspace=demo&app=shop");
  await page.getByLabel(/Baseline/).fill(baseline);
  await page.getByLabel(/Candidate/).fill(candidate);
  await page.getByRole("button", { name: "Compare runs" }).click();
  await expect(page.locator("h1")).toHaveText("Comparison report");
}

async function download(page, name) {
  const waiting = page.waitForEvent("download");
  await page.getByRole("link", { name }).click();
  const file = await waiting;
  return { name: file.suggestedFilename(), bytes: fs.readFileSync(await file.path()) };
}

test.describe.serial("release comparison", () => {
  test.skip(!runs, "E2E_RUNS_DIR is set by scripts/e2e.sh");

  test("starts empty and points to the import", async ({ page }) => {
    await page.goto("/analysis");
    await expect(page.locator(".empty-title")).toHaveText("No load-test runs yet");
    await page.getByRole("link", { name: "Import the first run" }).click();
    await expect(page.locator("h1")).toHaveText("Import a load-test run");
  });

  test("imports two runs, compares, drills down and exports the same report", async ({ page, request }) => {
    const before = await (await request.get(`${backend}/v1/stats`)).json();
    for (const run of ["baseline", "candidate"]) {
      await importRun(page, files(run));
      await expect(page.locator(".alert-ok")).toContainText("Run sealed");
    }

    // The newest pair is suggested.
    await expect(page.getByLabel(/Baseline/)).toHaveValue("load-1.8.0@1");
    await expect(page.getByLabel(/Candidate/)).toHaveValue("load-1.9.0@1");
    await page.getByRole("button", { name: "Compare runs" }).click();
    await expect(page.locator(".alert-error .alert-title")).toHaveText("Regression detected");

    const metrics = page.getByRole("region", { name: "Metric comparison table" });
    const api = metrics.locator("tbody tr").filter({ hasText: "P99 latency" }).filter({ hasText: /^\s*shop\/api\s*P99/ });
    await expect(api).toContainText("45.00 ms");
    await expect(api).toContainText("85.00 ms");
    await expect(api).toContainText("+40.00 ms (+88.9%)");

    await page.getByRole("link", { name: "shop/mysql · Request rate" }).first().click();
    await expect(page).toHaveURL(/service=shop%2Fmysql#evidence$/);
    await expect(page.locator("#evidence")).toBeInViewport();
    await expect(page.locator("#evidence")).toContainText("+3000.0 rps (+66.7%)");
    await page.locator("#evidence .chip").filter({ hasText: "shop/recommend" }).click();
    await expect(page.locator("#evidence-title")).toHaveText("Evidence for shop/recommend");

    const digest = await page.locator("dt", { hasText: "Report digest" }).locator("+ dd").innerText();
    const json = await download(page, "Export JSON");
    expect(json.name).toMatch(/^report-[0-9a-f]{32}\.json$/);
    expect(`sha256:${createHash("sha256").update(json.bytes).digest("hex")}`).toBe(digest);
    const report = JSON.parse(json.bytes);
    await expect(page.locator(".badge").filter({ hasText: `${report.findings.length} lead(s)` })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: `1–25 of ${report.metrics.length}` })).toBeVisible();
    const markdown = await download(page, "Export Markdown");
    expect(markdown.name).toMatch(/\.md$/);
    expect(markdown.bytes.toString()).toContain(digest);
    expect(markdown.bytes.toString()).toContain("+88.9%");

    // Comparing again opens the identical report.
    const url = new URL(page.url()).searchParams.get("id");
    await compare(page, "load-1.8.0", "load-1.9.0");
    expect(new URL(page.url()).searchParams.get("id")).toBe(url);
    const again = await download(page, "Export JSON");
    expect(again.bytes.equals(json.bytes)).toBe(true);

    // The live graph is not involved.
    const after = await (await request.get(`${backend}/v1/stats`)).json();
    expect(after.graph.entities).toBe(before.graph.entities);
    expect(after.metrics.series).toBe(before.metrics.series);
  });

  test("a repeated import changes nothing and changed content conflicts", async ({ page }) => {
    await importRun(page, files("baseline"));
    await expect(page.locator(".alert-ok")).toContainText("already sealed");

    await importRun(page, { ...files("candidate"), k6: files("baseline").k6 });
    await expect(page.locator(".alert-warn, .alert-error").first()).toContainText("409 conflict");
    await expect(page.getByLabel(/Manifest/)).toBeVisible();
  });

  test("a different scenario gives reasons instead of a verdict", async ({ page }) => {
    const candidate = files("candidate");
    const manifest = JSON.parse(fs.readFileSync(candidate.manifest));
    manifest.header.run_id = "load-login";
    manifest.header.scenario.id = "login-storm";
    await importRun(page, {
      ...candidate,
      manifest: { name: "manifest.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(manifest)) },
    });
    await expect(page.locator(".alert-ok")).toContainText("Run sealed");
    await compare(page, "load-1.8.0", "load-login");
    await expect(page.locator(".alert-warn .alert-title").first()).toHaveText(
      "The runs are not comparable, so there is no verdict",
    );
    await expect(page.locator("main")).toContainText("Scenario differs: checkout-peak vs login-storm");
    await expect(page.locator("main")).not.toContainText("Regression detected");
  });

  test("unknown reports are errors and the report fits a phone", async ({ page }) => {
    const missing = await page.goto("/analysis/report?workspace=demo&app=shop&id=unknown");
    expect(missing.status()).toBe(404);
    await expect(page.locator("main")).toContainText("404 not_found");

    await page.setViewportSize({ width: 390, height: 844 });
    await compare(page, "load-1.8.0", "load-1.9.0");
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    expect(overflow).toBeLessThanOrEqual(1);
  });
});
