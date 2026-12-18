use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use crate::behavior::{
    ScrollAreaBehavior, SegmentedSwitchBehavior, TabsBehavior, VirtualListBehavior,
};
use crate::components::style::{
    ComponentStyle, blend_rgba, push_focus_ring, resolve_surface_colors, with_alpha,
};
use crate::tokens::UiThemeTokens;
use crate::{
    ControlVariant, StateAttr, SurfaceRole, UiDrawCmd, UiDrawList, UiRect, UiStateMask,
};

pub fn segmented_switch_rects(container: UiRect, count: usize, padding_px: f32) -> Vec<UiRect> {
    if count == 0 {
        return Vec::new();
    }
    let pad = if padding_px.is_finite() && padding_px > 0.0 {
        padding_px
    } else {
        0.0
    };
    let inner_x = container.x + pad;
    let inner_y = container.y + pad;
    let inner_w = (container.w - 2.0 * pad).max(0.0);
    let inner_h = (container.h - 2.0 * pad).max(0.0);
    let seg_w = inner_w / (count as f32);

    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        out.push(UiRect::new(
            inner_x + (idx as f32) * seg_w,
            inner_y,
            seg_w,
            inner_h,
        ));
    }
    out
}

pub fn push_segmented_switch(
    container: UiRect,
    behavior: &SegmentedSwitchBehavior,
    labels: &[&str],
    variant: ControlVariant,
    _tokens: &UiThemeTokens,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) -> Vec<UiRect> {
    let count = behavior.tabs.count.max(labels.len());
    let seg_rects = segmented_switch_rects(container, count, 3.0);

    out.commands.push(UiDrawCmd::Quad {
        rect: container,
        radius_px: style.radius_md,
        fill_rgba: style.palette.inset_bg,
        border_rgba: style.palette.border_subtle,
        border_px: style.border_px,
        clip: None,
    });

    for (idx, &seg_rect) in seg_rects.iter().enumerate() {
        let mask = behavior.segment_state_mask(idx);
        let selected = mask.contains(UiStateMask::SELECTED);
        let seg_attr = StateAttr {
            role: if selected {
                SurfaceRole::Accent
            } else {
                SurfaceRole::Inset
            },
            variant: if selected {
                variant
            } else {
                ControlVariant::Ghost
            },
            states: mask,
            layer: behavior.tabs.layer,
        };
        let colors = resolve_surface_colors(seg_attr, style);

        if selected || mask.contains(UiStateMask::HOVERED) {
            let fill = if selected {
                style.palette.elevated_bg
            } else {
                blend_rgba(style.palette.inset_bg, style.palette.hover_tint)
            };
            let border = if selected {
                style.palette.selected_accent
            } else {
                [0.0, 0.0, 0.0, 0.0]
            };
            out.commands.push(UiDrawCmd::Quad {
                rect: seg_rect,
                radius_px: style.radius_sm,
                fill_rgba: fill,
                border_rgba: border,
                border_px: if selected { 1.5 } else { 0.0 },
                clip: Some(container),
            });
        }

        if let Some(&label) = labels.get(idx) {
            if !label.is_empty() {
                let ink = if mask.contains(UiStateMask::DISABLED) {
                    style.palette.disabled_ink
                } else if selected {
                    style.palette.ink_primary
                } else {
                    colors.ink
                };
                let baseline_y = seg_rect.y + 0.5 * (seg_rect.h - style.text_md_px).max(0.0);
                out.commands.push(UiDrawCmd::TextRun {
                    origin: [seg_rect.x + 8.0_f32.min(0.2 * seg_rect.w), baseline_y],
                    size_px: style.text_md_px,
                    tabular_nums: false,
                    rgba: ink,
                    text: String::from(label),
                    clip: Some(seg_rect),
                });
            }
        }

        push_focus_ring(seg_rect, style.radius_sm, mask, style, Some(container), out);
    }

    seg_rects
}

pub fn tabs_rects(container: UiRect, count: usize, gap_px: f32) -> Vec<UiRect> {
    if count == 0 {
        return Vec::new();
    }
    let gap = if gap_px.is_finite() && gap_px > 0.0 {
        gap_px
    } else {
        0.0
    };
    let total_gaps = gap * (count.saturating_sub(1) as f32);
    let tab_w = ((container.w - total_gaps).max(0.0)) / (count as f32);
    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        out.push(UiRect::new(
            container.x + (idx as f32) * (tab_w + gap),
            container.y,
            tab_w,
            container.h.max(0.0),
        ));
    }
    out
}

