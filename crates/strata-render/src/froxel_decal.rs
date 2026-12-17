//! Projected decals on the clustered froxel grid.
//!
//! A decal is an oriented box. [`ClusterDecal64B`] stores the affine map from
//! world space into the box's `[-1, 1]^3` local space, the atlas sub-rect and
//! its blend weights in one 64-byte record (four `vec4` in WGSL).
//!
//! [`ClusteredLightGrid::assign_decals`] culls each box against the same
//! froxels the lights use, with an exact separating-axis test, and packs the
//! survivors into per-froxel records in ascending decal order. Identical
//! inputs give byte-identical buffers. Light assignment is unchanged; decals
//! keep their own records and indices.
//!
//! [`WGSL_CLUSTER_DECAL_SNIPPET`] evaluates the decals of a froxel in the
//! fragment shader. The world-position derivatives are taken once, before the
//! per-froxel loop, and every atlas fetch uses `textureSampleGrad`, so the
//! shader passes WGSL uniformity analysis even though the loop bounds diverge
//! per pixel.

use crate::{
    cluster::{pack_cluster_pairs, ClusterRecord8B, ClusteredLightGrid},
    CameraDesc,
};
use glam::{Mat4, Quat, Vec3};

/// Most decals one grid accepts. Extra decals are rejected and counted.
pub const MAX_CLUSTERED_DECALS: usize = 4096;
/// Decal record flag: the froxel held more decals than the per-froxel cap.
pub const CLUSTER_FLAG_DECAL_OVERFLOW: u16 = 2;

/// IEEE 754 binary16 bits of `v`, rounded to nearest even.
pub fn f32_to_f16_bits(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let mant = x & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if mant != 0 { 0x200 } else { 0 };
    }
    let e = exp - 112;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = mant | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let rem = m & ((1u32 << shift) - 1);
        let mut h = m >> shift;
        if rem > half || (rem == half && h & 1 == 1) {
            h += 1;
        }
        return sign | h as u16;
    }
    let mut h = ((e as u32) << 10) | (mant >> 13);
    let rem = mant & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && h & 1 == 1) {
        h += 1;
    }
    sign | h as u16
}

/// `f32` value of IEEE 754 binary16 bits.
pub fn f16_bits_to_f32(h: u16) -> f32 {
    let sign = u32::from(h & 0x8000) << 16;
    let exp = u32::from((h >> 10) & 0x1f);
    let mant = u32::from(h & 0x3ff);
    match exp {
        0 => {
            let v = mant as f32 / 16_777_216.0;
            if sign != 0 {
                -v
            } else {
                v
            }
        }
        0x1f => f32::from_bits(sign | 0x7f80_0000 | (mant << 13)),
        _ => f32::from_bits(sign | ((exp + 112) << 23) | (mant << 13)),
    }
}

fn pack_f16x2(lo: f32, hi: f32) -> u32 {
    u32::from(f32_to_f16_bits(lo)) | u32::from(f32_to_f16_bits(hi)) << 16
}

fn unpack_f16x2(v: u32) -> [f32; 2] {
    [f16_bits_to_f32(v as u16), f16_bits_to_f32((v >> 16) as u16)]
}

fn pack_unorm16x2(lo: f32, hi: f32) -> u32 {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 65535.0).round() as u32;
    q(lo) | q(hi) << 16
}

fn unpack_unorm16x2(v: u32) -> [f32; 2] {
    [(v & 0xffff) as f32 / 65535.0, (v >> 16) as f32 / 65535.0]
}

/// Authoring parameters of one decal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecalParams {
    /// Atlas sub-rect `[u0, v0, du, dv]` in `0..1`.
    pub uv_rect: [f32; 4],
    pub opacity: f32,
    /// How far the shading normal bends toward the projection axis, `0..1`.
    pub normal_strength: f32,
    /// Linear gain applied to the atlas color and added as emission.
    pub emissive_gain: f32,
    /// Roughness written under the decal; negative keeps the surface's own.
    pub roughness_override: f32,
}

impl Default for DecalParams {
    fn default() -> Self {
        Self {
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            opacity: 1.0,
            normal_strength: 0.0,
            emissive_gain: 0.0,
            roughness_override: -1.0,
        }
    }
}

