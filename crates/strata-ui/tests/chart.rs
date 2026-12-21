use strata_ui::{
    chart::*,
    lint::{verify_plot_theme, PlotSeriesStyle, PlotThemeIssue},
};

fn series<'a>(ticks: &'a [i64], values: &'a [f32]) -> SeriesView<'a> {
    SeriesView {
        ticks,
        values,
        valid: None,
        unit: Unit::Scalar,
        origin: ticks[0],
    }
}

#[test]
fn four_dense_series_preserve_every_bucket_extremum_in_source_order() {
    let ticks: Vec<_> = (0..25_000).map(|i| i64::MAX - 25_000 + i).collect();
    let mut points = Vec::new();
    for n in 0..4 {
        let mut values = vec![0.0; ticks.len()];
        for bucket in values.chunks_exact_mut(250) {
            bucket[1 + n] = 3.0;
            bucket[240 - n] = -2.0;
        }
        let report = reduce(
            &series(&ticks, &values),
            [0, 25_000],
            100,
            Reduction::default(),
            &mut points,
        );
        assert_eq!(report.runs, 1);
        assert_eq!(report.invalid_samples, 0);
        assert!(!report.labeled_lttb);
        assert!(report.segments <= 400);
        assert_eq!(report.segments as usize, points.len() - 1);
        let expected: Vec<_> = (0..100)
            .flat_map(|b| [0, 1 + n, 240 - n, 249].map(|i| b * 250 + i))
            .map(|i| [i as f32, values[i]])
            .collect();
        assert_eq!(points, expected);
    }
}

#[test]
fn invalid_samples_isolate_a_single_spike_in_one_bucket() {
    let mut view = series(
        &[10, 11, 12, 13, 14, 15, 16, 17, 18],
        &[
            1.0,
            2.0,
            f32::NAN,
            99.0,
            f32::NAN,
            3.0,
            4.0,
            f32::INFINITY,
            9.0,
        ],
    );
    view.valid = Some(&[0xff]);
    for mode in [Reduction::ExtremaRuns, Reduction::Lttb { points: 4 }] {
        let mut points = Vec::new();
        let report = reduce(&view, [0, 9], 1, mode, &mut points);
        assert_eq!(
            (report.invalid_samples, report.runs, report.segments),
            (4, 3, 2)
        );
        let runs: Vec<_> = points.split(|p| p[0].is_nan()).collect();
        assert_eq!(runs[0], [[0.0, 1.0], [1.0, 2.0]]);
        assert_eq!(runs[1], [[3.0, 99.0]]);
        assert_eq!(runs[2], [[5.0, 3.0], [6.0, 4.0]]);
        let columns: Vec<_> = area_columns(&points).collect();
        assert_eq!(columns.len(), 2);
        assert_eq!(columns[0].x, 0.0..1.0);
        assert_eq!(columns[1].x, 5.0..6.0);
    }
}

#[test]
fn fractional_buckets_and_half_open_columns_share_one_boundary() {
    let view = series(&[0, 1, 2, 3, 4, 5, 6], &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    let mut points = Vec::new();
    reduce(&view, [1, 6], 2, Reduction::ExtremaRuns, &mut points);
    assert_eq!(points, [[1.0, 1.0], [3.0, 3.0], [4.0, 4.0], [5.0, 5.0]]);
    let columns: Vec<_> = area_columns(&points).collect();
    assert!(!columns[0].x.contains(&3.0));
    assert!(columns[1].x.contains(&3.0));
}

#[test]
fn lttb_is_labelled_deterministic_and_selects_by_triangle_area() {
    let ticks: Vec<_> = (0..25_000).collect();
    let mut values = vec![0.0; ticks.len()];
    values[12500] = 9.0;
    let view = series(&ticks, &values);
    let mut points = Vec::new();
    let mode = Reduction::Lttb { points: 401 };
    let report = reduce(&view, [0, 25_000], 100, mode, &mut points);
    assert!(report.labeled_lttb);
    assert_eq!(report.segments, 400);
    assert_eq!(points.len(), 401);
    assert!(points.contains(&[12500.0, 9.0]));
    assert_eq!(points[0], [0.0, 0.0]);
    assert_eq!(points[400], [24999.0, 0.0]);
    let mut again = Vec::new();
    reduce(&view, [0, 25_000], 100, mode, &mut again);
    assert_eq!(points, again);
}

#[test]
fn histogram_counts_boundaries_and_outliers_exactly() {
    let mut bins = [99; 3];
    let report = histogram(
        &[-2.0, -1.0, -0.5, 0.0, 1.0, 1.0, 2.0, 3.0, 4.0, f32::NAN],
        &[-1.0, 0.0, 1.0, 2.0],
        &mut bins,
    );
    assert_eq!(bins, [2, 1, 3]);
    assert_eq!(
        (report.underflow, report.overflow, report.invalid_samples),
        (1, 2, 1)
    );
}

#[test]
fn missing_heatmap_values_are_distinct_even_after_half_precision_storage() {
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(clamp_heatmap_r16(invalid), -65504.0);
    }
    for finite in [f32::MIN, -65504.0, -65503.5, -65490.0] {
        assert_eq!(clamp_heatmap_r16(finite), -65472.0);
    }
    assert_eq!(clamp_heatmap_r16(f32::MAX), 65504.0);
    assert_eq!(clamp_heatmap_r16(-42.0), -42.0);
    assert_eq!(compare_bar_bounds(-2.0), (-2.0, 0.0));
    assert_eq!(compare_bar_bounds(3.0), (0.0, 3.0));
}

