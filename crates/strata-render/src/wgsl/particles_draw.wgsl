@group(1) @binding(18) var<storage, read> particles: array<Particle>;
@group(1) @binding(19) var<storage, read> order: array<u32>;
@group(1) @binding(20) var local_fog: texture_3d<f32>;

struct ParticleVary {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) local: vec2f,
    // Sprite, seed.
    @location(2) @interpolate(flat) ids: vec2u,
    // Life fraction, opacity, kelvin, radius.
    @location(3) @interpolate(flat) state: vec4f,
    // Albedo, glow.
    @location(4) @interpolate(flat) tint: vec4f,
    // Roll, streak length over width, how far fire burns down to soot.
    @location(5) @interpolate(flat) shape: vec3f,
    @location(6) sun: vec3f,
    @location(7) above: vec3f,
    @location(8) below: vec3f,
    @location(9) lamps: vec3f,
    @location(10) lamp_dir: vec3f,
    @location(11) clear: vec3f,
    @location(12) haze: vec3f,
}

const CORNERS: array<vec2f, 6> = array<vec2f, 6>(
    vec2f(-1., -1.), vec2f(1., -1.), vec2f(1., 1.),
    vec2f(-1., -1.), vec2f(1., 1.), vec2f(-1., 1.),
);

fn axis_angle(axis: vec3f, angle: f32) -> mat3x3f {
    let s = sin(angle);
    let c = cos(angle);
    let t = axis * (1. - c);
    return mat3x3f(
        t * axis.x + vec3f(c, s * axis.z, -s * axis.y),
        t * axis.y + vec3f(-s * axis.z, c, s * axis.x),
        t * axis.z + vec3f(s * axis.y, -s * axis.x, c),
    );
}

fn tumble(seed: u32, angle: f32) -> mat3x3f {
    let axis = normalize(vec3f(seeded(seed, 21u), seeded(seed, 22u), seeded(seed, 23u)) - 0.4999);
    return axis_angle(axis, angle);
}

