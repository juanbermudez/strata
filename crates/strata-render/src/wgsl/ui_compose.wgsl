struct Quad {
    transform: mat4x4f,
    tint: vec4f,
    // x: style_id (0=Standard, 1=CrtPhosphor, 2=HolographicGlass, 3=MetallicBezel)
    // y: intensity, z: curvature_or_rim, w: glow_boost
    style: vec4f,
    // x: tex_width, y: tex_height, z: time_sec, w: reserved
    surface: vec4f,
}

@group(0) @binding(0) var<uniform> quad: Quad;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var s: sampler;

struct V {
    @builtin(position) p: vec4f,
    @location(0) uv: vec2f,
}

@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let corners = array<vec2f, 6>(
        vec2f(-1.0, -1.0),
        vec2f(1.0, -1.0),
        vec2f(1.0, 1.0),
        vec2f(-1.0, -1.0),
        vec2f(1.0, 1.0),
        vec2f(-1.0, 1.0),
    );
    let p = corners[i];
    return V(quad.transform * vec4f(p, 0.0, 1.0), p * vec2f(0.5, -0.5) + 0.5);
}

fn sample_clamped(uv: vec2f) -> vec4f {
    return textureSampleLevel(tex, s, clamp(uv, vec2f(0.0), vec2f(1.0)), 0.0);
}

