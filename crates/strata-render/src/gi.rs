//! Diffuse global illumination: radiance cascades with an analytical SDF fallback.
//!
//! Each cascade traces one distance interval. Cascade `i` doubles the probe spacing of
//! cascade `i - 1` and quadruples its directions, and its interval starts where the
//! previous one ends and is four times longer. Directions use an octahedral layout of
//! `side x side` texels, so every direction texel of cascade `i` has exactly 2 x 2
//! children in cascade `i + 1`. Intervals compose front to back as
//! `(L_near + T_near * L_far, T_near * T_far)`.
//!
//! Rays hit two kinds of geometry. On screen they hit the depth buffer and take the
//! scene colour. Everywhere, including off screen, they hit up to
//! [`RADIANCE_CASCADES_MAX_BOXES`] analytical [`SdfOccluderBox48B`] primitives, whose hit
//! radiance is `emissive + albedo * ambient_radiance`. Rays that miss return zero, and
//! the environment term stays with the existing image-based lighting.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec2, Vec3};

/// Most occluder boxes one volume packs for the GPU.
pub const RADIANCE_CASCADES_MAX_BOXES: usize = 256;
const SDF_HIT_EPSILON: f32 = 1e-3;
const MAX_MARCH_STEPS: u32 = 128;

/// Cascade layout and bounce strength.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RadianceCascadeConfig {
    pub cascade_count: u32,
    /// Screen-space distance between cascade 0 probes.
    pub base_probe_spacing_px: u32,
    /// Directions per cascade 0 probe. Must be a perfect square (octahedral layout).
    pub base_ray_dirs: u32,
    /// Cascade 0 interval, in world metres.
    pub base_interval_start: f32,
    pub base_interval_end: f32,
    /// Rays farther than this from the origin stop marching and miss.
    pub sdf_world_extent: f32,
    /// Scale applied to gathered irradiance.
    pub bounce_intensity: f32,
}

impl Default for RadianceCascadeConfig {
    fn default() -> Self {
        Self {
            cascade_count: 4,
            base_probe_spacing_px: 8,
            base_ray_dirs: 4,
            base_interval_start: 0.0,
            base_interval_end: 0.5,
            sdf_world_extent: 256.0,
            bounce_intensity: 1.0,
        }
    }
}

impl RadianceCascadeConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=8).contains(&self.cascade_count) {
            return Err(format!(
                "cascade_count {} must be in 1..=8",
                self.cascade_count
            ));
        }
        let side = (self.base_ray_dirs as f32).sqrt() as u32;
        if self.base_ray_dirs == 0 || side * side != self.base_ray_dirs {
            return Err(format!(
                "base_ray_dirs {} must be a nonzero perfect square",
                self.base_ray_dirs
            ));
        }
        if self.base_probe_spacing_px == 0 {
            return Err("base_probe_spacing_px must be nonzero".into());
        }
        if !(self.base_interval_start >= 0.0 && self.base_interval_end > self.base_interval_start) {
            return Err(format!(
                "interval [{}, {}] must satisfy 0 <= start < end",
                self.base_interval_start, self.base_interval_end
            ));
        }
        if self.sdf_world_extent <= 0.0 {
            return Err("sdf_world_extent must be positive".into());
        }
        Ok(())
    }

    /// Octahedral direction texels per side in cascade `level`.
    pub fn dirs_per_side(&self, level: u32) -> u32 {
        ((self.base_ray_dirs as f32).sqrt() as u32) << level
    }

    /// World-space `[start, end]` of cascade `level`.
    pub fn interval(&self, level: u32) -> (f32, f32) {
        let base_len = self.base_interval_end - self.base_interval_start;
        let mut start = self.base_interval_start;
        let mut len = base_len;
        for _ in 0..level {
            start += len;
            len *= 4.0;
        }
        (start, start + len)
    }
}

/// Analytical occluder: a box rotated about +Y, with albedo and emitted radiance.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SdfOccluderBox48B {
    pub center: [f32; 3],
    /// Rotation about +Y, in radians.
    pub yaw: f32,
    pub half_extents: [f32; 3],
    /// Albedo as packed RGBA8 unorm (red in the low byte), as WGSL `unpack4x8unorm` reads it.
    pub albedo_rgba8: u32,
    pub emissive: [f32; 3],
    pub flags: u32,
}

