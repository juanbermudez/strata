//! Behavioral proofs for skeletons, clips, blend spaces, masks and inertialization.

use core::f32::consts::FRAC_PI_2;
use strata_anim::*;
use strata_core::math::abs_f32;
use strata_core::{DetHasher, Mat3x4, Quat, Vec3};

const DT: f32 = 1.0 / 60.0;

fn joint(name: &str, parent: Option<u16>, t: Vec3) -> JointDef {
    JointDef {
        name: name.into(),
        parent: parent.map(JointId),
        rest_local: JointTransform::from_translation(t),
        inverse_bind: Mat3x4::IDENTITY,
    }
}

const PELVIS: u16 = 1;
const SPINE: u16 = 2;
const CHEST: u16 = 3;
const HEAD: u16 = 4;
const ARM_L: u16 = 5;
const ARM_R: u16 = 7;
const HAND_R: u16 = 8;
const THIGH_L: u16 = 9;
const THIGH_R: u16 = 11;

fn biped() -> Skeleton {
    let joints = vec![
        joint("root", None, Vec3::ZERO),
        joint("pelvis", Some(0), Vec3::new(0.0, 1.0, 0.0)),
        joint("spine", Some(PELVIS), Vec3::new(0.0, 0.2, 0.0)),
        joint("chest", Some(SPINE), Vec3::new(0.0, 0.3, 0.0)),
        joint("head", Some(CHEST), Vec3::new(0.0, 0.4, 0.0)),
        joint("arm_l", Some(CHEST), Vec3::new(0.2, 0.25, 0.0)),
        joint("hand_l", Some(ARM_L), Vec3::new(0.5, 0.0, 0.0)),
        joint("arm_r", Some(CHEST), Vec3::new(-0.2, 0.25, 0.0)),
        joint("hand_r", Some(ARM_R), Vec3::new(-0.5, 0.0, 0.0)),
        joint("thigh_l", Some(PELVIS), Vec3::new(0.1, -0.1, 0.0)),
        joint("shin_l", Some(THIGH_L), Vec3::new(0.0, -0.45, 0.0)),
        joint("thigh_r", Some(PELVIS), Vec3::new(-0.1, -0.1, 0.0)),
        joint("shin_r", Some(THIGH_R), Vec3::new(0.0, -0.45, 0.0)),
    ];
    let sockets = vec![
        BoneSocket {
            name: "grip_r".into(),
            joint: JointId(HAND_R),
            local_offset: JointTransform::from_translation_rotation(
                Vec3::new(-0.1, 0.0, 0.05),
                Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), 0.5),
            ),
        },
        BoneSocket {
            name: "head_cam".into(),
            joint: JointId(HEAD),
            local_offset: JointTransform::from_translation(Vec3::new(0.0, 0.1, 0.08)),
        },
    ];
    Skeleton::with_rest_bind(joints, sockets).expect("valid biped")
}

fn rot(axis: Vec3, angle: f32) -> Quat {
    Quat::from_axis_angle(axis, angle)
}

fn vclose(a: Vec3, b: Vec3, eps: f32) -> bool {
    abs_f32(a.x - b.x) < eps && abs_f32(a.y - b.y) < eps && abs_f32(a.z - b.z) < eps
}

/// Worst translation distance / rotation angle between two local poses.
fn pose_gap(a: &[JointTransform], b: &[JointTransform]) -> (f32, f32) {
    let mut t = 0.0f32;
    let mut r = 0.0f32;
    for (x, y) in a.iter().zip(b) {
        t = t.max(x.translation.dist(y.translation));
        r = r.max(quat_angle_between(x.rotation, y.rotation));
    }
    (t, r)
}

fn static_clip(name: &str, tracks: Vec<AnimTrack>) -> AnimClip {
    tracks
        .into_iter()
        .fold(AnimClip::new(name, 1.0, true), |c, t| c.with_track(t))
}

