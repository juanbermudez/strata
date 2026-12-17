use strata_core::{DetHasher, Vec3};
use strata_physics::*;

// ---------------------------------------------------------------------------
// Rigid bodies
// ---------------------------------------------------------------------------

const GRAVITY: Vec3 = Vec3::new(0.0, -9.81, 0.0);
const DT: f32 = 1.0 / 120.0;

fn dynamic(inv_mass: f32, restitution: f32) -> BodyKind3D {
    BodyKind3D::Dynamic {
        inv_mass,
        restitution,
        friction: 0.6,
    }
}

fn scene_bodies() -> Vec<RigidBody3D> {
    let mut bodies = vec![
        RigidBody3D::new(
            BodyId(1),
            BodyKind3D::Static,
            Vec3::new(0.0, -0.5, 0.0),
            ColliderShape3D::Aabb {
                half_extents: Vec3::new(20.0, 0.5, 20.0),
            },
        ),
        RigidBody3D::new(
            BodyId(2),
            BodyKind3D::Static,
            Vec3::new(3.0, 0.25, 0.0),
            ColliderShape3D::Obb {
                half_extents: Vec3::new(0.5, 0.25, 0.5),
                yaw: 0.4,
            },
        ),
    ];
    for i in 0..6u32 {
        let x = i as f32 * 0.55 - 1.2;
        let shape = match i % 3 {
            0 => ColliderShape3D::Sphere { radius: 0.25 },
            1 => ColliderShape3D::Aabb {
                half_extents: Vec3::new(0.2, 0.2, 0.2),
            },
            _ => ColliderShape3D::CapsuleY {
                half_segment: 0.2,
                radius: 0.2,
            },
        };
        let mut b = RigidBody3D::new(
            BodyId(10 + i),
            dynamic(1.0 + i as f32 * 0.25, 0.3),
            Vec3::new(x, 1.0 + i as f32 * 0.4, 0.05 * i as f32),
            shape,
        );
        b.velocity = Vec3::new(0.4 - 0.15 * i as f32, 0.0, 0.1);
        bodies.push(b);
    }
    // A stacked pair and a fast sphere aimed at the yaw box.
    bodies.push(RigidBody3D::new(
        BodyId(20),
        dynamic(0.5, 0.0),
        Vec3::new(-4.0, 0.3, 0.0),
        ColliderShape3D::Aabb {
            half_extents: Vec3::new(0.3, 0.3, 0.3),
        },
    ));
    bodies.push(RigidBody3D::new(
        BodyId(21),
        dynamic(0.5, 0.0),
        Vec3::new(-4.0, 0.92, 0.0),
        ColliderShape3D::Aabb {
            half_extents: Vec3::new(0.3, 0.3, 0.3),
        },
    ));
    let mut fast = RigidBody3D::new(
        BodyId(22),
        dynamic(2.0, 0.5),
        Vec3::new(1.5, 0.6, 0.0),
        ColliderShape3D::Sphere { radius: 0.2 },
    );
    fast.velocity = Vec3::new(4.0, 0.0, 0.0);
    bodies.push(fast);
    // Trigger volume spanning the drop zone.
    let mut zone = RigidBody3D::new(
        BodyId(100),
        BodyKind3D::Static,
        Vec3::new(0.0, 1.0, 0.0),
        ColliderShape3D::Aabb {
            half_extents: Vec3::new(2.0, 0.5, 2.0),
        },
    );
    zone.is_trigger = true;
    bodies.push(zone);
    bodies
}

fn build(reverse: bool) -> PhysicsWorld3D {
    let mut bodies = scene_bodies();
    if reverse {
        bodies.reverse();
    }
    let mut world = PhysicsWorld3D::new();
    for b in bodies {
        world.upsert_body(b).unwrap();
    }
    world
}

