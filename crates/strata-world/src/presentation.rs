//! Presentation snapshot digest covering unhashed visual state.

use alloc::vec::Vec;

use strata_core::{canon_f32, DetHasher};

use crate::wetness::SurfaceWetness;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresentationState {
    pub anim_history_hash: u64,
    pub morph_weights: Vec<f32>,
    pub expression_rng_state: u64,
    pub wetness: SurfaceWetness,
    pub schema_digest: u64,
}

pub fn presentation_digest(state: &PresentationState) -> u64 {
    let mut hash = DetHasher::new();
    hash.write_u64(state.anim_history_hash);
    hash.write_u32(state.morph_weights.len() as u32);
    for &weight in &state.morph_weights {
        hash.write_u32(canon_f32(weight));
    }
    hash.write_u64(state.expression_rng_state);
    hash.write_u32(canon_f32(state.wetness.film));
    hash.write_u32(canon_f32(state.wetness.soak));
    hash.write_u64(state.schema_digest);
    hash.finish()
}
