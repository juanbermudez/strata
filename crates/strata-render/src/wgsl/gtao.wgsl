// Half-Res Horizon-Based GTAO + 8-Step Screen-Space Sun Contact Shadows + Separable Bilateral Blur.
@group(3) @binding(0) var src_tex: texture_2d<f32>;
@group(3) @binding(1) var gbuf_tex: texture_2d<f32>;
@group(3) @binding(2) var aux_tex: texture_2d<f32>;
@group(3) @binding(3) var lin_sampler: sampler;
@group(3) @binding(4) var extra_tex: texture_2d<f32>;
@group(3) @binding(5) var extra_tex2: texture_2d<f32>;

const PI: f32 = 3.14159265;
const HALF_PI: f32 = 1.57079633;

fn gtao_view_pos(uv: vec2f, z: f32) -> vec3f {
    let r_ws = ray(uv);
    let r_vs = (f.view * vec4f(r_ws, 0.0)).xyz;
    return r_vs * (z / max(-r_vs.z, 0.0001));
}

fn gtao_world_pos(uv: vec2f, z: f32) -> vec3f {
    let r_ws = ray(uv);
    let r_vs = (f.view * vec4f(r_ws, 0.0)).xyz;
    return f.eye.xyz + r_ws * (z / max(-r_vs.z, 0.0001));
}

fn bayer4(px: vec2u) -> f32 {
    let x = px.x & 3u;
    let y = px.y & 3u;
    let idx = y * 4u + x;
    let m = array<f32, 16>(
        0.0, 8.0, 2.0, 10.0,
        12.0, 4.0, 14.0, 6.0,
        3.0, 11.0, 1.0, 9.0,
        15.0, 7.0, 13.0, 5.0
    );
    return (m[idx] + 0.5) / 16.0;
}