#[test]
fn rigid_world_two_runs_are_bit_exact_with_contacts_and_triggers() {
    let mut a = build(false);
    let mut b = build(true);
    assert_eq!(a.state_hash(), b.state_hash());
    let (mut contacts, mut triggers) = (0usize, 0usize);
    for _ in 0..360 {
        let ra = a.step(DT, GRAVITY, 8);
        let rb = b.step(DT, GRAVITY, 8);
        assert_eq!(ra, rb);
        let mut ha = DetHasher::new();
        let mut hb = DetHasher::new();
        a.hash_into(&mut ha);
        b.hash_into(&mut hb);
        assert_eq!(ha.finish(), hb.finish());
        for pair in ra.contacts.windows(2) {
            assert!((pair[0].body_a, pair[0].body_b) <= (pair[1].body_a, pair[1].body_b));
        }
        for c in &ra.contacts {
            assert!(c.body_a < c.body_b);
        }
        contacts += ra.contacts.len();
        triggers += ra.triggers.len();
    }
    assert!(contacts > 100, "contacts {contacts}");
    assert!(triggers > 10, "triggers {triggers}");
    // Everything came to rest on or above the ground instead of tunnelling.
    for body in a.bodies() {
        if body.kind.is_dynamic() {
            let (min, _) = body.aabb();
            assert!(min.y > -0.02, "{:?} sank to {}", body.id, min.y);
        }
    }
    let top = a.body(BodyId(21)).unwrap();
    assert!(
        (top.position.y - 0.9).abs() < 0.03,
        "stack top {}",
        top.position.y
    );
}

#[test]
fn trigger_overlap_reports_without_impulse() {
    let mut world = PhysicsWorld3D::new();
    let mut zone = RigidBody3D::new(
        BodyId(7),
        BodyKind3D::Static,
        Vec3::ZERO,
        ColliderShape3D::Sphere { radius: 1.0 },
    );
    zone.is_trigger = true;
    world.upsert_body(zone).unwrap();
    let mut actor = RigidBody3D::new(
        BodyId(3),
        dynamic(1.0, 0.0),
        Vec3::new(0.5, 0.0, 0.0),
        ColliderShape3D::CapsuleY {
            half_segment: 0.4,
            radius: 0.2,
        },
    );
    actor.velocity = Vec3::new(1.0, 0.0, 0.0);
    world.upsert_body(actor).unwrap();
    let report = world.step(DT, GRAVITY, 4);
    assert_eq!(
        report.triggers,
        vec![TriggerOverlap3D {
            trigger_id: BodyId(7),
            other_id: BodyId(3),
        }]
    );
    assert!(report.contacts.is_empty());
    let v = world.body(BodyId(3)).unwrap().velocity;
    assert_eq!(v, Vec3::new(1.0, GRAVITY.y * DT, 0.0));
    assert!(world.remove_body(BodyId(7)).is_some());
    assert!(world.step(DT, GRAVITY, 4).triggers.is_empty());
}

#[test]
fn upsert_rejects_invalid_bodies_and_replaces_by_id() {
    let mut world = PhysicsWorld3D::new();
    let sphere = RigidBody3D::new(
        BodyId(1),
        dynamic(1.0, 0.0),
        Vec3::ZERO,
        ColliderShape3D::Sphere { radius: 0.5 },
    );
    world.upsert_body(sphere).unwrap();
    let mut moved = sphere;
    moved.position = Vec3::new(1.0, 2.0, 3.0);
    world.upsert_body(moved).unwrap();
    assert_eq!(world.bodies().len(), 1);
    assert_eq!(world.body(BodyId(1)).unwrap().position, moved.position);
    let mut bad = sphere;
    bad.position.x = f32::NAN;
    assert_eq!(world.upsert_body(bad), Err(RigidBodyError::NonFinite));
    bad = sphere;
    bad.shape = ColliderShape3D::Sphere { radius: -1.0 };
    assert_eq!(world.upsert_body(bad), Err(RigidBodyError::InvalidShape));
    bad = sphere;
    bad.kind = dynamic(0.0, 0.0);
    assert_eq!(world.upsert_body(bad), Err(RigidBodyError::InvalidMaterial));
}

