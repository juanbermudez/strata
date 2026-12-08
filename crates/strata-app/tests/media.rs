use std::{f32::consts::TAU, io::Cursor, sync::Arc};

use rodio::Source;
use strata_app::*;
use strata_core::{AudioCueEvent, Vec3};

#[test]
fn svg_pixels() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect x="2" y="2" width="6" height="6" fill="red"/></svg>"#;
    let pixels = rasterize_svg(svg, 20, 20).unwrap();
    assert_eq!(pixels.pixel(0, 0).unwrap().alpha(), 0);
    assert_eq!(pixels.pixel(10, 10).unwrap().red(), 255);
}

#[test]
fn schematic_tints_articulates_and_caches_at_both_scales() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="32">
        <g id="frame" transform="translate(10 8)">
            <rect width="5" height="4" style="fill:blue"/>
            <g data-part="segment" transform="translate(8 0)">
                <rect width="8" height="4" fill="green"/>
                <g id="tip" transform="translate(8 0)">
                    <rect width="2" height="2" fill="green"/>
                </g>
            </g>
        </g>
        <g id="lamp"><circle cx="35" cy="6" r="2" fill="blue"/></g>
        <g id="indicator" display="none"><circle cx="35" cy="13" r="2" fill="white"/></g>
    </svg>"#;
    let mut engine = SvgSchematicEngine::default();
    engine.insert("sample", svg).unwrap();
    let mut state = SchematicState::default();
    let original = engine.rasterize("sample", &state, 40, 32).unwrap();
    assert_eq!(original.pixel(24, 10).unwrap().green(), 128);

    state.set_color("frame", [235, 30, 40]);
    state.set_color("segment", [20, 210, 230]);
    state.set_color("tip", [220, 200, 20]);
    state.set_layer_visible("lamp", false);
    state.set_layer_visible("indicator", true);
    state
        .set_transform(
            "segment",
            SvgTransform {
                rotation_degrees: 90.0,
                ..Default::default()
            },
        )
        .unwrap();
    state
        .set_transform(
            "tip",
            SvgTransform {
                translation: [2.0, 0.0],
                ..Default::default()
            },
        )
        .unwrap();

    for scale in [1, 2] {
        let first = engine
            .rasterize("sample", &state, 40 * scale, 32 * scale)
            .unwrap();
        let second = engine
            .rasterize("sample", &state, 40 * scale, 32 * scale)
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        let read = |x, y| first.pixel(x * scale, y * scale).unwrap();
        assert_eq!(read(12, 10).red(), 235);
        assert_eq!(read(16, 14).blue(), 230);
        assert_eq!(read(17, 19).red(), 220);
        assert_eq!(read(24, 10).alpha(), 0);
        assert_eq!(read(35, 6).alpha(), 0);
        assert_eq!(read(35, 13).alpha(), 255);
        assert!(
            first
                .data()
                .chunks_exact(4)
                .filter(|pixel| pixel[3] > 0)
                .count()
                > 45 * scale as usize
        );
    }
    assert_eq!(
        engine.stats(),
        SchematicCacheStats {
            rasterizations: 3,
            hits: 2
        }
    );

    assert!(engine.insert("sample", "<svg").is_err());
    let still_cached = engine
        .rasterize("sample", &SchematicState::default(), 40, 32)
        .unwrap();
    assert!(Arc::ptr_eq(&original, &still_cached));
    let blank = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="32"/>"#;
    engine.insert("sample", blank).unwrap();
    let replacement = engine.rasterize("sample", &state, 40, 32).unwrap();
    assert!(replacement.data().iter().all(|&byte| byte == 0));
}

