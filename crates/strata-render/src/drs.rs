//! Closed-loop dynamic resolution.
//!
//! [`DrsGovernor`] turns measured frame times into a render scale with
//! asymmetric hysteresis: one slow frame (above `1.05 x` target) drops the
//! scale at once, while recovery waits for a run of fast frames (below
//! `0.82 x` target) and climbs in small steps, so the image does not shimmer.
//! While a replay capture is active the scale is pinned to `1.0`, so golden
//! captures stay pixel-exact. A scale stuck at its floor for
//! [`DRS_SATURATION_FRAMES`] frames is reported as `budget_saturated`.
//!
//! The governor is pure arithmetic on its inputs: the same frame-time
//! sequence always yields the same scale sequence.

use crate::RenderScaleConfig;

/// A frame slower than `target * DRS_DROP_RATIO` drops the scale.
pub const DRS_DROP_RATIO: f32 = 1.05;
/// A frame faster than `target * DRS_RECOVER_RATIO` counts toward recovery.
pub const DRS_RECOVER_RATIO: f32 = 0.82;
/// Consecutive frames at `min_scale` before the budget is saturated.
pub const DRS_SATURATION_FRAMES: u32 = 30;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrsGovernorConfig {
    pub target_frame_ms: f32,
    pub min_scale: f32,
    pub max_scale: f32,
    /// Scale removed by one slow frame.
    pub drop_step: f32,
    /// Scale added after `recover_hold_frames` fast frames in a row.
    pub recover_step: f32,
    pub recover_hold_frames: u32,
    /// Pin the scale to `1.0` while a replay capture is active.
    pub capture_lock: bool,
}

impl Default for DrsGovernorConfig {
    fn default() -> Self {
        Self {
            target_frame_ms: 16.67,
            min_scale: 0.5,
            max_scale: 1.0,
            drop_step: 0.08,
            recover_step: 0.02,
            recover_hold_frames: 8,
            capture_lock: true,
        }
    }
}

impl DrsGovernorConfig {
    pub fn validate(&self) -> Result<(), String> {
        let finite_pos = |v: f32| v.is_finite() && v > 0.0;
        if !finite_pos(self.target_frame_ms) {
            return Err(format!(
                "target_frame_ms {} must be positive",
                self.target_frame_ms
            ));
        }
        if !(finite_pos(self.min_scale)
            && self.min_scale <= self.max_scale
            && self.max_scale <= 4.0)
        {
            return Err(format!(
                "scale range {}..={} must satisfy 0 < min <= max <= 4",
                self.min_scale, self.max_scale
            ));
        }
        if !(finite_pos(self.drop_step) && finite_pos(self.recover_step)) {
            return Err("drop_step and recover_step must be positive".into());
        }
        if self.recover_hold_frames == 0 {
            return Err("recover_hold_frames must be at least 1".into());
        }
        Ok(())
    }
}

/// Output of one [`DrsGovernor::observe_frame`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrsDecision {
    /// Scale to render the next frame at.
    pub scale_factor: f32,
    /// The scale has sat at `min_scale` for at least
    /// [`DRS_SATURATION_FRAMES`] frames: resolution alone cannot meet the
    /// target, so the scene's cost must come down.
    pub budget_saturated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DrsGovernor {
    config: DrsGovernorConfig,
    scale: f32,
    fast_run: u32,
    pinned_frames: u32,
    frames: u64,
}

/// Rounds to 1/10000 so repeated steps land on exact decimal scales.
fn quantize(v: f32) -> f32 {
    (v * 10_000.0).round() / 10_000.0
}

impl DrsGovernor {
    /// Starts at `max_scale`.
    pub fn new(config: DrsGovernorConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(Self {
            config,
            scale: config.max_scale,
            fast_run: 0,
            pinned_frames: 0,
            frames: 0,
        })
    }

    pub fn config(&self) -> &DrsGovernorConfig {
        &self.config
    }

