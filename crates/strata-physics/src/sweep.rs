use crate::{ObstacleRayHit, ObstacleRegistry};
use strata_core::{
    math::{floor_f32, sqrt_f32},
    Bitboard64, BitboardLayout, Planar8x8, Vec3, Volumetric4x4x4,
};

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
/// Segment endpoints are in grid-local cell units. Simultaneous crossings advance all tied axes.
pub fn voxel_dda<L: VoxelLayout>(
    board: Bitboard64<L>,
    from: Vec3,
    to: Vec3,
) -> Option<(f32, [i32; 3])> {
    let origin = [from.x, from.y, from.z];
    let delta = [to.x - from.x, to.y - from.y, to.z - from.z];
    let mut t = 0f32;
    let mut end = 1f32;
    for i in 0..3 {
        let size = L::SIZE[i] as f32;
        let d = delta[i];
        let p = origin[i];
        if !d.is_finite() || !p.is_finite() {
            return None;
        }
        if d == 0. {
            if p < 0. || p >= size {
                return None;
            }
            continue;
        }
        let a = -p / d;
        let b = (size - p) / d;
        t = t.max(a.min(b));
        end = end.min(a.max(b));
    }
    if t > end {
        return None;
    }
    let mut cell = [0; 3];
    let mut step = [0; 3];
    let mut next = [f32::INFINITY; 3];
    for i in 0..3 {
        let pos = (origin[i] + t * delta[i]).clamp(0., L::SIZE[i] as f32);
        cell[i] = floor_f32(pos) as i32;
        if delta[i] < 0. && pos == cell[i] as f32 {
            cell[i] -= 1
        }
        if delta[i] != 0. {
            step[i] = if delta[i] > 0. { 1 } else { -1 };
            let edge = cell[i] + i32::from(step[i] > 0);
            next[i] = (edge as f32 - origin[i]) / delta[i];
        }
    }
    loop {
        if (0..3).any(|i| cell[i] < 0 || cell[i] >= L::SIZE[i]) {
            return None;
        }
        if L::occupied(board, cell) {
            return Some((t, cell));
        }
        t = next[0].min(next[1]).min(next[2]);
        if t > end {
            return None;
        }
        for i in 0..3 {
            if next[i] == t {
                cell[i] += step[i];
                next[i] += 1. / delta[i].abs()
            }
        }
    }
}
/// Continuous collision for an upright capsule against oriented boxes with a horizontal yaw.
/// On each interval between slab crossings, squared distance to a box is quadratic in time.
pub fn sweep_capsule(
    registry: &ObstacleRegistry,
    from: Vec3,
    to: Vec3,
    half_segment: f32,
    radius: f32,
) -> Option<ObstacleRayHit> {
    if radius < 0. || half_segment < 0. {
        return None;
    }
    let mut best: Option<ObstacleRayHit> = None;
    for (idx, o) in registry.records[..registry.count]
        .iter()
        .enumerate()
        .filter(|(_, o)| o.active)
    {
        let (x, z) = o.world_to_local_xz(from.x, from.z);
        let (ex, ez) = o.world_to_local_xz(to.x, to.z);
        let p = [x, from.y - o.center.y, z];
        let d = [ex - x, to.y - from.y, ez - z];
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
                        n += 1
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
                    cc += v * v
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
            if best.as_ref().is_none_or(|prev| {
                t < prev.t || (t == prev.t && o.id < registry.records[prev.obstacle_idx].id)
            }) {
                let local: [f32; 3] = core::array::from_fn(|i| {
                    let q = p[i] + t * d[i];
                    q - q.clamp(lo[i], hi[i])
                });
                let (nx, nz) = o.local_to_world_vec_xz(local[0], local[2]);
                let mut normal = Vec3::new(nx, local[1], nz).normalize_or_zero();
                if normal.len_sq() == 0. {
                    normal = (from - to).normalize_or_zero()
                }
                best = Some(ObstacleRayHit {
                    t,
                    point: from.lerp(to, t),
                    normal,
                    obstacle_idx: idx,
                });
            }
            break;
        }
    }
    best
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
