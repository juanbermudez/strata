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

fn sky_color(d: vec3f) -> vec3f {
    // True linear 32-bit Radiance HDR equirectangular panorama (360 x 180).
    if f.zenith.w > 1.5 {
        let u = fract(atan2(d.x, -d.z) / 6.283185307 + 0.5);
        let v = clamp(0.5 - asin(clamp(d.y, -1.0, 1.0)) / 3.141592654, 0.001, 0.999);
        return max(textureSampleLevel(panorama, sky_sampler, vec2f(u, v), 0.0).rgb, vec3f(0.0));
    }
    // Legacy SDR backdrop or procedural sky gradient.
    let phase = fract(atan2(d.x, -d.z)/1.57079633+0.5);
    let v = clamp(0.52-asin(clamp(d.y, -1., 1.))*1.003737, 0.015, 0.985);
    let water = smoothstep(0.562, 0.608, v);
    let warp = water*0.0009*sin(v*210.-f.eye.w*0.52+phase*18.);
    let water_v = mix(v, clamp(1.124-v, 0.015, 0.985), water);
    let uv = vec2f(phase*0.88+warp, water_v+warp*0.3);
    let a = textureSampleLevel(panorama, sky_sampler, uv, 0.0).rgb;
    let b = textureSampleLevel(panorama, sky_sampler, uv+vec2f(0.88, 0.0), 0.0).rgb;
    let gradient = mix(f.horizon.rgb, f.zenith.rgb, smoothstep(0., 0.72, abs(d.y)));
    let sky = select(gradient, mix(b, a, smoothstep(0., 0.12, phase)), f.zenith.w>0.5);
    return sky*mix(1., 0.77+warp*45., water)+f.sun.rgb*pow(max(dot(d, f.sun_dir.xyz), 0.), 700.);
}