    /// Current governed scale (ignores an active capture lock).
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Frames observed so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Consecutive frames spent at `min_scale`.
    pub fn pinned_frames(&self) -> u32 {
        self.pinned_frames
    }

    /// Feeds one measured frame time and returns the scale for the next
    /// frame. Non-finite or non-positive times leave the state unchanged.
    /// During an active capture with `capture_lock`, the reported scale is
    /// `1.0` and the governed state is held, then resumes afterwards.
    pub fn observe_frame(&mut self, measured_ms: f32, capture_active: bool) -> DrsDecision {
        self.frames += 1;
        let c = self.config;
        if capture_active && c.capture_lock {
            self.fast_run = 0;
            return DrsDecision {
                scale_factor: 1.0,
                budget_saturated: false,
            };
        }
        if measured_ms.is_finite() && measured_ms > 0.0 {
            if measured_ms > c.target_frame_ms * DRS_DROP_RATIO {
                self.scale = quantize((self.scale - c.drop_step).max(c.min_scale));
                self.fast_run = 0;
            } else if measured_ms < c.target_frame_ms * DRS_RECOVER_RATIO {
                self.fast_run += 1;
                if self.fast_run >= c.recover_hold_frames {
                    self.scale = quantize((self.scale + c.recover_step).min(c.max_scale));
                    self.fast_run = 0;
                }
            } else {
                self.fast_run = 0;
            }
        }
        if self.scale <= c.min_scale {
            self.pinned_frames = self.pinned_frames.saturating_add(1);
        } else {
            self.pinned_frames = 0;
        }
        DrsDecision {
            scale_factor: self.scale,
            budget_saturated: self.pinned_frames >= DRS_SATURATION_FRAMES,
        }
    }

