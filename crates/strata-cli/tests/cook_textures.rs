#[path = "../src/cook/mod.rs"]
pub mod cook;

use cook::{
    bc5,
    budget::{
        check_block_wrap_pad, AssetCostBreakdown, ColdRoute,
        Wrap::{ClampToEdge, Repeat},
    },
    coverage::{mip_chain, Mip},
    ktx2::{level_bytes, write_ktx2},
    textures::{cook_texture, Pixels, TextureRole::*, TextureSource},
};
use std::cell::RefCell;
use strata_observe::codes::DiagCode;
use strata_render::{
    quality::QualityPreset::{High, Smooth},
    texture::{
        ktx2::{decode_ktx2_levels, parse_ktx2_header},
        TextureVariant::{self, *},
    },
};

fn source(width: u32, height: u32, pixels: Pixels<'_>) -> TextureSource<'_> {
    TextureSource {
        width,
        height,
        pixels,
        role: Data,
        srgb: false,
        wrap: [ClampToEdge; 2],
    }
}

fn round_trip(
    src: &TextureSource<'_>,
    variant: TextureVariant,
    vk: u32,
    dimensions: (u32, u32, u32),
) -> Vec<Vec<u8>> {
    let file = cook_texture(src, variant, 512).unwrap();
    assert_eq!(cook_texture(src, variant, 512).unwrap(), file);
    let header = parse_ktx2_header(&file).unwrap();
    assert_eq!((header.width, header.height, header.mip_levels), dimensions);
    assert_eq!((header.vk_format, header.supercompression_scheme), (vk, 0));
    let decoded = decode_ktx2_levels(&file).unwrap();
    assert_eq!(decoded.header, header);
    assert_eq!(decoded.levels.len(), dimensions.2 as usize);
    let mut end = file.len();
    for (index, data) in header.levels.iter().zip(&decoded.levels) {
        let start = index.byte_offset as usize;
        assert!(start + data.len() <= end);
        assert_eq!(index.byte_length, data.len() as u64);
        assert_eq!(index.uncompressed_byte_length, index.byte_length);
        assert_eq!(data, &file[start..start + data.len()]);
        end = start;
    }
    decoded.levels
}

#[test]
fn three_targets_all_formats_and_edge_blocks() {
    let rgba = [17, 81, 153, 219].repeat(512 * 512);
    let mut color = source(512, 512, Pixels::Rgba8(&rgba));
    color.srgb = true;
    let bc7 = round_trip(&color, Bc, 146, (512, 512, 10));
    assert!(bc7
        .iter()
        .all(|level| level.chunks_exact(16).all(|b| b[0] != 0)));
    let raw = round_trip(&color, Raw256, 43, (256, 256, 9));
    assert_eq!(raw[0], rgba[..256 * 256 * 4]);
    assert_eq!(raw[8], &rgba[..4]);
    let astc = round_trip(&color, Astc, 158, (512, 512, 10));
    for block in astc.iter().flat_map(|level| level.chunks_exact(16)) {
        assert_eq!(
            block,
            [0xfc, 0xfd, 255, 255, 255, 255, 255, 255, 17, 17, 81, 81, 153, 153, 219, 219]
        );
    }

    let small = source(7, 5, Pixels::Rgba8(&rgba[..7 * 5 * 4]));
    assert_eq!(round_trip(&small, Bc, 145, (7, 5, 3))[0].len(), 64);
    assert_eq!(
        round_trip(&small, Raw256, 37, (7, 5, 3))[0],
        rgba[..7 * 5 * 4]
    );
    assert_eq!(round_trip(&small, Astc, 157, (7, 5, 3))[2].len(), 16);

    let rg = [38, 193].repeat(512 * 512);
    let xy = source(512, 512, Pixels::Rg8(&rg));
    assert_eq!(round_trip(&xy, Bc, 141, (512, 512, 10))[9].len(), 16);
    assert_eq!(
        round_trip(&xy, Raw256, 16, (256, 256, 9))[0],
        rg[..256 * 256 * 2]
    );
    assert_eq!(
        &round_trip(&xy, Astc, 157, (512, 512, 10))[9][8..],
        &[38, 38, 193, 193, 0, 0, 255, 255]
    );

    let mask = source(7, 5, Pixels::R8(&[170; 35]));
    let bc4 = round_trip(&mask, Bc, 139, (7, 5, 3));
    assert_eq!(bc4[0].len(), 32);
    assert_eq!(bc4[2].len(), 8);
    assert_eq!(texpresso::Format::Bc4.decompress_block(&bc4[2])[0][0], 170);
    assert_eq!(
        round_trip(&mask, Raw256, 16, (7, 5, 3))[0],
        [170, 0].repeat(35)
    );
    assert_eq!(round_trip(&mask, Astc, 157, (7, 5, 3))[2][8], 170);
}

#[test]
fn writer_preserves_indexed_payloads_and_describes_each_format() {
    for (vk, model, edge, bytes, samples, transfer) in [
        (16, 1, 1, 2, 2, 1),
        (37, 1, 1, 4, 4, 1),
        (43, 1, 1, 4, 4, 2),
        (139, 131, 4, 8, 1, 1),
        (141, 132, 4, 16, 2, 1),
        (145, 134, 4, 16, 1, 1),
        (146, 134, 4, 16, 1, 2),
        (157, 162, 4, 16, 1, 1),
        (158, 162, 4, 16, 1, 2),
    ] {
        let levels: Vec<_> = [8usize, 4, 2, 1]
            .into_iter()
            .map(|width| vec![width as u8; width.div_ceil(edge).pow(2) * bytes])
            .collect();
        let file = write_ktx2(vk, 8, 8, &levels).unwrap();
        let image = decode_ktx2_levels(&file).unwrap();
        assert_eq!(image.levels, levels);
        let word =
            |offset| u32::from_le_bytes(file[offset..offset + 4].try_into().unwrap()) as usize;
        let d = word(48);
        assert_eq!(d, 80 + 24 * levels.len());
        assert_eq!(word(52), 28 + samples * 16);
        assert_eq!(word(d), word(52));
        assert_eq!(word(d + 8), 2 | ((word(52) - 4) << 16));
        assert_eq!(&file[d + 12..d + 16], &[model, 1, transfer, 0]);
        assert_eq!(
            &file[d + 16..d + 21],
            &[edge as u8 - 1, edge as u8 - 1, 0, 0, bytes as u8]
        );
        for i in 0..samples {
            let offset = d + 28 + 16 * i;
            let bits = (bytes * 8 / samples) as u8;
            let channel = if i == 3 {
                if transfer == 2 {
                    31
                } else {
                    15
                }
            } else {
                i as u8
            };
            assert_eq!(
                &file[offset..offset + 4],
                &[bits * i as u8, 0, bits - 1, channel]
            );
        }
        for entry in image.header.levels {
            assert_eq!(entry.byte_offset % bytes.max(4) as u64, 0);
        }
    }
}

#[test]
fn asymmetric_normal_xy_survives_and_swapped_or_flat_lanes_fail() {
    let mut ramp = Vec::new();
    for y in 0..16 {
        for x in 0..32 {
            ramp.extend([32 + x * 6, 68 + y * 8, 255, 255]);
        }
    }
    let mut normal = source(32, 16, Pixels::Rgba8(&ramp));
    normal.role = NormalMap;
    let mut blocks = round_trip(&normal, Bc, 141, (32, 16, 6)).remove(0);
    let [[rx, ry], [gx, gy]] = bc5::verify_ramp(&blocks).unwrap();
    assert!(rx >= 0.99 && gy >= 0.99 && ry.abs() <= 0.1 && gx.abs() <= 0.1);
    for block in blocks.chunks_exact_mut(16) {
        block.rotate_left(8);
    }
    assert_eq!(bc5::verify_ramp(&blocks), Err(DiagCode::ASSET_BC5_CHANNEL));
    blocks.fill(0);
    assert_eq!(bc5::verify_ramp(&blocks), Err(DiagCode::ASSET_BC5_CHANNEL));
    let rg: Vec<_> = ramp.chunks_exact(4).flat_map(|p| [p[0], p[1]]).collect();
    assert_eq!(round_trip(&normal, Raw256, 16, (32, 16, 6))[0], rg);
    normal.pixels = Pixels::Rg8(&rg);
    bc5::verify_ramp(&round_trip(&normal, Bc, 141, (32, 16, 6))[0]).unwrap();
}

#[test]
fn normal_neutrality_is_checked_before_any_reduction() {
    for (b, a, valid) in [
        (0, 255, true),
        (255, 255, true),
        (1, 255, false),
        (254, 255, false),
        (128, 255, false),
        (255, 254, false),
        (0, 0, false),
    ] {
        let mut input = [64, 192, 255, 255].repeat(512);
        input[510 * 4 + 2] = b;
        input[510 * 4 + 3] = a;
        let mut src = source(512, 1, Pixels::Rgba8(&input));
        src.role = NormalMap;
        for target in [Bc, Astc, Raw256] {
            let result = cook_texture(&src, target, 512);
            if valid {
                result.unwrap();
            } else {
                assert_eq!(result, Err(DiagCode::ASSET_BC5_CHANNEL));
            }
        }
    }
}

#[test]
fn coverage_rescales_ties_weights_rgb_and_stops_at_eight() {
    let mut pixels = Vec::new();
    for y in 0..32 {
        for x in 0..64 {
            let i = 2 * (y % 2) + x % 2;
            let a = match x / 16 {
                0 => [255, 255, 255, 0][i],
                1 => [255, 255, 64, 64][i],
                2 => [255, 255, 0, 0][i],
                _ => [255, 0, 0, 0][i],
            };
            pixels.push(if a == 0 { [0; 4] } else { [200, 80, 40, a] });
        }
    }
    let src = || Mip {
        width: 64,
        height: 32,
        pixels: pixels.clone(),
    };
    let chain = mip_chain(src(), 512, Some(32)).unwrap();
    assert_eq!(chain.len(), 3);
    for mip in &chain {
        assert!(mip.width / 2 >= 8);
        assert_eq!(
            mip.pixels.iter().filter(|p| p[3] >= 128).count() * 2,
            mip.pixels.len()
        );
    }
    assert_eq!(chain.last().unwrap().width / 2, 8);
    assert!(chain[1].pixels[16][3] < 128);
    assert!(chain[1].pixels.iter().all(|p| p[..3] == [200, 80, 40]));
    assert!(mip_chain(src(), 512, Some(7)).is_err());
    assert!(mip_chain(src(), 32, Some(15)).is_err());
    let mut card = source(64, 32, Pixels::Rgba8(bytemuck::cast_slice(&pixels)));
    card.role = CardAtlas {
        min_strip_width: 32,
    };
    let levels = round_trip(&card, Raw256, 37, (64, 32, 3));
    for (data, mip) in levels.iter().zip(chain) {
        assert_eq!(data.as_slice(), bytemuck::cast_slice::<_, u8>(&mip.pixels));
    }
}

#[test]
fn transparent_card_mips_and_astc_blocks_preserve_dilated_rgb() {
    let mut row = [200, 80, 40, 255].repeat(32);
    row.extend([200, 80, 40, 0].repeat(32));
    let pixels = row.repeat(64);
    let mut card = source(64, 64, Pixels::Rgba8(&pixels));
    card.role = CardAtlas {
        min_strip_width: 64,
    };

    let raw = round_trip(&card, Raw256, 37, (64, 64, 4));
    for (mip, level) in raw.iter().enumerate().skip(1) {
        let width = 64 >> mip;
        for row in level.chunks_exact(width * 4) {
            for pixel in row.chunks_exact(4).skip(width / 2) {
                assert_eq!(pixel, [200, 80, 40, 0], "mip {mip}");
            }
        }
    }

    let astc = round_trip(&card, Astc, 157, (64, 64, 4));
    for row in astc[0].chunks_exact(16 * 16) {
        for block in row.chunks_exact(16).skip(8) {
            assert_eq!(&block[8..], [200, 200, 80, 80, 40, 40, 0, 0]);
        }
    }
}

#[test]
fn repeat_rejects_either_partial_axis_only_for_blocks() {
    for vk in [139, 141, 145, 146, 157, 158] {
        for (w, h) in [(8, 7), (7, 8)] {
            for (u, v) in [
                (Repeat, ClampToEdge),
                (ClampToEdge, Repeat),
                (Repeat, Repeat),
            ] {
                assert_eq!(
                    check_block_wrap_pad(vk, w, h, u, v),
                    Err(DiagCode::ASSET_BLOCK_WRAP_PAD)
                );
            }
            check_block_wrap_pad(vk, w, h, ClampToEdge, ClampToEdge).unwrap();
        }
        check_block_wrap_pad(vk, 4, 8, Repeat, Repeat).unwrap();
    }
    for vk in [16, 37, 43] {
        check_block_wrap_pad(vk, 5, 3, Repeat, Repeat).unwrap();
    }
    let mut src = source(7, 8, Pixels::R8(&[85; 56]));
    src.wrap = [ClampToEdge, Repeat];
    for variant in [Bc, Astc] {
        assert_eq!(
            cook_texture(&src, variant, 512),
            Err(DiagCode::ASSET_BLOCK_WRAP_PAD)
        );
    }
    cook_texture(&src, Raw256, 512).unwrap();
    src.width = 4;
    src.height = 14;
    assert!(cook_texture(&src, Bc, 512).is_err());
    src.height = 8;
    src.pixels = Pixels::R8(&[85; 32]);
    cook_texture(&src, Bc, 512).unwrap();
}

#[test]
fn cold_route_measures_actual_files_then_recooks_in_priority_order() {
    let pixels = [128, 64, 32, 255].repeat(512 * 512);
    let sources = [
        Data,
        AuxA,
        AuxB,
        CardAtlas {
            min_strip_width: 512,
        },
    ]
    .map(|role| TextureSource {
        role,
        ..source(512, 512, Pixels::Rgba8(&pixels))
    });
    let observed = RefCell::new(Vec::new());
    let measure = |file: &[u8]| {
        let h = parse_ktx2_header(file).unwrap();
        observed.borrow_mut().push((h.width, h.mip_levels));
        Ok(file.len() as u64)
    };
    let run = |lut_wire_bytes| {
        observed.borrow_mut().clear();
        Vec::<Vec<u8>>::try_from(ColdRoute {
            sources: &sources,
            target: Astc,
            preset: Smooth,
            lut_wire_bytes,
            measure: &measure,
        })
    };
    let widths = |products: &[Vec<u8>]| {
        products
            .iter()
            .map(|p| parse_ktx2_header(p).unwrap().width)
            .collect::<Vec<_>>()
    };
    let aux = run(49_152).unwrap();
    assert_eq!(widths(&aux), [512, 256, 256, 512]);
    assert_eq!(
        observed.borrow().as_slice(),
        [
            (512, 10),
            (512, 10),
            (512, 10),
            (512, 7),
            (256, 9),
            (256, 9)
        ]
    );
    let sum = |products: &[Vec<u8>]| products.iter().map(|p| p.len() as u64).sum::<u64>();
    let exact = 1_000_000 - sum(&aux);
    assert_eq!(run(exact).unwrap(), aux);
    let cards = run(exact + 1).unwrap();
    assert_eq!(widths(&cards), [512, 256, 256, 256]);
    assert_eq!(observed.borrow().last(), Some(&(256, 6)));
    assert!(sum(&cards) < sum(&aux));
    assert_eq!(
        run(1_000_001 - sum(&cards)),
        Err(DiagCode::ASSET_COLD_BUDGET)
    );
    assert_eq!(run(1_000_001), Err(DiagCode::ASSET_COLD_BUDGET));
    assert!(observed.borrow().is_empty());
}

#[test]
fn cold_route_uses_wire_measurement_instead_of_resident_bytes() {
    let mask = [37; 512 * 512];
    let inputs = [source(512, 512, Pixels::R8(&mask)); 5];
    let run = |target, lut_wire_bytes| {
        Vec::<Vec<u8>>::try_from(ColdRoute {
            sources: &inputs,
            target,
            preset: High,
            lut_wire_bytes,
            measure: &|_| Ok(180_000),
        })
    };
    for target in [Bc, Astc, Raw256] {
        let file = run(target, 100_000).unwrap();
        let header = parse_ktx2_header(&file[0]).unwrap();
        assert_eq!(header.width, if target == Raw256 { 256 } else { 512 });
        assert_eq!(run(target, 100_001), Err(DiagCode::ASSET_COLD_BUDGET));
    }
}

#[test]
fn header_only_mip_floor_and_r2_arithmetic() {
    for (vk, bytes) in [
        (139, 8),
        (141, 16),
        (145, 16),
        (146, 16),
        (157, 16),
        (158, 16),
    ] {
        assert_eq!(level_bytes(vk, 2, 2), Ok(bytes));
        assert_eq!(level_bytes(vk, 1, 1), Ok(bytes));
        assert_eq!(level_bytes(vk, 5, 9), Ok(bytes * 6));
        let levels = vec![vec![0; bytes as usize]; 3];
        let file = write_ktx2(vk, 4, 4, &levels).unwrap();
        let cost = AssetCostBreakdown::from_headers([file.as_slice()]).unwrap();
        assert_eq!(cost.textures, 3 * bytes);
    }
    let levels: Vec<_> = (0..10)
        .map(|mip| vec![0; level_bytes(145, 512 >> mip, 512 >> mip).unwrap() as usize])
        .collect();
    let mut file = write_ktx2(145, 512, 512, &levels).unwrap();
    assert_eq!(levels.iter().map(Vec::len).sum::<usize>(), 349_552);
    file[44..48].copy_from_slice(&2u32.to_le_bytes());
    assert!(decode_ktx2_levels(&file).is_err());
    let cost = AssetCostBreakdown::from_headers([file.as_slice(); 5]).unwrap();
    assert_eq!(cost.textures, 1_747_760);
    assert_eq!((cost.shading_luts, cost.noise), (393_216, 262_144));
    assert_eq!(cost.check(Smooth), Ok(1_747_760 + 393_216 + 262_144));
    assert!(cost.textures > 1_000_000 - 98_304);
    assert!(AssetCostBreakdown::from_headers([&file[..79]]).is_err());
}

#[test]
fn gpu_limits_are_inclusive_and_include_both_fixed_allocations() {
    let rgba = write_ktx2(43, 3, 2, &[vec![0; 24], vec![0; 4]]).unwrap();
    let rg = write_ktx2(16, 3, 2, &[vec![0; 12], vec![0; 2]]).unwrap();
    let mut cost = AssetCostBreakdown::from_headers([rgba.as_slice(), rg.as_slice()]).unwrap();
    assert_eq!(cost.textures, 42);
    for (preset, limit) in [(Smooth, 50_331_648), (High, 201_326_592)] {
        cost.textures = limit - 393_216 - 262_144;
        assert_eq!(cost.check(preset), Ok(limit));
        cost.textures += 1;
        assert_eq!(cost.check(preset), Err(DiagCode::ASSET_DECODE_CAP));
    }
}

#[test]
fn malformed_dimensions_and_mip_lengths_are_errors() {
    assert!(write_ktx2(145, 4, 4, &[vec![0; 15]]).is_err());
    assert!(write_ktx2(16, 1, 1, &[vec![0; 2]]).is_ok());
    assert!(write_ktx2(16, 1, 1, &[vec![0; 2], vec![0; 2]]).is_err());
    assert!(write_ktx2(999, 1, 1, &[vec![0; 4]]).is_err());
    for (width, height) in [(0, 0), (u32::MAX, u32::MAX), (4, 4)] {
        let bad = source(width, height, Pixels::Rg8(&[0; 3]));
        assert_eq!(cook_texture(&bad, Bc, 512), Err(DiagCode::ASSET_FILE_LEN));
    }
}

#[test]
fn uniform_alpha_ties_keep_half_coverage_in_raw_and_astc_cards() {
    let pixels = [220, 40, 100, 255, 0, 0, 0, 0].repeat(32 * 32 / 2);
    let card = TextureSource {
        role: CardAtlas {
            min_strip_width: 32,
        },
        ..source(32, 32, Pixels::Rgba8(&pixels))
    };
    for (variant, vk, stride) in [(Raw256, 37, 4), (Astc, 157, 16)] {
        for level in round_trip(&card, variant, vk, (32, 32, 3)) {
            let colors = level.chunks_exact(stride);
            let count = colors.len();
            assert_eq!(colors.filter(|p| p[stride - 1] >= 128).count() * 2, count);
        }
    }
}