impl SdfOccluderBox48B {
    pub fn new(
        center: [f32; 3],
        half_extents: [f32; 3],
        yaw: f32,
        albedo: [f32; 3],
        emissive: [f32; 3],
    ) -> Self {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        Self {
            center,
            yaw,
            half_extents,
            albedo_rgba8: q(albedo[0]) | q(albedo[1]) << 8 | q(albedo[2]) << 16 | 255 << 24,
            emissive,
            flags: 0,
        }
    }

    pub fn albedo(&self) -> Vec3 {
        let c = |s: u32| ((self.albedo_rgba8 >> s) & 0xff) as f32 / 255.0;
        Vec3::new(c(0), c(8), c(16))
    }

    /// Signed distance from `p` to the box surface.
    pub fn distance(&self, p: Vec3) -> f32 {
        let d = p - Vec3::from_array(self.center);
        let (s, c) = self.yaw.sin_cos();
        let local = Vec3::new(c * d.x - s * d.z, d.y, s * d.x + c * d.z);
        let q = local.abs() - Vec3::from_array(self.half_extents);
        q.max(Vec3::ZERO).length() + q.max_element().min(0.0)
    }
}

/// Per-cascade descriptor for the host and the trace dispatch.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CascadeLevelGpu {
    pub probe_grid: [u32; 2],
    pub probe_spacing_px: u32,
    pub ray_dirs: u32,
    pub interval_start: f32,
    pub interval_end: f32,
    pub dirs_per_side: u32,
    pub cascade_index: u32,
}

impl CascadeLevelGpu {
    /// Size of this cascade's radiance/transmittance texture.
    pub fn texture_size(&self) -> [u32; 2] {
        [
            self.probe_grid[0] * self.dirs_per_side,
            self.probe_grid[1] * self.dirs_per_side,
        ]
    }
}

/// Uniform block of [`WGSL_RADIANCE_CASCADES_SHADER`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct RadianceCascadeUniform224B {
    pub view_proj: [[f32; 4]; 4],
    pub inv_view_proj: [[f32; 4]; 4],
    /// Eye position, then `sdf_world_extent`.
    pub eye_extent: [f32; 4],
    /// Width, height, 1/width, 1/height.
    pub screen: [f32; 4],
    /// Cascade index, cascade count, ray directions, probe spacing in pixels.
    pub level: [u32; 4],
    /// Probe grid width and height, box count, direction texels per side.
    pub grid: [u32; 4],
    /// Interval start and end, bounce intensity, screen hit thickness in metres.
    pub interval: [f32; 4],
    /// Ambient radiance that lights box albedo, then a reserved value.
    pub ambient: [f32; 4],
}

/// Cascade configuration plus the packed SDF scene.
#[derive(Clone, Debug, PartialEq)]
pub struct RadianceCascadesVolume {
    pub config: RadianceCascadeConfig,
    boxes: Vec<SdfOccluderBox48B>,
    pub ambient_radiance: [f32; 3],
    /// Depth tolerance for screen-space hits, in metres.
    pub screen_thickness_m: f32,
}

