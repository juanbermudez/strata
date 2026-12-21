//! Quality presets and renderer feature-negotiation options (`[SPEC-ORG-34]`).

use crate::RenderScaleConfig;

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
            },
            Self::Smooth => RenderScaleConfig {
                max_internal_width: 1600,
                max_internal_height: 900,
                scale_factor: 1.0,
                msaa_samples: 1,
                planar_reflections: false,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RendererOptions {
    pub preset: QualityPreset,
    pub force_empty_features: bool,
}
