import assert from "node:assert/strict";
import test from "node:test";
import { evaluateColdRouteLedger } from "../ledger.mjs";

const atLimit = {
  wasm_brotli: 900_000, html_css_js: 110_000, ui_fonts: 90_000, primary_str2: 430_000,
  textures_luts: 1_000_000, scene_lighting: 160_000, http_framing: 170_000,
};

function fixture(overrides = {}) {
  const transfers = Object.entries({ ...atLimit, ...overrides }).map(([category, transferBytes], i) => ({
    category, transferBytes, url: `https://example.test/${category}`, sha256: String(i).repeat(64),
  }));
  const assets = transfers.map(({ url, category, sha256, transferBytes }) => ({
    url, category, asset_id: category, product: `${category}@${sha256}`, wireBytes: transferBytes,
  }));
  assets.push({
    url: "/other", category: "textures_luts", asset_id: "other",
    product: `other@${"a".repeat(64)}`, wireBytes: 23_140_000,
  });
  return {
    manifest: { assets },
    trace: {
      transfers, firstInputFate: { tick: 7, elapsedMs: 45.5, action: "activate", fateOrdinal: 0 },
      peak_gpu_bytes: 268_435_456, wasm_heap_bytes: 134_217_728, js_heap_bytes: 67_108_864,
      on_submitted_work_done: 0, lossCheck: true,
      loss: { forced: true, observed: true, recovered: true, formatsReselected: true },
    },
  };
}

const evaluate = ({ trace, manifest }) => evaluateColdRouteLedger(trace, manifest);

function rejects(data, code) {
  const result = evaluate(data);
  assert.equal(result.ok, false);
  assert.ok(result.errors.includes(code), JSON.stringify(result.errors));
}

test("inclusive network, all-variant and heap limits retain every product and the visible fate", () => {
  const data = fixture();
  const receipt = evaluate(data);
  assert.equal(receipt.ok, true);
  assert.deepEqual(receipt.errors, []);
  assert.deepEqual(receipt.bytes, {
    ...atLimit, cold_route_total: 2_860_000, asset_union: 26_000_000,
    peak_gpu_bytes: 268_435_456, wasm_heap_bytes: 134_217_728, js_heap_bytes: 67_108_864,
  });
  assert.deepEqual(receipt.transfers, data.trace.transfers.map((row, i) => ({
    ...row, product: `${row.category}@${String(i).repeat(64)}`,
  })));
  assert.deepEqual(receipt.firstInputFate, { tick: 7, elapsedMs: 45.5, action: "activate", fateOrdinal: 0 });
});

test("repeat requests consume wire budget, aliases share one union digest, headers count separately", () => {
  const data = fixture({ ui_fonts: 45_000, http_framing: 0 });
  const font = data.trace.transfers[2];
  delete font.sha256;
  data.trace.transfers.push({ ...font, url: "/alias", framingBytes: 170_000 });
  data.manifest.assets.push({ ...data.manifest.assets[2], url: "/alias" });
  const result = evaluate(data);
  assert.equal(result.ok, true);
  assert.equal(result.bytes.cold_route_total, 2_860_000);
  assert.equal(result.bytes.asset_union, 25_785_000);
  assert.equal(result.transfers.at(-1).product, `ui_fonts@${"2".repeat(64)}`);
  data.trace.transfers.at(-1).framingBytes++;
  rejects(data, "http_framing");
});

test("unknown, ambiguous, malformed, or mismatched products fail the join", () => {
  for (const change of [
    ({ trace }) => { trace.transfers[0].url = "/unknown"; },
    ({ trace }) => { trace.transfers[0].sha256 = "c".repeat(64); },
    ({ trace }) => { trace.transfers[0].category = "ui_fonts"; },
    ({ manifest }) => { delete manifest.assets[0].product; },
    ({ manifest }) => { manifest.assets[0].asset_id = "different"; },
    ({ manifest }) => { manifest.assets[0].product = "wasm_brotli@bad"; },
    ({ manifest }) => { manifest.assets.push(manifest.assets[0]); },
  ]) {
    const data = fixture();
    change(data);
    rejects(data, "digest_join_mismatch");
  }
});

test("a cold trace needs a complete first visible fate, including tick zero", () => {
  const data = fixture();
  data.trace.firstInputFate.tick = 0;
  assert.equal(evaluate(data).ok, true);
  delete data.trace.firstInputFate.tick;
  rejects(data, "missing_first_input_fate");
  delete data.trace.firstInputFate;
  rejects(data, "missing_first_input_fate");
});

test("one byte over any non-WASM row or total fails", () => {
  for (const key of Object.keys(atLimit).slice(1)) {
    const data = fixture({ [key]: atLimit[key] + 1 });
    rejects(data, key);
    rejects(data, "cold_route_total");
  }
  rejects(fixture({ textures_luts: 1_000_001, ui_fonts: 89_999 }), "textures_luts");
});

test("off-route assets can breach the deduplicated union alone", () => {
  const data = fixture();
  data.manifest.assets.at(-1).wireBytes++;
  assert.deepEqual(evaluate(data).errors, ["asset_union"]);
});

test("WASM excess requires the same measured savings and cannot exceed 200,000 bytes", () => {
  assert.equal(evaluate(fixture({ wasm_brotli: 950_000, ui_fonts: 40_000 })).ok, true);
  rejects(fixture({ wasm_brotli: 950_000 }), "wasm_equal_cut");
  rejects(fixture({ wasm_brotli: 950_000, ui_fonts: 40_001 }), "wasm_equal_cut");
  assert.equal(evaluate(fixture({ wasm_brotli: 1_100_000, textures_luts: 800_000 })).ok, true);
  rejects(fixture({ wasm_brotli: 1_100_001, textures_luts: 799_999 }), "wasm_hard");
});

