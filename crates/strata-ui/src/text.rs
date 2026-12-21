//! Deterministic LTR text measurement over `FontMetricsTableV1` (`[SPEC-ORG-42]`).

use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};
use strata_spec::font_metrics::FontMetricsTableV1;

pub const LTR_WHITELISTED_FEATURES: [&str; 5] = ["kern", "tnum", "lnum", "zero", "case"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMeasureError {
    pub code: &'static str,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeasuredLine {
    pub text: String,
    pub width_px: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextMeasureReport {
    pub lines: Vec<MeasuredLine>,
    pub max_width_px: f32,
    pub non_whitelisted_features: Vec<String>,
}

pub struct TextMeasure<'a> {
    pub metrics: &'a FontMetricsTableV1,
}

impl<'a> TextMeasure<'a> {
    pub const fn new(metrics: &'a FontMetricsTableV1) -> Self {
        Self { metrics }
    }

    pub fn measure_ltr_wrap(
        &self,
        _text: &str,
        _size_px: f32,
        _max_width_px: f32,
        _features: &[&str],
    ) -> Result<TextMeasureReport, TextMeasureError> {
        Err(TextMeasureError {
            code: "UI_TEXT_UNIMPLEMENTED",
            detail: String::from("text measurement stub"),
        })
    }
}
