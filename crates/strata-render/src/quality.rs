//! Quality presets and renderer feature-negotiation options.

use crate::RenderScaleConfig;
use wgpu::{Features, TextureFormat, TextureFormatFeatureFlags as Flags};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum QualityPreset {
    High,
    #[default]
    Smooth,
}

impl QualityPreset {
    pub fn scale_config(self) -> RenderScaleConfig {
        match self {
            Self::High => RenderScaleConfig {
                max_internal_width: 2560,
                max_internal_height: 1440,
                scale_factor: 1.0,
                msaa_samples: 4,
                planar_reflections: true,
                temporal_aa: false,
            },
            Self::Smooth => RenderScaleConfig {
                max_internal_width: 1600,
                max_internal_height: 900,
                scale_factor: 1.0,
                msaa_samples: 1,
                planar_reflections: false,
                temporal_aa: true,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RendererOptions {
    pub preset: QualityPreset,
    pub force_empty_features: bool,
}

pub fn negotiate_required_features(adapter_features: Features, opts: RendererOptions) -> Features {
    if opts.force_empty_features {
        return Features::empty();
    }
    let compression = if adapter_features.contains(Features::TEXTURE_COMPRESSION_BC) {
        Features::TEXTURE_COMPRESSION_BC
    } else {
        Features::TEXTURE_COMPRESSION_ASTC
    };
    adapter_features
        & (Features::RG11B10UFLOAT_RENDERABLE | Features::TIMESTAMP_QUERY | compression)
}

/// Returns the surface base, additional allowed views and pipeline target, respectively.
pub fn select_srgb_surface_format(
    formats: &[TextureFormat],
) -> Option<(TextureFormat, Vec<TextureFormat>, TextureFormat)> {
    let &base = formats.iter().find(|f| f.is_srgb()).or(formats.first())?;
    match base {
        TextureFormat::Bgra8Unorm | TextureFormat::Rgba8Unorm => {
            let view = base.add_srgb_suffix();
            Some((base, vec![view], view))
        }
        _ => Some((base, Vec::new(), base)),
    }
}

pub fn resolve_sample_count(adapter: &wgpu::Adapter, requested: u32) -> u32 {
    resolve_sample_count_with(requested, |format| {
        adapter.get_texture_format_features(format).flags
    })
}

fn resolve_sample_count_with(requested: u32, flags: impl Fn(TextureFormat) -> Flags) -> u32 {
    use crate::shading::{AUX, DEPTH, HDR};
    if requested <= 1 {
        return 1;
    }
    let color = Flags::MULTISAMPLE_X4 | Flags::MULTISAMPLE_RESOLVE;
    if flags(HDR).contains(color)
        && flags(AUX).contains(color)
        && flags(DEPTH).contains(Flags::MULTISAMPLE_X4)
    {
        4
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shading::{AUX, DEPTH, HDR};

    #[test]
    fn only_color_requires_resolve_and_single_sampling_skips_queries() {
        let x4 = Flags::MULTISAMPLE_X4;
        let resolve = Flags::MULTISAMPLE_RESOLVE;
        let flags = |f| if f == DEPTH { x4 } else { x4 | resolve };
        assert_eq!(resolve_sample_count_with(4, flags), 4);
        for (format, missing) in [
            (HDR, x4),
            (AUX, x4),
            (DEPTH, x4),
            (HDR, resolve),
            (AUX, resolve),
        ] {
            assert_eq!(
                resolve_sample_count_with(4, |f| {
                    if f == format {
                        flags(f) - missing
                    } else {
                        flags(f)
                    }
                }),
                1
            );
        }
        for requested in [0, 1] {
            assert_eq!(
                resolve_sample_count_with(requested, |_| panic!("unexpected query")),
                1
            );
        }
    }
}