    /// Writes a decision into a renderer scale config.
    pub fn apply(decision: DrsDecision, target: &mut RenderScaleConfig) {
        target.scale_factor = decision.scale_factor;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimerSource {
    GpuBoundary,
    CpuWait,
    Proxy,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DrsSample {
    GpuTimestamp(f32),
    Proxy(f32),
}

impl DrsSample {
    pub fn ms(self) -> f32 {
        match self {
            Self::GpuTimestamp(ms) | Self::Proxy(ms) => ms,
        }
    }

    pub fn timer_source(self) -> TimerSource {
        match self {
            Self::GpuTimestamp(_) => TimerSource::GpuBoundary,
            Self::Proxy(_) => TimerSource::Proxy,
        }
    }

    pub fn counts_for_gpu_budget(self) -> bool {
        matches!(self, Self::GpuTimestamp(_))
    }
}

pub const GPU_TS_RING_SLOTS: usize = 3;
pub const GPU_TS_MAX_PASSES: usize = 8;
pub const GPU_TS_QUERIES_PER_SLOT: u32 = (GPU_TS_MAX_PASSES * 2) as u32;
pub const FRAME_SPIKE_RING_CAP: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuPassTiming {
    pub pass_name: &'static str,
    pub start_ns: u64,
    pub end_ns: u64,
    pub raw_span_ms: f64,
    pub marginal_added_ms: f64,
    pub overlapped: bool,
}

#[derive(Clone, Debug, Default)]
pub struct GpuTimestampRing {
    pub slots_filled: u64,
    pub last_timer_source: Option<TimerSource>,
    pub last_passes: Vec<GpuPassTiming>,
}

impl GpuTimestampRing {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn slot_count(&self) -> usize {
        GPU_TS_RING_SLOTS
    }

    pub fn max_passes(&self) -> usize {
        GPU_TS_MAX_PASSES
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameSpikeEntry {
    pub frame_index: u64,
    pub timer_source: TimerSource,
    pub frame_ms: f64,
    pub over_budget_ms: f64,
    pub top_pass_name: &'static str,
    pub top_pass_ms: f64,
}

#[derive(Clone, Debug)]
pub struct FrameSpikeRing {
    entries: Vec<FrameSpikeEntry>,
    capacity: usize,
}

impl Default for FrameSpikeRing {
    fn default() -> Self {
        Self::new(FRAME_SPIKE_RING_CAP)
    }
}

impl FrameSpikeRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::new(),
            capacity: capacity.max(1),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn entries(&self) -> &[FrameSpikeEntry] {
        &self.entries
    }

    pub fn push(&mut self, entry: FrameSpikeEntry) {
        if self.entries.len() >= self.capacity {
            self.entries.remove(0);
        }
        self.entries.push(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gov() -> DrsGovernor {
        DrsGovernor::new(DrsGovernorConfig::default()).unwrap()
    }

    #[test]
    fn one_slow_frame_drops_fast_and_recovery_waits_eight_frames() {
        let mut g = gov();
        assert_eq!(g.observe_frame(18.0, false).scale_factor, 0.92);
        // Inside the dead band: no change, and the fast run resets.
        assert_eq!(g.observe_frame(16.0, false).scale_factor, 0.92);
        for i in 0..7 {
            assert_eq!(g.observe_frame(10.0, false).scale_factor, 0.92, "frame {i}");
        }
        assert_eq!(g.observe_frame(10.0, false).scale_factor, 0.94);
        // A dead-band frame breaks the run.
        for _ in 0..7 {
            g.observe_frame(10.0, false);
        }
        g.observe_frame(15.0, false);
        assert_eq!(g.observe_frame(10.0, false).scale_factor, 0.94);
    }

    #[test]
    fn scale_clamps_and_saturation_fires_after_thirty_pinned_frames() {
        let mut g = gov();
        let mut first_saturated = None;
        for f in 0..60 {
            let d = g.observe_frame(40.0, false);
            assert!(d.scale_factor >= 0.5);
            if d.budget_saturated && first_saturated.is_none() {
                first_saturated = Some(f);
            }
        }
        // 1.0 -> 0.5 takes 7 drops (0.92 .. 0.52, then 0.5).
        assert_eq!(g.scale(), 0.5);
        assert_eq!(
            first_saturated,
            Some(6 + DRS_SATURATION_FRAMES as usize - 1)
        );
        // Recovery clears the diagnostic.
        for _ in 0..8 {
            g.observe_frame(5.0, false);
        }
        let d = g.observe_frame(5.0, false);
        assert!(!d.budget_saturated);
        assert_eq!(g.scale(), 0.52);
        for _ in 0..1000 {
            g.observe_frame(1.0, false);
        }
        assert_eq!(g.scale(), 1.0);
    }

    #[test]
    fn capture_lock_pins_one_and_resumes_governed_scale() {
        let mut g = gov();
        g.observe_frame(30.0, false);
        g.observe_frame(30.0, false);
        assert_eq!(g.scale(), 0.84);
        for _ in 0..50 {
            let d = g.observe_frame(100.0, true);
            assert_eq!(d.scale_factor, 1.0);
            assert!(!d.budget_saturated);
        }
        assert_eq!(g.observe_frame(16.0, false).scale_factor, 0.84);
        let unlocked = DrsGovernorConfig {
            capture_lock: false,
            ..Default::default()
        };
        let mut u = DrsGovernor::new(unlocked).unwrap();
        assert_eq!(u.observe_frame(30.0, true).scale_factor, 0.92);
        let mut cfg = RenderScaleConfig::default();
        DrsGovernor::apply(u.observe_frame(f32::NAN, false), &mut cfg);
        assert_eq!(cfg.scale_factor, 0.92);
    }

    #[test]
    fn invalid_configs_are_rejected() {
        for bad in [
            DrsGovernorConfig {
                min_scale: 0.0,
                ..Default::default()
            },
            DrsGovernorConfig {
                min_scale: 1.2,
                ..Default::default()
            },
            DrsGovernorConfig {
                target_frame_ms: f32::NAN,
                ..Default::default()
            },
            DrsGovernorConfig {
                recover_hold_frames: 0,
                ..Default::default()
            },
        ] {
            assert!(DrsGovernor::new(bad).is_err(), "{bad:?}");
        }
    }
}
