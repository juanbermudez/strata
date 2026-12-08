fn cone(i: FxVary, e: Effect, scene_z: f32) -> vec4f {
    let rd = normalize(i.w - f.eye.xyz);
    let view_cos = max(-(f.view * vec4f(rd, 0.0)).z, 1e-4);
    let axis = normalize(e.axis.xyz);
    let reach = e.axis.w;
    let t_max = min(distance(i.w, f.eye.xyz), scene_z / view_cos);

    // Exact analytic ray-cone intersection clipped to axial slab [0, reach] and [0, t_max].
    // Keeps all 16 march steps packed inside the true beam chord (even narrow 1m near-muzzle chords),
    // eliminating bounding-sphere undersampling stipple completely.
    let co = f.eye.xyz - e.origin.xyz;
    let dv = dot(rd, axis);
    let cv = dot(co, axis);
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
    let c2 = e.param.z * e.param.z;
    let qa = dv * dv - c2;
    let qb = dv * cv - dot(rd, co) * c2;
    let qc = cv * cv - dot(co, co) * c2;
    var start = slab_lo;
    var end = slab_hi;
    if qa < -1e-6 {
        let disc = qb * qb - qa * qc;
        if disc <= 0.0 { return vec4f(0.0); }
        let sd = sqrt(disc);
        start = max(slab_lo, (-qb + sd) / qa);
        end = min(slab_hi, (-qb - sd) / qa);
    } else if qa > 1e-6 {
        let disc = qb * qb - qa * qc;
        if disc > 0.0 {
            let sd = sqrt(disc);
            let r_lo = (-qb - sd) / qa;
            let r_hi = (-qb + sd) / qa;
            if dv >= 0.0 {
                start = max(slab_lo, r_hi);
            } else {
                end = min(slab_hi, r_lo);
            }
        }
    } else if abs(qb) > 1e-6 {
        let tr = -0.5 * qc / qb;
        if qb > 0.0 {
            start = max(slab_lo, tr);
        } else {
            end = min(slab_hi, tr);
        }
    } else if qc < 0.0 {
        return vec4f(0.0);
    }
    if end <= start {
        return vec4f(0.0);
    }

    let stride = (end - start) / 16.0;
    let jitter = ign(i.pos.xy);
    let wet = max(f.sun_dir.w, step(2.0, f.weather.x));
    var optical = 0.0;
    for (var j = 0; j < 16; j++) {
        let t = start + (f32(j) + jitter) * stride;
        let w = f.eye.xyz + rd * t;
        let rel = w - e.origin.xyz;
        let s = dot(rel, axis);
        let h = s / reach;
        let cosine = s * inverseSqrt(max(dot(rel, rel), 1e-8));
        if h <= 0.0 || h >= 1.0 || cosine <= e.param.z { continue; }
        var vis = 1.0;
        if e.param.w > 0.5 && f.spot_params.w > 0.5 { vis = spot_shadow_fast(w); }
        let air = lattice_noise(w * vec3f(2.2, 1.5, 2.2) + vec3f(0.0, f.eye.w * (0.16 + wet * 1.85), 0.0));
        let media = 0.86 + 0.22 * air + wet * 0.16 * smoothstep(0.62, 0.90, air);
        let profile = eval_spot_ies(cosine, e.param.y, e.param.z);
        let core = 0.85 * (1.0 - smoothstep(0.0, 0.065, h));
        optical += stride * vis * media * profile * (1.0 + core)
            * smoothstep(0.0, 1.2, scene_z - t * view_cos)
            * (1.0 - smoothstep(0.76, 1.0, h)) / (1.0 + 0.014 * s * s);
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
