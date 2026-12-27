// The surface a tool, a die or a mould left. Sizes are in metres on the part.
struct Finish {
    color: vec4f, // linear RGB, roughness
    marks: vec4f, // tool mark spacing and slope, skin size and slope
    cover: vec4f, // metallic, paint, dirt, wear
    stain: vec4f, // linear RGB, reach (negative: the colors of heated steel)
    topcoat: vec4f, // linear RGB, roughness (zero: the material's own maps)
}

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
    // Surface response (mode 1 only; all zero in mode 0).
    substrate: vec4f,         // linear substrate RGB, roughness
    response: vec4f,          // metallic, damage_scale, wear_scale, thermal_gain
    response_emission: vec4f, // linear HDR flash RGB, mode (0 or 1)
    // Painted metal (coat_mix.x is zero without a coat).
    coat_primer: vec4f,       // linear RGB, edge wear in metres
    coat_metal: vec4f,        // linear RGB, roughness
    coat_dust: vec4f,         // linear RGB, amount
    coat_mix: vec4f,          // detail tiles per metre, chips, grime, number of finishes
    finishes: array<Finish, 32>,
}

@group(1) @binding(0) var<uniform> mat: Mat;
@group(1) @binding(1) var albedo: texture_2d<f32>;
@group(1) @binding(2) var normals: texture_2d<f32>;
@group(1) @binding(3) var mr: texture_2d<f32>;
@group(1) @binding(4) var occlusion: texture_2d<f32>;
@group(1) @binding(5) var emissive: texture_2d<f32>;
@group(1) @binding(6) var surf_sampler: sampler;
