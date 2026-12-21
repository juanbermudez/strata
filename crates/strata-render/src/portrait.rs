//! Portrait render target and `1024x512` `Rgba8UnormSrgb` tile atlas (`[SPEC-ORG-33]`, `[SPEC-ORG-50]`).

use wgpu as gpu;

pub const PORTRAIT_DEFAULT_EDGE: u16 = 256;
pub const PORTRAIT_LARGE_EDGE: u16 = 384;
pub const PORTRAIT_BYTES_PER_PX: u64 = 20;
pub const PORTRAIT_ATLAS_WIDTH: u32 = 1024;
pub const PORTRAIT_ATLAS_HEIGHT: u32 = 512;
pub const PORTRAIT_ATLAS_MAX_TILES: u8 = 8;
pub const PORTRAIT_ATLAS_BYTES: u64 = 1024 * 512 * 4;
pub const UI_POOL_WATERMARK_MAX_BYTES: u64 = 12 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct PortraitAtlas {
    pub active_edge_px: u16,
    pub tracked_bytes: u64,
}

pub(crate) fn encode_portrait(_encoder: &mut gpu::CommandEncoder, _active_count: usize) {}
