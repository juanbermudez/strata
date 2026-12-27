@group(3) @binding(0) var source: texture_2d<f32>;
@group(3) @binding(1) var thermal: texture_2d<f32>;
@group(3) @binding(2) var bloom: texture_2d<f32>;
@group(3) @binding(3) var linear: sampler;
@group(3) @binding(4) var filtered_glare: texture_2d<f32>;
@group(3) @binding(5) var exposure_tex: texture_2d<f32>;

fn sample_src(uv: vec2f) -> vec3f {
    return textureSampleLevel(source, linear, uv, 0.0).rgb;
}

fn luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

fn soft_bloom_threshold_at(c: vec3f, threshold: f32, knee: f32) -> vec3f {
    let peak = max(c.r, max(c.g, c.b));
    let soft = clamp(peak - threshold + knee, 0.0, 2.0 * knee);
    let contrib = max(peak - threshold, (soft * soft) / max(4.0 * knee, 0.0001));
    return c * (contrib / max(peak, 0.0001));
}

fn soft_bloom_threshold(c: vec3f) -> vec3f {
    return soft_bloom_threshold_at(c, 1.45, 0.65);
}

// 5-tap Karis-averaged Dual-Kawase downsample for fast, firefly-free bloom extraction.
// Packs clamped log2 scene luminance in `.a` (Standard/NV) or thermal heat in `.a` (Thermal modes).
@fragment fn extract(i: Screen) -> @location(0) vec4f {
    let px = 1.0 / max(vec2f(textureDimensions(source)), vec2f(1.0));
    let uv = i.uv;

    let c0 = sample_src(uv);
    let c1 = sample_src(uv + vec2f(-px.x, -px.y));
    let c2 = sample_src(uv + vec2f( px.x, -px.y));
    let c3 = sample_src(uv + vec2f(-px.x,  px.y));
    let c4 = sample_src(uv + vec2f( px.x,  px.y));

    let thresh = select(1.45, 0.42, f.optics.x == 1.0);
    let knee = select(0.65, 0.35, f.optics.x == 1.0);
    let s0 = soft_bloom_threshold_at(c0, thresh, knee);
    let s1 = soft_bloom_threshold_at(c1, thresh, knee);
    let s2 = soft_bloom_threshold_at(c2, thresh, knee);
    let s3 = soft_bloom_threshold_at(c3, thresh, knee);
    let s4 = soft_bloom_threshold_at(c4, thresh, knee);

    // Karis weights suppress single-pixel HDR specular fireflies cleanly.
    let w0 = 0.5 / (1.0 + luma(s0));
    let w1 = 0.125 / (1.0 + luma(s1));
    let w2 = 0.125 / (1.0 + luma(s2));
    let w3 = 0.125 / (1.0 + luma(s3));
    let w4 = 0.125 / (1.0 + luma(s4));
    let bloom_rgb = (s0 * w0 + s1 * w1 + s2 * w2 + s3 * w3 + s4 * w4) / max(w0 + w1 + w2 + w3 + w4, 0.0001);

    var aux_val: f32;
    if f.optics.x >= 1.5 {
        // Thermal radiometric heat average for thermal auto-ranging.
        aux_val = 0.25 * (
            textureSampleLevel(thermal, linear, uv + vec2f(-0.5, -0.5) * px, 0.0).r
            + textureSampleLevel(thermal, linear, uv + vec2f( 0.5, -0.5) * px, 0.0).r
            + textureSampleLevel(thermal, linear, uv + vec2f(-0.5,  0.5) * px, 0.0).r
            + textureSampleLevel(thermal, linear, uv + vec2f( 0.5,  0.5) * px, 0.0).r
        );
    } else {
        // Clamped log2 scene luminance for temporal EV100 auto-exposure.
        let avg_raw = 0.5 * luma(c0) + 0.125 * (luma(c1) + luma(c2) + luma(c3) + luma(c4));
        aux_val = log2(clamp(avg_raw, 0.004, 16.0));
    }
    return vec4f(bloom_rgb, aux_val);
}

