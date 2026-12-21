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

pub use crate::cluster::fnv1a64;
use crate::RenderScaleConfig;

/// A frame slower than `target * DRS_DROP_RATIO` drops the scale.
pub const DRS_DROP_RATIO: f32 = 1.05;
/// A frame faster than `target * DRS_RECOVER_RATIO` counts toward recovery.
pub const DRS_RECOVER_RATIO: f32 = 0.82;
/// Consecutive frames at `min_scale` before the budget is saturated.
pub const DRS_SATURATION_FRAMES: u32 = 30;
pub const DRS_HEALTHY_FRAMES: u32 = 120;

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
    quality: QualityStepState,
    saturated_run: u32,
    healthy_run: u32,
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
            quality: QualityStepState::Full,
            saturated_run: 0,
            healthy_run: 0,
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

    /// Count slow frames at the scale floor directly. The existing saturation
    /// diagnostic already includes a 30-frame hold. Capture freezes both runs.
    pub fn observe_sample(&mut self, sample: DrsSample, capture_active: bool) -> DrsStepDecision {
        let ms = sample.ms();
        let decision = self.observe_frame(ms, capture_active);
        let c = self.config;
        let valid = ms.is_finite() && ms > 0.0;
        if !(capture_active && c.capture_lock) {
            let saturated =
                valid && self.scale <= c.min_scale && ms > c.target_frame_ms * DRS_DROP_RATIO;
            let healthy = valid && ms <= c.target_frame_ms;
            self.saturated_run = if saturated { self.saturated_run + 1 } else { 0 };
            self.healthy_run = if healthy { self.healthy_run + 1 } else { 0 };
            if self.saturated_run == DRS_SATURATION_FRAMES {
                self.quality = self.quality.step_down();
                self.saturated_run = 0;
            } else if self.healthy_run == DRS_HEALTHY_FRAMES {
                self.quality = self.quality.restore();
                self.healthy_run = 0;
            }
        }
        DrsStepDecision {
            scale_factor: decision.scale_factor,
            budget_saturated: decision.budget_saturated,
            quality: self.quality,
            timer_source: sample.timer_source(),
            counts_for_gpu_budget: valid && sample.counts_for_gpu_budget(),
        }
    }
}

/// Reductions are cumulative, with the most recent reduction named last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QualityStepState {
    #[default]
    Full,
    ReducedShells,
    ReducedPortraitRate,
    ReducedSecondaryEffects,
}

impl QualityStepState {
    fn step_down(self) -> Self {
        match self {
            Self::Full => Self::ReducedShells,
            Self::ReducedShells => Self::ReducedPortraitRate,
            Self::ReducedPortraitRate | Self::ReducedSecondaryEffects => {
                Self::ReducedSecondaryEffects
            }
        }
    }

