use alloc::string::String;
use serde::{Deserialize, Serialize};
use crate::{ControlVariant, SurfaceRole, UiColorRgba};

pub const DEFAULT_HOLD_CONFIRM_MS: u32 = 450;
pub const BASE_DARK_THEME_JSON: &str = include_str!("../themes/strata_base_dark.theme.json");
pub const BASE_LIGHT_THEME_JSON: &str = include_str!("../themes/strata_base_light.theme.json");

fn default_hold_ms() -> u32 {
    DEFAULT_HOLD_CONFIRM_MS
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MotionTokens {
    pub feedback_ms: u32,
    pub enter_ms: u32,
    pub exit_ms: u32,
    pub camera_focus_ms: u32,
    pub press_scale: f32,
    pub enter_scale: f32,
}

impl Default for MotionTokens {
    fn default() -> Self {
        Self {
            feedback_ms: 120,
            enter_ms: 180,
            exit_ms: 120,
            camera_focus_ms: 260,
            press_scale: 0.97,
            enter_scale: 0.96,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceTokens {
    pub canvas: [f32; 4],
    pub panel: [f32; 4],
    pub elevated: [f32; 4],
    pub modal: [f32; 4],
    pub scrim: [f32; 4],
    pub inset: [f32; 4],
    pub accent: [f32; 4],
}

impl Default for SurfaceTokens {
    fn default() -> Self {
        Self {
            canvas: [0.0471, 0.0588, 0.0784, 1.0],
            panel: [0.0706, 0.0902, 0.1255, 1.0],
            elevated: [0.0941, 0.1255, 0.1725, 0.96],
            modal: [0.0824, 0.1098, 0.1529, 1.0],
            scrim: [0.0235, 0.0314, 0.0471, 0.72],
            inset: [0.0353, 0.0471, 0.0667, 1.0],
            accent: [0.2196, 0.7412, 0.9725, 1.0],
        }
    }
}

impl SurfaceTokens {
    pub fn color_for(&self, role: SurfaceRole) -> UiColorRgba {
        UiColorRgba(match role {
            SurfaceRole::Canvas => self.canvas,
            SurfaceRole::Panel => self.panel,
            SurfaceRole::Elevated => self.elevated,
            SurfaceRole::Modal => self.modal,
            SurfaceRole::Scrim => self.scrim,
            SurfaceRole::Inset => self.inset,
            SurfaceRole::Accent => self.accent,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct InkTokens {
    pub primary_body: [f32; 4],
    pub readback: [f32; 4],
    pub muted: [f32; 4],
    pub on_accent: [f32; 4],
    pub danger: [f32; 4],
    pub warning: [f32; 4],
    pub success: [f32; 4],
}

impl Default for InkTokens {
    fn default() -> Self {
        Self {
            primary_body: [0.949, 0.9608, 0.9804, 1.0],
            readback: [0.7843, 0.8314, 0.902, 1.0],
            muted: [0.6039, 0.6627, 0.749, 1.0],
            on_accent: [0.0275, 0.0667, 0.102, 1.0],
            danger: [1.0, 0.4784, 0.4784, 1.0],
            warning: [0.9608, 0.7255, 0.2588, 1.0],
            success: [0.2902, 0.8706, 0.502, 1.0],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BorderTokens {
    pub subtle: [f32; 4],
    pub active: [f32; 4],
    pub focus_ring: [f32; 4],
    pub invalid: [f32; 4],
    pub success: [f32; 4],
    pub width_px: f32,
}

impl Default for BorderTokens {
    fn default() -> Self {
        Self {
            subtle: [0.1529, 0.2, 0.2706, 1.0],
            active: [0.3922, 0.7098, 0.9647, 1.0],
            focus_ring: [0.4902, 0.8275, 0.9882, 1.0],
            invalid: [0.9725, 0.4431, 0.4431, 1.0],
            success: [0.2902, 0.8706, 0.502, 1.0],
            width_px: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControlStyleTokens {
    pub fill: [f32; 4],
    pub ink: [f32; 4],
    pub border: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControlTokens {
    pub primary: ControlStyleTokens,
    pub secondary: ControlStyleTokens,
    pub ghost: ControlStyleTokens,
    pub danger: ControlStyleTokens,
    pub telemetry: ControlStyleTokens,
}

impl Default for ControlTokens {
    fn default() -> Self {
        Self {
            primary: ControlStyleTokens {
                fill: [0.2196, 0.7412, 0.9725, 1.0],
                ink: [0.0275, 0.0667, 0.102, 1.0],
                border: [0.4902, 0.8275, 0.9882, 1.0],
            },
            secondary: ControlStyleTokens {
                fill: [0.1137, 0.1529, 0.2118, 1.0],
                ink: [0.9176, 0.9412, 0.9725, 1.0],
                border: [0.3569, 0.4549, 0.5882, 1.0],
            },
            ghost: ControlStyleTokens {
                fill: [0.0, 0.0, 0.0, 0.0],
                ink: [0.8863, 0.9176, 0.9608, 1.0],
                border: [0.2941, 0.3843, 0.502, 1.0],
            },
            danger: ControlStyleTokens {
                fill: [0.6235, 0.1137, 0.1569, 1.0],
                ink: [1.0, 0.949, 0.9529, 1.0],
                border: [0.9725, 0.4431, 0.4431, 1.0],
            },
            telemetry: ControlStyleTokens {
                fill: [0.0549, 0.0824, 0.1255, 1.0],
                ink: [0.4902, 0.8275, 0.9882, 1.0],
                border: [0.2314, 0.5098, 0.651, 1.0],
            },
        }
    }
}

impl ControlTokens {
    pub fn style_for(&self, variant: ControlVariant) -> ControlStyleTokens {
        match variant {
            ControlVariant::Primary => self.primary,
            ControlVariant::Secondary => self.secondary,
            ControlVariant::Ghost => self.ghost,
            ControlVariant::Danger => self.danger,
            ControlVariant::Telemetry => self.telemetry,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpacingTokens {
    pub xs: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
    pub hit_min_px: f32,
    pub hit_target_px: f32,
}

impl Default for SpacingTokens {
    fn default() -> Self {
        Self {
            xs: 4.0,
            sm: 8.0,
            md: 12.0,
            lg: 16.0,
            xl: 24.0,
            hit_min_px: 36.0,
            hit_target_px: 44.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RadiusTokens {
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub pill: f32,
}

impl Default for RadiusTokens {
    fn default() -> Self {
        Self {
            sm: 4.0,
            md: 8.0,
            lg: 12.0,
            pill: 999.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypographyTokens {
    pub body_px: f32,
    pub telemetry_px: f32,
    pub label_px: f32,
    pub tabular_nums: bool,
}

impl Default for TypographyTokens {
    fn default() -> Self {
        Self {
            body_px: 14.0,
            telemetry_px: 13.0,
            label_px: 12.0,
            tabular_nums: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiThemeTokens {
    pub name: String,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default)]
    pub motion: MotionTokens,
    #[serde(default = "default_hold_ms")]
    pub hold_confirm_ms: u32,
    #[serde(default)]
    pub surfaces: SurfaceTokens,
    #[serde(default)]
    pub ink: InkTokens,
    #[serde(default)]
    pub borders: BorderTokens,
    #[serde(default)]
    pub controls: ControlTokens,
    #[serde(default)]
    pub spacing: SpacingTokens,
    #[serde(default)]
    pub radii: RadiusTokens,
    #[serde(default)]
    pub typography: TypographyTokens,
}

impl Default for UiThemeTokens {
    fn default() -> Self {
        Self {
            name: String::from("strata_base_dark"),
            reduced_motion: false,
            motion: MotionTokens::default(),
            hold_confirm_ms: DEFAULT_HOLD_CONFIRM_MS,
            surfaces: SurfaceTokens::default(),
            ink: InkTokens::default(),
            borders: BorderTokens::default(),
            controls: ControlTokens::default(),
            spacing: SpacingTokens::default(),
            radii: RadiusTokens::default(),
            typography: TypographyTokens::default(),
        }
    }
}

impl UiThemeTokens {
    pub fn from_json_str(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }

    pub fn base_dark() -> Self {
        Self::from_json_str(BASE_DARK_THEME_JSON).expect("valid embedded strata_base_dark theme")
    }

    pub fn base_light() -> Self {
        Self::from_json_str(BASE_LIGHT_THEME_JSON).expect("valid embedded strata_base_light theme")
    }

    pub fn with_reduced_motion(mut self, reduced: bool) -> Self {
        self.reduced_motion = reduced;
        if reduced {
            self.motion.feedback_ms = 0;
            self.motion.enter_ms = 0;
            self.motion.exit_ms = 0;
            self.motion.camera_focus_ms = 0;
            self.motion.press_scale = 1.0;
            self.motion.enter_scale = 1.0;
        }
        self
    }

    pub fn surface_color(&self, role: SurfaceRole) -> UiColorRgba {
        self.surfaces.color_for(role)
    }

    pub fn control_style(&self, variant: ControlVariant) -> ControlStyleTokens {
        self.controls.style_for(variant)
    }
}
