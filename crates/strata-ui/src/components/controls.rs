use alloc::string::String;
use alloc::vec::Vec;
use core::f32::consts::{FRAC_PI_2, TAU};

use crate::behavior::{
    ButtonBehavior, HoldButtonBehavior, SlotTileBehavior, SubpartNodeBehavior,
};
use crate::components::style::{
    ComponentStyle, blend_rgba, press_scaled_rect, push_focus_ring, resolve_surface_colors,
    with_alpha,
};
use crate::hit::{expand_hit_rect, resolve_hit_rects};
use crate::tokens::UiThemeTokens;
use crate::{
    ControlVariant, ResolvedUiNode, StateAttr, SurfaceRole, UiDrawCmd, UiDrawList, UiRect,
    UiStateMask,
};

#[derive(Clone, Copy, Debug)]
pub struct ButtonProps<'a> {
    pub label: &'a str,
    pub variant: ControlVariant,
    pub clip: Option<UiRect>,
}

impl<'a> ButtonProps<'a> {
    pub const fn new(label: &'a str, variant: ControlVariant) -> Self {
        Self {
            label,
            variant,
            clip: None,
        }
    }
}

pub fn push_button(
    rect: UiRect,
    behavior: &ButtonBehavior,
    props: &ButtonProps<'_>,
    tokens: &UiThemeTokens,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) {
    let states = behavior.state_mask();
    let attr = StateAttr {
        role: SurfaceRole::Panel,
        variant: props.variant,
        states,
        layer: behavior.layer,
    };
    let colors = resolve_surface_colors(attr, style);
    let draw_rect = press_scaled_rect(rect, states, tokens);

    out.commands.push(UiDrawCmd::Quad {
        rect: draw_rect,
        radius_px: style.radius_md,
        fill_rgba: colors.fill,
        border_rgba: colors.border,
        border_px: colors.border_px,
        clip: props.clip,
    });

    if !props.label.is_empty() {
        let pad_x = 10.0_f32.min(0.2 * draw_rect.w);
        let baseline_y = draw_rect.y + 0.5 * (draw_rect.h - style.text_md_px).max(0.0);
        out.commands.push(UiDrawCmd::TextRun {
            origin: [draw_rect.x + pad_x, baseline_y],
            size_px: style.text_md_px,
            tabular_nums: false,
            rgba: colors.ink,
            text: String::from(props.label),
            clip: props.clip.or(Some(draw_rect)),
        });
    }

    push_focus_ring(draw_rect, style.radius_md, states, style, props.clip, out);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HoldIndicatorMode {
    Radial,
    Bar,
    #[default]
    Both,
}

#[derive(Clone, Copy, Debug)]
pub struct HoldButtonProps<'a> {
    pub label: &'a str,
    pub variant: ControlVariant,
    pub indicator: HoldIndicatorMode,
    pub clip: Option<UiRect>,
}

impl<'a> HoldButtonProps<'a> {
    pub const fn new(label: &'a str, variant: ControlVariant) -> Self {
        Self {
            label,
            variant,
            indicator: HoldIndicatorMode::Both,
            clip: None,
        }
    }
}