#[test]
fn rest_pose_times_inverse_bind_is_identity_palette() {
    let sk = biped();
    let model = sk.model_pose(&sk.rest_pose());
    let palette = sk.skinning_palette(&model);
    assert_eq!(palette.matrices.len(), sk.joint_count());
    for m in &palette.matrices {
        assert!(mat3x4_max_abs_diff(m, &Mat3x4::IDENTITY) < 1e-5, "{m:?}");
    }
    assert!(!WGSL_SKINNING_SNIPPET.is_empty());
    assert!(WGSL_SKINNING_SNIPPET.contains("vec4<u32>"));

    // Topology validation.
    let bad = vec![
        joint("a", Some(1), Vec3::ZERO),
        joint("b", None, Vec3::ZERO),
    ];
    assert_eq!(
        Skeleton::new(bad, vec![]),
        Err(SkeletonError::ParentNotBeforeChild {
            joint: 0,
            parent: 1
        })
    );
    let too_many: Vec<JointDef> = (0..=MAX_JOINTS)
        .map(|i| joint(&format!("j{i}"), None, Vec3::ZERO))
        .collect();
    assert!(matches!(
        Skeleton::new(too_many, vec![]),
        Err(SkeletonError::TooManyJoints { .. })
    ));
}

#[test]
fn child_inherits_parent_rotation_and_sockets_track_bones() {
    let sk = biped();
    let mut local = sk.rest_pose();
    let r = rot(Vec3::new(0.0, 0.0, 1.0), FRAC_PI_2);
    local.joints[SPINE as usize].rotation = r;
    let model = sk.model_pose(&local);

    let spine_pos = Vec3::new(0.0, 1.2, 0.0);
    let head_expected = spine_pos + r.rotate_vec3(Vec3::new(0.0, 0.7, 0.0));
    let head = mat3x4_translation(&model.joints[HEAD as usize]);
    assert!(vclose(head, head_expected, 1e-4), "{head:?}");
    assert!(vclose(head, Vec3::new(-0.7, 1.2, 0.0), 1e-4));

    // Hand inherits the spine rotation through chest and arm.
    let hand_offset =
        Vec3::new(0.0, 0.3, 0.0) + Vec3::new(-0.2, 0.25, 0.0) + Vec3::new(-0.5, 0.0, 0.0);
    let hand_expected = spine_pos + r.rotate_vec3(hand_offset);
    let hand_m = model.joints[HAND_R as usize];
    assert!(vclose(mat3x4_translation(&hand_m), hand_expected, 1e-4));
    let x_axis = hand_m.transform_dir(Vec3::new(1.0, 0.0, 0.0));
    assert!(vclose(x_axis, Vec3::new(0.0, 1.0, 0.0), 1e-4), "{x_axis:?}");

    // Socket rides on the hand: model(hand) * offset.
    let sock = sk.socket_transform(&model, "grip_r").expect("socket");
    let s_off = Vec3::new(-0.1, 0.0, 0.05);
    let sock_expected = hand_expected + r.rotate_vec3(s_off);
    assert!(vclose(mat3x4_translation(&sock), sock_expected, 1e-4));
    let sock_rot = r * rot(Vec3::new(1.0, 0.0, 0.0), 0.5);
    let probe = Vec3::new(0.3, -0.2, 0.9);
    assert!(vclose(
        sock.transform_dir(probe),
        sock_rot.rotate_vec3(probe),
        1e-4
    ));

    let cam = sk.socket_transform(&model, "head_cam").expect("cam");
    let cam_expected = head_expected + r.rotate_vec3(Vec3::new(0.0, 0.1, 0.08));
    assert!(vclose(mat3x4_translation(&cam), cam_expected, 1e-4));
    assert!(sk.socket_transform(&model, "missing").is_none());

    // Legs are untouched by the spine rotation.
    let rest_model = sk.model_pose(&sk.rest_pose());
    assert_eq!(
        model.joints[THIGH_L as usize],
        rest_model.joints[THIGH_L as usize]
    );

    // Skinning a bind-space vertex on the hand moves it with the hand.
    let palette = sk.skinning_palette(&model);
    let bind_vertex = Vec3::new(-0.7, 1.75, 0.0); // hand_r bind position
    let skinned = palette.matrices[HAND_R as usize].transform_point(bind_vertex);
    assert!(vclose(skinned, hand_expected, 1e-4), "{skinned:?}");
}

