use crate::{ObstacleRayHit, ObstacleRecord, ObstacleRegistry};
use strata_core::{math::sqrt_f32, Bitboard64, BitboardLayout, Planar8x8, Vec3, Volumetric4x4x4};

pub trait VoxelLayout: BitboardLayout {
    const SIZE: [i32; 3];
    fn occupied(board: Bitboard64<Self>, cell: [i32; 3]) -> bool;
}
impl VoxelLayout for Planar8x8 {
    const SIZE: [i32; 3] = [8, 8, 1];
    fn occupied(board: Bitboard64<Self>, [x, y, _]: [i32; 3]) -> bool {
        board.is_set(x as u8, y as u8)
    }
}
impl VoxelLayout for Volumetric4x4x4 {
    const SIZE: [i32; 3] = [4, 4, 4];
    fn occupied(board: Bitboard64<Self>, [x, y, z]: [i32; 3]) -> bool {
        board.is_set_3d(x as u8, y as u8, z as u8)
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoxelHit {
    pub t: f32,
    pub cell: [i32; 3],
    pub normal: Vec3,
}

/// Segment endpoints are in grid-local cell units. A seam belongs to the cell
/// in the direction of travel, with X/Y/Z priority for the reported normal.
pub fn voxel_dda<L: VoxelLayout>(
    board: Bitboard64<L>,
    from: Vec3,
    to: Vec3,
) -> Option<(f32, [i32; 3])> {
    let hit = voxel_hit(board, from, to)?;
    Some((hit.t, hit.cell))
}

pub fn voxel_hit<L: VoxelLayout>(board: Bitboard64<L>, from: Vec3, to: Vec3) -> Option<VoxelHit> {
    if !from.is_finite() || !to.is_finite() || board.is_empty() {
        return None;
    }
    let origin = [from.x, from.y, from.z].map(f64::from);
    let end = [to.x, to.y, to.z].map(f64::from);
    let delta: [f64; 3] = core::array::from_fn(|i| end[i] - origin[i]);
    let (mut t, mut end) = (0.0f64, 1.0f64);
    let mut normal = Vec3::ZERO;
    let step = delta.map(|d| i32::from(d > 0.0) - i32::from(d < 0.0));
    for i in 0..3 {
        let size = f64::from(L::SIZE[i]);
        let (p, d) = (origin[i], delta[i]);
        if d == 0.0 {
            if p < 0.0 || p >= size {
                return None;
            }
            continue;
        }
        let a = -p / d;
        let b = (size - p) / d;
        if a.min(b) > t || (a.min(b) == t && normal == Vec3::ZERO) {
            t = a.min(b);
            normal = axis_normal(i, -(step[i] as f32));
        }
        end = end.min(a.max(b));
    }
    if t > end {
        return None;
    }
    let mut cell = core::array::from_fn(|i| {
        let pos = (origin[i] + t * delta[i]).clamp(0.0, f64::from(L::SIZE[i]));
        let integer = pos as i32;
        integer - i32::from(step[i] < 0 && pos == f64::from(integer))
    });
    loop {
        if (0..3).any(|i| cell[i] < 0 || cell[i] >= L::SIZE[i]) {
            return None;
        }
        if L::occupied(board, cell) {
            return Some(VoxelHit {
                t: t as f32,
                cell,
                normal,
            });
        }
        let next: [f64; 3] = core::array::from_fn(|i| {
            if step[i] == 0 {
                f64::INFINITY
            } else {
                let edge = cell[i] + i32::from(step[i] > 0);
                (f64::from(edge) - origin[i]) / delta[i]
            }
        });
        t = next[0].min(next[1]).min(next[2]);
        if t > end {
            return None;
        }
        normal = Vec3::ZERO;
        for i in 0..3 {
            if next[i] == t {
                cell[i] += step[i];
                if normal == Vec3::ZERO {
                    normal = axis_normal(i, -(step[i] as f32));
                }
            }
        }
    }
}

fn axis_normal(axis: usize, sign: f32) -> Vec3 {
    match axis {
        0 => Vec3::new(sign, 0.0, 0.0),
        1 => Vec3::new(0.0, sign, 0.0),
        _ => Vec3::new(0.0, 0.0, sign),
    }
}

/// Continuous collision for an upright capsule against yaw-oriented boxes.
pub fn sweep_capsule(
    registry: &ObstacleRegistry,
    from: Vec3,
    to: Vec3,
    half_segment: f32,
    radius: f32,
) -> Option<ObstacleRayHit> {
    capsule_contact(registry, from, to, half_segment, radius, |_| true, false)
}

pub(crate) fn capsule_contact(
    registry: &ObstacleRegistry,
    from: Vec3,
    to: Vec3,
    half_segment: f32,
    radius: f32,
    should_test: impl Fn(&ObstacleRecord) -> bool,
    entering_only: bool,
) -> Option<ObstacleRayHit> {
    if !from.is_finite()
        || !to.is_finite()
        || !radius.is_finite()
        || radius < 0.0
        || !half_segment.is_finite()
        || half_segment < 0.0
    {
        return None;
    }
    let mut best: Option<ObstacleRayHit> = None;
    for (idx, obstacle) in registry.records[..registry.count].iter().enumerate() {
        if !obstacle.active
            || !obstacle.half_extents.is_finite()
            || obstacle.half_extents.x <= 0.0
            || obstacle.half_extents.y <= 0.0
            || obstacle.half_extents.z <= 0.0
            || !should_test(obstacle)
        {
            continue;
        }
        let Some((t, normal)) = capsule_against_box(obstacle, from, to, half_segment, radius)
        else {
            continue;
        };
        if entering_only && (to - from).dot(normal) >= 0.0 {
            continue;
        }
        if best.is_none_or(|prev| {
            t < prev.t || (t == prev.t && obstacle.id < registry.records[prev.obstacle_idx].id)
        }) {
            best = Some(ObstacleRayHit {
                t,
                point: from.lerp(to, t),
                normal,
                obstacle_idx: idx,
            });
        }
    }
    best
}

fn capsule_against_box(
    o: &ObstacleRecord,
    from: Vec3,
    to: Vec3,
    half_segment: f32,
    radius: f32,
) -> Option<(f32, Vec3)> {
    let (x, z) = o.world_to_local_xz(from.x, from.z);
    let (ex, ez) = o.world_to_local_xz(to.x, to.z);
    let p = [x, from.y - o.center.y, z];
    let d = [ex - x, to.y - from.y, ez - z];
    // Expand only along the capsule's segment. The sphere radius is handled
    // with true Euclidean distance, including the rounded edges and corners.
    let lo = [-o.half_extents.x, -half_segment, -o.half_extents.z];
    let hi = [
        o.half_extents.x,
        o.half_extents.y + half_segment,
        o.half_extents.z,
    ];
    let mut cuts = [1.; 8];
    cuts[0] = 0.;
    let mut n = 2;
    for i in 0..3 {
        if d[i] != 0. {
            for edge in [lo[i], hi[i]] {
                let t = (edge - p[i]) / d[i];
                if t > 0. && t < 1. {
                    cuts[n] = t;
                    n += 1;
                }
            }
        }
    }
    cuts[..n].sort_unstable_by(f32::total_cmp);
    for span in cuts[..n].windows(2) {
        let (a, b) = (span[0], span[1]);
        let mid = (a + b) * 0.5;
        let (mut aa, mut bb, mut cc) = (0., 0., -radius * radius);
        for i in 0..3 {
            let q = p[i] + mid * d[i];
            let edge = q.clamp(lo[i], hi[i]);
            if q != edge {
                let v = p[i] + a * d[i] - edge;
                aa += d[i] * d[i];
                bb += v * d[i];
                cc += v * v;
            }
        }
        let t = if cc <= 0. {
            a
        } else {
            let disc = bb * bb - aa * cc;
            if aa == 0. || bb >= 0. || disc < 0. {
                continue;
            }
            a + cc / (-bb + sqrt_f32(disc))
        };
        if t > b {
            continue;
        }
        let q: [f32; 3] = core::array::from_fn(|i| p[i] + t * d[i]);
        let local = Vec3::new(
            q[0] - q[0].clamp(lo[0], hi[0]),
            q[1] - q[1].clamp(lo[1], hi[1]),
            q[2] - q[2].clamp(lo[2], hi[2]),
        );
        let local_normal = if local.len_sq() > 1e-10 {
            local.normalize_or_zero()
        } else {
            let mut face = (f32::INFINITY, Vec3::ZERO);
            for i in 0..3 {
                for (distance, sign) in [(q[i] - lo[i], -1.0), (hi[i] - q[i], 1.0)] {
                    if distance < face.0 {
                        face = (distance, axis_normal(i, sign));
                    }
                }
            }
            face.1
        };
        let (nx, nz) = o.local_to_world_vec_xz(local_normal.x, local_normal.z);
        return Some((t, Vec3::new(nx, local_normal.y, nz).normalize_or_zero()));
    }
    None
}

#[derive(Clone, Copy, Debug)]
pub struct CapsuleSlide {
    pub position: Vec3,
    pub remaining: Vec3,
    pub contacts: [Option<ObstacleRayHit>; 2],
}

impl ObstacleRegistry {
    /// Resolve two contacts in earliest-hit order. Step-height obstacles supply
    /// foot support while taller boxes constrain the capsule's motion.
    pub fn sweep_capsule_slide(
        &self,
        from: Vec3,
        displacement: Vec3,
        half_segment: f32,
        radius: f32,
        max_step_height: f32,
    ) -> CapsuleSlide {
        let mut position = from;
        let mut remaining = displacement;
        let mut contacts = [None; 2];
        for contact in &mut contacts {
            let Some(hit) = capsule_contact(
                self,
                position,
                position + remaining,
                half_segment,
                radius,
                |o| o.top_height() > max_step_height,
                true,
            ) else {
                position = position + remaining;
                remaining = Vec3::ZERO;
                break;
            };
            *contact = Some(hit);
            position = hit.point + hit.normal.scale(0.0001);
            remaining = remaining.scale(1.0 - hit.t).project_onto_plane(hit.normal);
        }
        CapsuleSlide {
            position,
            remaining,
            contacts,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fast_crossing_and_corner() {
        let b = Bitboard64::<Volumetric4x4x4>::from_bits(
            1 << Bitboard64::<Volumetric4x4x4>::bit_index_3d(2, 2, 2),
        );
        assert_eq!(
            voxel_dda(b, Vec3::new(-10., 2.5, 2.5), Vec3::new(10., 2.5, 2.5)),
            Some((0.6, [2, 2, 2]))
        );
        assert_eq!(
            voxel_dda(b, Vec3::ZERO, Vec3::new(4., 4., 4.)),
            Some((0.5, [2, 2, 2]))
        );
    }
}