pub fn push_hold_button(
    rect: UiRect,
    behavior: &HoldButtonBehavior,
    props: &HoldButtonProps<'_>,
    tokens: &UiThemeTokens,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) {
    let states = behavior.state_mask();
    let attr = StateAttr {
        role: SurfaceRole::Panel,
        variant: props.variant,
        states,
        layer: behavior.button.layer,
    };
    let colors = resolve_surface_colors(attr, style);
    let draw_rect = press_scaled_rect(rect, states, tokens);
    let progress = behavior.progress().clamp(0.0, 1.0);

    out.commands.push(UiDrawCmd::Quad {
        rect: draw_rect,
        radius_px: style.radius_md,
        fill_rgba: colors.fill,
        border_rgba: colors.border,
        border_px: colors.border_px,
        clip: props.clip,
    });

    let progress_rgba = match props.variant {
        ControlVariant::Danger => style.palette.warning_accent,
        _ => style.palette.selected_accent,
    };

    let has_radial = matches!(
        props.indicator,
        HoldIndicatorMode::Radial | HoldIndicatorMode::Both
    );
    let has_bar = matches!(
        props.indicator,
        HoldIndicatorMode::Bar | HoldIndicatorMode::Both
    );

    let mut label_left = draw_rect.x + 10.0_f32.min(0.2 * draw_rect.w);

    if has_radial {
        let radius = (draw_rect.h * 0.28).clamp(4.0, 12.0);
        let center = [draw_rect.x + radius + 8.0, draw_rect.y + 0.5 * draw_rect.h];
        out.commands.push(UiDrawCmd::Ring {
            center,
            radius_px: radius,
            width_px: 2.0,
            rgba: style.palette.track_fill,
            clip: props.clip.or(Some(draw_rect)),
        });
        if progress > 0.0 {
            out.commands.push(UiDrawCmd::Arc {
                center,
                radius_px: radius,
                width_px: 2.5,
                start_rad: -FRAC_PI_2,
                sweep_rad: progress * TAU,
                round_cap: true,
                rgba: progress_rgba,
                clip: props.clip.or(Some(draw_rect)),
            });
        }
        label_left = center[0] + radius + 8.0;
    }

    if has_bar {
        let bar_h = 3.0_f32.min(draw_rect.h * 0.25);
        let bar_rect = UiRect::new(
            draw_rect.x + 2.0,
            draw_rect.bottom() - bar_h - 1.0,
            (draw_rect.w - 4.0).max(0.0),
            bar_h,
        );
        out.commands.push(UiDrawCmd::Bar {
            rect: bar_rect,
            radius_px: bar_h * 0.5,
            progress,
            track_rgba: style.palette.track_fill,
            fill_rgba: progress_rgba,
            clip: props.clip.or(Some(draw_rect)),
        });
    }

    if !props.label.is_empty() {
        let baseline_y = draw_rect.y + 0.5 * (draw_rect.h - style.text_md_px).max(0.0);
        out.commands.push(UiDrawCmd::TextRun {
            origin: [label_left, baseline_y],
            size_px: style.text_md_px,
            tabular_nums: false,
            rgba: colors.ink,
            text: String::from(props.label),
            clip: props.clip.or(Some(draw_rect)),
        });
    }

    push_focus_ring(draw_rect, style.radius_md, states, style, props.clip, out);
}

#[derive(Clone, Copy, Debug)]
pub struct SlotTileProps<'a> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub badge: Option<&'a str>,
    pub variant: ControlVariant,
    pub snap_highlighted: bool,
    pub clip: Option<UiRect>,
}

impl<'a> SlotTileProps<'a> {
    pub const fn new(title: &'a str) -> Self {
        Self {
            title,
            subtitle: None,
            badge: None,
            variant: ControlVariant::Secondary,
            snap_highlighted: false,
            clip: None,
        }
    }
}

pub fn resolve_slot_tile_node(
    visual_rect: UiRect,
    behavior: &SlotTileBehavior,
    min_hit_px: f32,
) -> ResolvedUiNode {
    ResolvedUiNode {
        id: behavior.id,
        visual_rect,
        hit_rect: expand_hit_rect(visual_rect, min_hit_px),
        layer: behavior.layer,
        modal: false,
        has_close_escape: false,
        state: behavior.state_mask(),
    }
}

pub fn resolve_slot_tile_group(
    visual_rects: &[UiRect],
    behaviors: &[SlotTileBehavior],
    min_hit_px: f32,
) -> Vec<ResolvedUiNode> {
    let count = visual_rects.len().min(behaviors.len());
    let layers: Vec<i32> = behaviors[..count].iter().map(|b| b.layer).collect();
    let hits = resolve_hit_rects(&visual_rects[..count], &layers, min_hit_px);
    let mut nodes = Vec::with_capacity(count);
    for i in 0..count {
        nodes.push(ResolvedUiNode {
            id: behaviors[i].id,
            visual_rect: visual_rects[i],
            hit_rect: hits[i],
            layer: behaviors[i].layer,
            modal: false,
            has_close_escape: false,
            state: behaviors[i].state_mask(),
        });
    }
    nodes
}

