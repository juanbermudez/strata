use strata_ui::lint::{
    FLOOR_ACTIVE_BORDER_CONTRAST, FLOOR_HIT_MIN_PX, FLOOR_MUTED_CONTRAST,
    FLOOR_PRIMARY_BODY_CONTRAST, FLOOR_READBACK_CONTRAST, contrast_ratio, verify_theme,
};
use strata_ui::tokens::{
    BASE_DARK_THEME_JSON, BASE_LIGHT_THEME_JSON, DEFAULT_HOLD_CONFIRM_MS, MotionTokens,
    UiThemeTokens,
};
use strata_ui::{ControlVariant, SurfaceRole, UiColorRgba};

const EXPECTED_CHECKED_PAIRS: usize = 29;

#[test]
fn base_themes_parse_and_pass_contrast_lint() {
    let dark = UiThemeTokens::base_dark();
    let light = UiThemeTokens::base_light();
    assert_eq!(dark, UiThemeTokens::default());
    assert_eq!(dark.name, "strata_base_dark");
    assert_eq!(light.name, "strata_base_light");
    assert_eq!(dark.hold_confirm_ms, DEFAULT_HOLD_CONFIRM_MS);
    assert_eq!(light.hold_confirm_ms, DEFAULT_HOLD_CONFIRM_MS);

    let expected_motion = MotionTokens {
        feedback_ms: 120,
        enter_ms: 180,
        exit_ms: 120,
        camera_focus_ms: 260,
        press_scale: 0.97,
        enter_scale: 0.96,
    };
    assert_eq!(dark.motion, expected_motion);
    assert_eq!(light.motion, expected_motion);
    assert!(dark.typography.tabular_nums);
    assert!(light.typography.tabular_nums);

    let dark_summary = verify_theme(&dark).expect("base dark theme must pass lint");
    assert_eq!(dark_summary.checked_pairs, EXPECTED_CHECKED_PAIRS);
    assert!(dark_summary.min_ratio >= FLOOR_MUTED_CONTRAST);

    let light_summary = verify_theme(&light).expect("base light theme must pass lint");
    assert_eq!(light_summary.checked_pairs, EXPECTED_CHECKED_PAIRS);
    assert!(light_summary.min_ratio >= FLOOR_MUTED_CONTRAST);

    let reparsed_dark = UiThemeTokens::from_json_str(BASE_DARK_THEME_JSON).expect("parse dark");
    let reparsed_light = UiThemeTokens::from_json_str(BASE_LIGHT_THEME_JSON).expect("parse light");
    assert_eq!(reparsed_dark, dark);
    assert_eq!(reparsed_light, light);
}

#[test]
fn surface_and_control_accessors_match_fields() {
    let theme = UiThemeTokens::base_dark();
    assert_eq!(
        theme.surface_color(SurfaceRole::Canvas),
        UiColorRgba(theme.surfaces.canvas)
    );
    assert_eq!(
        theme.surface_color(SurfaceRole::Panel),
        UiColorRgba(theme.surfaces.panel)
    );
    assert_eq!(
        theme.surface_color(SurfaceRole::Elevated),
        UiColorRgba(theme.surfaces.elevated)
    );
    assert_eq!(
        theme.surface_color(SurfaceRole::Modal),
        UiColorRgba(theme.surfaces.modal)
    );
    assert_eq!(
        theme.surface_color(SurfaceRole::Scrim),
        UiColorRgba(theme.surfaces.scrim)
    );
    assert_eq!(
        theme.surface_color(SurfaceRole::Inset),
        UiColorRgba(theme.surfaces.inset)
    );
    assert_eq!(
        theme.surface_color(SurfaceRole::Accent),
        UiColorRgba(theme.surfaces.accent)
    );

    assert_eq!(
        theme.control_style(ControlVariant::Primary),
        theme.controls.primary
    );
    assert_eq!(
        theme.control_style(ControlVariant::Secondary),
        theme.controls.secondary
    );
    assert_eq!(
        theme.control_style(ControlVariant::Ghost),
        theme.controls.ghost
    );
    assert_eq!(
        theme.control_style(ControlVariant::Danger),
        theme.controls.danger
    );
    assert_eq!(
        theme.control_style(ControlVariant::Telemetry),
        theme.controls.telemetry
    );
}

