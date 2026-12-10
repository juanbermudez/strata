struct VolumeOutput {
    @location(0) ratios: vec4f,
    @location(1) local: vec4f,
}

fn media_noise(pos: vec3f) -> f32 {
    if f.phase.w <= 0. { return 1.; }
    let drift = f.wind.xy * f.wind.w;
    return 1. + clamp(f.phase.w, 0., 1.) * (2.*lattice_noise((pos-vec3f(drift.x, 0., drift.y)) * 0.09)-1.);
}

fn optical_weight(tau_a: vec3f, tau_b: vec3f) -> vec3f {
    let dtau = max(tau_b - tau_a, vec3f(0.));
    let ex = select(1. - exp(-dtau), dtau * (1. - 0.5 * dtau), dtau < vec3f(1e-3));
    return exp(-tau_a) * ex;
}

fn ray_sphere_interval(o: vec3f, d: vec3f, center: vec3f, radius: f32, max_t: f32) -> vec2f {
    let oc = center - o;
    let tc = dot(oc, d);
    let h2 = dot(oc, oc) - tc * tc;
    let r2 = radius * radius;
    if h2 >= r2 { return vec2f(0., -1.); }
    let half_chord = sqrt(max(r2 - h2, 0.));
    return vec2f(max(0., tc - half_chord), min(max_t, tc + half_chord));
}

fn ray_spot_interval(o: vec3f, d: vec3f, max_t: f32) -> vec2f {
    let apex = f.spot_origin_range.xyz;
    let length_m = f.spot_origin_range.w;
    let axis = f.spot_dir_cos.xyz;
    let cos_outer = f.spot_dir_cos.w;
    if f.spot_params.w < 0.5 || f.spot_color_int.w <= 0. || length_m <= 0.01 {
        return vec2f(0., -1.);
    }
    if cos_outer <= 0.02 {
        return ray_sphere_interval(o, d, apex, length_m, max_t);
    }
    let e = o - apex;
    let ea = dot(e, axis);
    let da = dot(d, axis);
    var t0 = 0.;
    var t1 = max_t;
    if abs(da) > 1e-6 {
        let u0 = -ea / da;
        let u1 = (length_m - ea) / da;
        t0 = max(t0, min(u0, u1));
        t1 = min(t1, max(u0, u1));
    } else if ea < 0. || ea > length_m {
        return vec2f(0., -1.);
    }
    if t1 <= t0 { return vec2f(0., -1.); }

    let c2 = cos_outer * cos_outer;
    let qa = da * da - c2;
    let qb = da * ea - c2 * dot(d, e);
    let qc = ea * ea - c2 * dot(e, e);
    if qa < -1e-6 {
        let disc = qb * qb - qa * qc;
        if disc <= 0. { return vec2f(0., -1.); }
        let s = sqrt(disc);
        t0 = max(t0, (-qb + s) / qa);
        t1 = min(t1, (-qb - s) / qa);
    } else if qa > 1e-6 {
        let disc = qb * qb - qa * qc;
        if disc > 0. {
            let s = sqrt(disc);
            let r_lo = (-qb - s) / qa;
            let r_hi = (-qb + s) / qa;
            let q0 = (qa * t0 + 2. * qb) * t0 + qc;
            let q1 = (qa * t1 + 2. * qb) * t1 + qc;
            if q0 >= 0. && q1 < 0. {
                t1 = min(t1, r_lo);
            } else if q0 < 0. && q1 >= 0. {
                t0 = max(t0, r_hi);
            } else if q0 < 0. && q1 < 0. {
                return vec2f(0., -1.);
            }
        }
    } else if qb > 1e-6 {
        t0 = max(t0, -qc / (2. * qb));
    } else if qb < -1e-6 {
        t1 = min(t1, -qc / (2. * qb));
    } else if qc < 0. {
        return vec2f(0., -1.);
    }
    return vec2f(t0, t1);
}