@vertex fn particle_vs(@builtin(vertex_index) index: u32) -> ParticleVary {
    let slot = order[arrayLength(&order) / 2u + index / 6u];
    let p = particles[slot];
    let d = defs[p.def];
    let sprite = d.kind.x;
    let u = clamp(p.age / p.life, 0., 1.);
    let corner = CORNERS[index % 6u];
    let size = p.size * curve8(d.size_curve, u);
    var alpha = d.heat.w * curve8(d.opacity_curve, u);

    let right = vec3f(f.view[0].x, f.view[1].x, f.view[2].x);
    let up = vec3f(f.view[0].y, f.view[1].y, f.view[2].y);
    let to_eye = f.eye.xyz - p.position;
    let range = max(length(to_eye), 1e-3);
    let pixel = range * 2. / max(f.viewport.y * length(vec3f(f.vp[0].y, f.vp[1].y, f.vp[2].y)), 1.);

    var world = p.position;
    var aspect = 1.;
    if sprite == SPRITE_SPARK || sprite == SPRITE_DROPLET {
        let speed = length(p.velocity);
        let travel = p.velocity * d.misc.x * min(1., p.age / max(d.misc.x, 1e-3));
        var along = travel - to_eye * (dot(travel, to_eye) / (range * range));
        let seen = length(along);
        along = select(up, along / max(seen, 1e-6), seen > size * 0.5);
        let side = normalize(cross(along, to_eye));
        // Streaks thinner than a pixel dim instead of crawling.
        let width = max(size, pixel * 0.75);
        alpha *= min(1., size / width);
        let half_length = max(seen * 0.5, width);
        aspect = half_length / width;
        world += side * corner.x * width + along * (corner.y * half_length - max(seen * 0.5 - width, 0.));
    } else if sprite == SPRITE_FLAKE {
        let turn = tumble(p.seed, p.angle);
        world += turn * vec3f(corner.x, corner.y * mix(0.45, 1., seeded(p.seed, 24u)), 0.) * size;
    } else {
        world += (right * corner.x + up * corner.y) * size;
    }

    // Big puffs are lit per corner so a shadow edge can cross them.
    let probe = mix(p.position, world, 0.6);
    let z = distance_z(probe);
    let ground = ground_at(probe);
    var out: ParticleVary;
    out.pos = f.vp * vec4f(world, 1.);
    out.world = world;
    out.local = corner;
    out.ids = vec2u(sprite, p.seed);
    out.state = vec4f(u, alpha, mix(d.heat.x, d.heat.y, (1. - exp(-3. * u)) / 0.9502), size);
    out.tint = vec4f(p.tint * mix(vec3f(1.), d.color_end.rgb / max(d.color.rgb, vec3f(1e-3)), u), d.heat.z);
    out.shape = vec3f(p.angle, aspect, mix(1., 0.3, smoothstep(1400., 2300., d.heat.y)));
    out.sun = f.sun.rgb * shadow_visibility_fast(probe, z) / 3.14159;
    out.above = ambient_irradiance(vec3f(0., 1., 0.), ground) / 3.14159;
    out.below = ambient_irradiance(vec3f(0., -1., 0.), ground) / 3.14159;

    var lamps = vec3f(0.);
    var lamp_dir = vec3f(0., 1e-4, 0.);
    for (var j = 0u; j < arrayLength(&lights); j++) {
        let l = lights[j];
        let delta = l.pr.xyz - probe;
        let d2 = dot(delta, delta);
        let r2 = l.pr.w * l.pr.w;
        if d2 >= r2 || l.ci.w <= 0. { continue; }
        let dir = delta * inverseSqrt(max(d2, 1e-6));
        let edge = 1. - d2 * d2 / (r2 * r2);
        let cone = select(1., smoothstep(l.dc.w, min(1., l.dc.w + 0.08), dot(-dir, l.dc.xyz)), dot(l.dc.xyz, l.dc.xyz) > 0.);
        let e = l.ci.rgb * l.ci.w * edge * edge * cone / (1. + d2);
        lamps += e;
        lamp_dir += dir * dot(e, vec3f(0.3333));
    }
    let spot = primary_spot_sample(probe);
    if spot.w > 0. {
        let e = f.spot_color_int.rgb * spot.w * spot_shadow_fast(probe);
        lamps += e;
        lamp_dir += spot.xyz * dot(e, vec3f(0.3333));
    }
    out.lamps = lamps / 3.14159;
    out.lamp_dir = lamp_dir;

    // The scene behind already carries its own haze, so add only the haze in front of us.
    // `planar` holds how much of the sun and sky the haze along this ray receives.
    let through = media_transmittance(probe, distance(probe, f.eye.xyz), ground.height);
    let screen_uv = clamp(out.pos.xy / max(out.pos.w, 1e-3) * vec2f(0.5, -0.5) + 0.5, vec2f(0.), vec2f(1.));
    let lit = textureSampleLevel(planar, clamp_sampler, screen_uv, 0.).rg;
    let view_dir = (probe - f.eye.xyz) / max(distance(probe, f.eye.xyz), 1e-3);
    let fog = fog_in_front(local_fog, screen_uv, z);
    out.clear = through * fog.a;
    out.haze = fog.rgb + fog.a * (1. - through) * f.haze.a * (f.sun.rgb * media_phase(dot(view_dir, f.sun_dir.xyz)) * lit.x + f.media_ambient.rgb * lit.y);
    return out;
}

// Solid embers stay visibly red down to about 900 K, where thin gas has already gone dark.
fn solid_glow(kelvin: f32) -> vec3f {
    return kelvin_to_rgb(kelvin) + vec3f(0.55, 0.05, 0.004) * smoothstep(800., 1300., kelvin);
}

struct Puff {
    rlt: vec4f,
    bbf: vec4f,
    fire: f32,
}

fn puff_uv(frame: u32, uv: vec2f, dims: vec2u) -> vec2f {
    let grid = vec2f(max(pyro.grid.x, 1.), max(pyro.grid.y, 1.));
    let inset = clamp(0.5 * grid / vec2f(dims), vec2f(0.015), vec2f(0.5));
    return flipbook_uv(frame, uv, u32(grid.x), u32(grid.y), inset);
}

