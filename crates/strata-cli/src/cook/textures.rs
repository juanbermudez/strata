//! Offline per-target textures. Source rows are tightly packed, top to bottom.

use super::{
    bc5,
    budget::{check_block_wrap_pad, Wrap},
    coverage::{mip_chain, Mip},
    ktx2::{self, ASTC, ASTC_SRGB, BC4, BC5, BC7, BC7_SRGB, RG8, RGBA8, RGBA8_SRGB},
};
use intel_tex_2::{bc7, RgbaSurface};
use strata_observe::codes::DiagCode;
use strata_render::texture::TextureVariant;
use texpresso::Format;

#[derive(Clone, Copy)]
pub enum Pixels<'a> {
    Rgba8(&'a [u8]),
    Rg8(&'a [u8]),
    R8(&'a [u8]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureRole {
    Data,
    NormalMap,
    AuxA,
    AuxB,
    CardAtlas { min_strip_width: u32 },
}

#[derive(Clone, Copy)]
pub struct TextureSource<'a> {
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels<'a>,
    pub role: TextureRole,
    pub srgb: bool,
    pub wrap: [Wrap; 2],
}

impl TextureSource<'_> {
    fn unpack(&self) -> Result<(Mip, u32), DiagCode> {
        let (data, channels) = match self.pixels {
            Pixels::Rgba8(bytes) => (bytes, 4),
            Pixels::Rg8(bytes) => (bytes, 2),
            Pixels::R8(bytes) => (bytes, 1),
        };
        let count = u64::from(self.width) * u64::from(self.height);
        if count == 0 || count > u64::from(u32::MAX) || count * channels != data.len() as u64 {
            return Err(DiagCode::ASSET_FILE_LEN);
        }
        let normal = self.role == TextureRole::NormalMap;
        if normal && (channels == 1 || self.srgb) {
            return Err(DiagCode::ASSET_BC5_CHANNEL);
        }
        if channels != 4 && (self.srgb || matches!(self.role, TextureRole::CardAtlas { .. })) {
            return Err(DiagCode::ASSET_SEMANTIC);
        }
        let mut pixels = Vec::with_capacity(count as usize);
        for p in data.chunks_exact(channels as usize) {
            let mut rgba = [0, 0, 0, 255];
            rgba[..p.len()].copy_from_slice(p);
            pixels.push(if normal { bc5::normal_xy(rgba)? } else { rgba });
        }
        let format = match channels {
            1 => BC4,
            2 => BC5,
            _ if normal => BC5,
            _ if self.srgb => BC7_SRGB,
            _ => BC7,
        };
        Ok((
            Mip {
                width: self.width,
                height: self.height,
                pixels,
            },
            format,
        ))
    }
}

/// Extend partial blocks by their nearest edge before handing whole blocks
/// to the native encoder. KTX2 always retains the logical dimensions.
fn padded(mip: &Mip) -> Result<Mip, DiagCode> {
    let width = mip
        .width
        .checked_next_multiple_of(4)
        .ok_or(DiagCode::ASSET_DECODE_CAP)?;
    let height = mip
        .height
        .checked_next_multiple_of(4)
        .ok_or(DiagCode::ASSET_DECODE_CAP)?;
    let count = width
        .checked_mul(height)
        .filter(|&n| n <= i32::MAX as u32 / 4)
        .ok_or(DiagCode::ASSET_DECODE_CAP)?;
    let mut pixels = Vec::with_capacity(count as usize);
    for y in 0..height {
        let start = (y.min(mip.height - 1) * mip.width) as usize;
        let row = &mip.pixels[start..start + mip.width as usize];
        pixels.extend_from_slice(row);
        pixels.resize(
            pixels.len() + (width - mip.width) as usize,
            row[row.len() - 1],
        );
    }
    Ok(Mip {
        width,
        height,
        pixels,
    })
}

/// ASTC LDR void-extent blocks use all-one extent coordinates and UNORM16 RGBA.
fn astc(mip: &Mip, card: bool) -> Result<Vec<u8>, DiagCode> {
    let padded = padded(mip)?;
    let mut blocks = padded.downsample(padded.width / 4, padded.height / 4, card);
    if card {
        blocks.restore_coverage(mip);
    }
    let mut bytes = Vec::with_capacity(blocks.pixels.len() * 16);
    for color in blocks.pixels {
        bytes.extend([0xfc, 0xfd, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
        for channel in color {
            bytes.extend((u16::from(channel) * 257).to_le_bytes());
        }
    }
    Ok(bytes)
}

fn encode(mip: &Mip, vk: u32, card: bool) -> Result<Vec<u8>, DiagCode> {
    let rgba = bytemuck::cast_slice(&mip.pixels);
    let (w, h) = (mip.width as usize, mip.height as usize);
    Ok(match vk {
        BC7 | BC7_SRGB => {
            let padded = padded(mip)?;
            bc7::compress_blocks(
                &bc7::alpha_fast_settings(),
                &RgbaSurface {
                    data: bytemuck::cast_slice(&padded.pixels),
                    width: padded.width,
                    height: padded.height,
                    stride: padded.width * 4,
                },
            )
        }
        BC5 => bc5::encode(rgba, w, h),
        BC4 => {
            let mut data = vec![0; Format::Bc4.compressed_size(w, h)];
            Format::Bc4.compress(rgba, w, h, Default::default(), &mut data);
            data
        }
        ASTC | ASTC_SRGB => astc(mip, card)?,
        RG8 => mip.pixels.iter().flat_map(|p| [p[0], p[1]]).collect(),
        RGBA8 | RGBA8_SRGB => rgba.to_vec(),
        _ => return Err(DiagCode::ASSET_CODEC),
    })
}

/// Cap each axis without enlarging small sources. Single-channel fallback
/// products use RG8 with an unused zero G lane.
pub fn cook_texture(
    source: &TextureSource<'_>,
    target: TextureVariant,
    max_edge: u32,
) -> Result<Vec<u8>, DiagCode> {
    let (base, bc) = source.unpack()?;
    let (vk, cap) = match target {
        TextureVariant::Bc => (bc, max_edge),
        TextureVariant::Astc => (if source.srgb { ASTC_SRGB } else { ASTC }, max_edge),
        TextureVariant::Raw256 => (
            match bc {
                BC4 | BC5 => RG8,
                BC7_SRGB => RGBA8_SRGB,
                _ => RGBA8,
            },
            max_edge.min(256),
        ),
    };
    let (width, height) = (base.width.min(cap), base.height.min(cap));
    check_block_wrap_pad(vk, width, height, source.wrap[0], source.wrap[1])?;
    if vk == BC5 {
        bc5::check_encoder()?;
    }
    let strip = match source.role {
        TextureRole::CardAtlas { min_strip_width } => Some(min_strip_width),
        _ => None,
    };
    let chain = mip_chain(base, cap, strip)?;
    let levels = chain
        .iter()
        .map(|mip| encode(mip, vk, strip.is_some()))
        .collect::<Result<Vec<_>, _>>()?;
    ktx2::write_ktx2(vk, width, height, &levels)
}
