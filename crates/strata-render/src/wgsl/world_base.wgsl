struct Pose {
    r0: vec4f,
    r1: vec4f,
    r2: vec4f,
    m0: vec4f,
    m1: vec4f
}

struct Light {
    pr: vec4f,
    ci: vec4f,
    dc: vec4f
}

struct Scar {
    owner: u32,
    part: u32,
    heat: f32,
    age: f32,
    pr: vec4f,
    n: vec4f
}

struct Effect {
    origin: vec4f,
    axis: vec4f,
    color: vec4f,
    param: vec4f,
    core: vec4f
}

@group(2) @binding(0) var<storage, read> poses: array<Pose>;
@group(2) @binding(1) var<storage, read> lights: array<Light>;
@group(2) @binding(2) var<storage, read> scars: array<Scar>;

@group(3) @binding(0) var shadow_map: texture_depth_2d_array;
@group(3) @binding(1) var pcf: sampler_comparison;
@group(3) @binding(2) var planar: texture_2d<f32>;
@group(3) @binding(3) var clamp_sampler: sampler;
@group(3) @binding(4) var depths: texture_2d<f32>;
@group(3) @binding(5) var lattice: texture_3d<f32>;
@group(3) @binding(6) var detail_atlas: texture_2d_array<f32>;
@group(3) @binding(7) var ground_tex: texture_2d<f32>;
@group(3) @binding(8) var ao_contact: texture_2d<f32>;
@group(3) @binding(9) var spot_shadow: texture_depth_2d;
@group(1) @binding(7) var env: texture_cube<f32>;
@group(1) @binding(8) var lut: texture_2d<f32>;
@group(1) @binding(9) var<uniform> sh: array<vec4f, 9>;

struct Vertex {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) surface: vec4f
}

struct Vary {
    @invariant @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) local: vec3f,
    @location(2) n: vec3f,
    @location(3) t: vec4f,
    @location(4) uv: vec2f,
    @location(5) ao: f32,
    @location(6) @interpolate(flat) index: u32,
    @location(7) local_n: vec3f,
    @location(8) accent: f32,
    @location(9) weights: vec3f,
    @location(10) soil: vec4f
}

fn transform(p: Pose, v: vec3f) -> vec3f {
    let h = vec4f(v, 1);
    return vec3f(dot(p.r0, h), dot(p.r1, h), dot(p.r2, h));
}

@vertex fn mesh(v: Vertex, @builtin(instance_index) i: u32) -> Vary {
    return mesh_at(v, i, transform(poses[i], v.pos));
}

fn mesh_at(v: Vertex, i: u32, w: vec3f) -> Vary {
    let p = poses[i];
    let m = transpose(mat3x3f(p.r0.xyz, p.r1.xyz, p.r2.xyz));
    let adj = mat3x3f(cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1]));
    let s = sign(determinant(m));
    let n = normalize(adj*v.normal)*s;
    let t = m*v.tangent.xyz;
    return Vary(f.vp*vec4f(w, 1), w, v.pos, n, vec4f(normalize(t-n*dot(n, t)), v.tangent.w*s), v.uv, v.surface.x, i, v.normal, v.surface.y, v.surface.yzw, vec4f(0.));
}

@vertex fn shadow_vertex(v: Vertex, @builtin(instance_index) i: u32) -> @builtin(position) vec4f {
    let w = vec4f(transform(poses[i], v.pos), 1.0);
    let cascade = u32(f.shadow_splits.w + 0.5);
    if cascade == 3u { return f.spot_vp * w; }
    if cascade == 1u {
        return f.shadow1 * w;
    }
    if cascade == 2u {
        return f.shadow2 * w;
    }
    return f.shadow0 * w;
}

struct ShadowAlphaVary {
    @invariant @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
}

fn shadow_alpha_at(v: Vertex, w: vec4f) -> ShadowAlphaVary {
    let cascade = u32(f.shadow_splits.w + 0.5);
    var clip = f.shadow0 * w;
    if cascade == 1u {
        clip = f.shadow1 * w;
    } else if cascade == 2u {
        clip = f.shadow2 * w;
    } else if cascade == 3u {
        clip = f.spot_vp * w;
    }
    return ShadowAlphaVary(clip, v.uv);
}

struct Output {
    @location(0) color: vec4f,
    @location(1) aux: vec4f
}

