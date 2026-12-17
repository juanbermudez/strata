use glam::Vec3;
use std::mem::{offset_of, size_of};
use strata_render::*;

const NEAR: f32 = 0.1;
const FAR: f32 = 200.0;

fn camera() -> CameraDesc {
    CameraDesc::perspective(
        Vec3::ZERO,
        Vec3::new(0.0, 0.0, -1.0),
        60f32.to_radians(),
        16.0 / 9.0,
        NEAR,
        FAR,
    )
}

fn grid(cap: u32) -> ClusteredLightGrid {
    ClusteredLightGrid::new(ClusterGridConfig {
        dims: CLUSTER_DIMS,
        near: NEAR,
        far: FAR,
        max_lights_per_cluster: cap,
    })
    .unwrap()
}

/// Deterministic scatter of point and spot lights in front of the camera.
fn scatter(count: usize) -> Vec<PointSpotLight64B> {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / (1u64 << 24) as f32
    };
    (0..count)
        .map(|i| {
            let depth = 1.0 + next() * 120.0;
            let pos = Vec3::new(
                (next() - 0.5) * depth * 1.6,
                (next() - 0.5) * depth * 0.9,
                -depth,
            );
            let range = 0.5 + next() * 6.0;
            let color = Vec3::new(next(), next(), next());
            if i % 3 == 0 {
                let dir = Vec3::new(next() - 0.5, -1.0, next() - 0.5);
                PointSpotLight64B::spot(pos, range, color, 10.0, dir, 0.95, 0.85)
            } else {
                PointSpotLight64B::point(pos, range, color, 5.0)
            }
        })
        .collect()
}

/// Brute-force conservative oracle: sphere vs every froxel AABB.
fn oracle(grid: &ClusteredLightGrid, cam: &CameraDesc, light: &PointSpotLight64B) -> Vec<usize> {
    let (center, radius) = light.bounding_sphere();
    let v = cam.view.transform_point3(center);
    grid.froxel_bounds()
        .iter()
        .enumerate()
        .filter(|(_, (lo, hi))| v.clamp(*lo, *hi).distance_squared(v) <= radius * radius)
        .map(|(i, _)| i)
        .collect()
}

fn clusters_of(grid: &ClusteredLightGrid, light: u32) -> Vec<usize> {
    (0..grid.cluster_count())
        .filter(|&c| grid.cluster_lights(c).contains(&light))
        .collect()
}

fn analytic_slice(depth: f64) -> u32 {
    let (n, f) = (f64::from(NEAR), f64::from(FAR));
    (24.0 * (depth / n).ln() / (f / n).ln())
        .floor()
        .clamp(0.0, 23.0) as u32
}

fn slice_range(clusters: &[usize]) -> (u32, u32) {
    let z: Vec<u32> = clusters.iter().map(|&c| (c / (16 * 9)) as u32).collect();
    (*z.iter().min().unwrap(), *z.iter().max().unwrap())
}

#[test]
fn gpu_records_have_exact_layouts() {
    assert_eq!(size_of::<PointSpotLight64B>(), 64);
    assert_eq!(offset_of!(PointSpotLight64B, position), 0);
    assert_eq!(offset_of!(PointSpotLight64B, range), 12);
    assert_eq!(offset_of!(PointSpotLight64B, color), 16);
    assert_eq!(offset_of!(PointSpotLight64B, intensity), 28);
    assert_eq!(offset_of!(PointSpotLight64B, direction), 32);
    assert_eq!(offset_of!(PointSpotLight64B, cos_outer), 44);
    assert_eq!(offset_of!(PointSpotLight64B, cos_inner), 48);
    assert_eq!(offset_of!(PointSpotLight64B, shadow_index), 52);
    assert_eq!(offset_of!(PointSpotLight64B, kind), 56);
    assert_eq!(offset_of!(PointSpotLight64B, flags), 60);
    assert_eq!(size_of::<ClusterRecord8B>(), 8);
    assert_eq!(size_of::<ClusterGridUniform48B>(), 48);
    let record = ClusterRecord8B {
        offset: 7,
        count: 3,
        flags: CLUSTER_FLAG_OVERFLOW,
    };
    // The WGSL view reads `count | flags << 16` as one little-endian u32.
    let words: &[u32] = bytemuck::cast_slice(std::slice::from_ref(&record));
    assert_eq!(words, &[7, 3 | (u32::from(CLUSTER_FLAG_OVERFLOW) << 16)]);
    assert_eq!(CLUSTER_DIMS.iter().product::<u32>() as usize, CLUSTER_COUNT);
}

