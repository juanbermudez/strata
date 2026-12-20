use strata_anim::*;
use strata_core::math::abs_f32;
use strata_core::{Mat3x4, Quat, Vec3};

fn close(actual: f32, expected: f32, tolerance: f32) {
    assert!(
        abs_f32(actual - expected) <= tolerance,
        "expected {expected} ± {tolerance}, got {actual}"
    );
}

fn rig_skeleton(rest: &[JointTransform]) -> Skeleton {
    Skeleton::with_rest_bind(
        rest.iter()
            .copied()
            .enumerate()
            .map(|(i, rest_local)| JointDef {
                name: format!("joint_{i}"),
                parent: None,
                rest_local,
                inverse_bind: Mat3x4::IDENTITY,
            })
            .collect(),
        Vec::new(),
    )
    .unwrap()
}

fn switching_graph(clips: Vec<AnimClip>) -> AnimGraph {
    AnimGraph::new(clips).with_layer(AnimLayer::new(
        "base",
        vec![
            AnimState::clip("start", 0).with_transition(
                1,
                vec![TransitionCondition::Trigger("next".into())],
                1.0,
            ),
            AnimState::clip("end", 1),
        ],
    ))
}

#[test]
fn empty_morph_rig_preserves_output_events_and_state_hashes() {
    let skeleton = rig_skeleton(&[JointTransform::IDENTITY]);
    let graph = switching_graph(vec![
        AnimClip::new("start", 1.0, true).with_event(0.75, "marker", 1),
        AnimClip::new("end", 1.0, false)
            .with_track(AnimTrack::new(JointId(0)).with_translation(0.0, Vec3::new(2.0, 0.0, 0.0)))
            .with_event(1.0, "end_marker", 2),
    ]);
    let mut legacy = AnimGraphInstance::new(&graph, &skeleton).unwrap();
    let mut with_morphs = legacy.clone();
    let mut weights = MorphWeights(vec![7.0; 4]);
    let mut event_payloads = Vec::new();
    let mut transitions = 0;
    for (tick, dt) in [0.5, 0.75, 0.25, 0.5, 0.5, 0.5].into_iter().enumerate() {
        if tick == 2 {
            legacy.fire_trigger("next");
            with_morphs.fire_trigger("next");
        }
        let a = legacy.step(&graph, &skeleton, dt);
        let b =
            with_morphs.step_with_morphs(&graph, &skeleton, &MorphRig::default(), dt, &mut weights);
        assert_eq!(a, b);
        assert_eq!(legacy.state_hash(), with_morphs.state_hash());
        assert!(weights.0.is_empty());
        transitions += usize::from(a.transitioned);
        event_payloads.extend(a.events.into_iter().map(|event| event.payload_i32));
    }
    assert_eq!(transitions, 1);
    assert_eq!(event_payloads, [1, 2]);
}

fn track(interp: Interpolation, times: Vec<f32>, values: Vec<f32>) -> MorphTrack {
    MorphTrack {
        target: 0,
        interp,
        times,
        values,
    }
}

#[test]
fn morph_tracks_sample_step_linear_and_hermite_triplets() {
    let step = track(
        Interpolation::Step,
        vec![1.0, 3.0, 4.0],
        vec![0.0, 1.0, 2.0],
    );
    assert_eq!(step.sample(-1.0), Some(0.0));
    assert_eq!(step.sample(2.99), Some(0.0));
    assert_eq!(step.sample(3.0), Some(1.0));
    assert_eq!(step.sample(4.5), Some(2.0));

    let linear = track(Interpolation::Linear, vec![1.0, 3.0], vec![0.0, 1.0]);
    assert_eq!(linear.sample(2.0), Some(0.5));

    let cubic = track(
        Interpolation::CubicSpline,
        vec![1.0, 3.0],
        vec![12.0, 0.0, 2.0, -1.0, 1.0, -20.0],
    );
    assert_eq!(cubic.sample(1.0), Some(0.0));
    assert_eq!(cubic.sample(2.0), Some(1.25));
    assert_eq!(cubic.sample(3.0), Some(1.0));
    assert_eq!(cubic.sample(f32::NAN), None);
    assert_eq!(
        track(Interpolation::CubicSpline, vec![1.0], vec![0.0]).sample(1.0),
        None
    );
    assert_eq!(MorphWeights::with_target_count(5).0, [0.0; 8]);
}

