fn cone(i: FxVary, e: Effect, scene_z: f32) -> vec4f {
    let rd = normalize(i.w - f.eye.xyz);
    let view_cos = max(-(f.view * vec4f(rd, 0.0)).z, 1e-4);
    let axis = normalize(e.axis.xyz);
    let reach = e.axis.w;
    let radius = e.origin.w;
    // Bound the integration interval by the cone's sphere, far faces and opaque depth.
    let center = e.origin.xyz + 0.5 * reach * axis - f.eye.xyz;
    let along = dot(center, rd);
    let perp = center - rd * along;
    let chord = sqrt(max(0.25 * reach * reach + radius * radius - dot(perp, perp), 0.0));
    let start = max(0.0, along - chord);
    let end = min(min(along + chord, distance(i.w, f.eye.xyz)), scene_z / view_cos);
    let stride = max(0.0, end - start) / 24.0;
    let jitter = ign(i.pos.xy);
    let wet = max(f.sun_dir.w, step(2.0, f.weather.x));
    var optical = 0.0;
    for (var j = 0; j < 24; j++) {
        let t = start + (f32(j) + jitter) * stride;
        let w = f.eye.xyz + rd * t;
        let rel = w - e.origin.xyz;
        let s = dot(rel, axis);
        let h = s / reach;
        let cosine = s * inverseSqrt(max(dot(rel, rel), 1e-8));
        if h <= 0.0 || h >= 1.0 || cosine <= e.param.z { continue; }
        var vis = 1.0;
        if e.param.w > 0.5 && f.spot_params.w > 0.5 { vis = spot_shadow_fast(w); }
        let dust = lattice_noise(w * 3.7 + vec3f(0.0, f.eye.w * 0.24, 0.0));
        let streak = lattice_noise(vec3f((w.x - w.y * 0.18) * 24.0, w.y * 1.7 + f.eye.w * 13.0, w.z * 18.0));
        let media = 0.80 + 0.35 * dust + wet * 0.42 * smoothstep(0.64, 0.89, streak);
        let profile = eval_spot_ies(cosine, e.param.y, e.param.z);
        let core = 5.0 * (1.0 - smoothstep(0.0, 0.04, h));
        optical += stride * vis * media * profile * (1.0 + core)
            * smoothstep(0.0, 1.2, scene_z - t * view_cos)
            * (1.0 - smoothstep(0.82, 1.0, h)) / (1.0 + 0.018 * s * s);
    }
    // Incident photons travel along axis; outgoing photons travel toward the eye.
    let phase = henyey_greenstein(dot(-rd, axis), 0.62);
    return vec4f(e.color.rgb * (0.16 + 4.0 * phase), 1.0 - exp(-optical * e.color.a));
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
