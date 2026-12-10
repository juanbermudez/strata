use alloc::vec;
use alloc::vec::Vec;
use strata_core::dim::Vec3;
use strata_core::math::{
    abs_f32, clamp_f32, cos_f32, exp_f32, floor_f32, lerp_f32, max_f32, min_f32, round_f32,
    sin_f32, sqrt_f32,
};

pub const TERRAIN_NX: usize = 256;
pub const TERRAIN_NZ: usize = 16;
pub const TERRAIN_CELLS: usize = TERRAIN_NX * TERRAIN_NZ;
pub const MAX_CRATERS: usize = 32;
pub const MAX_OBSTACLES: usize = 48;
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct TerrainSample {
    pub height_m: f32,
    pub normal: Vec3,
    pub material: u8,
    pub is_obstacle: bool,
    pub obstacle_idx: i16,
}

impl Default for TerrainSample {
    fn default() -> Self {
        Self {
            height_m: 0.0,
            normal: Vec3::new(0.0, 1.0, 0.0),
            material: 0,
            is_obstacle: false,
            obstacle_idx: -1,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct CraterRecord {
    pub x: f32,
    pub z: f32,
    pub radius_m: f32,
    pub depth_m: f32,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct ObstacleRecord {
    pub active: bool,
    pub kind: u8,
    pub material: u8,
    pub linked_idx: u8,
    pub id: u32,

    pub center: Vec3,

    pub half_extents: Vec3,
    pub yaw: f32,
    pub cos_yaw: f32,
    pub sin_yaw: f32,

    pub ramp_slope_x: f32,
    pub resistance: f32,
    pub mesh_id: u16,
    pub _pad: u16,

    pub facade: u64,
    pub floor_height: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObstacleCollision {
    SteppableTop,
    SolidBlocker,
}

impl ObstacleRecord {
    /// Height above the obstacle base, including the highest point of a ramp.
    pub fn top_height(&self) -> f32 {
        self.half_extents.y + self.half_extents.x * self.ramp_slope_x.abs()
    }

    pub fn collision(&self, max_step_height: f32) -> ObstacleCollision {
        if self.top_height() <= max_step_height {
            ObstacleCollision::SteppableTop
        } else {
            ObstacleCollision::SolidBlocker
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: u32,
        kind: u8,
        material: u8,
        linked_idx: u8,
        center: Vec3,
        half_x: f32,
        height_y: f32,
        half_z: f32,
        yaw: f32,
        ramp_slope_x: f32,
        resistance: f32,
        mesh_id: u16,
    ) -> Self {
        Self {
            active: true,
            kind,
            material,
            linked_idx,
            id,
            center,
            half_extents: Vec3::new(half_x, height_y, half_z),
            yaw,
            cos_yaw: cos_f32(yaw),
            sin_yaw: sin_f32(yaw),
            ramp_slope_x,
            resistance,
            mesh_id,
            _pad: 0,
            facade: 0,
            floor_height: 0.0,
        }
    }

    #[inline]
    pub fn world_to_local_xz(&self, wx: f32, wz: f32) -> (f32, f32) {
        let dx = wx - self.center.x;
        let dz = wz - self.center.z;
        (
            dx * self.cos_yaw + dz * self.sin_yaw,
            -dx * self.sin_yaw + dz * self.cos_yaw,
        )
    }

    #[inline]
    pub fn local_to_world_vec_xz(&self, lx: f32, lz: f32) -> (f32, f32) {
        (
            lx * self.cos_yaw - lz * self.sin_yaw,
            lx * self.sin_yaw + lz * self.cos_yaw,
        )
    }

    #[inline]
    pub fn surface_top_at_local_x(&self, lx: f32) -> f32 {
        let h = max_f32(0.0, self.half_extents.y + lx * self.ramp_slope_x);
        self.center.y + h
    }
}

#[derive(Clone, Debug)]
pub struct TerrainField {
    pub x_min: f32,
    pub x_max: f32,
    pub z_min: f32,
    pub z_max: f32,
    pub nx: usize,
    pub nz: usize,
    pub material_at: fn(f32, f32) -> u8,

    pub height_mm: Vec<i16>,
    pub craters: [CraterRecord; MAX_CRATERS],
    pub crater_count: usize,
    pub crater_cursor: usize,
    pub dirty_gen: u32,
}

impl TerrainField {
    pub fn new_flat(x_min: f32, x_max: f32, z_min: f32, z_max: f32) -> Self {
        Self::new_grid(x_min, x_max, z_min, z_max, TERRAIN_NX, TERRAIN_NZ)
    }

    pub fn new_grid(x_min: f32, x_max: f32, z_min: f32, z_max: f32, nx: usize, nz: usize) -> Self {
        let nx = nx.max(2);
        let nz = nz.max(2);
        Self {
            x_min,
            x_max,
            z_min,
            z_max,
            nx,
            nz,
            material_at: |_, _| 0,
            height_mm: vec![0; nx * nz],
            craters: [CraterRecord::default(); MAX_CRATERS],
            crater_count: 0,
            crater_cursor: 0,
            dirty_gen: 1,
        }
    }

    pub fn populate_from_fn<F: Fn(f32, f32) -> f32>(&mut self, f: F) {
        let nx = self.nx;
        let nz = self.nz;
        let dx = (self.x_max - self.x_min) / (nx as f32 - 1.0);
        let dz = (self.z_max - self.z_min) / (nz as f32 - 1.0);
        for iz in 0..nz {
            let z = self.z_min + iz as f32 * dz;
            for ix in 0..nx {
                let x = self.x_min + ix as f32 * dx;
                let h_mm = clamp_f32(round_f32(f(x, z) * 1000.0), -30000.0, 30000.0) as i16;
                self.height_mm[iz * nx + ix] = h_mm;
            }
        }
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
    }

    pub fn stamp_crater(&mut self, x: f32, z: f32, radius_m: f32, depth_m: f32) {
        if !(x.is_finite() && z.is_finite() && radius_m.is_finite() && depth_m.is_finite()) {
            return;
        }
        let rec = CraterRecord {
            x,
            z,
            radius_m: clamp_f32(radius_m, 0.8, 6.0),
            depth_m: clamp_f32(depth_m, 0.08, 0.85),
        };
        let slot = self.crater_cursor % MAX_CRATERS;
        self.craters[slot] = rec;
        self.crater_cursor = self.crater_cursor.wrapping_add(1);
        if self.crater_count < MAX_CRATERS {
            self.crater_count += 1;
        }
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
    }

    #[inline]
    fn base_height(&self, x: f32, z: f32) -> f32 {
        let nx = self.nx;
        let nz = self.nz;
        let u = clamp_f32(
            (x - self.x_min) / max_f32(1e-3, self.x_max - self.x_min),
            0.0,
            1.0,
        ) * (nx as f32 - 1.0);
        let v = clamp_f32(
            (z - self.z_min) / max_f32(1e-3, self.z_max - self.z_min),
            0.0,
            1.0,
        ) * (nz as f32 - 1.0);
        let ix0 = (floor_f32(u) as usize).min(nx - 1);
        let iz0 = (floor_f32(v) as usize).min(nz - 1);
        let ix1 = (ix0 + 1).min(nx - 1);
        let iz1 = (iz0 + 1).min(nz - 1);
        let fx = u - ix0 as f32;
        let fz = v - iz0 as f32;

        let h00 = self.height_mm[iz0 * nx + ix0] as f32 * 0.001;
        let h10 = self.height_mm[iz0 * nx + ix1] as f32 * 0.001;
        let h01 = self.height_mm[iz1 * nx + ix0] as f32 * 0.001;
        let h11 = self.height_mm[iz1 * nx + ix1] as f32 * 0.001;
        lerp_f32(lerp_f32(h00, h10, fx), lerp_f32(h01, h11, fx), fz)
    }

    pub fn sample_height(&self, x: f32, z: f32) -> f32 {
        let mut height = self.base_height(x, z);
        for crater in &self.craters[..self.crater_count] {
            if crater.radius_m <= 0.0 {
                continue;
            }
            let dx = x - crater.x;
            let dz = z - crater.z;
            let limit = crater.radius_m * 1.35;
            if dx.abs() <= limit && dz.abs() <= limit {
                let r = sqrt_f32(dx * dx + dz * dz) / crater.radius_m;
                if r < 1.35 {
                    height += crater_bowl(r, crater.depth_m) + crater_rim(r, crater.depth_m);
                }
            }
        }
        height
    }

    #[inline]
    pub fn sample_material(&self, x: f32, z: f32) -> u8 {
        (self.material_at)(x, z)
    }

    pub fn sample_terrain(&self, x: f32, z: f32) -> TerrainSample {
        let eps = 0.35;
        let h = self.sample_height(x, z);
        let hx0 = self.sample_height(x - eps, z);
        let hx1 = self.sample_height(x + eps, z);
        let hz0 = self.sample_height(x, z - eps);
        let hz1 = self.sample_height(x, z + eps);
        let n = Vec3::new(hx0 - hx1, 2.0 * eps, hz0 - hz1).normalize_or_zero();
        TerrainSample {
            height_m: h,
            normal: if n.len_sq() > 0.1 {
                n
            } else {
                Vec3::new(0.0, 1.0, 0.0)
            },
            material: self.sample_material(x, z),
            is_obstacle: false,
            obstacle_idx: -1,
        }
    }

    /// First intersection with the height field, including the clamped terrain beyond its grid.
    /// The result is the segment fraction, surface point, and sampled surface normal.
    pub fn sweep_segment(&self, from: Vec3, to: Vec3) -> Option<(f32, Vec3, Vec3)> {
        if !from.is_finite() || !to.is_finite() || !(to - from).is_finite() {
            return None;
        }
        let mut x = GridCrossings::new(from.x, to.x, self.x_min, self.x_max, self.nx);
        let mut z = GridCrossings::new(from.z, to.z, self.z_min, self.z_max, self.nz);
        let mut lo = 0.0;
        loop {
            let hi = x.next.min(z.next).min(1.0);
            if let Some(t) = self.contact_in_span(from, to, lo, hi, 0) {
                let point = from.lerp(to, t);
                let surface = self.sample_terrain(point.x, point.z);
                return Some((
                    t,
                    Vec3::new(point.x, surface.height_m, point.z),
                    surface.normal,
                ));
            }
            if hi == 1.0 {
                return None;
            }
            lo = hi;
            x.advance_past(hi);
            z.advance_past(hi);
        }
    }

    pub fn raycast_segment(&self, p0: Vec3, p1: Vec3) -> Option<(f32, Vec3, Vec3)> {
        let (t, mut point, normal) = self.sweep_segment(p0, p1)?;
        // Preserve the legacy effect placement above the physical surface.
        point.y += 0.04;
        Some((t, point, normal))
    }

    fn contact_in_span(&self, from: Vec3, to: Vec3, lo: f32, hi: f32, depth: u8) -> Option<f32> {
        let a = from.lerp(to, lo);
        if a.y <= self.sample_height(a.x, a.z) {
            return Some(lo);
        }
        let mid = (lo + hi) * 0.5;
        let m = from.lerp(to, mid);
        let b = from.lerp(to, hi);
        let base_gap = |p: Vec3| p.y - self.base_height(p.x, p.z);
        let (g0, gm, g1) = (base_gap(a), base_gap(m), base_gap(b));
        // On a single grid cell, the bilinear height along a line is quadratic.
        let q = 2.0 * (g0 + g1 - 2.0 * gm);
        let r = g1 - g0 - q;
        let turn = if q > 0.0 {
            (-r / (2.0 * q)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let g_min = g0.min(g1).min((q * turn + r) * turn + g0);
        let upper: f32 = self.craters[..self.crater_count]
            .iter()
            .map(|crater| crater_upper(*crater, a, b))
            .sum();
        if g_min > upper {
            return None;
        }

        if self.crater_count == 0 {
            let t_min = lerp_f32(lo, hi, turn);
            // Refine toward the first crossing, including a crest inside a cell.
            let end = if turn > 0.0 && (q * turn + r) * turn + g0 <= 0.0 {
                t_min
            } else {
                hi
            };
            return Some(self.refine_contact(from, to, lo, end));
        }

        if depth == 14 || mid == lo || mid == hi {
            // A remaining interval is narrower than the contact resolution.
            // Retain a conservative contact for a grazing hit on a crater rim.
            return Some(hi);
        }
        self.contact_in_span(from, to, lo, mid, depth + 1)
            .or_else(|| self.contact_in_span(from, to, mid, hi, depth + 1))
    }

    fn refine_contact(&self, from: Vec3, to: Vec3, mut lo: f32, mut hi: f32) -> f32 {
        for _ in 0..18 {
            let t = (lo + hi) * 0.5;
            let p = from.lerp(to, t);
            if p.y > self.base_height(p.x, p.z) {
                lo = t;
            } else {
                hi = t;
            }
        }
        hi
    }
}

fn crater_bowl(r: f32, depth: f32) -> f32 {
    let bowl = (1.0 - r * r).max(0.0);
    -depth * bowl * bowl
}

fn crater_rim(r: f32, depth: f32) -> f32 {
    let offset = (r - 0.92) / 0.22;
    0.22 * depth * exp_f32(-offset * offset)
}

fn crater_upper(crater: CraterRecord, a: Vec3, b: Vec3) -> f32 {
    if crater.radius_m <= 0.0 {
        return 0.0;
    }
    let offset = Vec3::new(a.x - crater.x, 0.0, a.z - crater.z);
    let step = Vec3::new(b.x - a.x, 0.0, b.z - a.z);
    let len_sq = step.len_sq();
    let t = if len_sq > 0.0 {
        (-offset.dot(step) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let near = (offset + step.scale(t)).len() / crater.radius_m;
    if near >= 1.35 {
        return 0.0;
    }
    let far = offset.len().max((offset + step).len()) / crater.radius_m;
    let upper = crater_bowl(far, crater.depth_m)
        + crater_rim(0.92f32.clamp(near, far.max(near)), crater.depth_m);
    if far < 1.35 {
        upper
    } else {
        upper.max(0.0)
    }
}

struct GridCrossings {
    origin: f32,
    delta: f32,
    min: f32,
    spacing: f32,
    last: i32,
    edge: i32,
    step: i32,
    next: f32,
}

impl GridCrossings {
    fn new(origin: f32, end: f32, min: f32, max: f32, samples: usize) -> Self {
        let last = samples as i32 - 1;
        let spacing = (max - min).max(1e-3) / last as f32;
        let delta = end - origin;
        let step = if delta > 0.0 { 1 } else { -1 };
        let edge = if step > 0 { 0 } else { last };
        let mut crossings = Self {
            origin,
            delta,
            min,
            spacing,
            last,
            edge,
            step,
            next: 0.0,
        };
        crossings.advance_past(0.0);
        crossings
    }

    fn advance_past(&mut self, t: f32) {
        while self.next <= t {
            if self.delta == 0.0 || !(0..=self.last).contains(&self.edge) {
                self.next = f32::INFINITY;
                break;
            }
            self.next = (self.min + self.edge as f32 * self.spacing - self.origin) / self.delta;
            self.edge += self.step;
        }
    }
}

#[derive(Copy, Clone, Debug)]
pub struct ObstacleRayHit {
    pub t: f32,
    pub point: Vec3,
    pub normal: Vec3,
    pub obstacle_idx: usize,
}

#[derive(Clone, Debug)]
pub struct ObstacleRegistry {
    pub records: [ObstacleRecord; MAX_OBSTACLES],
    pub count: usize,
}

impl Default for ObstacleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ObstacleRegistry {
    pub fn new() -> Self {
        Self {
            records: [ObstacleRecord::default(); MAX_OBSTACLES],
            count: 0,
        }
    }

    pub fn push(&mut self, rec: ObstacleRecord) -> Option<usize> {
        if self.count >= MAX_OBSTACLES {
            return None;
        }
        let idx = self.count;
        self.records[idx] = rec;
        self.count += 1;
        Some(idx)
    }

    pub fn sample_surface(
        &self,
        terrain: &TerrainField,
        x: f32,
        z: f32,
        foot_radius: f32,
        max_step_h: f32,
    ) -> TerrainSample {
        let r = clamp_f32(foot_radius * 0.65, 0.25, 0.75);
        // Resolve the footprint against each candidate once. Preserve tap order
        // and each tap's original terrain height when blending overlapping ramps.
        let coords = [(x, z), (x - r, z), (x + r, z), (x, z - r), (x, z + r)];
        let base = coords.map(|(px, pz)| terrain.sample_height(px, pz));
        let mut taps = core::array::from_fn::<_, 5, _>(|j| {
            (
                base[j],
                terrain.sample_material(coords[j].0, coords[j].1),
                -1i16,
            )
        });
        for (i, o) in self.records[..self.count].iter().enumerate() {
            if !o.active
                || o.half_extents.y <= 0.02
                || o.collision(max_step_h) == ObstacleCollision::SolidBlocker
            {
                continue;
            }
            let reach = o.half_extents.x + o.half_extents.z + r + 0.001;
            if (x - o.center.x).abs() > reach || (z - o.center.z).abs() > reach {
                continue;
            }
            for (j, &(px, pz)) in coords.iter().enumerate() {
                let (lx, lz) = o.world_to_local_xz(px, pz);
                if abs_f32(lx) <= o.half_extents.x && abs_f32(lz) <= o.half_extents.z {
                    let edge_x = clamp_f32((o.half_extents.x - abs_f32(lx)) / 0.35, 0.0, 1.0);
                    let edge_z = clamp_f32((o.half_extents.z - abs_f32(lz)) / 0.35, 0.0, 1.0);
                    let bevel = min_f32(edge_x, edge_z);
                    let h = lerp_f32(
                        base[j],
                        o.surface_top_at_local_x(lx),
                        bevel * bevel * (3.0 - 2.0 * bevel),
                    );
                    let (best, _, previous) = taps[j];
                    if h > best
                        || (h == best && previous >= 0 && o.id < self.records[previous as usize].id)
                    {
                        taps[j] = (h, o.material, i as i16);
                    }
                }
            }
        }
        let [(hc, mat_c, obs_c), left, right, back, front] = taps;
        let rim = [left, right, back, front];
        let [(hx0, _, _), (hx1, _, _), (hz0, _, _), (hz1, _, _)] = rim;
        let mut support = (hc, mat_c, obs_c);
        for tap in rim {
            if tap.0 > support.0 {
                support = tap;
            }
        }
        let h_support = lerp_f32(hc, support.0, 0.55);
        let n = Vec3::new(hx0 - hx1, 2.0 * r, hz0 - hz1).normalize_or_zero();

        TerrainSample {
            height_m: h_support,
            normal: if n.len_sq() > 0.1 {
                n
            } else {
                Vec3::new(0.0, 1.0, 0.0)
            },
            material: support.1,
            is_obstacle: support.2 >= 0,
            obstacle_idx: support.2,
        }
    }

    pub fn is_inside_solid(&self, x: f32, z: f32, margin: f32, max_step_h: f32) -> bool {
        for i in 0..self.count {
            let o = &self.records[i];
            if !o.active || o.collision(max_step_h) == ObstacleCollision::SteppableTop {
                continue;
            }
            let (lx, lz) = o.world_to_local_xz(x, z);
            if abs_f32(lx) < o.half_extents.x + margin && abs_f32(lz) < o.half_extents.z + margin {
                return true;
            }
        }
        false
    }

    pub fn project_outside_solids(
        &self,
        mut x: f32,
        mut z: f32,
        foot_radius: f32,
        max_step_h: f32,
    ) -> (f32, f32) {
        let pad = foot_radius + 0.18;
        for _ in 0..2 {
            for i in 0..self.count {
                let o = &self.records[i];
                if !o.active || o.collision(max_step_h) == ObstacleCollision::SteppableTop {
                    continue;
                }
                let (lx, lz) = o.world_to_local_xz(x, z);
                let ex = o.half_extents.x + pad;
                let ez = o.half_extents.z + pad;
                if abs_f32(lx) < ex && abs_f32(lz) < ez {
                    let pen_x = ex - abs_f32(lx);
                    let pen_z = ez - abs_f32(lz);
                    let (push_lx, push_lz) = if pen_x < pen_z {
                        (if lx >= 0.0 { pen_x } else { -pen_x }, 0.0)
                    } else {
                        (0.0, if lz >= 0.0 { pen_z } else { -pen_z })
                    };
                    let (wx, wz) = o.local_to_world_vec_xz(push_lx, push_lz);
                    x += wx;
                    z += wz;
                }
            }
        }
        (x, z)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_capsule_slide(
        &self,
        mut x: f32,
        mut z: f32,
        mut vx: f32,
        mut vz: f32,
        radius: f32,
        max_step_h: f32,
        x_min: f32,
        x_max: f32,
        z_min: f32,
        z_max: f32,
    ) -> (f32, f32, f32, f32, bool) {
        let mut hit_any = false;
        for _ in 0..2 {
            for i in 0..self.count {
                let o = &self.records[i];
                if !o.active || o.collision(max_step_h) == ObstacleCollision::SteppableTop {
                    continue;
                }
                let (lx, lz) = o.world_to_local_xz(x, z);
                let qx = clamp_f32(lx, -o.half_extents.x, o.half_extents.x);
                let qz = clamp_f32(lz, -o.half_extents.z, o.half_extents.z);
                let dx = lx - qx;
                let dz = lz - qz;
                let dist_sq = dx * dx + dz * dz;
                if dist_sq < radius * radius {
                    hit_any = true;
                    let (nlx, nlz, pen) = if dist_sq > 1e-6 {
                        let d = sqrt_f32(dist_sq);
                        (dx / d, dz / d, radius - d)
                    } else {
                        let pen_x = o.half_extents.x - abs_f32(lx) + radius;
                        let pen_z = o.half_extents.z - abs_f32(lz) + radius;
                        if pen_x < pen_z {
                            (if lx >= 0.0 { 1.0 } else { -1.0 }, 0.0, pen_x)
                        } else {
                            (0.0, if lz >= 0.0 { 1.0 } else { -1.0 }, pen_z)
                        }
                    };
                    let (nx, nz) = o.local_to_world_vec_xz(nlx, nlz);
                    x += nx * pen;
                    z += nz * pen;
                    let vn = vx * nx + vz * nz;
                    if vn < 0.0 {
                        vx -= nx * vn;
                        vz -= nz * vn;
                    }
                }
            }
        }
        x = clamp_f32(x, x_min, x_max);
        z = clamp_f32(z, z_min, z_max);
        (x, z, vx, vz, hit_any)
    }

    pub fn raycast_segment(&self, p0: Vec3, p1: Vec3) -> Option<ObstacleRayHit> {
        let seg = p1 - p0;
        let mut best: Option<ObstacleRayHit> = None;

        for i in 0..self.count {
            let o = &self.records[i];
            if !o.active || o.half_extents.y <= 0.05 {
                continue;
            }

            let (l0x, l0z) = o.world_to_local_xz(p0.x, p0.z);
            let l0y = p0.y - o.center.y;
            let ldx = seg.x * o.cos_yaw + seg.z * o.sin_yaw;
            let ldz = -seg.x * o.sin_yaw + seg.z * o.cos_yaw;
            let ldy = seg.y;

            let start = Vec3::new(l0x, l0y, l0z);
            let end = start + Vec3::new(ldx, ldy, ldz);
            let min = Vec3::new(-o.half_extents.x, 0.0, -o.half_extents.z);
            let Some((mut t_min, mut hit_n_local)) =
                raycast_aabb_segment(start, end, min, o.half_extents)
            else {
                continue;
            };
            let nearest = best.map_or(1.0, |hit| hit.t);
            if t_min > nearest {
                continue;
            }
            if o.floor_height > 0.0 {
                let width = o.half_extents.x / 4.0;
                let grid = |point: Vec3| {
                    Vec3::new(
                        (point.x - min.x) / width,
                        point.y / o.floor_height,
                        (point.z - min.z) / (o.half_extents.z - min.z),
                    )
                };
                let Some(hit) = crate::voxel_hit(
                    strata_core::Bitboard64::<strata_core::Planar8x8>::from_bits(o.facade),
                    grid(start),
                    grid(end),
                ) else {
                    continue;
                };
                t_min = hit.t;
                if hit.normal != Vec3::ZERO {
                    hit_n_local = hit.normal;
                }
            }
            if best.is_none_or(|hit| {
                t_min < hit.t || (t_min == hit.t && o.id < self.records[hit.obstacle_idx].id)
            }) {
                let (wnx, wnz) = o.local_to_world_vec_xz(hit_n_local.x, hit_n_local.z);
                let normal = Vec3::new(wnx, hit_n_local.y, wnz).normalize_or_zero();
                best = Some(ObstacleRayHit {
                    t: t_min,
                    point: p0.lerp(p1, t_min),
                    normal,
                    obstacle_idx: i,
                });
            }
        }
        best
    }
}

pub fn raycast_aabb_segment(p0: Vec3, p1: Vec3, min_b: Vec3, max_b: Vec3) -> Option<(f32, Vec3)> {
    let d = p1 - p0;
    let mut t_min = 0.0f32;
    let mut t_max = 1.0f32;
    let mut normal = None;

    let axes = [
        (p0.x, d.x, min_b.x, max_b.x, 0u8),
        (p0.y, d.y, min_b.y, max_b.y, 1u8),
        (p0.z, d.z, min_b.z, max_b.z, 2u8),
    ];
    for (o, dir, bmin, bmax, axis) in axes {
        if !o.is_finite()
            || !dir.is_finite()
            || !bmin.is_finite()
            || !bmax.is_finite()
            || bmin > bmax
        {
            return None;
        }
        if dir == 0.0 {
            if o < bmin || o > bmax {
                return None;
            }
        } else {
            let mut t1 = (bmin - o) / dir;
            let mut t2 = (bmax - o) / dir;
            let mut s = -1.0f32;
            if dir < 0.0 {
                core::mem::swap(&mut t1, &mut t2);
                s = 1.0;
            }
            if t1 > t_min || (t1 == t_min && normal.is_none()) {
                t_min = t1;
                normal = Some(match axis {
                    0 => Vec3::new(s, 0.0, 0.0),
                    1 => Vec3::new(0.0, s, 0.0),
                    _ => Vec3::new(0.0, 0.0, s),
                });
            }
            t_max = min_f32(t_max, t2);
            if t_min > t_max {
                return None;
            }
        }
    }
    Some((t_min, normal.unwrap_or(Vec3::new(0.0, 1.0, 0.0))))
}

pub fn raycast_sphere_segment(
    p0: Vec3,
    p1: Vec3,
    center: Vec3,
    radius: f32,
) -> Option<(f32, Vec3)> {
    let d = p1 - p0;
    let oc = p0 - center;
    let a = d.dot(d);
    if a < 1e-8 {
        return None;
    }
    let b = 2.0 * oc.dot(d);
    let c = oc.dot(oc) - radius * radius;
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return None;
    }
    let sq = sqrt_f32(disc);
    let t = (-b - sq) / (2.0 * a);
    if (0.0..=1.0).contains(&t) {
        let hit = p0.lerp(p1, t);
        let n = (hit - center).normalize_or_zero();
        Some((t, n))
    } else {
        None
    }
}
