use alloc::string::String;

use crate::behavior::{
    DrawerBehavior, FloatingPickerBehavior, ModalLayerBehavior, PopoverBehavior,
};
use crate::components::style::{ComponentStyle, enter_scaled_rect, with_alpha};
use crate::tokens::UiThemeTokens;
use crate::{UiDrawCmd, UiDrawList, UiRect};

#[derive(Clone, Copy, Debug)]
pub struct FloatingPickerProps<'a> {
    pub title: Option<&'a str>,
    pub options: &'a [&'a str],
    pub selected_index: Option<usize>,
    pub highlighted_index: Option<usize>,
    pub popup_size: [f32; 2],
    pub row_height_px: f32,
    pub margin_px: f32,
    pub enter_progress: f32,
}

impl<'a> FloatingPickerProps<'a> {
    pub const fn new(options: &'a [&'a str], popup_size: [f32; 2]) -> Self {
        Self {
            title: None,
            options,
            selected_index: None,
            highlighted_index: None,
            popup_size,
            row_height_px: 30.0,
            margin_px: 12.0,
            enter_progress: 1.0,
        }
    }
}

pub fn push_floating_picker(
    anchor_rect: UiRect,
    viewport: UiRect,
    behavior: &FloatingPickerBehavior,
    props: &FloatingPickerProps<'_>,
    tokens: &UiThemeTokens,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) -> Option<UiRect> {
    if !behavior.is_open() {
        return None;
    }
    let resolved = behavior.compute_rect(anchor_rect, props.popup_size, viewport, props.margin_px);
    let draw_rect = enter_scaled_rect(resolved, props.enter_progress, tokens);

    out.commands.push(UiDrawCmd::Quad {
        rect: draw_rect,
        radius_px: style.radius_md,
        fill_rgba: style.palette.elevated_bg,
        border_rgba: style.palette.border_strong,
        border_px: style.border_px,
        clip: Some(viewport),
    });

    let mut cursor_y = draw_rect.y + 6.0;
    if let Some(title) = props.title {
        if !title.is_empty() {
            out.commands.push(UiDrawCmd::TextRun {
                origin: [draw_rect.x + 10.0, cursor_y],
                size_px: style.text_sm_px,
                tabular_nums: false,
                rgba: style.palette.ink_muted,
                text: String::from(title),
                clip: Some(draw_rect),
            });
            cursor_y += style.text_sm_px + 8.0;
            out.commands.push(UiDrawCmd::Line {
                start: [draw_rect.x + 6.0, cursor_y - 3.0],
                end: [(draw_rect.right() - 6.0).max(draw_rect.x + 6.0), cursor_y - 3.0],
                width_px: 1.0,
                round_cap: false,
                rgba: style.palette.border_subtle,
                clip: Some(draw_rect),
            });
        }
    }

    let row_h = props.row_height_px.max(16.0);
    for (idx, &option) in props.options.iter().enumerate() {
        let row_rect = UiRect::new(
            draw_rect.x + 4.0,
            cursor_y,
            (draw_rect.w - 8.0).max(0.0),
            row_h,
        );
        if row_rect.y >= draw_rect.bottom() {
            break;
        }
        let is_selected = props.selected_index == Some(idx);
        let is_highlighted = props.highlighted_index == Some(idx);
        if is_selected || is_highlighted {
            let fill = if is_selected {
                with_alpha(style.palette.selected_accent, 0.24)
            } else {
                style.palette.hover_tint
            };
            out.commands.push(UiDrawCmd::Quad {
                rect: row_rect,
                radius_px: style.radius_sm,
                fill_rgba: fill,
                border_rgba: if is_selected {
                    style.palette.selected_accent
                } else {
                    [0.0, 0.0, 0.0, 0.0]
                },
                border_px: if is_selected { 1.0 } else { 0.0 },
                clip: Some(draw_rect),
            });
        }
        if !option.is_empty() {
            let baseline_y = row_rect.y + 0.5 * (row_rect.h - style.text_md_px).max(0.0);
            out.commands.push(UiDrawCmd::TextRun {
                origin: [row_rect.x + 8.0, baseline_y],
                size_px: style.text_md_px,
                tabular_nums: false,
                rgba: style.palette.ink_primary,
                text: String::from(option),
                clip: Some(draw_rect),
            });
        }
        cursor_y += row_h;
    }

    Some(resolved)
}

#[derive(Clone, Copy, Debug)]
pub struct PopoverProps<'a> {
    pub title: Option<&'a str>,
    pub body: &'a str,
    pub popup_size: [f32; 2],
    pub margin_px: f32,
    pub enter_progress: f32,
}

