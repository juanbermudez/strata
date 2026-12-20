//! Morph targets, tracks, and padded runtime weight vectors.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    Step,
    Linear,
    CubicSpline,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MorphTrack {
    pub target: u16,
    pub interp: Interpolation,
    pub times: Vec<f32>,
    pub values: Vec<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MorphRig {
    pub target_names: Vec<String>,
    pub clip_tracks: Vec<Vec<MorphTrack>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MorphWeights(pub Vec<f32>);

impl MorphWeights {
    pub fn with_target_count(target_count: usize) -> Self {
        let aligned = (target_count + 3) & !3;
        Self(alloc::vec![0.0; aligned])
    }

    pub fn clear(&mut self) {
        self.0.fill(0.0);
    }
}
