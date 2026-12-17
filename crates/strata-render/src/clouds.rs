//! Fly-through volumetric clouds in a flat altitude shell.
//!
//! The camera may sit below, inside or above the shell `[base_altitude_m, top_altitude_m]`
//! (altitude is world +Y). The view ray is clipped to the shell and marched with
//! `step_count` midpoint samples. Each sample takes `q = exp(-extinction * density * ds)`,
//! adds `T * (1 - q) * S` and multiplies `T` by `q`. The source term `S` is the sun's
//! Beer-Powder transmittance from a six-step light march times a dual-lobe
//! Henyey-Greenstein phase function. Marching stops early once `T < 0.01`.
//!
//! The CPU functions and [`WGSL_VOLUMETRIC_CLOUDS_SHADER`] use the same integer hash, noise
//! and constants, so the CPU path is a reference for the shader.

use bytemuck::{Pod, Zeroable};
use glam::Vec3;

/// World-space frequency of the base shape noise (one cell per 1.5 km).
pub const CLOUD_NOISE_FREQUENCY: f32 = 1.0 / 1500.0;
/// Longest distance marched through the shell, for near-horizontal rays.
pub const CLOUD_MAX_MARCH_M: f32 = 60_000.0;
/// Light-march samples toward the sun per view sample.
pub const CLOUD_LIGHT_STEPS: u32 = 6;
/// Weight of the backward Henyey-Greenstein lobe.
pub const CLOUD_BACK_LOBE_WEIGHT: f32 = 0.3;
const EARLY_OUT_TRANSMITTANCE: f32 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct VolumetricCloudConfig {
    pub base_altitude_m: f32,
    pub top_altitude_m: f32,
    /// Fraction of the sky covered, `0..1`. Zero disables clouds exactly.
    pub coverage: f32,
    pub density_scale: f32,
    /// Extra coverage near the shell top (`0..1`), which widens tops into anvils.
    pub anvil_bias: f32,
    /// Extinction per metre at density 1.
    pub extinction: f32,
    /// Forward lobe asymmetry `g`, `0..1`.
    pub hg_forward: f32,
    /// Backward lobe asymmetry magnitude; the lobe uses `-hg_backward`.
    pub hg_backward: f32,
    /// Wind velocity in metres per second; the noise field scrolls with it.
    pub wind_velocity: [f32; 3],
    /// History weight for the temporal resolve, `0..1`.
    pub temporal_blend: f32,
    pub step_count: u32,
}

impl Default for VolumetricCloudConfig {
    fn default() -> Self {
        Self {
            base_altitude_m: 1500.0,
            top_altitude_m: 4000.0,
            coverage: 0.5,
            density_scale: 1.0,
            anvil_bias: 0.2,
            extinction: 0.004,
            hg_forward: 0.8,
            hg_backward: 0.3,
            wind_velocity: [10.0, 0.0, 4.0],
            temporal_blend: 0.9,
            step_count: 48,
        }
    }
}

impl VolumetricCloudConfig {
    pub fn uniform(&self, sun_dir: [f32; 3], time_s: f32, frame: u32) -> VolumetricCloudUniform80B {
        let sun = Vec3::from_array(sun_dir).normalize_or_zero();
        VolumetricCloudUniform80B {
            shell: [
                self.base_altitude_m,
                self.top_altitude_m,
                self.coverage,
                self.density_scale,
            ],
            shape: [
                self.anvil_bias,
                self.extinction,
                self.hg_forward,
                self.hg_backward,
            ],
            wind_time: [
                self.wind_velocity[0],
                self.wind_velocity[1],
                self.wind_velocity[2],
                time_s,
            ],
            sun_blend: [sun.x, sun.y, sun.z, self.temporal_blend],
            steps: [self.step_count, CLOUD_LIGHT_STEPS, frame, 0],
        }
    }
}

/// Uniform block of [`WGSL_VOLUMETRIC_CLOUDS_SHADER`] (binding 0).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct VolumetricCloudUniform80B {
    /// Base altitude, top altitude, coverage, density scale.
    pub shell: [f32; 4],
    /// Anvil bias, extinction, forward g, backward g.
    pub shape: [f32; 4],
    /// Wind velocity and time in seconds.
    pub wind_time: [f32; 4],
    /// Direction toward the sun and temporal blend.
    pub sun_blend: [f32; 4],
    /// View steps, light steps, frame index, reserved.
    pub steps: [u32; 4],
}

