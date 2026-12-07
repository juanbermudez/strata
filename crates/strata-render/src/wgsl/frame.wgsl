struct Frame {
    vp: mat4x4f,
    inv_vp: mat4x4f,
    shadow: mat4x4f,
    view: mat4x4f,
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

fn sky_color(d: vec3f) -> vec3f {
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
