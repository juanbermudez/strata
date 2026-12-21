//! Separate measured cold-route bytes from resident GPU allocation.

use super::{
    ktx2::{is_block_compressed, level_bytes},
    textures::{cook_texture, TextureRole, TextureSource},
};
use strata_observe::codes::DiagCode;
use strata_render::{
    quality::QualityPreset,
    texture::{parse_ktx2_header, TextureVariant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrap {
    ClampToEdge,
    Repeat,
}

/// Check only the logical base dimensions. Smaller mips can have partial
/// edge blocks, but their storage rounds up to whole blocks.
pub fn check_block_wrap_pad(
    vk_format: u32,
    width: u32,
    height: u32,
    wrap_u: Wrap,
    wrap_v: Wrap,
) -> Result<(), DiagCode> {
    if is_block_compressed(vk_format)?
        && [wrap_u, wrap_v].contains(&Wrap::Repeat)
        && (width % 4 != 0 || height % 4 != 0)
    {
        return Err(DiagCode::ASSET_BLOCK_WRAP_PAD);
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub struct AssetCostBreakdown {
    pub textures: u64,
    pub shading_luts: u64,
    pub noise: u64,
}

impl AssetCostBreakdown {
    /// Only 2D products are admitted. The runtime parser bounds-checks the
    /// indexed ranges, but no payload is copied, inflated or sampled.
    pub fn from_headers<'a>(
        products: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<Self, DiagCode> {
        let mut textures = 0u64;
        for file in products {
            let header = parse_ktx2_header(file).map_err(|_| DiagCode::ASSET_SEMANTIC)?;
            if header.layer_count != 0
                || file[28..32] != 0u32.to_le_bytes()
                || file[36..40] != 1u32.to_le_bytes()
            {
                return Err(DiagCode::ASSET_SEMANTIC);
            }
            for mip in 0..header.mip_levels {
                let bytes = level_bytes(
                    header.vk_format,
                    (header.width >> mip).max(1),
                    (header.height >> mip).max(1),
                )?;
                textures = textures
                    .checked_add(bytes)
                    .ok_or(DiagCode::ASSET_DECODE_CAP)?;
            }
        }
        Ok(Self {
            textures,
            shading_luts: 393_216,
            noise: 262_144,
        })
    }

    pub fn check(&self, preset: QualityPreset) -> Result<u64, DiagCode> {
        let limit = match preset {
            QualityPreset::Smooth => 48 * 1024 * 1024,
            QualityPreset::High => 192 * 1024 * 1024,
        };
        self.textures
            .checked_add(self.shading_luts)
            .and_then(|sum| sum.checked_add(self.noise))
            .filter(|&sum| sum <= limit)
            .ok_or(DiagCode::ASSET_DECODE_CAP)
    }
}

/// The measurement callback takes a complete KTX2 and returns the byte count
/// after the route's actual HTTP content encoding. LUTs are measured separately.
pub struct ColdRoute<'a> {
    pub sources: &'a [TextureSource<'a>],
    pub target: TextureVariant,
    pub preset: QualityPreset,
    pub lut_wire_bytes: u64,
    pub measure: &'a dyn Fn(&[u8]) -> Result<u64, DiagCode>,
}

impl TryFrom<ColdRoute<'_>> for Vec<Vec<u8>> {
    type Error = DiagCode;

    /// Return the first admissible set in source order. Replace both auxiliary
    /// maps as a unit, then cards. Unchanged products retain their measurements.
    fn try_from(route: ColdRoute<'_>) -> Result<Self, Self::Error> {
        let cap = 1_000_000u64
            .checked_sub(route.lut_wire_bytes)
            .ok_or(DiagCode::ASSET_COLD_BUDGET)?;
        let mut products = vec![Vec::new(); route.sources.len()];
        let mut wire = vec![0u64; products.len()];
        for step in 0..3 {
            for (i, source) in route.sources.iter().enumerate() {
                let reduce_at = match source.role {
                    TextureRole::AuxA | TextureRole::AuxB => 1,
                    TextureRole::CardAtlas { .. } => 2,
                    _ => 0,
                };
                if step != 0
                    && (reduce_at != step
                        || route.target == TextureVariant::Raw256
                        || source.width.max(source.height) <= 256)
                {
                    continue;
                }
                let edge = if step == 0 { 512 } else { 256 };
                products[i] = cook_texture(source, route.target, edge)?;
                wire[i] = (route.measure)(&products[i])?;
            }
            if wire.iter().copied().fold(0u64, u64::saturating_add) <= cap {
                AssetCostBreakdown::from_headers(products.iter().map(Vec::as_slice))?
                    .check(route.preset)?;
                return Ok(products);
            }
        }
        Err(DiagCode::ASSET_COLD_BUDGET)
    }
}
