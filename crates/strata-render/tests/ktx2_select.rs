use strata_render::{
    quality::{negotiate_required_features, RendererOptions},
    texture::{
        decode_ktx2_levels, parse_ktx2_header, select_variant_from_device_features, variant_suffix,
        Ktx2Error, TextureVariant, TextureVariantSelector,
    },
};
use wgpu::Features;

const RAW: &str = include_str!("fixtures/ktx2/rgba8.hex");
const ZSTD: &str = include_str!("fixtures/ktx2/rgba8_zstd.hex");
const BC: Features = Features::TEXTURE_COMPRESSION_BC;
const ASTC: Features = Features::TEXTURE_COMPRESSION_ASTC;

fn fixture(hex: &str) -> Vec<u8> {
    let hex: String = hex.split_ascii_whitespace().collect();
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn selection_uses_enabled_features_and_stable_suffixes() {
    for (features, expected, suffix) in [
        (BC, TextureVariant::Bc, "bc"),
        (ASTC, TextureVariant::Astc, "astc"),
        (Features::empty(), TextureVariant::Raw256, "raw256"),
        (BC | ASTC, TextureVariant::Bc, "bc"),
    ] {
        let selected = select_variant_from_device_features(features);
        assert_eq!(selected, expected);
        assert_eq!(variant_suffix(selected), suffix);
    }

    let enabled = negotiate_required_features(
        BC | ASTC,
        RendererOptions {
            force_empty_features: true,
            ..RendererOptions::default()
        },
    );
    assert_eq!(enabled, Features::empty());
    assert_eq!(
        select_variant_from_device_features(enabled),
        TextureVariant::Raw256
    );
}

#[test]
fn recovery_reselects_even_when_format_is_unchanged() {
    let mut selector = TextureVariantSelector::default();
    assert_eq!(selector.refresh(BC, 0), (TextureVariant::Bc, true));
    assert_eq!(selector.refresh(BC, 0), (TextureVariant::Bc, false));
    assert_eq!(selector.refresh(BC, 1), (TextureVariant::Bc, true));
    assert_eq!(selector.refresh(ASTC, 2), (TextureVariant::Astc, true));
    assert_eq!(
        selector.refresh(Features::empty(), 3),
        (TextureVariant::Raw256, true)
    );
    assert_eq!(
        selector.refresh(Features::empty(), 3),
        (TextureVariant::Raw256, false)
    );
}

#[test]
fn raw_levels_are_returned_in_mip_order() {
    let bytes = fixture(RAW);
    let header = parse_ktx2_header(&bytes).unwrap();
    assert_eq!((header.width, header.height), (4, 4));
    assert_eq!((header.mip_levels, header.layer_count), (2, 0));
    assert_eq!((header.vk_format, header.supercompression_scheme), (37, 0));
    assert_eq!(header.levels.len(), 2);
    assert_eq!(header.levels[0].byte_offset, 236);
    assert_eq!(header.levels[0].byte_length, 64);
    assert_eq!(header.levels[1].uncompressed_byte_length, 16);
    let image = decode_ktx2_levels(&bytes).unwrap();
    assert_eq!(image.header, header);
    assert_eq!(
        image.levels,
        [[16, 32, 64, 255].repeat(16), [32, 64, 128, 255].repeat(4)]
    );
}

#[test]
fn basis_and_unknown_schemes_are_codec_errors() {
    for scheme in [1_u32, 3, u32::MAX] {
        let mut bytes = fixture(RAW);
        bytes[44..48].copy_from_slice(&scheme.to_le_bytes());
        let err = decode_ktx2_levels(&bytes).unwrap_err();
        assert_eq!(err, Ktx2Error::SupercompressionUnsupported);
        assert_eq!(err.code().code_str(), "ASSET_CODEC");
    }
    let mut undefined_format = fixture(RAW);
    undefined_format[12..16].fill(0);
    assert_eq!(
        decode_ktx2_levels(&undefined_format),
        Err(Ktx2Error::SupercompressionUnsupported)
    );
}

#[test]
fn invalid_dimensions_empty_levels_and_invalid_ranges_fail() {
    for field in [20..24, 24..28, 88..96, 96..104, 112..120] {
        let mut bytes = fixture(RAW);
        bytes[field].fill(0);
        assert!(parse_ktx2_header(&bytes).is_err());
        assert!(decode_ktx2_levels(&bytes).is_err());
    }
    for (offset, value) in [(80, u64::MAX), (88, u64::MAX), (96, 65), (104, 232)] {
        let mut bytes = fixture(RAW);
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        assert!(decode_ktx2_levels(&bytes).is_err());
    }
}

#[cfg(all(feature = "ktx2-zstd", not(target_arch = "wasm32")))]
#[test]
fn zstd_decodes_each_mip_and_enforces_exact_lengths_and_cap() {
    let bytes = fixture(ZSTD);
    let image = decode_ktx2_levels(&bytes).unwrap();
    assert_eq!(image.header.supercompression_scheme, 2);
    assert_eq!(
        image.levels,
        decode_ktx2_levels(&fixture(RAW)).unwrap().levels
    );

    for size in [63_u64, 65, 64 * 1024 * 1024 + 1, u64::MAX] {
        let mut invalid = bytes.clone();
        invalid[96..104].copy_from_slice(&size.to_le_bytes());
        let expected = if size > 64 * 1024 * 1024 {
            Ktx2Error::LevelTooLarge
        } else {
            Ktx2Error::LengthMismatch
        };
        assert_eq!(decode_ktx2_levels(&invalid), Err(expected));
    }
    let mut corrupt = bytes.clone();
    corrupt[220] ^= 1;
    assert_eq!(decode_ktx2_levels(&corrupt), Err(Ktx2Error::InvalidZstd));
    let mut trailing = bytes;
    trailing.push(0);
    trailing[88..96].copy_from_slice(&20_u64.to_le_bytes());
    assert_eq!(
        decode_ktx2_levels(&trailing),
        Err(Ktx2Error::LengthMismatch)
    );
}

#[cfg(all(feature = "ktx2-zstd", not(target_arch = "wasm32")))]
#[test]
fn zstd_stream_without_content_size_is_bounded_by_the_index() {
    let mut bytes = fixture(ZSTD);
    let header = parse_ktx2_header(&bytes).unwrap();
    let descriptor = header.levels[0].byte_offset as usize + 4;
    bytes[descriptor..descriptor + 2].fill(0);
    assert_eq!(
        decode_ktx2_levels(&bytes).unwrap().levels[0],
        [16, 32, 64, 255].repeat(16)
    );
    bytes[96..104].copy_from_slice(&63_u64.to_le_bytes());
    assert_eq!(decode_ktx2_levels(&bytes), Err(Ktx2Error::LengthMismatch));
    bytes[descriptor + 1] = 0x81;
    assert_eq!(decode_ktx2_levels(&bytes), Err(Ktx2Error::LevelTooLarge));
}

#[cfg(any(not(feature = "ktx2-zstd"), target_arch = "wasm32"))]
#[test]
fn web_rejects_zstd_as_asset_codec() {
    let err = decode_ktx2_levels(&fixture(ZSTD)).unwrap_err();
    assert_eq!(err, Ktx2Error::SupercompressionUnsupported);
    assert_eq!(err.code().code_str(), "ASSET_CODEC");
}

#[test]
fn two_thousand_truncations_and_bit_flips_never_panic() {
    for mut bytes in [fixture(RAW), fixture(ZSTD)] {
        for len in 0..bytes.len() {
            assert!(parse_ktx2_header(&bytes[..len]).is_err());
            assert!(decode_ktx2_levels(&bytes[..len]).is_err());
        }
        for i in 0..1000 - bytes.len() {
            let index = i % bytes.len();
            let mask = 1 << ((i / bytes.len() + index) % 8);
            bytes[index] ^= mask;
            let header = parse_ktx2_header(&bytes);
            let image = decode_ktx2_levels(&bytes);
            if let Ok(image) = image {
                assert_eq!(header, Ok(image.header));
            }
            bytes[index] ^= mask;
        }
    }
}
