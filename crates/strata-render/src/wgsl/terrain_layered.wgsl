struct TerrainMat {
    // xyz: layer 0, 1, 2 world-space UV repeat frequencies; w: base normal scale
    uv_scales: vec4f,
    // x: pom_strength, y: puddle_level, z: blend_depth, w: has_splat_mask (>0.5)
    params: vec4f,
    // xy: splat world origin XZ, zw: splat world inv_size XZ
    splat_bounds: vec4f,
    // rgb: base material tint, a: heat baseline
    tint: vec4f,
    macro_params: vec4f,
    macro_low: vec4f,
    macro_high: vec4f,
}

@group(1) @binding(0) var<uniform> terrain_u: TerrainMat;
@group(1) @binding(1) var layer_albedo: texture_2d_array<f32>;
@group(1) @binding(2) var layer_normal: texture_2d_array<f32>;
@group(1) @binding(3) var layer_arm: texture_2d_array<f32>;
@group(1) @binding(4) var layer_height: texture_2d_array<f32>;
@group(1) @binding(5) var splat_tex: texture_2d<f32>;
@group(1) @binding(6) var surf_sampler: sampler;

fn height_blend_weights(h0: f32, h1: f32, h2: f32, w: vec3f, depth: f32) -> vec3f {
    let eligible = w > vec3f(0.001);
    let score = select(vec3f(-1e6), vec3f(h0,h1,h2) + w, eligible);
    let peak = max(score.x, max(score.y, score.z));
    let blend = select(vec3f(0.), max(score - peak + depth, vec3f(0.)), eligible);
    return blend / max(dot(blend, vec3f(1.)), 1e-6);
}

fn sample_composite_height(xz: vec2f, w: vec3f, depth: f32) -> f32 {
    let h0 = textureSampleLevel(layer_height, surf_sampler, xz * terrain_u.uv_scales.x, 0, 0.0).r;
    let h1 = textureSampleLevel(layer_height, surf_sampler, xz * terrain_u.uv_scales.y, 1, 0.0).r;
    let h2 = textureSampleLevel(layer_height, surf_sampler, xz * terrain_u.uv_scales.z, 2, 0.0).r;
    let bw = height_blend_weights(h0, h1, h2, w, depth);
    return h0 * bw.x + h1 * bw.y + h2 * bw.z;
}

