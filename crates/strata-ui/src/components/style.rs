use serde::{Deserialize, Serialize};
use strata_core::math::abs_f32;

use crate::hit::MIN_HIT_SLOP_PX;
use crate::tokens::UiThemeTokens;
use crate::{ControlVariant, StateAttr, SurfaceRole, UiDrawCmd, UiDrawList, UiRect, UiStateMask};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComponentPalette {
    pub canvas_bg: [f32; 4],
    pub panel_bg: [f32; 4],
    pub elevated_bg: [f32; 4],
    pub modal_bg: [f32; 4],
    pub scrim_bg: [f32; 4],
    pub inset_bg: [f32; 4],
    pub accent_bg: [f32; 4],
    pub primary_fill: [f32; 4],
    pub primary_ink: [f32; 4],
    pub secondary_fill: [f32; 4],
    pub secondary_ink: [f32; 4],
    pub ghost_fill: [f32; 4],
    pub danger_fill: [f32; 4],
    pub danger_ink: [f32; 4],
    pub telemetry_fill: [f32; 4],
    pub telemetry_ink: [f32; 4],
    pub ink_primary: [f32; 4],
    pub ink_muted: [f32; 4],
    pub border_subtle: [f32; 4],
    pub border_strong: [f32; 4],
    pub focus_ring: [f32; 4],
    pub hover_tint: [f32; 4],
    pub pressed_tint: [f32; 4],
    pub selected_accent: [f32; 4],
    pub disabled_fill: [f32; 4],
    pub disabled_ink: [f32; 4],
    pub success_accent: [f32; 4],
    pub warning_accent: [f32; 4],
    pub error_accent: [f32; 4],
    pub track_fill: [f32; 4],
}

impl ComponentPalette {
    pub const fn dark() -> Self {
        Self {
            canvas_bg: [0.06, 0.08, 0.10, 1.0],
            panel_bg: [0.10, 0.12, 0.15, 0.96],
            elevated_bg: [0.14, 0.17, 0.21, 0.98],
            modal_bg: [0.12, 0.15, 0.19, 0.99],
            scrim_bg: [0.02, 0.03, 0.05, 0.68],
            inset_bg: [0.07, 0.09, 0.12, 0.96],
            accent_bg: [0.14, 0.34, 0.48, 0.96],
            primary_fill: [0.16, 0.44, 0.64, 1.0],
            primary_ink: [0.97, 0.98, 0.99, 1.0],
            secondary_fill: [0.16, 0.20, 0.25, 1.0],
            secondary_ink: [0.92, 0.95, 0.98, 1.0],
            ghost_fill: [0.0, 0.0, 0.0, 0.0],
            danger_fill: [0.68, 0.18, 0.18, 1.0],
            danger_ink: [0.98, 0.96, 0.96, 1.0],
            telemetry_fill: [0.09, 0.13, 0.16, 0.96],
            telemetry_ink: [0.84, 0.94, 0.98, 1.0],
            ink_primary: [0.94, 0.96, 0.98, 1.0],
            ink_muted: [0.64, 0.70, 0.77, 1.0],
            border_subtle: [0.24, 0.29, 0.35, 0.95],
            border_strong: [0.42, 0.52, 0.62, 1.0],
            focus_ring: [0.42, 0.84, 0.98, 1.0],
            hover_tint: [1.0, 1.0, 1.0, 0.08],
            pressed_tint: [0.0, 0.0, 0.0, 0.14],
            selected_accent: [0.28, 0.74, 0.94, 1.0],
            disabled_fill: [0.12, 0.14, 0.17, 0.72],
            disabled_ink: [0.44, 0.48, 0.54, 0.85],
            success_accent: [0.24, 0.78, 0.48, 1.0],
            warning_accent: [0.94, 0.68, 0.22, 1.0],
            error_accent: [0.96, 0.40, 0.38, 1.0],
            track_fill: [0.18, 0.22, 0.28, 0.95],
        }
    }

