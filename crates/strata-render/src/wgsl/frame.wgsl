struct Frame {
    vp: mat4x4f,
    inv_vp: mat4x4f,
    shadow0: mat4x4f,
    shadow1: mat4x4f,
    shadow2: mat4x4f,
    view: mat4x4f,
    // xyz: CSM cascade far splits (meters), w: active cascade index during shadow pass
    shadow_splits: vec4f,
    eye: vec4f,
    sun_dir: vec4f,
    sun: vec4f,
    horizon: vec4f,
    zenith: vec4f,
    weather: vec4f,
    viewport: vec4f,
    optics: vec4f,
    lens: vec4f,
    misc: vec4f,
    // x: planar_reflections (0=IBL/SSR puddles, 1=planar mirror), y: debug_albedo,
    // z: terrain_pom_override (<0 uses mesh default), w: terrain_puddle_override (<0 uses mesh default)
    extra: vec4f,
    // x: tonemap (0=ACES, 1=AgX, 2=AgX Punchy), y: auto_exposure speed, z: gtao_strength, w: volumetric_fog
    stage3: vec4f,
    // x: ssr_strength, y: dt_sec, z: bloom_levels, w: has_scene_hdr_copy
    stage3b: vec4f,
    landscape: vec4f, // ridge opacity, panorama horizon crop, ambient scale, reserved
    backdrop_tint_exp: vec4f, // linear RGB grading tint, w: exposure
    backdrop_params: vec4f, // x: parallax, y: plate aspect, z: horizon v, w: reserved
    celestial_dir_rad: vec4f,
    celestial_col_str: vec4f,
    spot_vp: mat4x4f,
    spot_origin_range: vec4f,
    spot_dir_cos: vec4f,
    spot_color_int: vec4f,
    spot_params: vec4f,
    haze: vec4f,
    mist: vec4f,
    phase: vec4f,
    media_ambient: vec4f, // RGB incident sky light, W enables local light volumes.
    ground_field: vec4f,
    ground_tint: vec4f,
    ground_bounce: vec4f,
    sky_occluder: vec4f,
    cloud: vec4f,
    wind: vec4f,
    grade: vec4f,
    shadow_tint: vec4f,
    highlight_tint: vec4f,
    canopy: vec4f,
}

@group(0) @binding(0) var<uniform> f: Frame;
@group(0) @binding(1) var panorama: texture_2d<f32>;
@group(0) @binding(2) var sky_sampler: sampler;
struct Screen {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f
}

@vertex fn screen(@builtin(vertex_index) i: u32) -> Screen {
    let uv = vec2f(f32((i<<1u)&2u), f32(i&2u));
    return Screen(vec4f(uv*vec2f(2, -2)+vec2f(-1, 1), 0.999999, 1), uv);
}

fn ray(uv: vec2f) -> vec3f {
    let h = f.inv_vp*vec4f(uv*vec2f(2, -2)+vec2f(-1, 1), 1, 1);
    return normalize(h.xyz/h.w-f.eye.xyz);
}

fn ign(px: vec2f) -> f32 {
    return fract(52.9829189 * fract(dot(px, vec2f(0.06711056, 0.00583715))));
}

fn noise(p: vec3f) -> f32 {
    let i = vec3i(floor(p));
    let u = fract(p);
    let t = u*u*(3.-2.*u);
    var s = 0.;
    for (var j = 0u;j<8u;j++) {
        let b = vec3u(j&1u, (j>>1u)&1u, (j>>2u)&1u);
        let k = bitcast<vec3u>(i+vec3i(b));
        var h = k.x*1597334677u^k.y*3812015801u^k.z*2798796415u;
        h = (h^(h>>16u))*2246822519u;
        let w = mix(1.-t, t, vec3f(b));
        s+=w.x*w.y*w.z*f32(h^(h>>13u))/4294967295.;
    }
    return s;
}

fn fbm(p: vec3f) -> f32 {
    return 0.55*noise(p)+0.28*noise(p*2.08+4.)+0.17*noise(p*4.23+11.);
}

fn aces(x: vec3f) -> vec3f {
    return clamp((x*(2.51*x+0.03))/(x*(2.43*x+0.59)+0.14), vec3f(0), vec3f(1));
}

fn agx_contrast_approx(x: vec3f) -> vec3f {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2
        - 40.14 * x4 * x
        + 31.96 * x4
        - 6.868 * x2 * x
        + 0.4298 * x2
        + 0.1191 * x
        - 0.00232;
}

