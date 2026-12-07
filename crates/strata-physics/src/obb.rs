use strata_core::{math::abs_f32, Quat, Vec3};

#[derive(Copy, Clone, Debug)]
pub struct HitboxObb {
    pub zone: u8,

    pub parent: u8,
    pub center_local: Vec3,
    pub half: Vec3,
    pub yaw_local: f32,
}

impl HitboxObb {
    pub const EMPTY: Self = Self {
        zone: 0,
        parent: 0,
        center_local: Vec3::ZERO,
        half: Vec3::ZERO,
        yaw_local: 0.0,
    };

    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        zone: u8,
        parent: u8,
        cx: f32,
        cy: f32,
        cz: f32,
        hx: f32,
        hy: f32,
        hz: f32,
        yaw_local: f32,
    ) -> Self {
        Self {
            zone,
            parent,
            center_local: Vec3::new(cx, cy, cz),
            half: Vec3::new(hx, hy, hz),
            yaw_local,
        }
    }

    #[inline]
    pub fn is_valid(&self) -> bool {
        self.half.x > 0.01 && self.half.y > 0.01 && self.half.z > 0.01
    }
}
#[derive(Copy, Clone, Debug)]
pub struct ObbRayHit {
    pub t: f32,
    pub point_sim: Vec3,
    pub normal_sim: Vec3,
    pub zone: u8,
}

#[inline]
pub fn raycast_single_obb_gl(
    p0_gl: Vec3,
    p1_gl: Vec3,
    entity_origin_gl: Vec3,
    q_parent: Quat,
    obb: &HitboxObb,
    inflate: f32,
) -> Option<(f32, Vec3)> {
    if !obb.is_valid() || !inflate.is_finite() {
        return None;
    }
    let hx = obb.half.x + inflate;
    let hy = obb.half.y + inflate;
    let hz = obb.half.z + inflate;
    if hx <= 0.01 || hy <= 0.01 || hz <= 0.01 {
        return None;
    }

    let q_obb = obb.rotation(q_parent);
    let center = entity_origin_gl + q_parent.rotate_vec3(obb.center_local);
    let inverse = q_obb.conjugate();
    let half = Vec3::new(hx, hy, hz);
    let (t, normal) = crate::raycast_aabb_segment(
        inverse.rotate_vec3(p0_gl - center),
        inverse.rotate_vec3(p1_gl - center),
        -half,
        half,
    )?;
    Some((t, q_obb.rotate_vec3(normal).normalize_or_zero()))
}

/// A hit on the occupied cells of a body, in the query's coordinate frame.
#[derive(Clone, Copy, Debug)]
pub struct OccupiedObbHit {
    pub hit: ObbRayHit,
    pub cell: [i32; 3],
    pub body_id: u32,
    pub material: u8,
}

impl HitboxObb {
    pub fn raycast(
        &self,
        from: Vec3,
        to: Vec3,
        origin: Vec3,
        orientation: Quat,
    ) -> Option<ObbRayHit> {
        let (t, normal) = raycast_single_obb_gl(from, to, origin, orientation, self, 0.0)?;
        Some(ObbRayHit {
            t,
            point_sim: from.lerp(to, t),
            normal_sim: normal,
            zone: self.zone,
        })
    }

    /// Sweeps through a posed occupancy grid. A planar layout may have zero
    /// thickness, in which case a crossing samples the cells on its plane.
    #[allow(clippy::too_many_arguments)]
    pub fn raycast_occupied<L: crate::VoxelLayout>(
        &self,
        board: strata_core::Bitboard64<L>,
        from: Vec3,
        to: Vec3,
        origin: Vec3,
        orientation: Quat,
        body_id: u32,
        material: u8,
    ) -> Option<OccupiedObbHit> {
        use crate::voxel_hit;

        if !self.half.is_finite()
            || self.half.x <= 0.0
            || self.half.y <= 0.0
            || self.half.z < 0.0
            || (self.half.z == 0.0 && L::SIZE[2] != 1)
        {
            return None;
        }

        let orientation = orientation.normalize();
        let rotation = self.rotation(orientation);
        let center = origin + orientation.rotate_vec3(self.center_local);
        let inverse = rotation.conjugate();
        let a = inverse.rotate_vec3(from - center);
        let b = inverse.rotate_vec3(to - center);
        let grid = |point: Vec3| {
            let uv = |coordinate: f32, half: f32, count: i32| {
                (coordinate / half + 1.0) * (0.5 * count as f32)
            };
            Vec3::new(
                uv(point.x, self.half.x, L::SIZE[0]),
                uv(point.y, self.half.y, L::SIZE[1]),
                if self.half.z == 0.0 {
                    0.5
                } else {
                    uv(point.z, self.half.z, L::SIZE[2])
                },
            )
        };
        let (t, cell, normal) = if self.half.z == 0.0 && a.z != b.z {
            let t = a.z / (a.z - b.z);
            if !(0.0..=1.0).contains(&t) {
                return None;
            }
            let sample = grid(a.lerp(b, t));
            let hit = voxel_hit(board, sample, sample)?;
            (t, hit.cell, Vec3::new(0.0, 0.0, (a.z - b.z).signum()))
        } else {
            if self.half.z == 0.0 && a.z != 0.0 {
                return None;
            }
            let hit = voxel_hit(board, grid(a), grid(b))?;
            (hit.t, hit.cell, hit.normal)
        };
        Some(OccupiedObbHit {
            hit: ObbRayHit {
                t,
                point_sim: from.lerp(to, t),
                normal_sim: rotation.rotate_vec3(normal).normalize_or_zero(),
                zone: self.zone,
            },
            cell,
            body_id,
            material,
        })
    }

    fn rotation(&self, parent: Quat) -> Quat {
        if abs_f32(self.yaw_local) > 1e-5 {
            (parent * Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), -self.yaw_local)).normalize()
        } else {
            parent
        }
    }
}
