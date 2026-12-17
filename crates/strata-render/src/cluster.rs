//! Clustered dynamic lighting on a `16 x 9 x 24` exponential froxel grid, plus
//! a tick-exact replay capture stamp.
//!
//! The CPU builder is deterministic: lights are culled in input order, every
//! froxel lists its lights in ascending index order, and the output buffers
//! (`lights_gpu`, `cluster_records`, `light_indices`) are byte-identical for
//! identical inputs. They upload as-is to the storage buffers declared in
//! [`WGSL_CLUSTER_LOOKUP_SNIPPET`].

use crate::CameraDesc;
use glam::{Vec3, Vec4};

/// Most lights one grid accepts. Extra lights are rejected, never truncated silently.
pub const MAX_CLUSTERED_LIGHTS: usize = 4096;
/// Default froxel dimensions: 16 screen columns, 9 rows and 24 depth slices.
pub const CLUSTER_DIMS: [u32; 3] = [16, 9, 24];
/// `16 * 9 * 24` froxels.
pub const CLUSTER_COUNT: usize = 3456;
pub const LIGHT_KIND_POINT: u32 = 0;
pub const LIGHT_KIND_SPOT: u32 = 1;
/// `shadow_index` value for lights without a shadow slot.
pub const LIGHT_NO_SHADOW: u32 = u32::MAX;
/// Set on a cluster record when more lights touched it than it could store.
pub const CLUSTER_FLAG_OVERFLOW: u16 = 1;

/// One point or spot light, 64 bytes, laid out for a WGSL `array<ClusterLight>`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PointSpotLight64B {
    /// World-space position in metres.
    pub position: [f32; 3],
    /// Influence radius in metres.
    pub range: f32,
    /// Linear RGB.
    pub color: [f32; 3],
    pub intensity: f32,
    /// Unit spot direction; ignored for point lights.
    pub direction: [f32; 3],
    pub cos_outer: f32,
    pub cos_inner: f32,
    pub shadow_index: u32,
    /// [`LIGHT_KIND_POINT`] or [`LIGHT_KIND_SPOT`].
    pub kind: u32,
    pub flags: u32,
}

