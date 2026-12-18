use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use strata_core::math::{clamp_f32, floor_f32, max_f32, min_f32, sqrt_f32};
use strata_core::Vec3;

pub const DEFAULT_GRID_CELL_M: f32 = 16.0;
const MAX_CELLS_PER_INSERT: i64 = 256;
const CELL_COORD_LIMIT: f32 = 1_000_000_000.0;

#[derive(Clone, Debug)]
pub struct UniformGrid16m {
    pub cell_m: f32,
    cells: BTreeMap<(i32, i32), Vec<u32>>,
    oversized: Vec<(u32, f32, f32, f32, f32)>,
}

impl Default for UniformGrid16m {
    fn default() -> Self {
        Self::new()
    }
}

impl UniformGrid16m {
    pub fn new() -> Self {
        Self::with_cell_size(DEFAULT_GRID_CELL_M)
    }

    pub fn with_cell_size(cell_m: f32) -> Self {
        let valid_cell = if cell_m.is_finite() && cell_m > 0.0 {
            cell_m
        } else {
            DEFAULT_GRID_CELL_M
        };
        Self {
            cell_m: valid_cell,
            cells: BTreeMap::new(),
            oversized: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.cells.clear();
        self.oversized.clear();
    }

    #[inline]
    fn effective_cell_m(&self) -> f32 {
        if self.cell_m.is_finite() && self.cell_m > 0.0 {
            self.cell_m
        } else {
            DEFAULT_GRID_CELL_M
        }
    }

    #[inline]
    fn cell_coord(&self, coord: f32) -> i32 {
        let scaled = floor_f32(coord / self.effective_cell_m());
        clamp_f32(scaled, -CELL_COORD_LIMIT, CELL_COORD_LIMIT) as i32
    }

    pub fn insert_aabb(&mut self, id: u32, min: Vec3, max: Vec3) {
        if !min.is_finite() || !max.is_finite() {
            return;
        }
        let min_x = min_f32(min.x, max.x);
        let max_x = max_f32(min.x, max.x);
        let min_z = min_f32(min.z, max.z);
        let max_z = max_f32(min.z, max.z);

        let cx0 = self.cell_coord(min_x);
        let cx1 = self.cell_coord(max_x);
        let cz0 = self.cell_coord(min_z);
        let cz1 = self.cell_coord(max_z);

        let span_x = (cx1 as i64 - cx0 as i64) + 1;
        let span_z = (cz1 as i64 - cz0 as i64) + 1;
        if span_x.saturating_mul(span_z) > MAX_CELLS_PER_INSERT {
            self.oversized.push((id, min_x, max_x, min_z, max_z));
            return;
        }

        for cx in cx0..=cx1 {
            for cz in cz0..=cz1 {
                self.cells.entry((cx, cz)).or_default().push(id);
            }
        }
    }

    pub fn query_aabb(&self, min: Vec3, max: Vec3, out: &mut Vec<u32>) {
        out.clear();
        if !min.is_finite() || !max.is_finite() {
            return;
        }
        let min_x = min_f32(min.x, max.x);
        let max_x = max_f32(min.x, max.x);
        let min_z = min_f32(min.z, max.z);
        let max_z = max_f32(min.z, max.z);

        let cx0 = self.cell_coord(min_x);
        let cx1 = self.cell_coord(max_x);
        let cz0 = self.cell_coord(min_z);
        let cz1 = self.cell_coord(max_z);

        let span_x = (cx1 as i64 - cx0 as i64) + 1;
        let span_z = (cz1 as i64 - cz0 as i64) + 1;
        let span_cells = span_x.saturating_mul(span_z);

        if span_cells <= self.cells.len() as i64 {
            for cx in cx0..=cx1 {
                for cz in cz0..=cz1 {
                    if let Some(bucket) = self.cells.get(&(cx, cz)) {
                        out.extend_from_slice(bucket);
                    }
                }
            }
        } else {
            for (&(cx, cz), bucket) in &self.cells {
                if cx >= cx0 && cx <= cx1 && cz >= cz0 && cz <= cz1 {
                    out.extend_from_slice(bucket);
                }
            }
        }

        for &(id, omin_x, omax_x, omin_z, omax_z) in &self.oversized {
            if omin_x <= max_x && omax_x >= min_x && omin_z <= max_z && omax_z >= min_z {
                out.push(id);
            }
        }

        out.sort_unstable();
        out.dedup();
    }
}

pub fn capsule_capsule_penetration(
    pos_a: Vec3,
    half_seg_a: f32,
    radius_a: f32,
    pos_b: Vec3,
    half_seg_b: f32,
    radius_b: f32,
) -> Option<(Vec3, f32)> {
    if !pos_a.is_finite()
        || !pos_b.is_finite()
        || !half_seg_a.is_finite()
        || !half_seg_b.is_finite()
        || !radius_a.is_finite()
        || !radius_b.is_finite()
        || half_seg_a < 0.0
        || half_seg_b < 0.0
        || radius_a < 0.0
        || radius_b < 0.0
    {
        return None;
    }

    let sum_r = radius_a + radius_b;
    if sum_r <= 0.0 {
        return None;
    }

    let a_min_y = pos_a.y - half_seg_a;
    let a_max_y = pos_a.y + half_seg_a;
    let b_min_y = pos_b.y - half_seg_b;
    let b_max_y = pos_b.y + half_seg_b;

    let dy = if a_min_y > b_max_y {
        a_min_y - b_max_y
    } else if b_min_y > a_max_y {
        a_max_y - b_min_y
    } else {
        0.0
    };

    let delta = Vec3::new(pos_a.x - pos_b.x, dy, pos_a.z - pos_b.z);
    let dist_sq = delta.len_sq();
    if dist_sq >= sum_r * sum_r {
        return None;
    }

    let dist = sqrt_f32(dist_sq);
    if dist >= sum_r {
        return None;
    }

    let depth = sum_r - dist;
    let normal = if dist > 1e-6 {
        delta.scale(1.0 / dist)
    } else {
        Vec3::new(1.0, 0.0, 0.0)
    };
    Some((normal, depth))
}
