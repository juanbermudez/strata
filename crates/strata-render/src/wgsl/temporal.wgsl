// Temporal antialiasing. Every frame looks through a slightly different part of each pixel, and
// this blends those frames so an edge is the average of many samples. Pixels follow the camera
// through the depth, and things that moved by themselves through a small motion image.
struct Temporal {
    // This frame's camera, with its subpixel offset.
    vp: mat4x4f,
    // Last frame's camera, without one.
    before_vp: mat4x4f,
    // From this frame's clip space to last frame's.
    back: mat4x4f,
    // The subpixel offset, in pixels and in clip space.
    jitter: vec4f,
    // x: 1 when there is no past to blend with.
    state: vec4f,
}
@group(0) @binding(0) var<uniform> t: Temporal;

struct Moved { now: array<vec4f, 3>, before: array<vec4f, 3> }
@group(0) @binding(1) var<storage, read> moved: array<Moved>;

struct Motion {
    @invariant @builtin(position) pos: vec4f,
    @location(0) now: vec4f,
    @location(1) before: vec4f,
    @location(2) @interpolate(flat) lost: u32,
}
// In the motion image: a pixel whose past is of no use.
const LOST = 7.;

@vertex fn motion_vs(@location(0) p: vec3f, @builtin(instance_index) i: u32) -> Motion {
    let h = vec4f(p, 1.);
    let m = moved[i];
    let now = t.vp * vec4f(dot(m.now[0], h), dot(m.now[1], h), dot(m.now[2], h), 1.);
    let before = t.before_vp * vec4f(dot(m.before[0], h), dot(m.before[1], h), dot(m.before[2], h), 1.);
    return Motion(now, vec4f(now.xy - t.jitter.zw * now.w, now.zw), before,
        u32(all(m.before[0] == vec4f(0.))));
}

fn to_uv(clip: vec4f) -> vec2f {
    return clip.xy / max(clip.w, 1e-5) * vec2f(0.5, -0.5) + 0.5;
}

@fragment fn motion_fs(v: Motion) -> @location(0) vec2f {
    if v.lost == 1u { return vec2f(LOST, 0.); }
    return to_uv(v.now) - to_uv(v.before);
}

@group(0) @binding(2) var current: texture_2d<f32>;
@group(0) @binding(3) var history: texture_2d<f32>;
@group(0) @binding(4) var motion: texture_2d<f32>;
@group(0) @binding(5) var depth: texture_depth_2d;
@group(0) @binding(6) var linear: sampler;
// g: below zero where something small flew past.
@group(0) @binding(7) var marks: texture_2d<f32>;

@vertex fn screen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.);
}

fn luma(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }
// Bright samples would otherwise win every average and leave edges jagged.
fn squeeze(c: vec3f) -> vec3f { return c / (1. + luma(c)); }
fn unsqueeze(c: vec3f) -> vec3f { return c / max(1. - luma(c), 1e-4); }

fn ycocg(c: vec3f) -> vec3f {
    return vec3f(dot(c, vec3f(0.25, 0.5, 0.25)), 0.5 * (c.r - c.b), dot(c, vec3f(-0.25, 0.5, -0.25)));
}
fn rgb(c: vec3f) -> vec3f {
    return vec3f(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z);
}

// Catmull-Rom in five taps, so the past does not blur a little more every frame.
fn past(uv: vec2f, size: vec2f) -> vec3f {
    let at = uv * size;
    let mid = floor(at - 0.5) + 0.5;
    let f = at - mid;
    let w0 = f * (-0.5 + f * (1. - 0.5 * f));
    let w1 = 1. + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2. - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let p0 = (mid - 1.) / size;
    let p12 = (mid + w2 / w12) / size;
    let p3 = (mid + 2.) / size;
    let taps = array<vec4f, 5>(
        vec4f(p12.x, p0.y, w12.x * w0.y, 0.),
        vec4f(p0.x, p12.y, w0.x * w12.y, 0.),
        vec4f(p12.x, p12.y, w12.x * w12.y, 0.),
        vec4f(p3.x, p12.y, w3.x * w12.y, 0.),
        vec4f(p12.x, p3.y, w12.x * w3.y, 0.),
    );
    var sum = vec4f(0.);
    for (var k = 0; k < 5; k++) {
        let s = taps[k];
        sum += vec4f(squeeze(textureSampleLevel(history, linear, s.xy, 0.).rgb), 1.) * s.z;
    }
    return max(sum.rgb / sum.w, vec3f(0.));
}

@fragment fn resolve(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let xy = vec2i(pos.xy);
    let dim = vec2i(textureDimensions(current));
    let size = vec2f(dim);
    var near = 1.;
    var near_xy = xy;
    var sum = vec3f(0.);
    var square = vec3f(0.);
    var here = vec3f(0.);
    var weights = 0.;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(xy + vec2i(x, y), vec2i(0), dim - 1);
            let c = ycocg(squeeze(max(textureLoad(current, q, 0).rgb, vec3f(0.))));
            sum += c;
            square += c * c;
            // Weigh each sample by how near it really is to the middle of this pixel.
            let away = vec2f(f32(x), f32(y)) - t.jitter.xy;
            let w = exp(-2.29 * dot(away, away));
            here += c * w;
            weights += w;
            let d = textureLoad(depth, q, 0);
            if d < near { near = d; near_xy = q; }
        }
    }
    here /= weights;
    // The nearest surface leads, so a moving outline takes its edge along.
    var shift = textureLoad(motion, near_xy, 0).rg;
    let lost = shift.x == LOST;
    if shift.x > LOST {
        let uv = (vec2f(near_xy) + 0.5) / size;
        let old = t.back * vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), near, 1.);
        shift = uv - t.jitter.xy / size - to_uv(old);
    }
    let from_uv = pos.xy / size - shift;
    if lost || t.state.x > 0.5 || any(from_uv <= vec2f(0.)) || any(from_uv >= vec2f(1.)) {
        return vec4f(unsqueeze(max(rgb(here), vec3f(0.))), 1.);
    }
    // What the past may still say: colours like the ones around this pixel now.
    let mean = sum / 9.;
    let spread = sqrt(max(square / 9. - mean * mean, vec3f(0.))) * 1.15 + 1e-4;
    let old = ycocg(past(from_uv, size));
    let off = (old - mean) / spread;
    let most = max(abs(off.x), max(abs(off.y), abs(off.z)));
    let kept = mean + (old - mean) / max(most, 1.);
    // Fast pixels lean on the present, and a flash or a spark shows at full strength at once.
    let speed = length(shift * size);
    let flash = smoothstep(0.06, 0.25, here.x - old.x) * smoothstep(0.70, 0.88, here.x * 1.0);
    let fleeting = clamp(-1.5 * textureLoad(marks, xy, 0).g, 0., 1.);
    let fresh = max(mix(0.08, 0.20, clamp(speed / 24., 0., 1.)), max(flash, fleeting));
    let c = mix(kept, here, fresh);
    return vec4f(unsqueeze(max(rgb(c), vec3f(0.))), 1.);
}