#[test]
fn reduced_motion_zeros_durations_and_lint_enforces_invariants() {
    let reduced = UiThemeTokens::base_dark().with_reduced_motion(true);
    assert!(reduced.reduced_motion);
    assert_eq!(reduced.motion.feedback_ms, 0);
    assert_eq!(reduced.motion.enter_ms, 0);
    assert_eq!(reduced.motion.exit_ms, 0);
    assert_eq!(reduced.motion.camera_focus_ms, 0);
    assert_eq!(reduced.motion.press_scale, 1.0);
    assert_eq!(reduced.motion.enter_scale, 1.0);

    let summary = verify_theme(&reduced).expect("reduced motion theme must pass lint");
    assert_eq!(summary.checked_pairs, EXPECTED_CHECKED_PAIRS);
    assert!(summary.min_ratio >= FLOOR_ACTIVE_BORDER_CONTRAST);

    let mut bad_duration = UiThemeTokens::base_light();
    bad_duration.reduced_motion = true;
    let issues = verify_theme(&bad_duration).expect_err("unzeroed reduced_motion must fail");
    assert!(issues.iter().any(|i| i.token_pair == "reduced_motion.feedback_ms"));
    assert!(issues.iter().any(|i| i.token_pair == "reduced_motion.enter_ms"));
    assert!(issues.iter().any(|i| i.token_pair == "reduced_motion.exit_ms"));
    assert!(
        issues
            .iter()
            .any(|i| i.token_pair == "reduced_motion.camera_focus_ms")
    );
    assert!(issues.iter().any(|i| i.token_pair == "reduced_motion.press_scale"));
    assert!(issues.iter().any(|i| i.token_pair == "reduced_motion.enter_scale"));
}

#[test]
fn contrast_floors_reject_insufficient_ink_and_border_pairs() {
    let mut bad_primary = UiThemeTokens::base_dark();
    bad_primary.ink.primary_body = [0.45, 0.48, 0.52, 1.0];
    let issues = verify_theme(&bad_primary).expect_err("low primary_body contrast must fail");
    assert!(
        issues
            .iter()
            .any(|i| i.token_pair == "ink.primary_body/canvas"
                && i.required == FLOOR_PRIMARY_BODY_CONTRAST)
    );

    let mut bad_readback = UiThemeTokens::base_dark();
    bad_readback.ink.readback = [0.38, 0.42, 0.48, 1.0];
    let issues = verify_theme(&bad_readback).expect_err("low readback contrast must fail");
    assert!(
        issues
            .iter()
            .any(|i| i.token_pair == "ink.readback/panel" && i.required == FLOOR_READBACK_CONTRAST)
    );

    let mut bad_muted = UiThemeTokens::base_dark();
    bad_muted.ink.muted = [0.28, 0.31, 0.36, 1.0];
    let issues = verify_theme(&bad_muted).expect_err("low muted contrast must fail");
    assert!(
        issues
            .iter()
            .any(|i| i.token_pair == "ink.muted/elevated" && i.required == FLOOR_MUTED_CONTRAST)
    );

    let mut bad_border = UiThemeTokens::base_light();
    bad_border.borders.active = [0.85, 0.88, 0.91, 1.0];
    let issues = verify_theme(&bad_border).expect_err("low active border contrast must fail");
    assert!(
        issues
            .iter()
            .any(|i| i.token_pair == "borders.active/panel"
                && i.required == FLOOR_ACTIVE_BORDER_CONTRAST)
    );

    let mut bad_focus = UiThemeTokens::base_light();
    bad_focus.borders.focus_ring = [0.90, 0.92, 0.95, 1.0];
    let issues = verify_theme(&bad_focus).expect_err("low focus ring contrast must fail");
    assert!(
        issues
            .iter()
            .any(|i| i.token_pair == "borders.focus_ring/canvas"
                && i.required == FLOOR_ACTIVE_BORDER_CONTRAST)
    );

    let mut bad_control = UiThemeTokens::base_dark();
    bad_control.controls.danger.ink = [0.55, 0.25, 0.28, 1.0];
    let issues = verify_theme(&bad_control).expect_err("low control contrast must fail");
    assert!(
        issues
            .iter()
            .any(|i| i.token_pair == "controls.danger" && i.required == FLOOR_MUTED_CONTRAST)
    );
}