// Small things that cross the screen write this as their reflection weight. They reflect nothing,
// and the blend with earlier frames must show them as they are now.
const FLEETING = -1.;

fn distance_z(world: vec3f) -> f32 {
    return -(f.view*vec4f(world, 1)).z;
}

fn output(c: vec3f, heat: f32, z: f32, a: f32) -> Output {
    return Output(vec4f(c, a), vec4f(heat, 0.0, z * 0.0, a));
}

fn output_ssr(c: vec3f, heat: f32, z: f32, ssr: f32, a: f32) -> Output {
    return Output(vec4f(c, a), vec4f(heat, ssr, z * 0.0, a));
}

fn lattice_noise(p: vec3f) -> f32 {
    let u = fract(p);
    let cell = vec3f(vec3u(vec3i(floor(p))) & vec3u(63u));
    return textureSampleLevel(lattice, clamp_sampler, (cell + u*u*(3.-2.*u) + 0.5)/65., 0.).r;
}

fn lattice_fbm(p: vec3f) -> f32 {
    return 0.55*lattice_noise(p)+0.28*lattice_noise(p*2.08+4.)+0.17*lattice_noise(p*4.23+11.);
}

fn shadow_cascade_matrix(layer: i32) -> mat4x4f {
    if layer == 1 {
        return f.shadow1;
    }
    if layer == 2 {
        return f.shadow2;
    }
    return f.shadow0;
}

// Precomputed 5-tap Vogel disk (radius * (cos, sin)) rotated per-pixel via a single (cos, sin) pair.
const VOGEL5: array<vec2f, 5> = array<vec2f, 5>(
    vec2f( 0.3162278,  0.0000000),
    vec2f(-0.4041566,  0.3700033),
    vec2f( 0.0618744, -0.7043945),
    vec2f( 0.5620046,  0.6200410),
    vec2f(-0.9277640, -0.1977456),
);

// Single-cascade 5-tap rotated Vogel-disk PCF. Returns vec2(visibility, inside_bounds).
fn sample_cascade_pcf(w: vec3f, n: vec3f, nl: f32, layer: i32, screen_pos: vec2f) -> vec2f {
    let layer_scale = select(select(1.0, 2.0, layer == 1), 4.2, layer == 2);
    let n_bias = mix(0.022, 0.004, clamp(nl, 0.0, 1.0)) * layer_scale;
    let q = shadow_cascade_matrix(layer) * vec4f(w + n * n_bias, 1.0);
    let p = q.xyz / max(q.w, 0.0001);
    let uv = p.xy * vec2f(0.5, -0.5) + 0.5;
    if any(uv < vec2f(0.002)) || any(uv > vec2f(0.998)) || p.z > 0.9995 || p.z < 0.0005 {
        return vec2f(1.0, 0.0);
    }
    let inv_dim = 1.0 / vec2f(textureDimensions(shadow_map));
    let filter_radius = select(select(1.65, 1.45, layer == 1), 1.25, layer == 2);
    let z_bias = max(0.00015, 0.00065 * (1.0 - nl)) * select(select(1.0, 1.45, layer == 1), 2.1, layer == 2);
    let rot = ign(screen_pos) * 6.2831853;
    let cs = cos(rot);
    let sn = sin(rot);
    let scale = filter_radius * inv_dim;
    var acc = 0.0;
    for (var j = 0; j < 5; j++) {
        let d = VOGEL5[j];
        let off = vec2f(d.x * cs - d.y * sn, d.x * sn + d.y * cs) * scale;
        acc += textureSampleCompareLevel(shadow_map, pcf, uv + off, layer, p.z - z_bias);
    }
    return vec2f(acc * 0.2, 1.0);
}

// Fast 1-tap CSM lookup for volumetric raymarching.
fn cloud_density(xz: vec2f) -> f32 {
    let uv = (xz - f.wind.xy * f.wind.w) / max(f.cloud.z, 1.);
    let p = vec3f(uv.x, 4.1, uv.y);
    let n = lattice_noise(p) * 0.68 + lattice_noise(p * 2.07 + 5.2) * 0.32;
    return smoothstep(0.82 - f.cloud.y * 0.75, 1.05 - f.cloud.y * 0.75, n);
}

fn cloud_shadow(world: vec3f) -> f32 {
    if f.cloud.x <= 0.001 || world.y >= f.cloud.w { return 1.; }
    let projected = world.xz + f.sun_dir.xz * ((f.cloud.w - world.y) / max(f.sun_dir.y, 0.03));
    return 1. - clamp(f.cloud.x, 0., 1.) * cloud_density(projected);
}