#[test]
fn canvas_renders_technical_primitives_and_activates_top_hit() {
    for scale in [1.0, 2.0] {
        let rect =
            |x, y, w, h| Rect::from_xywh(x * scale, y * scale, w * scale, h * scale).unwrap();
        let origin = |x: f32, y: f32| [x * scale, y * scale];
        let mut ui = VectorUiCompositor::default();
        ui.resize((160.0 * scale) as u32, (100.0 * scale) as u32)
            .unwrap();
        let canvas = ui.overlay_mut().unwrap();
        let ink = [96, 225, 190, 255];
        let border = LineStyle {
            color: ink,
            width_px: scale,
        };
        canvas.beveled_panel(
            rect(4.0, 4.0, 56.0, 26.0),
            4.0 * scale,
            [14, 30, 28, 255],
            border,
        );
        canvas.text(
            origin(9.0, 10.0),
            "Range 04",
            FontFace::Monospace,
            7.0 * scale,
            ink,
        );
        canvas.segmented_bar(
            rect(9.0, 21.0, 44.0, 4.0),
            6,
            scale,
            0.65,
            [[20, 37, 30, 255], ink],
        );
        let gauge = ArcGeometry {
            center: origin(89.0, 25.0),
            radius: 16.0 * scale,
            start: 0.0,
            sweep: TAU,
        };
        canvas.radial_gauge(
            gauge,
            0.6,
            LineStyle {
                color: [20, 37, 30, 255],
                ..border
            },
            border,
        );
        canvas.radar(
            origin(133.0, 25.0),
            18.0 * scale,
            border,
            &[RadarContact {
                position: [0.4, -0.4],
                color: [230, 40, 10, 255],
            }],
        );
        canvas.compass_ticks(rect(86.0, 53.0, 64.0, 7.0), 359.0, 60.0, border);
        canvas.combiner_markings(origin(115.0, 77.0), 6.0 * scale, border);

        let style = ButtonStyle {
            fill: [20, 37, 30, 255],
            active: [50, 105, 100, 255],
            outline: [28, 85, 80, 255],
            text: ink,
        };
        canvas.button(
            9,
            rect(5.0, 38.0, 68.0, 22.0),
            "Apply",
            ButtonState {
                focus_visible: true,
                ..Default::default()
            },
            style,
        );
        canvas.tab(
            10,
            rect(36.0, 45.0, 33.0, 22.0),
            "More",
            ButtonState {
                selected: true,
                ..Default::default()
            },
            style,
        );
        let [x, y] = origin(42.0, 49.0);
        assert_eq!(canvas.hit_test(x, y), Some(10));
        canvas.pointer_down(x, y);
        assert_eq!(canvas.pointer_up(x, y), Some(10));
        canvas.pointer_down(x, y);
        assert_eq!(canvas.pointer_up(8.0 * scale, 45.0 * scale), None);
        assert_eq!(canvas.hit_test(0.0, 0.0), None);
        assert!(
            canvas
                .pixmap()
                .pixel((13.0 * scale) as u32, (14.0 * scale) as u32)
                .unwrap()
                .alpha()
                > 0
        );
        for (x, y) in [(10, 10), (15, 22), (89, 40), (140, 18), (115, 74)] {
            let radius = (2.0 * scale) as u32;
            let [x, y] = origin(x as f32, y as f32).map(|p| p as u32);
            assert!(
                (y - radius..=y + radius).any(|row| {
                    (x - radius..=x + radius)
                        .any(|col| canvas.pixmap().pixel(col, row).unwrap().green() > 80)
                }),
                "missing drawing near ({x}, {y}) at {scale}x"
            );
        }
        assert!(
            VectorCanvas::text_width("..", FontFace::Sans, 14.0)
                < VectorCanvas::text_width("..", FontFace::Monospace, 14.0)
        );

        let panel = ui.offscreen_mut("aux", 24, 12).unwrap();
        panel.text([0.0, 0.0], "Aux", FontFace::Sans, 7.0, ink);
        assert!(panel.pixels().iter().any(|&byte| byte != 0));
        assert_eq!(ui.offscreen("aux").unwrap().dimensions(), (24, 12));
        assert_eq!(
            ui.overlay().unwrap().dimensions(),
            ((160.0 * scale) as u32, (100.0 * scale) as u32)
        );
    }
}

#[test]
fn upload_preserves_linear_premultiplication_at_transparent_edges() {
    let mut surface = VectorCanvas::new(2, 1).unwrap();
    surface.fill_rect(
        Rect::from_xywh(0.0, 0.0, 1.0, 1.0).unwrap(),
        [255, 0, 0, 128],
    );
    assert_eq!(
        premultiplied_rgba_bytes(&surface),
        &[128, 0, 0, 128, 0, 0, 0, 0]
    );

    let mut upload = Vec::new();
    write_wgpu_rgba_bytes(&surface, &mut upload);
    assert_eq!(upload, [188, 0, 0, 128, 0, 0, 0, 0]);
    let hardware_linear_red = ((f32::from(upload[0]) / 255.0 + 0.055) / 1.055).powf(2.4);
    assert!((hardware_linear_red - 128.0 / 255.0).abs() < 0.002);
}