#[test]
fn wgsl_snippet_validates_and_matches_rust_layouts() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
        TypeInner,
    };
    let module = wgsl::parse_str(WGSL_CLUSTER_LOOKUP_SNIPPET).unwrap();
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let span = |name: &str| {
        let ty = module
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some(name))
            .unwrap()
            .1;
        match &ty.inner {
            TypeInner::Struct { span, .. } => *span as usize,
            _ => unreachable!(),
        }
    };
    assert_eq!(span("ClusterLight"), size_of::<PointSpotLight64B>());
    assert_eq!(span("ClusterRecord"), size_of::<ClusterRecord8B>());
    assert_eq!(span("ClusterGrid"), size_of::<ClusterGridUniform48B>());
    for (binding, name) in [
        (10, "cluster_records"),
        (11, "cluster_light_indices"),
        (12, "cluster_lights"),
        (13, "cluster_grid"),
    ] {
        let global = module
            .global_variables
            .iter()
            .find(|(_, g)| g.name.as_deref() == Some(name))
            .unwrap()
            .1;
        let b = global.binding.as_ref().unwrap();
        assert_eq!((b.group, b.binding), (3, binding), "{name}");
    }
}

#[test]
fn uniform_slice_formula_matches_cpu_slices() {
    let g = grid(64);
    let u = g.uniform([0.0, 0.0], [1920.0, 1080.0]);
    assert_eq!(u.dims, [16, 9, 24, 0]);
    for k in 0..24 {
        // Sample the middle of each slice in log space.
        let mid = (g.slice_depth(k) * g.slice_depth(k + 1)).sqrt();
        let shader = (mid.ln() * u.depth[2] + u.depth[3]).floor() as u32;
        assert_eq!(shader, k as u32);
        assert_eq!(g.slice_for_depth(mid), k as u32);
    }
    assert_eq!(g.slice_depth(0), NEAR);
    assert_eq!(g.slice_depth(24), FAR);
}

#[test]
fn four_thousand_ninety_six_lights_cull_deterministically() {
    let cam = camera();
    let mut lights = scatter(MAX_CLUSTERED_LIGHTS + 10);
    lights[17].range = f32::NAN;
    let mut a = grid(256);
    let mut b = grid(256);
    let sa = a.assign_lights(&cam, &lights);
    let sb = b.assign_lights(&cam, &lights);
    assert_eq!(sa, sb);
    assert_eq!(a.cluster_records(), b.cluster_records());
    assert_eq!(a.light_indices(), b.light_indices());
    assert_eq!(a.lights_gpu(), b.lights_gpu());

    assert_eq!(sa.input_lights, 4106);
    assert_eq!(sa.accepted_lights, 4096);
    assert_eq!(sa.rejected_lights, 10);
    assert_eq!(a.lights_gpu().len(), MAX_CLUSTERED_LIGHTS);
    assert_eq!(a.cluster_records().len(), CLUSTER_COUNT);
    assert_eq!(sa.visible_lights + sa.culled_lights, 4096);
    assert!(sa.visible_lights > 3000, "{sa:?}");
    assert_eq!(sa.overflowed_clusters, 0);

    // Records tile the index buffer contiguously, each list ascending.
    let mut expected = 0;
    for (c, r) in a.cluster_records().iter().enumerate() {
        assert_eq!(r.offset, expected);
        expected += u32::from(r.count);
        assert!(a.cluster_lights(c).windows(2).all(|w| w[0] < w[1]));
    }
    assert_eq!(expected as usize, a.light_indices().len());
    assert_eq!(sa.assignments as usize, a.light_indices().len());
    assert!(a
        .light_indices()
        .iter()
        .all(|&i| (i as usize) < MAX_CLUSTERED_LIGHTS));

    // Zero omitted contributors against the brute-force oracle.
    for index in (0..4096u32).step_by(97).chain([4095]) {
        let light = &a.lights_gpu()[index as usize];
        assert_eq!(
            clusters_of(&a, index),
            oracle(&a, &cam, light),
            "light {index}"
        );
    }
}

#[test]
fn overflowing_clusters_flag_and_truncate_without_panicking() {
    let cam = camera();
    // Every light sits on the view axis at the same spot.
    let lights: Vec<_> = (0..MAX_CLUSTERED_LIGHTS)
        .map(|_| PointSpotLight64B::point(Vec3::new(0.0, 0.0, -10.0), 2.0, Vec3::ONE, 1.0))
        .collect();
    let mut g = grid(32);
    let stats = g.assign_lights(&cam, &lights);
    assert!(stats.overflowed_clusters > 0);
    assert_eq!(stats.max_lights_in_cluster, 32);
    assert!(stats.dropped_assignments > 0);
    for (c, r) in g.cluster_records().iter().enumerate() {
        if r.flags & CLUSTER_FLAG_OVERFLOW != 0 {
            assert_eq!(r.count, 32);
            // The lowest indices are the ones kept.
            assert_eq!(
                g.cluster_lights(c),
                (0..32).collect::<Vec<u32>>().as_slice()
            );
        }
    }
}