fn shadow_visibility_fast(w: vec3f, view_z: f32) -> f32 {
    return cloud_shadow(w) * cascade_fast(w, view_z);
}

fn cascade_fast(w: vec3f, view_z: f32) -> f32 {
    var layer = 2;
    if view_z < f.shadow_splits.x {
        layer = 0;
    } else if view_z < f.shadow_splits.y {
        layer = 1;
    } else if view_z > f.shadow_splits.z {
        return 1.0;
    }
    let q = shadow_cascade_matrix(layer) * vec4f(w, 1.0);
    let p = q.xyz / max(q.w, 0.0001);
    let uv = p.xy * vec2f(0.5, -0.5) + 0.5;
    if any(uv < vec2f(0.002)) || any(uv > vec2f(0.998)) || p.z > 0.9995 || p.z < 0.0005 {
        return 1.0;
    }
    return textureSampleCompareLevel(shadow_map, pcf, uv, layer, p.z - 0.0008);
}

// 3-Cascade Stabilized Shadow Map visibility with 15% smooth cascade transition blending.
fn visibility(w: vec3f, n: vec3f, nl: f32, view_z: f32, screen_pos: vec2f) -> f32 {
    if f.misc.x == 2.0 { return 1.; }
    return cloud_shadow(w) * cascade_visibility(w, n, nl, view_z, screen_pos);
}

fn cascade_visibility(w: vec3f, n: vec3f, nl: f32, view_z: f32, screen_pos: vec2f) -> f32 {
    let s0 = f.shadow_splits.x;
    let s1 = f.shadow_splits.y;
    let s2 = f.shadow_splits.z;
    if view_z > s2 {
        return 1.0;
    }
    if view_z < s0 {
        let c0 = sample_cascade_pcf(w, n, nl, 0, screen_pos);
        if c0.y < 0.5 {
            let c1 = sample_cascade_pcf(w, n, nl, 1, screen_pos);
            return select(sample_cascade_pcf(w, n, nl, 2, screen_pos).x, c1.x, c1.y > 0.5);
        }
        let blend_start = s0 * 0.85;
        if view_z > blend_start && s1 > s0 + 0.01 {
            let t = clamp((view_z - blend_start) / max(s0 - blend_start, 0.001), 0.0, 1.0);
            let c1 = sample_cascade_pcf(w, n, nl, 1, screen_pos);
            if c1.y > 0.5 {
                return mix(c0.x, c1.x, t);
            }
        }
        return c0.x;
    }
    if view_z < s1 {
        let c1 = sample_cascade_pcf(w, n, nl, 1, screen_pos);
        if c1.y < 0.5 {
            return sample_cascade_pcf(w, n, nl, 2, screen_pos).x;
        }
        let blend_start = s1 * 0.85;
        if view_z > blend_start && s2 > s1 + 0.01 {
            let t = clamp((view_z - blend_start) / max(s1 - blend_start, 0.001), 0.0, 1.0);
            let c2 = sample_cascade_pcf(w, n, nl, 2, screen_pos);
            if c2.y > 0.5 {
                return mix(c1.x, c2.x, t);
            }
        }
        return c1.x;
    }
    let c2 = sample_cascade_pcf(w, n, nl, 2, screen_pos);
    let far_fade = smoothstep(s2 * 0.90, s2, view_z);
    return mix(c2.x, 1.0, far_fade);
}

// Jimenez multi-bounce colored GTAO approximation: preserves chroma inside bright crevices.
fn gtao_multibounce(ao: f32, albedo: vec3f) -> vec3f {
    let a = 2.0404 * albedo - 0.3324;
    let b = -4.7951 * albedo + 0.6417;
    let c = 2.7552 * albedo + 0.6903;
    let x = clamp(ao, 0.0, 1.0);
    return max(vec3f(x), ((x * a + b) * x + c) * x);
}