/// One projected decal: a 64-byte storage-buffer record.
///
/// Rows 0 to 2 of the world-to-box affine map take `(p, 1)` into `[-1, 1]^3`.
/// The decal faces local `+Z`: surfaces whose normal points along
/// `row2.xyz` receive it fully.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ClusterDecal64B {
    pub world_to_obb_row0: [f32; 4],
    pub world_to_obb_row1: [f32; 4],
    pub world_to_obb_row2: [f32; 4],
    /// UNORM16x2 atlas origin `(u0, v0)`, then UNORM16x2 extent `(du, dv)`.
    pub uv_rect_packed: [u32; 2],
    /// `f16x2`: `(opacity, normal_strength)`.
    pub opacity_normal_f16: u32,
    /// `f16x2`: `(emissive_gain, roughness_override)`.
    pub emissive_roughness_f16: u32,
}

/// CPU result of evaluating one decal at a surface point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecalSample {
    /// Atlas coordinate.
    pub uv: [f32; 2],
    /// `opacity * angle_fade * box_fade` before the atlas alpha.
    pub weight: f32,
}

impl ClusterDecal64B {
    /// A box centered at `center`, rotated by `rotation`, with positive
    /// `half_extents` along its local axes.
    pub fn from_obb(center: Vec3, rotation: Quat, half_extents: Vec3, params: DecalParams) -> Self {
        let m = Mat4::from_scale(half_extents.recip())
            * Mat4::from_quat(rotation.inverse())
            * Mat4::from_translation(-center);
        let [u0, v0, du, dv] = params.uv_rect;
        Self {
            world_to_obb_row0: m.row(0).to_array(),
            world_to_obb_row1: m.row(1).to_array(),
            world_to_obb_row2: m.row(2).to_array(),
            uv_rect_packed: [pack_unorm16x2(u0, v0), pack_unorm16x2(du, dv)],
            opacity_normal_f16: pack_f16x2(params.opacity, params.normal_strength),
            emissive_roughness_f16: pack_f16x2(params.emissive_gain, params.roughness_override),
        }
    }

    fn world_to_obb(&self) -> Mat4 {
        Mat4::from_cols_array_2d(&[
            self.world_to_obb_row0,
            self.world_to_obb_row1,
            self.world_to_obb_row2,
            [0.0, 0.0, 0.0, 1.0],
        ])
        .transpose()
    }

    /// Box-to-world map, or `None` when the stored map is singular.
    pub fn obb_to_world(&self) -> Option<Mat4> {
        let m = self.world_to_obb();
        let det = m.determinant();
        (det.is_finite() && det.abs() > 1e-12).then(|| m.inverse())
    }

    /// Finite, invertible map.
    pub fn is_valid(&self) -> bool {
        let rows = [
            self.world_to_obb_row0,
            self.world_to_obb_row1,
            self.world_to_obb_row2,
        ];
        rows.iter().flatten().all(|v| v.is_finite()) && self.obb_to_world().is_some()
    }

    /// `[u0, v0, du, dv]` after UNORM16 quantization.
    pub fn uv_rect(&self) -> [f32; 4] {
        let [u0, v0] = unpack_unorm16x2(self.uv_rect_packed[0]);
        let [du, dv] = unpack_unorm16x2(self.uv_rect_packed[1]);
        [u0, v0, du, dv]
    }

    /// `(opacity, normal_strength, emissive_gain, roughness_override)` after
    /// `f16` quantization.
    pub fn weights(&self) -> [f32; 4] {
        let [o, n] = unpack_f16x2(self.opacity_normal_f16);
        let [e, r] = unpack_f16x2(self.emissive_roughness_f16);
        [o, n, e, r]
    }

    /// Box-local coordinate of a world point.
    pub fn local(&self, world: Vec3) -> Vec3 {
        self.world_to_obb().transform_point3(world)
    }

    /// The eight world-space corners.
    pub fn corners(&self) -> Option<[Vec3; 8]> {
        let m = self.obb_to_world()?;
        Some(std::array::from_fn(|i| {
            let s = |bit: usize| if i & bit != 0 { 1.0 } else { -1.0 };
            m.transform_point3(Vec3::new(s(1), s(2), s(4)))
        }))
    }

