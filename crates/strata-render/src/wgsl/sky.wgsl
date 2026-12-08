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

@fragment fn sky(i: Screen) -> Output {
    if f.extra.y > 0.5 {
        return output(vec3f(0.08, 0.08, 0.08), 0.0, f.viewport.w, 1.0);
    }
    let d = ray(i.uv);
    let streak = aerial_streaks(d);
    let atmosphere = sky_color(d, true);
    return output(atmosphere.rgb + streak, atmosphere.a + streak.r * 0.12, f.viewport.w, 1.);
}