// Blender 4 / Troy Sobotka AgX filmic display transform (returns linear RGB ready for sRGB target).
fn agx_tonemap(val_in: vec3f, punchy: bool) -> vec3f {
    let agx_mat = mat3x3f(
        vec3f(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3f(0.0784335999999992, 0.878468636469772, 0.0784336),
        vec3f(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
    );
    let agx_mat_inv = mat3x3f(
        vec3f(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
        vec3f(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
        vec3f(-0.0990297440797205, -0.0989611768448433, 1.15107367264116),
    );
    var val = agx_mat * max(val_in, vec3f(0.0));
    val = clamp(log2(max(val, vec3f(1e-10))), vec3f(-12.47393), vec3f(4.026069));
    val = (val - (-12.47393)) / (4.026069 - (-12.47393));
    val = agx_contrast_approx(val);
    val = clamp(agx_mat_inv * val, vec3f(0.0), vec3f(1.0));
    if punchy {
        let lum = dot(val, vec3f(0.2126, 0.7152, 0.0722));
        val = pow(val, vec3f(1.35));
        val = mix(vec3f(lum), val, 1.35);
    }
    return pow(clamp(val, vec3f(0.0), vec3f(1.0)), vec3f(2.2));
}

fn tonemap_filmic(c: vec3f) -> vec3f {
    let mode = i32(f.stage3.x + 0.5);
    if mode == 1 {
        return agx_tonemap(c, false);
    }
    if mode == 2 {
        return agx_tonemap(c, true);
    }
    return pow(max(vec3f(0.0), aces(c) - 0.00042), vec3f(1.04));
}


// Integrated sinusoidal slopes. Each octave fades before its projected wavelength
// becomes subpixel; paired crossed wave trains at tight 1.55x octave spacing ensure
// multiple non-parallel wave directions stay resolved at every distance (zero corduroy stripes).
fn wave_slope(p: vec2f, footprint: vec2f, dir: vec2f, k: f32, phase: f32, amplitude: f32) -> vec2f {
    let max_fp = max(footprint.x, footprint.y);
    let bandwidth = mix(dot(abs(dir), footprint), max_fp * 0.65, 0.32) * k;
    return dir * (amplitude * cos(dot(p, dir) * k + phase) * (1.0 - smoothstep(0.55, 2.5, bandwidth)));
}

fn water_wave_normal(p_xz: vec2f, time: f32, dist: f32, wave_scale: f32, wave_strength: f32) -> vec3f {
    let p_raw = p_xz * wave_scale;
    let footprint = max(fwidth(p_raw), vec2f(dist * abs(wave_scale) * 0.00020));
    // Lightweight 2D domain warp breaks long-range periodicity into organic choppy ocean facets.
    let warp = vec2f(
        sin(p_raw.y * 0.13 + time * 0.34) + 0.40 * cos(p_raw.x * 0.09 - time * 0.21),
        cos(p_raw.x * 0.15 - time * 0.29) + 0.40 * sin(p_raw.y * 0.08 + time * 0.25),
    ) * 1.15;
    let p = p_raw + warp;
    var slope = vec2f(0.0);
    // 6 crossed golden-angle wave octaves (zero corduroy stripes, crisp glints).
    slope += wave_slope(p, footprint, vec2f( 0.866,  0.500), 0.15,  time * 0.62, 0.22);
    slope += wave_slope(p, footprint, vec2f(-0.615,  0.788), 0.28, -time * 0.88, 0.21);
    slope += wave_slope(p, footprint, vec2f( 0.454, -0.891), 0.50,  time * 1.24, 0.19);
    slope += wave_slope(p, footprint, vec2f(-0.927, -0.375), 0.92, -time * 1.76, 0.16);
    slope += wave_slope(p, footprint, vec2f( 0.743, -0.669), 1.68,  time * 2.45, 0.13);
    slope += wave_slope(p, footprint, vec2f(-0.309,  0.951), 3.10, -time * 3.40, 0.10);
    let calm = 1.0 / (1.0 + dist * 0.0014);
    return normalize(vec3f(-slope.x * wave_strength * calm, 1.0, -slope.y * wave_strength * calm));
}

fn pano_sample_at(az: f32, elevation: f32) -> vec3f {
    let uv = vec2f(fract(az / 6.2831853 + 0.5), 0.5 - asin(clamp(elevation, -0.999, 0.999)) / 3.14159265);
    return textureSampleLevel(panorama, sky_sampler, uv, 0.0).rgb;
}

fn celestial_enabled() -> bool {
    return f.celestial_col_str.w > 0.001 && any(f.celestial_col_str.rgb > vec3f(0.0));
}

fn sky_daylight() -> f32 {
    let peak = max(f.horizon.rgb, f.zenith.rgb);
    return smoothstep(0.03, 0.09, max(peak.r, max(peak.g, peak.b)));
}

fn panorama_exposure(pano: vec3f, y: f32) -> vec3f {
    let tint = mix(f.horizon.rgb, f.zenith.rgb, smoothstep(0.0, 0.72, abs(y)));
    let luminance = dot(pano, vec3f(0.2126, 0.7152, 0.0722));
    // Preserve cloud contrast for both raw and pre-scaled nocturnal panoramas without crushing to black.
    let norm_chroma = clamp(pano / max(luminance, 0.004), vec3f(0.30), vec3f(1.75));
    let cloud_mod = mix(vec3f(0.60), norm_chroma, smoothstep(0.0005, 0.006, luminance));
    let cloud_detail = 0.48 + 0.88 * (luminance / (0.015 + luminance));
    let night = tint * cloud_mod * cloud_detail;
    return mix(night, pano, sky_daylight());
}

fn celestial_disc(d: vec3f, background: vec3f, time: f32) -> vec3f {
    let axis = f.celestial_dir_rad.xyz;
    let rad = f.celestial_dir_rad.w;
    let light = f.celestial_col_str.rgb * f.celestial_col_str.w;
    var sky = background;

    // Wide twilight horizon bloom centered directly beneath the eclipsed disc.
    let az_cos = dot(normalize(d.xz + vec2f(1e-6)), normalize(axis.xz + vec2f(1e-6)));
    let az_spread = exp(-max(0.0, 1.0 - az_cos) * 5.8);
    let low_band = exp(-pow(max(d.y + 0.015, 0.0) / 0.14, 1.55));
    let upper_veil = exp(-max(0.0, 1.0 - az_cos) * 1.9) * exp(-pow(max(d.y - 0.05, 0.0) / 0.34, 1.3));
    let dusk_tint = mix(vec3f(0.36, 0.10, 0.42), light, 0.55);
    sky += light * az_spread * low_band * 0.26 + dusk_tint * upper_veil * 0.055;

    // Fast single-hash wispy dusk cloud bands catching subtle eclipse scatter.
    if d.y > 0.025 && d.y < 0.64 {
        let inv_h = 1.0 / (d.y + 0.24);
        let cp = vec2f(d.x * inv_h * 1.4 + time * 0.004, d.z * inv_h * 1.4);
        let c0 = noise2d_grad_xy(cp * vec2f(1.9, 0.90)).x;
        let c1 = 0.5 + 0.5 * sin(cp.x * 5.2 + cp.y * 2.4 + c0 * 3.1);
        let wisp = smoothstep(0.48, 0.84, c0 * 0.72 + c1 * 0.28) * smoothstep(0.025, 0.16, d.y) * (1.0 - smoothstep(0.34, 0.64, d.y));
        let cloud_edge = wisp * (0.35 + 0.65 * az_spread);
        sky = mix(sky, sky * 0.72 + dusk_tint * (0.040 + 0.070 * az_spread), cloud_edge * 0.42);
    }

    let angle = atan2(length(cross(d, axis)), dot(d, axis));
    let r = angle / rad;
    if r > 10.0 { return sky; }
    let up = select(vec3f(0, 1, 0), vec3f(0, 0, 1), abs(axis.y) > 0.99);
    let right = normalize(cross(axis, up));
    let xy = vec2f(dot(d, right), dot(d, cross(right, axis))) / sin(rad);
    let limb = smoothstep(-0.78, 0.92, dot(xy, vec2f(0.68, -0.73)));
    let opposite_limb = smoothstep(-0.20, 0.96, dot(xy, vec2f(-0.72, 0.69)));
    let corona = exp(-max(0.0, r - 1.0) * 1.85) + 0.22 * exp(-max(0.0, r - 1.0) * 0.58);
    sky += light * corona * (0.10 + 0.24 * limb);
    let edge = smoothstep(0.93, 0.975, r);
    if r < 0.975 {
        let normal = vec3f(xy, sqrt(max(0.0, 1.0 - dot(xy, xy))));
        let maria = fbm(normal * 6.5) + 0.22 * noise(normal * 31.0);
        let core_glow = (f.zenith.rgb * 0.45 + light * 0.012) * (0.14 + 0.30 * maria)
            + light * 0.045 * smoothstep(0.45, 0.95, r) * limb;
        sky = mix(core_glow, sky, edge);
    }
    // Crisp incandescent lower-right solar crescent + delicate violet-magenta opposite limb.
    let rim_w = mix(0.026, 0.072, limb);
    let rim = exp(-pow((r - 0.985) / rim_w, 2.0));
    let inner_crescent = exp(-pow((r - 0.96) / 0.042, 2.0)) * pow(limb, 1.6);
    let cool_rim = vec3f(0.72, 0.28, 0.95) * (0.35 + 0.65 * opposite_limb) * max(light.r, max(light.g, light.b));
    let warm_rim = light * vec3f(1.25, 0.85, 0.42) + vec3f(0.35, 0.14, 0.02) * light.r;
    let tint = mix(cool_rim, warm_rim, limb);
    let shimmer = 1.0 + 0.02 * sin(time * 1.4);
    return sky + (tint * rim * mix(0.36, 3.6, limb) + warm_rim * inner_crescent * 1.45) * shimmer;
}

fn sky_background(d: vec3f) -> vec3f {
    let az = atan2(d.x, -d.z);
    if f.zenith.w > 1.5 {
        let crop = clamp(f.landscape.y, 0.0, 0.78);
        let y = select(d.y, max(d.y, 0.0), f.landscape.x > 0.0 || crop > 0.0);
        let elevation = crop + y * (1.0 - sign(y) * crop);
        var pano = pano_sample_at(az, elevation);
        if f.landscape.x > 0.0 {
            // Smooth atmospheric veil replaces any residual low-angle horizon clutter with clean upper sky + horizon mist.
            let upper = pano_sample_at(az, max(crop + 0.24 * (1.0 - crop), 0.58));
            let clean_low = mix(f.horizon.rgb * 1.10, upper, 0.48);
            let low_band = f.landscape.x * (1.0 - smoothstep(0.01, 0.20, max(d.y, 0.0)));
            pano = mix(pano, max(pano * 0.55 + clean_low * 0.45, clean_low * 0.92), low_band * 0.75);
        } else if crop > 0.0 {
            // Soft atmospheric aerial-perspective veil along the low horizon band plus smooth canyon fade
            // below d.y = 0 (without clamping/smearing sharp horizon landmarks vertically).
            let low_mist = (1.0 - smoothstep(0.0, 0.12, max(d.y, 0.0))) * smoothstep(-0.04, 0.03, d.y);
            let upper_tint = pano_sample_at(az, clamp(crop + 0.18, 0.20, 0.75));
            let horizon_veil = mix(f.horizon.rgb * 1.15, upper_tint * 0.62, 0.42);
            pano = mix(pano, horizon_veil, low_mist * 0.44);
            if d.y < 0.02 {
                let below = smoothstep(0.02, -0.055, d.y);
                let valley_haze = mix(
                    horizon_veil * 0.85,
                    f.zenith.rgb * 0.38 + f.horizon.rgb * 0.30,
                    smoothstep(0.0, -0.14, d.y),
                );
                pano = mix(pano, valley_haze, below * 0.96);
            }
        }
        return panorama_exposure(pano, d.y);
    }
    var sky = mix(f.horizon.rgb, f.zenith.rgb, smoothstep(0., 0.72, abs(d.y)));
    if f.zenith.w > 0.5 {
        let phase = fract(az / 1.57079633 + 0.5);
        let v = clamp(0.52 - asin(clamp(d.y, -1., 1.)) * 1.003737, 0.015, 0.985);
        let uv = vec2f(phase * 0.88, mix(v, 1.124 - v, smoothstep(0.562, 0.608, v)));
        let a = textureSampleLevel(panorama, sky_sampler, uv, 0.0).rgb;
        let b = textureSampleLevel(panorama, sky_sampler, uv + vec2f(0.88, 0.), 0.0).rgb;
        sky = panorama_exposure(mix(b, a, smoothstep(0., 0.12, phase)), d.y);
    }
    return sky + f.sun.rgb * pow(max(dot(d, f.sun_dir.xyz), 0.), 700.);
}

// Height and azimuth slope from 5 multifractal ridged octaves for sharp craggy alpine silhouettes.
// The circle and its tangent are continuous through the azimuth wrap.
fn ridge_profile(circle: vec2f, tangent: vec2f, layer: f32) -> vec2f {
    var frequency = 2.8 + layer * 1.3;
    var p = circle * frequency + vec2f(5.3, 1.9) * layer;
    var profile = vec2f(0.0);
    var amp = 0.51;
    var weight = 1.0;
    let octaves = select(4, 5, layer < 0.5);
    for (var j = 0; j < octaves; j++) {
        let cell = bitcast<vec2u>(vec2i(floor(p)));
        let seed = cell.x * 1597334677u + cell.y * 3812015801u;
        var h = seed + vec4u(0u, 1597334677u, 3812015801u, 1114383182u);
        h = (h ^ (h >> vec4u(16u))) * 2246822519u;
        let corners = vec4f(h ^ (h >> vec4u(13u))) / 4294967295.0;
        let t = fract(p);
        let u = t*t*(3.0 - 2.0*t);
        let rows = mix(corners.xz, corners.yw, u.x);
        let value = 2.0 * mix(rows.x, rows.y, u.y) - 1.0;
        let diff = vec2f(mix(corners.y - corners.x, corners.w - corners.z, u.y), rows.y - rows.x);
        let slope = dot(diff * 6.0 * t * (1.0 - t), tangent) * frequency;
        let ridge = 1.0 - abs(value);
        let sharp = ridge * ridge * weight;
        profile += amp * vec2f(sharp, -4.0 * ridge * weight * sign(value) * slope);
        weight = clamp(0.40 + 0.78 * ridge, 0.30, 1.0);
        p = 2.14 * p + vec2f(8.3, 2.9);
        frequency *= 2.14;
        amp *= 0.49;
    }
    return profile;
}

// Fast 2D value noise + analytic XY gradient from a single 4-corner hash.
fn noise2d_grad_xy(p: vec2f) -> vec3f {
    let cell = bitcast<vec2u>(vec2i(floor(p)));
    let seed = cell.x * 1597334677u + cell.y * 3812015801u;
    var h = seed + vec4u(0u, 1597334677u, 3812015801u, 1114383182u);
    h = (h ^ (h >> vec4u(16u))) * 2246822519u;
    let c = vec4f(h ^ (h >> vec4u(13u))) / 4294967295.0;
    let t = fract(p);
    let u = t * t * (3.0 - 2.0 * t);
    let du = 6.0 * t * (1.0 - t);
    let rows = mix(c.xz, c.yw, u.x);
    let val = mix(rows.x, rows.y, u.y);
    let dx = mix(c.y - c.x, c.w - c.z, u.y) * du.x;
    let dy = (rows.y - rows.x) * du.y;
    return vec3f(val, dx, dy);
}

// Crisp angular 3-octave alpine ridge/gully relief (value, d/dx, d/dy) oriented downslope
// so peaks exhibit sharp granite facets, erosion ribs, and snow gullies (never horizontal pancakes).
fn alpine_crag_relief(p: vec2f) -> vec3f {
    let n0 = noise2d_grad_xy(p);
    let v0 = 2.0 * n0.x - 1.0;
    let r0 = 1.0 - abs(v0);
    let s0 = -sign(v0);

    let p1 = vec2f(p.x * 2.05 + p.y * 0.55 + 4.7, -p.x * 0.45 + p.y * 1.95 + 9.2);
    let n1 = noise2d_grad_xy(p1);
    let v1 = 2.0 * n1.x - 1.0;
    let r1 = 1.0 - abs(v1);
    let s1 = -sign(v1);

    let p2 = vec2f(p.x * 4.20 - p.y * 0.90 + 13.1, p.x * 0.85 + p.y * 3.85 + 2.4);
    let n2 = noise2d_grad_xy(p2);
    let v2 = 2.0 * n2.x - 1.0;
    let r2 = 1.0 - abs(v2);

    let val = 0.54 * r0 + 0.30 * r1 + 0.16 * r2;
    let dx = 0.54 * (s0 * n0.y * 2.0) + 0.30 * (s1 * (n1.y * 2.05 - n1.z * 0.45) * 2.0);
    let dy = 0.54 * (s0 * n0.z * 2.0) + 0.30 * (s1 * (n1.y * 0.55 + n1.z * 1.95) * 2.0);
    return vec3f(val, dx, dy);
}

// RGB is linear radiance, alpha is the independent thermal signal.
// Screen derivatives resolve the visible silhouettes. The cube bake has its own angular footprint.
fn sky_color(d: vec3f, screen_filter: bool, cloud: f32) -> vec4f {
    var background = sky_background(d);
    if screen_filter && f.weather.y < 0.025 && max(f.zenith.r, max(f.zenith.g, f.zenith.b)) < 0.03 && d.y > 0.20 {
        // Sparse direction-space stars; overcast weather and bright panorama clouds attenuate them.
        let cell = d * 310.0;
        let k = bitcast<vec3u>(vec3i(floor(cell)));
        var hash = k.x * 1597334677u ^ k.y * 3812015801u ^ k.z * 2798796415u;
        hash = (hash ^ (hash >> 16u)) * 2246822519u;
        let seed = f32(hash ^ (hash >> 13u)) / 4294967295.0;
        let center = length(fract(cell) - 0.5);
        let star = smoothstep(0.94, 0.99, seed) * (1.0 - smoothstep(0.08, 0.42, center));
        let clear = (1.0 - smoothstep(0.01, 0.08, max(background.r, max(background.g, background.b))))
            * (1.0 - smoothstep(0.0, 0.025, f.weather.y));
        background += vec3f(0.32, 0.38, 0.52) * star * clear * smoothstep(0.20, 0.45, d.y);
    }
    let time = select(0.0, f.eye.w, screen_filter);
    if celestial_enabled() {
        background = celestial_disc(d, background, time);
    }
    if cloud > 0. {
        let rim = 4. * cloud * (1. - cloud) * pow(max(dot(d, f.sun_dir.xyz), 0.), 6.);
        let lit = f.media_ambient.rgb * (1. - 0.42 * cloud) + f.sun.rgb * (0.12 + 0.38 * rim) * max(f.sun_dir.y, 0.);
        background = mix(background, lit, cloud * clamp(f.cloud.x, 0., 1.) * smoothstep(0.03, 0.17, d.y));
    }
    let humidity = pow(1.0 - abs(d.y), 4.0);
    var sky = vec4f(background, mix(0.016, 0.056, humidity));
    if f.landscape.x <= 0.0 || d.y > 0.28 {
        return sky;
    }
    let az = atan2(d.x, -d.z);
    // Sample strictly above low-angle panorama trees/buildings so atmospheric mountain haze NEVER bleeds clutter.
    let upper_sky = select(
        mix(f.horizon.rgb, f.zenith.rgb, 0.25),
        panorama_exposure(pano_sample_at(az, max(clamp(f.landscape.y, 0.0, 0.78) + 0.26 * (1.0 - clamp(f.landscape.y, 0.0, 0.78)), 0.60)), 0.60),
        f.zenith.w > 1.5,
    );
    var haze = mix(f.horizon.rgb, upper_sky, 0.42);
    var ridge_light = vec3f(0.0);
    if celestial_enabled() {
        let bearing = dot(normalize(d.xz + vec2f(1e-6)), normalize(f.celestial_dir_rad.xz + vec2f(1e-6)));
        ridge_light = f.celestial_col_str.rgb * f.celestial_col_str.w * exp(-32.0 * (1.0 - bearing));
        let band = 1.0 - smoothstep(0.01, 0.085, abs(d.y - 0.015));
        let mist = fbm(d * vec3f(16.0, 48.0, 16.0) + vec3f(time * 0.035, 0.0, 0.0));
        haze += band * (0.20 + 0.80 * mist) * (f.horizon.rgb * 0.25 + ridge_light * 0.06);
    }
    let water = vec4f(mix(haze * vec3f(0.55, 0.62, 0.68),
                          upper_sky * vec3f(0.32, 0.44, 0.56), smoothstep(0., 0.45, -d.y)), 0.072);
    if d.y < -0.06 {
        return mix(sky, water, f.landscape.x);
    }
    let circle = d.xz / max(length(d.xz), 0.0001);
    let tangent = vec2f(-circle.y, circle.x);
    let heights = array<vec2f, 3>(vec2f(0.014, 0.165), vec2f(0.003, 0.102), vec2f(-0.006, 0.052));
    let original = sky;
    let az_coord = atan2(circle.x, -circle.y);
    let sun_dir = normalize(f.sun_dir.xyz);
    let day = sky_daylight();
    let sun_lit_color = f.sun.rgb * mix(0.11, 0.28, day);
    let shadow_amb = mix(f.horizon.rgb, max(f.zenith.rgb, f.horizon.rgb * vec3f(0.45, 0.56, 0.88)), 0.58);
    // Carve an iconic V-shaped fjord valley directly beneath the celestial disc so peaks soar on both flanks.
    var valley_scale = 1.0;
    var valley_side = 0.0;
    var celestial_dir = sun_dir;
    if celestial_enabled() {
        let cel_xz = normalize(f.celestial_dir_rad.xz + vec2f(1e-6));
        let cel_cos = dot(circle, cel_xz);
        let notch = exp(-max(0.0, 1.0 - cel_cos) * 14.0);
        let flanks = exp(-pow(max(0.0, 1.0 - cel_cos) - 0.16, 2.0) / 0.045);
        valley_scale = mix(1.0 + 0.38 * flanks, 0.26, notch);
        valley_side = clamp(dot(tangent, cel_xz), -1.0, 1.0);
        celestial_dir = normalize(f.celestial_dir_rad.xyz);
    }
    for (var j = 0; j < 3; j++) {
        let range = heights[j];
        let layer = f32(j);
        let layer_valley = mix(valley_scale, 1.0, layer * 0.22);
        if d.y > range.x + range.y * layer_valley * 1.25 + 0.015 {
            continue;
        }
        let profile = range.y * layer_valley * ridge_profile(circle, tangent, layer);
        let h = range.x + profile.x;
        let offset = d.y - h;
        var width = 0.004;
        if screen_filter {
            width = max(fwidth(offset) * 0.55, 0.00005);
        }
        let mask = 1.0 - smoothstep(-width, width, offset);
        if mask > 0.0 {
            let depth_below_crest = max(h - d.y, 0.0);
            // Smooth diagonal downslope coordinates produce organic jagged granite ribs & snow gullies (never vertical stripes).
            let smooth_dir = clamp(profile.y * 1.4, -1.1, 1.1);
            let slope_flow = az_coord * (14.0 + layer * 5.0) + depth_below_crest * smooth_dir * 20.0 + layer * 4.1;
            let cp = vec2f(slope_flow, depth_below_crest * (44.0 + layer * 14.0) + layer * 2.7);
            let crag_g = alpine_crag_relief(cp);
            let crag = crag_g.x;
            let ridge_slope = clamp(profile.y * 2.2, -2.4, 2.4);
            let eff_sx = ridge_slope * 0.72 + clamp(crag_g.y, -1.5, 1.5) * 0.32;
            let eff_sy = clamp(crag_g.z, -1.2, 1.2) * 0.16;
            let face = normalize(vec3f(-circle.x - eff_sx * tangent.x, 0.48 + eff_sy, -circle.y - eff_sx * tangent.y));
            let ndl = max(dot(face, sun_dir), 0.0);
            let wrap_ndl = clamp((dot(face, sun_dir) + 0.16) / 1.16, 0.0, 1.0);

            // Stark dark volcanic/granite cliff shadow vs angular faceted faces.
            let rock_tone = mix(vec3f(0.024, 0.026, 0.038), vec3f(0.112, 0.118, 0.138), smoothstep(0.26, 0.84, crag));
            let direct_rock = rock_tone * (shadow_amb * (0.44 + 0.44 * wrap_ndl) + sun_lit_color * ndl * 1.55);

            // Diagonal snow couloirs clinging to steep gullies & high upper crests (restrained at night).
            let snow_line = (0.058 - 0.012 * layer) * layer_valley;
            let gully_snow = smoothstep(0.48, 0.86, crag) * 0.032;
            let snow_elev = smoothstep(snow_line, snow_line + 0.048, d.y + gully_snow - depth_below_crest * 0.30);
            let couloir = smoothstep(0.38, 0.82, crag) * (0.36 + 0.64 * smoothstep(0.05, 0.60, ndl + 0.22 * crag));
            let snow_mask = snow_elev * couloir * select(0.50, 1.0, j <= 1) * mix(0.42, 0.86, day);
            let snow_col = mix(
                shadow_amb * vec3f(0.68, 0.72, 0.94),
                sun_lit_color * vec3f(1.06, 1.03, 0.98) + shadow_amb * 0.42,
                clamp(ndl * 1.25, 0.0, 1.0),
            );
            var rock = mix(direct_rock, snow_col, clamp(snow_mask, 0.0, 0.82));
            if celestial_enabled() {
                // Dramatic warm-crimson/amber rim grazing the valley-facing inner alpine walls.
                let cel_ndl = max(dot(face, celestial_dir), 0.0);
                let crest_rim = exp(-115.0 * depth_below_crest);
                let flank_rim = smoothstep(-0.1, 0.75, eff_sx * valley_side) * exp(-28.0 * depth_below_crest);
                let rim_energy = f.celestial_col_str.rgb * f.celestial_col_str.w;
                rock += rim_energy * (crest_rim * (0.035 + 0.10 * snow_mask) + flank_rim * 0.042 + cel_ndl * 0.018 * (0.35 + 0.65 * snow_mask));
                rock += ridge_light * crest_rim * (0.045 + 0.11 * snow_mask);
            }

            // Keep upper jagged granite peaks crisp; concentrate misty fjord haze near the waterline.
            let base_mist = 1.0 - smoothstep(-0.004, 0.036 + 0.016 * (2.0 - layer), d.y);
            let mist = clamp((0.18 - 0.06 * layer) * mix(0.55, 1.0, day) + base_mist * (0.34 + 0.10 * (2.0 - layer)), 0.0, 0.78);

            let crag_th = (crag - 0.5) * 0.018 + clamp(-ridge_slope * 0.35, -0.5, 0.5) * 0.014 - snow_mask * 0.022;
            let thermal_band = clamp(0.088 + 0.014 * layer + crag_th, 0.050, 0.145);
            sky = mix(sky, vec4f(mix(rock, haze, mist), thermal_band), mask);
        }
    }
    let shore_height = (d.y + 0.002) / 0.026;
    let veil = exp(-shore_height * shore_height);
    sky = vec4f(mix(sky.rgb, haze, 0.56 * veil), sky.a);
    sky = mix(sky, water, 1.0 - smoothstep(-0.055, -0.006, d.y));
    return mix(original, sky, f.landscape.x);
}

// Hardware depth is perspective-compressed near the far plane. Resolve it before classifying sky.
fn linear_view_depth(d: f32) -> f32 {
    let near = f.viewport.z;
    let far = f.viewport.w;
    return near * far / (near + (1. - d) * (far - near));
}

fn media_sky_depth(z: f32) -> bool {
    return z >= 0.9985 * f.viewport.w;
}

fn ground_uv(world: vec3f) -> vec2f {
    return clamp((world.xz - f.ground_field.xy) * f.ground_field.zw, vec2f(0.), vec2f(1.));
}

fn media_phase(c: f32) -> f32 {
    let g = clamp(f.phase.xy, vec2f(-0.98), vec2f(0.98));
    let hg = (1.-g*g) / (12.5663706 * pow(1.+g*g-2.*g*clamp(c, -1., 1.), vec2f(1.5)));
    return mix(hg.y, hg.x, f.phase.z);
}

fn height_segment(eye: f32, slope: f32, a: f32, b: f32, ramp: f32, rising: bool) -> f32 {
    let len = b - a;
    let x = slope * len;
    let lo = exp(-max(eye + slope * a, 0.));
    let hi = exp(-max(eye + slope * b, 0.));
    var mean = lo * (1. - x * 0.5 + x*x / 6.);
    if abs(x) >= 0.02 { mean = (lo - hi) / x; }
    if rising {
        var moment = lo * (0.5 - x / 3. + x*x / 8.);
        if abs(x) >= 0.02 { moment = (mean - hi) / x; }
        return len * (len / max(ramp, 1e-6)) * moment;
    }
    return len * mean;
}

fn media_optical_depth(distance: f32, eye_height: f32, hit_height: f32) -> vec3f {
    if f.misc.x == 2. || f.optics.x >= 1.5 { return vec3f(0.); }
    let d = max(distance, 0.);
    let haze = max(f.haze.rgb, vec3f(0.)) * d;
    if f.mist.x <= 0. { return haze; }
    let scale = max(f.mist.y, 0.01);
    let eye = max(eye_height, 0.) / scale;
    let slope = (max(hit_height, 0.) / scale - eye) / max(d, 1e-6);
    let start = clamp(f.mist.z, 0., d);
    let ramp = max(f.mist.w, 0.);
    let end = min(start + ramp, d);
    return haze + f.mist.x * (height_segment(eye, slope, start, end, ramp, true)
        + height_segment(eye, slope, end, d, ramp, false));
}

fn media_extinction(distance: f32, height: f32) -> vec3f {
    if f.misc.x == 2. || f.optics.x >= 1.5 { return vec3f(0.); }
    let haze = max(f.haze.rgb, vec3f(0.));
    if f.mist.x <= 0. { return haze; }
    let d = max(distance, 0.);
    let ramp = select(step(f.mist.z, d), clamp((d - f.mist.z) / f.mist.w, 0., 1.), f.mist.w > 1e-6);
    let mist = f.mist.x * ramp * exp(-max(height, 0.) / max(f.mist.y, 0.01));
    return haze + vec3f(mist);
}

fn media_transmittance(world: vec3f, dist: f32, ground_height: f32) -> vec3f {
    let ground = select(f.horizon.w, ground_height, f.ground_field.z > 0.);
    return exp(-media_optical_depth(dist, f.eye.y - f.ground_tint.w, world.y - ground));
}