impl<'a> PopoverProps<'a> {
    pub const fn new(body: &'a str, popup_size: [f32; 2]) -> Self {
        Self {
            title: None,
            body,
            popup_size,
            margin_px: 12.0,
            enter_progress: 1.0,
        }
    }
}

pub fn push_popover(
    anchor_rect: UiRect,
    viewport: UiRect,
    behavior: &PopoverBehavior,
    props: &PopoverProps<'_>,
    tokens: &UiThemeTokens,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) -> Option<UiRect> {
    if !behavior.open {
        return None;
    }
    let resolved = behavior.compute_rect(anchor_rect, props.popup_size, viewport, props.margin_px);
    let draw_rect = enter_scaled_rect(resolved, props.enter_progress, tokens);

    out.commands.push(UiDrawCmd::Quad {
        rect: draw_rect,
        radius_px: style.radius_md,
        fill_rgba: style.palette.elevated_bg,
        border_rgba: style.palette.border_strong,
        border_px: style.border_px,
        clip: Some(viewport),
    });

    let mut text_y = draw_rect.y + 8.0;
    if let Some(title) = props.title {
        if !title.is_empty() {
            out.commands.push(UiDrawCmd::TextRun {
                origin: [draw_rect.x + 10.0, text_y],
                size_px: style.text_md_px,
                tabular_nums: false,
                rgba: style.palette.ink_primary,
                text: String::from(title),
                clip: Some(draw_rect),
            });
            text_y += style.text_md_px + 6.0;
        }
    }

    if !props.body.is_empty() {
        out.commands.push(UiDrawCmd::TextRun {
            origin: [draw_rect.x + 10.0, text_y],
            size_px: style.text_sm_px,
            tabular_nums: false,
            rgba: style.palette.ink_muted,
            text: String::from(props.body),
            clip: Some(draw_rect),
        });
    }

    Some(resolved)
}

#[derive(Clone, Copy, Debug)]
pub struct ModalLayerProps<'a> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub dismiss_hint: Option<&'a str>,
    pub enter_progress: f32,
}

impl<'a> ModalLayerProps<'a> {
    pub const fn new(title: &'a str) -> Self {
        Self {
            title,
            subtitle: None,
            dismiss_hint: Some("ESC"),
            enter_progress: 1.0,
        }
    }
}

pub fn push_modal_layer(
    viewport: UiRect,
    modal_rect: UiRect,
    behavior: &ModalLayerBehavior,
    props: &ModalLayerProps<'_>,
    tokens: &UiThemeTokens,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) -> bool {
    if !behavior.is_open() {
        return false;
    }

    out.commands.push(UiDrawCmd::Quad {
        rect: viewport,
        radius_px: 0.0,
        fill_rgba: style.palette.scrim_bg,
        border_rgba: [0.0, 0.0, 0.0, 0.0],
        border_px: 0.0,
        clip: Some(viewport),
    });

    let draw_rect = enter_scaled_rect(modal_rect, props.enter_progress, tokens);
    out.commands.push(UiDrawCmd::Quad {
        rect: draw_rect,
        radius_px: style.radius_lg,
        fill_rgba: style.palette.modal_bg,
        border_rgba: style.palette.border_strong,
        border_px: style.border_px.max(1.5),
        clip: Some(viewport),
    });

    let header_h = 38.0_f32.min(draw_rect.h);
    if !props.title.is_empty() {
        out.commands.push(UiDrawCmd::TextRun {
            origin: [draw_rect.x + 14.0, draw_rect.y + 11.0],
            size_px: style.text_lg_px,
            tabular_nums: false,
            rgba: style.palette.ink_primary,
            text: String::from(props.title),
            clip: Some(draw_rect),
        });
    }

    if let Some(hint) = props.dismiss_hint {
        if !hint.is_empty() && behavior.dialog.close_on_escape {
            let est_w = (hint.chars().count() as f32) * style.text_sm_px * 0.65;
            out.commands.push(UiDrawCmd::TextRun {
                origin: [(draw_rect.right() - est_w - 14.0).max(draw_rect.x + 14.0), draw_rect.y + 13.0],
                size_px: style.text_sm_px,
                tabular_nums: false,
                rgba: style.palette.ink_muted,
                text: String::from(hint),
                clip: Some(draw_rect),
            });
        }
    }

    out.commands.push(UiDrawCmd::Line {
        start: [draw_rect.x + 1.0, draw_rect.y + header_h],
        end: [(draw_rect.right() - 1.0).max(draw_rect.x + 1.0), draw_rect.y + header_h],
        width_px: 1.0,
        round_cap: false,
        rgba: style.palette.border_subtle,
        clip: Some(draw_rect),
    });

    if let Some(sub) = props.subtitle {
        if !sub.is_empty() {
            out.commands.push(UiDrawCmd::TextRun {
                origin: [draw_rect.x + 14.0, draw_rect.y + header_h + 10.0],
                size_px: style.text_md_px,
                tabular_nums: false,
                rgba: style.palette.ink_muted,
                text: String::from(sub),
                clip: Some(draw_rect),
            });
        }
    }

    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrawerEdge {
    Left,
    #[default]
    Right,
    Bottom,
}

#[derive(Clone, Copy, Debug)]
pub struct DrawerProps<'a> {
    pub title: &'a str,
    pub edge: DrawerEdge,
    pub extent_px: f32,
    pub enter_progress: f32,
}

