//! Conservative animated bounds from per-joint local boxes.

use strata_core::Vec3;

use crate::skeleton::SkinningPalette;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointBound {
    pub center: Vec3,
    pub radius: f32,
    pub half_extent: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

pub fn conservative_bounds(
    _palette: &SkinningPalette,
    _joint_bounds: &[JointBound],
    _max_morph_displacement: f32,
    _max_groom_reach: f32,
) -> Option<Aabb> {
    None
}
