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

    /// V1 has no character map. The default layout uses Unicode scalar IDs.
    pub fn measure_ltr_wrap(
        &self,
        text: &str,
        size_px: f32,
        max_width_px: f32,
        features: &[&str],
    ) -> Result<TextMeasureReport, TextMeasureError> {
        self.measure_ltr_wrap_with(text, size_px, max_width_px, features, u32::from)
    }

    /// Supply the face's character map for tables keyed by font glyph IDs.
    pub fn measure_ltr_wrap_with(
        &self,
        text: &str,
        size_px: f32,
        max_width_px: f32,
        features: &[&str],
        glyph_id: impl Fn(char) -> u32,
    ) -> Result<TextMeasureReport, TextMeasureError> {
        let mut report = TextMeasureReport {
            non_whitelisted_features: unsupported(features).map(String::from).collect(),
            ..Default::default()
        };
        if text.is_empty() || size_px <= 0.0 {
            return Ok(report);
        }
        if self.metrics.units_per_em == 0 || !size_px.is_finite() || max_width_px.is_nan() {
            return Err(TextMeasureError {
                code: "UI_TEXT_INVALID_METRICS",
                detail: String::from(
                    "Expected positive units per em, finite size and numeric width",
                ),
            });
        }
        let gsub = &self.metrics.gsub;
        let substitutions = [
            ("tnum", &gsub.tnum),
            ("lnum", &gsub.lnum),
            ("zero", &gsub.zero),
            ("case", &gsub.case),
        ];
        let map = |ch| {
            let mut id = glyph_id(ch);
            for (tag, map) in substitutions {
                if features.contains(&tag) {
                    if let Some(&replacement) = map.get(&id) {
                        id = replacement;
                    }
                }
            }
            id
        };
        let font = LayoutFont {
            advances: &self.metrics.advances,
            kern: if features.contains(&"kern") {
                &self.metrics.kern
            } else {
                &[]
            },
            size: size_px as f64,
            em: self.metrics.units_per_em as f64,
        };
        for paragraph in text.split('\n') {
            let mut rest = paragraph.strip_suffix('\r').unwrap_or(paragraph);
            loop {
                let (end, width_px) = font.fit_line(rest, max_width_px, &map);
                report.max_width_px = report.max_width_px.max(width_px);
                report.lines.push(MeasuredLine {
                    text: rest[..end].into(),
                    width_px,
                });
                rest = rest[end..].trim_start_matches(break_space);
                if rest.is_empty() {
                    break;
                }
            }
        }
        Ok(report)
    }
}

fn unsupported<'a>(features: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
    features
        .iter()
        .copied()
        .filter(|tag| !LTR_WHITELISTED_FEATURES.contains(tag))
}

pub fn validate_ltr_features(features: &[&str]) -> Result<(), TextMeasureError> {
    if let Some(tag) = unsupported(features).next() {
        return Err(TextMeasureError {
            code: "UI_TEXT_FEATURE_NOT_WHITELISTED",
            detail: alloc::format!("Unsupported LTR text feature '{tag}'"),
        });
    }
    Ok(())
}

fn break_space(ch: char) -> bool {
    ch.is_whitespace() && !matches!(ch, '\u{a0}' | '\u{202f}' | '\u{2007}')
}

/// Keep LTR combining marks, selectors, joined emoji and flag pairs together.
fn clusters(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut iter = text.char_indices().peekable();
    core::iter::from_fn(move || {
        let (start, first) = iter.next()?;
        let mut joined = false;
        let mut flag = matches!(first, '\u{1f1e6}'..='\u{1f1ff}');
        while let Some(&(offset, ch)) = iter.peek() {
            let extends = matches!(ch as u32,
                0x300..=0x36f | 0x483..=0x489 | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff |
                0x200c..=0x200d | 0x20d0..=0x20ff | 0xfe00..=0xfe0f | 0xfe20..=0xfe2f |
                0x1f3fb..=0x1f3ff | 0xe0020..=0xe007f | 0xe0100..=0xe01ef);
            if !(joined || extends || flag && matches!(ch, '\u{1f1e6}'..='\u{1f1ff}')) {
                return Some((start, &text[start..offset]));
            }
            flag = false;
            joined = ch == '\u{200d}';
            iter.next();
        }
        Some((start, &text[start..]))
    })
}

struct LayoutFont<'a> {
    advances: &'a [(u32, i32)],
    kern: &'a [(u32, u32, i32)],
    size: f64,
    em: f64,
}

impl LayoutFont<'_> {
    /// Sum integer font units and round only the resulting line width.
    fn fit_line(&self, text: &str, limit: f32, map: &impl Fn(char) -> u32) -> (usize, f32) {
        let mut previous = None;
        let mut units = 0i64;
        let mut width = 0.0;
        let mut space = false;
        let mut word_break = None;
        for (start, cluster) in clusters(text) {
            let is_space = cluster.starts_with(break_space);
            if is_space && !space && start > 0 {
                word_break = Some((start, width));
            }
            space = is_space;
            for id in cluster.chars().map(map) {
                if let Some(left) = previous {
                    if let Some(&(_, _, delta)) =
                        self.kern.iter().find(|&&(a, b, _)| (a, b) == (left, id))
                    {
                        units += i64::from(delta);
                    }
                }
                if let Some(&(_, advance)) = self.advances.iter().find(|&&(glyph, _)| glyph == id) {
                    units += i64::from(advance);
                }
                previous = Some(id);
            }
            let next = (units as f64 * self.size / self.em) as f32;
            if start > 0 && next > limit {
                return word_break.unwrap_or((start, width));
            }
            width = next;
        }
        (text.len(), width)
    }
}