// Energy-conserving 5-tap Dual-Kawase downsample.
@fragment fn down(i: Screen) -> @location(0) vec4f {
    let px = 0.5 / max(vec2f(textureDimensions(source)), vec2f(1.0));
    let uv = i.uv;
    let c = textureSampleLevel(source, linear, uv, 0.0);
    let s0 = textureSampleLevel(source, linear, uv + vec2f(-px.x, -px.y), 0.0);
    let s1 = textureSampleLevel(source, linear, uv + vec2f( px.x, -px.y), 0.0);
    let s2 = textureSampleLevel(source, linear, uv + vec2f(-px.x,  px.y), 0.0);
    let s3 = textureSampleLevel(source, linear, uv + vec2f( px.x,  px.y), 0.0);
    return c * 0.5 + (s0 + s1 + s2 + s3) * 0.125;
}

// Energy-conserving 9-tap Tent / Dual-Kawase progressive upsample:
// `source` = coarser upsampled mip (m + 1), `thermal` = current downsample mip (m).
@fragment fn bloom_upsample(i: Screen) -> @location(0) vec4f {
    let px = 1.0 / max(vec2f(textureDimensions(source)), vec2f(1.0));
    let uv = i.uv;
    var up = textureSampleLevel(source, linear, uv + vec2f(-px.x, -px.y), 0.0).rgb;
    up += textureSampleLevel(source, linear, uv + vec2f(0.0, -px.y), 0.0).rgb * 2.0;
    up += textureSampleLevel(source, linear, uv + vec2f(px.x, -px.y), 0.0).rgb;
    up += textureSampleLevel(source, linear, uv + vec2f(-px.x, 0.0), 0.0).rgb * 2.0;
    up += textureSampleLevel(source, linear, uv, 0.0).rgb * 4.0;
    up += textureSampleLevel(source, linear, uv + vec2f(px.x, 0.0), 0.0).rgb * 2.0;
    up += textureSampleLevel(source, linear, uv + vec2f(-px.x, px.y), 0.0).rgb;
    up += textureSampleLevel(source, linear, uv + vec2f(0.0, px.y), 0.0).rgb * 2.0;
    up += textureSampleLevel(source, linear, uv + vec2f(px.x, px.y), 0.0).rgb;
    up /= 16.0;

    let curr = textureSampleLevel(thermal, linear, uv, 0.0).rgb;
    // Energy-conserving blend prevents exponential brightness blowout across mip levels.
    return vec4f(mix(curr, up, 0.58), 1.0);
}

// 1x1 Temporal EV100 Eye Adaptation pass:
// `source` = previous 1x1 exposure state, `bloom` = downsample bloom pyramid (.a = log2 luminance).
@fragment fn adapt_exposure(i: Screen) -> @location(0) vec4f {
    let speed = f.stage3.y;
    if speed <= 0.0001 || f.optics.x >= 1.5 {
        return vec4f(1.0, -2.47, 0.0, 1.0);
    }
    let last_mip = max(f.stage3b.z - 1.0, 0.0);
    var log_acc = 0.0;
    var w_acc = 0.0;
    for (var j = 0u; j < 16u; j++) {
        let uv = (vec2f(f32(j % 4u), f32(j / 4u)) + 0.5) * 0.25;
        let dist_c = length(uv - vec2f(0.5));
        let center_w = 1.0 - smoothstep(0.15, 0.72, dist_c) * 0.65;
        let sample_log = clamp(textureSampleLevel(bloom, linear, uv, last_mip).a, -6.5, 4.5);
        log_acc += sample_log * center_w;
        w_acc += center_w;
    }
    let avg_log = log_acc / max(w_acc, 0.0001);
    let avg_lum = exp2(avg_log);
    // Middle-gray EV100 key calibration with physical eye-adaptation min/max stops.
    let target_exp = clamp(0.18 / max(avg_lum, 0.02), 0.28, 3.6);

    let prev = textureSampleLevel(source, linear, vec2f(0.5), 0.0);
    let dt = clamp(f.stage3b.y, 0.001, 0.25);
    let prev_exp = select(1.0, prev.r, prev.b > 0.5);
    // Bright adaptation reacts faster than dark adaptation (photopic vs scotopic eye response).
    let rate = select(speed * 0.85, speed * 2.1, target_exp < prev_exp);
    let alpha = 1.0 - exp(-dt * rate);
    let adapted = mix(prev_exp, target_exp, clamp(alpha, 0.0, 1.0));
    return vec4f(adapted, avg_log, 1.0, 1.0);
}

