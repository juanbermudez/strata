// Depth-aware bilateral upsample for Half-Res Volumetric Light-Shafts & Fast Screen-Space Reflections (SSR).
@group(3) @binding(0) var src_tex: texture_2d<f32>;
@group(3) @binding(1) var aux_full: texture_2d<f32>;
@group(3) @binding(2) var half_gbuf: texture_2d<f32>;
@group(3) @binding(3) var lin_sampler: sampler;
@group(3) @binding(4) var extra_tex: texture_2d<f32>;
@group(3) @binding(5) var extra_tex2: texture_2d<f32>;

@fragment fn volumetric_upsample(i: Screen) -> @location(0) vec4f {
    if f.optics.x >= 1.5 { discard; }
    let depth = textureLoad(aux_full, vec2i(i.pos.xy), 0).rg;
    let z = depth.g;
    let sky = media_sky_depth(z) && depth.r == 0.;
    if sky && f.media_ambient.w == 0. { return vec4f(0.); }
    var ratios: vec2f;
    var local: vec3f;
    if f.stage3.w > 0.001 {
        let dim = vec2i(textureDimensions(half_gbuf));
        let pixel = i.uv * vec2f(dim) - 0.5;
        let base = vec2i(floor(pixel));
        let uv = mix(vec2f(0.36), vec2f(0.64), fract(pixel));
        ratios = vec2f(0.);
        local = vec3f(0.);
        var total = 0.;
        for (var j = 0; j < 4; j++) {
            let off = vec2i(j & 1, j >> 1);
            let xy = clamp(base + off, vec2i(0), dim - 1);
            let sz = textureLoad(half_gbuf, xy, 0).r;
            let s_sky = media_sky_depth(sz);
            let bilinear = mix(1. - uv, uv, vec2f(off));
            var w = bilinear.x * bilinear.y;
            if sky != s_sky {
                w *= 1e-5;
            } else if !sky {
                let dz = abs(sz - z) / max(z * 0.08, 0.20);
                w /= 1. + dz * dz * 12.;
            }
            ratios += w * textureLoad(src_tex, xy, 0).rg;
            local += w * textureLoad(extra_tex, xy, 0).rgb;
            total += w;
        }
        ratios /= max(total, 1e-12);
        local /= max(total, 1e-12);
    } else {
        ratios = textureLoad(src_tex, vec2i(0), 0).rg;
        local = textureLoad(extra_tex, vec2i(0), 0).rgb;
    }
    if sky { return vec4f(local, 0.); }
    let dir = ray(i.uv);
    let dist = z / max(-(f.view * vec4f(dir, 0.)).z, 0.0001);
    let world = f.eye.xyz + dir * dist;
    var height = f.horizon.w;
    if f.ground_field.z > 0. && f.mist.x > 0. {
        height = textureSampleLevel(extra_tex2, lin_sampler, ground_uv(world), 0.).r;
    }
    let tr = media_transmittance(world, dist, height);
    let sun = f.sun.rgb * media_phase(dot(dir, f.sun_dir.xyz)) * ratios.x;
    return vec4f(depth.r * (1.-tr) * f.haze.a * (sun + f.media_ambient.rgb * ratios.y) + local, 0.);
}

