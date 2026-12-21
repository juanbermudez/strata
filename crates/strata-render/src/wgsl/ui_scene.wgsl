struct Inst {
    geom: vec4f,
    param: vec4f,
    color: vec4f,
    clip: vec4f,
    tags: vec4u,
}

struct Canvas {
    mvp: mat4x4f,
    size_pad: vec4f,
}

@group(0) @binding(0) var<uniform> camera: mat4x4f;
@group(0) @binding(1) var<storage, read> insts: array<Inst>;
@group(0) @binding(2) var<storage, read> canvases: array<Canvas>;
@group(1) @binding(0) var glyph_r8: texture_2d<f32>;
@group(1) @binding(1) var mtsdf: texture_2d<f32>;
@group(1) @binding(2) var cmap_lut: texture_2d<f32>;
@group(1) @binding(3) var linear_samp: sampler;
@group(3) @binding(0) var portrait_or_scalar: texture_2d<f32>;
@group(3) @binding(1) var clamp_samp: sampler;

const QUAD = 0u;
const LINE = 1u;
const RING = 2u;
const ARC = 3u;
const BAR = 4u;
const GLYPH = 5u;
const POLY_SEG = 6u;
const MARKER = 7u;
const HEATMAP = 8u;
const COMPARE_BAR = 9u;
const IMAGE = 10u;

struct V {
    @builtin(position) pos: vec4f,
    @location(0) p: vec2f,
    @location(1) @interpolate(flat) index: u32,
}

@vertex fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> V {
    let s = insts[ii];
    let c = canvases[s.tags.z];
    let hw = 0.5 * s.param.x;
    var lo = s.geom.xy;
    var hi = lo + s.geom.zw;
    switch s.tags.x {
        case LINE, POLY_SEG: {
            lo = min(s.geom.xy, s.geom.zw) - hw;
            hi = max(s.geom.xy, s.geom.zw) + hw;
        }
        case RING, ARC, MARKER: {
            let r = s.geom.z + hw;
            lo = s.geom.xy - r;
            hi = s.geom.xy + r;
        }
        default: {}
    }
    let pad = select(c.size_pad.zw, vec2f(0.0), s.tags.x == GLYPH);
    lo = max(lo - pad, s.clip.xy);
    hi = max(lo, min(hi + pad, s.clip.zw));
    let corners = array<vec2f, 6>(vec2f(0,0), vec2f(1,0), vec2f(1,1),
                                 vec2f(0,0), vec2f(1,1), vec2f(0,1));
    let p = mix(lo, hi, corners[vi]);
    let plane = vec4f((2.0 * p / c.size_pad.xy - 1.0) * vec2f(1,-1), 0, 1);
    return V(camera * c.mvp * plane, p, ii);
}

fn box_sd(delta: vec2f, extent: vec2f, radius: f32) -> f32 {
    let r = clamp(radius, 0.0, min(extent.x, extent.y));
    let q = abs(delta) - extent + r;
    return length(max(q, vec2f(0))) + min(max(q.x, q.y), 0.0) - r;
}

fn premul(c: vec4f) -> vec4f {
    return vec4f(c.rgb * c.a, c.a);
}

fn cross2(a: vec2f, b: vec2f) -> f32 {
    return a.x * b.y - a.y * b.x;
}