fn display_linear(c: vec3f) -> vec3f {
    return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
}

fn iron(h: f32) -> vec3f {
    let stops = array<f32, 7>(0.0, 0.16, 0.34, 0.52, 0.70, 0.86, 1.0);
    let colors = array<vec3f, 7>(
        vec3f(4, 4, 18), vec3f(24, 14, 78), vec3f(82, 22, 134), vec3f(178, 30, 88),
        vec3f(236, 98, 16), vec3f(255, 206, 48), vec3f(255, 255, 244)
    );
    var j = 0u;
    while j < 5u && h > stops[j + 1u] { j++; }
    let t = (h - stops[j]) / (stops[j + 1u] - stops[j]);
    return mix(colors[j], colors[j + 1u], t) / 255.0;
}

fn thermal_view(i: Screen, last_mip: f32) -> vec3f {
    let radiance = vec4f(
        textureSampleLevel(bloom, linear, vec2f(0.25, 0.25), last_mip).a,
        textureSampleLevel(bloom, linear, vec2f(0.75, 0.25), last_mip).a,
        textureSampleLevel(bloom, linear, vec2f(0.25, 0.75), last_mip).a,
        textureSampleLevel(bloom, linear, vec2f(0.75, 0.75), last_mip).a
    );
    let mean = dot(radiance, vec4f(0.25));
    let deviation = radiance - mean;
    let sigma = sqrt(dot(deviation, deviation) * 0.25);
    let black = clamp(0.015 + 0.14 * mean - 0.10 * sigma, 0.014, 0.044);
    let span = clamp(0.52 + mean * 0.34 + sigma * 1.05, 0.52, 0.92);
    let px = 1.0 / vec2f(textureDimensions(thermal));
    let dx = vec2f(px.x, 0.);
    let dy = vec2f(0., px.y);
    let raw = textureSampleLevel(thermal, linear, i.uv, 0.0).r;
    let neighbors = textureSampleLevel(thermal, linear, i.uv - dx, 0.0).r
                  + textureSampleLevel(thermal, linear, i.uv + dx, 0.0).r
                  + textureSampleLevel(thermal, linear, i.uv - dy, 0.0).r
                  + textureSampleLevel(thermal, linear, i.uv + dy, 0.0).r;
    let sharpened = raw + 0.36 * (raw - 0.25 * neighbors);
    let sensor = (ign(i.pos.xy + floor(f.eye.w * 60.0) * 0.7549) - 0.5) * 0.012;
    let column = (ign(vec2f(floor(i.pos.x), 3.0)) - 0.5) * 0.004;
    let h_lin = clamp((sharpened - black) * f.optics.z / span + sensor + column, 0.0, 1.0);
    // Preserve deep cool sky/water/terrain separation while lifting warm hulls into rich WHOT/Ironbow thermal range.
    let h = clamp(pow(h_lin, 0.88), 0.0, 1.0);
    var phosphor = vec3f(pow(h, 0.98)) * mix(vec3f(0.89, 0.94, 1.0), vec3f(1.0), h);
    if f.optics.x > 2.5 {
        phosphor = iron(h);
    }
    var c = display_linear(phosphor);
    if f.optics.w > 0.0 {
        c *= 1.0 - 0.85 * (1.0 - smoothstep(0.0, 0.035, abs(i.uv.y - f.optics.w)));
    }
    return c;
}

// Quality edge search with subpixel blending. Estimate contrast in perceptual luminance.
fn edge_luma(uv: vec2f) -> f32 {
    return sqrt(max(luma(sample_src(uv)), 0.));
}

fn perceptual(c: vec3f) -> vec3f {
    return c / (1. + luma(c));
}

