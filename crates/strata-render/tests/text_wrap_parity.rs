use ab_glyph::{Font, FontArc};
use strata_render::text::{
    glyph_cache::MAX_NEW_GLYPHS_PER_FRAME, shape_and_wrap_ltr, GlyphAtlasShelf, GlyphCache,
};
use strata_ui::text::TextMeasure;

fn font() -> FontArc {
    [
        "/System/Library/Fonts/NewYork.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "C:/Windows/Fonts/arial.ttf",
    ]
    .into_iter()
    .find_map(|path| FontArc::try_from_vec(std::fs::read(path).ok()?).ok())
    .expect("test font")
}

#[test]
fn cooked_pair_and_tabular_substitutions_match_headless_wrap() {
    let font = font();
    let id = |ch| u32::from(font.glyph_id(ch).0);
    let text = "AV 01 9981 10\r\nA\u{301}V\u{a0}01 ΔΣ —\n0 1 0";
    let mut table = Default::default();
    let _schema = TextMeasure::new(&table);
    table.units_per_em = font.units_per_em().unwrap() as u16;
    for c in text.chars().chain('0'..='9').chain(['I']) {
        let g = font.glyph_id(c);
        table
            .advances
            .push((id(c), font.h_advance_unscaled(g) as i32));
    }
    let cell = ('0'..='9')
        .map(|c| font.h_advance_unscaled(font.glyph_id(c)) as i32)
        .max()
        .unwrap();
    table.gsub.tnum.insert(id('1'), id('I'));
    for (key, w) in &mut table.advances {
        if *key == id('I') || ('0'..='9').any(|c| id(c) == *key) {
            *w = cell
        }
    }
    table.kern.push((id('A'), id('V'), -127));
    let measure = TextMeasure::new(&table);
    for px in (8..=20).chain([48, 96, 120]) {
        let size = px as f32;
        for width in [0., 11.5, 27., 50., 90., f32::INFINITY] {
            let features = ["tnum", "kern"];
            let expected = measure
                .measure_ltr_wrap_with(text, size, width, &features, id)
                .unwrap();
            let shaped =
                shape_and_wrap_ltr(&font, Some(&measure), text, size, width, &features).unwrap();
            assert_eq!(shaped.report, expected);
            for (line, glyphs) in expected.lines.iter().zip(&shaped.lines) {
                for (ch, g) in line.text.chars().zip(glyphs) {
                    if ch == '1' {
                        assert_eq!(g.id, font.glyph_id('I'))
                    }
                }
                let end = glyphs.last().map_or(0., |g| g.x_px + g.advance_px);
                assert_eq!(end.to_bits(), line.width_px.to_bits());
            }
        }
    }
}

#[test]
fn max_cell_and_bounded_cache_preserve_positions() {
    let font = font();
    let mut cache = GlyphCache::with_font(font.clone(), 16.);
    cache.begin_frame();
    for c in "0123456789°±µ×÷≤≥ΔΣ∞—…Ω".chars() {
        cache.lookup(font.glyph_id(c), 16., 3);
    }
    assert_eq!(cache.new_this_frame(), 0);
    let text = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let shaped = shape_and_wrap_ltr(&font, None, text, 32., f32::INFINITY, &["tnum"]).unwrap();
    let line = &shaped.lines[0];
    let cell = ('0'..='9')
        .map(|c| font.h_advance_unscaled(font.glyph_id(c)))
        .fold(0., f32::max)
        * 32.
        / font.units_per_em().unwrap();
    for (i, g) in line[..10].iter().enumerate() {
        assert_eq!(g.x_px, cell * i as f32)
    }
    let before = cache.cached_count;
    let fallback = cache.lookup(font.glyph_id('?'), 16., 0);
    let mut deferred = 0;
    for g in line {
        let mask = cache.lookup(g.id, 32., 0);
        if mask.origin == fallback.origin {
            deferred += 1
        }
    }
    let added = cache.new_this_frame();
    assert!((1..=MAX_NEW_GLYPHS_PER_FRAME).contains(&added));
    assert_eq!(cache.cached_count - before, added as usize);
    assert_eq!(line.len() - added as usize, deferred);
    cache.begin_frame();
    assert_ne!(
        cache.lookup(line.last().unwrap().id, 32., 0).origin,
        fallback.origin
    );
}

#[test]
fn shelf_growth_preserves_pixels_and_stops_at_four_mib() {
    let mut atlas = GlyphAtlasShelf::default();
    let mut positions = vec![];
    for i in 1..=16 {
        positions.push(atlas.insert(510, 510, &vec![i; 510 * 510]).unwrap());
    }
    assert_eq!(atlas.pixels().len(), 4 * 1024 * 1024);
    assert!(atlas.insert(1, 1, &[1]).is_none());
    for (i, [x, y]) in positions.into_iter().enumerate() {
        assert_eq!(
            atlas.pixels()[(y * atlas.width + x) as usize],
            (i + 1) as u8
        );
    }
}