@fragment fn gtao_contact(i: Screen) -> @location(0) vec4f {
    let uv = i.uv;
    let g = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    let z = g.r;
    if z >= f.viewport.w * 0.985 || z <= 0.001 {
        return vec4f(1.0, 1.0, 1.0, 1.0);
    }

    let n_v = normalize(g.gba);
    let p_v = gtao_view_pos(uv, z);
    let p_w = gtao_world_pos(uv, z);
    let v_v = normalize(-p_v);

    // Project a 1.35m world search radius into half-res UV space, clamped for cache locality.
    let world_radius = 1.35;
    let right_ws = vec3f(f.view[0].x, f.view[1].x, f.view[2].x);
    let p_off = f.vp * vec4f(p_w + right_ws * world_radius, 1.0);
    let off_uv = (p_off.xy / max(p_off.w, 0.0001)) * vec2f(0.5, -0.5) + 0.5;
    let half_dim = max(vec2f(textureDimensions(src_tex)), vec2f(1.0));
    let inv_half = 1.0 / half_dim;
    let raw_px_r = length((off_uv - uv) * half_dim);
    let px_radius = clamp(raw_px_r, 3.0, 34.0);
    let eff_world_r = world_radius * (px_radius / max(raw_px_r, 0.001));

    let px_u = vec2u(i.pos.xy);
    let rot_noise = bayer4(px_u);
    let step_jitter = fract(ign(i.pos.xy) + rot_noise);

    var vis_acc = 0.0;
    for (var s = 0; s < 2; s++) {
        let phi = (f32(s) + rot_noise) * HALF_PI;
        let dir_px = vec2f(cos(phi), sin(phi));
        let dir_uv = dir_px * inv_half;

        // Build slice basis (T, V, B) in view space.
        let p_tan = gtao_view_pos(clamp(uv + dir_uv * 1.5, vec2f(0.001), vec2f(0.999)), z);
        let t_raw = p_tan - p_v;
        let t_ortho = t_raw - v_v * dot(t_raw, v_v);
        let t_len = length(t_ortho);
        let t_v = select(vec3f(1.0, 0.0, 0.0), t_ortho / t_len, t_len > 1e-5);
        let b_v = normalize(cross(v_v, t_v));

        let proj_n = n_v - b_v * dot(n_v, b_v);
        let proj_n_len = max(length(proj_n), 0.0001);
        let proj_n_unit = proj_n / proj_n_len;
        let cos_n = clamp(dot(proj_n_unit, v_v), -1.0, 1.0);
        let n_sign = select(-1.0, 1.0, dot(proj_n_unit, t_v) >= 0.0);
        let n_angle = n_sign * acos(cos_n);
        let sin_n = sin(n_angle);

        var max_c1 = -1.0;
        var max_c2 = -1.0;

        for (var k = 1; k <= 4; k++) {
            let frac = (f32(k) - 0.5 + 0.5 * step_jitter) * 0.25;
            let dist_px = max(1.0, frac * frac * px_radius);

            // Positive slice side (+T)
            let uv1 = uv + dir_uv * dist_px;
            if all(uv1 > vec2f(0.001)) && all(uv1 < vec2f(0.999)) {
                let z1 = textureSampleLevel(src_tex, lin_sampler, uv1, 0.0).r;
                if z1 < f.viewport.w * 0.985 {
                    let s1 = gtao_view_pos(uv1, z1);
                    let d1 = s1 - p_v;
                    let len1 = length(d1);
                    if len1 > 0.002 && len1 < eff_world_r * 1.45 {
                        let falloff1 = clamp((len1 - eff_world_r * 0.55) / max(eff_world_r * 0.90, 0.05), 0.0, 1.0);
                        let c1 = dot(d1 / len1, v_v);
                        max_c1 = max(max_c1, mix(c1, -1.0, falloff1));
                    }
                }
            }

            // Negative slice side (-T)
            let uv2 = uv - dir_uv * dist_px;
            if all(uv2 > vec2f(0.001)) && all(uv2 < vec2f(0.999)) {
                let z2 = textureSampleLevel(src_tex, lin_sampler, uv2, 0.0).r;
                if z2 < f.viewport.w * 0.985 {
                    let s2 = gtao_view_pos(uv2, z2);
                    let d2 = s2 - p_v;
                    let len2 = length(d2);
                    if len2 > 0.002 && len2 < eff_world_r * 1.45 {
                        let falloff2 = clamp((len2 - eff_world_r * 0.55) / max(eff_world_r * 0.90, 0.05), 0.0, 1.0);
                        let c2 = dot(d2 / len2, v_v);
                        max_c2 = max(max_c2, mix(c2, -1.0, falloff2));
                    }
                }
            }
        }

        let h1_raw = acos(clamp(max_c1, -1.0, 1.0));
        let h2_raw = -acos(clamp(max_c2, -1.0, 1.0));
        let h1 = n_angle + clamp(h1_raw - n_angle, 0.0, HALF_PI);
        let h2 = n_angle + clamp(h2_raw - n_angle, -HALF_PI, 0.0);

        let vd1 = 0.25 * (-cos(2.0 * h1 - n_angle) + cos_n + 2.0 * h1 * sin_n);
        let vd2 = 0.25 * (-cos(2.0 * h2 - n_angle) + cos_n + 2.0 * h2 * sin_n);
        vis_acc += proj_n_len * max(vd1 + vd2, 0.0);
    }

    let gtao = clamp(vis_acc * 0.5, 0.04, 1.0);

    // 8-Step Screen-Space Sun Contact Shadow raymarch over tight 0.02..1.6m world radius.
    var contact = 1.0;
    let sun_vs = normalize((f.view * vec4f(f.sun_dir.xyz, 0.0)).xyz);
    let nl_vs = dot(n_v, sun_vs);
    let dist_fade = 1.0 - smoothstep(38.0, 68.0, z);
    if nl_vs > 0.02 && dist_fade > 0.001 && dot(f.sun.rgb, vec3f(1.0)) > 0.001 {
        let max_ray = 1.6;
        let min_ray = 0.025;
        let n_ws = normalize((transpose(mat3x3f(f.view[0].xyz, f.view[1].xyz, f.view[2].xyz))) * n_v);
        let ray_origin = p_w + n_ws * (0.015 + 0.004 * z);
        var occ = 0.0;
        for (var step = 0; step < 8; step++) {
            let t_norm = (f32(step) + 0.35 + 0.65 * step_jitter) / 8.0;
            let ray_d = mix(min_ray, max_ray, t_norm * t_norm);
            let sample_ws = ray_origin + f.sun_dir.xyz * ray_d;
            let clip = f.vp * vec4f(sample_ws, 1.0);
            if clip.w <= 0.001 {
                break;
            }
            let r_uv = (clip.xy / clip.w) * vec2f(0.5, -0.5) + 0.5;
            if any(r_uv < vec2f(0.002)) || any(r_uv > vec2f(0.998)) {
                break;
            }
            let ray_z = -(f.view * vec4f(sample_ws, 1.0)).z;
            let scene_z = textureSampleLevel(src_tex, lin_sampler, r_uv, 0.0).r;
            let dz = ray_z - scene_z;
            let bias = 0.028 + 0.012 * ray_d + 0.0025 * z;
            let thickness = 0.28 + 0.24 * ray_d;
            if dz > bias && dz < thickness {
                let hit_w = (1.0 - smoothstep(thickness * 0.55, thickness, dz)) * (1.0 - t_norm * 0.35);
                occ = max(occ, hit_w);
            }
        }
        contact = clamp(1.0 - occ * dist_fade * 0.92, 0.08, 1.0);
    }

    return vec4f(gtao, contact, 1.0, 1.0);
}