// Two frames blended while each is pushed along its own light gradient, which hides the step.
fn smoke_puff(uv: vec2f, frame: f32) -> Puff {
    let n = u32(max(pyro.grid.x * pyro.grid.y, 1.));
    let i0 = u32(frame) % n;
    let i1 = (i0 + 1u) % n;
    let t = fract(frame);
    let dims = textureDimensions(smoke_rlt);
    let a = textureSampleLevel(smoke_rlt, pyro_sampler, puff_uv(i0, uv, dims), 0.);
    let b = textureSampleLevel(smoke_rlt, pyro_sampler, puff_uv(i1, uv, dims), 0.);
    let flow = 0.008 * (vec2f(a.r - a.g, 0.5 - a.b) + vec2f(b.r - b.g, 0.5 - b.b));
    let uv0 = puff_uv(i0, uv + t * flow, dims);
    let uv1 = puff_uv(i1, uv + (t - 1.) * flow, dims);
    return Puff(
        mix(textureSampleLevel(smoke_rlt, pyro_sampler, uv0, 0.), textureSampleLevel(smoke_rlt, pyro_sampler, uv1, 0.), t),
        mix(textureSampleLevel(smoke_bbf, pyro_sampler, uv0, 0.), textureSampleLevel(smoke_bbf, pyro_sampler, uv1, 0.), t),
        0.,
    );
}

fn fire_puff(uv: vec2f, frame: f32) -> Puff {
    let last = u32(max(pyro.grid.x * pyro.grid.y, 1.)) - 1u;
    let i0 = min(u32(frame), last);
    let t = fract(frame);
    let dims = textureDimensions(explo_rlt);
    let uv0 = puff_uv(i0, uv, dims);
    let uv1 = puff_uv(min(i0 + 1u, last), uv, dims);
    let fire = mix(textureSampleLevel(explo_fire, pyro_sampler, uv0, 0.), textureSampleLevel(explo_fire, pyro_sampler, uv1, 0.), t);
    return Puff(
        mix(textureSampleLevel(explo_rlt, pyro_sampler, uv0, 0.), textureSampleLevel(explo_rlt, pyro_sampler, uv1, 0.), t),
        mix(textureSampleLevel(explo_bbf, pyro_sampler, uv0, 0.), textureSampleLevel(explo_bbf, pyro_sampler, uv1, 0.), t),
        max(fire.r, max(fire.g, fire.b)),
    );
}

// A tumbling convex stone: seven random slabs cut by a parallel ray. xyz normal, w coverage.
fn stone(p: vec2f, seed: u32, angle: f32) -> vec4f {
    let normals = array<vec3f, 7>(
        vec3f(1., 0., 0.), vec3f(0., 1., 0.), vec3f(0., 0., 1.),
        vec3f(0.577, 0.577, 0.577), vec3f(-0.577, 0.577, 0.577), vec3f(0.577, -0.577, 0.577), vec3f(0.577, 0.577, -0.577),
    );
    let turn = tumble(seed, angle);
    // The eye looks down -z, so the visible face is the nearest exit toward +z.
    var front = 1e3;
    var rear = -1e3;
    var hit = vec3f(0., 0., 1.);
    for (var i = 0; i < 7; i++) {
        let lean = (vec3f(seeded(seed, 40u + u32(i)), seeded(seed, 50u + u32(i)), seeded(seed, 60u + u32(i))) - 0.5) * 0.7;
        let n = turn * normalize(normals[i] + lean);
        let half = mix(0.42, 0.86, seeded(seed, 30u + u32(i)));
        let o = dot(n.xy, p);
        let dz = select(min(n.z, -1e-4), max(n.z, 1e-4), n.z >= 0.);
        let a = (-half - o) / dz;
        let b = (half - o) / dz;
        rear = max(rear, min(a, b));
        if max(a, b) < front {
            front = max(a, b);
            hit = n * sign(dz);
        }
    }
    return vec4f(hit, front - rear);
}