@fragment fn terrain_layered(i: Vary) -> Output {
    let ns = normalize(i.n);
    let t = normalize(i.t.xyz);
    let bt = cross(ns, t) * i.t.w;
    let v = normalize(f.eye.xyz - i.world);

    // Precompute screen-space UV derivatives in guaranteed uniform control flow.
    let uv0_base = i.world.xz * terrain_u.uv_scales.x;
    let uv1_base = i.world.xz * terrain_u.uv_scales.y;
    let uv2_base = i.world.xz * terrain_u.uv_scales.z;
    let ddx0 = dpdx(uv0_base);
    let ddy0 = dpdy(uv0_base);
    let ddx1 = dpdx(uv1_base);
    let ddy1 = dpdy(uv1_base);
    let ddx2 = dpdx(uv2_base);
    let ddy2 = dpdy(uv2_base);

    // Resolve macro layer weights (Layer 0: Road/Asphalt, Layer 1: Mud/Soil, Layer 2: Rubble/Gravel).
    var w: vec3f;
    if terrain_u.params.w > 0.5 {
        let splat_uv = select(
            i.uv,
            (i.world.xz - terrain_u.splat_bounds.xy) * terrain_u.splat_bounds.zw,
            terrain_u.splat_bounds.z > 0.0 && terrain_u.splat_bounds.w > 0.0
        );
        let sw = textureSampleLevel(splat_tex, clamp_sampler, clamp(splat_uv, vec2f(0.0), vec2f(1.0)), 0.0).rgb;
        let sum = sw.x + sw.y + sw.z;
        w = select(vec3f(1.0, 0.0, 0.0), sw / sum, sum > 0.001);
    } else if i.weights.x + i.weights.y + i.weights.z > 0.01 {
        w = i.weights / (i.weights.x + i.weights.y + i.weights.z);
    } else {
        // Procedural fallback road corridor + damp muddy shoulders + rocky/rubble outer banks.
        let warp = (lattice_fbm(vec3f(i.world.x * 0.06, 0.0, i.world.z * 0.06)) - 0.5) * 3.5;
        let road = 1.0 - smoothstep(3.2, 6.4, abs(i.world.x + warp));
        let slope = 1.0 - clamp(ns.y, 0.0, 1.0);
        let rubble_noise = lattice_fbm(vec3f(i.world.x * 0.14 + 7.0, 1.0, i.world.z * 0.14 - 3.0));
        let rubble = clamp(smoothstep(0.06, 0.25, slope) + smoothstep(0.56, 0.78, rubble_noise) * (1.0 - road), 0.0, 1.0);
        let mud = clamp((1.0 - road) * (1.0 - rubble * 0.65) + (1.0 - i.ao) * 0.65, 0.0, 1.0);
        let sum = max(road + mud + rubble, 0.001);
        w = vec3f(road, mud, rubble) / sum;
    }

    if terrain_u.macro_params.w > 0. {
        let p = i.world * 0.49;
        let breakup = vec3f(lattice_noise(p), lattice_noise(p+12.), lattice_noise(p+24.));
        w *= max(vec3f(0.01), 1. + (breakup*2.-1.) * terrain_u.macro_params.w);
        w /= max(dot(w, vec3f(1.)), 1e-6);
    }
    let depth = max(terrain_u.params.z, 0.02);
    let pom_strength = select(terrain_u.params.x, f.extra.z, f.extra.z >= 0.0);
    let puddle_level = select(terrain_u.params.y, f.extra.w, f.extra.w >= 0.0);

    // Adaptive 4-6 step Parallax Occlusion Mapping (POM) fading smoothly with camera distance.
    let cam_dist = length(f.eye.xyz - i.world);
    let pom_fade = 1.0 - smoothstep(12.0, 42.0, cam_dist);
    let eff_pom = clamp(pom_strength * pom_fade, 0.0, 0.18);
    var pom_xz = i.world.xz;
    if eff_pom > 0.001 {
        let vz = max(dot(v, ns), 0.18);
        let step_count = i32(round(mix(6.0, 4.0, clamp(vz, 0.0, 1.0))));
        let layer_step = 1.0 / f32(step_count);
        // Project view ray onto world XZ plane scaled by inverse vertical cosine.
        let view_dir_xz = vec2f(v.x, v.z) / vz;
        let max_offset = clamp(view_dir_xz * eff_pom, vec2f(-0.35), vec2f(0.35));
        let delta_xz = max_offset * layer_step;

        var cur_xz = i.world.xz;
        var cur_ray_depth = 0.0;
        var cur_map_depth = 1.0 - sample_composite_height(cur_xz, w, depth);
        var prev_ray_depth = cur_ray_depth;
        var prev_map_depth = cur_map_depth;
        for (var s = 0; s < 6; s++) {
            if s >= step_count || cur_ray_depth >= cur_map_depth {
                break;
            }
            prev_ray_depth = cur_ray_depth;
            prev_map_depth = cur_map_depth;
            cur_xz -= delta_xz;
            cur_ray_depth += layer_step;
            cur_map_depth = 1.0 - sample_composite_height(cur_xz, w, depth);
        }
        // Linear secant refinement between the straddling POM layers.
        let after_d = cur_map_depth - cur_ray_depth;
        let before_d = prev_map_depth - prev_ray_depth;
        let denom = after_d - before_d;
        let frac = select(0.0, clamp(after_d / denom, 0.0, 1.0), abs(denom) > 0.0001);
        pom_xz = cur_xz + delta_xz * frac;
    }

    // Sample all 3 layers at the POM-displaced coordinates with pre-POM gradients.
    let uv0 = pom_xz * terrain_u.uv_scales.x;
    let uv1 = pom_xz * terrain_u.uv_scales.y;
    let uv2 = pom_xz * terrain_u.uv_scales.z;

    let h0 = textureSampleGrad(layer_height, surf_sampler, uv0, 0, ddx0, ddy0).r;
    let h1 = textureSampleGrad(layer_height, surf_sampler, uv1, 1, ddx1, ddy1).r;
    let h2 = textureSampleGrad(layer_height, surf_sampler, uv2, 2, ddx2, ddy2).r;

    // True height-map blending (`height_lerp`) — mud & rubble settle crisply inside low cavities.
    let bw = height_blend_weights(h0, h1, h2, w, depth);
    let blended_h = h0 * bw.x + h1 * bw.y + h2 * bw.z;

    let a0 = textureSampleGrad(layer_albedo, surf_sampler, uv0, 0, ddx0, ddy0).rgb;
    let a1 = textureSampleGrad(layer_albedo, surf_sampler, uv1, 1, ddx1, ddy1).rgb;
    let a2 = textureSampleGrad(layer_albedo, surf_sampler, uv2, 2, ddx2, ddy2).rgb;
    var base = (a0 * bw.x + a1 * bw.y + a2 * bw.z) * terrain_u.tint.rgb;

    let ratio = terrain_u.macro_params.x;
    if ratio > 0.001 && cam_dist > terrain_u.macro_params.y {
        let far_color = bw.x * textureSampleGrad(layer_albedo, surf_sampler, uv0*ratio, 0, ddx0*ratio, ddy0*ratio).rgb
            + bw.y * textureSampleGrad(layer_albedo, surf_sampler, uv1*ratio, 1, ddx1*ratio, ddy1*ratio).rgb
            + bw.z * textureSampleGrad(layer_albedo, surf_sampler, uv2*ratio, 2, ddx2*ratio, ddy2*ratio).rgb;
        base = mix(base, far_color * terrain_u.tint.rgb, smoothstep(terrain_u.macro_params.y, max(terrain_u.macro_params.z, terrain_u.macro_params.y+0.01), cam_dist));
    }
    let n0 = textureSampleGrad(layer_normal, surf_sampler, uv0, 0, ddx0, ddy0).xyz * 2.0 - 1.0;
    let n1 = textureSampleGrad(layer_normal, surf_sampler, uv1, 1, ddx1, ddy1).xyz * 2.0 - 1.0;
    let n2 = textureSampleGrad(layer_normal, surf_sampler, uv2, 2, ddx2, ddy2).xyz * 2.0 - 1.0;
    let nt_raw = n0 * bw.x + n1 * bw.y + n2 * bw.z;
    let nt = normalize(vec3f(nt_raw.xy * terrain_u.uv_scales.w, max(nt_raw.z, 0.001)));
    var n = normalize(ns * nt.z + t * nt.x + bt * nt.y);

    let arm0 = textureSampleGrad(layer_arm, surf_sampler, uv0, 0, ddx0, ddy0).rgb;
    let arm1 = textureSampleGrad(layer_arm, surf_sampler, uv1, 1, ddx1, ddy1).rgb;
    let arm2 = textureSampleGrad(layer_arm, surf_sampler, uv2, 2, ddx2, ddy2).rgb;
    let arm = arm0 * bw.x + arm1 * bw.y + arm2 * bw.z;
    var ao = clamp(i.ao * arm.r * (1. - i.soil.w * 0.36), 0.05, 1.0);
    var rough = clamp(arm.g, 0.045, 1.0);
    var metal = clamp(arm.b, 0.0, 1.0);

    if terrain_u.macro_low.a > 0. {
        let tint = mix(terrain_u.macro_low.rgb, terrain_u.macro_high.rgb, lattice_fbm(i.world * 0.047));
        base *= mix(vec3f(1.), tint, terrain_u.macro_low.a);
    }
    let g = ground_at(i.world);
    let effective_wet = max(clamp(f.weather.w, 0., 1.), g.cover * 0.85);
    let puddle_noise = lattice_fbm(vec3f(i.world.x * 0.09, 0.25, i.world.z * 0.09));
    let puddle_thresh = puddle_level * effective_wet * (0.50 + 0.85 * puddle_noise) + (1.0 - i.ao) * 0.22 * effective_wet;
    let dampness = clamp((1.-smoothstep(puddle_thresh - 0.05, puddle_thresh + 0.20, blended_h)) * effective_wet, 0.0, 1.0);
    let flat_slope = smoothstep(0.78, 0.95, ns.y);
    let puddle_mask = max(i.soil.y * smoothstep(0.13, 0.45, i.soil.w) * flat_slope, (1.-smoothstep(puddle_thresh - 0.065, puddle_thresh + 0.075, blended_h))
        * smoothstep(0.08, 0.30, effective_wet)
        * flat_slope);

    let intact = 1. - smoothstep(0.08, 0.68, max(i.soil.x, i.soil.z));
    let paint = apply_clustered_decals(i.pos.xy, distance_z(i.world), i.world, ns, intact,
        DecalSurface(base, n, rough, metal, ao, vec3f(0.)));
    base = paint.albedo;
    n = paint.normal;
    rough = paint.roughness;
    metal = paint.metal;
    ao = paint.ao;

    // Porous darkening on damp mud/asphalt rims + flat ripple-perturbed water meniscus in puddles.
    base = churn(base, i.soil) * mix(1.0, 0.48, max(dampness, i.soil.y));
    rough = mix(rough, 0.95, i.soil.x * 0.75);
    let rain_amp = (0.005 + 0.018 * f.sun_dir.w) * puddle_mask;
    let r1 = sin(i.world.x * 27.0 + i.world.z * 19.0 + f.eye.w * 4.5);
    let r2 = cos(i.world.x * 39.0 - i.world.z * 31.0 - f.eye.w * 3.8);
    let water_n = normalize(vec3f(r1 * rain_amp, 1.0, r2 * rain_amp));
    n = normalize(mix(n, water_n, puddle_mask));
    rough = mix(mix(rough, rough * 0.65, dampness), 0.045, puddle_mask);
    metal = mix(metal, 0.0, puddle_mask);

    let z = distance_z(i.world);
    if f.extra.y > 0.5 {
        return output(albedo_calibration_color(base, metal), 0.0, z, 1.0);
    }

    rough = specular_aa(n, rough);
    let nv = max(dot(n, v), 0.001);
    let l = f.sun_dir.xyz;
    let nl_sun = max(dot(n, l), 0.0);
    let ss_ao_contact = sample_ao_contact(i.pos.xy);
    var csm_vis = 0.0;
    if nl_sun > 0.0 {
        csm_vis = visibility(i.world, n, nl_sun, z, i.pos.xy);
    }
    let sun_vis = csm_vis * ss_ao_contact.y;
    var color = direct(n, v, l, base, metal, rough) * f.sun.rgb * sun_vis;
    color += paint.emissive;
    color += local_lighting(i.world, n, v, base, metal, rough, i.pos.xy);

    let spec = textureSampleLevel(env, clamp_sampler, reflect(-v, n), rough * 5.0).rgb;
    let brdf = textureSampleLevel(lut, clamp_sampler, vec2f(nv, rough), 0.0).rg;
    let indirect_ao = vec3f(ao) * gtao_multibounce(ss_ao_contact.x, base);
    color += indirect_ao * (base * (1.0 - metal) * ambient_irradiance(n, g) / 3.14159 + f.landscape.z * mix(g.sky_vis, 1., 0.22) * spec * (mix(vec3f(0.04), base, metal) * brdf.x + brdf.y));

    var ssr_weight = 0.0;
    if puddle_mask > 0.001 {
        let fresnel = 0.02 + 0.98 * pow(1.0 - nv, 5.0);
        let refl_w = puddle_mask * clamp(fresnel * 1.15, 0.02, 0.84);
        let refl_occ = ao * mix(0.45, 0.90, sun_vis);
        if f.extra.x > 0.5 {
            let ripple = vec2f(r1, r2) * 0.002 * puddle_mask;
            color = mix(color, textureSampleLevel(planar, clamp_sampler, i.pos.xy / f.viewport.xy + ripple + n.xz * 0.025, 0.0).rgb * refl_occ, refl_w);
        } else {
            let puddle_refl = puddle_ibl_reflection(i.world, n, v, 0.06, puddle_mask) * mix(g.sky_vis, 1., 0.22) * refl_occ;
            color = mix(color, puddle_refl, refl_w);
            ssr_weight = refl_w;
        }
    }

    color = surface_media(i.world, color, g.height);
    let dryness = (1.0 - dampness) * (0.72 + 0.36 * blended_h);
    let base_heat = max(terrain_u.tint.a, 0.115);
    let dry_heat = base_heat * thermal_emissivity(n, v, rough, metal, ao) * (0.76 + 0.52 * dryness);
    let heat = mix(dry_heat, dry_heat * 0.58, puddle_mask);
    return output_ssr(color, heat, z, ssr_weight, 1.0);
}