// Half-Res Fast 12-step linear + 3-step binary Screen-Space Reflections (SSR) for wet puddles & glossy surfaces.
// src_tex = current HDR scene (`layer.hdr` — NO full-res copy needed when writing to half-res `targets.ssr`!!),
// aux_full = frozen opaque aux (.g = linear view_z, .b = ssr_weight),
// half_gbuf = half-res (.r = linear depth, .gba = view_normal).
@fragment fn ssr_pass(i: Screen) -> @location(0) vec4f {
    let ssr_gain = clamp(f.stage3b.x, 0.0, 2.0);
    if ssr_gain <= 0.001 {
        return vec4f(0.0);
    }
    let uv = i.uv;
    let aux = textureSampleLevel(aux_full, lin_sampler, uv, 0.0);
    let ssr_weight = aux.g * ssr_gain;
    let g = textureSampleLevel(half_gbuf, lin_sampler, uv, 0.0);
    let scene_z = g.r;
    if ssr_weight <= 0.015 || scene_z >= f.viewport.w * 0.985 || scene_z <= 0.02 {
        return vec4f(0.0);
    }

    let r_ws = ray(uv);
    let r_vs = (f.view * vec4f(r_ws, 0.0)).xyz;
    let cos_ray = max(-r_vs.z, 0.0001);
    let p_ws = f.eye.xyz + r_ws * (scene_z / cos_ray);

    let n_vs = normalize(g.gba);
    let inv_view_rot = transpose(mat3x3f(f.view[0].xyz, f.view[1].xyz, f.view[2].xyz));
    var n_ws = normalize(inv_view_rot * n_vs);
    let flat = smoothstep(0.9, 0.99, n_ws.y);
    let near_plane = 1.0 - smoothstep(0.10, 0.6, abs(p_ws.y - f.horizon.w));
    let wave = water_wave_normal(p_ws.xz, f.eye.w, scene_z / cos_ray, 1.0, 0.45);
    n_ws = normalize(n_ws + vec3f(wave.x, 0.0, wave.z) * flat * mix(0.12, 0.55, near_plane));

    let refl_ws = reflect(r_ws, n_ws);
    let refl_vs = (f.view * vec4f(refl_ws, 0.0)).xyz;
    if refl_vs.z > 0.35 {
        return vec4f(0.0);
    }

    let jitter = ign(i.pos.xy);
    let max_march = clamp(scene_z * 1.45, 4.0, 28.0);
    let step_len = max_march / 12.0;
    let origin = p_ws + n_ws * (0.03 + 0.004 * scene_z);

    var hit = false;
    var t_prev = 0.0;
    var t_curr = 0.0;
    var hit_uv = vec2f(0.0);

    for (var s = 0; s < 12; s++) {
        t_prev = t_curr;
        t_curr = (f32(s) + 0.35 + 0.65 * jitter) * step_len;
        let q_ws = origin + refl_ws * t_curr;
        let clip = f.vp * vec4f(q_ws, 1.0);
        if clip.w <= 0.001 {
            break;
        }
        let q_uv = (clip.xy / clip.w) * vec2f(0.5, -0.5) + 0.5;
        if any(q_uv < vec2f(0.005)) || any(q_uv > vec2f(0.995)) {
            break;
        }
        let ray_z = -(f.view * vec4f(q_ws, 1.0)).z;
        let depth_sample = textureSampleLevel(half_gbuf, lin_sampler, q_uv, 0.0).r;
        let dz = ray_z - depth_sample;
        let thickness = 0.20 + 0.10 * t_curr;
        if dz > 0.015 && dz < thickness {
            hit = true;
            hit_uv = q_uv;
            break;
        }
    }

    if !hit {
        return vec4f(0.0);
    }

    // 3-step binary search refinement against L2-resident half-res depth.
    var lo = t_prev;
    var hi = t_curr;
    for (var b = 0; b < 3; b++) {
        let mid = 0.5 * (lo + hi);
        let q_ws = origin + refl_ws * mid;
        let clip = f.vp * vec4f(q_ws, 1.0);
        if clip.w <= 0.001 {
            break;
        }
        let q_uv = (clip.xy / clip.w) * vec2f(0.5, -0.5) + 0.5;
        let ray_z = -(f.view * vec4f(q_ws, 1.0)).z;
        let depth_sample = textureSampleLevel(half_gbuf, lin_sampler, clamp(q_uv, vec2f(0.002), vec2f(0.998)), 0.0).r;
        if ray_z > depth_sample {
            hi = mid;
            hit_uv = q_uv;
        } else {
            lo = mid;
        }
    }

    let edge = min(min(hit_uv.x, 1.0 - hit_uv.x), min(hit_uv.y, 1.0 - hit_uv.y));
    let edge_fade = smoothstep(0.0, 0.12, edge);
    let dist_fade = 1.0 - smoothstep(max_march * 0.65, max_march, hi);
    let cam_fade = 1.0 - smoothstep(-0.1, 0.35, refl_vs.z);
    let alpha = clamp(ssr_weight * edge_fade * dist_fade * cam_fade, 0.0, 0.92);
    if alpha < 0.005 {
        return vec4f(0.0);
    }

    let refl_color = textureSampleLevel(src_tex, lin_sampler, clamp(hit_uv, vec2f(0.002), vec2f(0.998)), 0.0).rgb;
    return vec4f(refl_color, alpha);
}

// Fast 1-tap composite of half-res SSR onto full-res HDR, masked by full-res puddle/gloss weight.
@fragment fn ssr_composite(i: Screen) -> @location(0) vec4f {
    let ssr_w = textureSampleLevel(aux_full, lin_sampler, i.uv, 0.0).g;
    if ssr_w <= 0.015 {
        discard;
    }
    let refl = textureSampleLevel(src_tex, lin_sampler, i.uv, 0.0);
    if refl.a <= 0.004 {
        discard;
    }
    return vec4f(refl.rgb, clamp(refl.a, 0.0, 0.92));
}