pub fn push_tabs(
    container: UiRect,
    behavior: &TabsBehavior,
    labels: &[&str],
    variant: ControlVariant,
    _tokens: &UiThemeTokens,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) -> Vec<UiRect> {
    let count = behavior.count.max(labels.len());
    let rects = tabs_rects(container, count, 4.0);

    out.commands.push(UiDrawCmd::Line {
        start: [container.x, container.bottom()],
        end: [container.right(), container.bottom()],
        width_px: 1.0,
        round_cap: false,
        rgba: style.palette.border_subtle,
        clip: None,
    });

    for (idx, &tab_rect) in rects.iter().enumerate() {
        let mask = behavior.tab_state_mask(idx);
        let selected = mask.contains(UiStateMask::SELECTED);
        let tab_attr = StateAttr {
            role: SurfaceRole::Panel,
            variant,
            states: mask,
            layer: behavior.layer,
        };
        let colors = resolve_surface_colors(tab_attr, style);

        if mask.contains(UiStateMask::HOVERED) || selected {
            let fill = if selected {
                with_alpha(style.palette.selected_accent, 0.12)
            } else {
                style.palette.hover_tint
            };
            out.commands.push(UiDrawCmd::Quad {
                rect: tab_rect,
                radius_px: style.radius_sm,
                fill_rgba: fill,
                border_rgba: [0.0, 0.0, 0.0, 0.0],
                border_px: 0.0,
                clip: Some(container),
            });
        }

        if selected {
            let bar_y = (tab_rect.bottom() - 2.0).max(tab_rect.y);
            out.commands.push(UiDrawCmd::Line {
                start: [tab_rect.x + 2.0, bar_y],
                end: [(tab_rect.right() - 2.0).max(tab_rect.x + 2.0), bar_y],
                width_px: 2.5,
                round_cap: true,
                rgba: style.palette.selected_accent,
                clip: Some(container),
            });
        }

        if let Some(&label) = labels.get(idx) {
            if !label.is_empty() {
                let ink = if mask.contains(UiStateMask::DISABLED) {
                    style.palette.disabled_ink
                } else if selected {
                    style.palette.ink_primary
                } else {
                    colors.ink
                };
                let baseline_y = tab_rect.y + 0.5 * (tab_rect.h - style.text_md_px).max(0.0);
                out.commands.push(UiDrawCmd::TextRun {
                    origin: [tab_rect.x + 8.0_f32.min(0.2 * tab_rect.w), baseline_y],
                    size_px: style.text_md_px,
                    tabular_nums: false,
                    rgba: ink,
                    text: String::from(label),
                    clip: Some(tab_rect),
                });
            }
        }

        push_focus_ring(tab_rect, style.radius_sm, mask, style, Some(container), out);
    }

    rects
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollAreaProps {
    pub show_scrollbar: bool,
    pub scrollbar_width_px: f32,
    pub edge_fade_height_px: f32,
    pub min_thumb_px: f32,
}

impl Default for ScrollAreaProps {
    fn default() -> Self {
        Self {
            show_scrollbar: true,
            scrollbar_width_px: 8.0,
            edge_fade_height_px: 18.0,
            min_thumb_px: 24.0,
        }
    }
}

pub fn scroll_content_rect(bounds: UiRect, props: &ScrollAreaProps) -> UiRect {
    let reserve = if props.show_scrollbar {
        props.scrollbar_width_px.max(0.0) + 4.0
    } else {
        0.0
    };
    UiRect::new(
        bounds.x,
        bounds.y,
        (bounds.w - reserve).max(0.0),
        bounds.h.max(0.0),
    )
}

fn push_scroll_chrome(
    bounds: UiRect,
    content_rect: UiRect,
    behavior: &ScrollAreaBehavior,
    props: &ScrollAreaProps,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) {
    let (top_fade, bottom_fade) = behavior.edge_fade();
    let fade_h = props.edge_fade_height_px.max(0.0).min(0.3 * content_rect.h);
    if top_fade > 0.01 && fade_h > 0.5 {
        out.commands.push(UiDrawCmd::Quad {
            rect: UiRect::new(content_rect.x, content_rect.y, content_rect.w, fade_h),
            radius_px: 0.0,
            fill_rgba: with_alpha(style.palette.canvas_bg, 0.45 * top_fade),
            border_rgba: [0.0, 0.0, 0.0, 0.0],
            border_px: 0.0,
            clip: Some(content_rect),
        });
    }
    if bottom_fade > 0.01 && fade_h > 0.5 {
        out.commands.push(UiDrawCmd::Quad {
            rect: UiRect::new(
                content_rect.x,
                content_rect.bottom() - fade_h,
                content_rect.w,
                fade_h,
            ),
            radius_px: 0.0,
            fill_rgba: with_alpha(style.palette.canvas_bg, 0.45 * bottom_fade),
            border_rgba: [0.0, 0.0, 0.0, 0.0],
            border_px: 0.0,
            clip: Some(content_rect),
        });
    }

    if props.show_scrollbar && behavior.max_scroll() > 0.0 && props.scrollbar_width_px > 0.0 {
        let sb_w = props.scrollbar_width_px.min(bounds.w);
        let track = UiRect::new(
            bounds.right() - sb_w - 2.0,
            bounds.y + 2.0,
            sb_w,
            (bounds.h - 4.0).max(0.0),
        );
        let thumb = behavior.thumb_rect(track, props.min_thumb_px);
        out.commands.push(UiDrawCmd::Quad {
            rect: track,
            radius_px: 0.5 * sb_w,
            fill_rgba: style.palette.track_fill,
            border_rgba: [0.0, 0.0, 0.0, 0.0],
            border_px: 0.0,
            clip: Some(bounds),
        });
        out.commands.push(UiDrawCmd::Quad {
            rect: thumb,
            radius_px: 0.5 * sb_w,
            fill_rgba: if behavior.dragging {
                style.palette.selected_accent
            } else {
                style.palette.border_strong
            },
            border_rgba: [0.0, 0.0, 0.0, 0.0],
            border_px: 0.0,
            clip: Some(bounds),
        });
    }
}

pub fn push_scroll_area(
    bounds: UiRect,
    behavior: &ScrollAreaBehavior,
    props: &ScrollAreaProps,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) -> UiRect {
    let states = behavior.state_mask();
    out.commands.push(UiDrawCmd::Quad {
        rect: bounds,
        radius_px: style.radius_md,
        fill_rgba: style.palette.inset_bg,
        border_rgba: style.palette.border_subtle,
        border_px: style.border_px,
        clip: None,
    });
    let content_rect = scroll_content_rect(bounds, props);
    push_scroll_chrome(bounds, content_rect, behavior, props, style, out);
    push_focus_ring(bounds, style.radius_md, states, style, None, out);
    content_rect
}

#[derive(Clone, Copy, Debug)]
pub struct VirtualListRow<'a> {
    pub label: &'a str,
    pub detail: Option<&'a str>,
    pub disabled: bool,
}

