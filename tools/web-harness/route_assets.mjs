// Self-contained diagnostic products for the harness, not a production scene cook.
import { readFile } from "node:fs/promises";
import { join } from "node:path";

function primaryMesh() {
  // Raw rigid STR2 v1. Vertex44B, local u32 indices and the canonical directory
  // order from strata-asset/src/{abi,sections,writer}. All payloads align to 16.
  const vertices = Buffer.alloc(4 * 44);
  for (let i = 0; i < 4; i++) {
    const x = i & 1, y = i >> 1, at = i * 44;
    vertices.writeFloatLE(x * 2 - 1, at);
    vertices.writeFloatLE(1 - y * 2, at + 4);
    vertices.writeFloatLE(1, at + 20);
    vertices.writeInt16LE(32767, at + 24);
    vertices.writeInt16LE(32767, at + 30);
    vertices.writeFloatLE(x, at + 32);
    vertices.writeFloatLE(y, at + 36);
  }
  const indices = Buffer.alloc(24);
  [0, 2, 1, 1, 2, 3].forEach((index, i) => indices.writeUInt32LE(index, 4 * i));
  const lod = Buffer.alloc(48), submesh = Buffer.alloc(16), material = Buffer.alloc(48);
  lod.writeUInt32LE(4, 4);
  lod.writeUInt32LE(6, 16);
  submesh.writeUInt32LE(6, 8);
  material.writeUInt32LE(1);
  const sections = [
    ["VTX4", 44, vertices], ["IDX4", 4, indices], ["LODS", 48, lod],
    ["SUBM", 16, submesh], ["MATR", 48, material], ["MPRM", 256, Buffer.alloc(256)],
  ];
  const header = Buffer.alloc(32), directory = Buffer.alloc(32 * sections.length);
  const parts = [header];
  let offset = 32;
  for (const [i, [tag, stride, bytes]] of sections.entries()) {
    const at = i * 32;
    directory.write(tag, at);
    directory.writeUInt16LE(stride, at + 6);
    directory.writeUInt32LE(bytes.length / stride, at + 8);
    directory.writeUInt32LE(bytes.length, at + 12);
    directory.writeBigUInt64LE(BigInt(offset), at + 16);
    directory.writeBigUInt64LE(BigInt(bytes.length), at + 24);
    const pad = Buffer.alloc((-bytes.length) & 15);
    parts.push(bytes, pad);
    offset += bytes.length + pad.length;
  }
  header.write("STR2");
  header.writeUInt16LE(1, 4);
  header.writeUInt16LE(2, 6);
  header.writeUInt32LE(sections.length, 12);
  header.writeBigUInt64LE(BigInt(offset + directory.length), 16);
  header.writeBigUInt64LE(BigInt(offset), 24);
  return Buffer.concat([...parts, directory]);
}

// Single-level KTX2 with Khronos basic DFD v2, as in strata-cli/src/cook/ktx2.
function ktx2({ vk, model, edge, samples, bytes, size, layers = 0, pixels }) {
  const dfd = Buffer.alloc(28 + samples * 16);
  dfd.writeUInt32LE(dfd.length);
  dfd.writeUInt16LE(2, 8);
  dfd.writeUInt16LE(dfd.length - 4, 10);
  const srgb = [43, 146, 158].includes(vk);
  dfd.set([model, 1, srgb ? 2 : 1, 0, edge - 1, edge - 1, 0, 0, bytes], 12);
  const bits = bytes * 8 / samples;
  for (let i = 0; i < samples; i++) {
    const at = 28 + i * 16;
    const channel = i === 3 ? (srgb ? 31 : 15) : i;
    dfd.set([i * bits, 0, bits - 1, channel], at);
    dfd.writeUInt32LE(bits === 8 ? 255 : 0xffffffff, at + 12);
  }
  const header = Buffer.alloc(Math.ceil((104 + dfd.length) / 16) * 16);
  header.write("\xabKTX 20\xbb\r\n\x1a\n", "latin1");
  [vk, 1, size, size, 0, layers, 1, 1, 0, 104, dfd.length].forEach((v, i) => header.writeUInt32LE(v, 12 + i * 4));
  [header.length, pixels.length, pixels.length].forEach((v, i) => header.writeBigUInt64LE(BigInt(v), 80 + i * 8));
  header.set(dfd, 104);
  return Buffer.concat([header, pixels]);
}

