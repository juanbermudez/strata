import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { sha256 } from "./serve_bundle.mjs";

async function poll(read, timeout, message) {
  const deadline = Date.now() + timeout;
  do {
    const value = await read();
    if (value) return value;
    await delay(50);
  } while (Date.now() < deadline);
  throw new DOMException(message, "TimeoutError");
}

async function connect(url, receive) {
  const socket = new WebSocket(url);
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(new Error("CDP connection timed out"));
      socket.close();
    }, 8000);
    socket.onopen = () => { clearTimeout(timer); resolve(); };
    socket.onerror = () => { clearTimeout(timer); reject(new Error("CDP connection failed")); };
  });
  let id = 0;
  const pending = new Map();
  socket.onclose = () => {
    for (const finish of pending.values()) finish({ error: { message: "CDP disconnected" } });
  };
  socket.onmessage = event => {
    const message = JSON.parse(event.data);
    if (message.id) pending.get(message.id)?.(message);
    else receive(message.method, message.params);
  };
  return {
    close: () => socket.close(),
    call(method, params = {}) {
      return new Promise((resolve, reject) => {
        const key = ++id;
        const timer = setTimeout(() => {
          pending.delete(key);
          reject(new Error(method + " timed out"));
        }, 30_000);
        pending.set(key, ({ error, result }) => {
          clearTimeout(timer);
          pending.delete(key);
          if (error) reject(new Error(method + ": " + error.message));
          else resolve(result);
        });
        socket.send(JSON.stringify({ id: key, method, params }));
      });
    },
  };
}

function header(headers, name) {
  return Object.entries(headers).find(([key]) => key.toLowerCase() === name)?.[1];
}

// loadingFinished includes response headers. Never use Resource Timing's synthetic
// 300-byte overhead. Only HTTP/1.x exposes uncompressed header lines to CDP.
export async function measureResponse(row, call, receipts) {
  const { requestId, request, response, encodedDataLength, headersText, requestHeaders } = row;
  const url = new URL(request.url);
  if (response?.status !== 200 || !/^http\/1\.[01]$/.test(response.protocol)
      || !Number.isSafeInteger(encodedDataLength) || response.fromDiskCache || response.fromServiceWorker) {
    throw new Error("Missing uncached HTTP/1.x response for " + url.href);
  }
  const local = receipts?.get(header(response.headers, "x-strata-request"));
  if (receipts && (!local || local.path !== url.pathname)) throw new Error("Missing server receipt for " + url.href);
  const length = header(response.headers, "content-length");
  const headerBytes = headersText && Buffer.byteLength(headersText, "latin1");
  const transferBytes = local?.wireBytes ?? (length === undefined ? encodedDataLength - headerBytes : Number(length));
  const responseBytes = encodedDataLength - transferBytes;
  if (!Number.isSafeInteger(transferBytes) || transferBytes < 0 || responseBytes <= 0
      || (headerBytes && responseBytes !== headerBytes) || (length !== undefined && Number(length) !== transferBytes)) {
    throw new Error("Inconsistent HTTP lengths for " + url.href);
  }
  let requestBytes = local?.requestBytes;
  let digest = local?.sha256;
  if (!local) {
    if (!requestHeaders) throw new Error("Missing request headers for " + url.href);
    const lines = [request.method + " " + url.pathname + url.search + " " + response.protocol.toUpperCase()];
    for (const [key, value] of Object.entries(requestHeaders)) lines.push(key + ": " + value);
    requestBytes = Buffer.byteLength(lines.join("\r\n") + "\r\n\r\n", "latin1");
    const { body, base64Encoded } = await call("Network.getResponseBody", { requestId });
    digest = sha256(Buffer.from(body, base64Encoded ? "base64" : "utf8"));
  }
  return {
    requestId, encodedDataLength, transferBytes, contentEncoding: header(response.headers, "content-encoding") ?? "identity",
    requestHeaderBytes: requestBytes, responseHeaderBytes: responseBytes,
    framingBytes: requestBytes + responseBytes, sha256: digest,
  };
}

export function captureNetwork(receipts) {
  const requests = new Map();
  const errors = [];
  function receive(method, params = {}) {
    if ((method === "Runtime.consoleAPICalled" && ["error", "assert"].includes(params.type))
        || method === "Runtime.exceptionThrown" || (method === "Log.entryAdded" && params.entry.level === "error")) {
      errors.push({ method, params });
    }
    const { requestId } = params;
    if (!requestId || !method.startsWith("Network.")) return;
    // ExtraInfo may arrive before the matching request/response event.
    const row = requests.get(requestId) ?? { requestId };
    requests.set(requestId, row);
    switch (method) {
      case "Network.requestWillBeSent":
        if (params.redirectResponse) errors.push({ method, error: "Unexpected redirect", requestId });
        Object.assign(row, { request: params.request, start: params.timestamp, wall: params.wallTime });
        break;
      case "Network.requestWillBeSentExtraInfo": row.requestHeaders = params.headers; break;
      case "Network.responseReceivedExtraInfo": row.headersText = params.headersText; break;
      case "Network.responseReceived": row.response = params.response; break;
      case "Network.loadingFinished":
        row.end = params.timestamp;
        row.encodedDataLength = params.encodedDataLength;
        break;
      case "Network.loadingFailed": errors.push({ method, params }); break;
    }
  }

  async function snapshot(call, transfers, cutoff) {
    const rows = [...requests.values()].filter(r => /^https?:/.test(r.request?.url));
    // Join by occurrence, never by URL alone. Capture before triggering recovery.
    rows.sort((a, b) => a.start - b.start);
    for (const transfer of transfers) {
      const index = rows.findIndex(r => r.request.url.split("#")[0] === transfer.url);
      if (index < 0) throw new Error("Missing CDP request for " + transfer.url);
      const [row] = rows.splice(index, 1);
      await poll(() => row.end !== undefined, 3000, "Incomplete response for " + transfer.url);
      Object.assign(transfer, await measureResponse(row, call, receipts));
    }
    for (const row of rows) {
      if ((row.wall + row.end - row.start) * 1000 <= cutoff) {
        throw new Error("Incomplete transfer snapshot: " + row.request.url);
      }
    }
  }
  return { receive, errors, snapshot };
}

