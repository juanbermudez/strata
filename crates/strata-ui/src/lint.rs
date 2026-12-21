use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use strata_core::math::{clamp_f32, exp_f32, ln_f32, max_f32, min_f32};
use crate::tokens::UiThemeTokens;

pub const FLOOR_PRIMARY_BODY_CONTRAST: f32 = 7.0;
pub const FLOOR_READBACK_CONTRAST: f32 = 5.5;
pub const FLOOR_MUTED_CONTRAST: f32 = 4.5;
pub const FLOOR_ACTIVE_BORDER_CONTRAST: f32 = 3.0;
pub const FLOOR_HIT_MIN_PX: f32 = 36.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThemeLintIssue {
    pub token_pair: String,
    pub ratio: f32,
    pub required: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThemeLintSummary {
    pub checked_pairs: usize,
    pub min_ratio: f32,
}

pub fn is_valid_rgba(rgba: [f32; 4]) -> bool {
    rgba.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c))
}

pub fn composite_over(fg: [f32; 4], bg: [f32; 4]) -> [f32; 4] {
    let a = clamp_f32(fg[3], 0.0, 1.0);
    let inv = 1.0 - a;
    [
        fg[0] * a + bg[0] * inv,
        fg[1] * a + bg[1] * inv,
        fg[2] * a + bg[2] * inv,
        1.0,
    ]
}

pub fn srgb_to_linear(channel: f32) -> f32 {
    let c = clamp_f32(channel, 0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        clamp_f32(exp_f32(2.4 * ln_f32((c + 0.055) / 1.055)), 0.0, 1.0)
    }
}

pub fn relative_luminance(rgb: [f32; 4]) -> f32 {
    0.2126 * srgb_to_linear(rgb[0])
        + 0.7152 * srgb_to_linear(rgb[1])
        + 0.0722 * srgb_to_linear(rgb[2])
}

pub fn contrast_ratio(fg: [f32; 4], bg: [f32; 4]) -> f32 {
    let resolved_fg = if fg[3] < 1.0 {
        composite_over(fg, bg)
    } else {
        [fg[0], fg[1], fg[2], 1.0]
    };
    let l1 = relative_luminance(resolved_fg);
    let l2 = relative_luminance(bg);
    (max_f32(l1, l2) + 0.05) / (min_f32(l1, l2) + 0.05)
}