#[test]
fn looping_clip_fires_each_event_exactly_once_per_cycle() {
    let clip = AnimClip::new("cycle", 0.8, true)
        .with_event(0.25, "footstep", 7)
        .with_event(0.0, "cycle_start", 1);

    // Direct window queries.
    let names = |v: Vec<AnimClipEvent>| v.into_iter().map(|e| e.event_name).collect::<Vec<_>>();
    assert_eq!(names(clip.collect_events_in_window(0.0, 2.4)).len(), 6);
    // Wrapped window (prev after curr) crosses only the cycle boundary.
    assert_eq!(
        names(clip.collect_events_in_window(0.7, 0.1)),
        vec!["cycle_start"]
    );
    assert_eq!(
        names(clip.collect_events_in_window(0.1, 0.25)),
        vec!["footstep"]
    );
    assert!(clip.collect_events_in_window(0.3, 0.3).is_empty());

    // Through the graph with a step that does not divide the duration.
    let sk = biped();
    let graph = AnimGraph::new(vec![clip.clone()])
        .with_layer(AnimLayer::new("base", vec![AnimState::clip("loop", 0)]));
    let mut inst = AnimGraphInstance::new(&graph, &sk).unwrap();
    let mut fired = Vec::new();
    for _ in 0..600 {
        let out = inst.step(&graph, &sk, DT);
        for e in out.events {
            assert!(e.payload_i32 == 7 || e.payload_i32 == 1);
            fired.push(e.event_name);
        }
    }
    // 10 s / 0.8 s = 12.5 cycles: 13 starts and 13 footsteps, strictly alternating.
    assert_eq!(fired.len(), 26, "{fired:?}");
    for (i, name) in fired.iter().enumerate() {
        let want = if i % 2 == 0 {
            "cycle_start"
        } else {
            "footstep"
        };
        assert_eq!(name, want);
    }

    // Non-looping clips fire end events once and stop.
    let once = AnimClip::new("once", 1.0, false).with_event(1.0, "end", 0);
    assert_eq!(once.collect_events_in_window(0.5, 1.5).len(), 1);
    assert!(once.collect_events_in_window(1.0, 2.0).is_empty());
}

fn pelvis_z_clip(name: &str, duration: f32, z: f32) -> AnimClip {
    AnimClip::new(name, duration, true)
        .with_track(AnimTrack::new(JointId(PELVIS)).with_translation(0.0, Vec3::new(0.0, 1.0, z)))
}

#[test]
fn blend_space_1d_interpolates_idle_walk_run_smoothly() {
    let sk = biped();
    let clips = vec![
        pelvis_z_clip("idle", 1.0, 0.0),
        pelvis_z_clip("walk", 0.8, 1.0),
        pelvis_z_clip("run", 0.6, 2.0),
    ];
    let space = BlendSpace1D::new(
        "speed",
        vec![
            BlendSample1D {
                threshold: 0.0,
                clip: 0,
            },
            BlendSample1D {
                threshold: 1.5,
                clip: 1,
            },
            BlendSample1D {
                threshold: 4.0,
                clip: 2,
            },
        ],
    );
    let graph = AnimGraph::new(clips).with_layer(AnimLayer::new(
        "loco",
        vec![AnimState::blend_1d("move", space)],
    ));
    let mut inst = AnimGraphInstance::new(&graph, &sk).unwrap();

    let expected = |s: f32| -> f32 {
        if s <= 0.0 {
            0.0
        } else if s <= 1.5 {
            s / 1.5
        } else if s <= 4.0 {
            1.0 + (s - 1.5) / 2.5
        } else {
            2.0
        }
    };
    let mut prev_z = None;
    for i in 0..=100 {
        let speed = i as f32 * 0.05;
        inst.set_float("speed", speed);
        let out = inst.step(&graph, &sk, DT);
        let z = out.local_pose.joints[PELVIS as usize].translation.z;
        assert!(abs_f32(z - expected(speed)) < 1e-5, "speed {speed}: {z}");
        if let Some(p) = prev_z {
            let step: f32 = z - p;
            assert!(
                (-1e-6..=0.05 / 1.5 + 1e-5).contains(&step),
                "jump at {speed}"
            );
        }
        prev_z = Some(z);
    }
    for (speed, z) in [(0.75, 0.5), (1.5, 1.0), (2.75, 1.5), (9.0, 2.0)] {
        inst.set_float("speed", speed);
        let out = inst.step(&graph, &sk, DT);
        assert!(abs_f32(out.local_pose.joints[PELVIS as usize].translation.z - z) < 1e-5);
    }
}

