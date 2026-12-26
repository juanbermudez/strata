// Run from the harness or repo root. STRATA_WEB_WASM_SOURCE accepts a crate
// directory or Cargo.toml for a locked wasm-release cdylib with web bindgen glue.
// strata-app and strata-render are rlibs without a bindgen application export.
// G1's web-spike is the actual WASM payload. Initialize its imports and memory,
// but never run run_spike: it registers the broken wgpu 24.0.5 loss callback.
// The diagnostic scene, WebGPU draws and recovery are implemented in JS.
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, readdir, realpath, rm, writeFile } from "node:fs/promises";
import { basename, dirname, join, resolve, sep } from "node:path";
import { parseArgs } from "node:util";
import { defaultDist, sha256 } from "./serve_bundle.mjs";
import { routeAssets } from "./route_assets.mjs";

const root = resolve(import.meta.dirname, "../..");
const workspace = resolve(root, "..");
const spike = workspace + "/probes/g1/web-spike";
const app = join(root, "crates/strata-app");

async function outsideRepo(path) {
  let current = resolve(path);
  const parts = [];
  while (true) {
    try {
      current = await realpath(current);
      break;
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
      parts.unshift(basename(current));
      current = dirname(current);
    }
  }
  const absolute = join(current, ...parts);
  if (absolute === root || absolute.startsWith(root + sep) || root.startsWith(absolute + sep)) {
    throw new Error("Build output must be outside the git worktree: " + absolute);
  }
  return absolute;
}

function command(program, args, options) {
  return execFileSync(program, args, { ...options, stdio: ["ignore", "pipe", "inherit"], maxBuffer: 32 * 1024 * 1024 });
}

function compileWasm(source, target, stage, run) {
  const manifest = basename(source) === "Cargo.toml" ? source : join(source, "Cargo.toml");
  const cwd = dirname(manifest);
  const env = { ...process.env, CARGO_TARGET_DIR: target, TMPDIR: stage };
  if (cwd === spike) env.CARGO_HOME = join(spike, ".cargo-home");
  const log = run("cargo", ["build", "--locked", "--manifest-path", manifest,
    "--target", "wasm32-unknown-unknown", "--profile", "wasm-release", "--target-dir", target,
    "--message-format=json-render-diagnostics"], { cwd, env });
  const artifacts = log.toString().trim().split("\n").map(line => JSON.parse(line))
    .filter(row => row.reason === "compiler-artifact" && row.manifest_path === manifest)
    .flatMap(row => row.filenames.filter(path => path.endsWith(".wasm")));
  if (artifacts.length !== 1) throw new Error("Expected one WASM artifact from " + manifest);
  run("wasm-bindgen", ["--target", "web", "--out-name", "runtime", "--out-dir", stage, artifacts[0]], { cwd, env });
  run("wasm-opt", ["-Oz", "--enable-bulk-memory", "--enable-nontrapping-float-to-int", "--enable-sign-ext",
    "-o", join(stage, "strata.wasm"), join(stage, "runtime_bg.wasm")], { cwd, env });
}

async function packageBundle(stage, out, source, run) {
  const assets = [];
  async function emit(url, content, category = "html_css_js", meta = {}) {
    const file = await outsideRepo(join(out, url));
    const sidecar = await outsideRepo(file + ".br");
    if (!file.startsWith(out + sep) || !sidecar.startsWith(out + sep)) throw new Error("Path outside dist");
    await mkdir(dirname(file), { recursive: true });
    await writeFile(file, content);
    const br = run("brotli", ["-q", "11", "-c", file]);
    await writeFile(sidecar, br);
    if (url === "manifest.json") return; // The server supplies the index's own digest.
    const asset_id = url.replaceAll("/", "_");
    assets.push({ url, asset_id, product: asset_id + "@" + sha256(content),
      category, wireBytes: br.length, ...meta });
  }

  for (const name of ["loader.js", "device_lost_bridge.js", "audio_worklet.js", "storage_shim.js", "dom_proxy.js"]) {
    await emit(name, await readFile(join(app, "web", name)));
  }
  const html = await readFile(join(app, "web/index.html"), "utf8");
  await emit("index.html", html.replace('src="./loader.js"', 'src="./host_bridge.js"'));
  for (const path of (await readdir(stage, { recursive: true })).sort()) {
    if (path.endsWith(".js") && path !== "runtime.js") await emit(path, await readFile(join(stage, path)));
  }
  // Expose the pinned glue's two initialization steps so the loader can still
  // stream the binary alongside manifest.json and instantiate it exactly once.
  const glue = await readFile(join(stage, "runtime.js"), "utf8");
  if (!glue.includes("function __wbg_get_imports(") || !glue.includes("function __wbg_finalize_init(")) {
    throw new Error("Incompatible wasm-bindgen web glue (expected 0.2.130)");
  }
  await emit("runtime.js", glue + "\nexport { __wbg_get_imports, __wbg_finalize_init };\n");
  const host = await readFile(join(import.meta.dirname, "host_bridge.js"), "utf8");
  await emit("host_bridge.js", host + `
import { __wbg_get_imports, __wbg_finalize_init } from "./runtime.js";
import "./audio_worklet.js";
import "./storage_shim.js";
import "./dom_proxy.js";
window.strataHost = createHost(__wbg_get_imports(), __wbg_finalize_init);
await import("./loader.js");
`);
  await emit("strata.wasm", await readFile(join(stage, "strata.wasm")), "wasm_brotli");
  for (const { url, data, category, ...meta } of await routeAssets(app)) {
    await emit(url, data, category, meta);
  }
  const manifest = { wasmSource: source, contentEncoding: "br", assets };
  await emit("manifest.json", JSON.stringify(manifest));
  return manifest;
}

export async function buildBundle({ out = defaultDist, targetDir = workspace + "/.tmp/web-bundle-target",
  source = process.env.STRATA_WEB_WASM_SOURCE || spike } = {}, run = command) {
  const target = await outsideRepo(targetDir);
  out = await outsideRepo(out);
  if (out === target || out.startsWith(target + sep) || target.startsWith(out + sep)) {
    throw new Error("Use separate dist and target directories");
  }
  source = await realpath(source);
  await mkdir(target, { recursive: true });
  const stage = await mkdtemp(join(target, "bindgen-"));
  try {
    compileWasm(source, target, stage, run);
    return await packageBundle(stage, out, source, run);
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  const { values } = parseArgs({ options: { out: { type: "string" }, "target-dir": { type: "string" } } });
  const result = await buildBundle({ out: values.out, targetDir: values["target-dir"] });
  console.log(JSON.stringify({ out: resolve(values.out ?? defaultDist), wasmSource: result.wasmSource, assets: result.assets.length }));
}
