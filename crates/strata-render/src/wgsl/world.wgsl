struct Mat {
    color: vec4f,
    factors: vec4f,
    emission: vec4f,
    maps: vec4f,
    atlas: vec4f
}

@group(1) @binding(0) var<uniform> mat: Mat;
@group(1) @binding(1) var albedo: texture_2d<f32>;
@group(1) @binding(2) var normals: texture_2d<f32>;
@group(1) @binding(3) var mr: texture_2d<f32>;
@group(1) @binding(4) var occlusion: texture_2d<f32>;
@group(1) @binding(5) var emissive: texture_2d<f32>;
@group(1) @binding(6) var surf_sampler: sampler;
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
@group(2) @binding(3) var<storage, read> effects: array<Effect>;
@group(3) @binding(0) var shadow_map: texture_depth_2d;
@group(3) @binding(1) var pcf: sampler_comparison;
@group(3) @binding(2) var planar: texture_2d<f32>;
@group(3) @binding(3) var clamp_sampler: sampler;
@group(3) @binding(4) var depths: texture_2d<f32>;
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
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) local: vec3f,
    @location(2) n: vec3f,
    @location(3) t: vec4f,
    @location(4) uv: vec2f,
    @location(5) ao: f32,
    @location(6) @interpolate(flat) index: u32,
    @location(7) local_n: vec3f,
    @location(8) accent: f32
}

fn transform(p: Pose, v: vec3f) -> vec3f {
    let h = vec4f(v, 1);
    return vec3f(dot(p.r0, h), dot(p.r1, h), dot(p.r2, h));
}

@vertex fn mesh(v: Vertex, @builtin(instance_index) i: u32) -> Vary {
    let p = poses[i];
    let w = transform(p, v.pos);
    let m = transpose(mat3x3f(p.r0.xyz, p.r1.xyz, p.r2.xyz));
    let adj = mat3x3f(cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1]));
    let s = sign(determinant(m));
    let n = normalize(adj*v.normal)*s;
    let t = m*v.tangent.xyz;
    return Vary(f.vp*vec4f(w, 1), w, v.pos, n, vec4f(normalize(t-n*dot(n, t)), v.tangent.w*s), v.uv, v.surface.x, i, v.normal, v.surface.y);
}

@vertex fn shadow_vertex(v: Vertex, @builtin(instance_index) i: u32) -> @builtin(position) vec4f {
    return f.shadow*vec4f(transform(poses[i], v.pos), 1);
}

struct Output {
    @location(0) color: vec4f,
    @location(1) aux: vec4f
}

fn distance_z(world: vec3f) -> f32 {
    return -(f.view*vec4f(world, 1)).z;
}

fn output(c: vec3f, heat: f32, z: f32, a: f32) -> Output {
    return Output(vec4f(c, a), vec4f(heat, z, 0, a));
}

@group(3) @binding(5) var lattice: texture_3d<f32>;
fn lattice_noise(p: vec3f) -> f32 {
    let u = fract(p);
    let cell = vec3f(vec3u(vec3i(floor(p))) & vec3u(63u));
    return textureSampleLevel(lattice, clamp_sampler, (cell + u*u*(3.-2.*u) + 0.5)/65., 0.).r;
}

fn lattice_fbm(p: vec3f) -> f32 {
    return 0.55*lattice_noise(p)+0.28*lattice_noise(p*2.08+4.)+0.17*lattice_noise(p*4.23+11.);
}
