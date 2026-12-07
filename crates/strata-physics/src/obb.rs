use strata_core::{
    math::{abs_f32, min_f32},
    Quat, Vec3,
};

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
fn quat_conjugate(q: Quat) -> Quat {
    Quat::new(-q.x, -q.y, -q.z, q.w)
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
    if !obb.is_valid() {
        return None;
    }
    let hx = obb.half.x + inflate;
    let hy = obb.half.y + inflate;
    let hz = obb.half.z + inflate;
    if hx <= 0.01 || hy <= 0.01 || hz <= 0.01 {
        return None;
    }

    let q_obb = if abs_f32(obb.yaw_local) > 1e-5 {
        (q_parent * Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), -obb.yaw_local)).normalize()
    } else {
        q_parent
    };
    let center_gl = entity_origin_gl + q_parent.rotate_vec3(obb.center_local);
    let q_inv = quat_conjugate(q_obb);

    let l0 = q_inv.rotate_vec3(p0_gl - center_gl);
    let l1 = q_inv.rotate_vec3(p1_gl - center_gl);
    let d = l1 - l0;

    let mut t_min = 0.0f32;
    let mut t_max = 1.0f32;
    let mut hit_n_local = Vec3::new(0.0, 1.0, 0.0);

    let axes = [
        (l0.x, d.x, hx, 0u8),
        (l0.y, d.y, hy, 1u8),
        (l0.z, d.z, hz, 2u8),
    ];
    for (o, dir, half, axis) in axes {
        if abs_f32(dir) < 1e-6 {
            if o < -half || o > half {
                return None;
            }
        } else {
            let inv = 1.0 / dir;
            let mut t1 = (-half - o) * inv;
            let mut t2 = (half - o) * inv;
            let mut s = -1.0f32;
            if t1 > t2 {
                core::mem::swap(&mut t1, &mut t2);
                s = 1.0;
            }
            if t1 > t_min {
                t_min = t1;
                hit_n_local = match axis {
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
    let world_n_gl = q_obb.rotate_vec3(hit_n_local).normalize_or_zero();
    Some((t_min, world_n_gl))
}
