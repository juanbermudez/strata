//! LTR shaping in integer font units. Hinting and subpixel phases only affect masks.

use ab_glyph::{Font, GlyphId};
use std::borrow::Cow;
use strata_ui::text::{TextMeasure, TextMeasureError, TextMeasureReport};

#[derive(Clone, Debug)]
pub struct ShapedGlyph {
    pub id: GlyphId,
    pub x_px: f32,
    pub advance_px: f32,
}
#[derive(Clone, Debug)]
pub struct ShapedText {
    pub report: TextMeasureReport,
    pub lines: Vec<Vec<ShapedGlyph>>,
}

/// A cooked table is keyed by face glyph IDs. Without one, collect just the
/// run's linear metrics and legacy pairs, synthesizing tabular cells if needed.
pub fn shape_and_wrap_ltr(
    font: &impl Font,
    cooked: Option<&TextMeasure<'_>>,
    text: &str,
    size_px: f32,
    max_width_px: f32,
    features: &[&str],
) -> Result<ShapedText, TextMeasureError> {
    let id = |c| u32::from(font.glyph_id(c).0);
    let mut table = match cooked {
        Some(measure) => Cow::Borrowed(measure.metrics),
        None => Cow::Owned(Default::default()),
    };
    if let Cow::Owned(local) = &mut table {
        local.units_per_em = font.units_per_em().unwrap_or(0.) as u16;
        let tabular = features.contains(&"tnum");
        let cell = ('0'..='9')
            .map(|c| font.h_advance_unscaled(font.glyph_id(c)) as i32)
            .max()
            .unwrap_or_default();
        let mut prev = None;
        for c in text.chars() {
            let g = font.glyph_id(c);
            let key = u32::from(g.0);
            let fixed = tabular && c.is_ascii_digit();
            if !local.advances.iter().any(|&(a, _)| a == key) {
                let width = if fixed {
                    cell
                } else {
                    font.h_advance_unscaled(g) as i32
                };
                local.advances.push((key, width));
            }
            if fixed {
                prev = None;
                continue;
            }
            if let Some(left) = prev {
                let k = font.kern_unscaled(left, g) as i32;
                if k != 0 {
                    local.kern.push((left.0.into(), key, k));
                }
            }
            prev = Some(g);
        }
    }
    let metrics = table.as_ref();
    let report = TextMeasure::new(metrics).measure_ltr_wrap_with(
        text,
        size_px,
        max_width_px,
        features,
        id,
    )?;
    let px = |n: i64| (n as f64 * size_px as f64 / metrics.units_per_em as f64) as f32;
    let maps = &metrics.gsub;
    let lines = report
        .lines
        .iter()
        .map(|line| {
            let mut pen = 0i64;
            let mut previous = None;
            line.text
                .chars()
                .map(|c| {
                    let mut glyph = id(c);
                    for (tag, map) in [
                        ("tnum", &maps.tnum),
                        ("lnum", &maps.lnum),
                        ("zero", &maps.zero),
                        ("case", &maps.case),
                    ] {
                        if features.contains(&tag) {
                            glyph = map.get(&glyph).copied().unwrap_or(glyph);
                        }
                    }
                    if features.contains(&"kern") {
                        if let Some(&(_, _, delta)) = metrics
                            .kern
                            .iter()
                            .find(|&&(a, b, _)| Some(a) == previous && b == glyph)
                        {
                            pen += i64::from(delta);
                        }
                    }
                    let x_px = px(pen);
                    if let Some(&(_, advance)) = metrics.advances.iter().find(|&&(g, _)| g == glyph)
                    {
                        pen += i64::from(advance);
                    }
                    previous = Some(glyph);
                    ShapedGlyph {
                        id: GlyphId(u16::try_from(glyph).unwrap_or_default()),
                        x_px,
                        advance_px: px(pen) - x_px,
                    }
                })
                .collect()
        })
        .collect();
    Ok(ShapedText { report, lines })
}
