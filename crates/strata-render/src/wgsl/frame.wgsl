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
    landscape: vec4f, // ridge opacity, HDR panorama horizon crop, reserved, reserved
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
// becomes subpixel; the long swells remain resolved much farther than the chop.
fn wave_slope(p: vec2f, footprint: vec2f, dir: vec2f, k: f32, phase: f32, amplitude: f32) -> vec2f {
    let bandwidth = dot(abs(dir), footprint) * k;
    return dir * (amplitude * cos(dot(p, dir) * k + phase) * (1.0 - smoothstep(0.65, 2.8, bandwidth)));
}

fn water_wave_normal(p_xz: vec2f, time: f32, dist: f32, wave_scale: f32, wave_strength: f32) -> vec3f {
    let p = p_xz * wave_scale;
    let footprint = max(fwidth(p), vec2f(dist * abs(wave_scale) * 0.00015));
    let drift = sin(dot(p, vec2f(0.032, 0.019)) + time * 0.26);
    var slope = wave_slope(p, footprint, vec2f(0.91, 0.415), 0.095, time * 0.54, 0.24);
    slope += wave_slope(p, footprint, vec2f(-0.38, 0.925), 0.73, -time * 1.28, 0.18);
    slope += wave_slope(p, footprint, vec2f(0.74, -0.673), 2.75, time * 2.0 + drift, 0.14);
    slope += wave_slope(p, footprint, vec2f(0.24, 0.971), 7.6, -time * 3.4 + drift, 0.095);
    slope += wave_slope(p, footprint, vec2f(0.83, 0.558), 18.0, time * 5.6, 0.06);
    return normalize(vec3f(-slope.x * wave_strength, 1.0, -slope.y * wave_strength));
}

fn sky_background(d: vec3f) -> vec3f {
    let az = atan2(d.x, -d.z);
    if f.zenith.w > 1.5 {
        let y = mix(d.y, max(d.y, 0.0), f.landscape.x);
        let elevation = f.landscape.y + y * (1.0 - sign(y) * f.landscape.y);
        let uv = vec2f(fract(az / 6.2831853 + 0.5), 0.5 - asin(elevation) / 3.14159265);
        return textureSampleLevel(panorama, sky_sampler, uv, 0.0).rgb;
    }
    var sky = mix(f.horizon.rgb, f.zenith.rgb, smoothstep(0., 0.72, abs(d.y)));
    if f.zenith.w > 0.5 {
        let phase = fract(az / 1.57079633 + 0.5);
        let v = clamp(0.52 - asin(clamp(d.y, -1., 1.)) * 1.003737, 0.015, 0.985);
        let uv = vec2f(phase * 0.88, mix(v, 1.124 - v, smoothstep(0.562, 0.608, v)));
        let a = textureSampleLevel(panorama, sky_sampler, uv, 0.0).rgb;
        let b = textureSampleLevel(panorama, sky_sampler, uv + vec2f(0.88, 0.), 0.0).rgb;
        sky = mix(b, a, smoothstep(0., 0.12, phase));
    }
    return sky + f.sun.rgb * pow(max(dot(d, f.sun_dir.xyz), 0.), 700.);
}

// Height and azimuth slope from the same four lattice samples per octave.
// The circle and its tangent are continuous through the azimuth wrap.
fn ridge_profile(circle: vec2f, tangent: vec2f, layer: f32) -> vec2f {
    var frequency = 2.4 + layer;
    var p = circle * frequency + vec2f(5.3, 1.9) * layer;
    var profile = vec2f(0.0);
    var amp = 0.55;
    for (var j = 0; j < 4; j++) {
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
        profile += amp * vec2f(ridge*ridge, -4.0 * ridge * sign(value) * slope);
        p = 2.17 * p + vec2f(8.3, 2.9);
        frequency *= 2.17;
        amp *= 0.48;
    }
    return profile;
}

// RGB is linear radiance, alpha is the independent thermal signal.
// Screen derivatives resolve the visible silhouettes. The cube bake has its own angular footprint.
fn sky_color(d: vec3f, screen_filter: bool) -> vec4f {
    let background = sky_background(d);
    let humidity = pow(1.0 - abs(d.y), 6.0);
    var sky = vec4f(background, mix(0.025, 0.095, humidity));
    if f.landscape.x <= 0.0 || d.y > 0.19 {
        return sky;
    }
    let haze = mix(background, f.horizon.rgb, 0.50);
    let water = vec4f(mix(haze * vec3f(0.42, 0.52, 0.60),
                          background * vec3f(0.36, 0.47, 0.59), smoothstep(0., 0.5, -d.y)), 0.085);
    if d.y < -0.06 {
        return mix(sky, water, f.landscape.x);
    }
    let circle = d.xz / max(length(d.xz), 0.0001);
    let tangent = vec2f(-circle.y, circle.x);
    let heights = array<vec2f, 3>(vec2f(0.024, 0.155), vec2f(0.010, 0.092), vec2f(-0.006, 0.049));
    let original = sky;
    for (var j = 0; j < 3; j++) {
        let range = heights[j];
        let layer = f32(j);
        if d.y > range.x + range.y + 0.008 {
            continue;
        }
        let profile = range.y * ridge_profile(circle, tangent, layer);
        let h = range.x + profile.x;
        let offset = d.y - h;
        var width = 0.005;
        if screen_filter {
            width = max(fwidth(offset) * 0.52, 0.00005);
        }
        let mask = 1.0 - smoothstep(-width, width, offset);
        if mask > 0.0 {
            let slope = profile.y;
            let face = normalize(vec3f(-circle.x - slope*tangent.x, 0.65, -circle.y - slope*tangent.y));
            let light = max(dot(face, f.sun_dir.xyz), 0.0);
            let reflectance = vec3f(0.10, 0.15, 0.20) + vec3f(0.25, 0.21, 0.16) * light;
            var rock = f.horizon.rgb * reflectance;
            if j == 0 {
                let frost = smoothstep(0.082, 0.145, d.y) * (0.3 + 0.7 * light);
                rock = mix(rock, haze * 1.13, frost);
            }
            let mist = 0.72 - 0.27 * layer;
            let brightness = clamp(-slope, -1.0, 1.0) * 0.006 + 0.004 * face.y;
            sky = mix(sky, vec4f(mix(rock, haze, mist), 0.12 + 0.03 * layer + brightness), mask);
        }
    }
    let shore_height = (d.y - 0.004) / 0.020;
    let veil = exp(-shore_height * shore_height);
    sky = vec4f(mix(sky.rgb, haze, 0.28 * veil), sky.a);
    sky = mix(sky, water, 1.0 - smoothstep(-0.060, -0.005, d.y));
    return mix(original, sky, f.landscape.x);
}
