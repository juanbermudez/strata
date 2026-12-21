//! Runtime KTX2 decoding and device-feature texture variant selection (`[SPEC-ORG-38]`).

pub mod ktx2;
pub mod select;

pub use ktx2::{parse_ktx2_header, Ktx2Error, Ktx2HeaderInfo};
pub use select::{select_variant_from_device_features, TextureVariant};
