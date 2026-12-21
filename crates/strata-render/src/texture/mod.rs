//! Runtime KTX2 decoding and device-feature texture variant selection (`[SPEC-ORG-38]`).

pub mod ktx2;
pub mod select;
#[cfg(all(feature = "ktx2-zstd", not(target_arch = "wasm32")))]
mod zstd_guard;

pub use ktx2::{decode_ktx2_levels, parse_ktx2_header, Ktx2Error, Ktx2HeaderInfo, Ktx2Image};
pub use select::{
    select_variant_from_device_features, variant_suffix, TextureVariant, TextureVariantSelector,
};