    /// CPU mirror of the shader's per-decal math, without the atlas fetch.
    /// `None` outside the box.
    pub fn evaluate(&self, world: Vec3, geom_normal: Vec3) -> Option<DecalSample> {
        let local = self.local(world);
        if local.abs().max_element() > 1.0 {
            return None;
        }
        let axis = Vec3::from_slice(&self.world_to_obb_row2[..3]).normalize_or_zero();
        let angle_fade = (geom_normal.dot(axis) * 2.0).clamp(0.0, 1.0);
        let box_fade = ((1.0 - local.z.abs()) * 4.0).clamp(0.0, 1.0);
        let [u0, v0, du, dv] = self.uv_rect();
        Some(DecalSample {
            uv: [
                u0 + (local.x * 0.5 + 0.5) * du,
                v0 + (0.5 - local.y * 0.5) * dv,
            ],
            weight: self.weights()[0] * angle_fade * box_fade,
        })
    }
}

/// Counters from one [`ClusteredLightGrid::assign_decals`] build.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DecalBuildStats {
    pub input_decals: u32,
    pub accepted_decals: u32,
    /// Invalid maps or decals past [`MAX_CLUSTERED_DECALS`].
    pub rejected_decals: u32,
    pub visible_decals: u32,
    pub culled_decals: u32,
    pub assignments: u32,
    pub max_decals_in_cluster: u32,
    pub overflowed_clusters: u32,
    pub dropped_assignments: u32,
}

/// View-space oriented box: center and three half-axis vectors.
struct ViewObb {
    center: Vec3,
    axes: [Vec3; 3],
}

impl ViewObb {
    fn half_size(&self) -> Vec3 {
        self.axes.iter().fold(Vec3::ZERO, |acc, a| acc + a.abs())
    }

    /// Separating-axis test against an axis-aligned box.
    fn overlaps_aabb(&self, lo: Vec3, hi: Vec3) -> bool {
        let b_center = (lo + hi) * 0.5;
        let b_half = (hi - lo) * 0.5;
        let d = self.center - b_center;
        let separated = |l: Vec3| {
            if l.length_squared() < 1e-12 {
                return false;
            }
            let r_obb: f32 = self.axes.iter().map(|a| a.dot(l).abs()).sum();
            let r_box = b_half.dot(l.abs());
            d.dot(l).abs() > r_obb + r_box
        };
        if [Vec3::X, Vec3::Y, Vec3::Z].into_iter().any(separated) {
            return false;
        }
        if self.axes.iter().any(|a| separated(*a)) {
            return false;
        }
        for e in [Vec3::X, Vec3::Y, Vec3::Z] {
            for a in &self.axes {
                if separated(e.cross(*a)) {
                    return false;
                }
            }
        }
        true
    }
}