#[test]
fn morph_transition_matches_value_velocity_and_acceleration_at_both_ends() {
    let skeleton = rig_skeleton(&[JointTransform::IDENTITY]);
    let graph = switching_graph(vec![
        AnimClip::new("a", 2.0, false),
        AnimClip::new("b", 2.0, false),
    ]);
    let morphs = MorphRig {
        target_names: vec!["shape".into()],
        clip_tracks: vec![
            vec![track(
                Interpolation::CubicSpline,
                vec![0.0, 2.0],
                vec![0.3, 0.25, 0.3, 0.7, 1.25, 0.7],
            )],
            vec![track(
                Interpolation::CubicSpline,
                vec![0.0, 2.0],
                vec![-0.15, 0.75, -0.15, 0.05, 0.65, 0.05],
            )],
        ],
    };
    let mut instance = AnimGraphInstance::new(&graph, &skeleton).unwrap();
    let mut weights = MorphWeights(vec![4.0; 8]);
    let step = |instance: &mut AnimGraphInstance, weights: &mut MorphWeights, dt| {
        let output = instance.step_with_morphs(&graph, &skeleton, &morphs, dt, weights);
        assert_eq!(
            weights.0[1..]
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>(),
            [0; 3]
        );
        (weights.0[0], output.transitioned)
    };
    let outgoing = step(&mut instance, &mut weights, 0.25).0;
    instance.fire_trigger("next");
    let (start, switched) = step(&mut instance, &mut weights, 0.0);
    assert!(switched);
    close(outgoing, 0.33125, 1e-6);
    close(start, outgoing, 1e-6);

    let h = 1.0 / 64.0;
    let mut start_samples = [start; 4];
    for sample in &mut start_samples[1..] {
        *sample = step(&mut instance, &mut weights, h).0;
    }
    let left_of_end = step(&mut instance, &mut weights, 1.0 - 6.0 * h).0;
    let end_samples = [
        left_of_end,
        step(&mut instance, &mut weights, h).0,
        step(&mut instance, &mut weights, h).0,
        step(&mut instance, &mut weights, h).0,
    ];
    let [a, b, c, d] = start_samples;
    close((-3.0 * a + 4.0 * b - c) / (2.0 * h), 0.35, 0.003);
    close((2.0 * a - 5.0 * b + 4.0 * c - d) / (h * h), 0.2, 0.06);
    let [a, b, c, d] = end_samples;
    close(d, 0.65, 1e-6);
    close((3.0 * d - 4.0 * c + b) / (2.0 * h), -0.05, 0.003);
    close((2.0 * d - 5.0 * c + 4.0 * b - a) / (h * h), 0.1, 0.06);
    let after = step(&mut instance, &mut weights, h).0;
    close(
        after,
        0.75 - 0.15 * (1.0 + h) + 0.05 * (1.0 + h) * (1.0 + h),
        1e-6,
    );
}

