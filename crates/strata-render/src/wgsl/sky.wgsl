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

// Multi-octave 1D azimuth ridge profile for distant misty mountain & ruined skyline silhouettes.
fn warzone_ridge(az: f32, seed: f32) -> f32 {
    let a = az * 3.0 + seed;
    let b = az * 7.0 - seed * 1.7;
    let c = az * 17.0 + seed * 0.6;
    let d = az * 37.0 - seed * 2.3;
    let h = 0.45 * abs(sin(a)) + 0.28 * abs(sin(b + 0.7)) + 0.17 * abs(sin(c - 0.4)) + 0.10 * abs(sin(d));
    return clamp(h, 0.0, 1.0);
}

// Remap the upper hemisphere of real 32-bit linear `.hdr` panoramas so pure high-altitude clouds
// (above el = 0.42, completely free of photographer backyard trees/grass/hillsides!) fill the entire
// warzone sky dome cleanly down to a desaturated misty atmospheric horizon + distant mountain/ruin ridges.
// NOTE: `sky_color(d)` in frame.wgsl remains untouched so IBL cubemap baking uses the full raw HDRI!
fn warzone_hdri_sky(d: vec3f) -> vec3f {
    if f.zenith.w <= 1.5 {
        return sky_color(d);
    }
    // Remap visual sky elevation d.y in [0..1] -> [0.42..1.0] into the pure cloud/sky dome of the HDRI.
    let horiz = vec2f(d.x, d.z);
    let h_len = max(length(horiz), 1e-5);
    let h_dir = horiz / h_len;
    let sky_el = mix(0.42, 0.995, pow(clamp(d.y, 0.0, 1.0), 0.72));
    let cos_el = sqrt(max(1.0 - sky_el * sky_el, 0.0));
    let cloud_dir = vec3f(h_dir.x * cos_el, sky_el, h_dir.y * cos_el);
    let pure_clouds = sky_color(cloud_dir);

    // Desaturated misty atmospheric horizon anchored to f.horizon.rgb + natural sun-azimuth scatter glow.
    let upper_luma = dot(pure_clouds, vec3f(0.2126, 0.7152, 0.0722));
    let cos_sun = max(dot(normalize(vec3f(d.x, max(d.y, 0.02), d.z)), f.sun_dir.xyz), 0.0);
    let sun_haze = f.sun.rgb * pow(cos_sun, 5.5) * 0.14;
    let mist_base = mix(f.horizon.rgb * 1.15, vec3f(upper_luma) * 0.48 + f.horizon.rgb * 0.52, 0.32) + sun_haze;

    // Smooth atmospheric haze transition from horizon (d.y = 0.02) into full crisp HDRI clouds (d.y >= 0.24).
    let cloud_keep = smoothstep(0.015, 0.24, d.y);
    var col = mix(mist_base, pure_clouds, cloud_keep);

    // Subtle layered distant dark mountain & industrial horizon ridges sitting inside the mist band.
    let az = atan2(d.x, -d.z);
    let ridge_far_y = 0.016 + 0.052 * warzone_ridge(az, 1.3);
    let ridge_near_y = -0.004 + 0.026 * warzone_ridge(az + 0.85, 4.1);

    let far_mask = 1.0 - smoothstep(ridge_far_y - 0.007, ridge_far_y + 0.009, d.y);
    let far_col = mist_base * vec3f(0.54, 0.57, 0.62);
    col = mix(col, far_col, far_mask * 0.62);

    let near_mask = 1.0 - smoothstep(ridge_near_y - 0.005, ridge_near_y + 0.006, d.y);
    let near_col = f.horizon.rgb * vec3f(0.28, 0.30, 0.34) + vec3f(0.010, 0.012, 0.014);
    col = mix(col, near_col, near_mask * 0.88);

    // Below horizon (d.y < -0.01): dark misty valley / harbor gorge floor (never green lawn!).
    let valley_mask = 1.0 - smoothstep(-0.075, -0.004, d.y);
    let valley_floor = f.horizon.rgb * vec3f(0.18, 0.20, 0.22) + vec3f(0.008, 0.009, 0.011);
    col = mix(col, valley_floor, valley_mask);

    return max(col, vec3f(0.0));
}

@fragment fn sky(i: Screen) -> Output {
    if f.extra.y > 0.5 {
        return output(vec3f(0.08, 0.08, 0.08), 0.0, f.viewport.w, 1.0);
    }
    let d = ray(i.uv);
    let streak = aerial_streaks(d);
    return output(warzone_hdri_sky(d)+streak, mix(0.018, 0.085, pow(1.-abs(d.y), 6.))+streak.r*0.12, f.viewport.w, 1.);
}
