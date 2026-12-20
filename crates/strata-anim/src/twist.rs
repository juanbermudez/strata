//! Procedural swing-twist distribution links evaluated before `ModelPose`.

use strata_core::Vec3;

use crate::skeleton::JointId;
use crate::xform::JointTransform;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwistLink {
    pub source: JointId,
    pub target: JointId,
    pub axis_local: Vec3,
    pub fraction: f32,
}

pub fn apply_twist_links(
    _links: &[TwistLink],
    _rest: &[JointTransform],
    _pose: &mut [JointTransform],
) {
}
