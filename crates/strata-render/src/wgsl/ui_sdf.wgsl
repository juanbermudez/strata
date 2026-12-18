// Antialiased vector UI shapes. One instance record per shape, six generated vertices,
// no vertex buffer. Canvas space: +x right, +y down, origin top-left.

struct Inst {
    // quad/bar/glyph: rect xywh; line: endpoints; ring/arc: center.xy, radius, 0
    geom: vec4f,
    // quad/bar: corner radius, fill fraction; line/ring: width; arc: width, start, sweep; glyph: uv_rect
    param: vec4f,
    // premultiplied linear RGBA
    color: vec4f,
    // effective canvas clip min.xy, max.xy
    clip: vec4f,
    // kind (0 quad, 1 line, 2 ring, 3 arc, 4 bar fill, 5 glyph), cap (0 butt, 1 round), canvas, glyph px_range f32 bits
    tags: vec4u,
}

struct Canvas {
    // unit display plane -> clip space (camera already applied)
    mvp: mat4x4f,
    // canvas width, height, conservative AA padding x, y (canvas units)
    size_pad: vec4f,
}

@group(0) @binding(0) var<uniform> camera: mat4x4f;
@group(0) @binding(1) var<storage, read> insts: array<Inst>;
@group(0) @binding(2) var<storage, read> canvases: array<Canvas>;
@group(0) @binding(3) var<storage, read> msdf_atlas: array<u32>;

const KIND_QUAD: u32 = 0u;
const KIND_LINE: u32 = 1u;
const KIND_RING: u32 = 2u;
const KIND_ARC: u32 = 3u;
const KIND_BAR: u32 = 4u;
const KIND_GLYPH: u32 = 5u;

const MSDF_ATLAS_W: u32 = 256u;
const MSDF_ATLAS_H: u32 = 96u;
const MSDF_ATLAS_SIZE: vec2f = vec2f(256.0, 96.0);

fn sample_msdf_atlas(uv: vec2f) -> vec3f {
    let max_coord = vec2f(f32(MSDF_ATLAS_W - 1u), f32(MSDF_ATLAS_H - 1u));
    let coord = clamp(uv * MSDF_ATLAS_SIZE - vec2f(0.5), vec2f(0.0), max_coord);
    let p0 = vec2u(floor(coord));
    let p1 = min(p0 + vec2u(1u, 1u), vec2u(MSDF_ATLAS_W - 1u, MSDF_ATLAS_H - 1u));
    let frac = fract(coord);
    let c00 = unpack4x8unorm(msdf_atlas[p0.y * MSDF_ATLAS_W + p0.x]).rgb;
    let c10 = unpack4x8unorm(msdf_atlas[p0.y * MSDF_ATLAS_W + p1.x]).rgb;
    let c01 = unpack4x8unorm(msdf_atlas[p1.y * MSDF_ATLAS_W + p0.x]).rgb;
    let c11 = unpack4x8unorm(msdf_atlas[p1.y * MSDF_ATLAS_W + p1.x]).rgb;
    return mix(mix(c00, c10, frac.x), mix(c01, c11, frac.x), frac.y);
}

struct V {
    @builtin(position) pos: vec4f,
    @location(0) local: vec2f,
    @location(1) @interpolate(flat) index: u32,
    @location(2) glyph_uv: vec2f,
}

// Conservative axis-aligned canvas bounds of the shape (min.xy, max.xy), caps included.
fn shape_bounds(s: Inst) -> vec4f {
    let kind = s.tags.x;
    let hw = 0.5 * s.param.x;
    if kind == KIND_QUAD || kind == KIND_BAR || kind == KIND_GLYPH {
        return vec4f(s.geom.xy, s.geom.xy + s.geom.zw);
    }
    if kind == KIND_LINE {
        return vec4f(min(s.geom.xy, s.geom.zw) - hw, max(s.geom.xy, s.geom.zw) + hw);
    }
    let r = s.geom.z + hw;
    return vec4f(s.geom.xy - r, s.geom.xy + r);
}

@vertex fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> V {
    let s = insts[ii];
    let c = canvases[s.tags.z];
    var b = shape_bounds(s);
    b = vec4f(b.xy - c.size_pad.zw, b.zw + c.size_pad.zw);
    b = vec4f(max(b.xy, s.clip.xy), min(b.zw, s.clip.zw));
    b = vec4f(b.xy, max(b.zw, b.xy));
    let corners = array<vec2f, 6>(
        vec2f(0.0, 0.0),
        vec2f(1.0, 0.0),
        vec2f(1.0, 1.0),
        vec2f(0.0, 0.0),
        vec2f(1.0, 1.0),
        vec2f(0.0, 1.0),
    );
    let p = mix(b.xy, b.zw, corners[vi]);
    let plane = vec4f(2.0 * p.x / c.size_pad.x - 1.0, 1.0 - 2.0 * p.y / c.size_pad.y, 0.0, 1.0);
    let local_uv = (p - s.geom.xy) / max(s.geom.zw, vec2f(1e-5));
    let glyph_uv = mix(s.param.xy, s.param.zw, local_uv);
    return V(camera * c.mvp * plane, p, ii, glyph_uv);
}

