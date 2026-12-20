//! Conservative animated bounds from per-joint local boxes.

use strata_core::math::{abs_f32, max_f32, min_f32};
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

/// Unions the transformed boxes. A zero half-extent uses the radius on all axes.
/// Returns `None` for empty, mismatched, or non-finite bounds data.
pub fn conservative_bounds(
    palette: &SkinningPalette,
    joint_bounds: &[JointBound],
    max_morph_displacement: f32,
    max_groom_reach: f32,
) -> Option<Aabb> {
    if joint_bounds.is_empty()
        || joint_bounds.len() != palette.matrices.len()
        || !max_morph_displacement.is_finite()
        || !max_groom_reach.is_finite()
    {
        return None;
    }
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for (matrix, bound) in palette.matrices.iter().zip(joint_bounds) {
        let half = if bound.half_extent == Vec3::ZERO {
            Vec3::new(bound.radius, bound.radius, bound.radius)
        } else {
            bound.half_extent
        };
        if half.x < 0.0 || half.y < 0.0 || half.z < 0.0 {
            return None;
        }
        let center = matrix.transform_point(bound.center);
        for (axis, c) in [center.x, center.y, center.z].into_iter().enumerate() {
            let row = axis * 4;
            let extent = abs_f32(matrix.0[row]) * half.x
                + abs_f32(matrix.0[row + 1]) * half.y
                + abs_f32(matrix.0[row + 2]) * half.z;
            let lo = c - extent;
            let hi = c + extent;
            if !lo.is_finite() || !hi.is_finite() {
                return None;
            }
            min[axis] = min_f32(min[axis], lo);
            max[axis] = max_f32(max[axis], hi);
        }
    }
    let margin = max_f32(0.0, max_morph_displacement) + max_f32(0.0, max_groom_reach);
    for (lo, hi) in min.iter_mut().zip(&mut max) {
        *lo -= margin;
        *hi += margin;
        if !lo.is_finite() || !hi.is_finite() {
            return None;
        }
    }
    Some(Aabb {
        min: Vec3::new(min[0], min[1], min[2]),
        max: Vec3::new(max[0], max[1], max[2]),
    })
}