#[test]
fn morphs_share_blend_space_phase_and_layer_weights() {
    let skeleton = rig_skeleton(&[JointTransform::IDENTITY]);
    let graph = AnimGraph::new(vec![
        AnimClip::new("left", 2.0, true),
        AnimClip::new("right", 4.0, true),
        AnimClip::new("overlay", 1.0, false),
    ])
    .with_layer(AnimLayer::new(
        "base",
        vec![AnimState::blend_1d(
            "blend",
            BlendSpace1D::new(
                "mix",
                vec![
                    BlendSample1D {
                        threshold: 0.0,
                        clip: 0,
                    },
                    BlendSample1D {
                        threshold: 1.0,
                        clip: 1,
                    },
                ],
            ),
        )],
    ))
    .with_layer(
        AnimLayer::new("add", vec![AnimState::clip("add", 2)])
            .with_mask(BoneMask::uniform(1, 0.0))
            .with_blend_mode(LayerBlendMode::Additive, 0.5),
    )
    .with_layer(
        AnimLayer::new("override", vec![AnimState::clip("override", 2)])
            .with_blend_mode(LayerBlendMode::Override, 0.5),
    );
    let morphs = MorphRig {
        target_names: vec!["shape".into()],
        clip_tracks: vec![
            vec![track(Interpolation::Linear, vec![0.0, 2.0], vec![0.0, 1.0])],
            vec![track(Interpolation::Linear, vec![0.0, 4.0], vec![0.0, 2.0])],
            vec![track(Interpolation::Step, vec![0.0], vec![0.5])],
        ],
    };
    let mut instance = AnimGraphInstance::new(&graph, &skeleton).unwrap();
    instance.set_float("mix", 0.5);
    let mut weights = MorphWeights::default();
    instance.step_with_morphs(&graph, &skeleton, &morphs, 0.75, &mut weights);
    assert_eq!(weights.0, [0.5625, 0.0, 0.0, 0.0]);
}

#[test]
fn twist_extracts_only_axial_rotation_and_composes_onto_rest() {
    let x = Vec3::new(1.0, 0.0, 0.0);
    let z = Vec3::new(0.0, 0.0, 1.0);
    let rest = [
        JointTransform::IDENTITY,
        JointTransform::from_translation_rotation(
            Vec3::new(0.0, 2.0, 0.0),
            Quat::from_axis_angle(x, 0.6),
        ),
    ];
    let source = Quat::from_axis_angle(x, 0.9) * Quat::from_axis_angle(z, 1.2);
    for fraction in [-0.2, 0.0, 0.5, 1.0, 1.2] {
        let mut pose = rest;
        pose[0].rotation = source;
        pose[1].rotation = Quat::IDENTITY;
        let link = TwistLink {
            source: JointId(0),
            target: JointId(1),
            axis_local: z.scale(5.0),
            fraction,
        };
        apply_twist_links(&[link], &rest, &mut pose);
        let expected = rest[1].rotation * Quat::from_axis_angle(z, 1.2 * fraction.clamp(0.0, 1.0));
        close(abs_f32(quat_dot(pose[1].rotation, expected)), 1.0, 2e-6);
        assert_eq!(pose[0].rotation, source);
        assert_eq!(pose[1].translation, rest[1].translation);
    }

    let skeleton = rig_skeleton(&rest);
    let graph = AnimGraph::new(vec![AnimClip::new("rotate", 1.0, false)
        .with_track(AnimTrack::new(JointId(0)).with_rotation(0.0, source))])
    .with_layer(AnimLayer::new("base", vec![AnimState::clip("rotate", 0)]))
    .with_twist_links(vec![TwistLink {
        source: JointId(0),
        target: JointId(1),
        axis_local: z,
        fraction: 0.5,
    }]);
    let output = AnimGraphInstance::new(&graph, &skeleton)
        .unwrap()
        .step(&graph, &skeleton, 0.1);
    let target = JointTransform {
        rotation: rest[1].rotation * Quat::from_axis_angle(z, 0.6),
        ..rest[1]
    };
    close(
        mat3x4_max_abs_diff(&output.model_pose.joints[1], &target.to_mat3x4()),
        0.0,
        2e-6,
    );
}