fn cas(center: vec3f, n: vec3f, s: vec3f, w: vec3f, e: vec3f) -> vec3f {
    if f.optics.x >= 0.5 || f.grade.z <= 0.001 { return center; }
    let m = perceptual(center);
    let a = perceptual(n);
    let b = perceptual(s);
    let c = perceptual(w);
    let d = perceptual(e);
    let low = min(luma(m), min(min(luma(a), luma(b)), min(luma(c), luma(d))));
    let high = max(luma(m), max(max(luma(a), luma(b)), max(luma(c), luma(d))));
    let gain = -sqrt(clamp(min(low, 1.-high) / max(high, 1e-5), 0., 1.))
        * clamp(f.grade.z, 0., 1.) / 5.;
    let sharp = max((m + gain * (a+b+c+d)) / (1.+4.*gain), vec3f(0.));
    return sharp / max(1.-min(luma(sharp), high), 1e-5);
}

fn filtered(uv: vec2f) -> vec3f {
    let px = 1./vec2f(textureDimensions(source));
    let dx = vec2f(px.x, 0);
    let dy = vec2f(0, px.y);
    let m_rgb = sample_src(uv);
    let m = sqrt(max(luma(m_rgb), 0.));
    let n_rgb = sample_src(uv-dy);
    let n = sqrt(max(luma(n_rgb), 0.));
    let s_rgb = sample_src(uv+dy);
    let s = sqrt(max(luma(s_rgb), 0.));
    let w_rgb = sample_src(uv-dx);
    let w = sqrt(max(luma(w_rgb), 0.));
    let e_rgb = sample_src(uv+dx);
    let e = sqrt(max(luma(e_rgb), 0.));
    let hi = max(m, max(max(n, s), max(w, e)));
    let lo = min(m, min(min(n, s), min(w, e)));
    let contrast = hi-lo;
    let already_smooth = f.highlight_tint.w > 0.5;
    if already_smooth || contrast<max(0.0312, hi*0.125) {
        return cas(m_rgb, n_rgb, s_rgb, w_rgb, e_rgb);
    }
    let nw = edge_luma(uv-dx-dy);
    let ne = edge_luma(uv+dx-dy);
    let sw = edge_luma(uv-dx+dy);
    let se = edge_luma(uv+dx+dy);
    let horiz = abs(nw+sw-2.*w)+2.*abs(n+s-2.*m)+abs(ne+se-2.*e);
    let vert = abs(nw+ne-2.*n)+2.*abs(w+e-2.*m)+abs(sw+se-2.*s);
    let horizontal = horiz>=vert;
    let a = select(w, n, horizontal);
    let b = select(e, s, horizontal);
    let negative = abs(a-m)>=abs(b-m);
    let neighbor = select(b, a, negative);
    let normal = select(dx, dy, horizontal)*select(1., -1., negative);
    let tangent = select(dy, dx, horizontal);
    let average = (m+neighbor)*0.5;
    let threshold = abs(m-neighbor)*0.25;
    let base = uv+normal*0.5;
    var left = 1.;
    var right = 1.;
    var dl = edge_luma(base-tangent)-average;
    var dright = edge_luma(base+tangent)-average;
    let steps = array<f32, 9>(1.5, 2., 2., 2., 2., 2., 2., 4., 8.);
    for (var j = 0;j<9;j++) {
        if abs(dl)<threshold {
            left+=steps[j];
            dl = edge_luma(base-left*tangent)-average;
        }
        if abs(dright)<threshold {
            right+=steps[j];
            dright = edge_luma(base+right*tangent)-average;
        }
        if abs(dl)>=threshold && abs(dright)>=threshold {
            break;
        }
    }
    let residual = select(dright, dl, left<right);
    let edge = select(0., 0.5-min(left, right)/(left+right), (residual<0.)!=(m-average<0.));
    let local = (2.*(n+s+w+e)+nw+ne+sw+se)/12.;
    let fraction = smoothstep(0., 1., abs(local-m)/contrast);
    return cas(sample_src(uv+normal*max(edge, 0.75*fraction*fraction)), n_rgb, s_rgb, w_rgb, e_rgb);
}