impl ClusteredLightGrid {
    /// Cull `decals` against every froxel and rebuild the decal buffers.
    /// Lights and their buffers are untouched. The per-froxel cap is the
    /// grid's `max_lights_per_cluster`; extra decals in a froxel are dropped
    /// and the record is flagged [`CLUSTER_FLAG_DECAL_OVERFLOW`].
    pub fn assign_decals(
        &mut self,
        camera: &CameraDesc,
        decals: &[ClusterDecal64B],
    ) -> DecalBuildStats {
        self.rebuild_froxels(camera);
        let mut stats = DecalBuildStats {
            input_decals: decals.len().min(u32::MAX as usize) as u32,
            ..Default::default()
        };
        self.decals.clear();
        let mut boxes = Vec::new();
        for decal in decals {
            let to_world = decal.obb_to_world().filter(|_| decal.is_valid());
            match to_world {
                Some(m) if self.decals.len() < MAX_CLUSTERED_DECALS => {
                    let mv = camera.view * m;
                    boxes.push(ViewObb {
                        center: mv.transform_point3(Vec3::ZERO),
                        axes: [
                            mv.transform_vector3(Vec3::X),
                            mv.transform_vector3(Vec3::Y),
                            mv.transform_vector3(Vec3::Z),
                        ],
                    });
                    self.decals.push(*decal);
                }
                _ => stats.rejected_decals += 1,
            }
        }
        stats.accepted_decals = self.decals.len() as u32;

        let [dx, dy, dz] = self.config().dims;
        let (near, far) = (self.config().near, self.config().far);
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for (index, obb) in boxes.iter().enumerate() {
            let half = obb.half_size();
            let (lo, hi) = (obb.center - half, obb.center + half);
            // View space looks down -Z.
            let (d_min, d_max) = (-hi.z, -lo.z);
            let before = pairs.len();
            if d_max >= near && d_min <= far {
                let k0 = self.slice_for_depth(d_min.max(near));
                let k1 = self.slice_for_depth(d_max.min(far));
                for z in k0..=k1.min(dz - 1) {
                    for y in 0..dy {
                        for x in 0..dx {
                            let cluster = self.cluster_index(x, y, z);
                            let (f_lo, f_hi) = self.froxel_bounds()[cluster];
                            let disjoint = f_lo.cmpgt(hi).any() || f_hi.cmplt(lo).any();
                            if !disjoint && obb.overlaps_aabb(f_lo, f_hi) {
                                pairs.push((cluster as u32, index as u32));
                            }
                        }
                    }
                }
            }
            if pairs.len() > before {
                stats.visible_decals += 1;
            } else {
                stats.culled_decals += 1;
            }
        }
        let packed = pack_cluster_pairs(
            &pairs,
            self.config().max_lights_per_cluster,
            CLUSTER_FLAG_DECAL_OVERFLOW,
            &mut self.decal_records,
            &mut self.decal_indices,
        );
        stats.assignments = packed.assignments;
        stats.max_decals_in_cluster = packed.max_in_cluster;
        stats.overflowed_clusters = packed.overflowed_clusters;
        stats.dropped_assignments = packed.dropped_assignments;
        stats
    }

    /// Lights then decals on the same froxels.
    pub fn assign_lights_and_decals(
        &mut self,
        camera: &CameraDesc,
        lights: &[crate::PointSpotLight64B],
        decals: &[ClusterDecal64B],
    ) -> (crate::ClusterBuildStats, DecalBuildStats) {
        let l = self.assign_lights(camera, lights);
        (l, self.assign_decals(camera, decals))
    }

    /// Accepted decals, indexed by `decal_indices`.
    pub fn decals_gpu(&self) -> &[ClusterDecal64B] {
        &self.decals
    }

    pub fn decal_records(&self) -> &[ClusterRecord8B] {
        &self.decal_records
    }

    pub fn decal_indices(&self) -> &[u32] {
        &self.decal_indices
    }

    /// Decal indices stored for one froxel, ascending.
    pub fn cluster_decals(&self, cluster: usize) -> &[u32] {
        let r = self.decal_records[cluster];
        let start = r.offset as usize;
        &self.decal_indices[start..start + usize::from(r.count)]
    }
}

/// WGSL decal evaluation for the group 3 layout of
/// [`crate::WGSL_CLUSTER_LOOKUP_SNIPPET`], which must precede it. Bindings 14
/// to 18 hold the decal records, decal indices, decals, atlas and sampler.
///
/// `dpdx`/`dpdy` of the world position are taken before the loop, in uniform
/// control flow; inside the loop the atlas is read with `textureSampleGrad`
/// and analytic UV gradients, which is legal under divergent loop bounds.
pub const WGSL_CLUSTER_DECAL_SNIPPET: &str = r#"
struct ClusterDecal {
    world_to_obb_row0: vec4<f32>,
    world_to_obb_row1: vec4<f32>,
    world_to_obb_row2: vec4<f32>,
    uv_rect_packed: vec2<u32>,
    opacity_normal_f16: u32,
    emissive_roughness_f16: u32,
};

struct DecalSurface {
    albedo: vec3<f32>,
    normal: vec3<f32>,
    roughness: f32,
    emissive: vec3<f32>,
};

@group(3) @binding(14) var<storage, read> cluster_decal_records: array<ClusterRecord>;
@group(3) @binding(15) var<storage, read> cluster_decal_indices: array<u32>;
@group(3) @binding(16) var<storage, read> cluster_decals: array<ClusterDecal>;
@group(3) @binding(17) var cluster_decal_atlas: texture_2d<f32>;
@group(3) @binding(18) var cluster_decal_sampler: sampler;

