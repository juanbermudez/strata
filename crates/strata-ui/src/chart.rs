//! Scientific telemetry `SeriesView` and reduction contract (`[SPEC-ORG-43]`).

use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Unit {
    #[default]
    Scalar,
    Milliseconds,
    Bytes,
    Percent,
    Meters,
    Degrees,
}

pub struct SeriesView<'a> {
    pub ticks: &'a [i64],
    pub values: &'a [f32],
    pub valid: Option<&'a [u64]>,
    pub unit: Unit,
    pub origin: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reduction {
    #[default]
    ExtremaRuns,
    Lttb {
        points: u32,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReduceReport {
    pub invalid_samples: u32,
    pub runs: u32,
    pub segments: u32,
    pub labeled_lttb: bool,
}

pub const HEATMAP_MISSING_SENTINEL: f32 = -65504.0;

pub fn reduce(
    _view: &SeriesView<'_>,
    _x_range: [i64; 2],
    _px: u32,
    mode: Reduction,
    out: &mut Vec<[f32; 2]>,
) -> ReduceReport {
    out.clear();
    ReduceReport {
        invalid_samples: 0,
        runs: 0,
        segments: 0,
        labeled_lttb: matches!(mode, Reduction::Lttb { .. }),
    }
}
