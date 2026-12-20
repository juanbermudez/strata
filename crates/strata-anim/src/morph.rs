//! Morph targets, tracks, and padded runtime weight vectors.

use alloc::string::String;
use alloc::vec::Vec;
use strata_core::math::lerp_f32;

use crate::clip::{bracket, hermite, AnimClip};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Interpolation {
    Step,
    #[default]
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

impl MorphTrack {
    /// Samples at clip-local seconds. Times must be strictly increasing.
    /// Cubic keys are stored as (incoming tangent, value, outgoing tangent).
    pub fn sample(&self, t: f32) -> Option<f32> {
        self.sample_motion(t).map(|sample| sample.value)
    }

    pub(crate) fn sample_motion(&self, t: f32) -> Option<MorphSample> {
        let stride = if self.interp == Interpolation::CubicSpline {
            3
        } else {
            1
        };
        if self.times.is_empty()
            || !t.is_finite()
            || self.times.len().checked_mul(stride)? != self.values.len()
        {
            return None;
        }
        let (a, b, alpha) = bracket(|i| self.times[i], self.times.len(), t, true);
        let value_at = |i| self.values[i * stride + stride / 2];
        let p = value_at(a);
        let span = self.times[b] - self.times[a];
        if span <= 0.0 || self.interp == Interpolation::Step {
            return Some(MorphSample {
                value: p,
                ..MorphSample::default()
            });
        }
        let q = value_at(b);
        if self.interp == Interpolation::Linear {
            return Some(MorphSample {
                value: lerp_f32(p, q, alpha),
                velocity: (q - p) / span,
                acceleration: 0.0,
            });
        }
        let curve = hermite(
            p,
            self.values[a * 3 + 2] * span,
            q,
            self.values[b * 3] * span,
        );
        Some(MorphSample {
            value: curve.eval(alpha),
            velocity: ((3.0 * curve.cubic * alpha + 2.0 * curve.quadratic) * alpha + curve.linear)
                / span,
            acceleration: ((6.0 * curve.cubic * alpha + 2.0 * curve.quadratic) / span) / span,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct MorphSample {
    pub(crate) value: f32,
    pub(crate) velocity: f32,
    pub(crate) acceleration: f32,
}

impl MorphSample {
    pub(crate) fn lerp(self, other: Self, alpha: f32) -> Self {
        Self {
            value: lerp_f32(self.value, other.value, alpha),
            velocity: lerp_f32(self.velocity, other.velocity, alpha),
            acceleration: lerp_f32(self.acceleration, other.acceleration, alpha),
        }
    }

    pub(crate) fn at_rate(mut self, rate: f32) -> Self {
        self.velocity *= rate;
        self.acceleration *= rate * rate;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MorphRig {
    pub target_names: Vec<String>,
    /// Indexed by graph clip, with omitted targets defaulting to zero.
    pub clip_tracks: Vec<Vec<MorphTrack>>,
}

impl MorphRig {
    pub(crate) fn sample_clip(
        &self,
        index: usize,
        clip: &AnimClip,
        phase: f32,
    ) -> Vec<MorphSample> {
        let mut samples = alloc::vec![MorphSample::default(); self.target_names.len()];
        if let Some(tracks) = self.clip_tracks.get(index).filter(|_| !samples.is_empty()) {
            let t = clip.local_time(phase * clip.duration_sec);
            for track in tracks {
                if let Some(slot) = samples.get_mut(usize::from(track.target)) {
                    if let Some(sample) = track.sample_motion(t) {
                        *slot = sample.at_rate(clip.duration_sec);
                    }
                }
            }
        }
        samples
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MorphWeights(pub Vec<f32>);

impl MorphWeights {
    pub fn with_target_count(target_count: usize) -> Self {
        Self(alloc::vec![0.0; target_count.next_multiple_of(4)])
    }

    pub fn clear(&mut self) {
        self.0.fill(0.0);
    }

    pub(crate) fn reset(&mut self, target_count: usize) {
        self.0.resize(target_count.next_multiple_of(4), 0.0);
        self.clear();
    }
}