fn bilateral_blur(uv: vec2f, axis: vec2f) -> vec4f {
    let inv_dim = 1.0 / max(vec2f(textureDimensions(src_tex)), vec2f(1.0));
    let center_ao = textureSampleLevel(src_tex, lin_sampler, uv, 0.0).rg;
    let center_g = textureSampleLevel(gbuf_tex, lin_sampler, uv, 0.0);
    let cz = center_g.r;
    if cz >= f.viewport.w * 0.985 {
        return vec4f(1.0, 1.0, 1.0, 1.0);
    }
    let cn = normalize(center_g.gba);
    let z_sigma = max(cz * 0.06, 0.045);

    let offsets = array<f32, 5>(-2.0, -1.0, 0.0, 1.0, 2.0);
    let weights = array<f32, 5>(0.12, 0.22, 0.32, 0.22, 0.12);

    var acc = center_ao * weights[2];
    var w_sum = weights[2];
    for (var k = 0; k < 5; k++) {
        if k == 2 {
            continue;
        }
        let s_uv = clamp(uv + axis * offsets[k] * inv_dim, vec2f(0.001), vec2f(0.999));
        let s_ao = textureSampleLevel(src_tex, lin_sampler, s_uv, 0.0).rg;
        let s_g = textureSampleLevel(gbuf_tex, lin_sampler, s_uv, 0.0);
        let dz = abs(s_g.r - cz) / z_sigma;
        let dw = exp(-dz * dz * 0.8);
        let nw = pow(max(dot(cn, normalize(s_g.gba)), 0.0), 4.0);
        let w = weights[k] * dw * nw;
        acc += s_ao * w;
        w_sum += w;
    }
    let res = acc / max(w_sum, 0.0001);
    return vec4f(res.x, res.y, 1.0, 1.0);
}

@fragment fn gtao_blur_h(i: Screen) -> @location(0) vec4f {
    return bilateral_blur(i.uv, vec2f(1.0, 0.0));
}

@fragment fn gtao_blur_v(i: Screen) -> @location(0) vec4f {
    return bilateral_blur(i.uv, vec2f(0.0, 1.0));
}