#[test]
fn correctives_use_compact_angular_distance_and_clamp_after_id_ordered_sum() {
    let driver = |id, target, gain, wrinkle_zone| CorrectiveDriver {
        id,
        joints: vec![(JointId(0), Quat::IDENTITY), (JointId(1), Quat::IDENTITY)],
        radius_rad: 1.0,
        target,
        gain,
        wrinkle_zone: Some(wrinkle_zone),
    };
    let response = driver(0, 0, 0.8, 0);
    let q = Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), 0.5);
    for (locals, expected) in [
        ([Quat::IDENTITY, Quat::IDENTITY], 0.8),
        ([q, quat_neg(q)], 0.2),
        (
            [Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), 1.2), q],
            0.0,
        ),
    ] {
        let mut weights = MorphWeights::with_target_count(1);
        let mut wrinkles = [0.0; 4];
        evaluate_correctives(
            std::slice::from_ref(&response),
            &locals,
            &mut weights,
            &mut wrinkles,
        );
        close(weights.0[0], expected, 3e-4);
        assert_eq!(weights.0[0], wrinkles[0]);
    }

    let mut drivers = vec![
        driver(30, 0, 0.25, 0),
        driver(20, 0, -1e8, 0),
        driver(10, 0, 1e8, 0),
        driver(50, 1, 2.0, 1),
        driver(40, 2, -2.0, 2),
    ];
    for _ in 0..2 {
        let mut weights = MorphWeights(vec![0.0, 0.0, 0.5, 0.0]);
        let mut wrinkles = [0.0, 0.0, 0.5, 1.5];
        evaluate_correctives(&drivers, &[Quat::IDENTITY; 2], &mut weights, &mut wrinkles);
        assert_eq!(weights.0, [0.25, 1.0, 0.0, 0.0]);
        assert_eq!(wrinkles, [0.25, 1.0, 0.0, 1.0]);
        drivers.reverse();
    }
}

#[test]
fn joint_bounds_union_affine_boxes_and_inflate_on_each_axis() {
    let palette = SkinningPalette {
        matrices: vec![
            Mat3x4([-2.0, 1.0, 0.0, 4.0, 0.0, 0.0, 3.0, 1.0, 0.0, 1.0, 0.0, -2.0]),
            JointTransform::from_translation(Vec3::new(-4.0, 3.0, 0.0)).to_mat3x4(),
        ],
    };
    let bounds = [
        JointBound {
            center: Vec3::new(1.0, 2.0, -1.0),
            radius: 4.0,
            half_extent: Vec3::new(1.0, 2.0, 0.5),
        },
        JointBound {
            center: Vec3::ZERO,
            radius: 1.0,
            half_extent: Vec3::ZERO,
        },
    ];
    assert_eq!(
        conservative_bounds(&palette, &bounds, 0.5, 0.25),
        Some(Aabb {
            min: Vec3::new(-5.75, -4.25, -2.75),
            max: Vec3::new(8.75, 4.75, 2.75)
        })
    );
    assert_eq!(conservative_bounds(&palette, &bounds[..1], 0.0, 0.0), None);
}