test("missing or invalid measurements cannot hide a breach", () => {
  for (const value of [-1, NaN, 0.5, undefined]) {
    const data = fixture();
    data.trace.transfers[0].transferBytes = value;
    rejects(data, "invalid_transfer");
  }
  const data = fixture();
  data.trace.transfers = [];
  rejects(data, "missing_transfers");
  delete data.manifest.assets[0].wireBytes;
  rejects(data, "invalid_asset_union");
});

test("each heap and the GPU peak are independently bounded", () => {
  for (const key of ["peak_gpu_bytes", "wasm_heap_bytes", "js_heap_bytes"]) {
    const data = fixture();
    data.trace[key]++;
    rejects(data, key);
    delete data.trace[key];
    rejects(data, `invalid_${key}`);
  }
});

test("any queue completion call fails", () => {
  const data = fixture();
  data.trace.on_submitted_work_done = 1;
  rejects(data, "on_submitted_work_done");
});

test("forced loss requires observation, restoration and format re-selection", () => {
  for (const key of ["forced", "observed", "recovered", "formatsReselected"]) {
    const data = fixture();
    delete data.trace.loss[key];
    rejects(data, key === "formatsReselected" ? "missing_format_reselection" : "missing_recovery");
    data.trace.lossCheck = false;
    assert.equal(evaluate(data).ok, true);
  }
});

test("loader and cold route join the first presentation and observe a replacement device", async t => {
  const { createHash } = await import("node:crypto");
  const { coldRoute } = await import("../cold_route.mjs");
  const root = "https://example.test/";
  const digest = body => createHash("sha256").update(body).digest("hex");
  const wasm = Uint8Array.of(0, 97, 115, 109, 1, 0, 0, 0);
  const index = JSON.stringify({ assets: [{
    url: "strata.wasm", asset_id: "runtime", product: `runtime@${digest(wasm)}`,
    wireBytes: 8, category: "wasm_brotli",
  }] });
  const resources = [
    { name: root + "strata.wasm", encodedBodySize: 8, responseEnd: 1 },
    { name: root + "manifest.json", encodedBodySize: index.length, responseEnd: 2 },
  ];
  const formats = [];
  const host = {
    start({ format, trace }) {
      formats.push(format);
      trace.recordMemory({ peak_gpu_bytes: 500, wasm_heap_bytes: 300, js_heap_bytes: 200 });
    },
    restore({ format, trace }) {
      formats.push(format);
      trace.recordMemory({ peak_gpu_bytes: 400, wasm_heap_bytes: 350 });
    },
  };
  const gpu = {
    async requestAdapter() {
      return {
        features: new Set(formats.length ? [] : ["texture-compression-bc"]),
        async requestDevice({ requiredFeatures }) {
          const { promise, resolve } = Promise.withResolvers();
          return { features: new Set(requiredFeatures), lost: promise, destroy: () => resolve({ reason: "destroyed" }) };
        },
      };
    },
  };
  const globals = {
    window: { strataHost: host }, location: { hash: "#negotiated" }, navigator: { gpu },
    document: { querySelector: () => ({ getContext: () => ({}) }) },
    performance: {
      now: () => 10, timeOrigin: 0, getEntriesByName: url => resources.filter(r => r.name === url),
      getEntriesByType: type => type === "resource" ? resources : [],
    },
    async fetch(path) {
      if (path === "./strata.wasm") return new Response(wasm, { headers: { "Content-Type": "application/wasm" } });
      assert.equal(path, "./manifest.json");
      return {
        ok: true, url: root + "manifest.json", json: async () => JSON.parse(index),
        headers: new Headers({ "X-Strata-Product": `index@${digest(index)}` }),
      };
    },
  };
  for (const [key, value] of Object.entries(globals)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true });
    t.after(() => {
      if (previous) Object.defineProperty(globalThis, key, previous);
      else delete globalThis[key];
    });
  }
  const page = {
    on(event, receive) {
      assert.equal(event, "response");
      resources.forEach(({ name, encodedBodySize }, i) => receive({
        url: () => name, ok: () => true, body: async () => i ? index : wasm,
        request: () => ({ sizes: async () => ({
          responseBodySize: encodedBodySize, requestHeadersSize: 9, responseHeadersSize: 11,
        }) }),
      }));
    },
    goto: () => import("../../../crates/strata-app/web/loader.js"),
    evaluate: fn => structuredClone(fn()),
    async waitForFunction(check) {
      await t.waitFor(() => assert.ok(check()), { interval: 5, timeout: 1000 });
    },
    locator: () => ({ click() {
      const trace = window.__strataTrace;
      trace.visibleInputFate(3, "activate", 0);
      resources.push({ name: root + "later", responseEnd: 9 });
      trace.visibleInputFate(4, "activate", 1);
    } }),
  };
  const result = await coldRoute(page, root);
  assert.equal(result.ok, true, JSON.stringify(result.errors));
  assert.deepEqual(formats, ["Bc", "Raw256"]);
  assert.equal(result.bytes.peak_gpu_bytes, 500);
  assert.equal(result.bytes.wasm_heap_bytes, 350);
  assert.equal(result.bytes.http_framing, 40);
  assert.equal(result.transfers.length, 2);
  assert.equal(result.transfers[1].product, `index@${digest(index)}`);
  assert.deepEqual(result.firstInputFate, { tick: 3, elapsedMs: 10, action: "activate", fateOrdinal: 0 });
});
