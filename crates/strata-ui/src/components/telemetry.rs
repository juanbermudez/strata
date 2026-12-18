use alloc::format;
use alloc::string::String;
use strata_core::math::abs_f32;

use crate::behavior::{
    ABSENT_VALUE_LABEL, DeltaBarBehavior, DeltaTrend, TelemetryGaugeBehavior,
};
use crate::components::style::{ComponentStyle, with_alpha};
use crate::{UiDrawCmd, UiDrawList, UiRect};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TelemetrySlotLayout {
    pub header_rect: UiRect,
    pub bar_rect: UiRect,
    pub warning_slot_rect: UiRect,
}

pub fn telemetry_slot_layout(rect: UiRect) -> TelemetrySlotLayout {
    let pad_x = 8.0_f32.min(0.15 * rect.w.max(0.0));
    let pad_y = 6.0_f32.min(0.15 * rect.h.max(0.0));
    let inner_w = (rect.w - 2.0 * pad_x).max(0.0);
    let inner_h = (rect.h - 2.0 * pad_y).max(0.0);

    let header_h = (inner_h * 0.38).clamp(12.0_f32.min(inner_h), 20.0_f32.min(inner_h));
    let warning_h = (inner_h * 0.30).clamp(10.0_f32.min(inner_h), 16.0_f32.min(inner_h));
    let bar_h = (inner_h - header_h - warning_h - 6.0).clamp(4.0_f32.min(inner_h), 14.0);

    let header_rect = UiRect::new(rect.x + pad_x, rect.y + pad_y, inner_w, header_h);
    let bar_rect = UiRect::new(rect.x + pad_x, header_rect.bottom() + 3.0, inner_w, bar_h);
    let warning_slot_rect = UiRect::new(
        rect.x + pad_x,
        (rect.bottom() - pad_y - warning_h).max(bar_rect.bottom() + 2.0),
        inner_w,
        warning_h,
    );

    TelemetrySlotLayout {
        header_rect,
        bar_rect,
        warning_slot_rect,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TelemetryGaugeProps<'a> {
    pub label: &'a str,
    pub value_text: Option<&'a str>,
    pub warning_text: Option<&'a str>,
    pub clip: Option<UiRect>,
}

impl<'a> TelemetryGaugeProps<'a> {
    pub const fn new(label: &'a str) -> Self {
        Self {
            label,
            value_text: None,
            warning_text: None,
            clip: None,
        }
    }
}

pub fn push_telemetry_gauge(
    rect: UiRect,
    behavior: &TelemetryGaugeBehavior,
    props: &TelemetryGaugeProps<'_>,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) -> TelemetrySlotLayout {
    let layout = telemetry_slot_layout(rect);
    let over_limit = behavior.is_over_limit();
    let warning = behavior.is_warning();

    let border_rgba = if over_limit {
        style.palette.error_accent
    } else if warning {
        style.palette.warning_accent
    } else {
        style.palette.border_subtle
    };
    let fill_rgba = if over_limit {
        style.palette.error_accent
    } else if warning {
        style.palette.warning_accent
    } else {
        style.palette.selected_accent
    };

    out.commands.push(UiDrawCmd::Quad {
        rect,
        radius_px: style.radius_sm,
        fill_rgba: style.palette.telemetry_fill,
        border_rgba,
        border_px: if over_limit || warning { 1.5 } else { style.border_px },
        clip: props.clip,
    });

    if !props.label.is_empty() {
        out.commands.push(UiDrawCmd::TextRun {
            origin: [layout.header_rect.x, layout.header_rect.y],
            size_px: style.text_sm_px,
            tabular_nums: false,
            rgba: style.palette.ink_muted,
            text: String::from(props.label),
            clip: props.clip.or(Some(layout.header_rect)),
        });
    }

    let readout = match (behavior.value.filter(|v| v.is_finite()), props.value_text) {
        (Some(_), Some(text)) => String::from(text),
        (Some(v), None) => format!("{v:.1}"),
        (None, _) => String::from(ABSENT_VALUE_LABEL),
    };
    let est_w = (readout.chars().count() as f32) * style.text_md_px * 0.62;
    let readout_x = (layout.header_rect.right() - est_w).max(layout.header_rect.x);
    let readout_rgba = if over_limit {
        style.palette.error_accent
    } else if warning {
        style.palette.warning_accent
    } else if behavior.value.is_none() {
        style.palette.ink_muted
    } else {
        style.palette.telemetry_ink
    };

    out.commands.push(UiDrawCmd::TextRun {
        origin: [readout_x, layout.header_rect.y],
        size_px: style.text_md_px,
        tabular_nums: true,
        rgba: readout_rgba,
        text: readout,
        clip: props.clip.or(Some(layout.header_rect)),
    });

    out.commands.push(UiDrawCmd::Bar {
        rect: layout.bar_rect,
        radius_px: 0.5 * layout.bar_rect.h,
        progress: behavior.normalized().unwrap_or(0.0),
        track_rgba: style.palette.track_fill,
        fill_rgba,
        clip: props.clip.or(Some(rect)),
    });

    let span = behavior.max - behavior.min;
    if span > 0.0 && behavior.warn_threshold > behavior.min && behavior.warn_threshold < behavior.max {
        let ratio = ((behavior.warn_threshold - behavior.min) / span).clamp(0.0, 1.0);
        let tick_x = layout.bar_rect.x + ratio * layout.bar_rect.w;
        out.commands.push(UiDrawCmd::Line {
            start: [tick_x, layout.bar_rect.y - 1.0],
            end: [tick_x, layout.bar_rect.bottom() + 1.0],
            width_px: 1.5,
            round_cap: false,
            rgba: style.palette.warning_accent,
            clip: props.clip.or(Some(rect)),
        });
    }

    if over_limit || warning {
        let warn_msg = props.warning_text.unwrap_or(if over_limit {
            "LIMIT EXCEEDED"
        } else {
            "WARNING"
        });
        let warn_rgba = if over_limit {
            style.palette.error_accent
        } else {
            style.palette.warning_accent
        };
        out.commands.push(UiDrawCmd::TextRun {
            origin: [layout.warning_slot_rect.x, layout.warning_slot_rect.y],
            size_px: style.text_sm_px,
            tabular_nums: true,
            rgba: warn_rgba,
            text: String::from(warn_msg),
            clip: props.clip.or(Some(layout.warning_slot_rect)),
        });
    }

    layout
}

#[derive(Clone, Copy, Debug)]
pub struct DeltaBarProps<'a> {
    pub label: &'a str,
    pub value_text: Option<&'a str>,
    pub delta_text: Option<&'a str>,
    pub warning_text: Option<&'a str>,
    pub clip: Option<UiRect>,
}