// The eye adapts to a low sun, but not to coloured light on coloured dust: tinting twice turns
// brown earth orange.
fn adapted(day: vec3f) -> vec3f {
    return mix(vec3f(dot(day, vec3f(0.2126, 0.7152, 0.0722))), day, 0.6);
}

@fragment fn particle_fs(i: ParticleVary) -> Output {
    let sprite = i.ids.x;
    let seed = i.ids.y;
    let u = i.state.x;
    let z = distance_z(i.world);
    let scene_z = textureLoad(depths, vec2i(i.pos.xy), 0).g;
    let soft = select(max(i.state.w * 0.45, 0.06), 0.02, !soft_sprite(sprite));
    var alpha = i.state.y * clamp((scene_z - z) / soft, 0., 1.) * smoothstep(0.25, 1.1, z);
    let r = length(i.local);
    let to_eye = normalize(f.eye.xyz - i.world);
    let ambient = 0.5 * (i.above + i.below);
    let glow = i.tint.w;
    var radiance = vec3f(0.);
    var heat = 0.12;

    if soft_sprite(sprite) {
        if r >= 1. || alpha < 0.003 { discard; }
        let turn = vec2f(cos(i.shape.x), sin(i.shape.x));
        let q = vec2f(i.local.x * turn.x - i.local.y * turn.y, i.local.x * turn.y + i.local.y * turn.x);
        let uv = vec2f(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
        let frames = max(pyro.grid.x * pyro.grid.y, 1.);
        let start = seeded(seed, 25u);
        var puff: Puff;
        if sprite == SPRITE_FIRE {
            puff = fire_puff(uv, 5. + start * 5. + pow(u, 1.2) * i.shape.z * (frames - 14.));
        } else {
            puff = smoke_puff(uv, start * frames + u * 14.);
        }
        var cover = puff.rlt.a * (1. - smoothstep(0.62, 1., r));
        if sprite == SPRITE_DUST {
            // Powder thins by tearing: the faint parts vanish first.
            let tear = lattice_fbm(vec3f(q * 2.3, start * 60. + u * 1.3));
            cover = smoothstep(u * 0.55, u * 0.55 + 0.75, cover * (0.55 + 0.9 * tear));
        } else if sprite == SPRITE_MIST {
            cover *= 0.75;
        }
        alpha *= cover;
        if alpha < 0.004 { discard; }

        let right = vec3f(f.view[0].x, f.view[1].x, f.view[2].x);
        let up = vec3f(f.view[0].y, f.view[1].y, f.view[2].y);
        let back = vec3f(f.view[0].z, f.view[1].z, f.view[2].z);
        let tr = right * turn.x - up * turn.y;
        let tu = right * turn.y + up * turn.x;
        let into = mat3x3f(vec3f(tr.x, tu.x, back.x), vec3f(tr.y, tu.y, back.y), vec3f(tr.z, tu.z, back.z));
        let sun_way = eval_six_way(into * f.sun_dir.xyz, puff.rlt.rgb, puff.bbf.rgb);
        let up_way = eval_six_way(into * vec3f(0., 1., 0.), puff.rlt.rgb, puff.bbf.rgb);
        let down_way = eval_six_way(into * vec3f(0., -1., 0.), puff.rlt.rgb, puff.bbf.rgb);
        let lamp_way = eval_six_way(into * normalize(i.lamp_dir), puff.rlt.rgb, puff.bbf.rgb);
        // Thin edges pass light forward, which gives the bright rim against the sun.
        let forward = henyey_greenstein(dot(-to_eye, f.sun_dir.xyz), 0.62) * 3.14159;
        let thin = (1. - smoothstep(0.15, 0.8, cover)) * select(0.35, 0.9, sprite == SPRITE_MIST);
        let sun = i.sun * (1.35 * sun_way + 0.12 + forward * thin);
        let sky = i.above * (0.25 + up_way) + i.below * (0.25 + down_way);
        radiance = i.tint.rgb * (adapted(sun + sky * 0.62) + i.lamps * (1.2 * lamp_way + 0.12));
        heat = select(0.18, 0.1, sprite == SPRITE_MIST);
        if sprite == SPRITE_FIRE {
            let vein = lattice_fbm(i.world * 1.6 + vec3f(0., -f.eye.w * 2.2, start * 9.));
            let burn = clamp(pow(puff.fire, 0.8) * mix(0.35, 1.3, smoothstep(0.25, 0.75, vein)), 0., 1.);
            let kelvin = mix(1000., i.state.z, burn);
            radiance += kelvin_to_rgb(kelvin) * smoothstep(0.02, 0.35, burn) * glow;
            heat = mix(0.25, 0.96, burn);
        }
    } else if sprite == SPRITE_SPARK {
        // Round-ended streak, hottest at its head.
        let along = i.local.y * i.shape.y;
        let reach = max(abs(along) - (i.shape.y - 1.), 0.);
        let edge = length(vec2f(i.local.x, reach));
        let tail = clamp(i.local.y * 0.5 + 0.5, 0., 1.);
        let core = pow(max(1. - edge, 0.), 1.4);
        alpha *= core * mix(1., tail * tail, smoothstep(1.2, 4., i.shape.y));
        radiance = solid_glow(i.state.z * mix(0.8, 1., tail)) * glow;
        heat = 0.95;
    } else if sprite == SPRITE_EMBER {
        let flicker = 0.55 + 0.45 * sin(f.eye.w * mix(9., 23., seeded(seed, 26u)) + seeded(seed, 27u) * 6.28);
        alpha *= pow(max(1. - r, 0.), 1.5);
        radiance = solid_glow(i.state.z) * glow * flicker;
        heat = 0.9;
    } else if sprite == SPRITE_DROPLET {
        let edge = length(vec2f(i.local.x, i.local.y));
        alpha *= smoothstep(1., 0.4, edge);
        radiance = i.tint.rgb * (ambient * 1.1 + i.sun * (0.4 + 3. * henyey_greenstein(dot(-to_eye, f.sun_dir.xyz), 0.75)) + i.lamps * 0.6);
    } else {
        var n: vec3f;
        if sprite == SPRITE_CHUNK {
            let s = stone(i.local, seed, i.shape.x);
            alpha *= clamp(s.w / max(fwidth(s.w), 0.02), 0., 1.);
            let right = vec3f(f.view[0].x, f.view[1].x, f.view[2].x);
            let up = vec3f(f.view[0].y, f.view[1].y, f.view[2].y);
            let back = vec3f(f.view[0].z, f.view[1].z, f.view[2].z);
            n = normalize(right * s.x + up * s.y + back * s.z);
        } else {
            let turn = tumble(seed, i.shape.x);
            n = turn[2] * sign(dot(turn[2], to_eye));
            let torn = lattice_noise(vec3f(i.local * 1.7, f32(seed & 63u)));
            alpha *= smoothstep(0.02, 0.10, 0.62 + 0.38 * torn - r);
        }
        let grain = mix(0.78, 1.15, lattice_noise(vec3f(i.local * 5., f32(seed & 63u))));
        let day = i.sun * max(dot(n, f.sun_dir.xyz), 0.) + mix(i.below, i.above, n.y * 0.5 + 0.5);
        let light = adapted(day) + i.lamps * max(dot(n, normalize(i.lamp_dir)), 0.);
        radiance = i.tint.rgb * grain * light;
        if i.state.z > 0. { radiance += solid_glow(i.state.z) * glow; }
    }
    if alpha < 0.004 { discard; }
    if f.optics.x < 1.5 { radiance = radiance * i.clear + i.haze; }
    let fleeting = select(FLEETING, 0., soft_sprite(sprite));
    // Premultiplied, so hot gas and sparks add light over whatever they cover.
    return Output(vec4f(radiance * alpha, alpha), vec4f(heat * alpha, fleeting * alpha, 0., alpha));
}