function solidBlock(vk, rgba) {
  const block = Buffer.alloc(16);
  if (vk === 146) {
    // BC7 mode 6, identical endpoints, both p-bits set, zero selectors.
    let bits = 0x40n | (3n << 63n);
    rgba.forEach((c, i) => {
      const value = BigInt(c >> 1);
      bits |= (value | value << 7n) << BigInt(7 + 14 * i);
    });
    block.writeBigUInt64LE(BigInt.asUintN(64, bits));
    block.writeBigUInt64LE(bits >> 64n, 8);
  } else if (vk === 141) {
    // BC5, two constant BC4 channels.
    block[0] = rgba[0];
    block[8] = rgba[1];
  } else {
    // ASTC LDR void extent, all coordinates set to 0x1fff.
    block.fill(255, 0, 8);
    block.set([0xfc, 0xfd]);
    rgba.forEach((c, i) => block.writeUInt16LE(c * 257, 8 + 2 * i));
  }
  return block;
}

function textures() {
  const result = [];
  for (const [variant, role, vk, model, samples, format] of [
    ["Bc", "color", 146, 134, 1, "bc7-rgba-unorm-srgb"],
    ["Bc", "mask", 141, 132, 2, "bc5-rg-unorm"],
    ["Astc", "color", 158, 162, 1, "astc-4x4-unorm-srgb"],
    ["Astc", "mask", 157, 162, 1, "astc-4x4-unorm"],
    ["Raw256", "color", 43, 1, 4, "rgba8unorm-srgb"],
    ["Raw256", "mask", 16, 1, 2, "rg8unorm"],
  ]) {
    const raw = variant === "Raw256";
    const size = raw ? 256 : 512, edge = raw ? 1 : 4, bytes = raw ? samples : 16;
    const width = size / edge;
    const palette = role === "color" ? [[31, 83, 131, 255], [63, 201, 189, 255]]
      : [[145, 215, 0, 255], [239, 137, 0, 255]];
    const blocks = palette.map(c => raw ? Buffer.from(c.slice(0, bytes)) : solidBlock(vk, c));
    const pixels = Buffer.alloc(width * width * bytes);
    for (let y = 0; y < width; y++) {
      for (let x = 0; x < width; x++) {
        const index = (Math.floor(x * 8 / width) ^ Math.floor(y * 8 / width)) & 1;
        pixels.set(blocks[index], (y * width + x) * bytes);
      }
    }
    result.push({ url: variant + "-" + role + ".ktx2", role, variant, format,
      data: ktx2({ vk, model, edge, samples, bytes, size, pixels }) });
  }
  const pixels = Buffer.alloc(64 * 64 * 3 * 4);
  for (let i = 0; i < pixels.length / 4; i++) {
    const u = (i % 64) / 63, v = (i >> 6 & 63) / 63, layer = i >> 12;
    const gain = Math.round(255 * [u, v, Math.sqrt(u * v)][layer]);
    pixels.set([gain, gain, gain, 255], i * 4);
  }
  result.push({ url: "shading_luts.ktx2", role: "lut", format: "rgba8unorm",
    data: ktx2({ vk: 37, model: 1, edge: 1, samples: 4, bytes: 4, size: 64, layers: 3, pixels }) });
  return result;
}

async function fontMetrics(app, family) {
  const hex = await readFile(join(app, "assets/fonts", family + ".ttf.hex"), "utf8");
  const font = Buffer.from(hex.replace(/\s/g, ""), "hex");
  const tables = {};
  for (let i = 0; i < font.readUInt16BE(4); i++) {
    const at = 12 + i * 16;
    tables[font.toString("ascii", at, at + 4)] = font.readUInt32BE(at + 8);
  }
  const metrics = font.readUInt16BE(tables.hhea + 34);
  const count = Math.min(128, font.readUInt16BE(tables.maxp + 4));
  const advances = Array.from({ length: count }, (_, id) =>
    [id, font.readUInt16BE(tables.hmtx + 4 * Math.min(id, metrics - 1))]);
  return JSON.stringify({ schema: "strata.font_metrics.v1", family,
    units_per_em: font.readUInt16BE(tables.head + 18), advances, kern: [], gsub: {} });
}

export async function routeAssets(app) {
  return [
    { url: "primary.str2", category: "primary_str2", role: "mesh", data: primaryMesh() },
    ...textures().map(row => ({ ...row, category: "textures_luts" })),
    ...await Promise.all(["ChakraPetch-SemiBold", "IBMPlexMono-Medium"].map(async family => ({
      url: family + ".json", category: "ui_fonts", role: family, data: await fontMetrics(app, family),
    }))),
    { url: "lighting.json", category: "scene_lighting", role: "lighting",
      data: JSON.stringify({ clear: [0.018, 0.032, 0.065, 1], exposure: 1.2 }) },
  ];
}
