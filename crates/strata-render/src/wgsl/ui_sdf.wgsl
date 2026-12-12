// Antialiased vector UI shapes. One instance record per shape, six generated vertices,
// no vertex buffer. Canvas space: +x right, +y down, origin top-left.

struct Inst {
    // quad/bar: rect xywh; line: endpoints; ring/arc: center.xy, radius, 0
    geom: vec4f,
    // quad/bar: corner radius, fill fraction; line/ring: width; arc: width, start, sweep
    param: vec4f,
    // premultiplied linear RGBA
    color: vec4f,
    // effective canvas clip min.xy, max.xy
    clip: vec4f,
    // kind (0 quad, 1 line, 2 ring, 3 arc, 4 bar fill), cap (0 butt, 1 round), canvas, 0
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

struct V {
    @builtin(position) pos: vec4f,
    @location(0) local: vec2f,
    @location(1) @interpolate(flat) index: u32,
}

// Conservative axis-aligned canvas bounds of the shape (min.xy, max.xy), caps included.
fn shape_bounds(s: Inst) -> vec4f {
    let kind = s.tags.x;
    let hw = 0.5 * s.param.x;
    if kind == 0u || kind == 4u {
        return vec4f(s.geom.xy, s.geom.xy + s.geom.zw);
    }
    if kind == 1u {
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
    return V(camera * c.mvp * plane, p, ii);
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

    // Rounded box and partial bar fill (flat moving edge).
    let d_box = round_box(p, s.geom, s.param.x);
    let d_bar = max(d_box, p.x - (s.geom.x + s.geom.z * s.param.y));

    // Segment. Inactive kinds read arbitrary lanes, so every denominator is guarded.
    let a = s.geom.xy;
    let ab = s.geom.zw - s.geom.xy;
    let len2 = max(dot(ab, ab), 1e-12);
    let len = sqrt(len2);
    let t = clamp(dot(p - a, ab) / len2, 0.0, 1.0);
    let d_round_line = length(p - (a + ab * t)) - hw;
    let dir = ab / len;
    let rel = p - 0.5 * (s.geom.xy + s.geom.zw);
    let qb = abs(vec2f(dot(rel, dir), cross2(dir, rel))) - vec2f(0.5 * len, hw);
    let d_butt_line = length(max(qb, vec2f(0.0))) + min(max(qb.x, qb.y), 0.0);

    // Ring and arc about the same center.
    let to_p = p - s.geom.xy;
    let d_ring = abs(length(to_p) - s.geom.z) - hw;
    let u = vec2f(cos(s.param.y), sin(s.param.y));
    let end = s.param.y + s.param.z;
    let w_end = vec2f(cos(end), sin(end));
    let after_start = cross2(u, to_p);
    let before_end = cross2(to_p, w_end);
    let small = s.param.z <= 3.14159265;
    let sector = select(min(-after_start, -before_end), max(-after_start, -before_end), small);
    let d_butt_arc = max(d_ring, sector);
    let inside = select(after_start >= 0.0 || before_end >= 0.0,
                        after_start >= 0.0 && before_end >= 0.0, small);
    let cap_d = min(length(p - (s.geom.xy + u * s.geom.z)),
                    length(p - (s.geom.xy + w_end * s.geom.z))) - hw;
    let d_round_arc = select(cap_d, d_ring, inside);

    var d = d_box;
    d = select(d, select(d_butt_line, d_round_line, round_cap), kind == 1u);
    d = select(d, d_ring, kind == 2u);
    d = select(d, select(d_butt_arc, d_round_arc, round_cap), kind == 3u);
    d = select(d, d_bar, kind == 4u);

    // Uniform control flow: derivatives before any clip mask or return.
    let w = max(fwidth(d), 1e-5);
    let coverage = 1.0 - smoothstep(-0.5 * w, 0.5 * w, d);

    let in_clip = all(p >= s.clip.xy) && all(p < s.clip.zw);
    return s.color * (coverage * select(0.0, 1.0, in_clip));
}