    pub const fn light() -> Self {
        Self {
            canvas_bg: [0.94, 0.95, 0.97, 1.0],
            panel_bg: [0.98, 0.98, 0.99, 0.98],
            elevated_bg: [1.0, 1.0, 1.0, 0.99],
            modal_bg: [0.99, 0.99, 1.0, 1.0],
            scrim_bg: [0.08, 0.10, 0.14, 0.48],
            inset_bg: [0.91, 0.93, 0.95, 0.98],
            accent_bg: [0.84, 0.92, 0.98, 0.98],
            primary_fill: [0.10, 0.40, 0.62, 1.0],
            primary_ink: [0.99, 0.99, 1.0, 1.0],
            secondary_fill: [0.88, 0.91, 0.94, 1.0],
            secondary_ink: [0.10, 0.13, 0.18, 1.0],
            ghost_fill: [0.0, 0.0, 0.0, 0.0],
            danger_fill: [0.74, 0.16, 0.16, 1.0],
            danger_ink: [0.99, 0.98, 0.98, 1.0],
            telemetry_fill: [0.92, 0.95, 0.97, 0.98],
            telemetry_ink: [0.09, 0.15, 0.20, 1.0],
            ink_primary: [0.10, 0.12, 0.16, 1.0],
            ink_muted: [0.30, 0.35, 0.41, 1.0],
            border_subtle: [0.74, 0.79, 0.84, 1.0],
            border_strong: [0.46, 0.54, 0.62, 1.0],
            focus_ring: [0.08, 0.46, 0.78, 1.0],
            hover_tint: [0.0, 0.0, 0.0, 0.05],
            pressed_tint: [0.0, 0.0, 0.0, 0.11],
            selected_accent: [0.07, 0.40, 0.64, 1.0],
            disabled_fill: [0.86, 0.88, 0.91, 0.78],
            disabled_ink: [0.52, 0.56, 0.62, 0.90],
            success_accent: [0.07, 0.44, 0.24, 1.0],
            warning_accent: [0.58, 0.34, 0.02, 1.0],
            error_accent: [0.78, 0.16, 0.16, 1.0],
            track_fill: [0.80, 0.84, 0.88, 1.0],
        }
    }
}

