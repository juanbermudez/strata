//! Raw navigation and export retain tick precision and missing rows.
use super::SeriesView;
use alloc::string::String;
use core::fmt::Write;
use serde::{Serialize, Serializer};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct RawSample {
    pub tick: i64,
    pub value: Option<f32>,
}

impl SeriesView<'_> {
    /// Iterate by source index. A missing value retains its place in the series.
    pub fn raw_samples(
        &self,
    ) -> impl DoubleEndedIterator<Item = RawSample> + ExactSizeIterator + '_ {
        (0..self.len()).map(|i| RawSample {
            tick: self.ticks[i],
            value: self.valid_at(i).then_some(self.values[i]),
        })
    }
}

/// Nearest valid raw sample, preferring the first in source order on a tie.
pub fn hover_raw_sample(view: &SeriesView<'_>, target_tick: i64) -> Option<(i64, f32)> {
    view.raw_samples()
        .filter_map(|sample| Some((sample.tick, sample.value?)))
        .min_by_key(|(tick, _)| tick.abs_diff(target_tick))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SeriesStats {
    pub count: usize,
    pub min: f32,
    pub max: f32,
    pub mean: f64,
}

/// Only valid observations contribute. An empty series yields zeroed statistics.
pub fn raw_summary_stats(view: &SeriesView<'_>) -> SeriesStats {
    let mut stats = SeriesStats::default();
    let mut sum = 0.0;
    for value in view.raw_samples().filter_map(|s| s.value) {
        if stats.count == 0 {
            stats.min = value;
            stats.max = value;
        } else {
            stats.min = stats.min.min(value);
            stats.max = stats.max.max(value);
        }
        stats.count += 1;
        sum += f64::from(value);
    }
    if stats.count > 0 {
        stats.mean = sum / stats.count as f64;
    }
    stats
}

pub fn export_raw_csv(view: &SeriesView<'_>) -> String {
    let mut csv = String::from("tick,value\n");
    for RawSample { tick, value } in view.raw_samples() {
        match value {
            Some(y) => writeln!(csv, "{tick},{y}"),
            None => writeln!(csv, "{tick},"),
        }
        .expect("writing into a String is infallible");
    }
    csv
}

pub fn export_raw_json(view: &SeriesView<'_>) -> serde_json::Result<String> {
    struct Rows<'a>(&'a SeriesView<'a>);
    impl Serialize for Rows<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(self.0.raw_samples())
        }
    }
    serde_json::to_string(&Rows(view))
}