#[test]
fn inertialization_removes_pop_and_converges_to_target() {
    let sk = biped();
    let x = Vec3::new(1.0, 0.0, 0.0);
    // Source: a gentle looping sway so the outgoing pose has velocity.
    let sway = AnimClip::new("sway", 2.0, true)
        .with_track(
            AnimTrack::new(JointId(SPINE))
                .with_rotation(0.0, rot(x, -0.2))
                .with_rotation(1.0, rot(x, 0.2))
                .with_rotation(2.0, rot(x, -0.2)),
        )
        .with_track(
            AnimTrack::new(JointId(PELVIS))
                .with_translation(0.0, Vec3::new(0.0, 1.0, 0.0))
                .with_translation(1.0, Vec3::new(0.0, 1.0, 0.2))
                .with_translation(2.0, Vec3::new(0.0, 1.0, 0.0)),
        );
    let crouch = static_clip(
        "crouch",
        vec![
            AnimTrack::new(JointId(SPINE)).with_rotation(0.0, rot(x, 1.2)),
            AnimTrack::new(JointId(PELVIS)).with_translation(0.0, Vec3::new(0.0, 0.6, 0.35)),
            AnimTrack::new(JointId(ARM_R)).with_rotation(0.0, rot(Vec3::new(0.0, 0.0, 1.0), -1.0)),
        ],
    );
    let blend = 0.3;
    let graph = AnimGraph::new(vec![sway, crouch.clone()]).with_layer(AnimLayer::new(
        "base",
        vec![
            AnimState::clip("stand", 0).with_transition(
                1,
                vec![TransitionCondition::BoolIs {
                    param: "crouch".into(),
                    value: true,
                }],
                blend,
            ),
            AnimState::clip("crouch", 1),
        ],
    ));
    let mut inst = AnimGraphInstance::new(&graph, &sk).unwrap();
    let mut last = Vec::new();
    for _ in 0..30 {
        last = inst.step(&graph, &sk, DT).local_pose.joints;
    }

    let mut target = sk.rest_locals();
    crouch.sample(0.0, &sk.rest_locals(), &mut target);
    let (snap_t, snap_r) = pose_gap(&last, &target);
    assert!(snap_r > 1.0 && snap_t > 0.3, "a hard cut would pop");

    inst.set_bool("crouch", true);
    let out = inst.step(&graph, &sk, DT);
    assert!(out.transitioned);
    assert_eq!(out.active_state, "crouch");
    assert!(inst.is_inertializing(0));
    let (t0, r0) = pose_gap(&out.local_pose.joints, &last);
    assert!(t0 < 1e-4 && r0 < 1e-3, "pop at t=0+: {t0} m, {r0} rad");

    // Smooth: no frame-to-frame jump while the offset decays.
    let mut prev = out.local_pose.joints;
    let mut frames = 0;
    while inst.is_inertializing(0) {
        let o = inst.step(&graph, &sk, DT);
        let (dt_t, dt_r) = pose_gap(&o.local_pose.joints, &prev);
        assert!(dt_t < 0.06 && dt_r < 0.2, "jump {dt_t} {dt_r}");
        prev = o.local_pose.joints;
        frames += 1;
        assert!(frames <= 20, "must finish within blend duration");
    }
    assert!(frames as f32 * DT >= blend - DT);
    let (tf, rf) = pose_gap(&prev, &target);
    assert!(tf < 1e-5 && rf < 1e-3, "converged: {tf} {rf}");
    let o = inst.step(&graph, &sk, DT);
    let (tf, rf) = pose_gap(&o.local_pose.joints, &target);
    assert!(tf < 1e-5 && rf < 1e-3);
}

