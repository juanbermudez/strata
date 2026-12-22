import { DeviceLostBridge } from "./device_lost_bridge.js";

const canvas = document.querySelector("canvas");
const status = document.querySelector("output");
const route = location.hash.slice(1) || "negotiated";
const bridge = new DeviceLostBridge();
const host = window.strataHost;
let generation = 0;
let device;

const trace = window.__strataTrace = {
  route, ready: false, timer_source: "proxy", on_submitted_work_done: 0,
  firstInputFate: null, transfers: [], loss: {},
  recordMemory({ peak_gpu_bytes, wasm_heap_bytes, js_heap_bytes }) {
    for (const [key, size] of Object.entries({ peak_gpu_bytes, wasm_heap_bytes, js_heap_bytes })) {
      if (size !== undefined) trace[key] = Math.max(trace[key] ?? 0, size);
    }
  },
  // Called by the host at presentation of the resolved tick, never on DOM admission.
  visibleInputFate(tick, action, fateOrdinal) {
    if (trace.firstInputFate || document.hidden) return;
    const elapsedMs = performance.now();
    const entries = [...performance.getEntriesByType("navigation"),
      ...performance.getEntriesByType("resource")];
    trace.transfers = entries.filter(entry => entry.responseEnd > 0 && entry.responseEnd <= elapsedMs
      && /^https?:/.test(entry.name)).map(entry => {
      const url = entry.name.split("#")[0];
      return {
        url, category: trace.manifest.assets.find(asset => asset.url === url)?.category,
        // CDP supplies actual header lengths and confirms the encoded size.
        transferBytes: entry.encodedBodySize,
      };
    });
    trace.firstInputFate = { tick, elapsedMs, action, fateOrdinal };
  },
  forceLoss() {
    if (!trace.ready) throw new Error("Device is not ready");
    trace.ready = false;
    trace.loss = { forced: true };
    device.destroy();
  },
};

async function readManifest() {
  const response = await fetch("./manifest.json");
  if (!response.ok) throw new Error(`Manifest HTTP ${response.status}`);
  const manifest = await response.json();
  for (const asset of manifest.assets) {
    // A directory request serves index.html without a redirect.
    asset.url = asset.url === "index.html" ? location.href.split("#")[0] : new URL(asset.url, response.url).href;
  }
  // The index cannot contain its own digest. The server supplies its lock ID separately.
  const product = response.headers.get("X-Strata-Product");
  manifest.assets.push({
    url: response.url, category: "html_css_js", asset_id: product?.split("@")[0], product,
    wireBytes: response.headers.has("Content-Length") ? Number(response.headers.get("Content-Length"))
      : performance.getEntriesByName(response.url).at(-1)?.encodedBodySize,
  });
  return manifest;
}

function fail(error) {
  trace.error = String(error);
  trace.ready = false;
  status.hidden = false;
  status.textContent = `Unable to start WebGPU. ${trace.error}`;
}

async function boot() {
  const surface = canvas.getContext("webgpu");
  if (!surface || !navigator.gpu) throw new Error("This device requires WebGPU support.");
  const [{ instance, module }, manifest] = await Promise.all([
    WebAssembly.instantiateStreaming(fetch("./strata.wasm"), host?.imports ?? {}),
    readManifest(),
  ]);
  trace.manifest = manifest;

  async function connect(recovering) {
    const gen = ++generation;
    const adapter = await navigator.gpu.requestAdapter();
    if (gen !== generation) return;
    if (!adapter) throw new Error("No WebGPU adapter available");
    const variants = ["texture-compression-bc", "texture-compression-astc"];
    const requiredFeatures = route === "empty" ? [] : variants.filter(f => adapter.features.has(f));
    const active = await adapter.requestDevice({ requiredFeatures });
    if (gen !== generation) return active.destroy();
    device = active;
    bridge.attach(device, gen, event => {
      trace.ready = false;
      trace.loss = { forced: trace.loss.forced, observed: true, reason: event.reason };
      connect(true).catch(fail);
    });
    const format = device.features.has(variants[0]) ? "Bc"
      : device.features.has(variants[1]) ? "Astc" : "Raw256";
    const context = { instance, module, manifest, route, surface, device, format, gen, trace };
    if (recovering) {
      trace.loss.formatsReselected = true;
      if (!host?.restore) throw new Error("Missing renderer restore hook");
      await host.restore(context);
    } else {
      await host?.start(context);
    }
    if (gen !== generation) return;
    trace.recordMemory({
      wasm_heap_bytes: instance.exports.memory?.buffer.byteLength,
      js_heap_bytes: performance.memory?.usedJSHeapSize,
    });
    trace.format = format;
    if (recovering) trace.loss.recovered = true;
    trace.ready = true;
    status.hidden = true;
  }
  await connect(false);
}

boot().catch(fail);
