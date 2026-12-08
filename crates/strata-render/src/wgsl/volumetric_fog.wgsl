// Half-Res Volumetric Light-Shafts & Battle-Mist Raymarch (14 jittered CSM + dynamic light steps)
// paired with a depth-aware bilateral upsample composite pass.

@fragment fn volumetric_raymarch(i: Screen) -> @location(0) vec4f {
    let uv = i.uv;
    // `depths` holds half-res gbuf (r = linear view_z) during raymarch pass.
    let scene_z = textureSampleLevel(depths, clamp_sampler, uv, 0.0).r;
    let vol_gain = clamp(f.stage3.w, 0.0, 4.0);
    let base_density = f.weather.y * vol_gain;
    if base_density <= 0.0001 {
        return vec4f(0.0, 0.0, 0.0, 1.0);
    }

    let r_ws = ray(uv);
    let r_vs = (f.view * vec4f(r_ws, 0.0)).xyz;
    let cos_ray = max(-r_vs.z, 0.0001);
    let max_dist = min(scene_z / cos_ray, 115.0);
    let min_dist = max(f.viewport.z / cos_ray, 0.25);
    if max_dist <= min_dist {
        return vec4f(0.0, 0.0, 0.0, 1.0);
    }

    let cos_sun = dot(r_ws, f.sun_dir.xyz);
    let sun_phase = clamp(henyey_greenstein(cos_sun, 0.72), 0.05, 2.2);
    let sun_elev = smoothstep(-0.10, 0.35, f.sun_dir.y);
    let jitter = ign(i.pos.xy);

    let steps = 12;
    var accum = vec3f(0.0);
    var transmittance = 1.0;
    var prev_t = min_dist;

    for (var s = 0; s < steps; s++) {
        let u = (f32(s) + jitter) / f32(steps);
        // Quadratic-ish distribution concentrates resolution near the foreground where shafts & explosions live.
        let curr_t = mix(min_dist, max_dist, pow(u, 1.35));
        let dt = max(curr_t - prev_t, 0.01);
        let mid_t = 0.5 * (prev_t + curr_t);
        prev_t = curr_t;

        let pos = f.eye.xyz + r_ws * mid_t;
        let view_z = mid_t * cos_ray;
        let height = max(pos.y - f.horizon.w, 0.0);
        let drift = lattice_noise(pos * 0.09 + vec3f(f.eye.w * 0.18, -f.eye.w * 0.04, f.eye.w * 0.11));
        let h_atten = 0.72 * exp(-height * 0.12) + 0.28 * exp(-height * 0.025);
        let sigma = base_density * h_atten * (0.68 + 0.64 * drift) * 0.55;

        let sun_vis = shadow_visibility_fast(pos, view_z);
        var inscatter = f.sun.rgb * sun_vis * sun_phase * sun_elev * 0.42
            + f.horizon.rgb * 0.12;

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

        let step_trans = exp(-sigma * dt);
        accum += transmittance * inscatter * (1.0 - step_trans);
        transmittance *= step_trans;
        if transmittance < 0.02 {
            break;
        }
    }

    // Clamp transmittance gently so volumetric pass complements aerial perspective without double-crushing blacks.
    return vec4f(accum, clamp(transmittance, 0.35, 1.0));
}