impl PointSpotLight64B {
    pub fn point(position: Vec3, range: f32, color: Vec3, intensity: f32) -> Self {
        Self {
            position: position.to_array(),
            range,
            color: color.to_array(),
            intensity,
            direction: [0.0, 0.0, 0.0],
            cos_outer: -1.0,
            cos_inner: -1.0,
            shadow_index: LIGHT_NO_SHADOW,
            kind: LIGHT_KIND_POINT,
            flags: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spot(
        position: Vec3,
        range: f32,
        color: Vec3,
        intensity: f32,
        direction: Vec3,
        cos_inner: f32,
        cos_outer: f32,
    ) -> Self {
        Self {
            direction: direction.normalize_or_zero().to_array(),
            cos_inner,
            cos_outer,
            kind: LIGHT_KIND_SPOT,
            ..Self::point(position, range, color, intensity)
        }
    }

    pub fn is_valid(&self) -> bool {
        let finite = self
            .position
            .iter()
            .chain(&self.color)
            .chain(&self.direction)
            .chain([
                &self.range,
                &self.intensity,
                &self.cos_outer,
                &self.cos_inner,
            ])
            .all(|v| v.is_finite());
        let base = finite
            && self.range > 0.0
            && self.intensity >= 0.0
            && self.color.iter().all(|c| *c >= 0.0);
        match self.kind {
            LIGHT_KIND_POINT => base,
            LIGHT_KIND_SPOT => {
                let len = Vec3::from(self.direction).length();
                base && (len - 1.0).abs() < 1e-3
                    && (-1.0..=1.0).contains(&self.cos_outer)
                    && (self.cos_outer..=1.0).contains(&self.cos_inner)
            }
            _ => false,
        }
    }

    /// Conservative world-space bounding sphere `(center, radius)`. Spots use
    /// the tight sphere around their spherical sector.
    pub fn bounding_sphere(&self) -> (Vec3, f32) {
        let pos = Vec3::from(self.position);
        if self.kind != LIGHT_KIND_SPOT || self.cos_outer <= 0.0 {
            return (pos, self.range);
        }
        let dir = Vec3::from(self.direction);
        let c = self.cos_outer;
        if c >= std::f32::consts::FRAC_1_SQRT_2 {
            // Narrow cone: the apex and the rim lie on one sphere.
            let r = self.range / (2.0 * c);
            (pos + dir * r, r)
        } else {
            let s = (1.0 - c * c).max(0.0).sqrt();
            (pos + dir * (self.range * c), self.range * s)
        }
    }
}

/// Per-froxel slice of [`ClusteredLightGrid::light_indices`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ClusterRecord8B {
    pub offset: u32,
    pub count: u16,
    pub flags: u16,
}

/// 48-byte uniform consumed by [`WGSL_CLUSTER_LOOKUP_SNIPPET`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ClusterGridUniform48B {
    /// Viewport origin (xy) and extent (zw) in pixels.
    pub viewport: [f32; 4],
    /// `near`, `far`, slice scale `Z / ln(far/near)`, slice bias `-Z ln(near) / ln(far/near)`.
    pub depth: [f32; 4],
    /// Grid dimensions (xyz) and accepted light count (w).
    pub dims: [u32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClusterGridConfig {
    pub dims: [u32; 3],
    /// Positive view depth of the first slice plane.
    pub near: f32,
    /// Positive view depth of the last slice plane.
    pub far: f32,
    /// Per-froxel capacity; excess lights set [`CLUSTER_FLAG_OVERFLOW`].
    pub max_lights_per_cluster: u32,
}

impl Default for ClusterGridConfig {
    fn default() -> Self {
        Self {
            dims: CLUSTER_DIMS,
            near: 0.1,
            far: 1000.0,
            max_lights_per_cluster: 256,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClusterGridError {
    InvalidDims,
    InvalidDepthRange,
    InvalidCapacity,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ClusterBuildStats {
    pub input_lights: u32,
    pub accepted_lights: u32,
    /// Invalid lights plus lights beyond [`MAX_CLUSTERED_LIGHTS`].
    pub rejected_lights: u32,
    /// Accepted lights that touch at least one froxel.
    pub visible_lights: u32,
    /// Accepted lights that touch no froxel.
    pub culled_lights: u32,
    /// Entries written to `light_indices`.
    pub assignments: u32,
    pub max_lights_in_cluster: u32,
    pub overflowed_clusters: u32,
    /// Light-froxel pairs dropped by the per-froxel capacity.
    pub dropped_assignments: u32,
}

#[derive(Clone, Debug)]
pub struct ClusteredLightGrid {
    config: ClusterGridConfig,
    /// `dims[2] + 1` slice plane depths.
    slices: Vec<f32>,
    froxels: Vec<(Vec3, Vec3)>,
    froxel_key: Option<[u32; 16]>,
    lights: Vec<PointSpotLight64B>,
    records: Vec<ClusterRecord8B>,
    indices: Vec<u32>,
    pub(crate) decals: Vec<crate::ClusterDecal64B>,
    pub(crate) decal_records: Vec<ClusterRecord8B>,
    pub(crate) decal_indices: Vec<u32>,
}

impl ClusteredLightGrid {
    pub fn new(config: ClusterGridConfig) -> Result<Self, ClusterGridError> {
        let [x, y, z] = config.dims;
        let count = u64::from(x) * u64::from(y) * u64::from(z);
        if x == 0 || y == 0 || z == 0 || count > u64::from(u32::MAX) {
            return Err(ClusterGridError::InvalidDims);
        }
        if !(config.near.is_finite() && config.far.is_finite())
            || config.near <= 0.0
            || config.far <= config.near
        {
            return Err(ClusterGridError::InvalidDepthRange);
        }
        if config.max_lights_per_cluster == 0 || config.max_lights_per_cluster > u32::from(u16::MAX)
        {
            return Err(ClusterGridError::InvalidCapacity);
        }
        let (near, far) = (f64::from(config.near), f64::from(config.far));
        let slices = (0..=z)
            .map(|k| match k {
                0 => config.near,
                k if k == z => config.far,
                k => (near * (far / near).powf(f64::from(k) / f64::from(z))) as f32,
            })
            .collect();
        Ok(Self {
            config,
            slices,
            froxels: Vec::new(),
            froxel_key: None,
            lights: Vec::new(),
            records: vec![ClusterRecord8B::default(); count as usize],
            indices: Vec::new(),
            decals: Vec::new(),
            decal_records: vec![ClusterRecord8B::default(); count as usize],
            decal_indices: Vec::new(),
        })
    }

    pub fn config(&self) -> &ClusterGridConfig {
        &self.config
    }

    pub fn cluster_count(&self) -> usize {
        self.records.len()
    }

    /// `x + X * (y + Y * z)`, with tile row 0 at the top of the viewport.
    pub fn cluster_index(&self, x: u32, y: u32, z: u32) -> usize {
        let [dx, dy, _] = self.config.dims;
        (x + dx * (y + dy * z)) as usize
    }

    /// Positive view depth of slice plane `k` (`0..=dims[2]`).
    pub fn slice_depth(&self, k: usize) -> f32 {
        self.slices[k]
    }

    /// Slice holding a positive view depth, clamped to the grid.
    pub fn slice_for_depth(&self, depth: f32) -> u32 {
        let z = self.config.dims[2] as usize;
        let above = self.slices[1..z].partition_point(|&plane| plane <= depth);
        above as u32
    }

    /// Accepted lights, indexed by `light_indices`.
    pub fn lights_gpu(&self) -> &[PointSpotLight64B] {
        &self.lights
    }

    pub fn cluster_records(&self) -> &[ClusterRecord8B] {
        &self.records
    }

    pub fn light_indices(&self) -> &[u32] {
        &self.indices
    }

    /// Light indices stored for one froxel, ascending.
    pub fn cluster_lights(&self, cluster: usize) -> &[u32] {
        let r = self.records[cluster];
        let start = r.offset as usize;
        &self.indices[start..start + usize::from(r.count)]
    }

    /// View-space bounds `(min, max)` of each froxel from the last build.
    pub fn froxel_bounds(&self) -> &[(Vec3, Vec3)] {
        &self.froxels
    }

    pub fn uniform(
        &self,
        viewport_origin: [f32; 2],
        viewport_extent: [f32; 2],
    ) -> ClusterGridUniform48B {
        let [x, y, z] = self.config.dims;
        let (near, far) = (self.config.near, self.config.far);
        let scale = z as f32 / (far / near).ln();
        ClusterGridUniform48B {
            viewport: [
                viewport_origin[0],
                viewport_origin[1],
                viewport_extent[0],
                viewport_extent[1],
            ],
            depth: [near, far, scale, -scale * near.ln()],
            dims: [x, y, z, self.lights.len() as u32],
        }
    }

    /// Cull `lights` against every froxel and rebuild the GPU buffers.
    pub fn assign_lights(
        &mut self,
        camera: &CameraDesc,
        lights: &[PointSpotLight64B],
    ) -> ClusterBuildStats {
        self.rebuild_froxels(camera);
        let mut stats = ClusterBuildStats {
            input_lights: lights.len().min(u32::MAX as usize) as u32,
            ..Default::default()
        };
        self.lights.clear();
        for light in lights {
            if self.lights.len() < MAX_CLUSTERED_LIGHTS && light.is_valid() {
                self.lights.push(*light);
            } else {
                stats.rejected_lights += 1;
            }
        }
        stats.accepted_lights = self.lights.len() as u32;

        // Pairs are produced in ascending light order; the counting sort below
        // keeps that order inside each froxel.
        let [dx, dy, dz] = self.config.dims;
        let (near, far) = (self.config.near, self.config.far);
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for (index, light) in self.lights.iter().enumerate() {
            let (center, radius) = light.bounding_sphere();
            let view = camera.view.transform_point3(center);
            let depth = -view.z;
            let before = pairs.len();
            if depth + radius >= near && depth - radius <= far {
                let k0 = self.slice_for_depth((depth - radius).max(near));
                let k1 = self.slice_for_depth((depth + radius).min(far));
                for z in k0..=k1.min(dz - 1) {
                    for y in 0..dy {
                        for x in 0..dx {
                            let cluster = self.cluster_index(x, y, z);
                            let (lo, hi) = self.froxels[cluster];
                            let nearest = view.clamp(lo, hi);
                            if nearest.distance_squared(view) <= radius * radius {
                                pairs.push((cluster as u32, index as u32));
                            }
                        }
                    }
                }
            }
            if pairs.len() > before {
                stats.visible_lights += 1;
            } else {
                stats.culled_lights += 1;
            }
        }

        let packed = pack_cluster_pairs(
            &pairs,
            self.config.max_lights_per_cluster,
            CLUSTER_FLAG_OVERFLOW,
            &mut self.records,
            &mut self.indices,
        );
        stats.assignments = packed.assignments;
        stats.max_lights_in_cluster = packed.max_in_cluster;
        stats.overflowed_clusters = packed.overflowed_clusters;
        stats.dropped_assignments = packed.dropped_assignments;
        stats
    }

    /// View-space AABB of every froxel: the bounds of its eight corners, taken
    /// on rays through the tile corners at the two slice depths.
    pub(crate) fn rebuild_froxels(&mut self, camera: &CameraDesc) {
        let key = camera.inv_proj.to_cols_array().map(f32::to_bits);
        if self.froxel_key == Some(key) && !self.froxels.is_empty() {
            return;
        }
        let [dx, dy, dz] = self.config.dims;
        let ray = |nx: f32, ny: f32| {
            let p = camera.inv_proj * Vec4::new(nx, ny, 0.0, 1.0);
            let p = p.truncate() / p.w;
            p / -p.z
        };
        let rays: Vec<Vec3> = (0..=dy)
            .flat_map(|y| (0..=dx).map(move |x| (x, y)))
            .map(|(x, y)| {
                let nx = -1.0 + 2.0 * x as f32 / dx as f32;
                let ny = 1.0 - 2.0 * y as f32 / dy as f32;
                ray(nx, ny)
            })
            .collect();
        let corner = |x: u32, y: u32| rays[(y * (dx + 1) + x) as usize];
        self.froxels.clear();
        self.froxels.reserve(self.records.len());
        for z in 0..dz {
            let (d0, d1) = (self.slices[z as usize], self.slices[z as usize + 1]);
            for y in 0..dy {
                for x in 0..dx {
                    let mut lo = Vec3::splat(f32::INFINITY);
                    let mut hi = Vec3::splat(f32::NEG_INFINITY);
                    for r in [
                        corner(x, y),
                        corner(x + 1, y),
                        corner(x, y + 1),
                        corner(x + 1, y + 1),
                    ] {
                        for d in [d0, d1] {
                            lo = lo.min(r * d);
                            hi = hi.max(r * d);
                        }
                    }
                    self.froxels.push((lo, hi));
                }
            }
        }
        self.froxel_key = Some(key);
    }
}

/// Totals from [`pack_cluster_pairs`].
pub(crate) struct PackedPairs {
    pub assignments: u32,
    pub max_in_cluster: u32,
    pub overflowed_clusters: u32,
    pub dropped_assignments: u32,
}

/// Counting sort of `(cluster, item)` pairs into per-froxel records. Pairs
/// arrive in ascending item order and keep that order inside each froxel; a
/// froxel over `cap` keeps its first `cap` items and is flagged `overflow_flag`.
pub(crate) fn pack_cluster_pairs(
    pairs: &[(u32, u32)],
    cap: u32,
    overflow_flag: u16,
    records: &mut [ClusterRecord8B],
    indices: &mut Vec<u32>,
) -> PackedPairs {
    let mut out = PackedPairs {
        assignments: 0,
        max_in_cluster: 0,
        overflowed_clusters: 0,
        dropped_assignments: 0,
    };
    let mut touched = vec![0u32; records.len()];
    for &(cluster, _) in pairs {
        touched[cluster as usize] += 1;
    }
    let mut offset = 0u32;
    for (record, &n) in records.iter_mut().zip(&touched) {
        let kept = n.min(cap);
        *record = ClusterRecord8B {
            offset,
            count: kept as u16,
            flags: if n > cap { overflow_flag } else { 0 },
        };
        offset += kept;
        out.max_in_cluster = out.max_in_cluster.max(kept);
        if n > cap {
            out.overflowed_clusters += 1;
            out.dropped_assignments += n - cap;
        }
    }
    indices.clear();
    indices.resize(offset as usize, 0);
    let mut cursor: Vec<u32> = records.iter().map(|r| r.offset).collect();
    for &(cluster, item) in pairs {
        let c = cluster as usize;
        let end = records[c].offset + u32::from(records[c].count);
        if cursor[c] < end {
            indices[cursor[c] as usize] = item;
            cursor[c] += 1;
        }
    }
    out.assignments = offset;
    out
}

/// WGSL declarations and froxel lookup for a pass-local group 3 layout. The
/// bindings start at 10, after the world group's bindings 0 through 9.
/// `ClusterRecord.count_flags` holds the little-endian `count` (bits 0..16)
/// and `flags` (bits 16..32) of [`ClusterRecord8B`].
pub const WGSL_CLUSTER_LOOKUP_SNIPPET: &str = r#"
struct ClusterGrid {
    viewport: vec4<f32>,
    depth: vec4<f32>,
    dims: vec4<u32>,
};

struct ClusterRecord {
    offset: u32,
    count_flags: u32,
};

struct ClusterLight {
    position_range: vec4<f32>,
    color_intensity: vec4<f32>,
    direction_cos_outer: vec4<f32>,
    cos_inner: f32,
    shadow_index: u32,
    kind: u32,
    flags: u32,
};

@group(3) @binding(10) var<storage, read> cluster_records: array<ClusterRecord>;
@group(3) @binding(11) var<storage, read> cluster_light_indices: array<u32>;
@group(3) @binding(12) var<storage, read> cluster_lights: array<ClusterLight>;
@group(3) @binding(13) var<uniform> cluster_grid: ClusterGrid;

// Exponential slice: floor(Z * ln(depth / near) / ln(far / near)).
fn cluster_slice(view_depth: f32) -> u32 {
    let d = max(view_depth, cluster_grid.depth.x);
    let z = floor(log(d) * cluster_grid.depth.z + cluster_grid.depth.w);
    return u32(clamp(z, 0.0, f32(cluster_grid.dims.z - 1u)));
}

// Froxel index x + X * (y + Y * z) for a framebuffer position (row 0 at top).
fn cluster_index(frag_xy: vec2<f32>, view_depth: f32) -> u32 {
    let dims = vec2<f32>(cluster_grid.dims.xy);
    let uv = (frag_xy - cluster_grid.viewport.xy) / cluster_grid.viewport.zw;
    let tile = vec2<u32>(clamp(floor(uv * dims), vec2<f32>(0.0), dims - vec2<f32>(1.0)));
    let z = cluster_slice(view_depth);
    return tile.x + cluster_grid.dims.x * (tile.y + cluster_grid.dims.y * z);
}

// First index and count of the froxel's slice of cluster_light_indices.
fn cluster_light_span(cluster: u32) -> vec2<u32> {
    let record = cluster_records[cluster];
    return vec2<u32>(record.offset, record.count_flags & 0xffffu);
}

fn cluster_light(cluster: u32, i: u32) -> ClusterLight {
    let span = cluster_light_span(cluster);
    return cluster_lights[cluster_light_indices[span.x + i]];
}
"#;

/// 64-bit FNV-1a over `bytes`.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureStampError {
    /// The byte count does not match the declared extent and row pitch.
    SizeMismatch { expected: usize, actual: usize },
    /// The row pitch is shorter than one packed row.
    RowPitchTooSmall,
}

/// Identity of one replay screenshot: what was simulated (`revision`, `tick`,
/// `state_hash`) and what was drawn (`width`, `height`, FNV-1a of the tightly
/// packed sRGB RGBA bytes).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ReplayCaptureStamp {
    pub revision: u64,
    pub tick: u64,
    pub state_hash: u64,
    pub width: u32,
    pub height: u32,
    pub rgba_fnv1a: u64,
}

impl ReplayCaptureStamp {
    /// Stamp tightly packed `width * height * 4` RGBA bytes.
    pub fn from_rgba(
        revision: u64,
        tick: u64,
        state_hash: u64,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<Self, CaptureStampError> {
        Self::from_padded_rows(revision, tick, state_hash, width, height, width * 4, rgba)
    }

    /// Stamp a GPU readback whose rows are `bytes_per_row` apart. Row padding
    /// is excluded from the digest, so padded and packed copies match.
    pub fn from_padded_rows(
        revision: u64,
        tick: u64,
        state_hash: u64,
        width: u32,
        height: u32,
        bytes_per_row: u32,
        data: &[u8],
    ) -> Result<Self, CaptureStampError> {
        let row = width as usize * 4;
        let pitch = bytes_per_row as usize;
        if pitch < row {
            return Err(CaptureStampError::RowPitchTooSmall);
        }
        let expected = if height == 0 {
            0
        } else {
            pitch * (height as usize - 1) + row
        };
        if data.len() != expected && data.len() != pitch * height as usize {
            return Err(CaptureStampError::SizeMismatch {
                expected,
                actual: data.len(),
            });
        }
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for y in 0..height as usize {
            for &b in &data[y * pitch..y * pitch + row] {
                h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        Ok(Self {
            revision,
            tick,
            state_hash,
            width,
            height,
            rgba_fnv1a: h,
        })
    }

    /// FNV-1a over every field in little-endian order: one value per capture.
    pub fn digest(&self) -> u64 {
        let mut bytes = [0u8; 40];
        bytes[0..8].copy_from_slice(&self.revision.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.tick.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.state_hash.to_le_bytes());
        bytes[24..28].copy_from_slice(&self.width.to_le_bytes());
        bytes[28..32].copy_from_slice(&self.height.to_le_bytes());
        bytes[32..40].copy_from_slice(&self.rgba_fnv1a.to_le_bytes());
        fnv1a64(&bytes)
    }
}
