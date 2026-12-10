fn aerial_streaks(d: vec3f) -> vec3f {
    var radiance = vec3f(0);
    // All twelve trajectories stay in this elevation band. Outside five
    // Gaussian widths their contribution rounds to zero on the HDR target.
    let width = max(0.00055, 0.50/f.viewport.y);
    if f.sun.w<=0. || d.y < 0.07-5.*width || d.y > 0.19+5.*width {
        return radiance;
    }
    for (var j = 0;j<12;j++) {
        let seed = f32(j)*2.39996;
        let t = fract(f.eye.w*0.21+seed*0.7);
        let angle = seed+t*0.075;
        let head = normalize(vec3f(sin(angle), 0.08+0.09*fract(seed)+t*0.018, -cos(angle)));
        let axis = normalize(vec3f(cos(angle), 0.20, sin(angle)));
        let delta = d-head;
        let along = clamp(dot(delta, axis), -0.026, 0.);
        let distance_to_line = length(delta-axis*along);
        let pulse = sin(3.14159*t);
        radiance+=vec3f(2.4, 0.71, 0.24)*exp(-distance_to_line*distance_to_line/(width*width))*(1.+along/0.026)*pulse*f.sun.w;
    }
    return radiance;
}

fn scenic_backdrop_sky(d: vec3f) -> vec4f {
    // Horizon-leveled camera basis keeps the painted vista locked to the physical world horizon
    // across side-view, cockpit pitch, and orbit cameras with zero aspect distortion.
    let cam_fwd = -vec3f(f.view[0].z, f.view[1].z, f.view[2].z);
    let h_len = length(cam_fwd.xz);
    let h_fwd = select(
        vec3f(0.0, 0.0, -1.0),
        vec3f(cam_fwd.x / h_len, 0.0, cam_fwd.z / h_len),
        h_len > 0.001,
    );
    let h_right = vec3f(-h_fwd.z, 0.0, h_fwd.x);
    let ang_x = atan2(dot(d, h_right), dot(d, h_fwd));
    let ang_y = asin(clamp(d.y, -0.999, 0.999));

    let plate_aspect = max(f.backdrop_params.y, 0.5);
    let horizon_v = clamp(f.backdrop_params.z, 0.15, 0.85);
    let span_v = 0.68;
    let span_u = span_v * plate_aspect;
    let elev_horizon = -0.102;
    let parallax_u = (f.eye.x - 100.0) * f.backdrop_params.x;

    let raw_u = 0.5 + ang_x / span_u + parallax_u;
    let u = clamp(1.0 - abs(fract(raw_u * 0.5) * 2.0 - 1.0), 0.002, 0.998);
    let raw_v = horizon_v - (ang_y - elev_horizon) / span_v;
    let v = clamp(raw_v, 0.002, 0.998);

    // Single crisp LOD-0 sample preserves full painterly detail with minimal ALU cost.
    let plate = textureSampleLevel(panorama, sky_sampler, vec2f(u, v), 0.0).rgb;
    let peak = max(plate.r, max(plate.g, plate.b));

    // Gentle HDR highlight lift lets luminous horizons and celestial rims engage filmic bloom
    // without crushing dark twilight midtones under AgX.
    let hi = smoothstep(0.16, 0.88, peak);
    let hdr_lift = 1.0 + 2.35 * hi * hi;
    var col = plate * hdr_lift * f.backdrop_tint_exp.rgb * f.backdrop_tint_exp.w;

    // Subtle breathing glow modulation around bright high-altitude light sources in the plate.
    if raw_v > 0.05 && raw_v < horizon_v - 0.06 && peak > 0.32 {
        let pulse = 0.95 + 0.05 * sin(f.eye.w * 1.45);
        col *= mix(1.0, pulse, smoothstep(0.32, 0.80, peak));
    }

    // Layered drifting atmospheric valley mist hugging the distant ridge shoreline.
    let valley_band = smoothstep(horizon_v - 0.22, horizon_v - 0.08, v)
        * smoothstep(horizon_v + 0.04, horizon_v - 0.05, v);
    if valley_band > 0.002 {
        let mn1 = noise2d_grad_xy(vec2f(u * 6.5 - f.eye.w * 0.009, v * 11.0)).x;
        let mn2 = noise2d_grad_xy(vec2f(u * 13.0 - f.eye.w * 0.015 + 3.7, v * 18.0)).x;
        let mist = valley_band * smoothstep(0.30, 0.84, mn1 * 0.65 + mn2 * 0.35);
        let mist_col = (f.horizon.rgb * 0.72 + f.zenith.rgb * 0.58)
            * f.backdrop_tint_exp.rgb
            * clamp(f.backdrop_tint_exp.w, 0.35, 1.35);
        col = mix(col, mist_col, mist * 0.30);
    }

    // Smooth upper-zenith transition when pitching upward past the top of the plate.
    let zenith_cap = smoothstep(0.03, -0.18, raw_v);
    col = mix(col, f.zenith.rgb, zenith_cap);

    // Sparse crisp stars in clear dark upper sky regions.
    if f.weather.y < 0.025 && raw_v < 0.26 {
        let cell = d * 320.0;
        let k = bitcast<vec3u>(vec3i(floor(cell)));
        var hash = k.x * 1597334677u ^ k.y * 3812015801u ^ k.z * 2798796415u;
        hash = (hash ^ (hash >> 16u)) * 2246822519u;
        let seed = f32(hash ^ (hash >> 13u)) / 4294967295.0;
        let center = length(fract(cell) - 0.5);
        let star = smoothstep(0.945, 0.992, seed) * (1.0 - smoothstep(0.08, 0.40, center));
        let dark_sky = (1.0 - smoothstep(0.002, 0.030, peak)) * smoothstep(0.26, 0.04, raw_v);
        col += vec3f(0.30, 0.36, 0.52) * star * dark_sky * (1.0 - smoothstep(0.0, 0.025, f.weather.y));
    }

    // Replace everything below the mountain shoreline with deep shadowed canyon mist so
    // distant water reflections in a 2D plate never appear floating behind foreground structures.
    let below_horizon = smoothstep(horizon_v - 0.018, horizon_v + 0.014, raw_v);
    let gorge_shadow = (f.zenith.rgb * 0.34 + f.horizon.rgb * 0.08)
        * f.backdrop_tint_exp.rgb
        * clamp(f.backdrop_tint_exp.w, 0.25, 0.95);
    col = mix(col, gorge_shadow, below_horizon);

    // Uniform fast-path: skip full LWIR thermal radiometry when standard/NV optics are active.
    if f.optics.x < 1.5 {
        return vec4f(col, 0.04);
    }

    // Physical LWIR thermal estimation calibrated to post-processing auto-ranging (cold zenith sky,
    // cold high-albedo alpine snowfields, warmer basalt rock ridges, luminous warm atmospheric rims,
    // and matte cool canyon depths with zero bright water reflection).
    let srgb_est = pow(max(plate, vec3f(0.0)), vec3f(0.4545));
    let sky_frac = clamp(v / max(horizon_v, 0.05), 0.0, 1.0);
    let t_atm = mix(0.026, 0.145, pow(sky_frac, 1.55));
    let ridge_curve = horizon_v * (0.34 + 0.54 * pow(sin(clamp(u, 0.0, 1.0) * 3.14159265), 1.30));
    let mtn_mask = (1.0 - below_horizon) * smoothstep(ridge_curve - 0.060, ridge_curve + 0.035, v);
    // Isolate neutral/cool high-albedo snowfields from darker rocky slopes & magenta twilight sky.
    let snow_mask = smoothstep(0.16, 0.32, srgb_est.g)
        * smoothstep(0.45, 0.72, srgb_est.g / max(srgb_est.r, 0.04));
    let rock_relief = smoothstep(0.06, 0.28, srgb_est.b);
    let l_basalt = mix(0.175, 0.315, rock_relief);
    let l_mtn_obj = mix(l_basalt, 0.048, snow_mask * 0.88);
    let dist_km = mix(
        2.0,
        9.5,
        smoothstep(0.46, 0.0, abs(u - 0.54)) * smoothstep(0.22, horizon_v, v),
    );
    let l_mtn = mix(t_atm, l_mtn_obj, exp(-dist_km * 0.055));
    var heat = mix(t_atm, l_mtn, mtn_mask);

    // Subtle warm thermal signature for dark mid-sky silhouette structures & incandescent celestial rims.
    let mid_sky_band = smoothstep(0.08, 0.15, v) * smoothstep(0.34, 0.24, v) * (1.0 - mtn_mask);
    let dark_sil = mid_sky_band * (1.0 - smoothstep(0.09, 0.20, srgb_est.b));
    heat = mix(heat, 0.21, dark_sil * 0.80);
    let warm_chroma = smoothstep(0.08, 0.36, srgb_est.r - srgb_est.g) * smoothstep(0.22, 0.65, srgb_est.r);
    heat += warm_chroma * (1.0 - below_horizon) * 0.32;
    // Matte cool canyon floor below the shoreline (zero bright thermal water sheen).
    heat = mix(heat, 0.088, below_horizon);
    heat = mix(heat, 0.024, zenith_cap);

    return vec4f(col, clamp(heat, 0.020, 0.72));
}

@fragment fn sky(i: Screen) -> Output {
    if f.extra.y > 0.5 {
        return output(vec3f(0.08, 0.08, 0.08), 0.0, f.viewport.w, 1.0);
    }
    let d = ray(i.uv);
    let streak = aerial_streaks(d);
    var atmosphere: vec4f;
    if f.zenith.w > 2.5 {
        atmosphere = scenic_backdrop_sky(d);
    } else {
        var cloud = 0.;
        if f.zenith.w <= 0.5 && f.cloud.x > 0.001 && d.y > 0.03 && f.eye.y < f.cloud.w {
            cloud = cloud_density(f.eye.xz + d.xz * ((f.cloud.w - f.eye.y) / d.y));
        }
        atmosphere = sky_color(d, true, cloud);
    }
    return output(atmosphere.rgb + streak, atmosphere.a + streak.r * 0.12, f.viewport.w, 1.);
}