impl Default for ComponentPalette {
    fn default() -> Self {
        Self::dark()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComponentStyle {
    pub palette: ComponentPalette,
    pub radius_sm: f32,
    pub radius_md: f32,
    pub radius_lg: f32,
    pub border_px: f32,
    pub focus_ring_px: f32,
    pub focus_offset_px: f32,
    pub text_sm_px: f32,
    pub text_md_px: f32,
    pub text_lg_px: f32,
    pub hit_slop_min_px: f32,
}

impl ComponentStyle {
    pub const fn dark() -> Self {
        Self {
            palette: ComponentPalette::dark(),
            radius_sm: 4.0,
            radius_md: 6.0,
            radius_lg: 10.0,
            border_px: 1.0,
            focus_ring_px: 2.0,
            focus_offset_px: 2.0,
            text_sm_px: 11.0,
            text_md_px: 13.0,
            text_lg_px: 15.0,
            hit_slop_min_px: MIN_HIT_SLOP_PX,
        }
    }

    pub const fn light() -> Self {
        Self {
            palette: ComponentPalette::light(),
            radius_sm: 4.0,
            radius_md: 6.0,
            radius_lg: 10.0,
            border_px: 1.0,
            focus_ring_px: 2.0,
            focus_offset_px: 2.0,
            text_sm_px: 11.0,
            text_md_px: 13.0,
            text_lg_px: 15.0,
            hit_slop_min_px: MIN_HIT_SLOP_PX,
        }
    }
}

impl Default for ComponentStyle {
    fn default() -> Self {
        Self::dark()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedStyleColors {
    pub fill: [f32; 4],
    pub border: [f32; 4],
    pub ink: [f32; 4],
    pub border_px: f32,
}

pub fn blend_rgba(base: [f32; 4], overlay: [f32; 4]) -> [f32; 4] {
    let a = overlay[3].clamp(0.0, 1.0);
    let inv = 1.0 - a;
    [
        base[0] * inv + overlay[0] * a,
        base[1] * inv + overlay[1] * a,
        base[2] * inv + overlay[2] * a,
        (base[3] + a * (1.0 - base[3])).clamp(0.0, 1.0),
    ]
}

pub fn with_alpha(rgba: [f32; 4], alpha: f32) -> [f32; 4] {
    [rgba[0], rgba[1], rgba[2], (rgba[3] * alpha).clamp(0.0, 1.0)]
}

pub fn resolve_surface_colors(attr: StateAttr, style: &ComponentStyle) -> ResolvedStyleColors {
    let p = &style.palette;
    let role_fill = match attr.role {
        SurfaceRole::Canvas => p.canvas_bg,
        SurfaceRole::Panel => p.panel_bg,
        SurfaceRole::Elevated => p.elevated_bg,
        SurfaceRole::Modal => p.modal_bg,
        SurfaceRole::Scrim => p.scrim_bg,
        SurfaceRole::Inset => p.inset_bg,
        SurfaceRole::Accent => p.accent_bg,
    };

    let (mut fill, mut ink, mut border) = match attr.variant {
        ControlVariant::Primary => (p.primary_fill, p.primary_ink, p.border_strong),
        ControlVariant::Secondary => (p.secondary_fill, p.secondary_ink, p.border_subtle),
        ControlVariant::Ghost => (p.ghost_fill, p.ink_primary, [0.0, 0.0, 0.0, 0.0]),
        ControlVariant::Danger => (p.danger_fill, p.danger_ink, p.error_accent),
        ControlVariant::Telemetry => (p.telemetry_fill, p.telemetry_ink, p.border_subtle),
    };

    if matches!(
        attr.role,
        SurfaceRole::Canvas
            | SurfaceRole::Panel
            | SurfaceRole::Elevated
            | SurfaceRole::Modal
            | SurfaceRole::Scrim
            | SurfaceRole::Inset
    ) && matches!(attr.variant, ControlVariant::Secondary | ControlVariant::Telemetry)
    {
        fill = role_fill;
    }

    let mut border_px = if border[3] > 0.0 {
        style.border_px
    } else {
        0.0
    };

    let s = attr.states;
    if s.contains(UiStateMask::DISABLED) {
        fill = p.disabled_fill;
        ink = p.disabled_ink;
        border = p.border_subtle;
        return ResolvedStyleColors {
            fill,
            border,
            ink,
            border_px: style.border_px,
        };
    }

    if s.contains(UiStateMask::HOVERED) {
        fill = blend_rgba(fill, p.hover_tint);
        if border[3] <= 0.0 {
            border = p.border_subtle;
            border_px = style.border_px;
        }
    }
    if s.contains(UiStateMask::PRESSED) {
        fill = blend_rgba(fill, p.pressed_tint);
    }
    if s.contains(UiStateMask::SELECTED) || s.contains(UiStateMask::EXPANDED) {
        border = p.selected_accent;
        border_px = style.border_px.max(1.5);
    }
    if s.contains(UiStateMask::SUCCESS) {
        border = p.success_accent;
        border_px = style.border_px.max(1.5);
    }
    if s.contains(UiStateMask::INVALID) {
        border = p.error_accent;
        border_px = style.border_px.max(1.5);
    }

    ResolvedStyleColors {
        fill,
        border,
        ink,
        border_px,
    }
}

pub fn scale_rect_around_center(rect: UiRect, scale: f32) -> UiRect {
    let s = if scale.is_finite() {
        scale.clamp(0.5, 1.5)
    } else {
        1.0
    };
    if abs_f32(s - 1.0) <= 1e-6 {
        return rect;
    }
    let nw = rect.w * s;
    let nh = rect.h * s;
    UiRect::new(
        rect.x + 0.5 * (rect.w - nw),
        rect.y + 0.5 * (rect.h - nh),
        nw,
        nh,
    )
}

pub fn press_scaled_rect(rect: UiRect, states: UiStateMask, tokens: &UiThemeTokens) -> UiRect {
    if tokens.reduced_motion || !states.contains(UiStateMask::PRESSED) {
        return rect;
    }
    scale_rect_around_center(rect, tokens.motion.press_scale)
}

pub fn enter_scaled_rect(rect: UiRect, progress: f32, tokens: &UiThemeTokens) -> UiRect {
    if tokens.reduced_motion {
        return rect;
    }
    let t = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let start_scale = if tokens.motion.enter_scale.is_finite() {
        tokens.motion.enter_scale.clamp(0.75, 1.0)
    } else {
        1.0
    };
    let scale = start_scale + (1.0 - start_scale) * t;
    scale_rect_around_center(rect, scale)
}

pub fn push_focus_ring(
    rect: UiRect,
    radius_px: f32,
    states: UiStateMask,
    style: &ComponentStyle,
    clip: Option<UiRect>,
    out: &mut UiDrawList,
) {
    if !states.contains(UiStateMask::FOCUS_VISIBLE) || states.contains(UiStateMask::DISABLED) {
        return;
    }
    let off = style.focus_offset_px.max(0.0);
    out.commands.push(UiDrawCmd::Quad {
        rect: UiRect::new(
            rect.x - off,
            rect.y - off,
            rect.w + 2.0 * off,
            rect.h + 2.0 * off,
        ),
        radius_px: radius_px + off,
        fill_rgba: [0.0, 0.0, 0.0, 0.0],
        border_rgba: style.palette.focus_ring,
        border_px: style.focus_ring_px,
        clip,
    });
}