async function clickCanvas(call) {
  const { root } = await call("DOM.getDocument");
  const { nodeId } = await call("DOM.querySelector", { nodeId: root.nodeId, selector: "canvas" });
  if (!nodeId) throw new Error("Missing canvas");
  await call("DOM.scrollIntoViewIfNeeded", { nodeId });
  const { model: { content } } = await call("DOM.getBoxModel", { nodeId });
  const { cssVisualViewport: { clientWidth, clientHeight } } = await call("Page.getLayoutMetrics");
  const x = (Math.max(0, content[0]) + Math.min(clientWidth, content[4])) / 2;
  const y = (Math.max(0, content[1]) + Math.min(clientHeight, content[5])) / 2;
  for (const type of ["mousePressed", "mouseReleased"]) {
    await call("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
  }
}

export async function withChrome(receipts, run) {
  const profile = await mkdtemp(join(tmpdir(), "strata-chrome-"));
  const chrome = process.env.STRATA_CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
  const child = spawn(chrome, [
    "--headless=new", "--enable-unsafe-webgpu", "--remote-debugging-port=0", "--user-data-dir=" + profile,
    "--no-first-run", "--no-default-browser-check", "--disable-background-networking", "--no-proxy-server",
    "--disable-component-update", "--disable-sync", "--disable-breakpad", "about:blank",
  ], { stdio: "ignore" });
  const closed = new Promise(resolve => child.once("close", () => resolve(true)));
  let launchError;
  child.on("error", error => { launchError = error; });
  let tab;
  const stop = async () => {
    tab?.close();
    child.kill("SIGTERM");
    if (!await Promise.race([closed, delay(2500, false, { ref: false })])) child.kill("SIGKILL");
    await closed;
    await rm(profile, { recursive: true, force: true, maxRetries: 4 });
  };
  let closing;
  const cleanup = () => closing ??= stop();
  const interrupt = async signal => {
    await cleanup();
    process.kill(process.pid, signal);
  };
  process.once("SIGTERM", interrupt);
  process.once("SIGINT", interrupt);
  try {
    const port = await poll(async () => {
      if (launchError) throw launchError;
      if (child.exitCode !== null) throw new Error("Chrome exited before CDP startup");
      const active = await readFile(join(profile, "DevToolsActivePort"), "utf8").catch(() => "");
      return active.match(/^(\d+)\n/)?.[1];
    }, 15_000, "Chrome did not publish a CDP port");
    const address = await poll(async () => {
      const tabs = await (await fetch("http://127.0.0.1:" + port + "/json/list", {
        signal: AbortSignal.timeout(8000),
      })).json();
      return tabs.find(t => t.type === "page" && t.url === "about:blank")?.webSocketDebuggerUrl;
    }, 8000, "Chrome did not open a blank page");
    const network = captureNetwork(receipts);
    let loaded = false;
    tab = await connect(address, (method, params) => {
      if (method === "Page.loadEventFired") loaded = true;
      network.receive(method, params);
    });
    const { call } = tab;
    for (const domain of ["Page", "Runtime", "Log", "DOM", "Network"]) await call(domain + ".enable");
    await call("Network.setCacheDisabled", { cacheDisabled: true });
    await call("Network.setBypassServiceWorker", { bypass: true });
    await call("Page.addScriptToEvaluateOnNewDocument", { source: `
      if (window.GPUQueue) GPUQueue.prototype.onSubmittedWorkDone = () => {
        window.__strataTrace.on_submitted_work_done++;
        throw new Error("GPU queue completion request blocked");
      };` });
    async function evaluate(expr) {
      const expression = typeof expr === "function" ? "(" + expr + ")()" : expr;
      const { result, exceptionDetails } = await call("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
      if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
      return result.value;
    }
    const page = {
      evaluate, clickCanvas: () => clickCanvas(call),
      snapshot: (rows, cutoff) => network.snapshot(call, rows, cutoff),
      waitForFunction: (fn, _, { timeout = 30_000 } = {}) => poll(() => evaluate(fn), timeout, "Page timed out"),
      async goto(url) {
        loaded = false;
        const { errorText } = await call("Page.navigate", { url });
        if (errorText) throw new Error(errorText);
        await poll(() => loaded, 30_000, "Page load timed out");
      },
    };
    try {
      const result = await run(page);
      return { ...result, consoleErrors: network.errors };
    } catch (error) {
      return { ok: false, reason: error.message, consoleErrors: network.errors };
    }
  } finally {
    await cleanup();
    process.off("SIGTERM", interrupt);
    process.off("SIGINT", interrupt);
  }
}
