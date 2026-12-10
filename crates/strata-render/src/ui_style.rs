/// GPU surface shading style applied when compositing 2D `UiOverlayQuad` and 3D `DisplayQuad`
/// textures in `ui_compose.wgsl`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiSurfaceStyle {
    /// Exact premultiplied-alpha passthrough without surface effects.
    #[default]
    Standard = 0,
    /// Physical CRT phosphor monitor with horizontal scanlines, phosphor bloom,
    /// subtle barrel vignette, and curved glass specular sheen.
    CrtPhosphor = 1,
    /// Translucent frosted holographic glass panel with Fresnel edge glow,
    /// fine micro-scanlines, and luminous text/vector bloom.
    HolographicGlass = 2,
    /// Brushed armored metallic surface with subtle diagonal sheen and edge crispness.
    MetallicBezel = 3,
    /// Flat recessed matte industrial LCD/LED matrix display with subtle dot-matrix pitch,
    /// inner bezel shadow, tight LED halation, and anti-glare diffuse sheen (zero barrel warp).
    FlatLcd = 4,
    /// Soft Gaussian-blurred additive light projection (`alpha = 0` premultiplied additive)
    /// for backlit indicator lamps, switch halos, bezel bounce light, and interior flash spill.
    LightBloom = 5,
}

impl UiSurfaceStyle {
    /// Default shader tuning parameters for this surface style.
    pub const fn default_params(self) -> UiSurfaceParams {
        match self {
            Self::Standard => UiSurfaceParams {
                style: Self::Standard,
                intensity: 0.0,
                curvature: 0.0,
                glow: 0.0,
            },
            Self::CrtPhosphor => UiSurfaceParams {
                style: Self::CrtPhosphor,
                intensity: 0.85,
                curvature: 0.65,
                glow: 1.0,
            },
            Self::HolographicGlass => UiSurfaceParams {
                style: Self::HolographicGlass,
                intensity: 0.92,
                curvature: 1.0,
                glow: 1.0,
            },
            Self::MetallicBezel => UiSurfaceParams {
                style: Self::MetallicBezel,
                intensity: 0.75,
                curvature: 0.0,
                glow: 0.85,
            },
            Self::FlatLcd => UiSurfaceParams {
                style: Self::FlatLcd,
                intensity: 0.72,
                curvature: 0.55,
                glow: 0.88,
            },
            Self::LightBloom => UiSurfaceParams {
                style: Self::LightBloom,
                intensity: 1.0,
                curvature: 1.0,
                glow: 1.15,
            },
        }
    }
}

/// Fine-grained parameter block for [`UiSurfaceStyle`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiSurfaceParams {
    pub style: UiSurfaceStyle,
    /// Primary effect intensity (scanlines / glass opacity / sharpening).
    pub intensity: f32,
    /// Barrel curvature (CRT) or Fresnel rim strength (HolographicGlass).
    pub curvature: f32,
    /// Phosphor bloom / rim glow / metallic sheen boost.
    pub glow: f32,
}

impl Default for UiSurfaceParams {
    fn default() -> Self {
        UiSurfaceStyle::Standard.default_params()
    }
}

impl From<UiSurfaceStyle> for UiSurfaceParams {
    fn from(style: UiSurfaceStyle) -> Self {
        style.default_params()
    }
}

impl UiSurfaceParams {
    pub(crate) fn to_uniform_vec4(self) -> [f32; 4] {
        [
            self.style as u32 as f32,
            self.intensity.clamp(0.0, 2.0),
            self.curvature.clamp(0.0, 2.0),
            self.glow.clamp(0.0, 2.0),
        ]
    }
}
