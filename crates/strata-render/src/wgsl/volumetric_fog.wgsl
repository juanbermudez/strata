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

fn ray_cone_clip(
    o: vec3f,
    d: vec3f,
    apex: vec3f,
    axis: vec3f,
    cos_outer: f32,
    t_lo: f32,
    t_hi: f32,
) -> vec2f {
    if cos_outer < 0. {
        return vec2f(t_lo, t_hi);
    }
    if cos_outer >= 0.9999 {
        return vec2f(0., -1.);
    }
    // Shift ray origin to the closest point on [t_lo, t_hi] to the apex so quadratic
    // cone terms stay well-conditioned in f32 even for distant 150m lamps.
    let t_ref = clamp(dot(apex - o, d), t_lo, t_hi);
    let e = (o + d * t_ref) - apex;
    let ea = dot(e, axis);
    let da = dot(d, axis);
    var u0 = t_lo - t_ref;
    var u1 = t_hi - t_ref;
    if da > 1e-6 {
        u0 = max(u0, -ea / da);
    } else if da < -1e-6 {
        u1 = min(u1, -ea / da);
    } else if ea < 0. {
        return vec2f(0., -1.);
    }
    if u1 <= u0 { return vec2f(0., -1.); }
    if cos_outer <= 1e-4 {
        return vec2f(t_ref + u0, t_ref + u1);
    }

    let c2 = cos_outer * cos_outer;
    let qa = da * da - c2;
    let qb = da * ea - c2 * dot(d, e);
    let qc = ea * ea - c2 * dot(e, e);
    if qa < -1e-6 {
        let disc = qb * qb - qa * qc;
        if disc <= 0. { return vec2f(0., -1.); }
        let s = sqrt(disc);
        u0 = max(u0, (-qb + s) / qa);
        u1 = min(u1, (-qb - s) / qa);
    } else if qa > 1e-6 {
        let disc = qb * qb - qa * qc;
        if disc > 0. {
            let s = sqrt(disc);
            // Since Q(-ea/da) <= 0, the apex plane lies between the two roots (r_lo <= -ea/da <= r_hi);
            // clipping the forward nappe always keeps u >= r_hi (da >= 0) or u <= r_lo (da < 0).
            if da >= 0. {
                u0 = max(u0, (-qb + s) / qa);
            } else {
                u1 = min(u1, (-qb - s) / qa);
            }
        }
    } else if qb > 1e-6 {
        u0 = max(u0, -qc / (2. * qb));
    } else if qb < -1e-6 {
        u1 = min(u1, -qc / (2. * qb));
    } else if qc < 0. {
        return vec2f(0., -1.);
    }
    if u1 <= u0 { return vec2f(0., -1.); }
    return vec2f(t_ref + u0, t_ref + u1);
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
    return ray_cone_clip(o, d, apex, axis, cos_outer, t0, t1);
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
        // Integrate the primary spotlight strictly across its convex ray-cone chord using
        // unbiased equiangular quadrature (Jacobian ((1 + d^2) / d_eq) * d_th cancels the
        // 1 / (1 + d^2) falloff exactly, eliminating IGN stippling along chase/cockpit views).
        let spot_seg = ray_spot_interval(f.eye.xyz, r_ws, limit);
        if spot_seg.y > spot_seg.x + 1e-4 {
            let steps = 16;
            let oc = f.spot_origin_range.xyz - f.eye.xyz;
            let tc = dot(oc, r_ws);
            let h2 = max(dot(oc, oc) - tc * tc, 0.);
            let d_eq = sqrt(1.0 + h2);
            let th0 = atan((spot_seg.x - tc) / d_eq);
            let th1 = atan((spot_seg.y - tc) / d_eq);
            let d_th = (th1 - th0) / f32(steps);
            for (var s = 0; s < steps; s++) {
                let th = th0 + (f32(s) + jitter) * d_th;
                let mid = clamp(tc + d_eq * tan(th), spot_seg.x, spot_seg.y);
                let pos = f.eye.xyz + r_ws * mid;
                let lamp = primary_spot_sample(pos);
                if lamp.w > 0.0 {
                    let h_mid = mix(h0, h1, mid * inv_dist);
                    let tau_mid = media_optical_depth(mid, h0, h_mid);
                    let dt_t = mid - tc;
                    let dt_eq = ((d_eq * d_eq + dt_t * dt_t) / d_eq) * d_th;
                    let dw = exp(-tau_mid) * media_extinction(mid, h_mid) * dt_eq;
                    let spot_cos = dot(r_ws, lamp.xyz);
                    let spot_phase = 0.72 * henyey_greenstein(spot_cos, 0.62) + 0.28 * henyey_greenstein(spot_cos, -0.22);
                    let inscatter = f.spot_color_int.rgb * lamp.w * spot_shadow_fast(pos)
                        * (0.045 + spot_phase * 0.85);
                    local += dw * inscatter * media_noise(pos) * local_scale;
                }
            }
        }

        // Integrate each active dynamic lamp/explosion via exact ray-sphere/ray-cone clipping
        // and analytic equiangular quadrature (cancels 1/(2.8 + d^2) exactly, eliminating IGN
        // halftone shimmer directly beneath directional lamp heads).
        for (var j = 0u; j < arrayLength(&lights); j++) {
            let l = lights[j];
            if l.ci.w <= 0.01 || l.pr.w <= 0.01 {
                continue;
            }
            let sphere_seg = ray_sphere_interval(f.eye.xyz, r_ws, l.pr.xyz, l.pr.w, limit);
            if sphere_seg.y <= sphere_seg.x + 1e-4 {
                continue;
            }
            let has_dir = dot(l.dc.xyz, l.dc.xyz) > 1e-8;
            var seg = sphere_seg;
            var axis = vec3f(0.0, -1.0, 0.0);
            if has_dir {
                if l.dc.w >= 0.9999 {
                    continue;
                }
                axis = normalize(l.dc.xyz);
                seg = ray_cone_clip(f.eye.xyz, r_ws, l.pr.xyz, axis, l.dc.w, sphere_seg.x, sphere_seg.y);
                if seg.y <= seg.x + 1e-4 {
                    continue;
                }
            }
            let r2 = l.pr.w * l.pr.w;
            let l_steps = 8;
            let oc = l.pr.xyz - f.eye.xyz;
            let tc = dot(oc, r_ws);
            let h2 = max(dot(oc, oc) - tc * tc, 0.0);
            let d_eq = sqrt(2.8 + h2);
            let th0 = atan((seg.x - tc) / d_eq);
            let th1 = atan((seg.y - tc) / d_eq);
            let d_th = (th1 - th0) / f32(l_steps);
            let tau0 = media_optical_depth(seg.x, h0, mix(h0, h1, seg.x * inv_dist));
            let tau1 = media_optical_depth(seg.y, h0, mix(h0, h1, seg.y * inv_dist));
            let dw_per_m = optical_weight(tau0, tau1) / max(seg.y - seg.x, 1e-4);
            let cos_hi = max(l.dc.w + 1e-4, min(1.0, l.dc.w + 0.38));
            var acc = 0.0;
            for (var s = 0; s < l_steps; s++) {
                let th = th0 + (f32(s) + 0.5) * d_th;
                let t = clamp(tc + d_eq * tan(th), seg.x, seg.y);
                let pos = f.eye.xyz + r_ws * t;
                let delta = pos - l.pr.xyz;
                let d2 = dot(delta, delta);
                if d2 < r2 {
                    let edge = 1.0 - (d2 / r2);
                    let spot = select(
                        1.0,
                        smoothstep(l.dc.w, cos_hi, dot(delta * inverseSqrt(max(d2, 1e-8)), axis)),
                        has_dir,
                    );
                    acc += (edge * edge) * spot * media_noise(pos);
                }
            }
            local += dw_per_m * (d_th / d_eq) * acc * (l.ci.rgb * l.ci.w * 0.19) * local_scale;
        }
    }
    return VolumeOutput(vec4f(select(vec2f(1.), ratios / max(weight, 1e-8), weight > 1e-8), 0., 1.), vec4f(local, 1.));
}
