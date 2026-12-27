// The fog grid: a box of cells in front of the eye, thin slices near and thick ones far.
const FOG_NEAR: f32 = 0.5;
const FOG_FAR: f32 = 180.;

fn fog_slice_depth(slice: f32, slices: f32) -> f32 {
    return FOG_NEAR * pow(FOG_FAR / FOG_NEAR, slice / slices);
}

// Light added by local fog in front of a point, and the share of light it lets through.
fn fog_in_front(grid: texture_3d<f32>, uv: vec2f, z: f32) -> vec4f {
    let slices = f32(textureDimensions(grid).z);
    // Each cell holds the total up to its far face.
    let w = log(max(z, FOG_NEAR) / FOG_NEAR) / log(FOG_FAR / FOG_NEAR) - 0.5 / slices;
    let first = 0.5 / slices;
    let fog = textureSampleLevel(grid, clamp_sampler, vec3f(uv, clamp(w, first, 1. - first)), 0.);
    // Fade in over the first cell, which has nothing before it to blend from.
    return mix(vec4f(0., 0., 0., 1.), fog, clamp(w * slices + 0.5, 0., 1.));
}
