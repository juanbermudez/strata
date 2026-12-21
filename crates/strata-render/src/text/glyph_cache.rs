//! Bounded R8 outline rasterization. Cache keys use four horizontal phases.

use super::GlyphAtlasShelf;
use ab_glyph::{point, Font, FontArc, GlyphId, OutlinedGlyph, PxScale, PxScaleFactor};
#[cfg(not(all(feature = "web", target_arch = "wasm32")))]
use std::time::Instant;
use std::{collections::BTreeMap, time::Duration};
#[cfg(all(feature = "web", target_arch = "wasm32"))]
use web_time::Instant;

pub const MAX_NEW_GLYPHS_PER_FRAME: u32 = 16;
pub const MAX_GLYPH_CPU_MS_PER_FRAME: f32 = 0.15;
const BUDGET: Duration = Duration::from_micros(150);

#[derive(Clone, Copy, Debug, Default)]
pub struct GlyphMask {
    pub origin: [u32; 2],
    pub size: [u32; 2],
    pub bearing: [f32; 2],
}

impl GlyphMask {
    pub fn texels(self) -> [f32; 4] {
        let [x, y] = self.origin;
        [
            x as f32,
            y as f32,
            (x + self.size[0]) as f32,
            (y + self.size[1]) as f32,
        ]
    }
}

#[derive(Clone, Debug, Default)]
pub struct GlyphCache {
    pub cached_count: usize,
    pub atlas: GlyphAtlasShelf,
    font: Option<FontArc>,
    masks: BTreeMap<(GlyphId, u32, u8), GlyphMask>,
    fallback: GlyphMask,
    spent: Duration,
    added: u32,
    longest: Duration,
    dirty: Vec<GlyphMask>,
}

impl GlyphCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_font(font: FontArc, boot_px: f32) -> Self {
        let mut cache = Self {
            font: Some(font),
            ..Self::default()
        };
        cache.prewarm(boot_px.clamp(8., 96.));
        cache
    }

    pub fn font(&self) -> Option<&FontArc> {
        self.font.as_ref()
    }

    pub fn prewarm(&mut self, size: f32) {
        if let Some(font) = self.font.clone() {
            for c in (' '..='~').chain("°±µ×÷≤≥ΔΣ∞—…".chars()).chain('Α'..='ω') {
                for phase in 0..4 {
                    self.rasterize(font.glyph_id(c), size, phase);
                }
            }
            self.fallback = self
                .rasterize(font.glyph_id('?'), size, 0)
                .unwrap_or_default();
        }
    }

    pub fn begin_frame(&mut self) {
        self.spent = Duration::ZERO;
        self.added = 0;
        self.longest = Duration::ZERO;
        self.dirty.clear();
    }
    pub fn new_this_frame(&self) -> u32 {
        self.added
    }
    pub fn raster_time(&self) -> Duration {
        self.spent
    }

    pub(crate) fn updates(&self) -> &[GlyphMask] {
        &self.dirty
    }

    /// Missing masks never move the pen. The next frame retries in painter order.
    pub fn lookup(&mut self, id: GlyphId, size: f32, phase: u8) -> GlyphMask {
        let phase = phase % 4;
        if let Some(mask) = self.masks.get(&(id, size.to_bits(), phase)) {
            return *mask;
        }
        if self.added >= MAX_NEW_GLYPHS_PER_FRAME || self.spent + self.longest >= BUDGET {
            return self.fallback;
        }
        let start = Instant::now();
        let mask = self.rasterize(id, size, phase);
        if let Some(mask) = mask.filter(|m| !m.size.contains(&0)) {
            self.dirty.push(mask);
        }
        let elapsed = start.elapsed();
        self.spent += elapsed;
        self.longest = self.longest.max(elapsed);
        self.added += 1;
        mask.unwrap_or(self.fallback)
    }

    fn rasterize(&mut self, id: GlyphId, size: f32, phase: u8) -> Option<GlyphMask> {
        let key = (id, size.to_bits(), phase);
        if let Some(mask) = self.masks.get(&key) {
            return Some(*mask);
        }
        if !(0.0..=96.).contains(&size) || size == 0. {
            return None;
        }
        let font = self.font.as_ref()?;
        let mask = if let Some(outline) = font.outline(id) {
            let scale = size / font.units_per_em()?;
            let height = font.height_unscaled() * scale;
            let vertical = if size <= 20. {
                let cap = font.ascent_unscaled() * scale;
                if cap > 1. {
                    scale * cap.round() / cap
                } else {
                    scale
                }
            } else {
                scale
            };
            let glyph =
                id.with_scale_and_position(PxScale::from(height), point(phase as f32 * 0.25, 0.));
            let raster = OutlinedGlyph::new(
                glyph,
                outline,
                PxScaleFactor {
                    horizontal: scale,
                    vertical,
                },
            );
            let bounds = raster.px_bounds();
            let (w, h) = (bounds.width() as u32, bounds.height() as u32);
            if w > 510 || h > 510 {
                return None;
            }
            let mut bytes = vec![0; (w * h) as usize];
            raster.draw(|x, y, c| {
                bytes[(y * w + x) as usize] = (255. * c.clamp(0., 1.).powf(0.85)).round() as u8
            });
            GlyphMask {
                origin: self.atlas.insert(w, h, &bytes)?,
                size: [w, h],
                bearing: [bounds.min.x, bounds.min.y],
            }
        } else {
            GlyphMask::default()
        };
        self.masks.insert(key, mask);
        self.cached_count = self.masks.len();
        Some(mask)
    }
}
