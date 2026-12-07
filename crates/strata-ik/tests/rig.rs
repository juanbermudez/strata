use strata_core::{Quat, Vec3};
use strata_ik::*;
use strata_physics::{ObstacleRegistry, TerrainField, FIXED_SUBSTEP_SECONDS};

const RIG: LegRigSpec = LegRigSpec {
    hip_fwd_m: 0.18,
    hip_up_m: -0.42,
    hip_lat_m: 1.18,
    l1_thigh_m: 2.65,
    l2_shin_m: 3.35,
    sole_offset_m: 1.12,
    stand_waist_y_m: 6.504643,
    crouch_drop_m: 1.45,
    pole_mode: 0,
    stance_bias_fwd_m: 0.36,
    foot_radius_m: 0.65,
    toe_front_len_m: 0.95,
    toe_back_len_m: 0.85,
    max_step_height_m: 1.45,
    max_stride_reach_m: 2.65,
};
const UP: Vec3 = Vec3::new(0.0, 1.0, 0.0);
const FORWARD: Vec3 = Vec3::new(1.0, 0.0, 0.0);

#[test]
fn sprint_at_42_kph_keeps_all_support_coordinates_locked() {
    let terrain = TerrainField::new_flat(0., 400., -12., 12.);
    let obstacles = ObstacleRegistry::new();
    let mut gait = BipedalGaitState::default();
    let speed = 42.0 / 3.6;
    let mut transitions = 0;
    let mut transfer_seen = false;
    let mut max_slip = 0.0f32;
    let mut max_span = 0.0f32;
    gait.reset_standing(34., 0., 0., &RIG, &terrain, &obstacles);
    for frame in 1..=360 {
        let previous = gait.legs;
        let x = 34. + frame as f32 * speed / 60.;
        let event = gait.step(
            x,
            0.,
            speed,
            0.,
            0.,
            0.,
            0.8,
            40.,
            0.,
            0.,
            false,
            1. / 60.,
            &RIG,
            &terrain,
            &obstacles,
        );
        transitions += usize::from(event.planted.is_some());
        for (i, (past, now)) in previous.into_iter().zip(gait.legs).enumerate() {
            transfer_seen |= now.mode == FootMode::PreSwingTransfer;
            if past.mode.support_load() > 0. && now.mode.support_load() > 0. {
                max_slip = max_slip.max(past.world_pos.dist(now.world_pos));
            }
            let hip_z = if i == 0 {
                RIG.hip_lat_m
            } else {
                -RIG.hip_lat_m
            };
            let hip = Vec3::new(x + RIG.hip_fwd_m, now.world_pos.y, hip_z);
            max_span = max_span.max(hip.dist(now.world_pos));
        }
    }
    assert!(transitions > 12 && transfer_seen);
    assert!(max_slip < 1e-4, "{max_slip}");
    assert!(max_span < 3.45, "{max_span}");
}

#[test]
fn changing_terrain_does_not_slide_or_resample_a_planted_anchor() {
    let mut terrain = TerrainField::new_flat(0., 255., -8., 8.);
    let obstacles = ObstacleRegistry::new();
    let mut gait = BipedalGaitState::default();
    gait.reset_standing(34., 0., 0., &RIG, &terrain, &obstacles);
    let foot = gait.legs[0].world_pos;
    terrain.stamp_crater(foot.x, foot.z, 2., 0.8);
    assert!(terrain.sample_height(foot.x, foot.z) < foot.y - 0.6);
    gait.step(
        34.,
        0.,
        0.,
        0.,
        0.,
        0.,
        1.,
        40.,
        0.,
        0.,
        false,
        1. / 60.,
        &RIG,
        &terrain,
        &obstacles,
    );
    assert_eq!(gait.legs[0].mode, FootMode::Planted);
    assert_eq!(gait.legs[0].world_pos, foot);
}

#[test]
fn reverse_joint_bends_backward_and_bones_keep_their_length() {
    let hip = Vec3::new(0., 5.5, 0.);
    let right = Vec3::new(0., 0., 1.);
    for z in [-0.1, -0.001, 0., 0.001, 0.1] {
        let leg = solve_analytical_leg_3d(
            hip,
            Vec3::new(0., 0., z),
            UP,
            FORWARD,
            right,
            0.,
            0.,
            0.,
            0.,
            0.,
            Vec3::ZERO,
            &RIG,
        );
        let axis = (leg.ankle_gl - hip).normalize_or_zero();
        assert!((leg.knee_gl - hip).project_onto_plane(axis).dot(FORWARD) < -0.1);
        assert!((leg.knee_gl.dist(hip) - RIG.l1_thigh_m).abs() < 1e-5);
        assert!((leg.ankle_gl.dist(leg.knee_gl) - RIG.l2_shin_m).abs() < 1e-5);
    }
    let chain = solve_two_link(Vec3::ZERO, Vec3::new(0., -12., 0.), UP, right, 2., 3.);
    assert_eq!(chain.end, Vec3::new(0., -5., 0.));
    assert_eq!(chain.knee, Vec3::new(0., -2., 0.));
    assert_eq!(chain.bend, right);
    let folded = solve_two_link(Vec3::ZERO, Vec3::ZERO, -FORWARD, right, 2., 2.);
    assert_eq!(folded.end, Vec3::ZERO);
    assert_eq!(folded.knee, -FORWARD.scale(2.));
    let one_link = solve_two_link(Vec3::ZERO, UP, FORWARD, right, 0., 2.);
    assert_eq!(one_link.end, UP.scale(2.));
    assert_eq!(one_link.knee, Vec3::ZERO);
}

