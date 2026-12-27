struct EmitterGpu {
    origin_floor: vec4f,
    previous_dt: vec4f,
    direction_strength: vec4f,
    velocity_wet: vec4f,
    surface: vec4f,
    ids: vec4u,
}

struct StepParams {
    // Spawn count, slots, buckets, slabs.
    counts: vec4u,
    // Seconds, near depth, buckets per e-fold of depth.
    step: vec4f,
}

@group(1) @binding(11) var<storage, read_write> particles: array<Particle>;
// Sort key per slot, then the slots in draw order.
@group(1) @binding(12) var<storage, read_write> order: array<u32>;
@group(1) @binding(13) var<storage, read> emitters: array<EmitterGpu>;
@group(1) @binding(14) var<storage, read> spawns: array<vec4u>;
@group(1) @binding(15) var<storage, read_write> histogram: array<atomic<u32>>;
@group(1) @binding(16) var<storage, read_write> draws: array<vec4u>;
@group(1) @binding(17) var<uniform> params: StepParams;

const HIDDEN: u32 = 0xffffffffu;
const LONGEST_STEP: f32 = 0.034;

fn orthonormal(n: vec3f) -> mat3x3f {
    let s = select(-1., 1., n.z >= 0.);
    let a = -1. / (s + n.z);
    let b = n.x * n.y * a;
    return mat3x3f(vec3f(1. + s * n.x * n.x * a, s * b, -s * n.x), vec3f(b, s + n.y * n.y * a, -n.y), n);
}

@compute @workgroup_size(64)
fn spawn(@builtin(global_invocation_id) gid: vec3u) {
    if gid.x >= params.counts.x { return; }
    let s = spawns[gid.x];
    let e = emitters[s.y];
    let d = defs[e.ids.x];
    let seed = pcg(e.ids.y ^ pcg(e.ids.z ^ pcg(s.z)));
    let since = bitcast<f32>(s.w);
    let strength = max(e.direction_strength.w, 0.);
    let reach = sqrt(strength);

    let axis = e.direction_strength.xyz;
    let frame = orthonormal(axis);
    let turn = seeded(seed, 1u) * 6.2831853;
    let rim = frame * vec3f(cos(turn), sin(turn), 0.);
    let r = seeded(seed, 2u);
    var offset: vec3f;
    switch d.kind.z {
        case 0u: {
            let y = seeded(seed, 3u) * 2. - 1.;
            offset = (frame * vec3f(sqrt(max(1. - y * y, 0.)) * vec2f(cos(turn), sin(turn)), y)) * pow(r, 0.3333);
        }
        case 1u: { offset = rim * sqrt(r); }
        default: { offset = rim; }
    }
    offset *= d.birth.z * reach;

    var forward = axis;
    if d.kind.w == 1u { forward = vec3f(0., 1., 0.); }
    if d.kind.w == 2u { forward = rim; }
    let cosine = mix(1., d.birth.w, seeded(seed, 4u));
    let sine = sqrt(max(1. - cosine * cosine, 0.));
    let around = seeded(seed, 5u) * 6.2831853;
    let launch = orthonormal(forward) * vec3f(sine * cos(around), sine * sin(around), cosine);
    let speed = mix(d.life_speed.z, d.life_speed.w, seeded(seed, 6u)) * reach;

    // Rubble is mostly small with a few big pieces.
    let q = seeded(seed, 7u);
    let size_mix = select(q, q * q * q, d.kind.x == SPRITE_CHUNK);
    let wet = clamp(e.velocity_wet.w, 0., 1.);
    // Powder is paler and greyer than the packed ground it came from. `VfxSurface::powder` matches.
    let pale = pow(e.surface.rgb, vec3f(0.68));
    let powder = mix(vec3f(dot(pale, vec3f(0.2126, 0.7152, 0.0722))), pale, 0.6);
    let shed = select(e.surface.rgb, powder, d.kind.x == SPRITE_DUST);
    let ground = shed * mix(1., 0.6, wet);
    let origin = mix(e.origin_floor.xyz, e.previous_dt.xyz, clamp(since / max(e.previous_dt.w, 1e-4), 0., 1.));

    var p: Particle;
    p.position = origin + offset;
    p.velocity = launch * speed + e.velocity_wet.xyz * d.misc.z;
    p.life = mix(d.life_speed.x, d.life_speed.y, seeded(seed, 8u));
    p.age = -max(since, 1e-5);
    p.tint = mix(d.color.rgb, ground, d.color.w) * mix(0.82, 1.14, seeded(seed, 9u));
    p.size = mix(d.birth.x, d.birth.y, size_mix) * pow(strength, 0.3333);
    p.angle = seeded(seed, 10u) * 6.2831853;
    p.floor_y = e.origin_floor.w;
    p.seed = seed;
    p.def = e.ids.x;
    particles[s.x] = p;
}

// Divergence-free flow: crossing two noise gradients never bunches particles up.
fn swirl(p: vec3f) -> vec3f {
    let e = 0.3;
    let b = p + vec3f(17.3, 5.1, 41.7);
    let a0 = lattice_noise(p);
    let b0 = lattice_noise(b);
    let ga = vec3f(lattice_noise(p + vec3f(e, 0., 0.)), lattice_noise(p + vec3f(0., e, 0.)), lattice_noise(p + vec3f(0., 0., e))) - a0;
    let gb = vec3f(lattice_noise(b + vec3f(e, 0., 0.)), lattice_noise(b + vec3f(0., e, 0.)), lattice_noise(b + vec3f(0., 0., e))) - b0;
    let v = cross(ga, gb) * (3.2 / (e * e));
    return v / max(1., length(v) * 0.6);
}

