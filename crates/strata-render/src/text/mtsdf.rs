//! Bake display glyphs at 64 texels per em. RGB encodes edge-colored distances,
//! alpha the true signed distance. The range is eight texels across the edge.

use super::glyph_cache::GlyphMask;
use ab_glyph::{Font, GlyphId, OutlineCurve, Point};
use glam::Vec2;
use std::collections::BTreeMap;

pub const MTSDF_PAGE_EDGE: u32 = 512;
pub const MTSDF_PAGE_BYTES: u64 = 512 * 512 * 4;
pub const BAKE_EM: f32 = 64.;
const PAD: f32 = 5.;

#[derive(Clone, Debug)]
pub struct MtsdfPage {
    pub edge_px: u32,
    pixels: Vec<u8>,
    masks: BTreeMap<GlyphId, GlyphMask>,
    cursor: [u32; 2],
    row_height: u32,
}
impl Default for MtsdfPage {
    fn default() -> Self {
        Self {
            edge_px: MTSDF_PAGE_EDGE,
            pixels: vec![0; MTSDF_PAGE_BYTES as usize],
            masks: BTreeMap::new(),
            cursor: [0; 2],
            row_height: 0,
        }
    }
}

impl MtsdfPage {
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
    pub fn lookup(&self, id: GlyphId) -> Option<GlyphMask> {
        self.masks.get(&id).copied()
    }

    /// Run at cook or boot time, never in the frame raster budget.
    pub fn bake(&mut self, font: &impl Font, id: GlyphId) -> Option<GlyphMask> {
        if let Some(mask) = self.lookup(id) {
            return Some(mask);
        }
        let outline = font.outline(id)?;
        let scale = BAKE_EM / font.units_per_em()?;
        let xy = |p: Point| Vec2::new(p.x, -p.y) * scale;
        let origin = xy(outline.bounds.min).floor() - PAD;
        let size = xy(outline.bounds.max).ceil() + PAD - origin;
        let [w, h] = size.as_uvec2().to_array();
        if w > self.edge_px || h > self.edge_px {
            return None;
        }
        if self.cursor[0] + w > self.edge_px {
            self.cursor = [0, self.cursor[1] + self.row_height];
            self.row_height = 0;
        }
        if self.cursor[1] + h > self.edge_px {
            return None;
        }
        let mut edges = Vec::new();
        for (i, curve) in outline.curves.into_iter().enumerate() {
            let (a, b, c, d, n) = match curve {
                OutlineCurve::Line(a, b) => (xy(a), xy(b), xy(b), xy(b), 1),
                OutlineCurve::Quad(a, b, c) => (
                    xy(a),
                    xy(a).lerp(xy(b), 2. / 3.),
                    xy(c).lerp(xy(b), 2. / 3.),
                    xy(c),
                    8,
                ),
                OutlineCurve::Cubic(a, b, c, d) => (xy(a), xy(b), xy(c), xy(d), 12),
            };
            let mut prev = a;
            for step in 1..=n {
                let t = step as f32 / n as f32;
                let mid = b.lerp(c, t);
                let next = a.lerp(b, t).lerp(mid, t).lerp(mid.lerp(c.lerp(d, t), t), t);
                if prev != next {
                    edges.push((prev, next - prev, i % 3));
                }
                prev = next;
            }
        }
        let mask = GlyphMask {
            origin: self.cursor,
            size: [w, h],
            bearing: origin.to_array(),
        };
        for y in 0..h {
            for x in 0..w {
                let p = origin + Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let mut ds = [16f32; 4];
                let mut winding = 0;
                for &(a, v, omitted) in &edges {
                    let rel = p - a;
                    let t = (rel.dot(v) / v.length_squared()).clamp(0., 1.);
                    let dist = (rel - v * t).length_squared();
                    for (channel, d) in ds.iter_mut().enumerate() {
                        if channel != omitted {
                            *d = d.min(dist)
                        }
                    }
                    if (a.y > p.y) != (a.y + v.y > p.y) && rel.x < rel.y * v.x / v.y {
                        winding += if v.y > 0. { 1 } else { -1 };
                    }
                }
                let sign = if winding == 0 { -1. } else { 1. };
                let bytes = ds.map(|d| ((0.5 + sign * d.sqrt() / 8.) * 255.).round() as u8);
                let start =
                    (((self.cursor[1] + y) * self.edge_px + self.cursor[0] + x) * 4) as usize;
                self.pixels[start..start + 4].copy_from_slice(&bytes);
            }
        }
        self.cursor[0] += w;
        self.row_height = self.row_height.max(h);
        self.masks.insert(id, mask);
        Some(mask)
    }
}
