// Fills the fog grid with soft clouds, lights every cell, sums along each ray and lays the
// result over the scene.
struct FogVolume {
    center_density: vec4f,
    size_grain: vec4f,
    color_break: vec4f,
    glow_shadow: vec4f,
    // Offset of the billows, variation.
    flow: vec4f,
}

struct FogParams {
    // Clouds, lights.
    counts: vec4u,
}

@group(1) @binding(10) var<storage, read> volumes: array<FogVolume>;
@group(1) @binding(11) var<uniform> params: FogParams;
@group(1) @binding(12) var<storage, read> lamps: array<Light>;
@group(1) @binding(13) var grid_out: texture_storage_3d<rgba16float, write>;
@group(1) @binding(14) var grid_in: texture_3d<f32>;

const MANY_BOUNCES: f32 = 3.2;

fn cell_ray(cell: vec2f, size: vec2f) -> vec3f {
    return ray(cell / size);
}

// Share of the sun or sky that reaches a point inside a cloud, from its chord toward `dir`.
fn inside_light(v: FogVolume, q: vec3f, dir: vec3f) -> f32 {
    let d = dir / v.size_grain.xyz;
    let a = dot(d, d);
    let b = dot(q, d);
    let c = dot(q, q) - 1.;
    let exit = max((-b + sqrt(max(b * b - a * c, 0.))) / a, 0.);
    let tau = exit * v.center_density.w * 0.42;
    // Light bounces many times in smoke, so the deep part never goes black.
    return 0.72 * exp(-tau) + 0.28 * exp(-0.22 * tau);
}

@compute @workgroup_size(4, 4, 4)
fn fog_fill(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(grid_out);
    if any(id >= size) { return; }
    let dir = cell_ray(vec2f(id.xy) + 0.5, vec2f(size.xy));
    let forward = max(-(f.view * vec4f(dir, 0.)).z, 1e-3);
    let z0 = fog_slice_depth(f32(id.z), f32(size.z));
    let z1 = fog_slice_depth(f32(id.z) + 1., f32(size.z));
    let z = sqrt(z0 * z1);
    let eye_distance = z / forward;
    let p = f.eye.xyz + dir * eye_distance;
    let cell = 0.6 * z / f32(size.y);
    let step = dir * (z1 - z0) / forward;

    var thick = 0.;
    var scatter = vec3f(0.);
    var sky_scatter = vec3f(0.);
    var glow = vec3f(0.);
    for (var i = 0u; i < params.counts.x; i++) {
        let v = volumes[i];
        // Clouds thinner than a cell are widened to it and thinned to match.
        let grown = max(v.size_grain.xyz, vec3f(cell));
        let q = (p - v.center_density.xyz) / grown;
        let half_step = 0.5 * step / grown;
        // Nearest the cell comes to the core anywhere along its depth.
        let nearest = q + half_step * clamp(-dot(q, half_step) / max(dot(half_step, half_step), 1e-9), -1., 1.);
        if dot(nearest, nearest) >= 1. { continue; }
        let spread = v.size_grain.x * v.size_grain.y * v.size_grain.z / (grown.x * grown.y * grown.z);
        // Far slices are thicker than flat clouds, so look at several depths inside them.
        let looks = clamp(ceil(length(half_step) * 3.), 1., 4.);
        var filled = 0.;
        for (var k = 0.; k < looks; k += 1.) {
            let along = (k + 0.5) / looks - 0.5;
            let r = length(q + 2. * half_step * along);
            if r >= 1. { continue; }
            let noise = lattice_fbm((p + step * along - v.flow.xyz) / v.size_grain.w + v.flow.w * 37.);
            let shape = (1. - r) + (noise - 0.52) * 2.4 * v.color_break.w;
            filled += smoothstep(0., 0.6, shape) * smoothstep(1., 0.8, r);
        }
        let d = v.center_density.w * spread * filled / looks;
        if d <= 1e-5 { continue; }
        thick += d;
        scatter += d * v.color_break.rgb * inside_light(v, q, f.sun_dir.xyz);
        sky_scatter += d * v.color_break.rgb * inside_light(v, q, vec3f(0., 1., 0.));
        glow += d / max(v.center_density.w, 1e-4) * v.glow_shadow.rgb;
    }
    if thick <= 1e-5 {
        textureStore(grid_out, id, vec4f(0.));
        return;
    }
    let ground = ground_at(p);
    let sun = f.sun.rgb * shadow_visibility_fast(p, z);
    let c = dot(dir, f.sun_dir.xyz);
    let phase = mix(henyey_greenstein(c, -0.12), henyey_greenstein(c, 0.62), 0.55) + 0.02;
    let sky = 0.5 * (ambient_irradiance(vec3f(0., 1., 0.), ground) + ambient_irradiance(vec3f(0., -1., 0.), ground)) / 3.14159;
    var lamp = vec3f(0.);
    for (var j = 0u; j < params.counts.y; j++) {
        let l = lamps[j];
        let delta = l.pr.xyz - p;
        let d2 = dot(delta, delta);
        let r2 = l.pr.w * l.pr.w;
        if d2 >= r2 || l.ci.w <= 0. { continue; }
        let edge = 1. - d2 * d2 / (r2 * r2);
        let toward = delta * inverseSqrt(max(d2, 1e-6));
        let cone = select(1., smoothstep(l.dc.w, min(1., l.dc.w + 0.08), dot(-toward, l.dc.xyz)), dot(l.dc.xyz, l.dc.xyz) > 0.);
        lamp += l.ci.rgb * l.ci.w * edge * edge * cone / (1. + d2);
    }
    let spot = primary_spot_sample(p);
    if spot.w > 0. {
        lamp += f.spot_color_int.rgb * spot.w * spot_shadow_fast(p) * (0.4 + 6. * henyey_greenstein(dot(dir, spot.xyz), 0.6));
    }
    // One bounce alone leaves clouds grey. The rest add up to roughly this much more.
    var light = MANY_BOUNCES * scatter * (sun * phase + lamp * 0.0796) + 1.35 * sky_scatter * sky + glow;
    // The scene's own haze lies in front of the cloud too.
    let clear = media_transmittance(p, eye_distance, ground.height);
    let haze = (1. - clear) * f.haze.a * (f.sun.rgb * media_phase(c) + f.media_ambient.rgb);
    light = light * clear + thick * haze;
    textureStore(grid_out, id, vec4f(light, thick));
}