@fragment fn fs(v: V) -> @location(0) vec4f {
    let style_id = quad.style.x;
    let base = textureSampleLevel(tex, s, v.uv, 0.0);

    // 0: Standard exact premultiplied-alpha passthrough.
    if (style_id < 0.5) {
        return base * quad.tint;
    }

    let intensity = clamp(quad.style.y, 0.0, 2.0);
    let param_z = clamp(quad.style.z, 0.0, 2.0);
    let glow_boost = clamp(quad.style.w, 0.0, 2.0);
    let dims = max(quad.surface.xy, vec2f(64.0, 64.0));
    let texel = vec2f(1.0, 1.0) / dims;
    let time = quad.surface.z;

    // 1: CrtPhosphor — scanlines, phosphor bloom, barrel vignette, curved glass sheen.
    if (style_id < 1.5) {
        let centered = v.uv * 2.0 - 1.0;
        let r2 = dot(centered, centered);
        let uv = v.uv + centered * (r2 * 0.020 * param_z);
        let edge_mask = smoothstep(0.0, 0.012, uv.x)
            * smoothstep(0.0, 0.012, 1.0 - uv.x)
            * smoothstep(0.0, 0.012, uv.y)
            * smoothstep(0.0, 0.012, 1.0 - uv.y);

        let c0 = sample_clamped(uv);
        let d1 = texel * 1.45;
        let d2 = texel * 2.75;
        let near = 0.25 * (
            sample_clamped(uv + vec2f(d1.x, 0.0))
            + sample_clamped(uv - vec2f(d1.x, 0.0))
            + sample_clamped(uv + vec2f(0.0, d1.y))
            + sample_clamped(uv - vec2f(0.0, d1.y))
        );
        let far = 0.25 * (
            sample_clamped(uv + vec2f(d2.x, d2.y))
            + sample_clamped(uv + vec2f(-d2.x, d2.y))
            + sample_clamped(uv + vec2f(d2.x, -d2.y))
            + sample_clamped(uv + vec2f(-d2.x, -d2.y))
        );
        let bloom_tap = near * 0.65 + far * 0.35;
        let bloom_lum = dot(bloom_tap.rgb, vec3f(0.2126, 0.7152, 0.0722));
        let bloom_gain = 0.42 * glow_boost * smoothstep(0.02, 0.34, bloom_lum);

        let scan_lines = clamp(dims.y * 0.46, 84.0, 196.0);
        let scan_wave = 0.5 + 0.5 * sin(uv.y * scan_lines * 6.2831853);
        let scan = mix(1.0, 0.72 + 0.28 * scan_wave, intensity);

        let triad_freq = clamp(dims.x * 0.55, 110.0, 340.0);
        let triad = mix(1.0, 0.965 + 0.035 * sin(uv.x * triad_freq * 6.2831853), intensity);

        let roll_pos = fract(uv.y - time * 0.16);
        let roll = 1.0 + 0.035 * intensity * exp(-pow(roll_pos - 0.5, 2.0) * 85.0);

        let vig = mix(1.0, clamp(1.06 - r2 * 0.34, 0.48, 1.0), intensity);

        let spec_vec = (v.uv - vec2f(0.22, 0.17)) * vec2f(1.2, 1.8);
        let glass_spec = exp(-dot(spec_vec, spec_vec) * 4.8) * 0.036 * intensity;

        let phosphor = c0.rgb + bloom_tap.rgb * bloom_gain;
        let shaded = (phosphor * scan * triad * roll + vec3f(0.62, 0.84, 0.95) * glass_spec * c0.a) * vig;
        let out_a = clamp(c0.a * edge_mask, 0.0, 1.0);
        return vec4f(shaded * edge_mask, out_a) * quad.tint;
    }

    // 2: HolographicGlass — frosted glass backdrop, Fresnel rim glow, micro-scanlines.
    if (style_id < 2.5) {
        let centered = v.uv * 2.0 - 1.0;
        let edge = min(min(v.uv.x, 1.0 - v.uv.x), min(v.uv.y, 1.0 - v.uv.y));
        let fresnel = pow(clamp(1.0 - edge * 7.2, 0.0, 1.0), 2.3)
            * (0.55 + 0.45 * clamp(dot(centered, centered), 0.0, 1.35));

        let min_dim = max(min(dims.x, dims.y), 64.0);
        let rim_w = 1.75 / min_dim;
        let rim = 1.0 - smoothstep(rim_w * 0.35, rim_w * 2.1, edge);
        let outer_feather = smoothstep(0.0, 0.65 / min_dim, edge);

        let holo_lines = clamp(dims.y * 0.55, 96.0, 260.0);
        let scan = 0.90 + 0.10 * sin((v.uv.y * holo_lines + time * 0.4) * 6.2831853);

        let diag = clamp(1.0 - abs((v.uv.x * 0.82 + v.uv.y * 0.58) - 0.50) * 2.4, 0.0, 1.0);
        let glass_sheen = diag * diag * 0.048 * intensity;

        let d1 = texel * 1.5;
        let bloom = 0.25 * (
            sample_clamped(v.uv + vec2f(d1.x, 0.0))
            + sample_clamped(v.uv - vec2f(d1.x, 0.0))
            + sample_clamped(v.uv + vec2f(0.0, d1.y))
            + sample_clamped(v.uv - vec2f(0.0, d1.y))
        );

        let glass_a = clamp((0.40 + fresnel * 0.26 + rim * 0.36) * intensity, 0.0, 0.88) * outer_feather;
        let glass_body = vec3f(0.007, 0.023, 0.036) * scan
            + vec3f(0.05, 0.34, 0.46) * (fresnel * 0.58 * param_z)
            + vec3f(0.20, 0.74, 0.90) * (rim * 0.52)
            + vec3f(0.32, 0.76, 0.92) * glass_sheen;
        let glass_premul = (glass_body * glass_a
            + vec3f(0.14, 0.64, 0.82) * (rim * 0.30 * glow_boost)) * outer_feather;

        let fg_rgb = base.rgb * (0.94 + 0.06 * scan) + bloom.rgb * (0.26 * glow_boost);
        let fg_a = clamp(base.a, 0.0, 1.0);
        let out_rgb = fg_rgb + glass_premul * (1.0 - fg_a);
        let out_a = clamp(fg_a + glass_a * (1.0 - fg_a), 0.0, 1.0);
        return vec4f(out_rgb, out_a) * quad.tint;
    }

    // 3: MetallicBezel — brushed diagonal sheen & subtle edge crispness preserving silhouette alpha.
    if (style_id < 3.5) {
        if (base.a <= 0.001) {
            return vec4f(0.0);
        }
        let avg4 = 0.25 * (
            sample_clamped(v.uv + vec2f(texel.x, 0.0))
            + sample_clamped(v.uv - vec2f(texel.x, 0.0))
            + sample_clamped(v.uv + vec2f(0.0, texel.y))
            + sample_clamped(v.uv - vec2f(0.0, texel.y))
        );
        let alpha_coherence = smoothstep(0.65, 0.98, avg4.a);
        let sharpen = (base.rgb - avg4.rgb) * (0.16 * intensity * alpha_coherence);

        let brush = sin(v.uv.x * dims.x * 0.55 + v.uv.y * dims.y * 2.1) * 0.0035 * intensity;
        let diag_band = clamp(1.0 - abs((v.uv.x * 0.65 + v.uv.y * 0.35) - 0.38) * 2.1, 0.0, 1.0);
        let sheen = pow(diag_band, 2.4) * 0.028 * glow_boost;
        let out_rgb = max(
            base.rgb + sharpen + vec3f(0.76, 0.85, 0.94) * (sheen + brush) * base.a,
            vec3f(0.0),
        );
        return vec4f(out_rgb, base.a) * quad.tint;
    }

    // 4: FlatLcd — physically flat recessed matte industrial LCD/LED matrix display.
    //    Zero barrel curvature, fine pixel dot-matrix lattice, recessed inner bezel shadow,
    //    tight luminous LED halation, and subtle matte anti-glare diffuse sheen.
    if (style_id < 4.5) {
        if (base.a <= 0.001) {
            return vec4f(0.0);
        }
        let d1 = texel * 1.15;
        let d2 = texel * 2.25;
        let near = 0.25 * (
            sample_clamped(v.uv + vec2f(d1.x, 0.0))
            + sample_clamped(v.uv - vec2f(d1.x, 0.0))
            + sample_clamped(v.uv + vec2f(0.0, d1.y))
            + sample_clamped(v.uv - vec2f(0.0, d1.y))
        );
        let far = 0.25 * (
            sample_clamped(v.uv + vec2f(d2.x, d2.y))
            + sample_clamped(v.uv + vec2f(-d2.x, d2.y))
            + sample_clamped(v.uv + vec2f(d2.x, -d2.y))
            + sample_clamped(v.uv + vec2f(-d2.x, -d2.y))
        );
        let halo_tap = near * 0.68 + far * 0.32;
        let halo_lum = dot(halo_tap.rgb, vec3f(0.2126, 0.7152, 0.0722));
        let halo_gain = 0.26 * glow_boost * smoothstep(0.03, 0.36, halo_lum);

        // Crisp subtle 2D LCD subpixel dot-matrix pitch (stays clean at Retina & 1080p).
        let px_freq_x = clamp(dims.x * 0.50, 96.0, 260.0);
        let px_freq_y = clamp(dims.y * 0.50, 64.0, 220.0);
        let grid_x = 0.945 + 0.055 * (0.5 + 0.5 * cos(v.uv.x * px_freq_x * 6.2831853));
        let grid_y = 0.935 + 0.065 * (0.5 + 0.5 * cos(v.uv.y * px_freq_y * 6.2831853));
        let matrix = mix(1.0, grid_x * grid_y, intensity);

        // Recessed 4-edge inner bezel depth shadow (stronger on top & left walls).
        let edge_l = smoothstep(0.0, 0.038, v.uv.x);
        let edge_r = smoothstep(0.0, 0.028, 1.0 - v.uv.x);
        let edge_t = smoothstep(0.0, 0.052, v.uv.y);
        let edge_b = smoothstep(0.0, 0.030, 1.0 - v.uv.y);
        let bezel_ao = mix(1.0, 0.62 + 0.38 * (edge_l * edge_r * edge_t * edge_b), intensity);

        // Broad matte anti-glare diffused ambient reflection across flat glass.
        let glare_band = clamp(1.0 - abs((v.uv.x * 0.52 + v.uv.y * 0.85) - 0.30) * 1.45, 0.0, 1.0);
        let matte_sheen = glare_band * glare_band * 0.014 * param_z;

        // Faint physical backlight glow floor so off-pixels read as dark recessed LCD substrate.
        let lcd_floor = vec3f(0.0035, 0.0055, 0.0062) * intensity;
        let lit = (base.rgb + halo_tap.rgb * halo_gain + lcd_floor * base.a) * matrix;
        let out_rgb = (lit + vec3f(0.72, 0.84, 0.90) * matte_sheen * base.a) * bezel_ao;
        return vec4f(out_rgb, base.a) * quad.tint;
    }

    // 5: LightBloom — multi-tap Gaussian-blurred pure additive light projection (alpha = 0).
    let r1 = texel * (1.6 + 1.8 * param_z);
    let r2 = texel * (3.4 + 3.6 * param_z);
    let c_mid = base.rgb * 0.24;
    let ring1 = 0.11 * (
        sample_clamped(v.uv + vec2f(r1.x, 0.0)).rgb
        + sample_clamped(v.uv - vec2f(r1.x, 0.0)).rgb
        + sample_clamped(v.uv + vec2f(0.0, r1.y)).rgb
        + sample_clamped(v.uv - vec2f(0.0, r1.y)).rgb
    );
    let ring2 = 0.08 * (
        sample_clamped(v.uv + vec2f(r2.x, r2.y)).rgb
        + sample_clamped(v.uv + vec2f(-r2.x, r2.y)).rgb
        + sample_clamped(v.uv + vec2f(r2.x, -r2.y)).rgb
        + sample_clamped(v.uv + vec2f(-r2.x, -r2.y)).rgb
    );
    let blurred = (c_mid + ring1 + ring2) * intensity * glow_boost;
    return vec4f(blurred * quad.tint.rgb, 0.0);
}