impl RadianceCascadesVolume {
    pub fn new(config: RadianceCascadeConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            config,
            boxes: Vec::new(),
            ambient_radiance: [0.0; 3],
            screen_thickness_m: 0.5,
        })
    }

    pub fn push_box(&mut self, b: SdfOccluderBox48B) -> Result<(), String> {
        if self.boxes.len() >= RADIANCE_CASCADES_MAX_BOXES {
            return Err(format!(
                "SDF scene is full ({RADIANCE_CASCADES_MAX_BOXES} boxes)"
            ));
        }
        self.boxes.push(b);
        Ok(())
    }

    pub fn clear_boxes(&mut self) {
        self.boxes.clear();
    }

    /// Boxes in GPU order, for the storage buffer at binding 3.
    pub fn packed_boxes(&self) -> &[SdfOccluderBox48B] {
        &self.boxes
    }

    pub fn cascade_levels(&self, screen_w: u32, screen_h: u32) -> Vec<CascadeLevelGpu> {
        (0..self.config.cascade_count)
            .map(|i| {
                let spacing = self.config.base_probe_spacing_px << i;
                let side = self.config.dirs_per_side(i);
                let (start, end) = self.config.interval(i);
                CascadeLevelGpu {
                    probe_grid: [screen_w.div_ceil(spacing), screen_h.div_ceil(spacing)],
                    probe_spacing_px: spacing,
                    ray_dirs: side * side,
                    interval_start: start,
                    interval_end: end,
                    dirs_per_side: side,
                    cascade_index: i,
                }
            })
            .collect()
    }

    /// Uniform for tracing `level`. Dispatch cascades from coarsest to finest.
    pub fn uniform(
        &self,
        level: &CascadeLevelGpu,
        view_proj: Mat4,
        eye: Vec3,
        screen: [u32; 2],
    ) -> RadianceCascadeUniform224B {
        let [w, h] = screen.map(|v| v as f32);
        RadianceCascadeUniform224B {
            view_proj: view_proj.to_cols_array_2d(),
            inv_view_proj: view_proj.inverse().to_cols_array_2d(),
            eye_extent: eye.extend(self.config.sdf_world_extent).to_array(),
            screen: [w, h, 1.0 / w, 1.0 / h],
            level: [
                level.cascade_index,
                self.config.cascade_count,
                level.ray_dirs,
                level.probe_spacing_px,
            ],
            grid: [
                level.probe_grid[0],
                level.probe_grid[1],
                self.boxes.len() as u32,
                level.dirs_per_side,
            ],
            interval: [
                level.interval_start,
                level.interval_end,
                self.config.bounce_intensity,
                self.screen_thickness_m,
            ],
            ambient: [
                self.ambient_radiance[0],
                self.ambient_radiance[1],
                self.ambient_radiance[2],
                0.0,
            ],
        }
    }

    /// Distance to the nearest box and its index.
    pub fn scene_distance(&self, p: Vec3) -> (f32, Option<usize>) {
        self.boxes
            .iter()
            .enumerate()
            .map(|(i, b)| (b.distance(p), Some(i)))
            .fold((f32::MAX, None), |a, b| if b.0 < a.0 { b } else { a })
    }

    fn box_radiance(&self, i: usize) -> Vec3 {
        let b = &self.boxes[i];
        Vec3::from_array(b.emissive) + b.albedo() * Vec3::from_array(self.ambient_radiance)
    }

    /// Sphere-trace one interval. Returns radiance and transmittance (0 on a hit).
    pub fn march_interval(&self, origin: Vec3, dir: Vec3, start: f32, end: f32) -> (Vec3, f32) {
        let min_step = ((end - start) / 64.0).max(0.01);
        let mut t = start;
        for _ in 0..MAX_MARCH_STEPS {
            if t > end {
                break;
            }
            let p = origin + dir * t;
            if p.length() > self.config.sdf_world_extent {
                break;
            }
            let (dist, hit) = self.scene_distance(p);
            if let (true, Some(i)) = (dist < SDF_HIT_EPSILON, hit) {
                return (self.box_radiance(i), 0.0);
            }
            t += dist.max(min_step);
        }
        (Vec3::ZERO, 1.0)
    }

    /// CPU reference: irradiance arriving at `position` on a surface facing `normal`,
    /// scaled by `bounce_intensity`.
    ///
    /// Every cascade is evaluated at the query point (no spatial probe interpolation).
    /// Each finest-cascade direction composes its ancestors' intervals front to back, so
    /// the cosine integral runs at the finest angular resolution.
    pub fn evaluate_probe_irradiance(&self, position: [f32; 3], normal: [f32; 3]) -> [f32; 3] {
        let p = Vec3::from_array(position);
        let n = Vec3::from_array(normal).normalize_or_zero();
        let origin = p + n * 0.01;
        let count = self.config.cascade_count;
        let intervals: Vec<Vec<(Vec3, f32)>> = (0..count)
            .map(|level| {
                let side = self.config.dirs_per_side(level);
                let (start, end) = self.config.interval(level);
                (0..side * side)
                    .map(|k| {
                        let dir = oct_texel_dir(k % side, k / side, side);
                        self.march_interval(origin, dir, start, end)
                    })
                    .collect()
            })
            .collect();
        let leaf = count - 1;
        let side = self.config.dirs_per_side(leaf);
        let mut sum = Vec3::ZERO;
        let mut weight_total = 0.0f32;
        for v in 0..side {
            for u in 0..side {
                let (dir, w) = oct_texel_dir_weight(u, v, side);
                weight_total += w;
                let cos = n.dot(dir);
                if cos <= 0.0 {
                    continue;
                }
                let mut radiance = Vec3::ZERO;
                let mut transmittance = 1.0f32;
                for (level, samples) in intervals.iter().enumerate() {
                    let shift = leaf - level as u32;
                    let level_side = side >> shift;
                    let (l, t) = samples[((v >> shift) * level_side + (u >> shift)) as usize];
                    radiance += transmittance * l;
                    transmittance *= t;
                }
                sum += radiance * cos * w;
            }
        }
        let irradiance =
            sum * (4.0 * std::f32::consts::PI / weight_total) * self.config.bounce_intensity;
        irradiance.to_array()
    }
}