#[test]
fn bouncing_sphere_keeps_restitution_above_threshold() {
    let mut world = PhysicsWorld3D::new();
    world
        .upsert_body(RigidBody3D::new(
            BodyId(1),
            BodyKind3D::Static,
            Vec3::new(0.0, -0.5, 0.0),
            ColliderShape3D::Aabb {
                half_extents: Vec3::new(5.0, 0.5, 5.0),
            },
        ))
        .unwrap();
    let mut ball = RigidBody3D::new(
        BodyId(2),
        dynamic(1.0, 0.8),
        Vec3::new(0.0, 0.255, 0.0),
        ColliderShape3D::Sphere { radius: 0.25 },
    );
    ball.velocity = Vec3::new(0.0, -5.0, 0.0);
    world.upsert_body(ball).unwrap();
    world.step(DT, GRAVITY, 8);
    world.step(DT, GRAVITY, 8);
    let v = world.body(BodyId(2)).unwrap().velocity;
    assert!(v.y > 3.5 && v.y < 4.3, "rebound {}", v.y);
}

// ---------------------------------------------------------------------------
// Character motor
// ---------------------------------------------------------------------------

const MOTOR_DT: f32 = 1.0 / 60.0;
const SKIN: f32 = 0.001;
const FLOOR_ID: u32 = 1;

fn config() -> CharacterMotorConfig {
    CharacterMotorConfig {
        half_segment: 0.5,
        radius: 0.3,
        max_slope_cos: 0.643,
        step_height: 0.3,
        ground_snap: 0.2,
        skin_width: SKIN,
    }
}

/// Box occupying `x0..x1`, `y0..y0 + height`, `|z| <= half_z`.
fn block(id: u32, x0: f32, x1: f32, y0: f32, height: f32, half_z: f32) -> ObstacleRecord {
    let center = Vec3::new((x0 + x1) * 0.5, y0, 0.0);
    ObstacleRecord::new(
        id,
        0,
        0,
        0,
        center,
        (x1 - x0) * 0.5,
        height,
        half_z,
        0.0,
        0.0,
        1.0,
        0,
    )
}

fn world_with(extra: &[ObstacleRecord]) -> ObstacleRegistry {
    let mut reg = ObstacleRegistry::new();
    reg.push(block(FLOOR_ID, -50.0, 50.0, -1.0, 1.0, 50.0))
        .unwrap();
    for &o in extra {
        reg.push(o).unwrap();
    }
    reg
}

/// Capsule centre whose foot rests `foot` metres above the floor at `x`.
fn actor_at(x: f32, foot: f32) -> Vec3 {
    let c = config();
    Vec3::new(x, foot + c.half_segment + c.radius, 0.0)
}

fn foot_of(p: Vec3) -> f32 {
    let c = config();
    p.y - c.half_segment - c.radius
}

fn walk(
    reg: &ObstacleRegistry,
    mut pos: Vec3,
    vel: Vec3,
    steps: usize,
) -> Vec<CharacterMoveReport> {
    let mut v = vel;
    let mut out = Vec::new();
    for _ in 0..steps {
        let r = move_and_slide_character(&config(), reg, None, pos, v, MOTOR_DT);
        pos = r.final_position;
        v = Vec3::new(vel.x, r.final_velocity.y, vel.z);
        out.push(r);
    }
    out
}

#[test]
fn standing_actor_is_grounded_and_stays_put() {
    let reg = world_with(&[]);
    let start = actor_at(0.0, SKIN);
    let r = move_and_slide_character(&config(), &reg, None, start, Vec3::ZERO, MOTOR_DT);
    assert!(r.grounded);
    assert_eq!(r.ground_gap_mm, 0);
    assert!((r.final_position.y - start.y).abs() < 1e-5);
    assert_eq!(r.final_velocity, Vec3::ZERO);
    assert_eq!(r.ceiling_clearance_mm, i32::MAX);
    assert_eq!(r.nearest_ledge, None);
}

#[test]
fn step_up_over_low_step_succeeds() {
    let reg = world_with(&[block(2, 1.0, 3.0, 0.0, 0.2, 2.0)]);
    let reports = walk(&reg, actor_at(0.0, SKIN), Vec3::new(2.0, 0.0, 0.0), 60);
    assert!(reports.iter().any(|r| r.stepped_up));
    let last = reports.last().unwrap();
    assert!(last.grounded);
    assert!(last.final_position.x > 1.5);
    assert!((foot_of(last.final_position) - 0.2).abs() < 0.002);
    assert_eq!(last.hit_obstacle_id, None);
}

