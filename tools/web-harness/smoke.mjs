import { mkdir, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import { parseArgs } from "node:util";
import config from "./playwright.config.mjs";

async function runCell(browser, route, measure) {
  if (browser === "safari") {
    throw new Error("Safari requires a safaridriver session with Remote Automation enabled");
  }
  const project = config.projects.find(p => p.name === browser);
  if (!project) throw new Error(`Unsupported browser ${browser}`);
  const { browserName, channel } = project.use;
  const playwright = await import("playwright");
  const engine = await playwright[browserName].launch({ channel, timeout: config.timeout });
  try {
    const page = await engine.newPage(config.use);
    page.setDefaultTimeout(config.timeout);
    await page.addInitScript(() => {
      if (!window.GPUQueue) return;
      GPUQueue.prototype.onSubmittedWorkDone = () => {
        window.__strataTrace.on_submitted_work_done++;
        throw new Error("GPU queue completion request blocked");
      };
    });
    const url = new URL(config.use.baseURL);
    url.hash = route;
    return await measure(page, url.href);
  } finally {
    await engine.close();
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
    return { ok: on_submitted_work_done === 0, timer_source, format, on_submitted_work_done };
  });
}

function list(value) {
  const items = value.split(",").map(item => item.trim());
  if (items.includes("")) throw new Error("Empty browser or route");
  return items;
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
        matrix.push({ browser, route, status: result.ok ? "PASS" : "FAIL", ...result });
      } catch (error) {
        matrix.push({ browser, route, status: "HOLD", timer_source: null, reason: error.message });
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