@fragment fn volumetric_raymarch(i: Screen) -> VolumeOutput {
    let scene_z = textureLoad(depths, vec2i(i.pos.xy), 0).r;
    let sky = media_sky_depth(scene_z);
    if sky && f.media_ambient.w == 0. {
        return VolumeOutput(vec4f(1., 1., 0., 1.), vec4f(0., 0., 0., 1.));
    }
    let r_ws = ray(i.uv);
    let cos_ray = max(-(f.view * vec4f(r_ws, 0.)).z, 0.0001);
    let dist = scene_z / cos_ray;
    let limit = min(dist, 155.);
    let hit = f.eye.xyz + r_ws * dist;
    let ground = select(f.horizon.w, ground_at(hit).height, f.ground_field.z > 0.);
    let h0 = max(f.eye.y - f.ground_tint.w, 0.);
    let h1 = max(hit.y - ground, 0.);
    let inv_dist = 1. / max(dist, 1e-6);
    let jitter = ign(i.pos.xy);
    var ratios = vec2f(0.);
    var weight = 0.;
    if !sky {
        var prev_t = 0.;
        var prev_tau = vec3f(0.);
        for (var s = 0; s < 12; s++) {
            let end = limit * pow(f32(s+1) / 12., 1.35);
            let mid = mix(prev_t, end, jitter);
            let pos = f.eye.xyz + r_ws * mid;
            let tau = media_optical_depth(end, h0, mix(h0, h1, end * inv_dist));
            let dw = optical_weight(prev_tau, tau);
            let w = dot(dw, vec3f(0.33333333));
            ratios += w * media_noise(pos) * vec2f(shadow_visibility_fast(pos, mid*cos_ray), ground_at(pos).sky_vis);
            weight += w;
            prev_t = end;
            prev_tau = tau;
        }
        if dist > limit {
            let tau = media_optical_depth(dist, h0, h1);
            let w = dot(optical_weight(prev_tau, tau), vec3f(0.33333333));
            let pos = f.eye.xyz + r_ws * ((limit+dist)*0.5);
            ratios += w * media_noise(pos) * vec2f(cloud_shadow(pos), ground_at(pos).sky_vis);
            weight += w;
        }
    }

    var local = vec3f(0.);
    let local_scale = f.haze.a * f.stage3.w;
    if f.media_ambient.w > 0.5 && local_scale > 0. {
        // Integrate the primary spotlight strictly across its convex ray-cone chord so narrow
        // apex beams and distant shafts never undersample into IGN stippling.
        let spot_seg = ray_spot_interval(f.eye.xyz, r_ws, limit);
        if spot_seg.y > spot_seg.x + 1e-4 {
            let steps = 16;
            var prev_tau = media_optical_depth(spot_seg.x, h0, mix(h0, h1, spot_seg.x * inv_dist));
            for (var s = 0; s < steps; s++) {
                let a = mix(spot_seg.x, spot_seg.y, f32(s) / f32(steps));
                let b = mix(spot_seg.x, spot_seg.y, f32(s + 1) / f32(steps));
                let mid = mix(a, b, jitter);
                let pos = f.eye.xyz + r_ws * mid;
                let tau = media_optical_depth(b, h0, mix(h0, h1, b * inv_dist));
                let dw = optical_weight(prev_tau, tau);
                let lamp = primary_spot_sample(pos);
                if lamp.w > 0.0 {
                    let spot_cos = dot(r_ws, lamp.xyz);
                    let spot_phase = 0.72 * henyey_greenstein(spot_cos, 0.62) + 0.28 * henyey_greenstein(spot_cos, -0.22);
                    let inscatter = f.spot_color_int.rgb * lamp.w * spot_shadow_fast(pos)
                        * (0.045 + spot_phase * 0.85);
                    local += dw * inscatter * media_noise(pos) * local_scale;
                }
                prev_tau = tau;
            }
        }

        // Integrate each active dynamic lamp/explosion strictly inside its ray-sphere intersection.
        for (var j = 0u; j < arrayLength(&lights); j++) {
            let l = lights[j];
            if l.ci.w <= 0.01 || l.pr.w <= 0.01 {
                continue;
            }
            let seg = ray_sphere_interval(f.eye.xyz, r_ws, l.pr.xyz, l.pr.w, limit);
            if seg.y <= seg.x + 1e-4 {
                continue;
            }
            let r2 = l.pr.w * l.pr.w;
            let has_dir = dot(l.dc.xyz, l.dc.xyz) > 0.0;
            let l_steps = 6;
            let tau0 = media_optical_depth(seg.x, h0, mix(h0, h1, seg.x * inv_dist));
            let tau1 = media_optical_depth(seg.y, h0, mix(h0, h1, seg.y * inv_dist));
            let step_dw = optical_weight(tau0, tau1) / f32(l_steps);
            for (var s = 0; s < l_steps; s++) {
                let mid = mix(seg.x, seg.y, (f32(s) + jitter) / f32(l_steps));
                let pos = f.eye.xyz + r_ws * mid;
                let delta = pos - l.pr.xyz;
                let d2 = dot(delta, delta);
                if d2 < r2 {
                    let d = sqrt(max(d2, 0.0001));
                    let falloff = pow(1.0 - (d2 / r2), 2.0) / (2.8 + d2);
                    let spot = select(
                        1.0,
                        smoothstep(l.dc.w, min(1.0, l.dc.w + 0.38), dot(delta / d, l.dc.xyz)),
                        has_dir,
                    );
                    local += step_dw * (l.ci.rgb * l.ci.w * falloff * spot * 0.19) * media_noise(pos) * local_scale;
                }
            }
        }
    }
    return VolumeOutput(vec4f(select(vec2f(1.), ratios / max(weight, 1e-8), weight > 1e-8), 0., 1.), vec4f(local, 1.));
}
