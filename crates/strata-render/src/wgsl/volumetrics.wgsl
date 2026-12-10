fn cone(i: FxVary, e: Effect, scene_z: f32) -> vec4f {
    let rd = normalize(i.w - f.eye.xyz);
    let view_cos = max(-(f.view * vec4f(rd, 0.0)).z, 1e-4);
    let axis = normalize(e.axis.xyz);
    let reach = e.axis.w;
    let t_max = min(distance(i.w, f.eye.xyz), scene_z / view_cos);

    // Exact analytic ray-cone intersection clipped to axial slab [0, reach] and [0, t_max].
    // Shifts the quadratic origin to the closest point on [slab_lo, slab_hi] to the apex so
    // f32 root computation stays accurate even for distant 150m beams grazing the apex.
    let oc = e.origin.xyz - f.eye.xyz;
    let tc = dot(oc, rd);
    let dv = dot(rd, axis);
    let cv = -dot(oc, axis);
    var slab_lo = 0.0;
    var slab_hi = t_max;
    if abs(dv) > 1e-6 {
        let ts0 = -cv / dv;
        let ts1 = (reach - cv) / dv;
        slab_lo = max(0.0, min(ts0, ts1));
        slab_hi = min(t_max, max(ts0, ts1));
    } else if cv < 0.0 || cv > reach {
        return vec4f(0.0);
    }
    if slab_lo >= slab_hi {
        return vec4f(0.0);
    }
    let t_ref = clamp(tc, slab_lo, slab_hi);
    let co = (f.eye.xyz + rd * t_ref) - e.origin.xyz;
    let cv_ref = dot(co, axis);
    let c2 = e.param.z * e.param.z;
    let qa = dv * dv - c2;
    let qb = dv * cv_ref - dot(rd, co) * c2;
    let qc = cv_ref * cv_ref - dot(co, co) * c2;
    var u0 = slab_lo - t_ref;
    var u1 = slab_hi - t_ref;
    if qa < -1e-6 {
        let disc = qb * qb - qa * qc;
        if disc <= 0.0 { return vec4f(0.0); }
        let sd = sqrt(disc);
        u0 = max(u0, (-qb + sd) / qa);
        u1 = min(u1, (-qb - sd) / qa);
    } else if qa > 1e-6 {
        let disc = qb * qb - qa * qc;
        if disc > 0.0 {
            let sd = sqrt(disc);
            if dv >= 0.0 {
                u0 = max(u0, (-qb + sd) / qa);
            } else {
                u1 = min(u1, (-qb - sd) / qa);
            }
        }
    } else if abs(qb) > 1e-6 {
        let tr = -0.5 * qc / qb;
        if qb > 0.0 {
            u0 = max(u0, tr);
        } else {
            u1 = min(u1, tr);
        }
    } else if qc < 0.0 {
        return vec4f(0.0);
    }
    let start = t_ref + u0;
    let end = t_ref + u1;
    if end <= start {
        return vec4f(0.0);
    }

    // Unbiased equiangular quadrature around the cone apex: weights each sample by the exact
    // equiangular Jacobian ((d_eq^2 + (t - tc)^2) / d_eq) * d_th instead of linear bin width,
    // averages the 1.2m soft-depth ramp analytically across each bin, and Nyquist-bandlimits
    // the fine air turbulence so chase/cockpit beams stay free of periodic IGN halftone noise.
    let h2 = max(dot(oc, oc) - tc * tc, 0.0);
    let k = max(reach * 0.065, 1.25);
    let d_eq = sqrt(h2 + k * k);
    let th0 = atan((start - tc) / d_eq);
    let th1 = atan((end - tc) / d_eq);
    let d_th = (th1 - th0) / 16.0;
    let shadowed = e.param.w > 0.5 && f.spot_params.w > 0.5;
    let sample_off = select(0.5, ign(i.pos.xy), shadowed);
    let wet = max(f.sun_dir.w, step(2.0, f.weather.x));
    let z_end = scene_z / view_cos;
    let z_full = (scene_z - 1.2) / view_cos;
    var optical = 0.0;
    var prev_t = start;
    for (var j = 0; j < 16; j++) {
        let th_a = th0 + f32(j) * d_th;
        let th_b = th0 + f32(j + 1) * d_th;
        let next_t = select(clamp(tc + d_eq * tan(th_b), prev_t, end), end, j == 15);
        let bin_len = max(next_t - prev_t, 1e-5);
        let t = clamp(tc + d_eq * tan(mix(th_a, th_b, sample_off)), prev_t, next_t);
        let dt_t = t - tc;
        let dt = ((d_eq * d_eq + dt_t * dt_t) / d_eq) * d_th;
        var soft = 1.0;
        if next_t > z_full {
            let full_len = max(min(next_t, z_full) - prev_t, 0.0);
            let r0 = max(prev_t, z_full);
            let r1 = min(next_t, z_end);
            var ramp_int = 0.0;
            if r1 > r0 {
                let f_u0 = clamp((scene_z - r0 * view_cos) / 1.2, 0.0, 1.0);
                let f_u1 = clamp((scene_z - r1 * view_cos) / 1.2, 0.0, 1.0);
                let ant0 = f_u0 * f_u0 * f_u0 * (1.0 - 0.5 * f_u0);
                let ant1 = f_u1 * f_u1 * f_u1 * (1.0 - 0.5 * f_u1);
                ramp_int = (1.2 / view_cos) * max(ant0 - ant1, 0.0);
            }
            soft = clamp((full_len + ramp_int) / bin_len, 0.0, 1.0);
        }
        prev_t = next_t;
        let w = f.eye.xyz + rd * t;
        let rel = w - e.origin.xyz;
        let s = dot(rel, axis);
        let h = s / reach;
        let cosine = s * inverseSqrt(max(dot(rel, rel), 1e-8));
        if h <= 0.0 || h >= 1.0 || cosine <= e.param.z { continue; }
        var vis = 1.0;
        if shadowed { vis = spot_shadow_fast(w); }
        let air = lattice_noise(w * vec3f(2.2, 1.5, 2.2) + vec3f(0.0, f.eye.w * (0.16 + wet * 1.85), 0.0));
        let raw_media = 0.86 + 0.22 * air + wet * 0.16 * smoothstep(0.62, 0.90, air);
        let media = mix(0.97 + wet * 0.025, raw_media, 1.0 / (1.0 + 0.55 * bin_len));
        let profile = eval_spot_ies(cosine, e.param.y, e.param.z);
        let core = 0.85 * (1.0 - smoothstep(0.0, 0.065, h));
        optical += dt * vis * media * profile * (1.0 + core)
            * soft * (1.0 - smoothstep(0.76, 1.0, h)) / (1.0 + 0.014 * s * s);
    }
    // Dual-lobe Mie scattering phase (forward halo + back/side water-droplet scatter).
    let cos_phase = dot(-rd, axis);
    let phase = 0.72 * henyey_greenstein(cos_phase, 0.65) + 0.28 * henyey_greenstein(cos_phase, -0.25);
    return vec4f(e.color.rgb * (0.24 + 4.2 * phase), 1.0 - exp(-optical * e.color.a));
}

fn rain_streak(i: FxVary, e: Effect) -> vec4f {
    let glint = exp(-9.*i.local.x*i.local.x)*(1.-smoothstep(0.18, 1., abs(i.local.y)));
    var scatter = f.horizon.rgb+f.sun.rgb*0.1;
    for (var j=0u; j<arrayLength(&lights); j++) {
        let l = lights[j];
        let delta = i.w-l.pr.xyz;
        let d = length(delta);
        let spot = select(1., smoothstep(l.dc.w,l.dc.w+0.08,dot(delta/max(0.001,d),l.dc.xyz)),any(l.dc.xyz!=vec3f(0)));
        scatter+=l.ci.rgb*l.ci.w*spot*max(0.,1.-d/max(0.001,l.pr.w))/(1.+d*d);
    }
    return vec4f(e.color.rgb*(0.4+scatter), glint*e.color.a);
}