#[test]
fn four_leg_groups_alternate_and_leave_the_opposing_pair_locked() {
    let terrain = TerrainField::new_flat(0., 160., -12., 12.);
    let obstacles = ObstacleRegistry::new();
    let layout = FootLayout {
        offsets: [(1., 1.), (1., -1.), (-1., 1.), (-1., -1.)],
        second_group: [false, true, true, false],
    };
    let mut gait = MultiLegGaitState::<4>::default();
    gait.reset(5., 0., 0., &terrain, &obstacles, &layout, &RIG);
    let mut groups_seen = [false; 2];
    for tick in 0..240 {
        let past = gait;
        gait.step(
            5. + tick as f32 * 0.04,
            0.,
            2.4,
            0.,
            0.,
            false,
            1. / 60.,
            &terrain,
            &obstacles,
            &layout,
            &RIG,
        );
        for (i, mode) in gait.modes.iter().enumerate() {
            if *mode == FootMode::Swinging {
                groups_seen[usize::from(layout.second_group[i])] = true;
            }
            if mode.support_load() > 0. && past.modes[i].support_load() > 0. {
                assert_eq!(gait.feet[i], past.feet[i]);
            }
        }
        assert!(
            gait.modes
                .iter()
                .filter(|mode| mode.support_load() > 0.)
                .count()
                >= 2
        );
    }
    assert_eq!(groups_seen, [true, true]);
}

#[test]
fn airborne_tether_applies_after_ground_projection_and_brace_precedes_landing() {
    let terrain = TerrainField::new_flat(0., 255., -8., 8.);
    let obstacles = ObstacleRegistry::new();
    let mut foot = FootState {
        world_pos: Vec3::new(0., -30., 0.),
        ..FootState::default()
    };
    let hip = Vec3::new(4., 8., 0.);
    let limit = (RIG.l1_thigh_m + RIG.l2_shin_m) * 0.94;
    for vy in [4., -5.] {
        for _ in 0..120 {
            step_airborne_leg(
                &mut foot,
                hip,
                FORWARD,
                0.,
                5.5,
                vy,
                &RIG,
                FIXED_SUBSTEP_SECONDS,
                &terrain,
                &obstacles,
            );
            assert_eq!(foot.mode, FootMode::Airborne);
            assert!(hip.dist(foot.world_pos) <= limit + 1e-5);
        }
        if vy > 0. {
            assert!(foot.foot_pitch < -0.3 && hip.dist(foot.world_pos) < 4.);
        } else {
            assert!(foot.foot_pitch > 0.2 && hip.dist(foot.world_pos) > 5.);
        }
    }
    let mut suspension = ChassisSuspension::default();
    suspension.land(-8.0);
    assert!((suspension.landing_compression - 8.0 / 9.5).abs() < 1e-6);
    for _ in 0..12 {
        suspension.step(FIXED_SUBSTEP_SECONDS, &[], SuspensionConfig::default());
    }
    assert!(suspension.heave < -0.1);
    for _ in 0..360 {
        suspension.step(FIXED_SUBSTEP_SECONDS, &[], SuspensionConfig::default());
    }
    assert!(suspension.heave.abs() < 0.001);
}

#[test]
fn support_plane_couples_chassis_axes_and_piston_matches_the_socket_span() {
    let contacts =
        [(1., 1.), (1., -1.), (-1., 1.), (-1., -1.)].map(|(forward, lateral)| SuspensionContact {
            forward,
            lateral,
            height: 0.4 + 0.2 * forward - 0.1 * lateral,
            load: 1.,
        });
    let mut suspension = ChassisSuspension::default();
    for _ in 0..240 {
        suspension.step(
            FIXED_SUBSTEP_SECONDS,
            &contacts,
            SuspensionConfig::default(),
        );
    }
    assert!((suspension.heave - 0.4).abs() < 0.001);
    assert!((suspension.pitch - 0.2).abs() < 0.001);
    assert!((suspension.roll + 0.1).abs() < 0.001);

    let a = Vec3::new(1., 2., 3.);
    let b = Vec3::new(0.4, 3., 4.);
    let piston = PistonSocket::between(a, b, 0.2);
    assert!(piston.transform.transform_point(UP.scale(-0.5)).dist(a) < 1e-5);
    assert!(piston.transform.transform_point(UP.scale(0.5)).dist(b) < 1e-5);

    let mut foot = FootState {
        world_pos: a,
        ..FootState::default()
    };
    let anchor = SupportAnchor::new((1, 2), &foot, Vec3::ZERO, Quat::IDENTITY);
    assert!(!anchor.update((1, 3), &mut foot, b, Quat::IDENTITY));
    assert_eq!(foot.world_pos, a);
    assert!(anchor.update((1, 2), &mut foot, b, Quat::IDENTITY));
    assert_eq!(foot.world_pos, a + b);
}