#[test]
fn upper_body_mask_overrides_spine_and_arms_only() {
    let sk = biped();
    let x = Vec3::new(1.0, 0.0, 0.0);
    let z = Vec3::new(0.0, 0.0, 1.0);
    let legs = static_clip(
        "stride",
        vec![
            AnimTrack::new(JointId(THIGH_L)).with_rotation(0.0, rot(x, 0.5)),
            AnimTrack::new(JointId(THIGH_R)).with_rotation(0.0, rot(x, -0.5)),
            AnimTrack::new(JointId(PELVIS)).with_translation(0.0, Vec3::new(0.0, 0.95, 0.1)),
        ],
    );
    let upper = static_clip(
        "reach",
        vec![
            AnimTrack::new(JointId(SPINE)).with_rotation(0.0, rot(Vec3::new(0.0, 1.0, 0.0), 0.35)),
            AnimTrack::new(JointId(ARM_L)).with_rotation(0.0, rot(z, 0.8)),
            AnimTrack::new(JointId(ARM_R)).with_rotation(0.0, rot(z, -0.8)),
            // Leg keys on the upper layer must be masked out.
            AnimTrack::new(JointId(THIGH_L)).with_rotation(0.0, rot(x, 1.5)),
            AnimTrack::new(JointId(PELVIS)).with_translation(0.0, Vec3::new(0.0, 3.0, 0.0)),
        ],
    );
    let mask = BoneMask::from_subtree(&sk, JointId(SPINE), 1.0);
    assert_eq!(mask.weight(SPINE as usize), 1.0);
    assert_eq!(mask.weight(HAND_R as usize), 1.0);
    assert_eq!(mask.weight(PELVIS as usize), 0.0);
    assert_eq!(mask.weight(THIGH_L as usize), 0.0);

    let base_only = AnimGraph::new(vec![legs.clone()])
        .with_layer(AnimLayer::new("legs", vec![AnimState::clip("stride", 0)]));
    let layered = AnimGraph::new(vec![legs, upper.clone()])
        .with_layer(AnimLayer::new("legs", vec![AnimState::clip("stride", 0)]))
        .with_layer(AnimLayer::new("upper", vec![AnimState::clip("reach", 1)]).with_mask(mask));

    let mut a = AnimGraphInstance::new(&base_only, &sk).unwrap();
    let mut b = AnimGraphInstance::new(&layered, &sk).unwrap();
    let pa = a.step(&base_only, &sk, DT).local_pose.joints;
    let out = b.step(&layered, &sk, DT);
    let pb = &out.local_pose.joints;
    assert_eq!(
        out.layer_states,
        vec!["stride".to_string(), "reach".to_string()]
    );

    for j in [
        0usize,
        PELVIS as usize,
        THIGH_L as usize,
        10,
        THIGH_R as usize,
        12,
    ] {
        assert_eq!(pb[j], pa[j], "lower body joint {j} disturbed");
    }
    let mut up = sk.rest_locals();
    upper.sample(0.0, &sk.rest_locals(), &mut up);
    for j in [SPINE, CHEST, HEAD, ARM_L, 6, ARM_R, HAND_R] {
        let j = j as usize;
        assert!(
            quat_angle_between(pb[j].rotation, up[j].rotation) < 1e-4,
            "joint {j}"
        );
        assert!(vclose(pb[j].translation, up[j].translation, 1e-6));
    }

    // Half weight lands halfway on masked joints only.
    b.set_layer_weight(1, 0.5);
    let half = b.step(&layered, &sk, DT).local_pose.joints;
    let want = quat_angle_between(pa[ARM_L as usize].rotation, up[ARM_L as usize].rotation) * 0.5;
    let got = quat_angle_between(pa[ARM_L as usize].rotation, half[ARM_L as usize].rotation);
    assert!(abs_f32(got - want) < 1e-3);
    assert_eq!(half[THIGH_L as usize], pa[THIGH_L as usize]);
}

