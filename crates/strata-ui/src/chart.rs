//! Scientific telemetry `SeriesView` and reduction contract (`[SPEC-ORG-43]`).

use alloc::vec::Vec;
use core::ops::Range;
use serde::{Deserialize, Serialize};

mod raw;
pub use raw::*;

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

impl SeriesView<'_> {
    fn len(&self) -> usize {
        self.ticks.len().min(self.values.len())
    }

    fn valid_at(&self, i: usize) -> bool {
        self.values[i].is_finite()
            && self.valid.is_none_or(|bits| {
                bits.get(i / 64)
                    .is_some_and(|word| word & (1 << (i % 64)) != 0)
            })
    }

    fn x(&self, i: usize) -> i64 {
        self.ticks[i] - self.origin
    }

    fn point(&self, i: usize) -> [f32; 2] {
        [self.x(i) as f32, self.values[i]]
    }
}

/// Reduce the half-open, origin-relative tick interval into a CPU polyline.
/// A single `[NaN, NaN]` separates runs. Split at separators before GPU upload.
/// Invalid samples are counted across the entire input, including clipped ticks.
pub fn reduce(
    view: &SeriesView<'_>,
    x_range: [i64; 2],
    px: u32,
    mode: Reduction,
    out: &mut Vec<[f32; 2]>,
) -> ReduceReport {
    out.clear();
    let [lo, hi] = x_range;
    let mut report = ReduceReport {
        labeled_lttb: matches!(mode, Reduction::Lttb { .. }),
        ..Default::default()
    };
    let mut start = None;
    let mut trend_runs = Vec::new();
    for i in 0..=view.len() {
        if i < view.len() {
            if !view.valid_at(i) {
                report.invalid_samples += 1;
            } else if px > 0
                && view.ticks[i]
                    .checked_sub(view.origin)
                    .is_some_and(|x| (lo..hi).contains(&x))
            {
                start.get_or_insert(i);
                continue;
            }
        }
        if let Some(first) = start.take() {
            report.runs += 1;
            match mode {
                Reduction::ExtremaRuns => {
                    separate_run(out);
                    extrema(view, first..i, x_range, px, out);
                }
                Reduction::Lttb { .. } => trend_runs.push(first..i),
            }
        }
    }
    if let Reduction::Lttb { points } = mode {
        trend(view, &trend_runs, points as usize, out);
    }
    if report.runs != 0 {
        report.segments = (out.len() - (report.runs as usize - 1) - report.runs as usize) as u32;
    }
    report
}

fn separate_run(out: &mut Vec<[f32; 2]>) {
    if !out.is_empty() {
        out.push([f32::NAN; 2]);
    }
}

fn extrema(
    view: &SeriesView<'_>,
    run: Range<usize>,
    [lo, hi]: [i64; 2],
    px: u32,
    out: &mut Vec<[f32; 2]>,
) {
    let span = u128::from(hi.abs_diff(lo));
    let bucket = |i| u128::from(view.x(i).abs_diff(lo)) * u128::from(px) / span;
    let mut first = run.start;
    while first < run.end {
        let b = bucket(first);
        let (mut min, mut max) = (first, first);
        let mut end = first + 1;
        while end < run.end && bucket(end) == b {
            if view.values[end] < view.values[min] {
                min = end;
            }
            if view.values[end] > view.values[max] {
                max = end;
            }
            end += 1;
        }
        let mut indices = [first, min, max, end - 1];
        indices.sort_unstable();
        let mut previous = None;
        for index in indices {
            if previous != Some(index) {
                out.push(view.point(index));
                previous = Some(index);
            }
        }
        first = end;
    }
}

