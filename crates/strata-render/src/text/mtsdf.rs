//! Cook-baked `512^2` `Rgba8Unorm` MTSDF display glyph page (`[SPEC-ORG-42]` §5).

pub const MTSDF_PAGE_EDGE: u32 = 512;
pub const MTSDF_PAGE_BYTES: u64 = 512 * 512 * 4;

#[derive(Clone, Debug)]
pub struct MtsdfPage {
    pub edge_px: u32,
}

impl Default for MtsdfPage {
    fn default() -> Self {
        Self {
            edge_px: MTSDF_PAGE_EDGE,
        }
    }
}