fn touch(p: ptr<function, Particle>, n: vec3f, bounce: f32, friction: f32) {
    let into = dot((*p).velocity, n);
    if into < 0. {
        let along = (*p).velocity - n * into;
        // A slow contact settles instead of jittering.
        let back = select(0., -into * bounce, into < -0.35);
        (*p).velocity = along * (1. - friction) + n * back;
    }
}

@compute @workgroup_size(64)
fn update(@builtin(global_invocation_id) gid: vec3u) {
    let slot = gid.x;
    if slot >= params.counts.y { return; }
    order[slot] = HIDDEN;
    var p = particles[slot];
    if p.life <= 0. || p.age >= p.life { return; }
    let d = defs[p.def];
    let step = select(params.step.x, -p.age, p.age < 0.);
    p.age = max(p.age, 0.);
    let steps = clamp(i32(ceil(step / LONGEST_STEP)), 0, 24);
    let h = step / f32(max(steps, 1));
    let soft = soft_sprite(d.kind.x);
    let spin = d.misc.y * (seeded(p.seed, 11u) * 2. - 1.);
    let dims = vec2f(textureDimensions(depths));
    let to_world = transpose(mat3x3f(f.view[0].xyz, f.view[1].xyz, f.view[2].xyz));
    for (var i = 0; i < steps; i++) {
        let u = p.age / p.life;
        var air = vec3f(0.);
        if d.motion.z > 0. {
            let gust = 1. + clamp(f.wind.z, 0., 1.) * (2. * lattice_noise(vec3f(p.position.xz - f.wind.xy * f.wind.w, f.eye.w * 0.6) * 0.11) - 1.);
            air += vec3f(f.wind.x, 0., f.wind.y) * f.landscape.w * gust * d.motion.z;
        }
        if d.contact.x > 0. {
            air += swirl(p.position * d.contact.y + vec3f(0., -f.eye.w * 0.35, 0.)) * d.contact.x;
        }
        if d.motion.y > 0. {
            p.velocity = air + (p.velocity - air) * exp(-d.motion.y * h);
        }
        p.velocity.y += (d.motion.w * (1. - u) - d.motion.x) * h;
        p.position += p.velocity * h;
        var rolling = 1.;
        if d.kind.y != 0u {
            let radius = p.size * curve8(d.size_curve, u) * select(0.55, 0.32, soft);
            let mapped = ground_at(p.position).height;
            let floor_y = select(p.floor_y, mapped, mapped > -9000.);
            if p.position.y < floor_y + radius {
                // A growing puff is lifted gently, a solid stops dead.
                p.position.y = select(floor_y + radius, mix(p.position.y, floor_y + radius, 0.35), soft);
                touch(&p, vec3f(0., 1., 0.), d.contact.z, d.contact.w);
                rolling = min(length(p.velocity) / max(p.size * 6., 0.2), 1.);
            }
            let clip = f.vp * vec4f(p.position, 1.);
            let uv = clip.xy / max(clip.w, 1e-4) * vec2f(0.5, -0.5) + 0.5;
            if clip.w > 0.1 && all(uv > vec2f(0.)) && all(uv < vec2f(1.)) {
                let scene = textureLoad(depths, vec2i(uv * dims), 0);
                let behind = distance_z(p.position) - scene.r;
                if behind > 0. && behind < 0.25 + 2. * length(p.velocity) * h && dot(scene.gba, scene.gba) > 0.5 {
                    let n = normalize(to_world * scene.gba);
                    let facing = max(dot(n, normalize(f.eye.xyz - p.position)), 0.15);
                    p.position += n * (behind * facing + 0.01);
                    touch(&p, n, d.contact.z, d.contact.w);
                }
            }
        }
        p.angle += spin * h * rolling;
        p.age += h;
    }
    particles[slot] = p;
    if p.age >= p.life { return; }

    let z = distance_z(p.position);
    let extent = p.size * curve8(d.size_curve, p.age / p.life) + length(p.velocity) * d.misc.x;
    let clip = f.vp * vec4f(p.position, 1.);
    let margin = max(clip.w, 0.1) * 1.05 + extent * 3.;
    if z < f.viewport.z || any(abs(clip.xy) > vec2f(margin)) { return; }
    let bucket = u32(clamp(log(max(z / params.step.y, 1.)) * params.step.z, 0., f32(params.counts.z - 1u)));
    order[slot] = bucket;
    atomicAdd(&histogram[bucket], 1u);
}

// Turn counts into starts, farthest bucket first, and write one draw per slab.
@compute @workgroup_size(1)
fn scan() {
    let buckets = params.counts.z;
    let per_slab = buckets / params.counts.w;
    var start = 0u;
    for (var slab = 0u; slab < params.counts.w; slab++) {
        let first = start;
        for (var i = 0u; i < per_slab; i++) {
            let bucket = buckets - 1u - (slab * per_slab + i);
            let n = atomicLoad(&histogram[bucket]);
            atomicStore(&histogram[bucket], start);
            start += n;
        }
        draws[slab] = vec4u((start - first) * 6u, 1u, first * 6u, 0u);
    }
}

@compute @workgroup_size(64)
fn scatter(@builtin(global_invocation_id) gid: vec3u) {
    let slot = gid.x;
    if slot >= params.counts.y { return; }
    let bucket = order[slot];
    if bucket == HIDDEN { return; }
    order[params.counts.y + atomicAdd(&histogram[bucket], 1u)] = slot;
}