// Sample bilateral-blurred half-res (gtao, contact_shadow).
fn sample_ao_contact(screen_pos: vec2f) -> vec2f {
    if f.misc.x != 0.0 || f.stage3.z <= 0.001 {
        return vec2f(1.0, 1.0);
    }
    let uv = clamp(screen_pos / max(f.viewport.xy, vec2f(1.0)), vec2f(0.001), vec2f(0.999));
    let raw = textureSampleLevel(ao_contact, clamp_sampler, uv, 0.0).rg;
    let strength = clamp(f.stage3.z, 0.0, 2.0);
    let ao = clamp(1.0 - (1.0 - raw.x) * strength, 0.08, 1.0);
    let contact = clamp(1.0 - (1.0 - raw.y) * min(strength, 1.0), 0.0, 1.0);
    return vec2f(ao, contact);
}

fn direct(n: vec3f, v: vec3f, l: vec3f, base: vec3f, metal: f32, r: f32) -> vec3f {
    let nl = max(dot(n, l), 0.0);
    if nl <= 0.0 {
        return vec3f(0.0);
    }
    let h = normalize(v + l);
    let nv = max(dot(n, v), 0.001);
    let nh = max(dot(n, h), 0.0);
    let r2 = r * r;
    let a2 = r2 * r2;
    let d_den = nh * nh * (a2 - 1.0) + 1.0;
    let d = a2 / (3.14159265 * d_den * d_den);
    let rp1 = r + 1.0;
    let k = rp1 * rp1 * 0.125;
    let g = 0.25 / ((nl * (1.0 - k) + k) * (nv * (1.0 - k) + k));
    let f0 = mix(vec3f(0.04), base, metal);
    let om = 1.0 - max(dot(h, v), 0.0);
    let om2 = om * om;
    let fres = f0 + (1.0 - f0) * (om2 * om2 * om);
    return ((1.0 - fres) * (1.0 - metal) * base / 3.14159265 + d * g * fres) * nl;
}

fn eval_spot_ies(cos_theta: f32, cos_inner: f32, cos_outer: f32) -> f32 {
    let t = clamp((cos_theta - cos_outer) / max(1.0 - cos_outer, 1e-7), 0.0, 1.0);
    let inner = clamp((cos_inner - cos_outer) / max(1.0 - cos_outer, 1e-7), 0.005, 0.995);
    let hot = pow(smoothstep(inner * 0.82, 1.0, t), 1.35);
    let spill = 0.42 * pow(smoothstep(0.0, 0.76 * inner, t), 1.45);
    let ring = 1.0 - smoothstep(0.0, 0.14, abs(t / inner - 0.80));
    return hot + spill + 0.095 * ring;
}

// xyz points towards the lamp, w is radiance per unit lamp color.
fn primary_spot_sample(w: vec3f) -> vec4f {
    if f.spot_params.w < 0.5 || f.spot_color_int.w <= 0.0 { return vec4f(0.0); }
    let delta = f.spot_origin_range.xyz - w;
    let d2 = dot(delta, delta);
    let l = delta * inverseSqrt(max(d2, 1e-8));
    let cosine = dot(-l, f.spot_dir_cos.xyz);
    let axial = max(-dot(delta, f.spot_dir_cos.xyz), 0.0) / f.spot_origin_range.w;
    if cosine <= f.spot_dir_cos.w || axial >= 1.0 { return vec4f(0.0); }
    let profile = eval_spot_ies(cosine, f.spot_params.x, f.spot_dir_cos.w);
    return vec4f(l, profile * f.spot_color_int.w * (1.0 - smoothstep(0.78, 1.0, axial)) / (1.0 + d2));
}

fn spot_shadow_coord(w: vec3f) -> vec3f {
    let clip = f.spot_vp * vec4f(w, 1.0);
    let ndc = clip.xyz / max(clip.w, 1e-5);
    return vec3f(ndc.xy * vec2f(0.5, -0.5) + 0.5, ndc.z);
}

fn spot_shadow_fast(w: vec3f) -> f32 {
    let p = spot_shadow_coord(w);
    if any(p.xy < vec2f(0.002)) || any(p.xy > vec2f(0.998)) || p.z <= 0.0001 || p.z >= 0.9999 {
        return 1.0;
    }
    return textureSampleCompareLevel(spot_shadow, pcf, p.xy, p.z - 0.00008);
}