@compute @workgroup_size(8, 8, 1)
fn fog_sum(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(grid_out);
    if any(id.xy >= size.xy) { return; }
    let dir = cell_ray(vec2f(id.xy) + 0.5, vec2f(size.xy));
    let forward = max(-(f.view * vec4f(dir, 0.)).z, 1e-3);
    var total = vec3f(0.);
    var through = 1.;
    var near = fog_slice_depth(0., f32(size.z));
    for (var s = 0u; s < size.z; s++) {
        let far = fog_slice_depth(f32(s) + 1., f32(size.z));
        let cell = textureLoad(grid_in, vec3u(id.xy, s), 0);
        let tau = cell.a * (far - near) / forward;
        let passed = exp(-tau);
        // Light leaving a cell that also dims itself.
        total += through * cell.rgb / max(cell.a, 1e-5) * (1. - passed);
        through *= passed;
        textureStore(grid_out, vec3u(id.xy, s), vec4f(total, through));
        near = far;
    }
}

// Colour is added, alpha multiplies what is already there.
@fragment fn fog_over(i: Screen) -> @location(0) vec4f {
    let z = textureLoad(depths, vec2i(i.pos.xy), 0).g;
    let fog = fog_in_front(grid_in, i.uv, z);
    var shade = 1.;
    if !media_sky_depth(z) && f.sun_dir.y > 0.02 {
        let dir = ray(i.uv);
        let p = f.eye.xyz + dir * z / max(-(f.view * vec4f(dir, 0.)).z, 1e-3);
        var tau = 0.;
        for (var n = 0u; n < params.counts.x; n++) {
            let v = volumes[n];
            if v.glow_shadow.w <= 0. { continue; }
            let o = (p - v.center_density.xyz) / v.size_grain.xyz;
            let d = f.sun_dir.xyz / v.size_grain.xyz;
            let a = dot(d, d);
            let b = dot(o, d);
            let h = b * b - a * (dot(o, o) - 1.);
            if h <= 0. { continue; }
            let chord = max((-b + sqrt(h)) / a, 0.) - max((-b - sqrt(h)) / a, 0.);
            // Closest pass to the core, so the shadow has a soft edge.
            let core = clamp(h / a, 0., 1.);
            tau += v.center_density.w * chord * 0.42 * core * v.glow_shadow.w;
        }
        if tau > 1e-3 {
            let sun = f.sun.rgb * max(f.sun_dir.y, 0.1);
            let sky = ambient_irradiance(vec3f(0., 1., 0.), ground_at(p));
            let share = dot(sun, vec3f(0.3333)) / max(dot(sun + sky, vec3f(0.3333)), 1e-4);
            shade = 1. - share * shadow_visibility_fast(p, z) * (1. - exp(-tau));
        }
    }
    return vec4f(fog.rgb, fog.a * shade);
}
