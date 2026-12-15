// Captures documentation screenshots from a fresh seeded stack and checks that
// no page logs console errors or failed requests.
import { test, expect } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";

const K = (steps) => new Date((1705314600 + steps * 30) * 1000).toISOString().replace(".000Z", "Z");
const q = (params) => new URLSearchParams(params).toString();
const outDir = path.resolve(process.cwd(), "../docs/screenshots");

const pages = [
  ["home-light", "/", 1440, 900],
  [
    "graph-asof-metrics",
    `/graph?${q({ mode: "as-of", t: K(5), metrics: "1", mfrom: K(0), mto: K(20) })}`,
    1440,
    900,
  ],
  ["graph-diff", `/graph?${q({ mode: "diff", t1: K(5), t2: K(17) })}`, 1440, 900],
  [
    "traverse-t2",
    `/traverse?${q({
      start: "container:docker://api-7d9",
      at: K(8),
      wfrom: K(0),
      wto: K(10),
      max_depth: "2",
      direction: "out",
      rel_types: "calls",
      metric: "rps",
      agg: "avg",
      op: ">=",
      value: "180",
    })}`,
    1440,
    900,
  ],
  [
    "path-p2",
    `/path?${q({
      src: "container:docker://api-7d9",
      dst: "container:docker://db-1",
      at: K(5),
      wfrom: K(0),
      wto: K(10),
      max_depth: "8",
      direction: "out",
      weight: "metric",
      metric: "latency_p99",
      agg: "avg",
    })}`,
    1440,
    900,
  ],
  [
    "history-api7d9",
    `/history?${q({ kind: "container", key: "docker://api-7d9", from: "1705314600000000", to: "1705315200000000" })}`,
    1440,
    900,
  ],
  [
    "metrics-rps",
    `/metrics?${q({
      id: "1",
      name: "rps",
      from: "1705314600000000",
      to: "1705315200000000",
      names: "rps,latency_p99,error_count",
      src: "container:docker://api-7d9",
      dst: "container:docker://db-1",
      type: "calls",
    })}`,
    1440,
    900,
  ],
  ["changes", `/changes?${q({ since: "0", limit: "100" })}`, 1440, 900],
  ["write", "/write", 1440, 900],
  ["jobs", "/jobs", 1440, 900],
  ["api", "/api", 1440, 900],
];

test.describe("documentation screenshots", () => {
  test("captures the main console pages without console errors", async ({ page }) => {
    fs.mkdirSync(outDir, { recursive: true });
    const errors = [];
    page.on("console", (message) => {
      if (message.type() === "error") errors.push(message.text());
    });
    page.on("pageerror", (error) => errors.push(String(error)));
    page.on("response", (response) => {
      if (response.status() >= 400) errors.push(`${response.status()} ${response.url()}`);
    });
    for (const [name, url, width, height] of pages) {
      await page.setViewportSize({ width, height });
      const response = await page.goto(url, { waitUntil: "networkidle" });
      expect(response.status(), `status for ${url}`).toBe(200);
      await page.screenshot({ path: path.join(outDir, `${name}.png`), fullPage: true });
    }
    expect(errors).toEqual([]);
  });

  test("captures the dark theme and mobile navigation", async ({ page, context }) => {
    fs.mkdirSync(outDir, { recursive: true });
    const base = process.env.E2E_BASE_URL || "http://127.0.0.1:3099";
    await context.addCookies([{ name: "theme", value: "dark", url: base }]);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto("/", { waitUntil: "networkidle" });
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    await page.screenshot({ path: path.join(outDir, "home-dark.png"), fullPage: true });
    await page.goto(
      `/graph?${q({ mode: "as-of", t: K(5), metrics: "1", mfrom: K(0), mto: K(20) })}`,
      { waitUntil: "networkidle" },
    );
    await page.screenshot({ path: path.join(outDir, "graph-asof-dark.png"), fullPage: true });

    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto("/", { waitUntil: "networkidle" });
    await page.screenshot({ path: path.join(outDir, "mobile-home.png"), fullPage: true });
    await page.locator(".menu-button").click();
    await expect(page.locator("#mobile-nav")).toHaveAttribute("open", "");
    await page.screenshot({ path: path.join(outDir, "mobile-nav.png") });
  });
});
