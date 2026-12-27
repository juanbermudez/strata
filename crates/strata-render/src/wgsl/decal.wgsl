
struct ClusterDecal {
    world_to_obb_row0: vec4<f32>,
    world_to_obb_row1: vec4<f32>,
    world_to_obb_row2: vec4<f32>,
    uv_rect_packed: vec2<u32>,
    opacity_normal_f16: u32,
    emissive_roughness_f16: u32,
};

struct DecalSurface {
    albedo: vec3<f32>,
    normal: vec3<f32>,
    roughness: f32,
    metal: f32,
    ao: f32,
    emissive: vec3<f32>,
};

struct SurfaceGrid {
    viewport: vec4f,
    depth: vec4f,
    dims: vec4u,
    records: array<vec2u, 3456>,
    indices: array<u32>,
};
@group(3) @binding(10) var<storage, read> surface_grid: SurfaceGrid;
@group(3) @binding(11) var<storage, read> cluster_decals: array<ClusterDecal>;

fn apply_clustered_decals(
    frag: vec2f, depth: f32,
    world_pos: vec3<f32>,
    geom_normal: vec3<f32>,
    intact: f32,
    surface_in: DecalSurface,
) -> DecalSurface {
    var s = surface_in;
    // Uniform control flow: derivatives must be taken before the divergent loop.
    let dpdx_world = dpdx(world_pos);
    let dpdy_world = dpdy(world_pos);
    let dims = surface_grid.dims;
    if dims.w == 0u { return s; }
    let clip = surface_grid.depth;
    let z = clamp(floor(log(max(depth, clip.x)) * clip.z + clip.w), 0., f32(dims.z - 1u));
    let uv_screen = (frag - surface_grid.viewport.xy) / surface_grid.viewport.zw;
    let xy = min(vec2u(uv_screen * vec2f(dims.xy)), dims.xy - 1u);
    let record = surface_grid.records[xy.x + dims.x * (xy.y + dims.y * u32(z))];
    let start = record.x;
    let end = start + (record.y & 0xffffu);
    let p4 = vec4<f32>(world_pos, 1.0);
    for (var i = start; i < end; i = i + 1u) {
        let d = cluster_decals[surface_grid.indices[i]];
        let local = vec3<f32>(
            dot(d.world_to_obb_row0, p4),
            dot(d.world_to_obb_row1, p4),
            dot(d.world_to_obb_row2, p4),
        );
        if (any(abs(local) > vec3<f32>(1.0))) {
            continue;
        }
        let axis = normalize(d.world_to_obb_row2.xyz);
        let angle_fade = clamp(dot(geom_normal, axis) * 2.0, 0.0, 1.0);
        let box_fade = clamp((1.0 - abs(local.z)) * 4.0, 0.0, 1.0);
        let origin = unpack2x16unorm(d.uv_rect_packed.x);
        let extent = unpack2x16unorm(d.uv_rect_packed.y);
        let uv = origin + clamp(local.xy * vec2f(0.5, -0.5) + 0.5, vec2f(0.004), vec2f(0.996)) * extent;
        let duv_dx = vec2<f32>(
            dot(d.world_to_obb_row0.xyz, dpdx_world),
            -dot(d.world_to_obb_row1.xyz, dpdx_world),
        ) * 0.5 * extent;
        let duv_dy = vec2<f32>(
            dot(d.world_to_obb_row0.xyz, dpdy_world),
            -dot(d.world_to_obb_row1.xyz, dpdy_world),
        ) * 0.5 * extent;
        let texel = textureSampleGrad(detail_atlas, clamp_sampler, uv, 1, duv_dx, duv_dy);
        let on = unpack2x16float(d.opacity_normal_f16);
        let er = unpack2x16float(d.emissive_roughness_f16);
        let coverage = texel.a * on.x * angle_fade * box_fade;
        if coverage < 0.001 { continue; }
        // The same surface maps serve all opaque receivers. Buried paint
        // disappears with the old topsoil, while hot debris still radiates.
        let w = coverage * intact;
        let ts = textureSampleGrad(detail_atlas, clamp_sampler, uv, 2, duv_dx, duv_dy).xyz * 2. - 1.;
        let arm = textureSampleGrad(detail_atlas, clamp_sampler, uv, 3, duv_dx, duv_dy).rgb;
        let slope = normalize(d.world_to_obb_row0.xyz) * ts.x - normalize(d.world_to_obb_row1.xyz) * ts.y;
        s.normal = normalize(s.normal + (slope - dot(slope, geom_normal) * geom_normal) * (w * on.y));
        s.albedo = mix(s.albedo, pow(texel.rgb, vec3f(2.2)), w);
        s.roughness = mix(s.roughness, max(0.045, select(arm.y, er.y, er.y >= 0.)), w);
        s.ao = mix(s.ao, arm.x, w);
        s.metal = mix(s.metal, arm.z, w);
        if er.x > 0. {
            let heat = textureSampleGrad(detail_atlas, clamp_sampler, uv, 4, duv_dx, duv_dy).rgb;
            s.emissive += pow(heat, vec3f(2.2)) * er.x * coverage;
        }
    }
    return s;
}
