// Preserve the nearest opaque surface for soft particles at silhouette edges.
@group(0) @binding(0) var samples: texture_multisampled_2d<f32>;
@vertex fn screen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i<<1u)&2u), f32(i&2u));
    return vec4f(uv*2.-1., 0, 1);
}

@fragment fn nearest(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let xy = vec2i(pixel.xy);
    var best = textureLoad(samples, xy, 0);
    for (var i = 1;i<i32(textureNumSamples(samples));i++) {
        let candidate = textureLoad(samples, xy, i);
        if candidate.g<best.g {
            best = candidate;
        }
    }
    return best;
}