    fn restore(self) -> Self {
        match self {
            Self::Full | Self::ReducedShells => Self::Full,
            Self::ReducedPortraitRate => Self::ReducedShells,
            Self::ReducedSecondaryEffects => Self::ReducedPortraitRate,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrsStepDecision {
    pub scale_factor: f32,
    pub budget_saturated: bool,
    pub quality: QualityStepState,
    pub timer_source: TimerSource,
    pub counts_for_gpu_budget: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimerSource {
    GpuBoundary,
    CpuWait,
    Proxy,
    Missing,
}

pub fn gpu_budget_pass(source: TimerSource, frame_ms: f64, target_frame_ms: f64) -> bool {
    source == TimerSource::GpuBoundary
        && frame_ms.is_finite()
        && frame_ms > 0.0
        && target_frame_ms.is_finite()
        && frame_ms <= target_frame_ms
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BenchEnvMetadata {
    pub load_avg_1m: f64,
    pub cpu_cores: usize,
    pub busy_host: bool,
    pub aa_noise_pct: f64,
    pub rgba8_fnv1a64: u64,
    pub timer_source: TimerSource,
}

impl BenchEnvMetadata {
    pub fn is_valid_gpu_gate(&self) -> bool {
        self.timer_source == TimerSource::GpuBoundary
            && !self.busy_host
            && self.aa_noise_pct.abs() <= 2.0
    }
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

#[derive(Clone, Debug)]
pub struct GpuTimestampRing {
    pub slots_filled: u64,
    pub last_timer_source: Option<TimerSource>,
    pub last_passes: Vec<GpuPassTiming>,
    pub last_union_ms: f64,
    slots: [Vec<GpuPassTiming>; GPU_TS_RING_SLOTS],
}

impl Default for GpuTimestampRing {
    fn default() -> Self {
        Self {
            slots_filled: 0,
            last_timer_source: None,
            last_passes: Vec::with_capacity(GPU_TS_MAX_PASSES),
            last_union_ms: 0.0,
            slots: core::array::from_fn(|_| Vec::with_capacity(GPU_TS_MAX_PASSES)),
        }
    }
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

    pub fn slot_passes(&self, slot_idx: usize) -> Option<&[GpuPassTiming]> {
        self.slots.get(slot_idx).map(Vec::as_slice)
    }

    pub fn gpu_budget_pass(&self, target_frame_ms: f64) -> bool {
        self.last_timer_source
            .is_some_and(|source| gpu_budget_pass(source, self.last_union_ms, target_frame_ms))
    }

    /// Passes arrive in encoding order. Scan earlier spans in start order
    /// to charge each covered nanosecond once, even on a tile-based GPU.
    pub fn record_slot(
        &mut self,
        slot_idx: usize,
        passes: &[(&'static str, u64, u64)],
        timer_source: TimerSource,
        target_frame_ms: f64,
        frame_index: u64,
        spikes: &mut FrameSpikeRing,
    ) -> Result<(), &'static str> {
        self.last_timer_source = None;
        self.last_passes.clear();
        self.last_union_ms = 0.0;
        let slot = self
            .slots
            .get_mut(slot_idx)
            .ok_or("invalid timestamp slot")?;
        if passes.len() > GPU_TS_MAX_PASSES {
            return Err("too many timestamp passes");
        }
        if passes.iter().any(|&(_, start, end)| start > end) {
            return Err("reversed timestamp interval");
        }

        slot.clear();
        let mut earlier = [(0, 0); GPU_TS_MAX_PASSES];
        let mut union_ns = 0;
        for (i, &(pass_name, start_ns, end_ns)) in passes.iter().enumerate() {
            let raw_ns = end_ns - start_ns;
            let mut marginal_ns = raw_ns;
            let mut cursor = start_ns;
            for &(start, end) in &earlier[..i] {
                if start >= end_ns {
                    break;
                }
                marginal_ns -= end.min(end_ns).saturating_sub(cursor.max(start));
                cursor = cursor.max(end);
            }
            let pos = earlier[..i].partition_point(|&(start, _)| start <= start_ns);
            earlier.copy_within(pos..i, pos + 1);
            earlier[pos] = (start_ns, end_ns);
            union_ns += marginal_ns;
            slot.push(GpuPassTiming {
                pass_name,
                start_ns,
                end_ns,
                raw_span_ms: raw_ns as f64 / 1e6,
                marginal_added_ms: marginal_ns as f64 / 1e6,
                overlapped: marginal_ns < raw_ns,
            });
        }
        self.last_passes.extend_from_slice(slot);
        self.last_timer_source = Some(timer_source);
        self.slots_filled = self.slots_filled.saturating_add(1);
        self.last_union_ms = union_ns as f64 / 1e6;
        if self.last_union_ms > target_frame_ms && target_frame_ms > 0.0 {
            let top = slot
                .iter()
                .max_by(|a, b| a.marginal_added_ms.total_cmp(&b.marginal_added_ms))
                .unwrap();
            spikes.push(FrameSpikeEntry {
                frame_index,
                timer_source,
                frame_ms: self.last_union_ms,
                over_budget_ms: self.last_union_ms - target_frame_ms,
                top_pass_name: top.pass_name,
                top_pass_ms: top.marginal_added_ms,
            });
        }
        Ok(())
    }
}

/// One device allocation shared by three independently resolvable slots.
pub struct GpuTimestampQueries {
    queries: wgpu::QuerySet,
}

impl GpuTimestampQueries {
    pub fn new(device: &wgpu::Device) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        Some(Self {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("frame pass boundaries"),
                ty: wgpu::QueryType::Timestamp,
                count: GPU_TS_RING_SLOTS as u32 * GPU_TS_QUERIES_PER_SLOT,
            }),
        })
    }

    fn begin(slot: usize, pass: usize) -> Option<u32> {
        (slot < GPU_TS_RING_SLOTS && pass < GPU_TS_MAX_PASSES)
            .then(|| slot as u32 * GPU_TS_QUERIES_PER_SLOT + 2 * pass as u32)
    }

    pub fn render_writes(
        &self,
        slot: usize,
        pass: usize,
    ) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let begin = Self::begin(slot, pass)?;
        Some(wgpu::RenderPassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(begin),
            end_of_pass_write_index: Some(begin + 1),
        })
    }

    pub fn compute_writes(
        &self,
        slot: usize,
        pass: usize,
    ) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let begin = Self::begin(slot, pass)?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(begin),
            end_of_pass_write_index: Some(begin + 1),
        })
    }

    /// Resolve the used pairs into a slot-local buffer. Convert ticks using
    /// Queue::get_timestamp_period before calling GpuTimestampRing::record_slot.
    pub fn resolve_slot(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        slot: usize,
        pass_count: usize,
        destination: &wgpu::Buffer,
    ) -> Result<(), &'static str> {
        let begin = Self::begin(slot, 0).ok_or("invalid timestamp slot")?;
        if !(1..=GPU_TS_MAX_PASSES).contains(&pass_count) {
            return Err("invalid timestamp pass count");
        }
        encoder.resolve_query_set(
            &self.queries,
            begin..begin + 2 * pass_count as u32,
            destination,
            0,
        );
        Ok(())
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
        let capacity = capacity.clamp(1, FRAME_SPIKE_RING_CAP);
        Self {
            entries: Vec::with_capacity(capacity),
            capacity,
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