fn spot_shadow_visibility(w: vec3f, n: vec3f, nl: f32, screen_pos: vec2f) -> f32 {
    let nl_c = clamp(nl, 0.0, 1.0);
    let p = spot_shadow_coord(w + n * mix(0.055, 0.008, nl_c));
    if any(p.xy < vec2f(0.002)) || any(p.xy > vec2f(0.998)) || p.z <= 0.0001 || p.z >= 0.9999 {
        return 1.0;
    }
    let texel = 1.45 / vec2f(textureDimensions(spot_shadow));
    let z_bias = mix(0.00028, 0.000045, nl_c);
    let rotation = ign(screen_pos) * 6.2831853;
    let cs = cos(rotation);
    let sn = sin(rotation);
    var vis = 0.0;
    for (var j = 0; j < 5; j++) {
        let d = VOGEL5[j];
        let offset = vec2f(d.x * cs - d.y * sn, d.x * sn + d.y * cs);
        vis += textureSampleCompareLevel(spot_shadow, pcf, p.xy + offset * texel, p.z - z_bias);
    }
    return vis * 0.2;
}

fn local_lighting(world: vec3f, n: vec3f, v: vec3f, base: vec3f, metal: f32, rough: f32, screen_pos: vec2f) -> vec3f {
    var color = vec3f(0.0);
    let lamp = primary_spot_sample(world);
    let nl = dot(n, lamp.xyz);
    if lamp.w > 0.0 && nl > 0.0 {
        color += direct(n, v, lamp.xyz, base, metal, rough) * f.spot_color_int.rgb
            * lamp.w * spot_shadow_visibility(world, n, nl, screen_pos);
    }
    for (var j = 0u; j < arrayLength(&lights); j++) {
        let light = lights[j];
        let d = light.pr.xyz - world;
        let r = light.pr.w;
        let d2 = dot(d, d);
        let r2 = r * r;
        if d2 < r2 && d2 > 1e-8 {
            let dir = d * inverseSqrt(d2);
            if dot(n, dir) > 0.0 {
                let ratio2 = d2 / r2;
                let atten = max(1.0 - ratio2 * ratio2, 0.0);
                let spot = select(1.0, smoothstep(light.dc.w, min(1.0, light.dc.w + 0.08), dot(-dir, light.dc.xyz)), dot(light.dc.xyz, light.dc.xyz) > 0.0);
                color += direct(n, v, dir, base, metal, rough) * light.ci.rgb * light.ci.w * (atten * atten) / (1.0 + d2) * spot;
            }
        }
    }
    return color;
}

fn thermal_emissivity(n: vec3f, v: vec3f, rough: f32, metal: f32, ao: f32) -> f32 {
    let nv = clamp(dot(n, v), 0.0, 1.0);
    let contour = 0.54 + 0.34 * pow(nv, 0.72) + 0.12 * clamp(n.y, -0.4, 1.0);
    return contour * mix(0.66, 1.12, rough) * mix(1.0, 0.72, metal) * mix(0.56, 1.04, ao);
}

fn irradiance(n: vec3f) -> vec3f {
    return max(vec3f(0), sh[0].rgb*0.282095+0.488603*(sh[1].rgb*n.y+sh[2].rgb*n.z+sh[3].rgb*n.x)+1.092548*(sh[4].rgb*n.x*n.y+sh[5].rgb*n.y*n.z+sh[7].rgb*n.x*n.z)+sh[6].rgb*0.315392*(3.*n.z*n.z-1.)+sh[8].rgb*0.546274*(n.x*n.x-n.y*n.y));
}

// Reoriented Normal Mapping (RNM) — Barré-Brisebois & Hill (2012).
fn blend_rnm(n1: vec3f, n2: vec3f) -> vec3f {
    let t = n1 + vec3f(0.0, 0.0, 1.0);
    let u = n2 * vec3f(-1.0, -1.0, 1.0);
    return normalize(t * dot(t, u) / max(t.z, 0.001) - u);
}

// Sample a quadrant (0..3) of the 2x2 micro-detail atlas without seam bleeding or fract derivative spikes.
fn sample_micro_detail(tiled_uv: vec2f, slot_f: f32) -> vec4f {
    let slot = u32(clamp(slot_f, 0.0, 3.0));
    let q_origin = vec2f(f32(slot & 1u) * 0.5, f32((slot >> 1u) & 1u) * 0.5);
    let ddx = dpdx(tiled_uv) * 0.5;
    let ddy = dpdy(tiled_uv) * 0.5;
    let q_uv = q_origin + (fract(tiled_uv) * 0.496 + 0.002);
    let sample = textureSampleGrad(detail_atlas, clamp_sampler, q_uv, 0, ddx, ddy);
    let dn = sample.xyz * 2.0 - 1.0;
    return vec4f(dn.xy, max(dn.z, 0.001), sample.a);
}