@fragment fn fs(input: V) -> @location(0) vec4f {
    let s = insts[input.index];
    let p = input.p;
    let rel = p - s.geom.xy;
    let extent = 0.5 * s.geom.zw;
    let delta = rel - extent;
    let kind = s.tags.x;
    let hw = 0.5 * s.param.x;
    var color = premul(s.color);
    var d = 0.0;
    switch kind {
        case QUAD: {
            let corner = select(0u, 1u, delta.x > 0.0) ^ select(0u, 3u, delta.y > 0.0);
            let r = select(0.0, s.param.x, (s.tags.y & (1u << corner)) != 0u);
            d = box_sd(delta, extent, r);
            if s.param.z > 0.0 {
                let border = premul(unpack4x8unorm(s.tags.w));
                color = mix(color, border, clamp(d + s.param.z + 0.5, 0.0, 1.0));
            }
        }
        case LINE, POLY_SEG: {
            let ab = s.geom.zw - s.geom.xy;
            let len2 = max(dot(ab, ab), 1e-12);
            if s.tags.y == 1u {
                d = length(rel - ab * clamp(dot(rel, ab) / len2, 0.0, 1.0)) - hw;
            } else {
                let dir = ab * inverseSqrt(len2);
                let q = vec2f(dot(rel, dir) - 0.5 * sqrt(len2), cross2(dir, rel));
                d = box_sd(q, vec2f(0.5 * sqrt(len2), hw), 0.0);
            }
        }
        case RING, ARC: {
            d = abs(length(rel) - s.geom.z) - hw;
            if kind == ARC && s.param.z < 6.2831853 {
                let end = s.param.y + s.param.z;
                let a = vec2f(cos(s.param.y), sin(s.param.y));
                let b = vec2f(cos(end), sin(end));
                let u = cross2(rel, a);
                let v = cross2(b, rel);
                let sector = select(min(u,v), max(u,v), s.param.z <= 3.14159265);
                if s.tags.y == 1u {
                    if sector > 0.0 {
                        d = min(length(rel - a*s.geom.z), length(rel - b*s.geom.z)) - hw;
                    }
                } else {
                    d = max(d, sector);
                }
            }
        }
        case BAR: {
            d = max(box_sd(delta, extent, s.param.x), rel.x - s.geom.z * s.param.y);
        }
        case GLYPH: {
            let texel = mix(s.param.xy, s.param.zw, rel / s.geom.zw);
            if s.tags.w == 0u {
                let uv = texel / vec2f(textureDimensions(glyph_r8));
                return color * textureSampleLevel(glyph_r8, linear_samp, uv, 0.0).r;
            }
            let uv = texel / vec2f(textureDimensions(mtsdf));
            let m = textureSampleLevel(mtsdf, linear_samp, uv, 0.0);
            let median = max(min(m.r,m.g), min(max(m.r,m.g),m.b));
            let sd = select(m.a, median, abs(m.a - 0.5) < 0.25) - 0.5;
            let scale = s.geom.z / max(s.param.z - s.param.x, 1.0);
            return color * clamp(0.5 + sd * 8.0 * scale, 0.0, 1.0);
        }
        case MARKER: {
            d = length(rel) - s.geom.z;
        }
        case HEATMAP: {
            let dims = vec2i(textureDimensions(portrait_or_scalar));
            let cell = clamp(vec2i(rel / s.geom.zw * vec2f(dims)), vec2i(0), dims - 1);
            let v = textureLoad(portrait_or_scalar, cell, 0).r;
            if v <= -65503.75 { return vec4f(0); }
            let t = clamp((v - s.param.x) / max(s.param.y - s.param.x, 1e-8), 0.0, 1.0);
            color = premul(textureLoad(cmap_lut, vec2i(i32(round(t * 255.0)),i32(s.tags.y)), 0));
            d = box_sd(delta, extent, 0.0);
        }
        case COMPARE_BAR: {
            let shift = extent.x * s.param.y * 0.5;
            d = box_sd(delta - vec2f(shift,0), vec2f(abs(shift),extent.y), s.param.x);
        }
        case IMAGE: {
            let inset = 0.5 / vec2f(textureDimensions(portrait_or_scalar));
            let uv = clamp(mix(s.param.xy,s.param.zw,rel/s.geom.zw),s.param.xy+inset,s.param.zw-inset);
            color = premul(textureSampleLevel(portrait_or_scalar, clamp_samp, uv, 0.0));
            d = box_sd(delta, extent, bitcast<f32>(s.tags.w));
        }
        default: { return vec4f(0); }
    }
    return color * clamp(0.5 - d, 0.0, 1.0);
}