/// Unit direction of octahedral texel `(u, v)` on a `side x side` map.
pub fn oct_texel_dir(u: u32, v: u32, side: u32) -> Vec3 {
    oct_texel_dir_weight(u, v, side).0
}

/// Direction of an octahedral texel and its relative solid angle, `1 / |p|^3`, where `p`
/// is the unnormalized point on the octahedron.
fn oct_texel_dir_weight(u: u32, v: u32, side: u32) -> (Vec3, f32) {
    let uv = (Vec2::new(u as f32, v as f32) + 0.5) / side as f32;
    let f = uv * 2.0 - 1.0;
    let mut n = Vec3::new(f.x, f.y, 1.0 - f.x.abs() - f.y.abs());
    let t = (-n.z).max(0.0);
    n.x += if n.x >= 0.0 { -t } else { t };
    n.y += if n.y >= 0.0 { -t } else { t };
    let len = n.length();
    (n / len, 1.0 / (len * len * len))
}

/// Radiance cascade trace and merge. Dispatch `trace_cascade` once per cascade, coarsest
/// first, over the cascade texture (`probe_grid * dirs_per_side` texels). `coarse` is the
/// merged output of cascade `i + 1` (ignored for the coarsest cascade). Each texel stores
/// RGB radiance and transmittance; the cascade 0 texture is the merged radiance field.
pub const WGSL_RADIANCE_CASCADES_SHADER: &str = r#"
struct RcUniform {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    eye_extent: vec4<f32>,
    screen: vec4<f32>,
    level: vec4<u32>,
    grid: vec4<u32>,
    interval: vec4<f32>,
    ambient: vec4<f32>,
}

struct SdfBox {
    center: vec3<f32>,
    yaw: f32,
    half_extents: vec3<f32>,
    albedo: u32,
    emissive: vec3<f32>,
    flags: u32,
}

@group(0) @binding(0) var<uniform> rc: RcUniform;
@group(0) @binding(1) var scene_radiance: texture_2d<f32>;
@group(0) @binding(2) var scene_depth: texture_2d<f32>;
@group(0) @binding(3) var<storage, read> boxes: array<SdfBox>;
@group(0) @binding(4) var coarse: texture_2d<f32>;
@group(0) @binding(5) var out_cascade: texture_storage_2d<rgba16float, write>;

const NO_BOX: u32 = 0xffffffffu;

fn oct_decode(uv: vec2<f32>) -> vec3<f32> {
    let f = uv * 2.0 - 1.0;
    var n = vec3<f32>(f.x, f.y, 1.0 - abs(f.x) - abs(f.y));
    let t = max(-n.z, 0.0);
    n.x += select(t, -t, n.x >= 0.0);
    n.y += select(t, -t, n.y >= 0.0);
    return normalize(n);
}

fn box_distance(i: u32, p: vec3<f32>) -> f32 {
    let b = boxes[i];
    let d = p - b.center;
    let c = cos(b.yaw);
    let s = sin(b.yaw);
    let local = vec3<f32>(c * d.x - s * d.z, d.y, s * d.x + c * d.z);
    let q = abs(local) - b.half_extents;
    return length(max(q, vec3<f32>(0.0))) + min(max(q.x, max(q.y, q.z)), 0.0);
}

fn box_radiance(i: u32) -> vec3<f32> {
    let b = boxes[i];
    return b.emissive + unpack4x8unorm(b.albedo).rgb * rc.ambient.rgb;
}

fn world_from_pixel(px: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec2<f32>(px.x * rc.screen.z * 2.0 - 1.0, 1.0 - px.y * rc.screen.w * 2.0);
    let h = rc.inv_view_proj * vec4<f32>(ndc, depth, 1.0);
    return h.xyz / h.w;
}

fn screen_pixel(px: vec2<f32>) -> vec2<i32> {
    return clamp(vec2<i32>(px), vec2<i32>(0), vec2<i32>(rc.screen.xy) - vec2<i32>(1));
}

