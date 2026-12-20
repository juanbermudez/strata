//! Procedural swing-twist distribution links evaluated before `ModelPose`.

use strata_core::math::{abs_f32, clamp_f32, max_f32};
use strata_core::{Quat, Vec3};

use crate::skeleton::JointId;
use crate::xform::{quat_slerp, JointTransform};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwistLink {
    pub source: JointId,
    pub target: JointId,
    pub axis_local: Vec3,
    pub fraction: f32,
}

/// Applies links in slice order. Each twist is composed in the target's rest frame.
pub fn apply_twist_links(
    links: &[TwistLink],
    rest: &[JointTransform],
    pose: &mut [JointTransform],
) {
    for link in links {
        let Some(source) = pose.get(link.source.index()).copied() else {
            continue;
        };
        let Some(target_rest) = rest.get(link.target.index()) else {
            continue;
        };
        let Some(target) = pose.get_mut(link.target.index()) else {
            continue;
        };
        let fraction = clamp_f32(link.fraction, 0.0, 1.0);
        let Vec3 { x, y, z } = link.axis_local;
        let scale = max_f32(abs_f32(x), max_f32(abs_f32(y), abs_f32(z)));
        if !x.is_finite()
            || !y.is_finite()
            || !z.is_finite()
            || scale == 0.0
            || !fraction.is_finite()
            || fraction == 0.0
        {
            target.rotation = target_rest.rotation;
            continue;
        }
        let axis = Vec3::new(x / scale, y / scale, z / scale).normalize_or_zero();
        let q = source.rotation.normalize();
        let along = Vec3::new(q.x, q.y, q.z).dot(axis);
        let projected = axis.scale(along);
        let twist = Quat::new(projected.x, projected.y, projected.z, q.w).normalize();
        target.rotation = target_rest.rotation * quat_slerp(Quat::IDENTITY, twist, fraction);
    }
}
