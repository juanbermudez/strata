//! Device-feature texture variant selection (`[SPEC-ORG-38]` §2).

use wgpu::Features;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureVariant {
    Bc,
    Astc,
    Raw256,
}

/// Pass the active device's enabled features before fetching a texture.
pub fn select_variant_from_device_features(device_features: Features) -> TextureVariant {
    if device_features.contains(Features::TEXTURE_COMPRESSION_BC) {
        TextureVariant::Bc
    } else if device_features.contains(Features::TEXTURE_COMPRESSION_ASTC) {
        TextureVariant::Astc
    } else {
        TextureVariant::Raw256
    }
}

pub const fn variant_suffix(variant: TextureVariant) -> &'static str {
    match variant {
        TextureVariant::Bc => "bc",
        TextureVariant::Astc => "astc",
        TextureVariant::Raw256 => "raw256",
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TextureVariantSelector {
    last: Option<(TextureVariant, u64)>,
}

impl TextureVariantSelector {
    /// The first selection and every new device generation invalidate prior uploads,
    /// even when the replacement device selects the same texture variant.
    pub fn refresh(
        &mut self,
        device_features: Features,
        device_gen: u64,
    ) -> (TextureVariant, bool) {
        let variant = select_variant_from_device_features(device_features);
        let selection = (variant, device_gen);
        let changed = self.last.replace(selection) != Some(selection);
        (variant, changed)
    }
}
