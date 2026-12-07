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

impl ObstacleRecord {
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
    pub material_at: fn(f32, f32) -> u8,

    pub height_mm: [i16; TERRAIN_CELLS],
    pub craters: [CraterRecord; MAX_CRATERS],
    pub crater_count: usize,
    pub crater_cursor: usize,
    pub dirty_gen: u32,
}

impl TerrainField {
    pub fn new_flat(x_min: f32, x_max: f32, z_min: f32, z_max: f32) -> Self {
        Self {
            x_min,
            x_max,
            z_min,
            z_max,
            material_at: |_, _| 0,
            height_mm: [0; TERRAIN_CELLS],
            craters: [CraterRecord::default(); MAX_CRATERS],
            crater_count: 0,
            crater_cursor: 0,
            dirty_gen: 1,
        }
    }

    pub fn populate_from_fn<F: Fn(f32, f32) -> f32>(&mut self, f: F) {
        let dx = (self.x_max - self.x_min) / (TERRAIN_NX as f32 - 1.0);
        let dz = (self.z_max - self.z_min) / (TERRAIN_NZ as f32 - 1.0);
        for iz in 0..TERRAIN_NZ {
            let z = self.z_min + iz as f32 * dz;
            for ix in 0..TERRAIN_NX {
                let x = self.x_min + ix as f32 * dx;
                let h_mm = clamp_f32(round_f32(f(x, z) * 1000.0), -30000.0, 30000.0) as i16;
                self.height_mm[iz * TERRAIN_NX + ix] = h_mm;
            }
        }
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
    }