pub fn push_slot_tile(
    rect: UiRect,
    behavior: &SlotTileBehavior,
    props: &SlotTileProps<'_>,
    tokens: &UiThemeTokens,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) {
    let states = behavior.state_mask();
    let attr = StateAttr {
        role: SurfaceRole::Panel,
        variant: props.variant,
        states,
        layer: behavior.layer,
    };
    let mut colors = resolve_surface_colors(attr, style);
    let draw_rect = press_scaled_rect(rect, states, tokens);

    if behavior.dragging {
        colors.fill = blend_rgba(colors.fill, with_alpha(style.palette.selected_accent, 0.22));
        colors.border = style.palette.selected_accent;
        colors.border_px = 2.0;
    } else if props.snap_highlighted {
        colors.fill = blend_rgba(colors.fill, with_alpha(style.palette.success_accent, 0.20));
        colors.border = style.palette.success_accent;
        colors.border_px = 2.0;
    }

    out.commands.push(UiDrawCmd::Quad {
        rect: draw_rect,
        radius_px: style.radius_md,
        fill_rgba: colors.fill,
        border_rgba: colors.border,
        border_px: colors.border_px,
        clip: props.clip,
    });

    if behavior.hovered || behavior.selected || behavior.dragging {
        let bar_rgba = if behavior.dragging {
            style.palette.warning_accent
        } else {
            style.palette.selected_accent
        };
        let accent_bar = UiRect::new(draw_rect.x + 2.0, draw_rect.y + 4.0, 3.0, (draw_rect.h - 8.0).max(0.0));
        out.commands.push(UiDrawCmd::Quad {
            rect: accent_bar,
            radius_px: 1.5,
            fill_rgba: bar_rgba,
            border_rgba: [0.0, 0.0, 0.0, 0.0],
            border_px: 0.0,
            clip: props.clip.or(Some(draw_rect)),
        });
    }

    let text_x = draw_rect.x + 10.0;
    if !props.title.is_empty() {
        out.commands.push(UiDrawCmd::TextRun {
            origin: [text_x, draw_rect.y + 6.0],
            size_px: style.text_md_px,
            tabular_nums: false,
            rgba: colors.ink,
            text: String::from(props.title),
            clip: props.clip.or(Some(draw_rect)),
        });
    }

    if let Some(sub) = props.subtitle {
        if !sub.is_empty() {
            let subtitle_rgba = if matches!(
                props.variant,
                ControlVariant::Primary | ControlVariant::Danger
            ) || states.contains(UiStateMask::DISABLED)
                || behavior.dragging
                || props.snap_highlighted
            {
                colors.ink
            } else {
                style.palette.ink_muted
            };
            out.commands.push(UiDrawCmd::TextRun {
                origin: [text_x, draw_rect.y + 6.0 + style.text_md_px + 3.0],
                size_px: style.text_sm_px,
                tabular_nums: true,
                rgba: subtitle_rgba,
                text: String::from(sub),
                clip: props.clip.or(Some(draw_rect)),
            });
        }
    }

    if let Some(badge) = props.badge {
        if !badge.is_empty() {
            let badge_w =
                (badge.chars().count() as f32 * style.text_sm_px * 0.62 + 10.0).min(draw_rect.w * 0.45);
            let badge_h = style.text_sm_px + 6.0;
            let badge_rect = UiRect::new(
                (draw_rect.right() - badge_w - 6.0).max(draw_rect.x + 4.0),
                draw_rect.y + 5.0,
                badge_w,
                badge_h,
            );
            let badge_ink = if states.contains(UiStateMask::DISABLED) {
                style.palette.disabled_ink
            } else {
                style.palette.ink_primary
            };
            out.commands.push(UiDrawCmd::Quad {
                rect: badge_rect,
                radius_px: style.radius_sm,
                fill_rgba: style.palette.inset_bg,
                border_rgba: style.palette.border_subtle,
                border_px: 1.0,
                clip: props.clip.or(Some(draw_rect)),
            });
            out.commands.push(UiDrawCmd::TextRun {
                origin: [badge_rect.x + 5.0, badge_rect.y + 3.0],
                size_px: style.text_sm_px,
                tabular_nums: true,
                rgba: badge_ink,
                text: String::from(badge),
                clip: Some(badge_rect),
            });
        }
    }

    push_focus_ring(draw_rect, style.radius_md, states, style, props.clip, out);
}