impl<'a> VirtualListRow<'a> {
    pub const fn new(label: &'a str) -> Self {
        Self {
            label,
            detail: None,
            disabled: false,
        }
    }
}

pub fn push_virtual_list<'a, F>(
    bounds: UiRect,
    behavior: &VirtualListBehavior,
    props: &ScrollAreaProps,
    style: &ComponentStyle,
    mut row_at: F,
    out: &mut UiDrawList,
) -> Range<usize>
where
    F: FnMut(usize) -> VirtualListRow<'a>,
{
    let states = behavior.state_mask();
    out.commands.push(UiDrawCmd::Quad {
        rect: bounds,
        radius_px: style.radius_md,
        fill_rgba: style.palette.inset_bg,
        border_rgba: style.palette.border_subtle,
        border_px: style.border_px,
        clip: None,
    });

    let content_rect = scroll_content_rect(bounds, props);
    let visible = behavior.visible_range();

    for idx in visible.clone() {
        let row_rect = behavior.row_rect(idx, content_rect);
        let row = row_at(idx);
        let selected = behavior.selected == Some(idx);

        let row_fill = if selected {
            with_alpha(style.palette.selected_accent, 0.24)
        } else if idx % 2 == 1 {
            with_alpha(style.palette.panel_bg, 0.55)
        } else {
            [0.0, 0.0, 0.0, 0.0]
        };
        let row_border = if selected {
            style.palette.selected_accent
        } else {
            [0.0, 0.0, 0.0, 0.0]
        };

        out.commands.push(UiDrawCmd::Quad {
            rect: row_rect,
            radius_px: style.radius_sm,
            fill_rgba: row_fill,
            border_rgba: row_border,
            border_px: if selected { 1.0 } else { 0.0 },
            clip: Some(content_rect),
        });

        let ink = if row.disabled || behavior.disabled {
            style.palette.disabled_ink
        } else {
            style.palette.ink_primary
        };
        let baseline_y = row_rect.y + 0.5 * (row_rect.h - style.text_md_px).max(0.0);

        if !row.label.is_empty() {
            out.commands.push(UiDrawCmd::TextRun {
                origin: [row_rect.x + 10.0, baseline_y],
                size_px: style.text_md_px,
                tabular_nums: false,
                rgba: ink,
                text: String::from(row.label),
                clip: Some(content_rect),
            });
        }

        if let Some(detail) = row.detail {
            if !detail.is_empty() {
                let est_w = (detail.chars().count() as f32) * style.text_sm_px * 0.62;
                let detail_x = (row_rect.right() - est_w - 10.0).max(row_rect.x + 10.0);
                out.commands.push(UiDrawCmd::TextRun {
                    origin: [detail_x, row_rect.y + 0.5 * (row_rect.h - style.text_sm_px).max(0.0)],
                    size_px: style.text_sm_px,
                    tabular_nums: true,
                    rgba: style.palette.ink_muted,
                    text: String::from(detail),
                    clip: Some(content_rect),
                });
            }
        }
    }

    push_scroll_chrome(bounds, content_rect, &behavior.scroll, props, style, out);
    push_focus_ring(bounds, style.radius_md, states, style, None, out);
    visible
}
