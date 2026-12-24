// Shell, overview, theme, mobile navigation, accessibility basics and 404.
import { test, expect } from "@playwright/test";

const K = (steps) => {
  const base = 1705314600;
  return new Date((base + steps * 30) * 1000).toISOString().replace(".000Z", "Z");
};

test.describe("console shell and overview", () => {
  test("overview renders shell, health, seeded stats and demo shortcuts", async ({ page }) => {
    const response = await page.goto("/");
    expect(response.status()).toBe(200);
    await expect(page).toHaveTitle("Operations overview · NetChronicle Console");
    await expect(page.locator("h1")).toHaveText("Operations overview");
    await expect(page.locator(".sidebar")).toBeVisible();
    await expect(page.locator(".topbar-status")).toContainText("Engine ok");
    await expect(page.locator(".topbar-crumb")).toContainText("NetChronicle");
    await expect(page.locator(".topbar-crumb")).toContainText("Overview");
    await expect(page.locator(".sidebar .nav-item[aria-current='page']")).toHaveText("Overview");
    // NC-021 health card: liveness, readiness, storage check and shutdown state.
    await expect(page.locator(".health-list")).toContainText("Liveness");
    await expect(page.locator(".health-list")).toContainText("Readiness");
    await expect(page.locator(".health-list")).toContainText("Storage check");
    await expect(page.locator(".health-list")).toContainText("Shutting down");
    await expect(page.locator("main")).toContainText("missing segments: none");

    const stats = await page.locator(".stat-card").evaluateAll((elements) =>
      Object.fromEntries(
        elements.map((element) => [
          element.querySelector(".stat-label")?.textContent?.trim(),
          element.querySelector(".stat-value")?.textContent?.replace(/\s+/g, " ").trim(),
        ]),
      ),
    );
    expect(stats["Entities"]).toContain("5");
    expect(stats["Relations"]).toContain("7");
    expect(stats["Versions"]).toContain("20");
    expect(stats["Metric series"]).toContain("21");
    expect(stats["Points ingested"]).toContain("372");
    await expect(page.locator(".stat-card").filter({ hasText: "Versions" })).toContainText(
      "14 anchors · 70.0% full snapshots · 4 absent markers",
    );

    await expect(page.getByRole("heading", { name: "Demo timeline shortcuts" })).toBeVisible();
    await expect(page.locator(".scenario-grid .scenario-link").first()).toBeVisible();
    const links = await page.locator(".scenario-grid .scenario-link").allTextContents();
    for (const expected of [
      "Before the failure",
      "While api-7d9 is gone",
      "After restart and failover",
      "Diff the two states",
      "Traverse with rps ≥ 180",
      "Metric-weighted path",
      "Failover route",
      "api-7d9 version history",
      "rps on api-7d9 → db-1",
    ]) {
      expect(links.join(" | ")).toContain(expected);
    }

    // Following a shortcut carries the valid time into the graph explorer.
    await page.getByRole("link", { name: /Before the failure/ }).click();
    await expect(page.locator("h1")).toHaveText("Graph explorer");
    const url = new URL(page.url());
    expect(url.searchParams.get("mode")).toBe("as-of");
    expect(url.searchParams.get("t")).toBe(K(5));
    await expect(page.locator(".badge").filter({ hasText: "AS OF 2024-01-15 10:32:30 UTC" })).toBeVisible();
    await expect(page.locator(".badge").filter({ hasText: "5 nodes · 6 edges" })).toBeVisible();
  });

  test("every sidebar destination renders its page with a single h1", async ({ page }) => {
    const destinations = [
      ["/", "Operations overview"],
      ["/graph", "Graph explorer"],
      ["/changes", "Change feed"],
      ["/traverse", "Traverse"],
      ["/path", "Path finder"],
      ["/analysis", "Release comparison"],
      ["/history", "Entity history"],
      ["/metrics", "Relation metrics"],
      ["/write", "Write studio"],
      ["/jobs", "Jobs & workers"],
      ["/api", "API reference"],
    ];
    for (const [path, heading] of destinations) {
      const response = await page.goto(path);
      expect(response.status(), `status for ${path}`).toBe(200);
      await expect(page.locator("h1")).toHaveCount(1);
      await expect(page.locator("h1")).toHaveText(heading);
      await expect(page.locator("main#main")).toBeVisible();
      await expect(page.locator("nav.sidebar-nav").first()).toBeVisible();
    }
  });

  test("theme menu switches System / Light / Dark and persists via cookie", async ({ page }) => {
    await page.goto("/");
    const html = page.locator("html");
    await expect(html).not.toHaveAttribute("data-theme", /.*/);

    await page.locator("[data-theme-menu] summary").click();
    await expect(page.locator(".theme-menu-list")).toBeVisible();
    await page.getByRole("button", { name: "Dark" }).click();
    await expect(html).toHaveAttribute("data-theme", "dark");
    await expect(page.locator("[data-theme-menu] summary")).toHaveAttribute("aria-label", "Colour theme: Dark");

    // Persisted across a reload via the theme cookie.
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    expect((await page.context().cookies()).some((cookie) => cookie.name === "theme" && cookie.value === "dark")).toBe(true);

    // Light override.
    await page.locator("[data-theme-menu] summary").click();
    await page.getByRole("button", { name: "Light" }).click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "light");

    // Back to System removes the override.
    await page.locator("[data-theme-menu] summary").click();
    await page.getByRole("button", { name: "System" }).click();
    await expect(page.locator("html")).not.toHaveAttribute("data-theme", /.*/);
    expect((await page.context().cookies()).some((cookie) => cookie.name === "theme")).toBe(false);
  });

  test("mobile navigation opens as a modal dialog, closes on Escape and on navigation", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto("/");
    await expect(page.locator(".sidebar")).toBeHidden();
    const menuButton = page.locator(".menu-button");
    await expect(menuButton).toBeVisible();

    await menuButton.click();
    const dialog = page.locator("#mobile-nav");
    await expect(dialog).toHaveAttribute("open", "");
    await expect(dialog.getByRole("link", { name: "Graph explorer" })).toBeVisible();

    // Escape closes the native dialog and focus returns to the trigger.
    await page.keyboard.press("Escape");
    await expect(dialog).not.toHaveAttribute("open", "");
    await expect(menuButton).toBeFocused();

    await menuButton.click();
    await expect(dialog).toHaveAttribute("open", "");
    await dialog.getByRole("link", { name: "Graph explorer" }).click();
    await expect(page).toHaveURL(/\/graph$/);
    await expect(page.locator("h1")).toHaveText("Graph explorer");
    await expect(dialog).not.toHaveAttribute("open", "");

    // No page-level horizontal overflow on a phone viewport.
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    expect(overflow).toBeLessThanOrEqual(1);
    await page.goto("/");
    const homeOverflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    expect(homeOverflow).toBeLessThanOrEqual(1);
    await page.screenshot({ path: "test-results/screenshots/mobile-home.png", fullPage: true });
  });

  test("keyboard basics: skip link, one h1, labelled controls, table captions", async ({ page }) => {
    await page.goto("/graph?mode=as-of&t=" + encodeURIComponent(K(5)));
    // Skip link is the first focusable element and moves focus to <main>.
    await page.keyboard.press("Tab");
    const focused = await page.evaluate(() => document.activeElement?.className);
    expect(focused).toContain("skip-link");
    await page.keyboard.press("Enter");
    await expect(page.locator("#main")).toBeFocused();

    // Every form control has an associated label.
    const unlabeled = await page.evaluate(() => {
      const controls = [...document.querySelectorAll("input, select, textarea")].filter(
        (element) => element.type !== "hidden",
      );
      return controls.filter((element) => {
        if (element.getAttribute("aria-label")) return false;
        if (element.id && document.querySelector(`label[for="${CSS.escape(element.id)}"]`)) return false;
        if (element.closest("label")) return false;
        return true;
      }).length;
    });
    expect(unlabeled).toBe(0);

    // Tables are named, scoped and scrollable regions.
    const nodeRegion = page.getByRole("region", { name: "Nodes table" });
    await expect(nodeRegion).toBeVisible();
    await expect(nodeRegion).toHaveAttribute("tabindex", "0");
    await expect(nodeRegion.locator("table caption")).toHaveCount(1);
    await expect(nodeRegion.locator("thead th[scope='col']")).toHaveCount(6);
    await expect(nodeRegion.locator("tbody th[scope='row']")).toHaveCount(5);
  });

  test("unknown routes render the branded 404 inside the shell", async ({ page }) => {
    const response = await page.goto("/not-a-real-page");
    expect(response.status()).toBe(404);
    await expect(page.locator("h1")).toHaveText("This page is not in the chronicle");
    await expect(page.locator(".sidebar")).toBeVisible();
    await expect(page.getByRole("link", { name: "Open overview" })).toBeVisible();
    await page.getByRole("link", { name: "Open overview" }).click();
    await expect(page.locator("h1")).toHaveText("Operations overview");
  });

  test("invalid query parameters return a styled 400 and preserve the form", async ({ page }) => {
    const response = await page.goto("/graph?mode=as-of&limit=0");
    expect(response.status()).toBe(400);
    await expect(page.locator(".alert-warn")).toContainText("Check the query fields");
    await expect(page.locator(".alert-warn")).toContainText("limit must be at least 1");
    // The form still holds the bad value so it can be fixed.
    await expect(page.locator("#graph-limit")).toHaveValue("0");
    await page.locator("#graph-limit").fill("50");
    await page.locator("#graph-t").fill("2024-01-15T10:32:30Z");
    await page.getByRole("button", { name: "Run query" }).click();
    await expect(page.locator(".badge").filter({ hasText: "5 nodes · 6 edges" })).toBeVisible();
  });

  test("backend validation errors are rendered with Retry and the backend message", async ({ page }) => {
    await page.goto("/graph?mode=as-of");
    await page.locator("#graph-t").fill("not-a-time");
    const [response] = await Promise.all([
      page.waitForResponse((res) => res.url().includes("/graph?") && res.request().method() === "GET"),
      page.getByRole("button", { name: "Run query" }).click(),
    ]);
    expect(response.status()).toBe(400);
    const alert = page.locator(".alert-warn");
    await expect(alert).toContainText("cannot parse timestamp");
    await expect(alert).toContainText("400 invalid_argument");
    await expect(page.getByRole("link", { name: "Retry" })).toBeVisible();
  });
});
