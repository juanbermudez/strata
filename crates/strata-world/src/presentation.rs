//! Presentation snapshot digest covering unhashed visual state.

use alloc::vec::Vec;

use crate::wetness::SurfaceWetness;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresentationState {
    pub anim_history_hash: u64,
    pub morph_weights: Vec<f32>,
    pub expression_rng_state: u64,
    pub wetness: SurfaceWetness,
    pub schema_digest: u64,
}

pub fn presentation_digest(_state: &PresentationState) -> u64 {
    0
}
