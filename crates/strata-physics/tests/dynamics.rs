use strata_core::{Bitboard64, FxEventRing, Planar8x8, Quat, Vec3, Volumetric4x4x4};
use strata_physics::*;

fn flat() -> TerrainField {
    TerrainField::new_flat(0.0, 255.0, -7.5, 7.5)
}

#[test]
fn terrain_sweep_finds_narrow_ridge_and_interior_bilinear_crest() {
    let mut terrain = flat();
    terrain.height_mm[23] = 3000;
    terrain.height_mm[23 + TERRAIN_NX] = 3000;
    let (t, point, normal) = terrain
        .sweep_segment(Vec3::new(0.0, 1.0, -7.0), Vec3::new(120.0, 1.0, -7.0))
        .unwrap();
    assert!((t * 120.0 - (22.0 + 1.0 / 3.0)).abs() < 0.0001);
    assert!((point.y - 1.0).abs() < 0.001);
    assert!(normal.x < 0.0 && normal.y > 0.0);

    let mut terrain = flat();
    terrain.height_mm[1] = 4000;
    terrain.height_mm[TERRAIN_NX] = 4000;
    let a = Vec3::new(0.0, 1.5, -7.5);
    let b = Vec3::new(1.0, 1.5, -6.5);
    assert!((terrain.sweep_segment(a, b).unwrap().0 - 0.25).abs() < 1e-5);
    let up = Vec3::new(0.0, 0.6, 0.0);
    assert!(terrain.sweep_segment(a + up, b + up).is_none());
}

#[test]
fn open_grid_terrain_sweeps_diagonally_across_both_axes() {
    let mut terrain = TerrainField::new_grid(0.0, 320.0, -160.0, 160.0, 128, 128);
    terrain.populate_from_fn(|x, z| {
        let dx = (x - 160.0) / 48.0;
        let dz = (z - 20.0) / 48.0;
        6.0 * (-(dx * dx + dz * dz)).exp()
    });
    assert!((terrain.sample_height(160.0, 20.0) - 6.0).abs() < 0.02);
    let hit = terrain
        .sweep_segment(Vec3::new(60.0, 3.0, -80.0), Vec3::new(260.0, 3.0, 120.0))
        .expect("diagonal ray through hill peak must intersect");
    assert!((hit.1.y - 3.0).abs() < 0.05, "hit={hit:?}");
    assert!(hit.2.y > 0.7 && hit.2.x < 0.0 && hit.2.z < 0.0, "normal={:?}", hit.2);
}

#[test]
fn crater_rim_is_swept_and_material_is_opaque() {
    let mut terrain = flat();
    terrain.material_at = |_, _| 167;
    let generation = terrain.dirty_gen;
    terrain.stamp_crater(43.0, 0.0, 1.0, 0.8);
    assert_eq!(terrain.dirty_gen, generation + 1);
    assert!(terrain.sample_height(43.0, 0.0) < -0.79);
    let hit = terrain
        .sweep_segment(Vec3::new(0.0, 0.1, 0.0), Vec3::new(120.0, 0.1, 0.0))
        .unwrap();
    assert!((41.8..42.2).contains(&hit.1.x));
    assert_eq!(terrain.sample_terrain(hit.1.x, hit.1.z).material, 167);
}

#[test]
fn one_cell_volume_has_zero_tunneling_and_a_stable_entry_normal() {
    let bb = Bitboard64::<Volumetric4x4x4>::from_bits(
        1 << Bitboard64::<Volumetric4x4x4>::bit_index_3d(1, 2, 2),
    );
    let obb = HitboxObb::new(11, 0, 0.0, 0.0, 0.0, 2.0, 2.0, 2.0, 0.0);
    let a = Vec3::new(-800.0, 0.5, 0.5);
    let b = Vec3::new(800.0, 0.5, 0.5);
    let hit = obb
        .raycast_occupied(bb, a, b, Vec3::ZERO, Quat::IDENTITY, 402, 177)
        .unwrap();
    assert_eq!(hit.cell, [1, 2, 2]);
    assert_eq!((hit.body_id, hit.material, hit.hit.zone), (402, 177, 11));
    assert!((hit.hit.t - 799.0 / 1600.0).abs() < 1e-6);
    assert_eq!(hit.hit.normal_sim, Vec3::new(-1.0, 0.0, 0.0));
    assert!(obb
        .raycast_occupied(
            Bitboard64::<Volumetric4x4x4>::empty(),
            a,
            b,
            Vec3::ZERO,
            Quat::IDENTITY,
            402,
            177
        )
        .is_none());
    assert_eq!(
        voxel_hit(bb, Vec3::new(1.5, 2.5, 2.5), Vec3::new(3.0, 2.5, 2.5))
            .unwrap()
            .t,
        0.0
    );
}

