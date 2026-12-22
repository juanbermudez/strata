import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { brotliCompressSync, brotliDecompressSync } from "node:zlib";
import { buildBundle } from "../build_bundle.mjs";
import { serveBundle, sha256 } from "../serve_bundle.mjs";

test("worktree output and Cargo target paths are rejected before running a tool", async () => {
  for (const key of ["out", "targetDir"]) {
    await assert.rejects(buildBundle({ [key]: join(import.meta.dirname, "forbidden") }, assert.fail), /outside the git worktree/);
  }
});

// Only this mock runner is used by tests. The tiny test module exports one memory.
function mockTools(targetDir) {
  return (tool, args, options) => {
    switch (tool) {
      case "cargo": {
        assert.equal(options.env.CARGO_TARGET_DIR, targetDir);
        assert.ok(args.includes("--locked"));
        assert.ok(args.includes("wasm-release"));
        assert.ok(args.includes("wasm32-unknown-unknown"));
        return JSON.stringify({ reason: "compiler-artifact", manifest_path: args[args.indexOf("--manifest-path") + 1],
          filenames: [join(targetDir, "test.wasm")] });
      }
      case "wasm-bindgen":
        assert.deepEqual(args.slice(0, 2), ["--target", "web"]);
        writeFileSync(join(args[args.indexOf("--out-dir") + 1], "runtime.js"),
          "function __wbg_get_imports() {return {}}\nfunction __wbg_finalize_init() {}");
        break;
      case "wasm-opt":
        assert.deepEqual(args.slice(0, 4), ["-Oz", "--enable-bulk-memory", "--enable-nontrapping-float-to-int", "--enable-sign-ext"]);
        writeFileSync(args[args.indexOf("-o") + 1], Buffer.from("0061736d010000000503010001070a01066d656d6f72790200", "hex"));
        break;
      case "brotli":
        assert.deepEqual(args.slice(0, 3), ["-q", "11", "-c"]);
        return brotliCompressSync(readFileSync(args[3]));
      default: assert.fail(tool);
    }
  };
}

function mockGPU() {
  const uploads = [], devices = [], frames = [], configurations = [];
  const canvas = { width: 1600, height: 900, getContext: () => surface };
  const surface = {
    canvas, configure: config => configurations.push(config),
    getCurrentTexture: () => ({ createView: ({ format }) => assert.equal(format, "bgra8unorm-srgb") }),
  };
  const gpu = {
    getPreferredCanvasFormat: () => "bgra8unorm",
    async requestAdapter() {
      const features = new Set([devices.length ? "texture-compression-astc" : "texture-compression-bc"]);
      return { features, async requestDevice({ requiredFeatures }) {
        const { promise, resolve } = Promise.withResolvers();
        devices.push(requiredFeatures);
        return {
          features: new Set(requiredFeatures), lost: promise, destroy: () => resolve({ reason: "destroyed" }),
          pushErrorScope() {}, popErrorScope() {}, createBuffer: b => b,
          createTexture: desc => ({ ...desc, createView() {} }), createSampler() {}, createBindGroup() {},
          createShaderModule() {}, createRenderPipelineAsync(desc) {
            assert.equal(desc.fragment.targets[0].format, "bgra8unorm-srgb");
            return { getBindGroupLayout() {} };
          },
          createCommandEncoder: () => ({
            beginRenderPass: () => ({
              setPipeline() {}, setBindGroup() {}, setVertexBuffer() {}, setIndexBuffer() {},
              drawIndexed: count => assert.equal(count, 6), end() {},
            }), finish() {},
          }),
          queue: {
            writeBuffer() {}, submit: () => frames.push(devices.length),
            writeTexture({ texture }, pixels, layout, size) {
              assert.equal(layout.bytesPerRow * layout.rowsPerImage * size[2], pixels.length);
              uploads.push([texture.format, ...size]);
            },
          },
        };
      } };
    },
  };
  return { canvas, gpu, devices, frames, uploads, configurations };
}