fn cross2(a: vec2f, b: vec2f) -> f32 {
    return a.x * b.y - a.y * b.x;
}

fn round_box(p: vec2f, rect: vec4f, radius: f32) -> f32 {
    let half = 0.5 * rect.zw;
    let q = abs(p - (rect.xy + half)) - half + radius;
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

@fragment fn fs(v: V) -> @location(0) vec4f {
    let s = insts[v.index];
    let p = v.local;
    let kind = s.tags.x;
    let round_cap = s.tags.y == 1u;
    let hw = 0.5 * s.param.x;

    var d = 0.0;
    switch kind {
        case KIND_QUAD: {
            d = round_box(p, s.geom, s.param.x);
        }
        case KIND_LINE: {
            let a = s.geom.xy;
            let ab = s.geom.zw - s.geom.xy;
            let len2 = max(dot(ab, ab), 1e-12);
            if round_cap {
                let t = clamp(dot(p - a, ab) / len2, 0.0, 1.0);
                d = length(p - (a + ab * t)) - hw;
            } else {
                let len = sqrt(len2);
                let dir = ab / len;
                let rel = p - 0.5 * (s.geom.xy + s.geom.zw);
                let qb = abs(vec2f(dot(rel, dir), cross2(dir, rel))) - vec2f(0.5 * len, hw);
                d = length(max(qb, vec2f(0.0))) + min(max(qb.x, qb.y), 0.0);
            }
        }
        case KIND_RING: {
            let to_p = p - s.geom.xy;
            d = abs(length(to_p) - s.geom.z) - hw;
        }
        case KIND_ARC: {
            let to_p = p - s.geom.xy;
            let d_ring = abs(length(to_p) - s.geom.z) - hw;
            let u = vec2f(cos(s.param.y), sin(s.param.y));
            let end = s.param.y + s.param.z;
            let w_end = vec2f(cos(end), sin(end));
            let after_start = cross2(u, to_p);
            let before_end = cross2(to_p, w_end);
            let small = s.param.z <= 3.14159265;
            if round_cap {
                let inside = select(after_start >= 0.0 || before_end >= 0.0,
                                    after_start >= 0.0 && before_end >= 0.0, small);
                let cap_d = min(length(p - (s.geom.xy + u * s.geom.z)),
                                length(p - (s.geom.xy + w_end * s.geom.z))) - hw;
                d = select(cap_d, d_ring, inside);
            } else {
                let sector = select(min(-after_start, -before_end), max(-after_start, -before_end), small);
                d = max(d_ring, sector);
            }
        }
        case KIND_BAR: {
            let d_box = round_box(p, s.geom, s.param.x);
            d = max(d_box, p.x - (s.geom.x + s.geom.z * s.param.y));
        }
        default: {
            d = 0.0;
        }
    }

    // Uniform control flow: derivatives before any clip mask or return.
    let w = max(fwidth(d), 1e-5);
    let duv = max(fwidth(v.glyph_uv), vec2f(1e-5));
    let shape_cov = 1.0 - smoothstep(-0.5 * w, 0.5 * w, d);
    var glyph_cov = 0.0;
    if kind == KIND_GLYPH {
        let clamped_uv = clamp(v.glyph_uv, s.param.xy, s.param.zw);
        let rgb = sample_msdf_atlas(clamped_uv);
        let msdf_sd = max(min(rgb.r, rgb.g), min(max(rgb.r, rgb.g), rgb.b)) - 0.5;
        let px_range = max(bitcast<f32>(s.tags.w), 1.0);
        let unit_range = vec2f(px_range) / MSDF_ATLAS_SIZE;
        let screen_px_range = max(0.5 * dot(unit_range, vec2f(1.0) / duv), 1.0);
        glyph_cov = clamp(screen_px_range * msdf_sd + 0.5, 0.0, 1.0);
    }
    let coverage = select(shape_cov, glyph_cov, kind == KIND_GLYPH);

    let in_clip = all(p >= s.clip.xy) && all(p < s.clip.zw);
    return s.color * (coverage * select(0.0, 1.0, in_clip));
}
