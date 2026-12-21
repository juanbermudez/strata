//! Typography cache using `ab_glyph = "=0.2.32"` + minimal `tnum` shaper (`G1.6`, `[SPEC-ORG-42]`).

pub mod atlas;
pub mod glyph_cache;
pub mod mtsdf;

pub use atlas::GlyphAtlasShelf;
pub use glyph_cache::GlyphCache;
pub use mtsdf::MtsdfPage;

mod shape;
pub use shape::{shape_and_wrap_ltr, ShapedGlyph, ShapedText};