#[test]
fn stereo_audio_mix() {
    let (sink, mix) = MixerSink::stereo(48000);
    let event = AudioCueEvent {
        gain: 0.5,
        ..Default::default()
    };
    for level in [0.25, 0.5] {
        sink.play(
            &event,
            rodio::buffer::SamplesBuffer::new(2, 48000, vec![level; 8]),
        );
    }
    assert_eq!(mix.take(8).collect::<Vec<_>>(), vec![0.375; 8]);
}

fn tone(freq: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|sample| (TAU * freq * sample as f32 / MIX_SAMPLE_RATE as f32).sin() * 0.35)
        .collect()
}

fn cue(id: u16) -> AudioCueEvent {
    AudioCueEvent {
        cue: u32::from(id),
        gain: 1.0,
        ..Default::default()
    }
}

fn energy(stereo: &[f32], ear: usize) -> f32 {
    stereo
        .iter()
        .skip(ear)
        .step_by(2)
        .map(|sample| sample * sample)
        .sum()
}

#[test]
fn offline_audio_pans_and_attenuates_in_listener_coordinates() {
    fn render(distance: f32, right_x: f32) -> Vec<f32> {
        let mut audio = SpatialAudioEngine::default();
        assert!(!audio.has_output_device());
        audio
            .preload_pcm(19, 1, MIX_SAMPLE_RATE, tone(400.0, 2_000))
            .unwrap();
        audio
            .set_listener(AudioListener {
                position: Vec3::new(5.0, 0.0, 0.0),
                right: Vec3::new(right_x, 0.0, 0.0),
            })
            .unwrap();
        audio
            .play_cue(AudioCueEvent {
                position: Some(Vec3::new(5.0 + distance, 0.0, 0.0)),
                ..cue(19)
            })
            .unwrap();
        audio.render_offline_stereo_block(900)
    }
    let near = render(1.0, 1.0);
    let distant = render(4.0, 1.0);
    let turned = render(1.0, -1.0);
    let right = energy(&near, 1);
    assert!(right > 20.0 && energy(&near, 0) < right * 0.00001);
    assert!((energy(&distant, 1) / right - 1.0 / 16.0).abs() < 0.00001);
    assert_eq!(energy(&turned, 0), right);
    assert!(energy(&turned, 1) < 0.00001);
}

fn tone_power(stereo: &[f32], frequency: f32) -> f32 {
    let (in_phase, quadrature) =
        stereo
            .iter()
            .step_by(2)
            .enumerate()
            .fold((0.0, 0.0), |(i, q), (n, &sample)| {
                let (sin, cos) = (TAU * frequency * n as f32 / MIX_SAMPLE_RATE as f32).sin_cos();
                (i + sample * sin, q + sample * cos)
            });
    in_phase * in_phase + quadrature * quadrature
}

#[test]
fn cabin_bus_filters_high_frequencies_after_45ms_crossfade() {
    fn render(bus: AcousticBus, frequency: f32) -> Vec<f32> {
        let mut audio = SpatialAudioEngine::default();
        audio
            .preload_pcm(15, 1, MIX_SAMPLE_RATE, tone(frequency, 12_000))
            .unwrap();
        audio.set_bus(bus).unwrap();
        audio.play_cue(cue(15)).unwrap();
        audio.render_offline_stereo_block(8_000)
    }

    let ex = render(AcousticBus::Exterior, 4_000.0);
    let cabin = render(AcousticBus::Cabin, 4_000.0);
    let fade_frames = (BUS_CROSSFADE_SECONDS * MIX_SAMPLE_RATE as f32).round() as usize;
    assert_eq!(fade_frames, 2_160);
    assert!(
        tone_power(&cabin[2 * fade_frames..], 4_000.0)
            < tone_power(&ex[2 * fade_frames..], 4_000.0) * 0.01
    );
    assert!(tone_power(&cabin[..2 * 450], 4_000.0) > tone_power(&ex[..2 * 450], 4_000.0) * 0.75);
    let mid = 2 * 780..2 * 1_320;
    let ratio = tone_power(&cabin[mid.clone()], 4_000.0) / tone_power(&ex[mid], 4_000.0);
    assert!((0.40..0.67).contains(&ratio), "halfway power ratio {ratio}");

    let low_exterior = render(AcousticBus::Exterior, 135.0);
    let low_cabin = render(AcousticBus::Cabin, 135.0);
    assert!(
        tone_power(&low_cabin[2 * fade_frames..], 135.0)
            > tone_power(&low_exterior[2 * fade_frames..], 135.0)
    );
}

