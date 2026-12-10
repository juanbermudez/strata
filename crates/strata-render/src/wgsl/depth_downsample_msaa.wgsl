// Full-res MSAA hardware depth -> half-res (linear_view_z, view_normal.xyz) with silhouette-clean cross-differences.
@group(3) @binding(0) var hw_depth: texture_depth_multisampled_2d;

fn load_hw_depth(xy: vec2i, max_xy: vec2i) -> f32 {
    let p = clamp(xy, vec2i(0), max_xy);
    var best = textureLoad(hw_depth, p, 0);
    let count = i32(textureNumSamples(hw_depth));
    for (var s = 1; s < count; s++) {
        best = min(best, textureLoad(hw_depth, p, s));
    }
    return best;
}

fn view_pos_at(xy: vec2i, max_xy: vec2i, inv_dim: vec2f, d: f32) -> vec3f {
    let uv = (vec2f(clamp(xy, vec2i(0), max_xy)) + 0.5) * inv_dim;
    let ndc = vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), d, 1.0);
    let w = f.inv_vp * ndc;
    return (f.view * vec4f(w.xyz / w.w, 1.0)).xyz;
}

@fragment fn depth_downsample(i: Screen) -> @location(0) vec4f {
    let dim = vec2i(textureDimensions(hw_depth));
    let max_xy = max(dim - vec2i(1), vec2i(0));
    let inv_dim = 1.0 / max(vec2f(dim), vec2f(1.0));
    let base = vec2i(i.pos.xy) * 2;

    let d00 = load_hw_depth(base, max_xy);
    let d10 = load_hw_depth(base + vec2i(1, 0), max_xy);
    let d01 = load_hw_depth(base + vec2i(0, 1), max_xy);
    let d11 = load_hw_depth(base + vec2i(1, 1), max_xy);
    var best_xy = base;
    var best_d = d00;
    if d10 < best_d { best_d = d10; best_xy = base + vec2i(1, 0); }
    if d01 < best_d { best_d = d01; best_xy = base + vec2i(0, 1); }
    if d11 < best_d { best_d = d11; best_xy = base + vec2i(1, 1); }

    if best_d >= 1. {
        return vec4f(f.viewport.w, 0.0, 0.0, 1.0);
    }

    let pc = view_pos_at(best_xy, max_xy, inv_dim, best_d);
    let dl = load_hw_depth(best_xy - vec2i(1, 0), max_xy);
    let depth_r = load_hw_depth(best_xy + vec2i(1, 0), max_xy);
    let du = load_hw_depth(best_xy - vec2i(0, 1), max_xy);
    let dd = load_hw_depth(best_xy + vec2i(0, 1), max_xy);

    let pl = view_pos_at(best_xy - vec2i(1, 0), max_xy, inv_dim, dl);
    let pr = view_pos_at(best_xy + vec2i(1, 0), max_xy, inv_dim, depth_r);
    let pu = view_pos_at(best_xy - vec2i(0, 1), max_xy, inv_dim, du);
    let pd = view_pos_at(best_xy + vec2i(0, 1), max_xy, inv_dim, dd);

    let dx_l = pc - pl;
    let dx_r = pr - pc;
    let dx = select(dx_r, dx_l, abs(dx_l.z) < abs(dx_r.z));

    let dy_u = pc - pu;
    let dy_d = pd - pc;
    let dy = select(dy_d, dy_u, abs(dy_u.z) < abs(dy_d.z));

    var n = cross(dy, dx);
    let n_len = length(n);
    n = select(vec3f(0.0, 0.0, 1.0), n / n_len, n_len > 1e-6);
    if dot(n, -pc) < 0.0 {
        n = -n;
    }
    return vec4f(linear_view_depth(best_d), n);
}

@fragment fn nearest_depth(i: Screen) -> @location(0) vec4f {
    let dim = vec2i(textureDimensions(hw_depth));
    let max_xy = max(dim - vec2i(1), vec2i(0));
    let xy = clamp(vec2i(i.pos.xy), vec2i(0), max_xy);
    let samples = i32(textureNumSamples(hw_depth));
    var nearest = 1.;
    var covered = 0.;
    for (var s = 0; s < samples; s++) {
        let d = textureLoad(hw_depth, xy, s);
        nearest = min(nearest, d);
        covered += select(0., 1., d < 1.);
    }
    // Weight additive surface haze by coverage at geometry silhouettes.
    return vec4f(covered / f32(samples), linear_view_depth(nearest), 0., 1.);
}