#[test]
fn step_limit_accepts_299_mm_and_rejects_301_mm() {
    let low = world_with(&[block(2, 1.0, 3.0, 0.0, 0.299, 2.0)]);
    let reports = walk(&low, actor_at(0.0, SKIN), Vec3::new(2.0, 0.0, 0.0), 60);
    assert!(reports.iter().any(|r| r.stepped_up));
    assert!((foot_of(reports.last().unwrap().final_position) - 0.299).abs() < 0.002);

    let high = world_with(&[block(2, 1.0, 3.0, 0.0, 0.301, 2.0)]);
    let reports = walk(&high, actor_at(0.0, SKIN), Vec3::new(2.0, 0.0, 0.0), 60);
    assert!(reports.iter().all(|r| !r.stepped_up));
    assert!(reports.iter().any(|r| r.hit_obstacle_id == Some(2)));
    let last = reports.last().unwrap();
    assert!(last.grounded);
    assert!(last.final_position.x <= 1.0 - 0.3 + 1e-4);
    assert!(foot_of(last.final_position) < 0.01);
    let ledge = last.nearest_ledge.unwrap();
    assert_eq!(ledge.obstacle_id, 2);
    assert_eq!(ledge.vertical_gap_mm, -300);
    assert_eq!(ledge.horizontal_gap_mm, -301);
}

#[test]
fn steep_wall_blocks_and_slides() {
    let reg = world_with(&[block(3, 1.0, 2.0, 0.0, 2.0, 5.0)]);
    let reports = walk(&reg, actor_at(0.0, SKIN), Vec3::new(2.0, 0.0, 2.0), 60);
    let first_hit = reports
        .iter()
        .position(|r| r.hit_obstacle_id == Some(3))
        .unwrap();
    assert!(first_hit > 0 && first_hit < 30);
    let last = reports.last().unwrap();
    assert!(last.grounded);
    assert!(last.final_position.x <= 1.0 - 0.3 + 1e-4);
    assert!(last.final_position.x > 1.0 - 0.3 - 0.01);
    // The blocked axis slides while the free axis keeps its full speed.
    assert!(
        (last.final_position.z - 2.0).abs() < 0.01,
        "z {}",
        last.final_position.z
    );
    assert!(foot_of(last.final_position) < 0.01);
    assert!(reports.iter().all(|r| !r.stepped_up));
}

#[test]
fn low_ceiling_reports_exact_clearance() {
    let start = actor_at(0.0, SKIN);
    let top = start.y + 0.5 + 0.3;
    for (gap_m, expect) in [(0.090f32, 90), (0.0, 0), (0.437, 437)] {
        let reg = world_with(&[block(4, -2.0, 2.0, top + gap_m, 0.5, 2.0)]);
        let r = move_and_slide_character(&config(), &reg, None, start, Vec3::ZERO, MOTOR_DT);
        assert!(r.grounded);
        assert_eq!(r.ceiling_clearance_mm, expect, "gap {gap_m}");
    }
    // Jumping into the ceiling stops at the skin and zeroes upward speed.
    let reg = world_with(&[block(4, -2.0, 2.0, top + 0.090, 0.5, 2.0)]);
    let r = move_and_slide_character(
        &config(),
        &reg,
        None,
        start,
        Vec3::new(0.0, 8.0, 0.0),
        MOTOR_DT,
    );
    assert_eq!(r.hit_obstacle_id, Some(4));
    assert!(r.final_velocity.y <= 0.0);
    assert_eq!(r.ceiling_clearance_mm, 1);
}

