//! Device-feature texture variant selection (`[SPEC-ORG-38]` §2).

use wgpu as gpu;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureVariant {
    Bc,
    Astc,
    Raw256,
}

pub fn select_variant_from_device_features(features: gpu::Features) -> TextureVariant {
    if features.contains(gpu::Features::TEXTURE_COMPRESSION_BC) {
        TextureVariant::Bc
    } else if features.contains(gpu::Features::TEXTURE_COMPRESSION_ASTC) {
        TextureVariant::Astc
    } else {
        TextureVariant::Raw256
    }
}
