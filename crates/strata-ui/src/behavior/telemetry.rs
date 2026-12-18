use crate::behavior::{StateFlags, build_state_mask};
use crate::UiStateMask;

pub const ABSENT_VALUE_LABEL: &str = "\u{2014}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeltaTrend {
    Absent,
    Neutral,
    Improved,
    Warning,
    OverLimit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TelemetryGaugeBehavior {
    pub min: f32,
    pub max: f32,
    pub warn_threshold: f32,
    pub value: Option<f32>,
}

impl TelemetryGaugeBehavior {
    pub fn new(min: f32, max: f32, warn_threshold: f32) -> Self {
        let lo = if min.is_finite() { min } else { 0.0 };
        let hi = if max.is_finite() { max.max(lo) } else { lo };
        let warn = if warn_threshold.is_finite() {
            warn_threshold
        } else {
            hi
        };
        Self {
            min: lo,
            max: hi,
            warn_threshold: warn,
            value: None,
        }
    }

    pub fn normalized(&self) -> Option<f32> {
        let v = self.value.filter(|v| v.is_finite())?;
        let span = self.max - self.min;
        if span <= 0.0 {
            Some(0.0)
        } else {
            Some(((v - self.min) / span).clamp(0.0, 1.0))
        }
    }

    pub fn is_over_limit(&self) -> bool {
        self.value.is_some_and(|v| v.is_finite() && v > self.max)
    }

    pub fn is_warning(&self) -> bool {
        self.value
            .is_some_and(|v| v.is_finite() && v >= self.warn_threshold)
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            invalid: self.is_over_limit(),
            ..StateFlags::default()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeltaBarBehavior {
    pub min: f32,
    pub max: f32,
    pub higher_is_better: bool,
    pub baseline: Option<f32>,
    pub staged: Option<f32>,
}

impl DeltaBarBehavior {
    pub fn new(min: f32, max: f32, higher_is_better: bool) -> Self {
        let lo = if min.is_finite() { min } else { 0.0 };
        let hi = if max.is_finite() { max.max(lo) } else { lo };
        Self {
            min: lo,
            max: hi,
            higher_is_better,
            baseline: None,
            staged: None,
        }
    }

    fn normalize(&self, v: Option<f32>) -> Option<f32> {
        let x = v.filter(|x| x.is_finite())?;
        let span = self.max - self.min;
        if span <= 0.0 {
            Some(0.0)
        } else {
            Some(((x - self.min) / span).clamp(0.0, 1.0))
        }
    }

    pub fn baseline_ratio(&self) -> Option<f32> {
        self.normalize(self.baseline)
    }

    pub fn staged_ratio(&self) -> Option<f32> {
        self.normalize(self.staged)
    }

    pub fn delta(&self) -> Option<f32> {
        let b = self.baseline.filter(|x| x.is_finite())?;
        let s = self.staged.filter(|x| x.is_finite())?;
        Some(s - b)
    }

    pub fn trend(&self) -> DeltaTrend {
        let Some(staged) = self.staged.filter(|x| x.is_finite()) else {
            return DeltaTrend::Absent;
        };
        if staged > self.max || staged < self.min {
            return DeltaTrend::OverLimit;
        }
        let Some(diff) = self.delta() else {
            return DeltaTrend::Neutral;
        };
        if diff.abs() <= 1e-6 {
            return DeltaTrend::Neutral;
        }
        let improved = if self.higher_is_better {
            diff > 0.0
        } else {
            diff < 0.0
        };
        if improved {
            DeltaTrend::Improved
        } else {
            DeltaTrend::Warning
        }
    }

    pub fn state_mask(&self) -> UiStateMask {
        let trend = self.trend();
        build_state_mask(StateFlags {
            invalid: trend == DeltaTrend::OverLimit,
            success: trend == DeltaTrend::Improved,
            ..StateFlags::default()
        })
    }
}