#[test]
fn raw_values_survive_reduction_for_hover_navigation_stats_and_export() {
    let mut view = series(
        &[20, 21, 22, 23, 24, 25],
        &[1.0, 2.0, 3.0, 4.0, 9.0, f32::NAN],
    );
    view.valid = Some(&[0b101111]);
    let mut points = Vec::new();
    reduce(&view, [0, 6], 1, Reduction::default(), &mut points);
    assert_eq!(points, [[0.0, 1.0], [3.0, 4.0]]);
    assert_eq!(hover_raw_sample(&view, 22), Some((22, 3.0)));
    assert_eq!(view.raw_samples().nth(1).unwrap().value, Some(2.0));
    let stats = raw_summary_stats(&view);
    assert_eq!(
        (stats.count, stats.min, stats.max, stats.mean),
        (4, 1.0, 4.0, 2.5)
    );
    assert_eq!(
        export_raw_csv(&view),
        "tick,value\n20,1\n21,2\n22,3\n23,4\n24,\n25,\n"
    );
    let json: serde_json::Value = serde_json::from_str(&export_raw_json(&view).unwrap()).unwrap();
    assert_eq!(json[2]["tick"], 22);
    assert_eq!(json[2]["value"], 3.0);
    assert!(json[4]["value"].is_null());
    assert!(json[5]["value"].is_null());
}

#[test]
fn plot_marks_require_contrast_and_distinct_non_color_channels() {
    let bg = [0.0, 0.0, 0.0, 1.0];
    let a = PlotSeriesStyle {
        rgba: [1.0; 4],
        label: "A",
        ..Default::default()
    };
    let mut b = PlotSeriesStyle {
        rgba: [1.0, 0.0, 0.0, 1.0],
        ..a
    };
    assert!(matches!(
        verify_plot_theme(bg, &[a, b]).unwrap_err()[0],
        PlotThemeIssue::Indistinguishable { .. }
    ));
    b.dash = "dotted";
    verify_plot_theme(bg, &[a, b]).unwrap();
    b.dash = "";
    b.marker = "circle";
    verify_plot_theme(bg, &[a, b]).unwrap();
    b.marker = "";
    b.label = "B";
    verify_plot_theme(bg, &[a, b]).unwrap();
    b.rgba = [1.0, 1.0, 1.0, 0.34];
    assert!(
        matches!(verify_plot_theme(bg,&[a,b]).unwrap_err()[0], PlotThemeIssue::Contrast { ratio, .. } if ratio < 3.0)
    );
    b.rgba[3] = 0.35;
    verify_plot_theme(bg, &[a, b]).unwrap();
    b.label = " ";
    assert!(verify_plot_theme(bg, &[b]).is_err());
}

#[test]
fn bitmap_word_boundaries_and_short_masks_preserve_indices() {
    let ticks: Vec<_> = (0..130).collect();
    let mut view = series(&ticks, &[1.0; 130]);
    view.valid = Some(&[1 << 63, 0b101]);
    let mut points = Vec::new();
    let report = reduce(&view, [0, 130], 1, Reduction::default(), &mut points);
    assert_eq!(
        (report.runs, report.segments, report.invalid_samples),
        (2, 1, 127)
    );
    assert_eq!(points[..2], [[63.0, 1.0], [64.0, 1.0]]);
    assert!(points[2][0].is_nan());
    assert_eq!(points[3], [66.0, 1.0]);
    assert_eq!(raw_summary_stats(&view).count, 3);
    assert_eq!(hover_raw_sample(&view, 65), Some((64, 1.0)));
}

#[test]
fn lttb_uses_tick_spacing_and_budgets_across_runs() {
    let view = series(
        &[0, 1, 9, 10, 11, 12, 13, 14, 15],
        &[0.0, 4.0, 5.0, 10.0, f32::NAN, 0.0, 4.0, 3.0, 0.0],
    );
    let mut points = Vec::new();
    let report = reduce(
        &view,
        [0, 16],
        1,
        Reduction::Lttb { points: 6 },
        &mut points,
    );
    assert_eq!((report.runs, report.segments), (2, 4));
    assert_eq!(points[1], [9.0, 5.0]);
    assert!(points[3][0].is_nan());
    assert_eq!(points[5], [13.0, 4.0]);
}