// rgb = scene radiance, a = 1 when the ray point lies just behind the depth buffer.
fn screen_hit(p: vec3<f32>) -> vec4<f32> {
    let clip = rc.view_proj * vec4<f32>(p, 1.0);
    if (clip.w <= 0.0) {
        return vec4<f32>(0.0);
    }
    let ndc = clip.xyz / clip.w;
    if (abs(ndc.x) > 1.0 || abs(ndc.y) > 1.0 || ndc.z < 0.0 || ndc.z > 1.0) {
        return vec4<f32>(0.0);
    }
    let ip = screen_pixel(vec2<f32>((ndc.x * 0.5 + 0.5) * rc.screen.x, (0.5 - ndc.y * 0.5) * rc.screen.y));
    let depth = textureLoad(scene_depth, ip, 0).x;
    if (depth >= 1.0 || ndc.z <= depth) {
        return vec4<f32>(0.0);
    }
    let surface = world_from_pixel(vec2<f32>(ip) + vec2<f32>(0.5), depth);
    let eye = rc.eye_extent.xyz;
    if (distance(eye, p) - distance(eye, surface) > rc.interval.w) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(textureLoad(scene_radiance, ip, 0).rgb, 1.0);
}

// rgb = radiance, a = transmittance.
fn march(origin: vec3<f32>, dir: vec3<f32>, start: f32, end: f32) -> vec4<f32> {
    let min_step = max((end - start) / 64.0, 0.01);
    var t = start;
    for (var i = 0u; i < 128u; i++) {
        if (t > end) {
            break;
        }
        let p = origin + dir * t;
        if (length(p) > rc.eye_extent.w) {
            break;
        }
        var dist = 3.0e38;
        var hit_box = NO_BOX;
        for (var b = 0u; b < rc.grid.z; b++) {
            let d = box_distance(b, p);
            if (d < dist) {
                dist = d;
                hit_box = b;
            }
        }
        if (hit_box != NO_BOX && dist < 1e-3) {
            return vec4<f32>(box_radiance(hit_box), 0.0);
        }
        let s = screen_hit(p);
        if (s.a > 0.0) {
            return vec4<f32>(s.rgb, 0.0);
        }
        t += max(dist, min_step);
    }
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}

// Average of the 2 x 2 child directions of `dir_texel` in one coarse probe.
fn coarse_probe(probe: vec2<i32>, dir_texel: vec2<u32>) -> vec4<f32> {
    let side_c = rc.grid.w * 2u;
    let grid_c = max((rc.grid.xy + vec2<u32>(1u)) / 2u, vec2<u32>(1u));
    let p = vec2<u32>(clamp(probe, vec2<i32>(0), vec2<i32>(grid_c) - vec2<i32>(1)));
    var acc = vec4<f32>(0.0);
    for (var k = 0u; k < 4u; k++) {
        let child = dir_texel * 2u + vec2<u32>(k & 1u, k >> 1u);
        acc += textureLoad(coarse, p * side_c + child, 0);
    }
    return acc * 0.25;
}

// Bilinear blend of the four nearest coarse probes.
fn sample_coarse(probe_px: vec2<f32>, dir_texel: vec2<u32>) -> vec4<f32> {
    let f = probe_px / (f32(rc.level.w) * 2.0) - vec2<f32>(0.5);
    let base = floor(f);
    let w = f - base;
    let b = vec2<i32>(base);
    let s00 = coarse_probe(b, dir_texel);
    let s10 = coarse_probe(b + vec2<i32>(1, 0), dir_texel);
    let s01 = coarse_probe(b + vec2<i32>(0, 1), dir_texel);
    let s11 = coarse_probe(b + vec2<i32>(1, 1), dir_texel);
    return mix(mix(s00, s10, w.x), mix(s01, s11, w.x), w.y);
}

@compute @workgroup_size(8, 8)
fn trace_cascade(@builtin(global_invocation_id) gid: vec3<u32>) {
    let side = rc.grid.w;
    let size = rc.grid.xy * side;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let probe = gid.xy / side;
    let dir_texel = gid.xy % side;
    let probe_px = (vec2<f32>(probe) + vec2<f32>(0.5)) * f32(rc.level.w);
    let depth = textureLoad(scene_depth, screen_pixel(probe_px), 0).x;
    if (depth >= 1.0) {
        textureStore(out_cascade, gid.xy, vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }
    let surface = world_from_pixel(probe_px, depth);
    let origin = surface + normalize(rc.eye_extent.xyz - surface) * 0.01;
    let dir = oct_decode((vec2<f32>(dir_texel) + vec2<f32>(0.5)) / f32(side));
    var result = march(origin, dir, rc.interval.x, rc.interval.y);
    if (result.a > 0.0 && rc.level.x + 1u < rc.level.y) {
        let far = sample_coarse(probe_px, dir_texel);
        result = vec4<f32>(result.rgb + result.a * far.rgb, result.a * far.a);
    }
    textureStore(out_cascade, gid.xy, result);
}
"#;
