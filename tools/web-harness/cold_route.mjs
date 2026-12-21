import { createHash } from "node:crypto";
import { evaluateColdRouteLedger } from "./ledger.mjs";
import { navigate, runMatrix } from "./smoke.mjs";

async function waitForEvidence(page, condition) {
  try {
    await page.waitForFunction(condition, null, { timeout: 10_000 });
  } catch (error) {
    // Missing evidence is a ledger failure. Keep the rest of the receipt.
    if (error.name !== "TimeoutError") throw error;
  }
}

export async function coldRoute(page, url) {
  const responses = new Map();
  page.on("response", response => {
    const key = response.url();
    if (!responses.has(key)) responses.set(key, []);
    responses.get(key).push(response);
  });
  await navigate(page, url);
  await page.locator("canvas").click();
  await waitForEvidence(page, () => window.__strataTrace.firstInputFate);
  const { manifest, transfers, firstInputFate, timeOrigin } = await page.evaluate(() => {
    const { manifest, transfers, firstInputFate } = window.__strataTrace;
    return { manifest, transfers, firstInputFate, timeOrigin: performance.timeOrigin };
  });

  // Match one response per occurrence. Use encoded network sizes for budgets,
  // decoded product bytes for identity, and exclude recovery requests.
  for (const row of transfers) {
    const response = responses.get(row.url)?.shift();
    if (!response?.ok()) {
      row.sha256 = null;
      continue;
    }
    const body = await response.body();
    const sizes = await response.request().sizes();
    row.sha256 = createHash("sha256").update(body).digest("hex");
    row.transferBytes = sizes.responseBodySize;
    row.framingBytes = sizes.requestHeadersSize + sizes.responseHeadersSize;
  }
  // Resource Timing can drop entries when its buffer fills.
  for (const remaining of responses.values()) {
    for (const response of remaining) {
      const { startTime, responseEnd } = response.request().timing();
      if (firstInputFate && responseEnd >= 0 && startTime + responseEnd <= timeOrigin + firstInputFate.elapsedMs) {
        throw new Error(`Incomplete transfer snapshot: ${response.url()}`);
      }
    }
  }

  await page.evaluate(() => window.__strataTrace.forceLoss());
  await waitForEvidence(page, () => {
    const trace = window.__strataTrace;
    return trace.loss.recovered || trace.error;
  });
  const trace = await page.evaluate(() => {
    const { timer_source, format, loss, error, peak_gpu_bytes, wasm_heap_bytes,
      js_heap_bytes, on_submitted_work_done } = window.__strataTrace;
    return { timer_source, format, loss, error, peak_gpu_bytes, wasm_heap_bytes,
      js_heap_bytes, on_submitted_work_done };
  });
  return {
    timer_source: trace.timer_source, format: trace.format, error: trace.error,
    ...evaluateColdRouteLedger({ ...trace, transfers, firstInputFate, lossCheck: true }, manifest),
  };
}

if (import.meta.main) await runMatrix("negotiated,empty", coldRoute);
