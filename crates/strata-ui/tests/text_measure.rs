use strata_spec::font_metrics::FontMetricsTableV1;
use strata_ui::text::{validate_ltr_features, TextMeasure, LTR_WHITELISTED_FEATURES};

fn metrics() -> FontMetricsTableV1 {
    let mut table = FontMetricsTableV1 {
        units_per_em: 1000,
        advances: vec![
            (86, 600),
            (65, 550),
            (32, 250),
            (48, 400),
            (49, 300),
            (1001, 500),
            (1002, 525),
            (1003, 450),
            (1004, 650),
            (0x301, 0),
        ],
        kern: vec![(65, 86, -75), (1004, 86, -50)],
        ..Default::default()
    };
    table.gsub.tnum.insert(49, 1001);
    table.gsub.lnum.insert(1001, 1002);
    table.gsub.zero.insert(48, 1003);
    table.gsub.case.insert(65, 1004);
    table
}

#[test]
fn unhinted_wrap_breaks_at_words_then_clusters_and_resets_kerning() {
    let table = metrics();
    let measure = TextMeasure::new(&table);
    let report = measure
        .measure_ltr_wrap("AV AVA\r\nA\u{301}V", 10.0, 11.5, &["kern"])
        .unwrap();
    let lines: Vec<_> = report
        .lines
        .iter()
        .map(|l| (l.text.as_str(), l.width_px))
        .collect();
    assert_eq!(
        lines,
        [
            ("AV", 10.75),
            ("AV", 10.75),
            ("A", 5.5),
            ("A\u{301}V", 11.5)
        ]
    );
    assert_eq!(report.max_width_px, 11.5);
    let wrapped = measure.measure_ltr_wrap("A AV", 10.0, 14.0, &[]).unwrap();
    assert_eq!(wrapped.lines[0].text, "A");
    assert_eq!(wrapped.lines[1].text, "AV");
    assert_eq!(wrapped.lines[1].width_px, 11.5);
    let split = measure
        .measure_ltr_wrap("AV", 10.0, 8.0, &["kern"])
        .unwrap();
    assert_eq!(split.lines[1].width_px, 6.0);
    let exact = measure.measure_ltr_wrap("A A", 10.0, 13.5, &[]).unwrap();
    assert_eq!(exact.lines[0].width_px, 13.5);
}

#[test]
fn substitutions_precede_pair_kerning_in_canonical_order() {
    let table = metrics();
    let measure = TextMeasure::new(&table);
    let width = |features: &[&str]| {
        measure
            .measure_ltr_wrap("10AV", 10.0, 100.0, features)
            .unwrap()
            .max_width_px
    };
    assert_eq!(width(&[]), 18.5);
    assert_eq!(width(&["tnum"]), 20.5);
    assert_eq!(width(&["lnum", "tnum", "tnum"]), 20.75);
    assert_eq!(width(&["zero"]), 19.0);
    assert_eq!(width(&["case", "kern"]), 19.0);
    assert_eq!(width(&LTR_WHITELISTED_FEATURES), 21.75);
}

#[test]
fn unsupported_features_are_reported_and_never_applied() {
    let table = metrics();
    let features = ["liga", "kern", "calt", "ss01"];
    let report = TextMeasure::new(&table)
        .measure_ltr_wrap("AV", 10.0, 100.0, &features)
        .unwrap();
    assert_eq!(report.non_whitelisted_features, ["liga", "calt", "ss01"]);
    assert_eq!(report.max_width_px, 10.75);
    for tag in ["liga", "calt", "ss01"] {
        let error = validate_ltr_features(&[tag]).unwrap_err();
        assert_eq!(error.code, "UI_TEXT_FEATURE_NOT_WHITELISTED");
        assert!(error.detail.contains(tag));
    }
    validate_ltr_features(&LTR_WHITELISTED_FEATURES).unwrap();
}

#[test]
fn degenerate_metrics_and_overwide_clusters_make_progress() {
    let mut table = metrics();
    table.advances.push((0x301, 100));
    table.advances.retain(|item| *item != (0x301, 0));
    let measure = TextMeasure::new(&table);
    assert!(measure
        .measure_ltr_wrap("", 10.0, 10.0, &[])
        .unwrap()
        .lines
        .is_empty());
    for size in [0.0, -1.0] {
        assert_eq!(
            measure
                .measure_ltr_wrap("A", size, 10.0, &[])
                .unwrap()
                .max_width_px,
            0.0
        );
    }
    let wrapped = measure
        .measure_ltr_wrap("A\u{301}V", 10.0, 5.5, &[])
        .unwrap();
    assert_eq!(wrapped.lines[0].text, "A\u{301}");
    assert_eq!(wrapped.lines[0].width_px, 6.5);
    assert_eq!(
        measure
            .measure_ltr_wrap("??", 10.0, 1.0, &[])
            .unwrap()
            .max_width_px,
        0.0
    );
    table.units_per_em = 0;
    assert!(TextMeasure::new(&table)
        .measure_ltr_wrap("A", 10.0, 1.0, &[])
        .is_err());
}

#[test]
fn mapped_font_ids_use_exact_units_and_keep_joined_clusters_intact() {
    let table = FontMetricsTableV1 {
        units_per_em: 2048,
        advances: vec![(5, 513), (12, 607), (7, 0)],
        kern: vec![(5, 12, -17)],
        ..Default::default()
    };
    let glyph_id = |ch| match ch {
        'A' | '👩' => 5,
        'V' | '🔬' => 12,
        _ => 7,
    };
    let report = TextMeasure::new(&table)
        .measure_ltr_wrap_with("AV\n👩\u{200d}🔬V", 13.25, 7.2, &["kern"], glyph_id)
        .unwrap();
    assert_eq!(
        report.lines[0].width_px.to_bits(),
        (1103.0f32 * 13.25 / 2048.0).to_bits()
    );
    assert_eq!(report.lines[1].text, "👩\u{200d}🔬");
    assert_eq!(report.lines[2].text, "V");
}