#[test]
fn planar_zero_depth_hits_occupied_seam_in_rotated_frame() {
    let mut board = Bitboard64::<Planar8x8>::empty();
    board.set(4, 4);
    let obb = HitboxObb::new(2, 0, 0., 0., 0., 4., 4., 0., 0.);
    let rotation = Quat::from_axis_angle(Vec3::new(0., 1., 0.), 0.5);
    let origin = Vec3::new(2., 3., 4.);
    let world = |point| origin + rotation.rotate_vec3(point);
    let hit = obb
        .raycast_occupied(
            board,
            world(Vec3::new(0.4, 0.4, -10.)),
            world(Vec3::new(0.4, 0.4, 10.)),
            origin,
            rotation,
            77,
            4,
        )
        .unwrap();
    assert_eq!(hit.cell, [4, 4, 0]);
    assert!((hit.hit.t - 0.5).abs() < 1e-6);
    assert!(
        hit.hit
            .normal_sim
            .dot(rotation.rotate_vec3(Vec3::new(0., 0., -1.)))
            > 0.999
    );
}

fn obstacle(id: u32, x: f32, height: f32) -> ObstacleRecord {
    ObstacleRecord::new(
        id,
        76,
        157,
        0,
        Vec3::new(x, 0., 0.),
        0.25,
        height,
        3.0,
        0.,
        0.,
        0.,
        0,
    )
}

#[test]
fn capsule_slides_at_first_wall_and_foot_steps_over_low_top() {
    let mut registry = ObstacleRegistry::new();
    let terrain = flat();
    let rubble = ObstacleRecord {
        half_extents: Vec3::new(0.8, 0.68, 3.0),
        ..obstacle(17, 2., 0.68)
    };
    registry.push(rubble);
    registry.push(obstacle(25, 8., 3.));
    registry.push(obstacle(12, 8., 3.));
    assert_eq!(rubble.collision(0.75), ObstacleCollision::SteppableTop);
    assert_eq!(
        registry.records[1].collision(0.75),
        ObstacleCollision::SolidBlocker
    );
    let support = registry.sample_surface(&terrain, 2.0, 0.0, 0.5, 0.75);
    assert!((support.height_m - 0.68).abs() < 1e-6);
    assert_eq!((support.material, support.is_obstacle), (157, true));

    let moved = registry.sweep_capsule_slide(
        Vec3::new(0., 1.0, -2.),
        Vec3::new(16., 0., 4.),
        0.4,
        0.45,
        0.75,
    );
    let hit = moved.contacts[0].unwrap();
    assert_eq!(registry.records[hit.obstacle_idx].id, 12);
    assert!(moved.contacts[1].is_none());
    assert!((moved.position.x - 7.3).abs() < 0.001, "{moved:?}");
    assert!((moved.position.z - 2.0).abs() < 1e-5);
    assert_eq!(moved.remaining, Vec3::ZERO);
}

fn bodies(distance: f32) -> (TowBody, TowBody) {
    let tower = TowBody {
        key: TowBodyKey {
            id: 1,
            generation: 1,
        },
        mass_kg: 40_000.,
        position: Vec3::ZERO,
        velocity: Vec3::ZERO,
        socket_offset: Vec3::ZERO,
        ground: None,
    };
    let payload = TowBody {
        key: TowBodyKey {
            id: 2,
            generation: 1,
        },
        mass_kg: 100_000.,
        position: Vec3::new(distance, 0., 0.),
        ..tower
    };
    (tower, payload)
}

#[test]
fn tow_slack_clutch_and_free_momentum_conservation() {
    let (mut a, mut b) = bodies(9.0);
    let mut link = TowConstraint::new(TowConfig {
        rated_force_n: 1_000_000.0,
        ..TowConfig::default()
    })
    .unwrap();
    let mut events = TowEventBuf::<8>::new();
    assert!(link.latch(&a, &b, 10.0));
    b.velocity.x = 1.0;
    link.step_2x120hz(&mut a, &mut b, TowerDriveIntent::default(), &mut events);
    assert_eq!(link.state.state, TowLinkState::Slack);
    assert!(events.as_slice().is_empty());
    assert_eq!(a.velocity.x, 0.);
    assert_eq!(b.velocity.x, 1.);

    b.position.x = 10.6;
    for _ in 0..8 {
        events.clear();
        link.step_2x120hz(&mut a, &mut b, TowerDriveIntent::default(), &mut events);
        let momentum = a.mass_kg * a.velocity.x + b.mass_kg * b.velocity.x;
        assert!((momentum - 100_000.).abs() < 0.2);
    }
    assert!(link.state.rest_len_m > 10.0);
    assert!(a.velocity.x > 0.);
    assert!(b.velocity.x < 1.);
}

