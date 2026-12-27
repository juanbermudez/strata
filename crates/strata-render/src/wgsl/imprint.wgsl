// The terrain scene uses the pass-local slot for one packed sample per vertex.
@group(2) @binding(3) var<storage, read> imprint: array<u32>;

@vertex fn terrain_vs(v: Vertex, @builtin(instance_index) i: u32, @builtin(vertex_index) j: u32) -> Vary {
    var o = mesh_at(v, i, transform(poses[i], v.pos));
    if j < arrayLength(&imprint) {
        o.soil = unpack4x8unorm(imprint[j]);
    }
    return o;
}

fn churn(base: vec3f, soil: vec4f) -> vec3f {
    let earth = mix(base, vec3f(0.11, 0.065, 0.036) * (0.4 + 3.2 * base.g), soil.x * 0.65);
    return earth * (1. - soil.x * 0.24 - soil.w * 0.45) * (1. - soil.z * 0.94);
}