#[derive(Clone, Copy, Debug)]
pub struct SubpartNodeProps<'a> {
    pub label: &'a str,
    pub variant: ControlVariant,
    pub snap_highlighted: bool,
    pub clip: Option<UiRect>,
}

impl<'a> SubpartNodeProps<'a> {
    pub const fn new(label: &'a str) -> Self {
        Self {
            label,
            variant: ControlVariant::Secondary,
            snap_highlighted: false,
            clip: None,
        }
    }
}

pub fn resolve_subpart_node(
    visual_rect: UiRect,
    behavior: &SubpartNodeBehavior,
    min_hit_px: f32,
) -> ResolvedUiNode {
    resolve_slot_tile_node(visual_rect, &behavior.slot, min_hit_px)
}

pub fn resolve_subpart_group(
    visual_rects: &[UiRect],
    behaviors: &[SubpartNodeBehavior],
    min_hit_px: f32,
) -> Vec<ResolvedUiNode> {
    let count = visual_rects.len().min(behaviors.len());
    let layers: Vec<i32> = behaviors[..count].iter().map(|b| b.slot.layer).collect();
    let hits = resolve_hit_rects(&visual_rects[..count], &layers, min_hit_px);
    let mut nodes = Vec::with_capacity(count);
    for i in 0..count {
        nodes.push(ResolvedUiNode {
            id: behaviors[i].slot.id,
            visual_rect: visual_rects[i],
            hit_rect: hits[i],
            layer: behaviors[i].slot.layer,
            modal: false,
            has_close_escape: false,
            state: behaviors[i].state_mask(),
        });
    }
    nodes
}

pub fn push_subpart_node(
    rect: UiRect,
    behavior: &SubpartNodeBehavior,
    props: &SubpartNodeProps<'_>,
    tokens: &UiThemeTokens,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) {
    let states = behavior.state_mask();
    let attr = StateAttr {
        role: SurfaceRole::Elevated,
        variant: props.variant,
        states,
        layer: behavior.slot.layer,
    };
    let mut colors = resolve_surface_colors(attr, style);
    let draw_rect = press_scaled_rect(rect, states, tokens);
    let center = draw_rect.center();
    let radius = 0.5 * draw_rect.w.min(draw_rect.h).max(4.0);

    if behavior.slot.dragging {
        colors.border = style.palette.warning_accent;
        colors.border_px = 2.0;
    } else if props.snap_highlighted {
        colors.border = style.palette.success_accent;
        colors.border_px = 2.0;
    }

    if behavior.inspecting || props.snap_highlighted || behavior.slot.dragging {
        let halo_rgba = if behavior.slot.dragging {
            style.palette.warning_accent
        } else if props.snap_highlighted {
            style.palette.success_accent
        } else {
            style.palette.selected_accent
        };
        out.commands.push(UiDrawCmd::Ring {
            center,
            radius_px: radius + 4.0,
            width_px: 1.5,
            rgba: halo_rgba,
            clip: props.clip,
        });
    }

    out.commands.push(UiDrawCmd::Quad {
        rect: draw_rect,
        radius_px: radius,
        fill_rgba: colors.fill,
        border_rgba: colors.border,
        border_px: colors.border_px.max(1.5),
        clip: props.clip,
    });

    if !props.label.is_empty() {
        out.commands.push(UiDrawCmd::TextRun {
            origin: [
                draw_rect.right() + 6.0,
                center[1] - 0.5 * style.text_sm_px,
            ],
            size_px: style.text_sm_px,
            tabular_nums: false,
            rgba: colors.ink,
            text: String::from(props.label),
            clip: props.clip,
        });
    }

    push_focus_ring(draw_rect, radius, states, style, props.clip, out);
}