// Combines progressive Dual-Kawase upsampled bloom (`source`) with subtle anamorphic
// horizontal sun/detonation flare triggered on ultra-bright (> 6.0) HDR highlights (`bloom`).
@fragment fn glare_filter(i: Screen) -> @location(0) vec4f {
    let uv = i.uv;
    let kawase_bloom = max(textureSampleLevel(source, linear, uv, 0.0).rgb - select(0.0, 0.14, f.optics.x == 1.0), vec3f(0.0));
    let flare_mip = min(2.0, max(f.stage3b.z - 1.0, 0.0));
    var streak = vec3f(0.0);
    let flare_thresh = select(4.5, 1.35, f.optics.x == 1.0);
    for (var j = 1; j <= 8; j++) {
        let off = vec2f(f32(j * j) * 2.2 / max(f.viewport.x, 1.0), 0.0);
        let tap_l = textureSampleLevel(bloom, linear, clamp(uv - off, vec2f(0.001), vec2f(0.999)), flare_mip).rgb;
        let tap_r = textureSampleLevel(bloom, linear, clamp(uv + off, vec2f(0.001), vec2f(0.999)), flare_mip).rgb;
        let pair_l = max(tap_l - vec3f(flare_thresh), vec3f(0.0));
        let pair_r = max(tap_r - vec3f(flare_thresh), vec3f(0.0));
        let w = (9.0 - f32(j)) / 36.0;
        streak += (pair_l + pair_r) * 0.5 * w;
    }
    let anamorphic_tint = vec3f(0.88, 0.96, 1.15);
    return vec4f(kawase_bloom * f.lens.y + streak * anamorphic_tint * f.lens.z * 0.65, 1.0);
}

// Film grain. New every frame, strongest in the middle tones and gone in pure black and white.
fn grained(c: vec3f, px: vec2f) -> vec3f {
    let amount = f.shadow_tint.w;
    if amount <= 0. { return c; }
    let tick = u32(f.eye.w * 24.);
    var h = vec3u(u32(px.x), u32(px.y), tick) * vec3u(1597334677u, 3812015801u, 2798796415u);
    var n = (h.x ^ h.y ^ h.z) * 1597334677u;
    n = (n ^ (n >> 15u)) * 2246822519u;
    let a = f32((n ^ (n >> 13u)) & 0xffffu) / 65535.;
    n = n * 3266489917u + 668265263u;
    let b = f32((n ^ (n >> 16u)) & 0xffffu) / 65535.;
    // Worked out as the eye sees brightness, not as light adds up.
    let v = sqrt(clamp(luma(c), 0., 1.));
    let seen = max(v + (a + b - 1.) * amount * 0.16 * (0.35 + 2.6 * v * (1. - v)), 0.);
    return c * min(seen * seen / max(v * v, 1e-4), 4.);
}

