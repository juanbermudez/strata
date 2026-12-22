//! Single-face, non-array 2D KTX2 products for direct GPU upload.

use strata_observe::codes::DiagCode;

pub const RG8: u32 = 16;
pub const RGBA8: u32 = 37;
pub const RGBA8_SRGB: u32 = 43;
pub const BC4: u32 = 139;
pub const BC5: u32 = 141;
pub const BC7: u32 = 145;
pub const BC7_SRGB: u32 = 146;
pub const ASTC: u32 = 157;
pub const ASTC_SRGB: u32 = 158;

struct Format {
    model: u8,
    edge: u8,
    bytes: u8,
    samples: u8,
    srgb: bool,
}

fn format(vk: u32) -> Result<Format, DiagCode> {
    let (model, edge, bytes, samples) = match vk {
        RG8 => (1, 1, 2, 2),
        RGBA8 | RGBA8_SRGB => (1, 1, 4, 4),
        BC4 => (131, 4, 8, 1),
        BC5 => (132, 4, 16, 2),
        BC7 | BC7_SRGB => (134, 4, 16, 1),
        ASTC | ASTC_SRGB => (162, 4, 16, 1),
        _ => return Err(DiagCode::ASSET_CODEC),
    };
    Ok(Format {
        model,
        edge,
        bytes,
        samples,
        srgb: matches!(vk, RGBA8_SRGB | BC7_SRGB | ASTC_SRGB),
    })
}

pub fn is_block_compressed(vk: u32) -> Result<bool, DiagCode> {
    Ok(format(vk)?.edge == 4)
}

/// GPU storage, excluding KTX2 headers and inter-level alignment.
pub fn level_bytes(vk: u32, width: u32, height: u32) -> Result<u64, DiagCode> {
    let f = format(vk)?;
    let edge = u32::from(f.edge);
    let blocks = u64::from(width.div_ceil(edge)) * u64::from(height.div_ceil(edge));
    blocks
        .checked_mul(f.bytes.into())
        .ok_or(DiagCode::ASSET_DECODE_CAP)
}

/// Khronos basic descriptor v2, BT.709 primaries, straight alpha.
/// BC5 has two 64-bit samples. Only unpacked sRGB alpha needs the linear qualifier.
fn descriptor(f: &Format) -> Vec<u8> {
    let size = 24 + 16 * u16::from(f.samples);
    let mut dfd = Vec::with_capacity(usize::from(size) + 4);
    dfd.extend((u32::from(size) + 4).to_le_bytes());
    dfd.extend([0; 4]);
    dfd.extend(2u16.to_le_bytes());
    dfd.extend(size.to_le_bytes());
    dfd.extend([f.model, 1, if f.srgb { 2 } else { 1 }, 0]);
    dfd.extend([f.edge - 1, f.edge - 1, 0, 0]);
    dfd.push(f.bytes);
    dfd.extend([0; 7]);
    let bits = 8 * f.bytes / f.samples;
    for i in 0..f.samples {
        let channel = match i {
            3 if f.srgb => 15 | 0x10,
            3 => 15,
            _ => i,
        };
        dfd.extend([i * bits, 0, bits - 1, channel]);
        dfd.extend([0; 8]);
        dfd.extend(if bits == 8 { 255u32 } else { u32::MAX }.to_le_bytes());
    }
    dfd
}

/// Input and index start at mip zero. Only the on-disk payload order is reversed.
pub fn write_ktx2(
    vk: u32,
    width: u32,
    height: u32,
    levels: &[Vec<u8>],
) -> Result<Vec<u8>, DiagCode> {
    if width == 0
        || height == 0
        || levels.is_empty()
        || levels.len() > width.max(height).ilog2() as usize + 1
    {
        return Err(DiagCode::ASSET_SEMANTIC);
    }
    let f = format(vk)?;
    let dfd = descriptor(&f);
    let offset = 80 + 24 * levels.len();
    let mut file = b"\xabKTX 20\xbb\r\n\x1a\n".to_vec();
    for field in [
        vk,
        1,
        width,
        height,
        0,
        0,
        1,
        levels.len() as u32,
        0,
        offset as u32,
        dfd.len() as u32,
    ] {
        file.extend(field.to_le_bytes());
    }
    file.resize(offset, 0);
    file.extend(dfd);
    let align = usize::from(f.bytes.max(4));
    for (mip, data) in levels.iter().enumerate().rev() {
        let len = data.len() as u64;
        if len != level_bytes(vk, (width >> mip).max(1), (height >> mip).max(1))? {
            return Err(DiagCode::ASSET_FILE_LEN);
        }
        file.resize(file.len().next_multiple_of(align), 0);
        let start = file.len() as u64;
        let index = 80 + mip * 24;
        for (field, value) in file[index..index + 24]
            .chunks_exact_mut(8)
            .zip([start, len, len])
        {
            field.copy_from_slice(&value.to_le_bytes());
        }
        file.extend_from_slice(data);
    }
    Ok(file)
}