// Fast IBL grazing reflection for wet puddles when planar mirror redraw is disabled.
fn puddle_ibl_reflection(world: vec3f, n: vec3f, v: vec3f, rough: f32, wet: f32) -> vec3f {
    let rain_scale = 0.25 + 0.75 * f.sun_dir.w;
    let rx = sin(world.z * 29.0 + f.eye.w * 2.4 + cos(world.x * 17.0)) * 0.016 * rain_scale;
    let rz = cos(world.x * 34.0 - f.eye.w * 2.1 + sin(world.z * 19.0)) * 0.016 * rain_scale;
    let water_n = normalize(mix(n, vec3f(rx, 1.0, rz), clamp(wet, 0.0, 1.0)));
    var r_dir = reflect(-v, water_n);
    r_dir.y = max(r_dir.y, 0.02);
    return f.landscape.z * textureSampleLevel(env, clamp_sampler, normalize(r_dir), clamp(rough * 2.5, 0.0, 5.0)).rgb;
}

// Albedo luminance calibration visualization (blue = crushed dark, red = over-bright, tinted green = valid PBR range).
fn albedo_calibration_color(base: vec3f, metal: f32) -> vec3f {
    let lum = dot(base, vec3f(0.2126, 0.7152, 0.0722));
    let min_lum = mix(0.015, 0.15, smoothstep(0.3, 0.7, metal));
    let max_lum = mix(0.82, 0.98, smoothstep(0.3, 0.7, metal));
    if lum < min_lum {
        return vec3f(0.06, 0.24, 0.95);
    }
    if lum > max_lum {
        return vec3f(0.96, 0.09, 0.05);
    }
    return mix(base, vec3f(0.14, 0.78, 0.34) * clamp(sqrt(max(lum, 0.001)), 0.18, 1.0), 0.32);
}

fn henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    let g2 = g * g;
    return (1.0 - g2) / (12.5663706 * pow(max(0.04, 1.0 + g2 - 2.0 * g * cos_theta), 1.5));
}

struct GroundSample { height: f32, sky_vis: f32, cover: f32 }

fn ground_at(world: vec3f) -> GroundSample {
    if f.misc.x == 2.0 || f.ground_field.z <= 0. { return GroundSample(-10000., 1., 0.); }
    let t = textureSampleLevel(ground_tex, clamp_sampler, ground_uv(world), 0.);
    let above = (world.y - t.r) / max(f.sky_occluder.a, 0.01);
    return GroundSample(t.r, mix(t.g, 1., smoothstep(0.6, 1., above)), t.b);
}

fn ambient_irradiance(n: vec3f, g: GroundSample) -> vec3f {
    let sun = f.sun.rgb * max(f.sun_dir.y, 0.);
    if f.canopy.x == 1.0 && f.canopy.y == 1.0 {
        return f.landscape.z * irradiance(n) * g.sky_vis + sun * f.sky_occluder.rgb * (1.-g.sky_vis) * (0.5+0.5*n.y)
            + f.ground_bounce.rgb * (0.5-0.5*n.y);
    }
    let leaf = f.sky_occluder.rgb;
    let canopy = mix(vec3f(dot(leaf, vec3f(0.2126, 0.7152, 0.0722))), leaf, f.canopy.x);
    return f.landscape.z * irradiance(n) * g.sky_vis
         + sun * canopy * f.canopy.y * (1.0 - g.sky_vis) * (0.5 + 0.5 * n.y)
         + f.ground_bounce.rgb * (0.5 - 0.5 * n.y);
}

fn surface_media(world: vec3f, color: vec3f, ground_height: f32) -> vec3f {
    let delta = world - f.eye.xyz;
    let dist = length(delta);
    let tr = media_transmittance(world, dist, ground_height);
    if f.misc.x == 1. {
        let phase = media_phase(dot(delta / max(dist, 1e-6), f.sun_dir.xyz));
        return color * tr + (1.-tr) * f.haze.a * (f.sun.rgb * phase + f.media_ambient.rgb);
    }
    return color * tr;
}

fn specular_aa(n: vec3f, rough: f32) -> f32 {
    let dn = dpdx(n);
    let dm = dpdy(n);
    let a2 = clamp(rough*rough*rough*rough + min(0.30 * (dot(dn,dn) + dot(dm,dm)), 0.20), 1e-6, 1.);
    return sqrt(sqrt(a2));
}