for (const route of ["negotiated", "empty"]) {
  test("mock toolchain packages and presents " + route + " through loader, click and forced recovery", async t => {
    const dir = await mkdtemp(join(tmpdir(), "strata-bundle-"));
    t.after(() => rm(dir, { recursive: true, force: true }));
    const out = join(dir, "dist"), targetDir = join(dir, "target");
    const manifest = await buildBundle({ out, targetDir, source: import.meta.dirname }, mockTools(targetDir));
    for (const asset of manifest.assets) {
      const bytes = await readFile(join(out, asset.url));
      const compressed = await readFile(join(out, asset.url + ".br"));
      assert.equal(asset.product, asset.asset_id + "@" + sha256(bytes));
      assert.equal(compressed.length, asset.wireBytes);
      assert.deepEqual(brotliDecompressSync(compressed), bytes);
      if (asset.category === "ui_fonts") assert.equal(JSON.parse(bytes).advances.length, 128);
    }
    assert.match(await readFile(join(out, "index.html"), "utf8"), /src="\.\/host_bridge\.js"/);
    const server = await serveBundle(out);
    t.after(() => server.close());
    const { canvas, gpu, devices, frames, uploads, configurations } = mockGPU();
    const nativeFetch = globalThis.fetch;
    const globals = {
      window: {}, location: { hash: "#" + route, href: server.url + "#" + route },
      document: { querySelector: () => canvas }, navigator: { gpu },
      GPUBufferUsage: { COPY_DST: 1, VERTEX: 2, INDEX: 4, UNIFORM: 8 },
      GPUTextureUsage: { COPY_DST: 1, TEXTURE_BINDING: 2 },
      requestAnimationFrame: fn => setImmediate(fn),
      fetch: url => nativeFetch(new URL(url, server.url), { headers: { "Accept-Encoding": "br" } }),
    };
    for (const [key, value] of Object.entries(globals)) {
      const previous = Object.getOwnPropertyDescriptor(globalThis, key);
      Object.defineProperty(globalThis, key, { value, configurable: true });
      t.after(() => previous ? Object.defineProperty(globalThis, key, previous) : delete globalThis[key]);
    }
    await import(join(out, "host_bridge.js"));
    const trace = window.__strataTrace;
    const ready = async () => {
      await t.waitFor(() => assert.ok(trace.ready || trace.error), { timeout: 3000, interval: 10 });
      assert.equal(trace.error, undefined);
    };
    await ready();
    const index = trace.manifest.assets.find(a => a.url === server.url + "manifest.json");
    assert.equal(index.product, "manifest@" + sha256(await readFile(join(out, "manifest.json"))));
    assert.equal(index.wireBytes, (await readFile(join(out, "manifest.json.br"))).length);
    assert.equal(trace.manifest.assets.find(a => a.asset_id === "index.html").url, server.url);
    assert.equal(trace.firstInputFate, null);
    assert.equal(trace.format, route === "empty" ? "Raw256" : "Bc");
    const click = canvas.onclick();
    assert.equal(trace.firstInputFate, null);
    await click;
    assert.equal(trace.firstInputFate.tick, 1);
    assert.equal(trace.wasm_heap_bytes, 65536);
    trace.forceLoss();
    await ready();
    assert.equal(trace.loss.recovered, true);
    assert.equal(trace.loss.formatsReselected, true);
    assert.equal(trace.format, route === "empty" ? "Raw256" : "Astc");
    assert.deepEqual(frames, [1, 1, 2]);
    assert.deepEqual(devices, route === "empty" ? [[], []] : [["texture-compression-bc"], ["texture-compression-astc"]]);
    assert.deepEqual(configurations.map(c => c.viewFormats), [["bgra8unorm-srgb"], ["bgra8unorm-srgb"]]);
    assert.deepEqual(uploads[2], ["rgba8unorm", 64, 64, 3]);
    assert.equal(uploads[0][1], route === "empty" ? 256 : 512);
    assert.equal(uploads[4][0], route === "empty" ? "rg8unorm" : "astc-4x4-unorm");
    assert.equal(trace.peak_gpu_bytes, 1600 * 900 * 4 + 176 + 24 + 64 + 64 * 64 * 3 * 4
      + (route === "empty" ? 256 * 256 * 6 : 512 * 512 * 2));
    assert.equal(trace.on_submitted_work_done, 0);
  });
}