impl<'a> DrawerProps<'a> {
    pub const fn new(title: &'a str, edge: DrawerEdge, extent_px: f32) -> Self {
        Self {
            title,
            edge,
            extent_px,
            enter_progress: 1.0,
        }
    }
}

pub fn drawer_rect(viewport: UiRect, edge: DrawerEdge, extent_px: f32) -> UiRect {
    let ext = if extent_px.is_finite() && extent_px > 0.0 {
        extent_px
    } else {
        320.0
    };
    match edge {
        DrawerEdge::Left => UiRect::new(viewport.x, viewport.y, ext.min(viewport.w), viewport.h),
        DrawerEdge::Right => {
            let w = ext.min(viewport.w);
            UiRect::new(viewport.right() - w, viewport.y, w, viewport.h)
        }
        DrawerEdge::Bottom => {
            let h = ext.min(viewport.h);
            UiRect::new(viewport.x, viewport.bottom() - h, viewport.w, h)
        }
    }
}

pub fn push_drawer(
    viewport: UiRect,
    behavior: &DrawerBehavior,
    props: &DrawerProps<'_>,
    tokens: &UiThemeTokens,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) -> Option<UiRect> {
    if !behavior.dialog.open {
        return None;
    }

    let resolved = drawer_rect(viewport, props.edge, props.extent_px);
    let draw_rect = if tokens.reduced_motion {
        resolved
    } else {
        let t = props.enter_progress.clamp(0.0, 1.0);
        let slide = 1.0 - t;
        match props.edge {
            DrawerEdge::Left => UiRect::new(resolved.x - resolved.w * slide, resolved.y, resolved.w, resolved.h),
            DrawerEdge::Right => UiRect::new(resolved.x + resolved.w * slide, resolved.y, resolved.w, resolved.h),
            DrawerEdge::Bottom => UiRect::new(resolved.x, resolved.y + resolved.h * slide, resolved.w, resolved.h),
        }
    };

    out.commands.push(UiDrawCmd::Quad {
        rect: viewport,
        radius_px: 0.0,
        fill_rgba: style.palette.scrim_bg,
        border_rgba: [0.0, 0.0, 0.0, 0.0],
        border_px: 0.0,
        clip: Some(viewport),
    });

    out.commands.push(UiDrawCmd::Quad {
        rect: draw_rect,
        radius_px: 0.0,
        fill_rgba: style.palette.elevated_bg,
        border_rgba: style.palette.border_strong,
        border_px: style.border_px,
        clip: Some(viewport),
    });

    let accent_line = match props.edge {
        DrawerEdge::Left => ([draw_rect.right(), draw_rect.y], [draw_rect.right(), draw_rect.bottom()]),
        DrawerEdge::Right => ([draw_rect.x, draw_rect.y], [draw_rect.x, draw_rect.bottom()]),
        DrawerEdge::Bottom => ([draw_rect.x, draw_rect.y], [draw_rect.right(), draw_rect.y]),
    };
    out.commands.push(UiDrawCmd::Line {
        start: accent_line.0,
        end: accent_line.1,
        width_px: 2.0,
        round_cap: false,
        rgba: style.palette.selected_accent,
        clip: Some(viewport),
    });

    if !props.title.is_empty() {
        out.commands.push(UiDrawCmd::TextRun {
            origin: [draw_rect.x + 14.0, draw_rect.y + 12.0],
            size_px: style.text_lg_px,
            tabular_nums: false,
            rgba: style.palette.ink_primary,
            text: String::from(props.title),
            clip: Some(draw_rect),
        });
    }

    Some(resolved)
}
