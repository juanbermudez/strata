struct PoseInstance80B {
    row0: vec4f,
    row1: vec4f,
    row2: vec4f,
    meta0: vec4f,
    meta1: vec4f,
}

struct OrganicDraw64 {
    indices: vec4u,
    state: vec4f,
    wrinkles: vec4f,
    coat: vec4f,
}

@group(0) @binding(0) var<uniform> vp: mat4x4f;
@group(2) @binding(0) var<storage, read> poses: array<PoseInstance80B>;
@group(2) @binding(4) var<storage, read> draw_rows: array<OrganicDraw64>;

struct OrganicVertex {
    @invariant @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) row_index: u32,
    @location(1) normal: vec3f,
}

@vertex
fn vs_organic(
    @location(0) position: vec3f,
    @location(1) normal: vec3f,
    @builtin(instance_index) instance_index: u32,
) -> OrganicVertex {
    let row = draw_rows[instance_index];
    let pose = poses[row.indices.x];
    let p = vec4f(position, 1.0);
    let world = vec3f(dot(pose.row0, p), dot(pose.row1, p), dot(pose.row2, p));
    let n = vec3f(dot(pose.row0.xyz, normal), dot(pose.row1.xyz, normal), dot(pose.row2.xyz, normal));
    return OrganicVertex(vp * vec4f(world, 1.0), instance_index, n);
}

fn ign(p: vec2f) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715))));
}

fn dither_should_discard(fade: f32, frag_xy: vec2f) -> bool {
    let u = ign(frag_xy);
    return select(u < -fade, u >= fade, fade > 0.0);
}

fn organic_color(v: OrganicVertex) -> vec4f {
    return vec4f(normalize(v.normal) * 0.5 + 0.5, 1.0);
}

@fragment
fn fs_depth_steady() {}

@fragment
fn fs_color_steady(v: OrganicVertex) -> @location(0) vec4f {
    return organic_color(v);
}

@fragment
fn fs_depth_dither(v: OrganicVertex) {
    if dither_should_discard(draw_rows[v.row_index].coat.x, v.position.xy) {
        discard;
    }
}

@fragment
fn fs_color_dither(v: OrganicVertex) -> @location(0) vec4f {
    if dither_should_discard(draw_rows[v.row_index].coat.x, v.position.xy) {
        discard;
    }
    return organic_color(v);
}
