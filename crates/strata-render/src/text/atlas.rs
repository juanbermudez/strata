//! `R8Unorm` shelf atlas backed by `etagere = "=0.3.1"` (`[SPEC-ORG-42]` §1).

pub const GLYPH_ATLAS_INITIAL_EDGE: u32 = 512;
pub const GLYPH_ATLAS_MAX_EDGE: u32 = 2048;
pub const GLYPH_ATLAS_MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct GlyphAtlasShelf {
    pub width: u32,
    pub height: u32,
}

impl Default for GlyphAtlasShelf {
    fn default() -> Self {
        Self {
            width: GLYPH_ATLAS_INITIAL_EDGE,
            height: GLYPH_ATLAS_INITIAL_EDGE,
        }
    }
}