fn apply_clustered_decals(
    cluster: u32,
    world_pos: vec3<f32>,
    geom_normal: vec3<f32>,
    surface_in: DecalSurface,
) -> DecalSurface {
    var s = surface_in;
    // Uniform control flow: derivatives must be taken before the divergent loop.
    let dpdx_world = dpdx(world_pos);
    let dpdy_world = dpdy(world_pos);
    let record = cluster_decal_records[cluster];
    let start = record.offset;
    let end = start + (record.count_flags & 0xffffu);
    let p4 = vec4<f32>(world_pos, 1.0);
    for (var i = start; i < end; i = i + 1u) {
        let d = cluster_decals[cluster_decal_indices[i]];
        let local = vec3<f32>(
            dot(d.world_to_obb_row0, p4),
            dot(d.world_to_obb_row1, p4),
            dot(d.world_to_obb_row2, p4),
        );
        if (any(abs(local) > vec3<f32>(1.0))) {
            continue;
        }
        let axis = normalize(d.world_to_obb_row2.xyz);
        let angle_fade = clamp(dot(geom_normal, axis) * 2.0, 0.0, 1.0);
        let box_fade = clamp((1.0 - abs(local.z)) * 4.0, 0.0, 1.0);
        let origin = unpack2x16unorm(d.uv_rect_packed.x);
        let extent = unpack2x16unorm(d.uv_rect_packed.y);
        let uv = origin + (local.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5)) * extent;
        let duv_dx = vec2<f32>(
            dot(d.world_to_obb_row0.xyz, dpdx_world),
            -dot(d.world_to_obb_row1.xyz, dpdx_world),
        ) * 0.5 * extent;
        let duv_dy = vec2<f32>(
            dot(d.world_to_obb_row0.xyz, dpdy_world),
            -dot(d.world_to_obb_row1.xyz, dpdy_world),
        ) * 0.5 * extent;
        let texel = textureSampleGrad(cluster_decal_atlas, cluster_decal_sampler, uv, duv_dx, duv_dy);
        let on = unpack2x16float(d.opacity_normal_f16);
        let er = unpack2x16float(d.emissive_roughness_f16);
        let w = texel.a * on.x * angle_fade * box_fade;
        s.albedo = mix(s.albedo, texel.rgb, w);
        s.normal = normalize(mix(s.normal, axis, w * on.y));
        if (er.y >= 0.0) {
            s.roughness = mix(s.roughness, er.y, w);
        }
        s.emissive = s.emissive + texel.rgb * er.x * w;
    }
    return s;
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClusterGridConfig, CLUSTER_DIMS, WGSL_CLUSTER_LOOKUP_SNIPPET};
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };

    const FRAGMENT: &str = r#"