#[test]
fn exterior_has_early_reflections_and_a_decaying_tail() {
    let mut audio = SpatialAudioEngine::default();
    let mut impulse = vec![0.0; 800];
    impulse[200] = 0.8;
    audio.preload_pcm(1, 1, MIX_SAMPLE_RATE, impulse).unwrap();
    audio.play_cue(cue(1)).unwrap();
    let samples = audio.render_offline_stereo_block(70_000);
    assert_eq!(energy(&samples[2 * 800..2 * 1_000], 0), 0.0);
    let early = energy(&samples[2 * 1_000..2 * 5_000], 0);
    let tail = energy(&samples[2 * 20_000..2 * 24_000], 0);
    let end = energy(&samples[2 * 64_000..2 * 68_000], 0);
    assert!(early > 0.00001 && early > tail && tail > end && end > 0.0);
}

#[test]
fn mixer_steals_the_oldest_voice_and_ducks_music_on_configured_cues() {
    let mut audio = SpatialAudioEngine::default();
    for (id, level) in [(1, 0.01), (2, 0.125)] {
        audio
            .preload_pcm(id, 1, MIX_SAMPLE_RATE, vec![level; 2_400])
            .unwrap();
    }
    for _ in 0..SPATIAL_VOICE_CAP {
        audio.play_cue(cue(1)).unwrap();
    }
    audio.play_cue(cue(2)).unwrap();
    let block = audio.render_offline_stereo_block(500);
    assert!((block[800] - 0.435).abs() < 0.00001);

    let mut audio = SpatialAudioEngine::default();
    audio
        .configure_cue(
            3,
            CueSettings {
                music: true,
                loop_clip: true,
                ..Default::default()
            },
        )
        .unwrap();
    audio
        .set_gains(MixerGains {
            master: 0.8,
            sfx: 0.0,
            music: 0.5,
        })
        .unwrap();
    audio
        .preload_pcm(3, 1, MIX_SAMPLE_RATE, vec![0.5; 1_000])
        .unwrap();
    audio.play_cue(cue(3)).unwrap();
    let base = audio.render_offline_stereo_block(200);
    assert!((base[399] - 0.20).abs() < 1e-6);
    audio
        .configure_cue(
            4,
            CueSettings {
                duck_music: true,
                ..Default::default()
            },
        )
        .unwrap();
    audio.play_cue(cue(4)).unwrap();
    let attack = audio.render_offline_stereo_block(8_640);
    assert!((attack[attack.len() - 1] - 0.132).abs() < 0.001);
    let release = audio.render_offline_stereo_block(48_000);
    assert!(release[release.len() - 1] > 0.198);
}

