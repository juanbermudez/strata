//! Post-IK compact-angular-RBF corrective drivers.

use alloc::vec::Vec;
use strata_core::math::{abs_f32, acos_f32, clamp_f32, max_f32, min_f32};
use strata_core::Quat;

use crate::morph::MorphWeights;
use crate::skeleton::JointId;
use crate::xform::quat_dot;

#[derive(Clone, Debug, PartialEq)]
pub struct CorrectiveDriver {
    pub id: u32,
    pub joints: Vec<(JointId, Quat)>,
    pub radius_rad: f32,
    pub target: u16,
    pub gain: f32,
    pub wrinkle_zone: Option<u8>,
}

/// Evaluates against final local joint rotations. Use unique driver IDs for
/// reproducible accumulation across reorderings.
pub fn evaluate_correctives(
    drivers: &[CorrectiveDriver],
    locals: &[Quat],
    weights: &mut MorphWeights,
    wrinkles: &mut [f32; 4],
) {
    let mut order: Vec<_> = (0..drivers.len()).collect();
    order.sort_by_key(|&i| drivers[i].id);
    for i in order {
        let driver = &drivers[i];
        let radius = driver.radius_rad;
        if !radius.is_finite() || radius <= 0.0 || !driver.gain.is_finite() {
            continue;
        }
        let distance_sq = driver.joints.iter().try_fold(0.0, |sum, (joint, center)| {
            let dot = abs_f32(quat_dot(*locals.get(joint.index())?, *center));
            if !dot.is_finite() {
                return None;
            }
            let normalized_angle = (2.0 * acos_f32(min_f32(1.0, dot))) / radius;
            Some(sum + normalized_angle * normalized_angle)
        });
        let Some(distance_sq) = distance_sq else {
            continue;
        };
        let falloff = max_f32(0.0, 1.0 - distance_sq);
        let contribution = falloff * falloff * driver.gain;
        if let Some(weight) = weights.0.get_mut(usize::from(driver.target)) {
            *weight += contribution;
        }
        if let Some(weight) = driver
            .wrinkle_zone
            .and_then(|zone| wrinkles.get_mut(usize::from(zone)))
        {
            *weight += contribution;
        }
    }
    for weight in weights.0.iter_mut().chain(wrinkles) {
        *weight = clamp_f32(max_f32(*weight, 0.0), 0.0, 1.0);
    }
}
