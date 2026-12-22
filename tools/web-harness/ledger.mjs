export const ROW_CAPS = Object.freeze({
  wasm_brotli: 900_000,
  html_css_js: 110_000,
  ui_fonts: 90_000,
  primary_str2: 430_000,
  textures_luts: 1_000_000,
  scene_lighting: 160_000,
  http_framing: 170_000,
});

export const CAPS = Object.freeze({
  ...ROW_CAPS,
  wasm_hard: 1_100_000,
  cold_route_total: 2_860_000,
  asset_union: 26_000_000,
  peak_gpu_bytes: 256 * 1024 * 1024,
  wasm_heap_bytes: 128 * 1024 * 1024,
  js_heap_bytes: 64 * 1024 * 1024,
});

const count = value => Number.isSafeInteger(value) && value >= 0;
const nonempty = value => typeof value === "string" && value.trim().length > 0;

function validFate(fate) {
  return count(fate?.tick) && count(fate.fateOrdinal)
    && Number.isFinite(fate.elapsedMs) && fate.elapsedMs >= 0
    && (nonempty(fate.action) || count(fate.action));
}

// Product SHA-256 covers decoded response bytes. wireBytes counts the encoded body
// for every variant. Identical bytes count once in the union, once per request on wire.
function indexManifest(manifest, errors) {
  const byUrl = new Map();
  const sizes = new Map();
  for (const asset of Array.isArray(manifest?.assets) ? manifest.assets : []) {
    const { url, asset_id, product, category, wireBytes } = asset ?? {};
    const digest = typeof product === "string" && product.split("@")[1];
    if (!nonempty(url) || byUrl.has(url) || !nonempty(asset_id)
        || !/^[a-f0-9]{64}$/.test(digest) || product !== `${asset_id}@${digest}`) {
      errors.add("digest_join_mismatch");
      continue;
    }
    if (!Object.hasOwn(ROW_CAPS, category)) errors.add("invalid_category");
    if (!count(wireBytes) || (sizes.has(digest) && sizes.get(digest) !== wireBytes)) {
      errors.add("invalid_asset_union");
    } else {
      sizes.set(digest, wireBytes);
    }
    byUrl.set(url, { category, product, digest, wireBytes });
  }
  return { byUrl, union: [...sizes.values()].reduce((a, b) => a + b, 0) };
}

export function evaluateColdRouteLedger(trace, manifest) {
  const errors = new Set();
  const { byUrl, union } = indexManifest(manifest, errors);
  const bytes = Object.fromEntries(Object.keys(ROW_CAPS).map(key => [key, 0]));
  const rows = Array.isArray(trace.transfers) ? trace.transfers : [];
  if (!rows.length) errors.add("missing_transfers");

  const transfers = rows.map(row => {
    const { url, category, transferBytes, framingBytes = 0, sha256 } = row ?? {};
    const asset = byUrl.get(url);
    const joined = asset && asset.category === category
      && (sha256 === undefined || sha256 === asset.digest);
    if (!joined) errors.add("digest_join_mismatch");
    if (manifest?.contentEncoding && (row?.contentEncoding !== manifest.contentEncoding
        || transferBytes !== asset?.wireBytes)) errors.add("wire_mismatch");
    if (!Object.hasOwn(ROW_CAPS, category) || !count(transferBytes) || !count(framingBytes)) {
      errors.add("invalid_transfer");
    } else {
      bytes[category] += transferBytes;
      bytes.http_framing += framingBytes;
    }
    return { ...row, product: joined ? asset.product : null };
  });

  bytes.cold_route_total = Object.values(bytes).reduce((a, b) => a + b, 0);
  bytes.asset_union = union;
  for (const key of ["peak_gpu_bytes", "wasm_heap_bytes", "js_heap_bytes"]) {
    bytes[key] = trace[key];
  }
  const missingMemory = trace.memoryUnavailable === true && trace.js_heap_bytes === undefined;
  if (missingMemory) bytes.js_heap_bytes = null;
  if (trace.error) errors.add("host_error");
  for (const [key, size] of Object.entries(bytes)) {
    if (key === "js_heap_bytes" && missingMemory) continue;
    if (!count(size)) errors.add(`invalid_${key}`);
    else if (key !== "wasm_brotli" && size > CAPS[key]) errors.add(key);
  }
  const wasmExcess = Math.max(0, bytes.wasm_brotli - CAPS.wasm_brotli);
  const nonWasmCut = (CAPS.cold_route_total - CAPS.wasm_brotli)
    - (bytes.cold_route_total - bytes.wasm_brotli);
  if (bytes.wasm_brotli > CAPS.wasm_hard) errors.add("wasm_hard");
  if (wasmExcess > 0 && nonWasmCut < wasmExcess) errors.add("wasm_equal_cut");

  if (!validFate(trace.firstInputFate)) errors.add("missing_first_input_fate");
  if (trace.on_submitted_work_done !== 0) errors.add("on_submitted_work_done");
  if (trace.lossCheck) {
    const loss = trace.loss;
    if (loss?.forced !== true || loss.observed !== true || loss.recovered !== true) {
      errors.add("missing_recovery");
    }
    if (loss?.formatsReselected !== true) errors.add("missing_format_reselection");
  }
  return {
    ...(missingMemory && !errors.size ? { hold: true, reason: "performance.memory is unavailable" } : {}),
    ok: !missingMemory && errors.size === 0, errors: [...errors], bytes, wasmExcess, nonWasmCut,
    transfers, firstInputFate: trace.firstInputFate ?? null,
    on_submitted_work_done: trace.on_submitted_work_done,
    lossCheck: Boolean(trace.lossCheck), loss: trace.loss,
  };
}
