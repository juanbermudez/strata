struct Quad {
    transform: mat4x4f,
    tint: vec4f
}

@group(0) @binding(0) var<uniform> quad: Quad;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var s: sampler;
struct V {
    @builtin(position) p: vec4f,
    @location(0) uv: vec2f
}

@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let corners = array<vec2f, 6>(vec2f(-1, -1), vec2f(1, -1), vec2f(1, 1), vec2f(-1, -1), vec2f(1, 1), vec2f(-1, 1));
    let p = corners[i];
    return V(quad.transform*vec4f(p, 0, 1), p*vec2f(0.5, -0.5)+0.5);
}

@fragment fn fs(v: V) -> @location(0) vec4f {
    return textureSample(tex, s, v.uv)*quad.tint;
}