fn scripted_run() -> (Vec<u64>, u64, u32) {
    let sk = biped();
    let x = Vec3::new(1.0, 0.0, 0.0);
    let clips = vec![
        pelvis_z_clip("idle", 1.0, 0.0).with_event(0.5, "breath", 1),
        pelvis_z_clip("walk", 0.8, 1.0)
            .with_track(
                AnimTrack::new(JointId(THIGH_L))
                    .with_rotation(0.0, rot(x, -0.4))
                    .with_rotation(0.4, rot(x, 0.4))
                    .with_rotation(0.8, rot(x, -0.4)),
            )
            .with_event(0.0, "step_l", 0)
            .with_event(0.5, "step_r", 1),
        pelvis_z_clip("run", 0.6, 2.0),
        static_clip(
            "wave",
            vec![AnimTrack::new(JointId(ARM_R)).with_rotation(0.0, rot(x, 1.0))],
        ),
        AnimClip::new("jump", 0.5, false)
            .with_track(
                AnimTrack::new(JointId(PELVIS))
                    .with_translation(0.0, Vec3::new(0.0, 1.0, 0.0))
                    .with_translation(0.25, Vec3::new(0.0, 1.6, 0.0))
                    .with_translation(0.5, Vec3::new(0.0, 1.0, 0.0)),
            )
            .with_event(1.0, "land", 2),
    ];
    let space = BlendSpace1D::new(
        "speed",
        vec![
            BlendSample1D {
                threshold: 0.0,
                clip: 0,
            },
            BlendSample1D {
                threshold: 1.5,
                clip: 1,
            },
            BlendSample1D {
                threshold: 4.0,
                clip: 2,
            },
        ],
    );
    let graph = AnimGraph::new(clips)
        .with_layer(AnimLayer::new(
            "base",
            vec![
                AnimState::blend_1d("move", space).with_transition(
                    1,
                    vec![TransitionCondition::Trigger("jump".into())],
                    0.15,
                ),
                AnimState::clip("jump", 4).with_transition(
                    0,
                    vec![TransitionCondition::ExitTime(1.0)],
                    0.2,
                ),
            ],
        ))
        .with_layer(
            AnimLayer::new("upper", vec![AnimState::clip("wave", 3)])
                .with_mask(BoneMask::from_subtree(&sk, JointId(SPINE), 1.0))
                .with_blend_mode(LayerBlendMode::Additive, 0.0),
        );
    let mut inst = AnimGraphInstance::new(&graph, &sk).unwrap();
    let mut hashes = Vec::new();
    let mut digest = DetHasher::new();
    let mut transitions = 0;
    for tick in 0..240u32 {
        inst.set_float("speed", (tick as f32 * 0.03) % 5.0);
        if tick % 70 == 35 {
            inst.fire_trigger("jump");
        }
        if tick == 100 {
            inst.set_layer_weight(1, 0.7);
        }
        let out = inst.step(&graph, &sk, DT);
        transitions += out.transitioned as u32;
        out.palette.hash_into(&mut digest);
        for e in &out.events {
            hash_str(&mut digest, &e.event_name);
            digest.write_u32(e.payload_i32 as u32);
        }
        hashes.push(inst.state_hash());
    }
    (hashes, digest.finish(), transitions)
}

#[test]
fn two_runs_produce_bit_identical_digests() {
    let (h1, d1, t1) = scripted_run();
    let (h2, d2, t2) = scripted_run();
    assert_eq!(h1, h2);
    assert_eq!(d1, d2);
    assert_eq!(t1, t2);
    // Jump triggers and exit-time returns were exercised (3 jumps, 3 returns).
    assert_eq!(t1, 6);
    // State actually evolves tick to tick.
    let distinct: std::collections::BTreeSet<u64> = h1.iter().copied().collect();
    assert!(distinct.len() > 200);
}