#[test]
fn out_of_frustum_lights_touch_no_clusters() {
    let cam = camera();
    let lights = [
        PointSpotLight64B::point(Vec3::new(0.0, 0.0, 5.0), 2.0, Vec3::ONE, 1.0),
        PointSpotLight64B::point(Vec3::new(0.0, 0.0, -400.0), 10.0, Vec3::ONE, 1.0),
        PointSpotLight64B::point(Vec3::new(80.0, 0.0, -10.0), 3.0, Vec3::ONE, 1.0),
        PointSpotLight64B::point(Vec3::new(0.0, -60.0, -20.0), 3.0, Vec3::ONE, 1.0),
        // A narrow spot behind the camera aimed further away.
        PointSpotLight64B::spot(
            Vec3::new(0.0, 0.0, 1.0),
            5.0,
            Vec3::ONE,
            1.0,
            Vec3::new(0.0, 0.0, 1.0),
            0.95,
            0.9,
        ),
    ];
    let mut g = grid(64);
    let stats = g.assign_lights(&cam, &lights);
    assert_eq!(stats.accepted_lights, 5);
    assert_eq!(stats.culled_lights, 5);
    assert_eq!(stats.visible_lights, 0);
    assert!(g.light_indices().is_empty());
    assert!(g.cluster_records().iter().all(|r| r.count == 0));
}

#[test]
fn point_and_spot_ranges_span_analytic_depth_slices() {
    let cam = camera();
    let cos30 = 30f32.to_radians().cos();
    let cases: [(PointSpotLight64B, f64, f64); 3] = [
        (
            PointSpotLight64B::point(Vec3::new(0.0, 0.0, -20.0), 3.3, Vec3::ONE, 1.0),
            20.0 - 3.3,
            20.0 + 3.3,
        ),
        // Spot aimed away from the camera: depth span [D, D + R / cos].
        (
            PointSpotLight64B::spot(
                Vec3::new(0.0, 0.0, -7.0),
                4.0,
                Vec3::ONE,
                1.0,
                Vec3::new(0.0, 0.0, -1.0),
                0.95,
                cos30,
            ),
            7.0,
            7.0 + 4.0 / f64::from(cos30),
        ),
        // Spot aimed at the camera: depth span [D - R / cos, D].
        (
            PointSpotLight64B::spot(
                Vec3::new(0.0, 0.0, -40.0),
                9.0,
                Vec3::ONE,
                1.0,
                Vec3::new(0.0, 0.0, 1.0),
                0.95,
                cos30,
            ),
            40.0 - 9.0 / f64::from(cos30),
            40.0,
        ),
    ];
    for (light, lo, hi) in cases {
        let mut g = grid(64);
        let stats = g.assign_lights(&cam, &[light]);
        assert_eq!(stats.visible_lights, 1);
        let clusters = clusters_of(&g, 0);
        let (z0, z1) = slice_range(&clusters);
        assert_eq!(
            (z0, z1),
            (analytic_slice(lo), analytic_slice(hi)),
            "{light:?}"
        );
        // Every slice between them is covered at the centre tiles.
        for z in z0..=z1 {
            let centre = g.cluster_index(8, 4, z);
            assert!(g.cluster_lights(centre).contains(&0), "slice {z}");
        }
    }
}

#[test]
fn replay_capture_stamp_hashes_deterministically() {
    assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);

    let (w, h) = (5u32, 3u32);
    let rgba: Vec<u8> = (0..w * h * 4).map(|i| (i * 37 % 251) as u8).collect();
    let a = ReplayCaptureStamp::from_rgba(3, 417, 0xdead_beef, w, h, &rgba).unwrap();
    let b = ReplayCaptureStamp::from_rgba(3, 417, 0xdead_beef, w, h, &rgba).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.digest(), b.digest());
    assert_eq!(a.rgba_fnv1a, fnv1a64(&rgba));

    // A 256-byte aligned readback with row padding stamps identically.
    let pitch = 256u32;
    let mut padded = vec![0xAAu8; (pitch * h) as usize];
    for y in 0..h as usize {
        let row = (w * 4) as usize;
        padded[y * pitch as usize..y * pitch as usize + row]
            .copy_from_slice(&rgba[y * row..(y + 1) * row]);
    }
    let p =
        ReplayCaptureStamp::from_padded_rows(3, 417, 0xdead_beef, w, h, pitch, &padded).unwrap();
    assert_eq!(p, a);

    let mut changed = rgba.clone();
    changed[29] ^= 1;
    let c = ReplayCaptureStamp::from_rgba(3, 417, 0xdead_beef, w, h, &changed).unwrap();
    assert_ne!(c.rgba_fnv1a, a.rgba_fnv1a);
    let next_tick = ReplayCaptureStamp::from_rgba(3, 418, 0xdead_beef, w, h, &rgba).unwrap();
    assert_ne!(next_tick.digest(), a.digest());

    assert_eq!(
        ReplayCaptureStamp::from_rgba(3, 417, 0, w, h, &rgba[1..]),
        Err(CaptureStampError::SizeMismatch {
            expected: rgba.len(),
            actual: rgba.len() - 1,
        })
    );
    assert_eq!(
        ReplayCaptureStamp::from_padded_rows(3, 417, 0, w, h, 4, &rgba),
        Err(CaptureStampError::RowPitchTooSmall)
    );
}
