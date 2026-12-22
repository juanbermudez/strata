import { mkdir, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import { parseArgs } from "node:util";
import { withChrome } from "./cdp_driver.mjs";
import { serveBundle } from "./serve_bundle.mjs";

export async function runCell(browser, route, measure) {
  if (browser === "firefox") {
    return { hold: true, reason: "Firefox is not installed on host (G1.1 disposition)" };
  }
  if (browser === "safari") {
    return { hold: true, reason: "Safari requires safaridriver with Remote Automation enabled (G1.1 disposition)" };
  }
  if (browser !== "chrome") throw new Error("Unsupported browser " + browser);
  const { STRATA_WEB_BUNDLE_DIR: dir, STRATA_WEB_URL: base } = process.env;
  const server = dir || !base ? await serveBundle(dir || undefined) : null;
  try {
    const url = new URL(server?.url ?? base);
    url.hash = route;
    const result = await withChrome(server?.receipts, page => measure(page, url.href));
    if (result.consoleErrors.length) return { ...result, ok: false, hold: false, reason: "CDP reported errors" };
    return result;
  } finally {
    await server?.close();
  }
}

export async function navigate(page, url) {
  await page.goto(url);
  await page.waitForFunction(() => window.__strataTrace?.ready || window.__strataTrace?.error);
  const error = await page.evaluate(() => window.__strataTrace.error);
  if (error) throw new Error(error);
}

async function smoke(page, url) {
  await navigate(page, url);
  return page.evaluate(() => {
    const { timer_source, format, on_submitted_work_done } = window.__strataTrace;
    const result = { ok: on_submitted_work_done === 0, timer_source, format, on_submitted_work_done };
    if (result.ok && performance.memory === undefined) {
      return { ...result, ok: false, hold: true, reason: "performance.memory is unavailable" };
    }
    return result;
  });
}

function list(value) {
  const items = value.split(",").map(item => item.trim());
  if (items.includes("")) throw new Error("Empty browser or route");
  return items;
}

export function cellStatus(result) {
  return result.hold ? "HOLD" : result.ok ? "PASS" : "FAIL";
}

export async function runMatrix(defaultRoutes, measure) {
  const string = { type: "string" };
  const { values } = parseArgs({ options: {
    browsers: string, routes: string, route: string, out: string,
  } });
  const browsers = list(values.browsers ?? "chrome,firefox,safari");
  const routes = list(values.routes ?? values.route ?? defaultRoutes);
  const matrix = [];
  for (const browser of browsers) {
    for (const route of routes) {
      try {
        const result = await runCell(browser, route, measure);
        matrix.push({ browser, route, ...result, status: cellStatus(result) });
      } catch (error) {
        matrix.push({ browser, route, status: "FAIL", timer_source: null, reason: error.message });
      }
    }
  }
  const status = matrix.some(row => row.status === "FAIL") ? "FAIL"
    : matrix.some(row => row.status === "HOLD") ? "HOLD" : "PASS";
  const json = JSON.stringify({ status, browsers, routes, matrix }, null, 2) + "\n";
  if (values.out) {
    await mkdir(dirname(values.out), { recursive: true });
    await writeFile(values.out, json);
  } else {
    process.stdout.write(json);
  }
  if (status !== "PASS") process.exitCode = 1;
}

if (import.meta.main) await runMatrix("boot", smoke);
