use alloc::vec::Vec;
use strata_core::Vec3;

pub const DEFAULT_GRID_CELL_M: f32 = 16.0;

#[derive(Clone, Debug, Default)]
pub struct UniformGrid16m {
    pub cell_m: f32,
}

impl UniformGrid16m {
    pub fn new() -> Self {
        Self {
            cell_m: DEFAULT_GRID_CELL_M,
        }
    }

    pub fn clear(&mut self) {}

    pub fn insert_aabb(&mut self, _id: u32, _min: Vec3, _max: Vec3) {}

    pub fn query_aabb(&self, _min: Vec3, _max: Vec3, out: &mut Vec<u32>) {
        out.clear();
    }
}

pub fn capsule_capsule_penetration(
    _pos_a: Vec3,
    _half_seg_a: f32,
    _radius_a: f32,
    _pos_b: Vec3,
    _half_seg_b: f32,
    _radius_b: f32,
) -> Option<(Vec3, f32)> {
    None
}