impl<'a> DeltaBarProps<'a> {
    pub const fn new(label: &'a str) -> Self {
        Self {
            label,
            value_text: None,
            delta_text: None,
            warning_text: None,
            clip: None,
        }
    }
}

pub fn push_delta_bar(
    rect: UiRect,
    behavior: &DeltaBarBehavior,
    props: &DeltaBarProps<'_>,
    style: &ComponentStyle,
    out: &mut UiDrawList,
) -> TelemetrySlotLayout {
    let layout = telemetry_slot_layout(rect);
    let trend = behavior.trend();

    let trend_rgba = match trend {
        DeltaTrend::Absent => style.palette.ink_muted,
        DeltaTrend::Neutral => style.palette.selected_accent,
        DeltaTrend::Improved => style.palette.success_accent,
        DeltaTrend::Warning => style.palette.warning_accent,
        DeltaTrend::OverLimit => style.palette.error_accent,
    };

    let border_rgba = match trend {
        DeltaTrend::OverLimit => style.palette.error_accent,
        DeltaTrend::Warning => style.palette.warning_accent,
        _ => style.palette.border_subtle,
    };

    out.commands.push(UiDrawCmd::Quad {
        rect,
        radius_px: style.radius_sm,
        fill_rgba: style.palette.telemetry_fill,
        border_rgba,
        border_px: if matches!(trend, DeltaTrend::OverLimit | DeltaTrend::Warning) {
            1.5
        } else {
            style.border_px
        },
        clip: props.clip,
    });

    if !props.label.is_empty() {
        out.commands.push(UiDrawCmd::TextRun {
            origin: [layout.header_rect.x, layout.header_rect.y],
            size_px: style.text_sm_px,
            tabular_nums: false,
            rgba: style.palette.ink_muted,
            text: String::from(props.label),
            clip: props.clip.or(Some(layout.header_rect)),
        });
    }

    let value_str = match (behavior.staged.filter(|v| v.is_finite()), props.value_text) {
        (Some(_), Some(text)) => String::from(text),
        (Some(v), None) => format!("{v:.1}"),
        (None, _) => String::from(ABSENT_VALUE_LABEL),
    };
    let delta_str = match (behavior.delta(), props.delta_text) {
        (Some(_), Some(text)) => Some(String::from(text)),
        (Some(d), None) if abs_f32(d) > 1e-6 => Some(format!("{d:+.1}")),
        _ => None,
    };

    let full_readout = match &delta_str {
        Some(d) => format!("{value_str} ({d})"),
        None => value_str,
    };
    let est_w = (full_readout.chars().count() as f32) * style.text_md_px * 0.60;
    let readout_x = (layout.header_rect.right() - est_w).max(layout.header_rect.x);
    out.commands.push(UiDrawCmd::TextRun {
        origin: [readout_x, layout.header_rect.y],
        size_px: style.text_md_px,
        tabular_nums: true,
        rgba: if trend == DeltaTrend::Absent {
            style.palette.ink_muted
        } else {
            trend_rgba
        },
        text: full_readout,
        clip: props.clip.or(Some(layout.header_rect)),
    });

    let base_ratio = behavior.baseline_ratio().unwrap_or(0.0);
    let staged_ratio = behavior.staged_ratio();

    out.commands.push(UiDrawCmd::Bar {
        rect: layout.bar_rect,
        radius_px: 0.5 * layout.bar_rect.h,
        progress: base_ratio,
        track_rgba: style.palette.track_fill,
        fill_rgba: with_alpha(style.palette.border_strong, 0.85),
        clip: props.clip.or(Some(rect)),
    });

    if let Some(staged_r) = staged_ratio {
        let lo = base_ratio.min(staged_r);
        let hi = base_ratio.max(staged_r);
        let seg_x = layout.bar_rect.x + lo * layout.bar_rect.w;
        let seg_w = ((hi - lo) * layout.bar_rect.w).max(0.0);
        if seg_w > 0.5 {
            out.commands.push(UiDrawCmd::Quad {
                rect: UiRect::new(seg_x, layout.bar_rect.y, seg_w, layout.bar_rect.h),
                radius_px: 0.5 * layout.bar_rect.h,
                fill_rgba: trend_rgba,
                border_rgba: [0.0, 0.0, 0.0, 0.0],
                border_px: 0.0,
                clip: props.clip.or(Some(layout.bar_rect)),
            });
        }
        let staged_x = layout.bar_rect.x + staged_r * layout.bar_rect.w;
        out.commands.push(UiDrawCmd::Line {
            start: [staged_x, layout.bar_rect.y - 1.5],
            end: [staged_x, layout.bar_rect.bottom() + 1.5],
            width_px: 2.0,
            round_cap: false,
            rgba: trend_rgba,
            clip: props.clip.or(Some(rect)),
        });
    }

    if let Some(base_r) = behavior.baseline_ratio() {
        let base_x = layout.bar_rect.x + base_r * layout.bar_rect.w;
        out.commands.push(UiDrawCmd::Line {
            start: [base_x, layout.bar_rect.y - 2.0],
            end: [base_x, layout.bar_rect.bottom() + 2.0],
            width_px: 1.5,
            round_cap: false,
            rgba: style.palette.ink_primary,
            clip: props.clip.or(Some(rect)),
        });
    }

    if matches!(trend, DeltaTrend::OverLimit | DeltaTrend::Warning) {
        let msg = props.warning_text.unwrap_or(match trend {
            DeltaTrend::OverLimit => "OVER LIMIT",
            _ => "CAUTION",
        });
        out.commands.push(UiDrawCmd::TextRun {
            origin: [layout.warning_slot_rect.x, layout.warning_slot_rect.y],
            size_px: style.text_sm_px,
            tabular_nums: true,
            rgba: trend_rgba,
            text: String::from(msg),
            clip: props.clip.or(Some(layout.warning_slot_rect)),
        });
    }

    layout
}
