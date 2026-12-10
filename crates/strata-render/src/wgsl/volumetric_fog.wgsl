struct VolumeOutput {
    @location(0) ratios: vec4f,
    @location(1) local: vec4f,
}

fn media_noise(pos: vec3f) -> f32 {
    if f.phase.w <= 0. { return 1.; }
    let drift = f.wind.xy * f.wind.w;
    return 1. + clamp(f.phase.w, 0., 1.) * (2.*lattice_noise((pos-vec3f(drift.x, 0., drift.y)) * 0.09)-1.);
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
    let jitter = ign(i.pos.xy);
    var prev_t = 0.;
    var prev_tr = vec3f(1.);
    var ratios = vec2f(0.);
    var local = vec3f(0.);
    var weight = 0.;
    for (var s = 0; s < 12; s++) {
        let end = limit * pow(f32(s+1) / 12., 1.35);
        let mid = mix(prev_t, end, jitter);
        let pos = f.eye.xyz + r_ws * mid;
        let tr = exp(-media_optical_depth(end, h0, mix(h0, h1, end/max(dist, 1e-6))));
        let dw = max(prev_tr - tr, vec3f(0.));
        let w = dot(dw, vec3f(0.33333333));
        let noise_factor = media_noise(pos);
        if !sky {
            ratios += w * noise_factor * vec2f(shadow_visibility_fast(pos, mid*cos_ray), ground_at(pos).sky_vis);
            weight += w;
        }
        var inscatter = vec3f(0.);
        let lamp = primary_spot_sample(pos);
        if lamp.w > 0.0 {
            let spot_cos = dot(r_ws, lamp.xyz);
            let spot_phase = 0.72 * henyey_greenstein(spot_cos, 0.62) + 0.28 * henyey_greenstein(spot_cos, -0.22);
            inscatter += f.spot_color_int.rgb * lamp.w * spot_shadow_fast(pos)
                * (0.045 + spot_phase * 0.85);
        }

        // Nearby dynamic explosion & lamp halos scattering through mist.
        for (var j = 0u; j < arrayLength(&lights); j++) {
            let l = lights[j];
            if l.ci.w <= 0.01 || l.pr.w <= 0.01 {
                continue;
            }
            let delta = pos - l.pr.xyz;
            let d2 = dot(delta, delta);
            let r2 = l.pr.w * l.pr.w;
            if d2 < r2 {
                let d = sqrt(max(d2, 0.0001));
                let falloff = pow(1.0 - (d2 / r2), 2.0) / (2.8 + d2);
                let spot = select(
                    1.0,
                    smoothstep(l.dc.w, min(1.0, l.dc.w + 0.38), dot(delta / d, l.dc.xyz)),
                    dot(l.dc.xyz, l.dc.xyz) > 0.0,
                );
                inscatter += l.ci.rgb * l.ci.w * falloff * spot * 0.19;
            }
        }

        local += dw * inscatter * f.haze.a * noise_factor * f.stage3.w;
        prev_t = end;
        prev_tr = tr;
    }
    if !sky && dist > limit {
        let tr = exp(-media_optical_depth(dist, h0, h1));
        let w = dot(max(prev_tr - tr, vec3f(0.)), vec3f(0.33333333));
        let pos = f.eye.xyz + r_ws * ((limit+dist)*0.5);
        ratios += w * media_noise(pos) * vec2f(cloud_shadow(pos), ground_at(pos).sky_vis);
        weight += w;
    }
    return VolumeOutput(vec4f(select(vec2f(1.), ratios / max(weight, 1e-8), weight > 1e-8), 0., 1.), vec4f(local, 1.));
}