#[test]
fn tow_coulomb_friction_and_generation_safe_release() {
    let (mut a, mut b) = bodies(10.02);
    b.ground = Some(TowGround {
        static_friction: 0.3,
        kinetic_friction: 0.2,
        viscous_drag: 1.0,
        normal: Vec3::new(0., 1., 0.),
    });
    let config = TowConfig {
        rated_force_n: 2_000_000.,
        ..TowConfig::default()
    };
    let mut link = TowConstraint::new(config).unwrap();
    let mut events = TowEventBuf::<8>::new();
    link.latch(&a, &b, 10.0);
    link.step_2x120hz(&mut a, &mut b, TowerDriveIntent::default(), &mut events);
    assert_eq!(b.velocity, Vec3::ZERO);
    assert!(!link.state.towed_slip);

    b.position.x = 10.5;
    link.step_2x120hz(&mut a, &mut b, TowerDriveIntent::default(), &mut events);
    assert!(b.velocity.x < 0. && link.state.towed_slip);
    let previous = a.position;
    b.key.generation += 1;
    link.step_120hz(&mut a, &mut b, TowerDriveIntent::default(), &mut events);
    assert_eq!(a.position, previous);
    assert_eq!(link.state.state, TowLinkState::None);
    assert!(matches!(events.as_slice().last(), Some(TowEvent::Released)));
}

#[test]
fn tow_snaps_on_overload_or_accumulated_fatigue() {
    let config = TowConfig {
        rated_force_n: 100_000.,
        max_drum_length_m: 10.,
        ..TowConfig::default()
    };
    for (distance, prior_fatigue) in [(11.0, 0.0), (10.08, 0.9999)] {
        let (mut a, mut b) = bodies(distance);
        let mut link = TowConstraint::new(config).unwrap();
        let mut events = TowEventBuf::<8>::new();
        link.latch(&a, &b, 10.0);
        link.state.fatigue_01 = prior_fatigue;
        link.step_2x120hz(&mut a, &mut b, TowerDriveIntent::default(), &mut events);
        assert_eq!(link.state.state, TowLinkState::Snapped);
        assert!(matches!(events.as_slice(), [TowEvent::Snap { .. }]));
        assert_eq!((a.velocity, b.velocity), (Vec3::ZERO, Vec3::ZERO));
    }
}

#[test]
fn debris_spins_bounces_sleeps_and_wakes_when_the_support_changes() {
    let mut terrain = flat();
    let mut pool = DebrisPool::<1>::new();
    let mut events = FxEventRing::<8>::new();
    pool.spawn(
        22,
        Vec3::new(20., 1.5, 0.),
        Vec3::new(0.8, -4., 0.),
        Vec3::new(2., 0., 0.),
        1.,
        0.35,
        8.,
        false,
    );
    assert_eq!(pool.active_count, 1);
    for _ in 0..120 {
        pool.step_with_materials(FIXED_SUBSTEP_SECONDS, &terrain, &mut events, 36, |_| {
            DebrisSurface::default()
        });
        if !events.as_slice().is_empty() {
            break;
        }
    }
    assert!(pool.bodies[0].vel.y > 0.0);
    assert_ne!(pool.bodies[0].rot, Quat::IDENTITY);
    assert_eq!(events.as_slice()[0].kind, 36);
    for _ in 0..360 {
        pool.step(FIXED_SUBSTEP_SECONDS, &terrain, &mut events, 36);
    }
    let settled = pool.bodies[0];
    assert!(settled.is_sleeping(&terrain));
    pool.step(FIXED_SUBSTEP_SECONDS, &terrain, &mut events, 36);
    assert_eq!(pool.bodies[0].rot, settled.rot);
    terrain.stamp_crater(settled.pos.x, settled.pos.z, 1.0, 0.5);
    pool.step(FIXED_SUBSTEP_SECONDS, &terrain, &mut events, 36);
    assert!(pool.bodies[0].pos.y < settled.pos.y);
}

#[test]
fn impulse_helpers_respect_mass_direction_and_nonreversing_brake() {
    let integrator = ImpulseIntegrator::new(2.).unwrap();
    let mut velocity = Vec3::ZERO;
    integrator.burst(&mut velocity, Vec3::new(10., 0., 0.), 6.);
    integrator.recoil(&mut velocity, Vec3::new(1., 0., 0.), 2.);
    integrator.jump(&mut velocity, Vec3::new(0., 1., 0.), 4.);
    assert_eq!(velocity, Vec3::new(2., 2., 0.));
    integrator.retro_brake(&mut velocity, Vec3::new(0., 1., 0.), 20.);
    assert_eq!(velocity, Vec3::new(2., 0., 0.));
}