/// Preserve endpoints even when gaps force the trend above its requested budget.
/// Distribute the remaining points in proportion to the interior sample counts.
fn trend(view: &SeriesView<'_>, runs: &[Range<usize>], points: usize, out: &mut Vec<[f32; 2]>) {
    let endpoints: usize = runs.iter().map(|r| r.len().min(2)).sum();
    let mut available: usize = runs.iter().map(|r| r.len().saturating_sub(2)).sum();
    let mut budget = points.saturating_sub(endpoints).min(available);
    for run in runs {
        separate_run(out);
        let interior = run.len().saturating_sub(2);
        let take = if interior == 0 {
            0
        } else {
            (interior as u128 * budget as u128 / available as u128) as usize
        };
        available -= interior;
        budget -= take;
        if take == interior {
            out.extend(run.clone().map(|i| view.point(i)));
        } else {
            lttb(view, run.clone(), take, out);
        }
    }
}

/// Each selected point maximizes area with the previous vertex and the
/// centroid of the next bucket. Equal areas prefer the earliest sample.
fn lttb(view: &SeriesView<'_>, run: Range<usize>, buckets: usize, out: &mut Vec<[f32; 2]>) {
    let mut anchor = run.start;
    let last = run.end - 1;
    let boundary =
        |b: usize| run.start + 1 + (b as u128 * (run.len() - 2) as u128 / buckets as u128) as usize;
    out.push(view.point(anchor));
    for b in 0..buckets {
        let next = boundary(b + 1);
        let end = if b + 1 == buckets {
            run.end
        } else {
            boundary(b + 2)
        };
        let offset = |i: usize| {
            (
                (i128::from(view.x(i)) - i128::from(view.x(anchor))) as f64,
                f64::from(view.values[i]) - f64::from(view.values[anchor]),
            )
        };
        let (mut sx, mut sy) = (0.0, 0.0);
        for i in next..end {
            let (x, y) = offset(i);
            sx += x;
            sy += y;
        }
        let first = boundary(b);
        let mut best = first;
        let mut max_area = -1.0;
        for i in first..next {
            let (x, y) = offset(i);
            let area = (x * sy - y * sx).abs();
            if area > max_area {
                best = i;
                max_area = area;
            }
        }
        anchor = best;
        out.push(view.point(best));
    }
    out.push(view.point(last));
}

#[derive(Clone, Debug, PartialEq)]
pub struct AreaColumn {
    pub x: Range<f32>,
    pub y: [f32; 2],
}

/// Linear top edges for half-open fills. Vertical joins have no area.
pub fn area_columns(points: &[[f32; 2]]) -> impl Iterator<Item = AreaColumn> + '_ {
    points.windows(2).filter_map(|pair| {
        let [x0, y0] = pair[0];
        let [x1, y1] = pair[1];
        (x0 < x1 && x0.is_finite() && x1.is_finite() && y0.is_finite() && y1.is_finite()).then_some(
            AreaColumn {
                x: x0..x1,
                y: [y0, y1],
            },
        )
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistogramReport {
    pub underflow: u64,
    pub overflow: u64,
    pub invalid_samples: u64,
    pub invalid_bins: bool,
}

/// Overwrite one count per consecutive pair of strictly increasing finite edges.
pub fn histogram(values: &[f32], edges: &[f32], counts_out: &mut [u64]) -> HistogramReport {
    counts_out.fill(0);
    let mut report = HistogramReport::default();
    if counts_out.is_empty()
        || edges.len() != counts_out.len() + 1
        || !edges.iter().all(|x| x.is_finite())
        || !edges.windows(2).all(|e| e[0] < e[1])
    {
        report.invalid_bins = true;
        return report;
    }
    let last = edges.len() - 1;
    for &value in values {
        if !value.is_finite() {
            report.invalid_samples += 1;
        } else if value < edges[0] {
            report.underflow += 1;
        } else if value > edges[last] {
            report.overflow += 1;
        } else {
            let bin = edges[1..last].partition_point(|&edge| edge <= value);
            counts_out[bin] += 1;
        }
    }
    report
}

/// The next representable binary16 value above the sentinel is -65472.
/// Clamping closer to the sentinel could round valid data to missing on upload.
pub fn clamp_heatmap_r16(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-65472.0, 65504.0)
    } else {
        HEATMAP_MISSING_SENTINEL
    }
}

pub fn compare_bar_bounds(value: f32) -> (f32, f32) {
    (value.min(0.0), value.max(0.0))
}