#[test]
fn clip_bank_round_trips_modes_tangents_loop_flags_and_events() {
    let mut track = AnimTrack::new(JointId(3))
        .with_translation(0.0, Vec3::ZERO)
        .with_translation(2.0, Vec3::new(2.0, 0.0, 0.0))
        .with_rotation(0.0, Quat::IDENTITY)
        .with_rotation(2.0, Quat::new(0.0, 0.0, 1.0, 0.0))
        .with_scale(0.0, Vec3::new(1.0, 1.0, 1.0))
        .with_scale(2.0, Vec3::new(3.0, 2.0, 1.0));
    track.translation_interpolation = ChannelInterpolation::CubicSpline(vec![
        SplineTangents {
            incoming: Vec3::new(9.0, 0.0, 0.0),
            outgoing: Vec3::new(2.0, 0.0, 0.0),
        },
        SplineTangents {
            incoming: Vec3::ZERO,
            outgoing: Vec3::new(-5.0, 0.0, 0.0),
        },
    ]);
    track.rotation_interpolation = ChannelInterpolation::Step;
    let mut cubic_rotation = AnimTrack::new(JointId(7))
        .with_rotation(0.0, Quat::IDENTITY)
        .with_rotation(2.0, Quat::IDENTITY);
    let zero = Quat::new(0.0, 0.0, 0.0, 0.0);
    cubic_rotation.rotation_interpolation = ChannelInterpolation::CubicSpline(vec![
        SplineTangents {
            incoming: zero,
            outgoing: Quat::new(0.0, 0.0, 4.0, 0.0),
        },
        SplineTangents {
            incoming: zero,
            outgoing: zero,
        },
    ]);
    let bank = ClipBankV1 {
        clips: vec![
            AnimClip::new("loop", 2.0, true)
                .with_track(track)
                .with_track(cubic_rotation)
                .with_event(1.0, "wrap", -3)
                .with_event(0.5, "a", 4)
                .with_event(0.5, "b", 5),
            AnimClip::new("once", 0.25, false).with_event(1.0, "last", 1),
        ],
        digest: 42,
    };
    let bytes = encode_bank(&bank).unwrap();
    assert_eq!(&bytes[..8], b"CLP1\x02\x00\x00\x00");
    let decoded = decode_bank(&bytes).unwrap();
    assert_eq!(decoded.clips, bank.clips);
    assert_ne!(decoded.digest, bank.digest);
    assert_eq!(encode_bank(&decoded).unwrap(), bytes);
    let mut sample = JointTransform::IDENTITY;
    decoded.clips[0].tracks[0].sample_into(1.0, &mut sample);
    assert_eq!(sample.translation, Vec3::new(1.5, 0.0, 0.0));
    assert_eq!(sample.rotation, Quat::IDENTITY);
    assert_eq!(sample.scale, Vec3::new(2.0, 1.5, 1.0));
    decoded.clips[0].tracks[1].sample_into(1.0, &mut sample);
    let diagonal = strata_core::math::sqrt_f32(0.5);
    close(sample.rotation.z, diagonal, 1e-6);
    close(sample.rotation.w, diagonal, 1e-6);

    for end in 0..bytes.len() {
        assert!(matches!(
            decode_bank(&bytes[..end]),
            Err(ClipBankError::Malformed(_))
        ));
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(matches!(
        decode_bank(&trailing),
        Err(ClipBankError::Malformed(_))
    ));
    let mut bad_interp = bytes.clone();
    bad_interp[27] = 0xff;
    assert!(matches!(
        decode_bank(&bad_interp),
        Err(ClipBankError::Malformed(_))
    ));
    let mut bad_count = bytes;
    bad_count[4..8].fill(0xff);
    assert!(matches!(
        decode_bank(&bad_count),
        Err(ClipBankError::Malformed(_))
    ));
}

#[test]
fn clip_digest_canonicalizes_signed_zero_and_nan_payloads() {
    let make_bank = |zero, nan| ClipBankV1 {
        clips: vec![AnimClip::new("shape", 1.0, false).with_track(
            AnimTrack::new(JointId(0)).with_translation(zero, Vec3::new(nan, zero, 2.0)),
        )],
        digest: 0,
    };
    let a = encode_bank(&make_bank(0.0, f32::from_bits(0x7fc0_0010))).unwrap();
    let b = encode_bank(&make_bank(-0.0, f32::from_bits(0xffc0_0001))).unwrap();
    assert_ne!(a, b);
    assert_eq!(
        decode_bank(&a).unwrap().digest,
        decode_bank(&b).unwrap().digest
    );
    let c = encode_bank(&make_bank(0.5, f32::NAN)).unwrap();
    assert_ne!(
        decode_bank(&a).unwrap().digest,
        decode_bank(&c).unwrap().digest
    );
}
