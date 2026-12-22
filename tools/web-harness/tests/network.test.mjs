import assert from "node:assert/strict";
import { mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { brotliCompressSync } from "node:zlib";
import { captureNetwork, measureResponse, withChrome } from "../cdp_driver.mjs";
import { coldRoute } from "../cold_route.mjs";
import { evaluateColdRouteLedger } from "../ledger.mjs";
import { serveBundle, sha256 } from "../serve_bundle.mjs";
import { cellStatus, runCell } from "../smoke.mjs";

test("loopback serves validated Brotli, a decoded manifest lock, raw fallback and exact MIME types", async t => {
  const dir = await mkdtemp(join(tmpdir(), "strata-http-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const raw = Buffer.from(JSON.stringify({ assets: [], padding: "a".repeat(4000) }));
  const br = brotliCompressSync(raw);
  await writeFile(join(dir, "manifest.json"), raw);
  await writeFile(join(dir, "manifest.json.br"), br);
  const server = await serveBundle(dir);
  t.after(() => server.close());
  for (const encoding of ["br", "identity", "br;q=0"]) {
    const res = await fetch(server.url + "manifest.json", { headers: { "Accept-Encoding": encoding } });
    assert.equal(res.headers.get("content-encoding"), encoding === "br" ? "br" : null);
    assert.equal(res.headers.get("cache-control"), "no-store");
    assert.equal(res.headers.get("content-type"), "application/json");
    assert.equal(res.headers.get("x-strata-product"), "manifest@" + sha256(raw));
    const receipt = server.receipts.get(res.headers.get("x-strata-request"));
    assert.equal(receipt.wireBytes, encoding === "br" ? br.length : raw.length);
    assert.equal(Number(res.headers.get("content-length")), receipt.wireBytes);
    assert.deepEqual(Buffer.from(await res.arrayBuffer()), raw);
  }
  assert.equal(server.receipts.size, 3);
  for (const [ext, mime] of Object.entries({
    html: "text/html", js: "text/javascript", mjs: "text/javascript", wasm: "application/wasm",
    ktx2: "image/ktx2", str2: "application/octet-stream", ttf: "font/ttf", woff2: "font/woff2",
  })) {
    await writeFile(join(dir, "index." + ext), raw);
    const res = await fetch(server.url + (ext === "html" ? "" : "index." + ext));
    assert.equal(res.headers.get("content-type").split(";")[0], mime);
    await res.arrayBuffer();
  }
  await writeFile(join(dir, "manifest.json"), "changed");
  assert.equal((await fetch(server.url + "manifest.json", { headers: { "Accept-Encoding": "br" } })).status, 500);
  assert.equal((await fetch(server.url + "manifest.json.br")).status, 404);
});

const url = "http://127.0.0.1/strata.wasm";
const raw = Buffer.alloc(3000, 11);
const digest = sha256(raw);
const wireBytes = brotliCompressSync(raw).length;
const manifest = { contentEncoding: "br", assets: [{ url, asset_id: "runtime", product: "runtime@" + digest, category: "wasm_brotli", wireBytes }] };
const firstInputFate = { tick: 1, elapsedMs: 20, action: "activate", fateOrdinal: 0 };
const trace = { firstInputFate, on_submitted_work_done: 0, wasm_heap_bytes: 100, peak_gpu_bytes: 50 };
const headersText = "HTTP/1.1 200 OK\r\nContent-Encoding: br\r\nContent-Length: " + wireBytes + "\r\n\r\n";

test("CDP accounts per occurrence, separates HTTP framing and joins decoded SHA-256", async () => {
  const receipts = new Map();
  const { receive, snapshot } = captureNetwork(receipts);
  const transfers = [];
  for (const [i, id] of ["a", "b"].entries()) {
    receipts.set(id, { path: "/strata.wasm", requestBytes: 80 + i, wireBytes, sha256: digest });
    const send = (method, data) => receive("Network." + method, { requestId: id, ...data });
    send("requestWillBeSent", { request: { url }, timestamp: i, wallTime: i });
    send("responseReceivedExtraInfo", { headersText });
    send("responseReceived", { response: { status: 200, protocol: "http/1.1", headers: { "X-Strata-Request": id, "Content-Encoding": "br" } } });
    send("loadingFinished", { timestamp: i + 0.001, encodedDataLength: headersText.length + wireBytes });
    transfers.push({ url, category: "wasm_brotli", transferBytes: raw.length, framingBytes: 300 });
  }
  await snapshot(assert.fail, transfers, 1500);
  const result = evaluateColdRouteLedger({ ...trace, transfers, js_heap_bytes: 90 }, manifest);
  assert.equal(result.ok, true);
  assert.equal(result.bytes.wasm_brotli, 2 * wireBytes);
  assert.equal(result.bytes.asset_union, wireBytes);
  assert.equal(result.bytes.http_framing, 161 + 2 * headersText.length);
  assert.equal(result.transfers[1].encodedDataLength, headersText.length + wireBytes);
  assert.equal(result.transfers[1].product, "runtime@" + digest);
  await assert.rejects(snapshot(assert.fail, transfers.slice(0, 1), 1500), /Incomplete transfer/);
  transfers[0].contentEncoding = "identity";
  assert.deepEqual(evaluateColdRouteLedger({ ...trace, transfers, js_heap_bytes: 90 }, manifest).errors, ["wire_mismatch"]);
  receipts.get("a").sha256 = sha256(Buffer.from("different"));
  await snapshot(assert.fail, transfers, 1500);
  assert.deepEqual(evaluateColdRouteLedger({ ...trace, transfers, js_heap_bytes: 90 }, manifest).errors, ["digest_join_mismatch"]);
});

test("external HTTP/1.1 CDP bodies decode base64 and inconsistent byte counts fail", async () => {
  const row = { requestId: "9", request: { url, method: "GET" }, requestHeaders: { Host: "127.0.0.1" },
    response: { status: 200, protocol: "http/1.1", headers: { "content-length": String(wireBytes) } },
    headersText, encodedDataLength: headersText.length + wireBytes };
  const measured = await measureResponse(row, async (method, params) => {
    assert.equal(method, "Network.getResponseBody");
    assert.equal(params.requestId, "9");
    return { body: raw.toString("base64"), base64Encoded: true };
  });
  assert.equal(measured.sha256, digest);
  assert.equal(measured.framingBytes, headersText.length + "GET /strata.wasm HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n".length);
  row.encodedDataLength++;
  await assert.rejects(measureResponse(row, assert.fail), /Inconsistent HTTP lengths/);
});

test("CDP collects console assertions, exceptions and log errors", () => {
  const { receive, errors } = captureNetwork();
  receive("Runtime.consoleAPICalled", { type: "assert" });
  receive("Runtime.consoleAPICalled", { type: "error" });
  receive("Runtime.exceptionThrown", {});
  receive("Log.entryAdded", { entry: { level: "error" } });
  receive("Log.entryAdded", { entry: { level: "info" } });
  assert.equal(errors.length, 4);
});

test("missing performance.memory is an explicit cold-route HOLD without masking other failures", async t => {
  const state = {
    ...trace, ready: true, manifest, transfers: [{ url, category: "wasm_brotli", sha256: digest, transferBytes: wireBytes, contentEncoding: "br" }],
    forceLoss() { this.loss = { forced: true, observed: true, formatsReselected: true, recovered: true }; },
  };
  globalThis.window = { __strataTrace: state };
  t.after(() => { delete globalThis.window; });
  assert.equal(performance.memory, undefined);
  const page = { goto() {}, clickCanvas() {}, snapshot() {}, evaluate: fn => fn(), waitForFunction: fn => assert.ok(fn()) };
  const result = await coldRoute(page, url);
  assert.equal(cellStatus(result), "HOLD");
  assert.match(result.reason, /performance.memory/);
  assert.equal(result.bytes.js_heap_bytes, null);
  state.on_submitted_work_done = 1;
  assert.equal(cellStatus(await coldRoute(page, url)), "FAIL");
});

test("G1.1 unavailable browsers stay HOLD without starting a server", async () => {
  for (const [name, reason] of [
    ["firefox", "Firefox is not installed on host (G1.1 disposition)"],
    ["safari", "Safari requires safaridriver with Remote Automation enabled (G1.1 disposition)"],
  ]) {
    const result = await runCell(name, "empty", assert.fail);
    assert.equal(cellStatus(result), "HOLD");
    assert.equal(result.reason, reason);
  }
});

test("CDP startup failure removes its fresh profile", async t => {
  const dir = await mkdtemp(join(tmpdir(), "strata-profile-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const saved = process.env;
  process.env = { ...saved, TMPDIR: dir, STRATA_CHROME: join(dir, "missing-browser") };
  t.after(() => { process.env = saved; });
  await assert.rejects(withChrome(undefined, assert.fail), /ENOENT/);
  assert.deepEqual(await readdir(dir), []);
});