@fragment
fn fs_decals(
    @builtin(position) frag: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) view_depth: f32,
) -> @location(0) vec4<f32> {
    let n = normalize(normal);
    let cluster = cluster_index(frag.xy, view_depth);
    let s = apply_clustered_decals(cluster, world_pos, n, DecalSurface(vec3<f32>(0.5), n, 0.5, vec3<f32>(0.0)));
    return vec4<f32>(s.albedo + s.emissive, s.roughness);
}
"#;

    fn validate(src: &str) -> Result<wgpu::naga::Module, String> {
        let module = wgsl::parse_str(src).map_err(|e| e.emit_to_string(src))?;
        Validator::new(ValidationFlags::all(), Capabilities::default())
            .validate(&module)
            .map_err(|e| format!("{e:?}"))?;
        Ok(module)
    }

    fn camera() -> CameraDesc {
        CameraDesc::perspective(
            Vec3::ZERO,
            Vec3::NEG_Z,
            60f32.to_radians(),
            16.0 / 9.0,
            0.1,
            200.0,
        )
    }

    fn grid(cap: u32) -> ClusteredLightGrid {
        ClusteredLightGrid::new(ClusterGridConfig {
            dims: CLUSTER_DIMS,
            near: 0.1,
            far: 200.0,
            max_lights_per_cluster: cap,
        })
        .unwrap()
    }

    fn decal(center: Vec3, half: f32) -> ClusterDecal64B {
        ClusterDecal64B::from_obb(
            center,
            Quat::from_rotation_y(0.4),
            Vec3::splat(half),
            DecalParams::default(),
        )
    }

    #[test]
    fn decal_record_is_64_bytes_and_matches_wgsl_layout() {
        assert_eq!(std::mem::size_of::<ClusterDecal64B>(), 64);
        let src = format!("{WGSL_CLUSTER_LOOKUP_SNIPPET}{WGSL_CLUSTER_DECAL_SNIPPET}{FRAGMENT}");
        let module = validate(&src).unwrap_or_else(|e| panic!("{e}"));
        let span = module
            .types
            .iter()
            .find_map(|(_, t)| match (&t.name, &t.inner) {
                (Some(n), wgpu::naga::TypeInner::Struct { span, .. }) if n == "ClusterDecal" => {
                    Some(*span)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(span, 64);
    }

    /// naga 24 does not enforce WGSL's fragment uniformity rules (Tint and
    /// browsers do), so the invariant is checked on the source: derivatives
    /// come before the divergent loop and the loop only uses explicit-gradient
    /// sampling.
    #[test]
    fn derivatives_are_hoisted_and_loop_uses_explicit_gradients() {
        let src = WGSL_CLUSTER_DECAL_SNIPPET;
        let body = &src[src.find("fn apply_clustered_decals").unwrap()..];
        let loop_at = body.find("for (").unwrap();
        let (before, inside) = body.split_at(loop_at);
        assert!(before.contains("dpdx(world_pos)") && before.contains("dpdy(world_pos)"));
        for implicit in [
            "dpdx(",
            "dpdy(",
            "fwidth(",
            "textureSample(",
            "textureSampleBias(",
        ] {
            assert!(
                !inside.contains(implicit),
                "{implicit} inside the froxel loop"
            );
        }
        assert!(inside.contains("textureSampleGrad("));
    }

    #[test]
    fn f16_round_trips_and_rounds_to_nearest_even() {
        for v in [
            0.0f32,
            1.0,
            -1.0,
            0.5,
            0.25,
            65504.0,
            -0.75,
            2f32.powi(-14),
            2f32.powi(-24),
        ] {
            assert_eq!(f16_bits_to_f32(f32_to_f16_bits(v)), v, "{v}");
        }
        assert_eq!(f32_to_f16_bits(1.0), 0x3c00);
        assert_eq!(f32_to_f16_bits(-2.0), 0xc000);
        assert_eq!(f32_to_f16_bits(1e9), 0x7c00);
        assert_eq!(f32_to_f16_bits(5.960_464_5e-8), 0x0001);
        // 1 + 2^-11 sits halfway between 1 and the next half; ties go to even.
        assert_eq!(f32_to_f16_bits(1.0 + 2f32.powi(-11)), 0x3c00);
        assert!(f16_bits_to_f32(f32_to_f16_bits(f32::NAN)).is_nan());
    }

    #[test]
    fn evaluate_maps_box_to_atlas_rect_and_fades() {
        let d = ClusterDecal64B::from_obb(
            Vec3::new(0.0, 0.0, -5.0),
            Quat::IDENTITY,
            Vec3::new(2.0, 1.0, 0.5),
            DecalParams {
                uv_rect: [0.5, 0.25, 0.25, 0.5],
                opacity: 0.75,
                roughness_override: 0.3,
                ..Default::default()
            },
        );
        let s = d.evaluate(Vec3::new(0.0, 0.0, -5.0), Vec3::Z).unwrap();
        assert!((s.uv[0] - 0.625).abs() < 1e-4 && (s.uv[1] - 0.5).abs() < 1e-4);
        assert_eq!(s.weight, 0.75);
        // Top-left corner of the box face maps to the rect origin.
        let c = d.evaluate(Vec3::new(-2.0, 1.0, -5.0), Vec3::Z).unwrap();
        assert!((c.uv[0] - 0.5).abs() < 1e-4 && (c.uv[1] - 0.25).abs() < 1e-4);
        // Facing away and outside the box.
        assert_eq!(
            d.evaluate(Vec3::new(0.0, 0.0, -5.0), Vec3::NEG_Z)
                .unwrap()
                .weight,
            0.0
        );
        assert!(d.evaluate(Vec3::new(2.5, 0.0, -5.0), Vec3::Z).is_none());
        let w = d.weights();
        assert_eq!(w[0], 0.75);
        assert!((w[3] - 0.3).abs() < 1e-3);
    }

    #[test]
    fn decals_cull_exactly_and_never_touch_light_buffers() {
        let cam = camera();
        let mut g = grid(64);
        let light =
            crate::PointSpotLight64B::point(Vec3::new(0.0, 0.0, -10.0), 3.0, Vec3::ONE, 1.0);
        let light_stats = g.assign_lights(&cam, &[light]);
        let lights_before = (g.cluster_records().to_vec(), g.light_indices().to_vec());
        let decals = [
            decal(Vec3::new(0.0, 0.0, -10.0), 1.0),
            decal(Vec3::new(0.0, 0.0, 10.0), 1.0), // behind the camera
            decal(Vec3::new(500.0, 0.0, -10.0), 1.0), // far outside the frustum
            bytemuck::Zeroable::zeroed(),          // singular map
        ];
        let st = g.assign_decals(&cam, &decals);
        assert_eq!(
            (st.input_decals, st.accepted_decals, st.rejected_decals),
            (4, 3, 1)
        );
        assert_eq!((st.visible_decals, st.culled_decals), (1, 2));
        assert!(st.assignments > 0);
        assert_eq!(
            lights_before,
            (g.cluster_records().to_vec(), g.light_indices().to_vec())
        );
        assert_eq!(light_stats.visible_lights, 1);

        // Every froxel holding the decal overlaps its view-space bounds, and
        // the froxel containing the decal center holds it.
        let center_slice = g.slice_for_depth(10.0);
        let center = g.cluster_index(CLUSTER_DIMS[0] / 2, CLUSTER_DIMS[1] / 2, center_slice);
        assert_eq!(g.cluster_decals(center), &[0]);
        let corners = decals[0]
            .corners()
            .unwrap()
            .map(|c| cam.view.transform_point3(c));
        let lo = corners.iter().fold(Vec3::INFINITY, |a, c| a.min(*c));
        let hi = corners.iter().fold(Vec3::NEG_INFINITY, |a, c| a.max(*c));
        for c in 0..g.cluster_count() {
            if !g.cluster_decals(c).is_empty() {
                let (f_lo, f_hi) = g.froxel_bounds()[c];
                assert!(!(f_lo.cmpgt(hi + 1e-3).any() || f_hi.cmplt(lo - 1e-3).any()));
            }
        }

        // Deterministic, byte-identical rebuild.
        let mut g2 = grid(64);
        g2.assign_lights_and_decals(&cam, &[light], &decals);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(g.decal_records()),
            bytemuck::cast_slice::<_, u8>(g2.decal_records())
        );
        assert_eq!(g.decal_indices(), g2.decal_indices());
        assert_eq!(g.decals_gpu(), g2.decals_gpu());
    }

    #[test]
    fn per_froxel_cap_flags_decal_overflow() {
        let cam = camera();
        let mut g = grid(2);
        let stack: Vec<_> = (0..5)
            .map(|_| decal(Vec3::new(0.0, 0.0, -10.0), 0.5))
            .collect();
        let st = g.assign_decals(&cam, &stack);
        assert_eq!(st.max_decals_in_cluster, 2);
        assert!(st.overflowed_clusters > 0 && st.dropped_assignments > 0);
        let flagged = g
            .decal_records()
            .iter()
            .filter(|r| r.flags & CLUSTER_FLAG_DECAL_OVERFLOW != 0)
            .count() as u32;
        assert_eq!(flagged, st.overflowed_clusters);
        // Lower decal indices win inside an overflowing froxel.
        let c = g.decal_records().iter().position(|r| r.flags != 0).unwrap();
        assert_eq!(g.cluster_decals(c), &[0, 1]);
        let too_many = vec![decal(Vec3::new(0.0, 0.0, -10.0), 0.1); MAX_CLUSTERED_DECALS + 3];
        assert_eq!(g.assign_decals(&cam, &too_many).rejected_decals, 3);
    }
}