fn sanitize_metric(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn check_rgba(name: &str, rgba: [f32; 4], issues: &mut Vec<ThemeLintIssue>) -> bool {
    if is_valid_rgba(rgba) {
        true
    } else {
        issues.push(ThemeLintIssue {
            token_pair: String::from(name),
            ratio: 0.0,
            required: 1.0,
        });
        false
    }
}

fn check_min_metric(name: &str, value: f32, required: f32, issues: &mut Vec<ThemeLintIssue>) {
    if !value.is_finite() || value < required {
        issues.push(ThemeLintIssue {
            token_pair: String::from(name),
            ratio: sanitize_metric(value),
            required,
        });
    }
}

fn check_positive_metric(name: &str, value: f32, issues: &mut Vec<ThemeLintIssue>) {
    if !value.is_finite() || value <= 0.0 {
        issues.push(ThemeLintIssue {
            token_pair: String::from(name),
            ratio: sanitize_metric(value),
            required: 1.0,
        });
    }
}

fn resolve_surface(surface: [f32; 4], backdrop: [f32; 4]) -> [f32; 4] {
    if surface[3] < 1.0 {
        composite_over(surface, backdrop)
    } else {
        [surface[0], surface[1], surface[2], 1.0]
    }
}

fn check_contrast_pair(
    name: &str,
    fg: [f32; 4],
    bg: [f32; 4],
    required: f32,
    checked_pairs: &mut usize,
    min_ratio: &mut f32,
    issues: &mut Vec<ThemeLintIssue>,
) {
    *checked_pairs += 1;
    if !is_valid_rgba(fg) || !is_valid_rgba(bg) {
        *min_ratio = min_f32(*min_ratio, 0.0);
        return;
    }
    let ratio = contrast_ratio(fg, bg);
    *min_ratio = min_f32(*min_ratio, ratio);
    if !ratio.is_finite() || ratio < required {
        issues.push(ThemeLintIssue {
            token_pair: String::from(name),
            ratio: sanitize_metric(ratio),
            required,
        });
    }
}

pub fn verify_theme(tokens: &UiThemeTokens) -> Result<ThemeLintSummary, Vec<ThemeLintIssue>> {
    let mut issues = Vec::new();
    let mut checked_pairs = 0usize;
    let mut min_ratio = f32::INFINITY;

    let color_checks: [(&str, [f32; 4]); 34] = [
        ("surfaces.canvas.rgba", tokens.surfaces.canvas),
        ("surfaces.panel.rgba", tokens.surfaces.panel),
        ("surfaces.elevated.rgba", tokens.surfaces.elevated),
        ("surfaces.modal.rgba", tokens.surfaces.modal),
        ("surfaces.scrim.rgba", tokens.surfaces.scrim),
        ("surfaces.inset.rgba", tokens.surfaces.inset),
        ("surfaces.accent.rgba", tokens.surfaces.accent),
        ("ink.primary_body.rgba", tokens.ink.primary_body),
        ("ink.readback.rgba", tokens.ink.readback),
        ("ink.muted.rgba", tokens.ink.muted),
        ("ink.on_accent.rgba", tokens.ink.on_accent),
        ("ink.danger.rgba", tokens.ink.danger),
        ("ink.warning.rgba", tokens.ink.warning),
        ("ink.success.rgba", tokens.ink.success),
        ("borders.subtle.rgba", tokens.borders.subtle),
        ("borders.active.rgba", tokens.borders.active),
        ("borders.focus_ring.rgba", tokens.borders.focus_ring),
        ("borders.invalid.rgba", tokens.borders.invalid),
        ("borders.success.rgba", tokens.borders.success),
        ("controls.primary.fill.rgba", tokens.controls.primary.fill),
        ("controls.primary.ink.rgba", tokens.controls.primary.ink),
        ("controls.primary.border.rgba", tokens.controls.primary.border),
        ("controls.secondary.fill.rgba", tokens.controls.secondary.fill),
        ("controls.secondary.ink.rgba", tokens.controls.secondary.ink),
        ("controls.secondary.border.rgba", tokens.controls.secondary.border),
        ("controls.ghost.fill.rgba", tokens.controls.ghost.fill),
        ("controls.ghost.ink.rgba", tokens.controls.ghost.ink),
        ("controls.ghost.border.rgba", tokens.controls.ghost.border),
        ("controls.danger.fill.rgba", tokens.controls.danger.fill),
        ("controls.danger.ink.rgba", tokens.controls.danger.ink),
        ("controls.danger.border.rgba", tokens.controls.danger.border),
        ("controls.telemetry.fill.rgba", tokens.controls.telemetry.fill),
        ("controls.telemetry.ink.rgba", tokens.controls.telemetry.ink),
        ("controls.telemetry.border.rgba", tokens.controls.telemetry.border),
    ];

    for (name, rgba) in color_checks {
        check_rgba(name, rgba, &mut issues);
    }

    check_min_metric("spacing.xs", tokens.spacing.xs, 0.0, &mut issues);
    check_min_metric("spacing.sm", tokens.spacing.sm, 0.0, &mut issues);
    check_min_metric("spacing.md", tokens.spacing.md, 0.0, &mut issues);
    check_min_metric("spacing.lg", tokens.spacing.lg, 0.0, &mut issues);
    check_min_metric("spacing.xl", tokens.spacing.xl, 0.0, &mut issues);
    check_min_metric(
        "spacing.hit_min_px",
        tokens.spacing.hit_min_px,
        FLOOR_HIT_MIN_PX,
        &mut issues,
    );
    let min_hit_target = if tokens.spacing.hit_min_px.is_finite() {
        max_f32(FLOOR_HIT_MIN_PX, tokens.spacing.hit_min_px)
    } else {
        FLOOR_HIT_MIN_PX
    };
    check_min_metric(
        "spacing.hit_target_px",
        tokens.spacing.hit_target_px,
        min_hit_target,
        &mut issues,
    );

    check_min_metric("radii.sm", tokens.radii.sm, 0.0, &mut issues);
    check_min_metric("radii.md", tokens.radii.md, 0.0, &mut issues);
    check_min_metric("radii.lg", tokens.radii.lg, 0.0, &mut issues);
    check_min_metric("radii.pill", tokens.radii.pill, 0.0, &mut issues);

    check_positive_metric("borders.width_px", tokens.borders.width_px, &mut issues);
    check_positive_metric("typography.body_px", tokens.typography.body_px, &mut issues);
    check_positive_metric(
        "typography.telemetry_px",
        tokens.typography.telemetry_px,
        &mut issues,
    );
    check_positive_metric(
        "typography.label_px",
        tokens.typography.label_px,
        &mut issues,
    );
    check_positive_metric("motion.press_scale", tokens.motion.press_scale, &mut issues);
    check_positive_metric("motion.enter_scale", tokens.motion.enter_scale, &mut issues);

    if !tokens.typography.tabular_nums {
        issues.push(ThemeLintIssue {
            token_pair: String::from("typography.tabular_nums"),
            ratio: 0.0,
            required: 1.0,
        });
    }

    if tokens.reduced_motion {
        if tokens.motion.feedback_ms != 0 {
            issues.push(ThemeLintIssue {
                token_pair: String::from("reduced_motion.feedback_ms"),
                ratio: tokens.motion.feedback_ms as f32,
                required: 0.0,
            });
        }
        if tokens.motion.enter_ms != 0 {
            issues.push(ThemeLintIssue {
                token_pair: String::from("reduced_motion.enter_ms"),
                ratio: tokens.motion.enter_ms as f32,
                required: 0.0,
            });
        }
        if tokens.motion.exit_ms != 0 {
            issues.push(ThemeLintIssue {
                token_pair: String::from("reduced_motion.exit_ms"),
                ratio: tokens.motion.exit_ms as f32,
                required: 0.0,
            });
        }
        if tokens.motion.camera_focus_ms != 0 {
            issues.push(ThemeLintIssue {
                token_pair: String::from("reduced_motion.camera_focus_ms"),
                ratio: tokens.motion.camera_focus_ms as f32,
                required: 0.0,
            });
        }
        if tokens.motion.press_scale != 1.0 {
            issues.push(ThemeLintIssue {
                token_pair: String::from("reduced_motion.press_scale"),
                ratio: sanitize_metric(tokens.motion.press_scale),
                required: 1.0,
            });
        }
        if tokens.motion.enter_scale != 1.0 {
            issues.push(ThemeLintIssue {
                token_pair: String::from("reduced_motion.enter_scale"),
                ratio: sanitize_metric(tokens.motion.enter_scale),
                required: 1.0,
            });
        }
    }

    let canvas_bg = if is_valid_rgba(tokens.surfaces.canvas) {
        [
            tokens.surfaces.canvas[0],
            tokens.surfaces.canvas[1],
            tokens.surfaces.canvas[2],
            1.0,
        ]
    } else {
        tokens.surfaces.canvas
    };
    let panel_bg = if is_valid_rgba(tokens.surfaces.panel) && is_valid_rgba(canvas_bg) {
        resolve_surface(tokens.surfaces.panel, canvas_bg)
    } else {
        tokens.surfaces.panel
    };
    let elevated_bg = if is_valid_rgba(tokens.surfaces.elevated) && is_valid_rgba(canvas_bg) {
        resolve_surface(tokens.surfaces.elevated, canvas_bg)
    } else {
        tokens.surfaces.elevated
    };
    let modal_bg = if is_valid_rgba(tokens.surfaces.modal) && is_valid_rgba(canvas_bg) {
        resolve_surface(tokens.surfaces.modal, canvas_bg)
    } else {
        tokens.surfaces.modal
    };
    let inset_bg = if is_valid_rgba(tokens.surfaces.inset) && is_valid_rgba(canvas_bg) {
        resolve_surface(tokens.surfaces.inset, canvas_bg)
    } else {
        tokens.surfaces.inset
    };
    let accent_bg = if is_valid_rgba(tokens.surfaces.accent) && is_valid_rgba(canvas_bg) {
        resolve_surface(tokens.surfaces.accent, canvas_bg)
    } else {
        tokens.surfaces.accent
    };

    let ink_surfaces = [
        ("canvas", canvas_bg),
        ("panel", panel_bg),
        ("elevated", elevated_bg),
        ("modal", modal_bg),
        ("inset", inset_bg),
    ];

    for (surface_name, bg) in ink_surfaces {
        let mut key = String::from("ink.primary_body/");
        key.push_str(surface_name);
        check_contrast_pair(
            &key,
            tokens.ink.primary_body,
            bg,
            FLOOR_PRIMARY_BODY_CONTRAST,
            &mut checked_pairs,
            &mut min_ratio,
            &mut issues,
        );
    }

    for (surface_name, bg) in ink_surfaces {
        let mut key = String::from("ink.readback/");
        key.push_str(surface_name);
        check_contrast_pair(
            &key,
            tokens.ink.readback,
            bg,
            FLOOR_READBACK_CONTRAST,
            &mut checked_pairs,
            &mut min_ratio,
            &mut issues,
        );
    }

    for (surface_name, bg) in ink_surfaces {
        let mut key = String::from("ink.muted/");
        key.push_str(surface_name);
        check_contrast_pair(
            &key,
            tokens.ink.muted,
            bg,
            FLOOR_MUTED_CONTRAST,
            &mut checked_pairs,
            &mut min_ratio,
            &mut issues,
        );
    }

    check_contrast_pair(
        "ink.on_accent/accent",
        tokens.ink.on_accent,
        accent_bg,
        FLOOR_MUTED_CONTRAST,
        &mut checked_pairs,
        &mut min_ratio,
        &mut issues,
    );

    let border_surfaces = [
        ("canvas", canvas_bg),
        ("panel", panel_bg),
        ("elevated", elevated_bg),
        ("modal", modal_bg),
    ];

    for (surface_name, bg) in border_surfaces {
        let mut key = String::from("borders.active/");
        key.push_str(surface_name);
        check_contrast_pair(
            &key,
            tokens.borders.active,
            bg,
            FLOOR_ACTIVE_BORDER_CONTRAST,
            &mut checked_pairs,
            &mut min_ratio,
            &mut issues,
        );
    }

    for (surface_name, bg) in border_surfaces {
        let mut key = String::from("borders.focus_ring/");
        key.push_str(surface_name);
        check_contrast_pair(
            &key,
            tokens.borders.focus_ring,
            bg,
            FLOOR_ACTIVE_BORDER_CONTRAST,
            &mut checked_pairs,
            &mut min_ratio,
            &mut issues,
        );
    }

    let control_pairs = [
        ("controls.primary", tokens.controls.primary),
        ("controls.secondary", tokens.controls.secondary),
        ("controls.ghost", tokens.controls.ghost),
        ("controls.danger", tokens.controls.danger),
        ("controls.telemetry", tokens.controls.telemetry),
    ];

    for (control_name, style) in control_pairs {
        let control_bg = if is_valid_rgba(style.fill) && is_valid_rgba(panel_bg) {
            resolve_surface(style.fill, panel_bg)
        } else {
            style.fill
        };
        check_contrast_pair(
            control_name,
            style.ink,
            control_bg,
            FLOOR_MUTED_CONTRAST,
            &mut checked_pairs,
            &mut min_ratio,
            &mut issues,
        );
    }

    if issues.is_empty() {
        Ok(ThemeLintSummary {
            checked_pairs,
            min_ratio: if checked_pairs == 0 { 0.0 } else { min_ratio },
        })
    } else {
        Err(issues)
    }
}

pub const FLOOR_PLOT_MARK_CONTRAST: f32 = 3.0;

/// Dash and marker names identify visible styles. Empty strings omit a channel.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlotSeriesStyle<'a> {
    pub rgba: [f32; 4],
    pub dash: &'a str,
    pub marker: &'a str,
    pub label: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlotThemeIssue {
    Contrast { series: usize, ratio: f32 },
    MissingChannel { series: usize },
    Indistinguishable { first: usize, second: usize },
}

/// Check each mark against the resolved plot background and every prior series.
pub fn verify_plot_theme(
    background: [f32; 4],
    series: &[PlotSeriesStyle<'_>],
) -> Result<(), Vec<PlotThemeIssue>> {
    let mut issues = Vec::new();
    let mut seen = alloc::collections::BTreeMap::new();
    for (index, style) in series.iter().enumerate() {
        let ratio = if is_valid_rgba(background) && is_valid_rgba(style.rgba) {
            contrast_ratio(style.rgba, background)
        } else {
            0.0
        };
        if ratio < FLOOR_PLOT_MARK_CONTRAST {
            issues.push(PlotThemeIssue::Contrast {
                series: index,
                ratio,
            });
        }
        let key = (style.dash.trim(), style.marker.trim(), style.label.trim());
        if key == ("", "", "") {
            issues.push(PlotThemeIssue::MissingChannel { series: index });
        } else if let Some(&first) = seen.get(&key) {
            issues.push(PlotThemeIssue::Indistinguishable {
                first,
                second: index,
            });
        } else {
            seen.insert(key, index);
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}
