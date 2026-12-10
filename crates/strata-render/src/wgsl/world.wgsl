struct Mat {
    color: vec4f,
    factors: vec4f,
    emission: vec4f, // RGB radiance, w is SurfaceKind
    maps: vec4f,
    atlas: vec4f,
    // x: detail_scale, y: detail_strength, z: subsurface, w: detail_slot (0..3)
    detail: vec4f,
    water: vec4f,
    natural: vec4f,
    top_cover: vec4f,
    water_flow: vec4f,
    water_bed: vec4f,
}

@group(1) @binding(0) var<uniform> mat: Mat;
@group(1) @binding(1) var albedo: texture_2d<f32>;
@group(1) @binding(2) var normals: texture_2d<f32>;
@group(1) @binding(3) var mr: texture_2d<f32>;
@group(1) @binding(4) var occlusion: texture_2d<f32>;
@group(1) @binding(5) var emissive: texture_2d<f32>;
@group(1) @binding(6) var surf_sampler: sampler;