@fragment fn post(i: Screen) -> @location(0) vec4f {
    let uv = i.uv;
    if f.extra.y > 0.5 {
        return vec4f(clamp(sample_src(uv), vec3f(0.0), vec3f(1.0)), 1.0);
    }
    let r = uv - 0.5;
    let vignette = 1.0 - f.lens.x * smoothstep(0.25, 0.72, length(r));
    let last_mip = max(f.stage3b.z - 1.0, 0.0);
    if f.optics.x >= 1.5 {
        return vec4f(thermal_view(i, last_mip) * vignette, 1.0);
    }
    let ca = r * dot(r, r) * f.lens.w;
    var c = filtered(uv);
    c += vec3f(sample_src(uv + ca).r - sample_src(uv).r, 0.0, sample_src(uv - ca).b - sample_src(uv).b);
    c = max(c, vec3f(0.0));

    let adapted_exp = select(1.0, clamp(textureSampleLevel(exposure_tex, linear, vec2f(0.5), 0.0).r, 0.25, 4.0), f.stage3.y > 0.0001);
    c = (c + textureSampleLevel(filtered_glare, linear, uv, 0.0).rgb) * f.optics.y * adapted_exp;

    if f.optics.x < 0.5 {
        if f.grade.w > 0.5 {
            let y = max(luma(c), 1e-6);
            let pivot = 0.18 * pow(y / 0.18, max(f.grade.x, 0.01));
            c = max(mix(vec3f(y), c, f.grade.y), vec3f(0.)) * (pivot / y);
            c *= mix(f.shadow_tint.rgb, f.highlight_tint.rgb, smoothstep(-2., 2., log2(y/0.18)));
        }
        return vec4f(grained(tonemap_filmic(c) * vignette, i.pos.xy), 1.0);
    }

    let log_luma = textureSampleLevel(bloom, linear, uv, last_mip).a;
    let gain = f.optics.z * clamp(inverseSqrt(exp2(log_luma) * adapted_exp + 0.028), 0.48, 4.6);
    let x = max(0.0, luma(c) * gain * 2.18);
    let y = x / (1.0 + 0.95 * x);
    let grain = ign(i.pos.xy + floor(f.eye.w * 60.0) * 0.7549) - 0.5;
    let signal = clamp(pow(0.98 * y, 1.04) + grain * mix(0.044, 0.005, min(y, 1.0)), 0.0, 1.0);
    let shadow = vec3f(0.010, 0.052, 0.022) * smoothstep(0.008, 0.16, signal);
    let green = mix(shadow, vec3f(0.13, 0.76, 0.32), smoothstep(0.04, 0.66, signal));
    let mint = mix(green, vec3f(0.80, 0.99, 0.88), smoothstep(0.62, 0.97, signal));
    let scan = 0.988 + 0.012 * cos(i.pos.y * 3.14159);
    let edge = 1.0 - 0.34 * smoothstep(0.32, 0.76, length(r * vec2f(0.92, 1.0)));
    return vec4f(display_linear(mint) * scan * edge * vignette, 1.0);
}

@fragment fn copy_color(i: Screen) -> @location(0) vec4f {
    return vec4f(sample_src(i.uv), 1.0);
}

// Ring-free 5-tap Catmull-Rom bicubic upscale from internal scene_size to native display resolution.
@fragment fn upscale(i: Screen) -> @location(0) vec4f {
    let tex_size = vec2f(textureDimensions(source));
    let inv_size = 1.0 / tex_size;
    let sample_pos = i.uv * tex_size;
    let tc1 = floor(sample_pos - 0.5) + 0.5;
    let f_xy = sample_pos - tc1;
    let f2 = f_xy * f_xy;
    let f3 = f2 * f_xy;

    let w0 = f2 - 0.5 * (f3 + f_xy);
    let w1 = 1.5 * f3 - 2.5 * f2 + 1.0;
    let w3 = 0.5 * (f3 - f2);
    let w2 = 1.0 - w0 - w1 - w3;

    let w12 = w1 + w2;
    let offset12 = w2 / max(w12, vec2f(0.0001));

    let tc0 = (tc1 - 1.0) * inv_size;
    let tc3 = (tc1 + 2.0) * inv_size;
    let tc12 = (tc1 + offset12) * inv_size;

    let s0 = sample_src(vec2f(tc12.x, tc0.y));
    let s1 = sample_src(vec2f(tc0.x, tc12.y));
    let s2 = sample_src(vec2f(tc12.x, tc12.y));
    let s3 = sample_src(vec2f(tc3.x, tc12.y));
    let s4 = sample_src(vec2f(tc12.x, tc3.y));

    let cw0 = w12.x * w0.y;
    let cw1 = w0.x * w12.y;
    let cw2 = w12.x * w12.y;
    let cw3 = w3.x * w12.y;
    let cw4 = w12.x * w3.y;
    let total_w = cw0 + cw1 + cw2 + cw3 + cw4;
    let result = (s0 * cw0 + s1 * cw1 + s2 * cw2 + s3 * cw3 + s4 * cw4) / max(total_w, 0.0001);
    let lo = min(s2, min(min(s0, s1), min(s3, s4)));
    let hi = max(s2, max(max(s0, s1), max(s3, s4)));
    return vec4f(clamp(result, lo, hi), 1.0);
}
