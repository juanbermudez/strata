// Shared by the particle simulation and draw modules.
struct Particle {
    position: vec3f,
    age: f32,
    velocity: vec3f,
    life: f32,
    tint: vec3f,
    size: f32,
    angle: f32,
    floor_y: f32,
    seed: u32,
    def: u32,
}

struct ParticleDef {
    kind: vec4u,
    life_speed: vec4f,
    birth: vec4f,
    motion: vec4f,
    contact: vec4f,
    color: vec4f,
    color_end: vec4f,
    heat: vec4f,
    misc: vec4f,
    size_curve: array<vec4f, 2>,
    opacity_curve: array<vec4f, 2>,
}

const SPRITE_DUST: u32 = 0u;
const SPRITE_SMOKE: u32 = 1u;
const SPRITE_FIRE: u32 = 2u;
const SPRITE_SPARK: u32 = 3u;
const SPRITE_EMBER: u32 = 4u;
const SPRITE_CHUNK: u32 = 5u;
const SPRITE_FLAKE: u32 = 6u;
const SPRITE_MIST: u32 = 7u;
const SPRITE_DROPLET: u32 = 8u;

@group(1) @binding(10) var<storage, read> defs: array<ParticleDef>;

fn curve8(c: array<vec4f, 2>, u: f32) -> f32 {
    var keys = c;
    let x = clamp(u, 0., 1.) * 7.;
    let i = min(u32(x), 6u);
    let j = i + 1u;
    return mix(keys[i / 4u][i % 4u], keys[j / 4u][j % 4u], x - f32(i));
}

fn pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// A birth-stable random number per particle and purpose.
fn seeded(seed: u32, salt: u32) -> f32 {
    return f32(pcg(seed ^ (salt * 0x9e3779b9u)) >> 8u) / 16777216.;
}

fn soft_sprite(sprite: u32) -> bool {
    return sprite <= SPRITE_FIRE || sprite == SPRITE_MIST;
}