#[test]
fn procedural_layers_are_seeded_and_work_without_a_clip() {
    let render = |seed, sound, with_clip| {
        let mut engine = SpatialAudioEngine::default();
        engine
            .configure_cue(
                77,
                CueSettings {
                    procedural: Some(ProceduralLayer {
                        seed,
                        sound,
                        frequency_hz: 450.0,
                        duration_s: 0.12,
                        delay_s: 0.05,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        if with_clip {
            engine
                .preload_pcm(77, 1, MIX_SAMPLE_RATE, vec![0.2; 1_400])
                .unwrap();
        }
        engine
            .play_cue(AudioCueEvent {
                tick: 7,
                sequence: 9,
                ..cue(77)
            })
            .unwrap();
        engine.render_offline_stereo_block(5_000)
    };
    use ProceduralSound::{HarmonicHum, Hiss, MetallicTransient, ResonantPulse, Thump};
    for sound in [Thump, MetallicTransient, Hiss, HarmonicHum, ResonantPulse] {
        let no_clip = render(3, sound, false);
        assert_eq!(no_clip, render(3, sound, false));
        assert!(energy(&no_clip[..2 * 1_000], 0) > 0.01);
    }
    assert_ne!(render(1, Hiss, false), render(2, Hiss, false));
    let layered = render(1, Hiss, true);
    assert!(energy(&layered[2 * 3_200..], 0) > 1.0);
}

#[test]
fn mp3_decodes_and_plays_offline() {
    // Generated from a mono 440 Hz sine. Text encoding keeps the fixture inspectable.
    let hex: String = include_str!("fixtures/tone.mp3.hex").lines().collect();
    let bytes: Vec<_> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    let clip = decode_mp3(Cursor::new(bytes.clone())).unwrap();
    assert_eq!((clip.channels(), clip.sample_rate()), (1, 24_000));
    assert!(clip.count() >= 2_400);

    let mut audio = SpatialAudioEngine::default();
    assert!(audio
        .preload_mp3(301, Cursor::new(b"invalid".to_vec()))
        .is_err());
    audio.preload_mp3(301, Cursor::new(bytes)).unwrap();
    audio.play_cue(cue(301)).unwrap();
    let block = audio.render_offline_stereo_block(7_200);
    assert!(tone_power(&block, 440.0) > 1_000.0);
    assert!(tone_power(&block, 440.0) > tone_power(&block, 880.0) * 100.0);
}

#[test]
fn truetype_typography_renders_antialiased_glyphs_glow_and_custom_fonts() {
    let mut canvas = VectorCanvas::new(320, 180).unwrap();
    canvas.clear([0, 0, 0, 0]);

    let faces = [
        FontFace::Monospace,
        FontFace::Sans,
        FontFace::Display,
        FontFace::DisplayBold,
        FontFace::MonospaceBold,
    ];
    for (idx, face) in faces.iter().enumerate() {
        let y = 8.0 + idx as f32 * 26.0;
        let metrics = VectorCanvas::text_metrics("STRATA 0123", *face, 16.0);
        let [mw, mh] = canvas.measure_text("STRATA 0123", *face, 16.0);
        assert!(metrics.width > 40.0 && (metrics.width - mw).abs() < 0.01);
        assert!((metrics.height - mh).abs() < 0.01);
        canvas.text([10.0, y], "STRATA 0123", *face, 16.0, [220, 245, 240, 255]);
    }

    // Verify genuine anti-aliased coverage (semi-transparent edge pixels exist, not 1-bit blocks).
    let partial_alpha_pixels = canvas
        .pixels()
        .chunks_exact(4)
        .filter(|px| px[3] > 8 && px[3] < 245)
        .count();
    assert!(
        partial_alpha_pixels > 200,
        "expected smooth anti-aliased TrueType edges, got {partial_alpha_pixels} partial-alpha pixels"
    );

    // Multi-line metrics expand height cleanly.
    let single = VectorCanvas::text_metrics("LINE A", FontFace::Display, 14.0);
    let multi = VectorCanvas::text_metrics("LINE A\nLINE B", FontFace::Display, 14.0);
    assert_eq!(multi.line_count, 2);
    assert!(multi.height > single.height * 1.8);

    // Glow text expands halo coverage beyond plain text.
    let mut plain = VectorCanvas::new(200, 60).unwrap();
    let mut glowing = VectorCanvas::new(200, 60).unwrap();
    plain.text([24.0, 20.0], "REACTOR", FontFace::DisplayBold, 18.0, [240, 250, 255, 255]);
    glowing.glow_text(
        [24.0, 20.0],
        "REACTOR",
        FontFace::DisplayBold,
        18.0,
        [240, 250, 255, 255],
        [48, 224, 210, 200],
        5.0,
    );
    let plain_lit = plain.pixels().chunks_exact(4).filter(|p| p[3] > 0).count();
    let glow_lit = glowing.pixels().chunks_exact(4).filter(|p| p[3] > 0).count();
    assert!(
        glow_lit > plain_lit * 2,
        "glow_text should paint a wider halo ({glow_lit}) than plain text ({plain_lit})"
    );

    // Runtime custom TTF registration accepts valid TTF and rejects invalid bytes.
    assert!(canvas.register_ttf(b"not a valid font".to_vec()).is_err());
    let sample_ttf = FontRegistry::embedded_ttf_bytes(FontFace::DisplayBold)
        .unwrap()
        .to_vec();
    let before_count = FontRegistry::global().custom_count();
    let custom_face = canvas.register_ttf(sample_ttf).unwrap();
    assert!(matches!(custom_face, FontFace::Custom(_)));
    assert!(FontRegistry::global().custom_count() > before_count);
    let mut custom_canvas = VectorCanvas::new(160, 48).unwrap();
    custom_canvas.text([8.0, 12.0], "CUSTOM", custom_face, 16.0, [255, 220, 80, 255]);
    assert!(custom_canvas.pixels().chunks_exact(4).filter(|p| p[3] > 20).count() > 80);
}

#[test]
fn svg_engine_and_rasterizer_render_embedded_truetype_text() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="220" height="64">
        <text x="8" y="26" font-family="Chakra Petch" font-weight="700" font-size="18" fill="white">CHASSIS OK</text>
        <text x="8" y="52" font-family="IBM Plex Mono" font-weight="500" font-size="14" fill="cyan">48.2V NOMINAL</text>
    </svg>"#;
    let direct = rasterize_svg(svg.as_bytes(), 220, 64).unwrap();
    let direct_lit = direct.data().chunks_exact(4).filter(|p| p[3] > 40).count();
    assert!(
        direct_lit > 300,
        "expected embedded TTF SVG text pixels from rasterize_svg, got {direct_lit}"
    );

    let mut engine = SvgSchematicEngine::default();
    engine.insert("hud_text", svg).unwrap();
    let cached = engine
        .rasterize("hud_text", &SchematicState::default(), 220, 64)
        .unwrap();
    let cached_lit = cached.data().chunks_exact(4).filter(|p| p[3] > 40).count();
    assert_eq!(cached_lit, direct_lit);
}

#[test]
fn aaa_vector_primitives_render_cleanly_without_panicking() {
    let mut canvas = VectorCanvas::new(640, 360).unwrap();
    canvas.clear([8, 12, 16, 255]);

    canvas.fill_rect_linear_gradient(
        Rect::from_xywh(8.0, 8.0, 120.0, 40.0).unwrap(),
        [60, 80, 100, 255],
        [20, 28, 36, 255],
    );
    canvas.fill_rect_horizontal_gradient(
        Rect::from_xywh(136.0, 8.0, 120.0, 40.0).unwrap(),
        [40, 220, 200, 255],
        [240, 120, 40, 255],
    );
    canvas.beveled_panel_styled(
        Rect::from_xywh(8.0, 56.0, 200.0, 110.0).unwrap(),
        10.0,
        [42, 52, 62, 255],
        [16, 22, 28, 255],
        [92, 112, 130, 255],
        [170, 200, 220, 180],
        [52, 226, 212, 255],
    );
    let crt_rect = Rect::from_xywh(220.0, 56.0, 180.0, 110.0).unwrap();
    canvas.crt_frame(crt_rect, [46, 58, 70, 255], [52, 226, 212, 255]);
    assert!(VectorCanvas::crt_inner_rect(crt_rect).is_some());

    canvas.keycap_badge([16.0, 178.0], "C", true, [52, 226, 212, 255]);
    canvas.keycap_badge([56.0, 178.0], "TAB", false, [246, 174, 48, 255]);

    canvas.pushbutton_backlit(
        Rect::from_xywh(16.0, 212.0, 84.0, 52.0).unwrap(),
        "ENGAGE",
        [246, 174, 48, 255],
        true,
    );
    canvas.pushbutton_backlit(
        Rect::from_xywh(108.0, 212.0, 84.0, 52.0).unwrap(),
        "WINCH",
        [64, 224, 136, 255],
        false,
    );

    canvas.analog_gauge(
        [280.0, 240.0],
        52.0,
        0.86,
        "THERMAL",
        "86%",
        [52, 226, 212, 255],
        0.80,
    );
    let stops = [
        (0.0, [44, 218, 204, 255]),
        (0.6, [246, 174, 48, 255]),
        (1.0, [240, 62, 54, 255]),
    ];
    canvas.gradient_bar(Rect::from_xywh(16.0, 280.0, 180.0, 14.0).unwrap(), 0.72, 0, &stops);
    canvas.gradient_bar(Rect::from_xywh(16.0, 302.0, 180.0, 14.0).unwrap(), 0.72, 16, &stops);

    canvas.reticle_dynamic(
        [490.0, 130.0],
        20.0,
        52.0,
        0.8,
        0.65,
        true,
        [52, 226, 212, 255],
        [248, 174, 46, 255],
    );
    canvas.graph_connector([380.0, 220.0], [560.0, 265.0], [52, 226, 212, 255], 2.0, true);
    canvas.graph_connector([380.0, 290.0], [560.0, 275.0], [248, 174, 46, 255], 1.5, false);
    canvas.glow_line([410.0, 320.0], [590.0, 320.0], [64, 224, 136, 255], 2.0, 4.0);
    canvas.glow_arc(
        ArcGeometry {
            center: [500.0, 320.0],
            radius: 26.0,
            start: -1.2,
            sweep: 2.4,
        },
        [248, 174, 46, 255],
        2.0,
        3.5,
    );

    // Confirm substantial rich color variation across the rendered canvas.
    let vibrant = canvas
        .pixels()
        .chunks_exact(4)
        .filter(|px| px[0] > 140 || px[1] > 140 || px[2] > 140)
        .count();
    assert!(vibrant > 5_000, "expected rich AAA primitive pixels, got {vibrant}");
}
