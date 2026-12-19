// Playwright configuration for the NetChronicle Console browser tests.
//
// The tests run against a real backend + frontend stack started by
// scripts/e2e.sh (or scripts/stack.sh up). They use the system Chrome
// (`channel: "chrome"`), so no browser download is required.
import { defineConfig } from "@playwright/test";

const baseURL = process.env.E2E_BASE_URL || "http://127.0.0.1:3099";
// When the stack runs with NC_API_TOKEN, the console process must hold the same
// token server-side. These headers are sent to the console (which ignores any
// client Authorization header) and to direct backend APIRequestContext calls,
// so auth-enabled e2e runs work without changing the specs. Browser requests
// to the console are same-origin and pass the CSRF guard either way.
const authToken = process.env.NC_API_TOKEN;
const extraHTTPHeaders = authToken ? { Authorization: `Bearer ${authToken}` } : undefined;

export default defineConfig({
  testDir: "./tests",
  outputDir: "./test-results",
  timeout: 45_000,
  expect: { timeout: 8_000 },
  fullyParallel: false,
  workers: 1,
  retries: 0,
  reporter: [["list"]],
  use: {
    channel: "chrome",
    headless: true,
    baseURL,
    viewport: { width: 1440, height: 900 },
    locale: "en-US",
    timezoneId: "UTC",
    actionTimeout: 10_000,
    navigationTimeout: 20_000,
    ...(extraHTTPHeaders ? { extraHTTPHeaders } : {}),
    screenshot: "only-on-failure",
    trace: "retain-on-failure",
  },
  projects: [
    {
      name: "chromium-chrome",
      use: { channel: "chrome" },
    },
  ],
});