#[test]
fn non_finite_and_out_of_range_channels_are_rejected() {
    let mut nan_theme = UiThemeTokens::base_dark();
    nan_theme.surfaces.panel[1] = f32::NAN;
    let issues = verify_theme(&nan_theme).expect_err("NaN color channel must fail");
    assert!(issues.iter().any(|i| i.token_pair == "surfaces.panel.rgba"));

    let mut inf_theme = UiThemeTokens::base_dark();
    inf_theme.ink.primary_body[0] = f32::INFINITY;
    let issues = verify_theme(&inf_theme).expect_err("infinite color channel must fail");
    assert!(issues.iter().any(|i| i.token_pair == "ink.primary_body.rgba"));

    let mut high_theme = UiThemeTokens::base_light();
    high_theme.borders.active[2] = 1.05;
    let issues = verify_theme(&high_theme).expect_err("channel > 1.0 must fail");
    assert!(issues.iter().any(|i| i.token_pair == "borders.active.rgba"));

    let mut neg_theme = UiThemeTokens::base_light();
    neg_theme.controls.primary.fill[3] = -0.1;
    let issues = verify_theme(&neg_theme).expect_err("negative channel must fail");
    assert!(issues.iter().any(|i| i.token_pair == "controls.primary.fill.rgba"));
}

#[test]
fn hit_target_and_tabular_nums_invariants_are_enforced() {
    let mut small_hit = UiThemeTokens::base_dark();
    small_hit.spacing.hit_min_px = 32.0;
    let issues = verify_theme(&small_hit).expect_err("hit_min_px < 36.0 must fail");
    assert!(
        issues
            .iter()
            .any(|i| i.token_pair == "spacing.hit_min_px" && i.required == FLOOR_HIT_MIN_PX)
    );

    let mut inverted_hit = UiThemeTokens::base_dark();
    inverted_hit.spacing.hit_min_px = 40.0;
    inverted_hit.spacing.hit_target_px = 38.0;
    let issues = verify_theme(&inverted_hit).expect_err("hit_target_px < hit_min_px must fail");
    assert!(issues.iter().any(|i| i.token_pair == "spacing.hit_target_px"));

    let mut non_tabular = UiThemeTokens::base_light();
    non_tabular.typography.tabular_nums = false;
    let issues = verify_theme(&non_tabular).expect_err("tabular_nums == false must fail");
    assert!(issues.iter().any(|i| i.token_pair == "typography.tabular_nums"));
}

#[test]
fn wcag_contrast_math_handles_extremes_and_alpha_compositing() {
    let black = [0.0, 0.0, 0.0, 1.0];
    let white = [1.0, 1.0, 1.0, 1.0];
    let bw = contrast_ratio(white, black);
    assert!((bw - 21.0).abs() < 0.05);
    assert!((contrast_ratio(black, black) - 1.0).abs() < 1e-4);

    let translucent_white = [1.0, 1.0, 1.0, 0.5];
    let blended = contrast_ratio(translucent_white, black);
    assert!(blended > 4.5 && blended < 6.5);
}

#[test]
fn json_parsing_ignores_future_fields_and_rejects_malformed_input() {
    let future_json = r#"{
        "name": "forward_compat",
        "future_field": { "nested": [1, 2, 3] },
        "experimental_flag": true
    }"#;
    let parsed = UiThemeTokens::from_json_str(future_json).expect("unknown fields ignored safely");
    assert_eq!(parsed.name, "forward_compat");
    assert_eq!(parsed.hold_confirm_ms, DEFAULT_HOLD_CONFIRM_MS);
    assert!(verify_theme(&parsed).is_ok());

    let malformed = r#"{ "name": "broken", "motion": { "feedback_ms": "not_a_number" } }"#;
    assert!(UiThemeTokens::from_json_str(malformed).is_err());

    let truncated = r#"{ "name": "unterminated""#;
    assert!(UiThemeTokens::from_json_str(truncated).is_err());
}