    pub fn stamp_crater(&mut self, x: f32, z: f32, radius_m: f32, depth_m: f32) {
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
    pub fn sample_height(&self, x: f32, z: f32) -> f32 {
        let u = clamp_f32(
            (x - self.x_min) / max_f32(1e-3, self.x_max - self.x_min),
            0.0,
            1.0,
        ) * (TERRAIN_NX as f32 - 1.0);
        let v = clamp_f32(
            (z - self.z_min) / max_f32(1e-3, self.z_max - self.z_min),
            0.0,
            1.0,
        ) * (TERRAIN_NZ as f32 - 1.0);
        let ix0 = (floor_f32(u) as usize).min(TERRAIN_NX - 1);
        let iz0 = (floor_f32(v) as usize).min(TERRAIN_NZ - 1);
        let ix1 = (ix0 + 1).min(TERRAIN_NX - 1);
        let iz1 = (iz0 + 1).min(TERRAIN_NZ - 1);
        let fx = u - ix0 as f32;
        let fz = v - iz0 as f32;

        let h00 = self.height_mm[iz0 * TERRAIN_NX + ix0] as f32 * 0.001;
        let h10 = self.height_mm[iz0 * TERRAIN_NX + ix1] as f32 * 0.001;
        let h01 = self.height_mm[iz1 * TERRAIN_NX + ix0] as f32 * 0.001;
        let h11 = self.height_mm[iz1 * TERRAIN_NX + ix1] as f32 * 0.001;
        let mut h = lerp_f32(lerp_f32(h00, h10, fx), lerp_f32(h01, h11, fx), fz);

        for i in 0..self.crater_count {
            let c = &self.craters[i];
            let dx = x - c.x;
            let dz = z - c.z;
            let lim = c.radius_m * 1.35;
            if abs_f32(dx) > lim || abs_f32(dz) > lim {
                continue;
            }
            let r = sqrt_f32(dx * dx + dz * dz) / c.radius_m;
            if r < 1.35 {
                let bowl = if r < 1.0 {
                    let t = 1.0 - r * r;
                    -c.depth_m * t * t
                } else {
                    0.0
                };
                let rim_offset = (r - 0.92) / 0.22;
                let rim = 0.22 * c.depth_m * exp_f32(-rim_offset * rim_offset);
                h += bowl + rim;
            }
        }
        h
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

    pub fn raycast_segment(&self, p0: Vec3, p1: Vec3) -> Option<(f32, Vec3, Vec3)> {
        let f0 = p0.y - self.sample_height(p0.x, p0.z);
        let f1 = p1.y - self.sample_height(p1.x, p1.z);
        if f0 > 0.0 && f1 > 0.0 {
            let mid = p0.lerp(p1, 0.5);
            if mid.y - self.sample_height(mid.x, mid.z) > 0.0 {
                return None;
            }
        }
        if f0 <= 0.0 {
            let s = self.sample_terrain(p0.x, p0.z);
            return Some((0.0, Vec3::new(p0.x, s.height_m + 0.04, p0.z), s.normal));
        }
        let mut lo = 0.0f32;
        let mut hi = 1.0f32;
        for _ in 0..5 {
            let mid_t = 0.5 * (lo + hi);
            let pm = p0.lerp(p1, mid_t);
            if pm.y - self.sample_height(pm.x, pm.z) > 0.0 {
                lo = mid_t;
            } else {
                hi = mid_t;
            }
        }
        let t = 0.5 * (lo + hi);
        let hit = p0.lerp(p1, t);
        let s = self.sample_terrain(hit.x, hit.z);
        Some((
            t,
            Vec3::new(hit.x, max_f32(hit.y, s.height_m + 0.04), hit.z),
            s.normal,
        ))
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

    fn sample_point_surface(
        &self,
        terrain: &TerrainField,
        x: f32,
        z: f32,
        max_step_h: f32,
    ) -> (f32, u8, i16) {
        let base_h = terrain.sample_height(x, z);
        let mut best_h = base_h;
        let mut best_mat = terrain.sample_material(x, z);
        let mut best_obs: i16 = -1;

        for i in 0..self.count {
            let o = &self.records[i];
            if !o.active || o.half_extents.y <= 0.02 {
                continue;
            }

            if o.half_extents.y > max_step_h {
                continue;
            }
            let (lx, lz) = o.world_to_local_xz(x, z);
            if abs_f32(lx) <= o.half_extents.x && abs_f32(lz) <= o.half_extents.z {
                let edge_x = clamp_f32((o.half_extents.x - abs_f32(lx)) / 0.35, 0.0, 1.0);
                let edge_z = clamp_f32((o.half_extents.z - abs_f32(lz)) / 0.35, 0.0, 1.0);
                let bevel = min_f32(edge_x, edge_z);
                let raw_top = o.surface_top_at_local_x(lx);
                let top_h = lerp_f32(base_h, raw_top, bevel * bevel * (3.0 - 2.0 * bevel));
                if top_h > best_h {
                    best_h = top_h;
                    best_mat = o.material;
                    best_obs = i as i16;
                }
            }
        }
        (best_h, best_mat, best_obs)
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
        let (hc, mat_c, obs_c) = self.sample_point_surface(terrain, x, z, max_step_h);
        let (hx0, _, _) = self.sample_point_surface(terrain, x - r, z, max_step_h);
        let (hx1, _, _) = self.sample_point_surface(terrain, x + r, z, max_step_h);
        let (hz0, _, _) = self.sample_point_surface(terrain, x, z - r, max_step_h);
        let (hz1, _, _) = self.sample_point_surface(terrain, x, z + r, max_step_h);

        let rim_max = max_f32(max_f32(hx0, hx1), max_f32(hz0, hz1));
        let h_support = max_f32(hc, lerp_f32(hc, rim_max, 0.55));
        let n = Vec3::new(hx0 - hx1, 2.0 * r, hz0 - hz1).normalize_or_zero();

        TerrainSample {
            height_m: h_support,
            normal: if n.len_sq() > 0.1 {
                n
            } else {
                Vec3::new(0.0, 1.0, 0.0)
            },
            material: mat_c,
            is_obstacle: obs_c >= 0,
            obstacle_idx: obs_c,
        }
    }

    pub fn is_inside_solid(&self, x: f32, z: f32, margin: f32, max_step_h: f32) -> bool {
        for i in 0..self.count {
            let o = &self.records[i];
            if !o.active || o.half_extents.y <= max_step_h {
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
                if !o.active || o.half_extents.y <= max_step_h {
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
                if !o.active || o.half_extents.y <= max_step_h {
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
                let mut cells = o.facade;
                let width = o.half_extents.x / 4.0;
                t_min = f32::INFINITY;
                while cells != 0 {
                    let cell = cells.trailing_zeros();
                    cells &= cells - 1;
                    let x = min.x + (cell % 8) as f32 * width;
                    let y = (cell / 8) as f32 * o.floor_height;
                    if let Some((t, n)) = raycast_aabb_segment(
                        start,
                        end,
                        Vec3::new(x, y, min.z),
                        Vec3::new(x + width, y + o.floor_height, o.half_extents.z),
                    ) {
                        if t < t_min {
                            t_min = t;
                            hit_n_local = n;
                        }
                    }
                }
            }
            if t_min <= nearest {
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
    let mut normal = Vec3::new(0.0, 1.0, 0.0);

    let axes = [
        (p0.x, d.x, min_b.x, max_b.x, 0u8),
        (p0.y, d.y, min_b.y, max_b.y, 1u8),
        (p0.z, d.z, min_b.z, max_b.z, 2u8),
    ];
    for (o, dir, bmin, bmax, axis) in axes {
        if abs_f32(dir) < 1e-6 {
            if o < bmin || o > bmax {
                return None;
            }
        } else {
            let inv = 1.0 / dir;
            let mut t1 = (bmin - o) * inv;
            let mut t2 = (bmax - o) * inv;
            let mut s = -1.0f32;
            if t1 > t2 {
                core::mem::swap(&mut t1, &mut t2);
                s = 1.0;
            }
            if t1 > t_min {
                t_min = t1;
                normal = match axis {
                    0 => Vec3::new(s, 0.0, 0.0),
                    1 => Vec3::new(0.0, s, 0.0),
                    _ => Vec3::new(0.0, 0.0, s),
                };
            }
            t_max = min_f32(t_max, t2);
            if t_min > t_max {
                return None;
            }
        }
    }
    Some((t_min, normal))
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
