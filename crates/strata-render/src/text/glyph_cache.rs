//! Glyph rasterization cache with per-frame upload budget (`[SPEC-ORG-42]`).

pub const MAX_NEW_GLYPHS_PER_FRAME: u32 = 16;
pub const MAX_GLYPH_CPU_MS_PER_FRAME: f32 = 0.15;

#[derive(Clone, Debug, Default)]
pub struct GlyphCache {
    pub cached_count: usize,
}

impl GlyphCache {
    pub fn new() -> Self {
        Self::default()
    }
}
