// A small diagnostic renderer. The loader owns device selection and loss.
const shader = `
@group(0) @binding(0) var<uniform> camera: mat4x4f;
@group(1) @binding(0) var color: texture_2d<f32>;
@group(1) @binding(1) var mask: texture_2d<f32>;
@group(1) @binding(2) var lut: texture_2d_array<f32>;
@group(1) @binding(3) var filtering: sampler;
struct Vertex { @builtin(position) position: vec4f, @location(0) uv: vec2f }
@vertex fn vs(@location(0) p: vec3f, @location(1) uv: vec2f) -> Vertex {
  return Vertex(camera * vec4f(p, 1.), uv);
}
@fragment fn fs(v: Vertex) -> @location(0) vec4f {
  let uv = v.uv;
  let rg = textureSample(mask, filtering, uv).rg;
  let light = textureSample(lut, filtering, uv, 2).r;
  return vec4f(textureSample(color, filtering, uv).rgb * (rg.x + rg.y * light), 1.);
}`;

async function fetchAssets(manifest, format) {
  const selected = manifest.assets.filter(a => a.role && (!a.variant || a.variant === format));
  return Object.fromEntries(await Promise.all(selected.map(async asset => {
    const response = await fetch(asset.url);
    if (!response.ok) throw new Error(asset.url + " HTTP " + response.status);
    const data = asset.url.endsWith(".json") ? await response.json() : await response.arrayBuffer();
    return [asset.role, { ...asset, data }];
  })));
}

function meshSections(data) {
  const view = new DataView(data);
  if (view.getUint32(0) !== 0x53545232 || view.getUint16(6, true) !== 2) throw new Error("Expected rigid STR2");
  const sections = {};
  let at = Number(view.getBigUint64(24, true));
  for (let i = 0; i < view.getUint32(12, true); i++, at += 32) {
    const tag = new TextDecoder().decode(new Uint8Array(data, at, 4));
    if (view.getUint16(at + 4, true)) throw new Error("Expected raw section");
    sections[tag] = new Uint8Array(data, Number(view.getBigUint64(at + 16, true)), view.getUint32(at + 12, true));
  }
  return sections;
}

const frame = () => new Promise(resolve => requestAnimationFrame(resolve));

async function prepare({ manifest, surface, device, format, trace, instance }) {
  const assets = await fetchAssets(manifest, format);
  const { VTX4, IDX4 } = meshSections(assets.mesh.data);
  const { clear, exposure } = assets.lighting.data;
  const base = navigator.gpu.getPreferredCanvasFormat();
  const srgb = base + "-srgb";
  device.pushErrorScope("validation");
  surface.configure({ device, format: base, viewFormats: [srgb], alphaMode: "opaque" });

  // Account for every live host buffer, texture payload and one acquired frame.
  // The forced-loss path destroys the old device before replacing these resources.
  let allocated = surface.canvas.width * surface.canvas.height * 4;
  function buffer(size, usage, bytes) {
    const resource = device.createBuffer({ size, usage: usage | GPUBufferUsage.COPY_DST });
    allocated += resource.size;
    if (bytes) device.queue.writeBuffer(resource, 0, bytes);
    return resource;
  }
  function texture({ data, format }) {
    const view = new DataView(data);
    const width = view.getUint32(20, true), height = view.getUint32(24, true);
    const layers = view.getUint32(32, true) || 1;
    const block = view.getUint8(view.getUint32(48, true) + 16) + 1;
    const pixels = new Uint8Array(data, Number(view.getBigUint64(80, true)), Number(view.getBigUint64(88, true)));
    const size = [width, height, layers];
    const resource = device.createTexture({
      size, format, usage: GPUTextureUsage.COPY_DST | GPUTextureUsage.TEXTURE_BINDING,
    });
    const rowsPerImage = height / block;
    device.queue.writeTexture({ texture: resource }, pixels,
      { bytesPerRow: pixels.byteLength / (rowsPerImage * layers), rowsPerImage }, size);
    allocated += pixels.byteLength;
    return resource.createView({ dimension: layers > 1 ? "2d-array" : "2d" });
  }
  const vertices = buffer(VTX4.length, GPUBufferUsage.VERTEX, VTX4);
  const indices = buffer(IDX4.length, GPUBufferUsage.INDEX, IDX4);
  const camera = buffer(64, GPUBufferUsage.UNIFORM);
  const module = device.createShaderModule({ code: shader });
  const pipeline = await device.createRenderPipelineAsync({
    layout: "auto",
    vertex: { module, entryPoint: "vs", buffers: [{ arrayStride: 44, attributes: [
      { shaderLocation: 0, format: "float32x3", offset: 0 },
      { shaderLocation: 1, format: "float32x2", offset: 32 },
    ] }] },
    fragment: { module, entryPoint: "fs", targets: [{ format: srgb }] },
  });
  const group = (index, resources) => device.createBindGroup({
    layout: pipeline.getBindGroupLayout(index),
    entries: resources.map((resource, binding) => ({ binding, resource })),
  });
  const projection = group(0, [{ buffer: camera }]);
  const material = group(1, [texture(assets.color), texture(assets.mask), texture(assets.lut),
    device.createSampler({ magFilter: "linear", minFilter: "linear" })]);
  const setupError = await device.popErrorScope();
  if (setupError) throw new Error(setupError.message);

  return async tick => {
    await frame();
    if (document.hidden) throw new Error("Cannot present while hidden");
    device.pushErrorScope("validation");
    const scale = (tick % 2 ? 0.53 : 0.66) * exposure;
    const aspect = surface.canvas.height / surface.canvas.width;
    device.queue.writeBuffer(camera, 0, new Float32Array([
      scale * aspect, 0, 0, 0, 0, scale, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1,
    ]));
    const encoder = device.createCommandEncoder();
    const pass = encoder.beginRenderPass({ colorAttachments: [{
      view: surface.getCurrentTexture().createView({ format: srgb }),
      loadOp: "clear", clearValue: clear, storeOp: "store",
    }] });
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, projection);
    pass.setBindGroup(1, material);
    pass.setVertexBuffer(0, vertices);
    pass.setIndexBuffer(indices, "uint32");
    pass.drawIndexed(IDX4.length / 4);
    pass.end();
    device.queue.submit([encoder.finish()]);
    const error = await device.popErrorScope();
    if (error) throw new Error(error.message);
    await frame();
    trace.recordMemory({ peak_gpu_bytes: allocated, wasm_heap_bytes: instance.exports.memory.buffer.byteLength,
      js_heap_bytes: performance.memory?.usedJSHeapSize });
  };
}

export function createHost(imports, finalize) {
  let tick = 0;
  async function render(context) {
    const { surface, trace } = context;
    surface.canvas.onclick = null;
    const present = await prepare(context);
    await present(tick);
    surface.canvas.onclick = async () => {
      if (!trace.ready) return;
      const resolved = ++tick;
      try {
        await present(resolved);
        if (trace.ready) trace.visibleInputFate(resolved, "activate", 0);
      } catch (error) {
        trace.error = String(error);
      }
    };
  }
  return {
    imports,
    async start(context) {
      finalize(context.instance, context.module);
      await render(context);
    },
    restore: render,
  };
}
