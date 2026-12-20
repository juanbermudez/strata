//! Post-IK compact-angular-RBF corrective drivers.

use alloc::vec::Vec;
use strata_core::Quat;

use crate::morph::MorphWeights;
use crate::skeleton::JointId;

#[derive(Clone, Debug, PartialEq)]
pub struct CorrectiveDriver {
    pub id: u32,
    pub joints: Vec<(JointId, Quat)>,
    pub radius_rad: f32,
    pub target: u16,
    pub gain: f32,
    pub wrinkle_zone: Option<u8>,
}

pub fn evaluate_correctives(
    _drivers: &[CorrectiveDriver],
    _locals: &[Quat],
    _weights: &mut MorphWeights,
    _wrinkles: &mut [f32; 4],
) {
}
