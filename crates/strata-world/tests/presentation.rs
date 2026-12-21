use strata_core::{canon_f32, DetHasher};
use strata_world::{
    presentation::{presentation_digest, PresentationState},
    wetness::{SurfaceWetness, WetnessExposure, WetnessParams},
    ReplayTape, SceneDoc, TickInputs, World,
};

#[test]
fn wetness_uses_rain_for_film_and_immersion_for_both_rates() {
    let params = WetnessParams {
        film_wet_s: 2.0,
        film_dry_s: 4.0,
        soak_wet_s: 4.0,
        soak_dry_s: 8.0,
    };
    let mut wetness = SurfaceWetness {
        film: 0.25,
        soak: 0.5,
    };
    wetness.step(
        &params,
        WetnessExposure {
            rain: 0.5,
            immersion: 0.0,
        },
        1.0,
    );
    assert_eq!((wetness.film, wetness.soak), (0.5, 0.375));

    wetness.step(
        &params,
        WetnessExposure {
            rain: 0.25,
            immersion: 0.75,
        },
        1.0,
    );
    assert_eq!((wetness.film, wetness.soak), (0.875, 0.5625));

    wetness.step(&params, WetnessExposure::default(), 2.0);
    assert_eq!((wetness.film, wetness.soak), (0.375, 0.3125));
}

#[test]
fn wetness_clamps_exposure_and_state_and_ignores_invalid_time() {
    let params = WetnessParams::new(1.0, 2.0);
    let exposure = WetnessExposure {
        rain: -1.0,
        immersion: 4.0,
    };
    let mut wetness = SurfaceWetness::default();
    wetness.step(&params, exposure, 0.5);
    assert_eq!((wetness.film, wetness.soak), (0.5, 0.25));

    let paused = wetness;
    for dt in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        wetness.step(&params, exposure, dt);
        assert_eq!(wetness, paused);
    }
    for duration in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        let invalid = WetnessParams {
            film_wet_s: duration,
            ..params
        };
        wetness.step(&invalid, exposure, 1.0);
        assert_eq!(wetness, paused);
    }

    wetness.step(&params, exposure, 10.0);
    assert_eq!((wetness.film, wetness.soak), (1.0, 1.0));
    wetness.step(&params, WetnessExposure::default(), 360.0);
    assert_eq!(wetness, SurfaceWetness::default());
}

#[test]
fn digest_covers_all_presentation_fields_in_order() {
    let state = PresentationState {
        anim_history_hash: 1,
        morph_weights: vec![0.25, 0.5],
        expression_rng_state: 2,
        wetness: SurfaceWetness {
            film: 0.75,
            soak: 1.0,
        },
        schema_digest: 3,
    };
    let digest = presentation_digest(&state);
    let mut expected = DetHasher::new();
    expected.write_u64(1);
    expected.write_u32(2);
    expected.write_u32(canon_f32(0.25));
    expected.write_u32(canon_f32(0.5));
    expected.write_u64(2);
    expected.write_u32(canon_f32(0.75));
    expected.write_u32(canon_f32(1.0));
    expected.write_u64(3);
    assert_eq!(digest, expected.finish());

    let changes: [fn(&mut PresentationState); 8] = [
        |s| s.anim_history_hash ^= 1_u64 << 63,
        |s| s.morph_weights.push(0.0),
        |s| s.morph_weights[0] = 0.75,
        |s| s.morph_weights[1] = 0.75,
        |s| s.expression_rng_state ^= 1_u64 << 63,
        |s| s.wetness.film = 0.25,
        |s| s.wetness.soak = 0.25,
        |s| s.schema_digest ^= 1_u64 << 63,
    ];
    for change in changes {
        let mut edited = state.clone();
        change(&mut edited);
        assert_ne!(presentation_digest(&edited), digest);
    }
}

#[test]
fn digest_canonicalizes_negative_zero_and_nan_payloads() {
    let first = PresentationState {
        morph_weights: vec![0.0, f32::NAN],
        wetness: SurfaceWetness {
            film: 0.0,
            soak: f32::NAN,
        },
        ..PresentationState::default()
    };
    let alternate_nan = f32::from_bits(0xffc0_0123);
    let second = PresentationState {
        morph_weights: vec![-0.0, alternate_nan],
        wetness: SurfaceWetness {
            film: -0.0,
            soak: alternate_nan,
        },
        ..PresentationState::default()
    };
    assert_eq!(presentation_digest(&first), presentation_digest(&second));
}

#[test]
fn wetness_and_presentation_keyframes_preserve_world_hash_and_replay() {
    let mut world = World::from_scene(&SceneDoc::new("presentation")).unwrap();
    let mut dry_world = World::from_scene(world.doc()).unwrap();
    let mut tape = ReplayTape::start(&world, 2);
    let mut dry_tape = tape.clone();
    assert!(tape.presentation_keyframes().is_empty());
    assert_eq!(tape.presentation_digest_at(0), None);

    let mut state = PresentationState::default();
    let initial = state.clone();
    let params = WetnessParams::new(4.0, 8.0);
    let exposure = WetnessExposure {
        rain: 0.0,
        immersion: 1.0,
    };
    let inputs = TickInputs::new();
    for _ in 0..3 {
        state.wetness.step(&params, exposure, 1.0);
        assert_ne!(state.wetness, initial.wetness);
        world.step(&inputs).unwrap();
        dry_world.step(&inputs).unwrap();
        assert_eq!(world.state_hash(), dry_world.state_hash());
        tape.record(&inputs, &world);
        dry_tape.record(&inputs, &dry_world);
    }
    tape.record_presentation(world.tick(), &state);
    tape.record_presentation(0, &initial);
    state.morph_weights.push(0.25);
    tape.record_presentation(world.tick(), &state);
    tape.finish(&world);
    dry_tape.finish(&dry_world);

    let keyframes = tape.presentation_keyframes();
    assert_eq!(keyframes.len(), 2);
    assert_eq!(keyframes[0].tick, 0);
    assert_eq!(keyframes[0].state, initial);
    assert_eq!(keyframes[1].tick, 3);
    assert_eq!(keyframes[1].state, state);
    assert_eq!(tape.presentation_digest_at(0), Some(keyframes[0].digest));
    assert_eq!(tape.presentation_digest_at(2), None);
    assert_eq!(tape.presentation_digest_at(4), None);
    assert_eq!(tape.presentation_digest_at(3), Some(keyframes[1].digest));
    assert_eq!(keyframes[1].digest, presentation_digest(&state));
    assert_ne!(keyframes[0].digest, keyframes[1].digest);

    assert!(tape.verify().ok);
    assert_eq!(tape.verify(), dry_tape.verify());
    assert_eq!(tape.keyframe_ticks(), dry_tape.keyframe_ticks());
    for tick in 0..=tape.end_tick() {
        assert_eq!(tape.hash_at(tick), dry_tape.hash_at(tick));
        assert_eq!(
            tape.seek(tick).unwrap().state_hash(),
            dry_tape.seek(tick).unwrap().state_hash(),
        );
    }
}