/// Camera block of [`WGSL_VOLUMETRIC_CLOUDS_SHADER`] (binding 1).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CloudCameraUniform96B {
    pub inv_view_proj: [[f32; 4]; 4],
    pub eye: [f32; 4],
    /// Width, height, 1/width, 1/height.
    pub screen: [f32; 4],
}

/// Result of one view-ray march.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudMarchSample {
    /// Fraction of background light that passes through, `0..1`.
    pub transmittance: f32,
    /// Single-scattered sunlight per unit sun radiance.
    pub in_scatter: f32,
    /// Distance along the ray where it enters and leaves the shell. Both are `0.0` for a
    /// ray that misses.
    pub entry_m: f32,
    pub exit_m: f32,
    /// View samples taken before the early-out.
    pub steps: u32,
}

fn hash3(x: i32, y: i32, z: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ (z as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    (h >> 8) as f32 / 16_777_216.0
}

fn value_noise(p: Vec3) -> f32 {
    let i = p.floor();
    let f = p - i;
    let u = f * f * (Vec3::splat(3.0) - 2.0 * f);
    let (x, y, z) = (i.x as i32, i.y as i32, i.z as i32);
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let x00 = lerp(hash3(x, y, z), hash3(x + 1, y, z), u.x);
    let x10 = lerp(hash3(x, y + 1, z), hash3(x + 1, y + 1, z), u.x);
    let x01 = lerp(hash3(x, y, z + 1), hash3(x + 1, y, z + 1), u.x);
    let x11 = lerp(hash3(x, y + 1, z + 1), hash3(x + 1, y + 1, z + 1), u.x);
    lerp(lerp(x00, x10, u.y), lerp(x01, x11, u.y), u.z)
}

fn fbm(p: Vec3) -> f32 {
    (0.5 * value_noise(p) + 0.25 * value_noise(p * 2.03) + 0.125 * value_noise(p * 4.01)) / 0.875
}

fn saturate(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = saturate((x - e0) / (e1 - e0));
    t * t * (3.0 - 2.0 * t)
}

/// Henyey-Greenstein phase for cosine `mu` and asymmetry `g`.
pub fn henyey_greenstein(mu: f32, g: f32) -> f32 {
    let g2 = g * g;
    (1.0 - g2) / (4.0 * std::f32::consts::PI * (1.0 + g2 - 2.0 * g * mu).powf(1.5))
}

/// Cloud density at world position `p` (metres, +Y up) at time `time_s`.
pub fn sample_cloud_density_cpu(cfg: &VolumetricCloudConfig, p: [f32; 3], time_s: f32) -> f32 {
    let thickness = cfg.top_altitude_m - cfg.base_altitude_m;
    if cfg.coverage <= 0.0 || cfg.density_scale <= 0.0 || thickness <= 0.0 {
        return 0.0;
    }
    let p = Vec3::from_array(p);
    let h = (p.y - cfg.base_altitude_m) / thickness;
    if h <= 0.0 || h >= 1.0 {
        return 0.0;
    }
    let rounding = saturate(h / 0.12) * saturate((1.0 - h) / 0.25);
    let anvil = smoothstep(0.55, 1.0, h) * cfg.anvil_bias;
    let coverage = saturate(cfg.coverage * (1.0 + anvil));
    let q = (p - Vec3::from_array(cfg.wind_velocity) * time_s) * CLOUD_NOISE_FREQUENCY;
    let shaped = saturate((fbm(q) - (1.0 - coverage)) / coverage.max(1e-3));
    shaped * rounding * cfg.density_scale
}

/// Clip a ray to the altitude shell. Returns `[t_enter, t_exit]` with `t_enter >= 0`.
pub fn cloud_shell_interval(
    cfg: &VolumetricCloudConfig,
    eye: [f32; 3],
    dir: [f32; 3],
) -> Option<(f32, f32)> {
    let (y, dy) = (eye[1], dir[1]);
    let (lo, hi) = (cfg.base_altitude_m, cfg.top_altitude_m);
    if dy.abs() < 1e-6 {
        return (y > lo && y < hi).then_some((0.0, CLOUD_MAX_MARCH_M));
    }
    let a = (lo - y) / dy;
    let b = (hi - y) / dy;
    let t0 = a.min(b).max(0.0);
    let t1 = a.max(b).min(CLOUD_MAX_MARCH_M);
    (t1 > t0).then_some((t0, t1))
}

fn sun_light(cfg: &VolumetricCloudConfig, p: Vec3, sun: Vec3, time_s: f32) -> f32 {
    let step = (cfg.top_altitude_m - cfg.base_altitude_m) / (2.0 * CLOUD_LIGHT_STEPS as f32);
    let mut optical_depth = 0.0;
    for i in 0..CLOUD_LIGHT_STEPS {
        let s = p + sun * ((i as f32 + 0.5) * step);
        optical_depth +=
            sample_cloud_density_cpu(cfg, s.to_array(), time_s) * cfg.extinction * step;
    }
    let beer = (-optical_depth).exp();
    let powder = 1.0 - (-2.0 * optical_depth).exp();
    beer * (0.5 + 0.5 * powder)
}

/// March one view ray through the shell. `dir` and `sun_dir` need not be normalized.
pub fn march_cloud_transmittance_cpu(
    cfg: &VolumetricCloudConfig,
    eye: [f32; 3],
    dir: [f32; 3],
    sun_dir: [f32; 3],
    time_s: f32,
) -> CloudMarchSample {
    let d = Vec3::from_array(dir).normalize_or_zero();
    let miss = CloudMarchSample {
        transmittance: 1.0,
        in_scatter: 0.0,
        entry_m: 0.0,
        exit_m: 0.0,
        steps: 0,
    };
    let Some((t0, t1)) = cloud_shell_interval(cfg, eye, d.to_array()) else {
        return miss;
    };
    let sun = Vec3::from_array(sun_dir).normalize_or_zero();
    let mu = d.dot(sun);
    let phase = henyey_greenstein(mu, cfg.hg_forward) * (1.0 - CLOUD_BACK_LOBE_WEIGHT)
        + henyey_greenstein(mu, -cfg.hg_backward) * CLOUD_BACK_LOBE_WEIGHT;
    let n = cfg.step_count.max(1);
    let dt = (t1 - t0) / n as f32;
    let e = Vec3::from_array(eye);
    let mut transmittance = 1.0f32;
    let mut in_scatter = 0.0f32;
    let mut steps = 0;
    for i in 0..n {
        if transmittance < EARLY_OUT_TRANSMITTANCE {
            break;
        }
        steps += 1;
        let p = e + d * (t0 + (i as f32 + 0.5) * dt);
        let density = sample_cloud_density_cpu(cfg, p.to_array(), time_s);
        if density <= 0.0 {
            continue;
        }
        let q = (-cfg.extinction * density * dt).exp();
        in_scatter += transmittance * (1.0 - q) * sun_light(cfg, p, sun, time_s) * phase;
        transmittance *= q;
    }
    CloudMarchSample {
        transmittance,
        in_scatter,
        entry_m: t0,
        exit_m: t1,
        steps,
    }
}

/// Per-pixel cloud raymarch with a temporal resolve. Output texels hold the in-scattered
/// sunlight in RGB and transmittance in A, blended with `history` by `temporal_blend`.
pub const WGSL_VOLUMETRIC_CLOUDS_SHADER: &str = r#"
struct CloudParams {
    shell: vec4<f32>,
    shape: vec4<f32>,
    wind_time: vec4<f32>,
    sun_blend: vec4<f32>,
    steps: vec4<u32>,
}

struct CloudCamera {
    inv_view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    screen: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: CloudParams;
@group(0) @binding(1) var<uniform> camera: CloudCamera;
@group(0) @binding(2) var history: texture_2d<f32>;
@group(0) @binding(3) var out_clouds: texture_storage_2d<rgba16float, write>;

const NOISE_FREQUENCY: f32 = 0.00066666666;
const MAX_MARCH_M: f32 = 60000.0;
const BACK_LOBE_WEIGHT: f32 = 0.3;
const PI: f32 = 3.14159265;

fn hash3(c: vec3<i32>) -> f32 {
    var h = (bitcast<u32>(c.x) * 0x8da6b343u) ^ (bitcast<u32>(c.y) * 0xd8163841u) ^ (bitcast<u32>(c.z) * 0xcb1ab31fu);
    h ^= h >> 15u;
    h *= 0x2c1b3c6du;
    h ^= h >> 12u;
    h *= 0x297a2d39u;
    h ^= h >> 15u;
    return f32(h >> 8u) / 16777216.0;
}

fn value_noise(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = p - i;
    let u = f * f * (vec3<f32>(3.0) - 2.0 * f);
    let c = vec3<i32>(i);
    let x00 = mix(hash3(c), hash3(c + vec3<i32>(1, 0, 0)), u.x);
    let x10 = mix(hash3(c + vec3<i32>(0, 1, 0)), hash3(c + vec3<i32>(1, 1, 0)), u.x);
    let x01 = mix(hash3(c + vec3<i32>(0, 0, 1)), hash3(c + vec3<i32>(1, 0, 1)), u.x);
    let x11 = mix(hash3(c + vec3<i32>(0, 1, 1)), hash3(c + vec3<i32>(1, 1, 1)), u.x);
    return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}

fn fbm(p: vec3<f32>) -> f32 {
    return (0.5 * value_noise(p) + 0.25 * value_noise(p * 2.03) + 0.125 * value_noise(p * 4.01)) / 0.875;
}

fn density(p: vec3<f32>) -> f32 {
    let base = params.shell.x;
    let thickness = params.shell.y - base;
    let coverage_in = params.shell.z;
    if (coverage_in <= 0.0 || params.shell.w <= 0.0 || thickness <= 0.0) {
        return 0.0;
    }
    let h = (p.y - base) / thickness;
    if (h <= 0.0 || h >= 1.0) {
        return 0.0;
    }
    let rounding = saturate(h / 0.12) * saturate((1.0 - h) / 0.25);
    let anvil = smoothstep(0.55, 1.0, h) * params.shape.x;
    let coverage = saturate(coverage_in * (1.0 + anvil));
    let q = (p - params.wind_time.xyz * params.wind_time.w) * NOISE_FREQUENCY;
    let shaped = saturate((fbm(q) - (1.0 - coverage)) / max(coverage, 1e-3));
    return shaped * rounding * params.shell.w;
}

fn hg(mu: f32, g: f32) -> f32 {
    let g2 = g * g;
    return (1.0 - g2) / (4.0 * PI * pow(1.0 + g2 - 2.0 * g * mu, 1.5));
}

fn sun_light(p: vec3<f32>, sun: vec3<f32>) -> f32 {
    let light_steps = params.steps.y;
    let step = (params.shell.y - params.shell.x) / (2.0 * f32(light_steps));
    var optical_depth = 0.0;
    for (var i = 0u; i < light_steps; i++) {
        optical_depth += density(p + sun * ((f32(i) + 0.5) * step)) * params.shape.y * step;
    }
    let beer = exp(-optical_depth);
    let powder = 1.0 - exp(-2.0 * optical_depth);
    return beer * (0.5 + 0.5 * powder);
}

// x = in-scatter, y = transmittance.
fn march(eye: vec3<f32>, d: vec3<f32>) -> vec2<f32> {
    let lo = params.shell.x;
    let hi = params.shell.y;
    var t0 = 0.0;
    var t1 = 0.0;
    if (abs(d.y) < 1e-6) {
        if (eye.y <= lo || eye.y >= hi) {
            return vec2<f32>(0.0, 1.0);
        }
        t1 = MAX_MARCH_M;
    } else {
        let a = (lo - eye.y) / d.y;
        let b = (hi - eye.y) / d.y;
        t0 = max(min(a, b), 0.0);
        t1 = min(max(a, b), MAX_MARCH_M);
        if (t1 <= t0) {
            return vec2<f32>(0.0, 1.0);
        }
    }
    let sun = normalize(params.sun_blend.xyz);
    let mu = dot(d, sun);
    let phase = hg(mu, params.shape.z) * (1.0 - BACK_LOBE_WEIGHT) + hg(mu, -params.shape.w) * BACK_LOBE_WEIGHT;
    let n = max(params.steps.x, 1u);
    let dt = (t1 - t0) / f32(n);
    var transmittance = 1.0;
    var in_scatter = 0.0;
    for (var i = 0u; i < n; i++) {
        if (transmittance < 0.01) {
            break;
        }
        let p = eye + d * (t0 + (f32(i) + 0.5) * dt);
        let rho = density(p);
        if (rho <= 0.0) {
            continue;
        }
        let q = exp(-params.shape.y * rho * dt);
        in_scatter += transmittance * (1.0 - q) * sun_light(p, sun) * phase;
        transmittance *= q;
    }
    return vec2<f32>(in_scatter, transmittance);
}

@compute @workgroup_size(8, 8)
fn march_clouds(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(out_clouds);
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    let px = vec2<f32>(gid.xy) + vec2<f32>(0.5);
    let ndc = vec2<f32>(px.x * camera.screen.z * 2.0 - 1.0, 1.0 - px.y * camera.screen.w * 2.0);
    let far = camera.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);
    let dir = normalize(far.xyz / far.w - camera.eye.xyz);
    let r = march(camera.eye.xyz, dir);
    let current = vec4<f32>(vec3<f32>(r.x), r.y);
    let previous = textureLoad(history, vec2<i32>(gid.xy), 0);
    textureStore(out_clouds, gid.xy, mix(current, previous, params.sun_blend.w));
}
"#;