#[test]
fn airborne_jump_is_rejected_with_exact_ground_gap() {
    let reg = world_with(&[]);
    let air =
        move_and_slide_character(&config(), &reg, None, actor_at(0.0, 0.025), Vec3::ZERO, 0.0);
    assert!(!air.grounded);
    assert_eq!(air.ground_gap_mm, -25);
    let mut v = Vec3::new(1.0, -0.5, 0.0);
    assert_eq!(try_character_jump(&air, 5.0, &mut v), Err(-25));
    assert_eq!(v, Vec3::new(1.0, -0.5, 0.0));

    let high =
        move_and_slide_character(&config(), &reg, None, actor_at(0.0, 1.234), Vec3::ZERO, 0.0);
    assert_eq!(try_character_jump(&high, 5.0, &mut v), Err(-1234));

    let ground =
        move_and_slide_character(&config(), &reg, None, actor_at(0.0, SKIN), Vec3::ZERO, 0.0);
    let mut v = Vec3::ZERO;
    assert_eq!(try_character_jump(&ground, 5.0, &mut v), Ok(()));
    assert_eq!(v.y, 5.0);
    assert_eq!(try_character_jump(&ground, f32::NAN, &mut v), Err(i32::MIN));
}

#[test]
fn ledge_horizontal_gap_is_signed_planar_distance() {
    // A floating platform whose near edge sits at x = 1.50 m.
    let reg = world_with(&[block(5, 1.5, 3.5, 2.0, 0.2, 1.0)]);
    for (x, expect) in [(1.42f32, -80), (1.36, -140), (1.65, 150)] {
        let r = move_and_slide_character(&config(), &reg, None, actor_at(x, SKIN), Vec3::ZERO, 0.0);
        let ledge = r.nearest_ledge.unwrap();
        assert_eq!(ledge.obstacle_id, 5);
        assert_eq!(ledge.horizontal_gap_mm, expect, "x {x}");
        assert_eq!(ledge.vertical_gap_mm, -2199);
    }
    // Moving away from the platform excludes it.
    let r = move_and_slide_character(
        &config(),
        &reg,
        None,
        actor_at(1.0, SKIN),
        Vec3::new(-1.0, 0.0, 0.0),
        MOTOR_DT,
    );
    assert_eq!(r.nearest_ledge, None);
}

#[test]
fn jump_arc_that_falls_140_mm_short_reports_exact_vertical_gap() {
    const PLATFORM: u32 = 2;
    let top = 1.0f32;
    let reg = world_with(&[block(PLATFORM, 2.0, 4.0, 0.0, top, 2.0)]);
    let cfg = config();
    let run = Vec3::new(3.0, 0.0, 0.0);

    let rest =
        move_and_slide_character(&cfg, &reg, None, actor_at(0.0, SKIN), Vec3::ZERO, MOTOR_DT);
    assert!(rest.grounded);
    let foot0 = f64::from(foot_of(rest.final_position));
    // Analytic apex: foot0 + v0^2 / 2g = top - 0.140.
    let g = f64::from(-CHARACTER_GRAVITY_Y);
    let v0 = (2.0 * g * (f64::from(top) - 0.140 - foot0)).sqrt() as f32;
    let mut vel = run;
    try_character_jump(&rest, v0, &mut vel).unwrap();

    let dt = 1.0 / 120.0;
    let mut pos = rest.final_position;
    let mut best_vertical = i32::MIN;
    let mut wall_hit = None;
    let mut landed_back = false;
    for step in 0..240 {
        let r = move_and_slide_character(&cfg, &reg, None, pos, vel, dt);
        pos = r.final_position;
        vel = r.final_velocity;
        let ledge = r.nearest_ledge.expect("platform stays the nearest ledge");
        assert_eq!(ledge.obstacle_id, PLATFORM);
        best_vertical = best_vertical.max(ledge.vertical_gap_mm);
        if r.hit_obstacle_id == Some(PLATFORM) && wall_hit.is_none() {
            wall_hit = Some(step);
        }
        assert!(
            foot_of(pos) < top - 0.1,
            "actor must never stand on the platform"
        );
        if r.grounded && step > 10 {
            landed_back = true;
            assert_eq!(r.ground_gap_mm, 0);
            break;
        }
    }
    assert!(wall_hit.is_some(), "the jump reaches the platform face");
    assert!(landed_back, "the actor falls back to the floor");
    assert!(
        (-141..=-139).contains(&best_vertical),
        "vertical gap {best_vertical}"
    );
}
