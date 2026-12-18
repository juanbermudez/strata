use strata_core::{Pcg32, Vec3};
use strata_physics::{capsule_capsule_penetration, UniformGrid16m, DEFAULT_GRID_CELL_M};

fn random_aabbs(seed: u64, count: usize) -> Vec<(u32, Vec3, Vec3)> {
    let mut rng = Pcg32::from_seed(seed);
    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        let cx = rng.next_f32() * 240.0 - 120.0;
        let cy = rng.next_f32() * 20.0 - 10.0;
        let cz = rng.next_f32() * 240.0 - 120.0;
        let hx = 0.5 + rng.next_f32() * 14.0;
        let hy = 0.5 + rng.next_f32() * 4.0;
        let hz = 0.5 + rng.next_f32() * 14.0;
        let min = Vec3::new(cx - hx, cy - hy, cz - hz);
        let max = Vec3::new(cx + hx, cy + hy, cz + hz);
        out.push((idx as u32, min, max));
    }
    out
}

fn xz_overlap(a_min: Vec3, a_max: Vec3, b_min: Vec3, b_max: Vec3) -> bool {
    a_min.x <= b_max.x && a_max.x >= b_min.x && a_min.z <= b_max.z && a_max.z >= b_min.z
}

#[test]
fn grid_determinism_across_three_seeds_and_insertion_orders() {
    for seed in [11u64, 709u64, 99123u64] {
        let boxes = random_aabbs(seed, 128);
        let mut grid_fwd = UniformGrid16m::new();
        let mut grid_rev = UniformGrid16m::with_cell_size(DEFAULT_GRID_CELL_M);
        for &(id, min, max) in &boxes {
            grid_fwd.insert_aabb(id, min, max);
        }
        for &(id, min, max) in boxes.iter().rev() {
            grid_rev.insert_aabb(id, min, max);
        }
        let mut out_a = Vec::new();
        let mut out_b = Vec::new();
        for &(id, min, max) in &boxes {
            grid_fwd.query_aabb(min, max, &mut out_a);
            grid_rev.query_aabb(min, max, &mut out_b);
            assert_eq!(out_a, out_b);
            assert!(out_a.windows(2).all(|w| w[0] < w[1]));
            assert!(out_a.binary_search(&id).is_ok());
        }
    }
}

#[test]
fn grid_256_bodies_zero_missed_overlaps_vs_brute_force() {
    let boxes = random_aabbs(2026, 256);
    let mut grid = UniformGrid16m::new();
    for &(id, min, max) in &boxes {
        grid.insert_aabb(id, min, max);
    }

    let mut missed = 0usize;
    let mut candidates = Vec::new();
    for &(id_a, min_a, max_a) in &boxes {
        grid.query_aabb(min_a, max_a, &mut candidates);
        assert!(candidates.windows(2).all(|w| w[0] < w[1]));
        for &(id_b, min_b, max_b) in &boxes {
            if xz_overlap(min_a, max_a, min_b, max_b) && candidates.binary_search(&id_b).is_err() {
                missed += 1;
            }
        }
        assert!(candidates.binary_search(&id_a).is_ok());
    }
    assert_eq!(missed, 0);
}

#[test]
fn grid_negative_coordinates_boundary_straddling_and_clear() {
    let mut grid = UniformGrid16m::with_cell_size(16.0);
    grid.insert_aabb(
        10,
        Vec3::new(-16.1, 0.0, -32.2),
        Vec3::new(-15.9, 1.0, -31.8),
    );
    grid.insert_aabb(20, Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 1.0, 0.5));
    grid.insert_aabb(
        30,
        Vec3::new(-500.0, -1.0, -500.0),
        Vec3::new(500.0, 0.0, 500.0),
    );

    let mut out = Vec::new();
    grid.query_aabb(
        Vec3::new(-16.0, 0.0, -32.0),
        Vec3::new(-16.0, 0.0, -32.0),
        &mut out,
    );
    assert_eq!(out, vec![10, 30]);

    grid.query_aabb(Vec3::new(-0.1, 0.0, -0.1), Vec3::new(0.1, 0.0, 0.1), &mut out);
    assert_eq!(out, vec![20, 30]);

    grid.clear();
    grid.query_aabb(
        Vec3::new(-1000.0, -10.0, -1000.0),
        Vec3::new(1000.0, 10.0, 1000.0),
        &mut out,
    );
    assert!(out.is_empty());
}

#[test]
fn capsule_capsule_penetration_cases() {
    let (n, depth) = capsule_capsule_penetration(
        Vec3::new(0.4, 1.0, 0.0),
        0.6,
        0.3,
        Vec3::new(0.0, 1.0, 0.0),
        0.6,
        0.3,
    )
    .expect("horizontal overlap");
    assert!((n.x - 1.0).abs() < 1e-5);
    assert!(n.y.abs() < 1e-5);
    assert!(n.z.abs() < 1e-5);
    assert!((depth - 0.2).abs() < 1e-5);

    let (n_z, depth_z) = capsule_capsule_penetration(
        Vec3::new(0.0, 1.0, -0.25),
        0.5,
        0.3,
        Vec3::new(0.0, 1.2, 0.0),
        0.5,
        0.3,
    )
    .expect("z overlap");
    assert!(n_z.x.abs() < 1e-5);
    assert!(n_z.y.abs() < 1e-5);
    assert!((n_z.z + 1.0).abs() < 1e-5);
    assert!((depth_z - 0.35).abs() < 1e-5);

    let (n_y, depth_y) = capsule_capsule_penetration(
        Vec3::new(0.0, 2.2, 0.0),
        0.5,
        0.3,
        Vec3::new(0.0, 1.0, 0.0),
        0.5,
        0.3,
    )
    .expect("vertical cap overlap");
    assert!(n_y.x.abs() < 1e-5);
    assert!((n_y.y - 1.0).abs() < 1e-5);
    assert!(n_y.z.abs() < 1e-5);
    assert!((depth_y - 0.4).abs() < 1e-5);

    let (n_same, depth_same) = capsule_capsule_penetration(
        Vec3::new(5.0, 1.0, -3.0),
        0.6,
        0.35,
        Vec3::new(5.0, 1.1, -3.0),
        0.6,
        0.25,
    )
    .expect("coincident spines");
    assert_eq!(n_same, Vec3::new(1.0, 0.0, 0.0));
    assert!((depth_same - 0.6).abs() < 1e-5);

    assert!(capsule_capsule_penetration(
        Vec3::new(0.61, 1.0, 0.0),
        0.6,
        0.3,
        Vec3::new(0.0, 1.0, 0.0),
        0.6,
        0.3,
    )
    .is_none());

    assert!(capsule_capsule_penetration(
        Vec3::new(0.0, 3.0, 0.0),
        0.5,
        0.3,
        Vec3::new(0.0, 1.0, 0.0),
        0.5,
        0.3,
    )
    .is_none());
}
