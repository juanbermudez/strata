use std::collections::{BTreeSet, HashMap};
use std::mem::size_of;

use glam::Vec3;
use strata_render::*;

// ---------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------

/// Closed, welded UV sphere: `slices * 2 * (stacks - 1)` triangles, wound outward.
fn uv_sphere(center: Vec3, radius: f32, stacks: u32, slices: u32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let mut pos = vec![(center + Vec3::Y * radius).to_array()];
    for s in 1..stacks {
        let phi = std::f32::consts::PI * s as f32 / stacks as f32;
        for k in 0..slices {
            let theta = std::f32::consts::TAU * k as f32 / slices as f32;
            let d = Vec3::new(phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin());
            pos.push((center + d * radius).to_array());
        }
    }
    pos.push((center - Vec3::Y * radius).to_array());
    let south = pos.len() as u32 - 1;
    let ring = |s: u32, k: u32| 1 + (s - 1) * slices + k % slices;
    let mut idx = Vec::new();
    for k in 0..slices {
        idx.extend([0, ring(1, k + 1), ring(1, k)]);
        idx.extend([south, ring(stacks - 1, k), ring(stacks - 1, k + 1)]);
    }
    for s in 1..stacks - 1 {
        for k in 0..slices {
            let (a, b, c, d) = (
                ring(s, k),
                ring(s, k + 1),
                ring(s + 1, k),
                ring(s + 1, k + 1),
            );
            idx.extend([a, b, d, a, d, c]);
        }
    }
    (pos, idx)
}

/// Flat grid in the XY plane at `z`, facing +Z.
fn grid_xy(half: f32, n: u32, z: f32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let mut pos = Vec::new();
    for y in 0..=n {
        for x in 0..=n {
            let f = |i: u32| -half + 2.0 * half * i as f32 / n as f32;
            pos.push([f(x), f(y), z]);
        }
    }
    let mut idx = Vec::new();
    let v = |x: u32, y: u32| y * (n + 1) + x;
    for y in 0..n {
        for x in 0..n {
            idx.extend([
                v(x, y),
                v(x + 1, y),
                v(x + 1, y + 1),
                v(x, y),
                v(x + 1, y + 1),
                v(x, y + 1),
            ]);
        }
    }
    (pos, idx)
}

fn append(dst: &mut (Vec<[f32; 3]>, Vec<u32>), src: (Vec<[f32; 3]>, Vec<u32>)) {
    let base = dst.0.len() as u32;
    dst.0.extend(src.0);
    dst.1.extend(src.1.into_iter().map(|i| i + base));
}

fn canonical(t: &[u32]) -> [u32; 3] {
    // Rotate so the smallest index leads; keeps winding.
    let k = (0..3).min_by_key(|&k| t[k]).unwrap();
    [t[k], t[(k + 1) % 3], t[(k + 2) % 3]]
}

fn edge_counts(tris: impl Iterator<Item = [u32; 3]>) -> HashMap<(u32, u32), u32> {
    let mut edges = HashMap::new();
    for t in tris {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *edges.entry((a.min(b), a.max(b))).or_insert(0) += 1;
        }
    }
    edges
}

const VIEWPORT: [u32; 2] = [256, 256];

fn view(eye: Vec3, target: Vec3, threshold_px: f32) -> MeshletCullView {
    let mut v = MeshletCullView::look_at(eye, target, 1.0, VIEWPORT, 0.1, 500.0);
    v.lod_threshold_px = threshold_px;
    v
}

// ---------------------------------------------------------------------------------------
// Meshlets
// ---------------------------------------------------------------------------------------

#[test]
fn meshlet_layouts_match_gpu_contracts() {
    assert_eq!(size_of::<MeshletBounds64B>(), 64);
    assert_eq!(size_of::<MeshletDesc32B>(), 32);
    assert_eq!(size_of::<MeshletLodGroup16B>(), 16);
    assert_eq!(size_of::<DrawIndexedIndirectArgs20B>(), 20);
    assert_eq!(size_of::<MeshletCullUniform288B>(), 288);
    assert_eq!(MESHLET_MAX_VERTICES, 64);
    assert_eq!(MESHLET_MAX_TRIANGLES, 124);
    // Same byte order as wgpu's DrawIndexedIndirectArgs.
    let args = DrawIndexedIndirectArgs20B {
        index_count: 1,
        instance_count: 2,
        first_index: 3,
        base_vertex: -4,
        first_instance: 5,
    };
    let reference = wgpu::util::DrawIndexedIndirectArgs {
        index_count: 1,
        instance_count: 2,
        first_index: 3,
        base_vertex: -4,
        first_instance: 5,
    };
    assert_eq!(bytemuck::bytes_of(&args), reference.as_bytes());
}

#[test]
fn meshlet_builder_partitions_sphere_and_builds_monotonic_dag() {
    let (pos, idx) = uv_sphere(Vec3::ZERO, 1.0, 34, 40);
    let tri_count = idx.len() / 3;
    assert!(tri_count >= 2000, "fixture has {tri_count} triangles");
    let mesh = build_meshlets(&pos, &idx);
    assert_eq!(mesh.source_triangle_count as usize, tri_count);

    for (i, m) in mesh.meshlets.iter().enumerate() {
        assert!(
            m.vertex_count as usize <= MESHLET_MAX_VERTICES,
            "meshlet {i} vertices"
        );
        assert!(
            m.triangle_count as usize <= MESHLET_MAX_TRIANGLES,
            "meshlet {i} triangles"
        );
        assert!(m.triangle_count > 0);
        // Local vertex and triangle streams decode to the expanded index buffer.
        let local = &mesh.meshlet_triangles[m.triangle_offset as usize
            ..m.triangle_offset as usize + m.triangle_count as usize * 3];
        let verts = &mesh.meshlet_vertices
            [m.vertex_offset as usize..m.vertex_offset as usize + m.vertex_count as usize];
        let decoded: Vec<u32> = local.iter().map(|&l| verts[l as usize]).collect();
        assert_eq!(decoded, mesh.meshlet_indices(i));
        // Bounding sphere encloses every vertex.
        let b = &mesh.bounds[m.bounds_index as usize];
        for &v in verts {
            assert!(
                Vec3::from_array(pos[v as usize]).distance(Vec3::from_array(b.center))
                    <= b.radius * 1.0001
            );
        }
    }

    // Level 0 covers every input triangle exactly once.
    let level0: Vec<[u32; 3]> = mesh
        .meshlets_in_level(0)
        .iter()
        .flat_map(|&i| {
            mesh.meshlet_indices(i as usize)
                .chunks_exact(3)
                .map(canonical)
                .collect::<Vec<_>>()
        })
        .collect();
    let unique: BTreeSet<[u32; 3]> = level0.iter().copied().collect();
    let input: BTreeSet<[u32; 3]> = idx.chunks_exact(3).map(canonical).collect();
    assert_eq!(level0.len(), tri_count);
    assert_eq!(unique, input);

    // DAG: at least two levels, strictly increasing errors, nested LOD spheres.
    assert!(
        mesh.lod_level_count >= 3,
        "only {} LOD levels",
        mesh.lod_level_count
    );
    let roots = mesh
        .bounds
        .iter()
        .filter(|b| b.group_id == MESHLET_NONE)
        .count();
    let last = mesh
        .meshlets_in_level(mesh.lod_level_count as u16 - 1)
        .len();
    assert_eq!(roots, last);
    let level_tris = |l: u16| -> u32 {
        mesh.meshlets_in_level(l)
            .iter()
            .map(|&i| mesh.meshlets[i as usize].triangle_count as u32)
            .sum()
    };
    for l in 1..mesh.lod_level_count as u16 {
        assert!(
            level_tris(l) < level_tris(l - 1),
            "level {l} did not simplify"
        );
    }
    for (i, m) in mesh.meshlets.iter().enumerate() {
        let b = &mesh.bounds[m.bounds_index as usize];
        assert!(b.parent_lod_error > b.lod_error, "meshlet {i}");
        if b.group_id != MESHLET_NONE {
            let parent = &mesh.lod_groups[b.group_id as usize];
            let (c, r) = if m.lod_group == MESHLET_NONE {
                (Vec3::from_array(b.center), b.radius)
            } else {
                let g = &mesh.lod_groups[m.lod_group as usize];
                (Vec3::from_array(g.center), g.radius)
            };
            assert!(c.distance(Vec3::from_array(parent.center)) + r <= parent.radius * 1.0001);
        }
    }
}

#[test]
fn meshlet_builder_covers_open_grid() {
    let (pos, idx) = grid_xy(4.0, 32, 0.0);
    let mesh = build_meshlets(&pos, &idx);
    let level0: BTreeSet<[u32; 3]> = mesh
        .meshlets_in_level(0)
        .iter()
        .flat_map(|&i| {
            mesh.meshlet_indices(i as usize)
                .chunks_exact(3)
                .map(canonical)
                .collect::<Vec<_>>()
        })
        .collect();
    let input: BTreeSet<[u32; 3]> = idx.chunks_exact(3).map(canonical).collect();
    assert_eq!(level0, input);
    let border = |tris: Vec<[u32; 3]>| -> BTreeSet<(u32, u32)> {
        edge_counts(tris.into_iter())
            .into_iter()
            .filter(|&(_, c)| c == 1)
            .map(|(e, _)| e)
            .collect()
    };
    let level_tris = |l: u16| -> Vec<[u32; 3]> {
        mesh.meshlets_in_level(l)
            .iter()
            .flat_map(|&i| {
                mesh.meshlet_indices(i as usize)
                    .chunks_exact(3)
                    .map(canonical)
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let base_border = border(level_tris(0));
    let top = mesh.lod_level_count as u16 - 1;
    assert!(top >= 1);
    let top_border = border(level_tris(top));
    // Border vertices are locked, so the coarsest level keeps the same boundary vertices.
    let fine_vertices: BTreeSet<u32> = base_border.iter().flat_map(|&(a, b)| [a, b]).collect();
    let coarse_vertices: BTreeSet<u32> = top_border.iter().flat_map(|&(a, b)| [a, b]).collect();
    assert_eq!(fine_vertices, coarse_vertices);
}

#[test]
fn dag_lod_cut_is_monotonic_by_distance_and_crack_free() {
    let (pos, idx) = uv_sphere(Vec3::ZERO, 1.0, 34, 40);
    let mesh = build_meshlets(&pos, &idx);
    let mut prev_tris = u32::MAX;
    let mut prev_level = -1.0f32;
    let mut levels_seen = BTreeSet::new();
    for d in [2.5f32, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 256.0, 400.0] {
        let v = view(Vec3::new(0.0, 0.0, d), Vec3::ZERO, 1.0);
        let cut = mesh.select_lod_cut(&v);
        assert!(!cut.is_empty());
        let tris: u32 = cut
            .iter()
            .map(|&i| mesh.meshlets[i as usize].triangle_count as u32)
            .sum();
        let mean_level = cut
            .iter()
            .map(|&i| mesh.bounds[i as usize].lod_level as f32)
            .sum::<f32>()
            / cut.len() as f32;
        assert!(
            tris <= prev_tris,
            "distance {d}: {tris} > {prev_tris} triangles"
        );
        assert!(mean_level >= prev_level, "distance {d}: level went down");
        prev_tris = tris;
        prev_level = mean_level;
        for &i in &cut {
            levels_seen.insert(mesh.bounds[i as usize].lod_level);
        }
        // Crack-free: the cut of a closed sphere is itself closed and manifold.
        let edges = edge_counts(cut.iter().flat_map(|&i| {
            mesh.meshlet_indices(i as usize)
                .chunks_exact(3)
                .map(|t| [t[0], t[1], t[2]])
                .collect::<Vec<_>>()
        }));
        let bad = edges.values().filter(|&&c| c != 2).count();
        assert_eq!(
            bad, 0,
            "distance {d}: {bad} open or non-manifold edges in the cut"
        );
    }
    let near = mesh.select_lod_cut(&view(Vec3::new(0.0, 0.0, 2.5), Vec3::ZERO, 1.0));
    assert!(near.iter().all(|&i| mesh.bounds[i as usize].lod_level == 0));
    let far = mesh.select_lod_cut(&view(Vec3::new(0.0, 0.0, 400.0), Vec3::ZERO, 1.0));
    assert!(far.iter().all(|&i| mesh.bounds[i as usize].lod_level > 0));
    assert!(levels_seen.len() >= 3, "levels used: {levels_seen:?}");
}

#[test]
fn normal_cone_culls_only_backfacing_meshlets() {
    let (pos, idx) = uv_sphere(Vec3::ZERO, 1.0, 34, 40);
    let mesh = build_meshlets(&pos, &idx);
    let eye = Vec3::new(0.0, 0.0, 5.0);
    let mut culled = 0;
    for (i, m) in mesh.meshlets.iter().enumerate() {
        if m.lod_group != MESHLET_NONE {
            continue;
        }
        let b = &mesh.bounds[m.bounds_index as usize];
        if !cone_backfacing(b, eye) {
            continue;
        }
        culled += 1;
        for t in mesh.meshlet_indices(i).chunks_exact(3) {
            let [a, bb, c] = [t[0], t[1], t[2]].map(|v| Vec3::from_array(pos[v as usize]));
            let n = (bb - a).cross(c - a);
            assert!(
                n.dot(eye - a) <= 1e-6,
                "meshlet {i} has a front-facing triangle"
            );
        }
    }
    assert!(culled >= 3, "only {culled} meshlets cone-culled");
}

#[test]
fn hiz_pyramid_is_padded_max_depth_chain() {
    let (w, h) = (5u32, 3u32);
    let mut depth = vec![0.5f32; 15];
    depth[7] = 0.25;
    depth[14] = 0.75;
    let hiz = HiZPyramid::from_depth(w, h, &depth);
    assert_eq!((hiz.mips[0].width, hiz.mips[0].height), (8, 4));
    assert_eq!(hiz.mips.len(), 4);
    assert_eq!(hiz.mips.last().unwrap().texels, vec![1.0]);
    assert_eq!(hiz.mips[0].texels[7], 1.0, "padding holds the clear depth");
    // The 2x2 block over the 0.75 texel keeps the maximum.
    assert_eq!(hiz.mips[1].texels[4 + 2], 1.0, "row 1, column 2");
    assert_eq!(hiz.mips[1].texels[0], 0.5);
    assert_eq!(
        hiz.max_depth_in_rect(glam::Vec2::ZERO, glam::Vec2::new(0.39, 0.6)),
        0.5
    );
    assert_eq!(
        hiz.max_depth_in_rect(glam::Vec2::ZERO, glam::Vec2::ONE),
        1.0
    );
}

#[test]
fn two_phase_hiz_culls_occluded_and_recovers_disoccluded_meshlets() {
    // A wall at z = 0 hides a sphere at z = -4 from a camera on +Z.
    let mut scene = grid_xy(3.0, 24, 0.0);
    append(
        &mut scene,
        uv_sphere(Vec3::new(0.0, 0.0, -4.0), 1.0, 34, 40),
    );
    let mesh = build_meshlets(&scene.0, &scene.1);
    let is_sphere = |i: u32| mesh.bounds[i as usize].center[2] < -2.0;
    // Threshold 0 keeps the LOD cut at level 0.
    let front = view(Vec3::new(0.0, 0.0, 8.0), Vec3::ZERO, 0.0);
    let mesh_ref = &mesh;
    let raster = |v: MeshletCullView| {
        move |d: &[DrawIndexedIndirectArgs20B]| mesh_ref.rasterize_draws_depth(d, &v)
    };

    // Frame A: no history, everything that survives frustum and cone draws in phase 1.
    let a = cull_meshlets_two_phase(
        &mesh,
        &front,
        &HiZPyramid::cleared(VIEWPORT[0], VIEWPORT[1]),
        raster(front),
    );
    assert_eq!(a.stats.phase1_retry, 0);
    assert!(a.stats.backface_culled > 0, "{:?}", a.stats);
    assert!(a.stats.lod_rejected > 0);
    let hiz_a = mesh.rasterize_draws_depth(&a.draws, &front);

    // Frame B, same camera: sphere meshlets fail both phases.
    let b = cull_meshlets_two_phase(&mesh, &front, &hiz_a, raster(front));
    assert!(b.stats.phase1_retry > 0);
    assert_eq!(b.stats.phase2_recovered, 0);
    assert_eq!(b.stats.phase2_occluded, b.stats.phase1_retry);
    assert!(b.draws.iter().all(|d| !is_sphere(d.first_instance)));
    let wall_drawn = b
        .draws
        .iter()
        .filter(|d| !is_sphere(d.first_instance))
        .count();
    let wall_drawn_a = a
        .draws
        .iter()
        .filter(|d| !is_sphere(d.first_instance))
        .count();
    assert_eq!(wall_drawn, wall_drawn_a, "the wall is never occluded");
    assert!(b.draws.len() < a.draws.len());

    // Frame C: the camera orbits to the side. The stale pyramid still claims the sphere
    // is hidden, phase 1 defers it, and phase 2 recovers it from current depth.
    let side = view(Vec3::new(12.0, 0.0, -4.0), Vec3::new(0.0, 0.0, -4.0), 0.0);
    let c = cull_meshlets_two_phase(&mesh, &side, &hiz_a, raster(side));
    let retried_sphere = c
        .phase2_draws
        .iter()
        .filter(|d| is_sphere(d.first_instance))
        .count();
    assert!(retried_sphere > 0, "{:?}", c.stats);
    assert_eq!(c.stats.phase2_recovered, c.stats.phase1_retry);
    let expected: BTreeSet<u32> = (0..mesh.meshlets.len() as u32)
        .filter(|&i| is_sphere(i) && mesh.lod_selected(i as usize, &side))
        .filter(|&i| {
            let b = &mesh.bounds[i as usize];
            !side.sphere_outside_frustum(Vec3::from_array(b.center), b.radius)
                && !cone_backfacing(b, side.eye)
        })
        .collect();
    let drawn: BTreeSet<u32> = c
        .draws
        .iter()
        .map(|d| d.first_instance)
        .filter(|&i| is_sphere(i))
        .collect();
    assert_eq!(drawn, expected, "every visible sphere meshlet is drawn");
    for d in &c.draws {
        let m = &mesh.meshlets[d.first_instance as usize];
        assert_eq!(
            (
                d.index_count,
                d.instance_count,
                d.first_index,
                d.base_vertex
            ),
            (m.triangle_count as u32 * 3, 1, m.first_index, 0)
        );
    }
    assert_eq!(c.stats.total_drawn() as usize, c.draws.len());
}

// ---------------------------------------------------------------------------------------
// Radiance cascades
// ---------------------------------------------------------------------------------------

fn red_room(occluded: bool) -> RadianceCascadesVolume {
    let mut v = RadianceCascadesVolume::new(RadianceCascadeConfig::default()).unwrap();
    // Emissive red wall 3 m along +X from the receiver.
    v.push_box(SdfOccluderBox48B::new(
        [3.0, 0.0, 0.0],
        [0.1, 2.5, 2.5],
        0.0,
        [0.8, 0.1, 0.1],
        [6.0, 0.0, 0.0],
    ))
    .unwrap();
    if occluded {
        // Neutral, non-emissive slab between the two.
        v.push_box(SdfOccluderBox48B::new(
            [1.5, 0.0, 0.0],
            [0.1, 4.0, 4.0],
            0.0,
            [0.5, 0.5, 0.5],
            [0.0; 3],
        ))
        .unwrap();
    }
    v
}

#[test]
fn radiance_cascade_layout_and_descriptors() {
    assert_eq!(size_of::<SdfOccluderBox48B>(), 48);
    assert_eq!(size_of::<CascadeLevelGpu>(), 32);
    assert_eq!(size_of::<RadianceCascadeUniform224B>(), 224);
    let v = red_room(false);
    let levels = v.cascade_levels(1024, 576);
    assert_eq!(levels.len(), 4);
    assert_eq!(levels[0].probe_grid, [128, 72]);
    assert_eq!(levels[3].probe_grid, [16, 9]);
    assert_eq!(
        levels.iter().map(|l| l.ray_dirs).collect::<Vec<_>>(),
        [4, 16, 64, 256]
    );
    for w in levels.windows(2) {
        assert_eq!(
            w[0].interval_end, w[1].interval_start,
            "intervals are contiguous"
        );
        assert!(w[1].interval_end - w[1].interval_start > w[0].interval_end - w[0].interval_start);
        // Same texel budget per cascade.
        assert_eq!(w[0].texture_size(), w[1].texture_size());
    }
    let u = v.uniform(&levels[1], glam::Mat4::IDENTITY, Vec3::ZERO, [1024, 576]);
    assert_eq!(u.grid, [64, 36, 1, 4]);
    let mut full = RadianceCascadesVolume::new(RadianceCascadeConfig::default()).unwrap();
    for _ in 0..RADIANCE_CASCADES_MAX_BOXES {
        full.push_box(SdfOccluderBox48B::default()).unwrap();
    }
    assert!(full.push_box(SdfOccluderBox48B::default()).is_err());
    assert!(RadianceCascadesVolume::new(RadianceCascadeConfig {
        base_ray_dirs: 5,
        ..Default::default()
    })
    .is_err());
}

#[test]
fn emissive_wall_bleeds_red_and_sdf_occluder_blocks_it() {
    let receiver = [0.0, 0.0, 0.0];
    let facing_wall = [1.0, 0.0, 0.0];
    let open = red_room(false).evaluate_probe_irradiance(receiver, facing_wall);
    assert!(open[0] > 0.5, "red bounce {open:?}");
    assert!(
        open[1].abs() < 1e-6 && open[2].abs() < 1e-6,
        "bounce is pure red {open:?}"
    );

    let facing_away = red_room(false).evaluate_probe_irradiance(receiver, [-1.0, 0.0, 0.0]);
    assert!(
        facing_away[0] < open[0] * 0.05,
        "back-facing receiver {facing_away:?}"
    );

    let blocked = red_room(true).evaluate_probe_irradiance(receiver, facing_wall);
    assert!(
        blocked[0] < open[0] * 0.05,
        "occluder leaks {blocked:?} vs {open:?}"
    );

    // Ambient light on a neutral occluder bounces neutral, not red.
    let mut lit = red_room(true);
    lit.ambient_radiance = [1.0, 1.0, 1.0];
    let grey = lit.evaluate_probe_irradiance(receiver, facing_wall);
    assert!(
        grey[1] > 0.1 && (grey[0] - grey[1]).abs() < 0.05 * grey[1],
        "{grey:?}"
    );

    // Bounce intensity scales linearly.
    let mut half = red_room(false);
    half.config.bounce_intensity = 0.5;
    let h = half.evaluate_probe_irradiance(receiver, facing_wall);
    assert!((h[0] - open[0] * 0.5).abs() < 1e-4);
}

// ---------------------------------------------------------------------------------------
// Volumetric clouds
// ---------------------------------------------------------------------------------------

fn cloud_cfg() -> VolumetricCloudConfig {
    VolumetricCloudConfig {
        base_altitude_m: 1500.0,
        top_altitude_m: 3000.0,
        coverage: 0.7,
        density_scale: 1.0,
        extinction: 0.002,
        step_count: 64,
        ..Default::default()
    }
}

const SUN: [f32; 3] = [0.3, 0.8, 0.2];

#[test]
fn cloud_uniform_layout() {
    assert_eq!(size_of::<VolumetricCloudUniform80B>(), 80);
    assert_eq!(size_of::<CloudCameraUniform96B>(), 96);
    let u = cloud_cfg().uniform(SUN, 12.0, 3);
    assert_eq!(u.shell, [1500.0, 3000.0, 0.7, 1.0]);
    assert_eq!(u.steps, [64, CLOUD_LIGHT_STEPS, 3, 0]);
    assert!(
        (Vec3::new(u.sun_blend[0], u.sun_blend[1], u.sun_blend[2]).length() - 1.0).abs() < 1e-5
    );
}

#[test]
fn zero_coverage_is_fully_transparent() {
    let cfg = VolumetricCloudConfig {
        coverage: 0.0,
        ..cloud_cfg()
    };
    for (eye, dir) in [
        ([0.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([10.0, 2000.0, 5.0], [1.0, 0.0, 0.0]),
        ([0.0, 5000.0, 0.0], [0.2, -1.0, 0.1]),
    ] {
        let s = march_cloud_transmittance_cpu(&cfg, eye, dir, SUN, 0.0);
        assert_eq!(s.transmittance, 1.0);
        assert_eq!(s.in_scatter, 0.0);
    }
    assert_eq!(sample_cloud_density_cpu(&cfg, [0.0, 2000.0, 0.0], 0.0), 0.0);
}

#[test]
fn camera_flies_below_inside_and_above_the_cloud_shell() {
    let cfg = cloud_cfg();
    // Find a column with cloud in it so the fly-through is not trivially clear.
    let (x, z) = (0..64)
        .map(|k| (k as f32 * 211.0, k as f32 * 97.0))
        .find(|&(x, z)| {
            march_cloud_transmittance_cpu(&cfg, [x, 0.0, z], [0.0, 1.0, 0.0], SUN, 0.0)
                .transmittance
                < 0.6
        })
        .expect("some column has cloud");
    let up = [0.0, 1.0, 0.0];
    let t_at = |alt: f32| march_cloud_transmittance_cpu(&cfg, [x, alt, z], up, SUN, 0.0);

    let below = t_at(500.0);
    assert!(below.transmittance < 1.0 && below.transmittance > 0.0);
    assert!((below.entry_m - 1000.0).abs() < 1e-3 && (below.exit_m - 2500.0).abs() < 1e-3);
    assert!(below.in_scatter > 0.0);

    // Inside the shell, looking sideways still crosses cloud.
    let inside = march_cloud_transmittance_cpu(&cfg, [x, 2200.0, z], [1.0, 0.0, 0.3], SUN, 0.0);
    assert!(inside.transmittance < 1.0, "{inside:?}");
    assert_eq!(inside.entry_m, 0.0);

    let above = t_at(3500.0);
    assert_eq!(above.transmittance, 1.0);
    assert_eq!(above.steps, 0);
    // Looking down from above re-enters the shell at the top.
    let down = march_cloud_transmittance_cpu(&cfg, [x, 3500.0, z], [0.0, -1.0, 0.0], SUN, 0.0);
    assert!((down.entry_m - 500.0).abs() < 1e-3 && down.transmittance < 1.0);

    // Climb from below the base to above the top: no jumps, and less cloud overhead as
    // the camera rises.
    let mut prev = t_at(1000.0).transmittance;
    let mut alt = 1000.0;
    while alt < 3500.0 {
        alt += 25.0;
        let t = t_at(alt).transmittance;
        assert!((t - prev).abs() < 0.12, "jump {prev} -> {t} at {alt} m");
        assert!(
            t >= prev - 0.02,
            "transmittance fell {prev} -> {t} at {alt} m"
        );
        prev = t;
    }
    assert_eq!(prev, 1.0);
}

#[test]
fn clouds_scroll_with_wind_deterministically() {
    let cfg = cloud_cfg();
    let p = [400.0, 2200.0, -300.0];
    let a = sample_cloud_density_cpu(&cfg, p, 7.0);
    assert_eq!(a, sample_cloud_density_cpu(&cfg, p, 7.0));
    let w = cfg.wind_velocity;
    let shifted = [p[0] + w[0] * 7.0, p[1] + w[1] * 7.0, p[2] + w[2] * 7.0];
    let b = sample_cloud_density_cpu(&cfg, shifted, 14.0);
    assert!((a - b).abs() < 1e-4, "{a} vs {b}");
}

// ---------------------------------------------------------------------------------------
// GPU particles
// ---------------------------------------------------------------------------------------

fn emitter(count: u32, lifetime: f32) -> ParticleEmitterGpu {
    ParticleEmitterGpu {
        position: [0.0, 1.0, 0.0],
        spawn_count: count,
        base_velocity: [0.0, 4.0, 0.0],
        velocity_jitter: 1.0,
        color_rgba: [1.0, 0.6, 0.2, 1.0],
        lifetime_min: lifetime,
        lifetime_max: lifetime,
        size_start: 0.2,
        size_end: 0.05,
        seed: 7,
        dt: 0.1,
        ..Default::default()
    }
}

#[test]
fn particle_layouts() {
    assert_eq!(size_of::<GpuParticle64B>(), 64);
    assert_eq!(size_of::<ParticleEmitterGpu>(), 96);
    assert_eq!(size_of::<DrawIndirectArgs16B>(), 16);
    assert_eq!(size_of::<GpuParticleCounters16B>(), 16);
    let args = DrawIndirectArgs16B {
        vertex_count: 6,
        instance_count: 9,
        first_vertex: 0,
        first_instance: 0,
    };
    let reference = wgpu::util::DrawIndirectArgs {
        vertex_count: 6,
        instance_count: 9,
        first_vertex: 0,
        first_instance: 0,
    };
    assert_eq!(bytemuck::bytes_of(&args), reference.as_bytes());
}

#[test]
fn particle_pool_emits_ages_recycles_and_counts_draws() {
    let mut pool = GpuParticlePool::new(64, 42);
    assert_eq!(pool.draw_args().instance_count, 0);
    assert_eq!(pool.emit_burst(&emitter(40, 0.35)), 40);
    pool.check_invariants().unwrap();
    assert_eq!(
        pool.draw_args(),
        DrawIndirectArgs16B {
            vertex_count: 6,
            instance_count: 40,
            first_vertex: 0,
            first_instance: 0
        }
    );
    assert_eq!(pool.free_stack().len(), 24);

    // Ages 0.1, 0.2, 0.3: everyone survives and moves.
    for _ in 0..3 {
        pool.step_cpu(0.1);
    }
    assert_eq!(pool.alive_count(), 40);
    let p = pool.particles()[pool.alive_list()[0] as usize];
    assert!((p.age - 0.3).abs() < 1e-5 && p.position[1] > 1.0);

    // A second burst overflows the pool: 24 fit, 16 drop.
    assert_eq!(pool.emit_burst(&emitter(40, 1.0)), 24);
    assert_eq!(pool.dropped_spawns(), 16);
    assert_eq!(pool.draw_args().instance_count, 64);
    assert!(pool.free_stack().is_empty());
    pool.check_invariants().unwrap();

    // Age 0.4 retires the first burst; its 40 slots go back on the free stack.
    pool.step_cpu(0.1);
    assert_eq!(pool.alive_count(), 24);
    assert_eq!(pool.free_stack().len(), 40);
    assert_eq!(pool.draw_args().instance_count, 24);
    pool.check_invariants().unwrap();

    // Recycled slots are reused without leaking.
    assert_eq!(pool.emit_burst(&emitter(40, 0.2)), 40);
    pool.check_invariants().unwrap();
    for _ in 0..20 {
        pool.step_cpu(0.1);
    }
    assert_eq!(pool.alive_count(), 0);
    assert_eq!(pool.free_stack().len(), 64);
    pool.check_invariants().unwrap();
    assert_eq!(
        pool.counters(),
        GpuParticleCounters16B {
            alive_in_count: 0,
            alive_out_count: 0,
            free_count: 64,
            dropped: 16
        }
    );
}

#[test]
fn particle_pool_is_deterministic_for_a_seed() {
    let run = |seed: u64| {
        let mut pool = GpuParticlePool::new(128, seed);
        let mut counts = Vec::new();
        for frame in 0..30u32 {
            pool.step_cpu(0.05);
            let mut e = emitter(9, 0.0);
            e.lifetime_min = 0.2;
            e.lifetime_max = 1.2;
            e.frame = frame;
            pool.emit_burst(&e);
            counts.push(pool.draw_args().instance_count);
        }
        pool.check_invariants().unwrap();
        (counts, pool.particles().to_vec())
    };
    let (a_counts, a_state) = run(5);
    let (b_counts, b_state) = run(5);
    assert_eq!(a_counts, b_counts);
    assert_eq!(a_state, b_state);
    let (_, c_state) = run(6);
    assert_ne!(a_state, c_state);
}

// ---------------------------------------------------------------------------------------
// WGSL
// ---------------------------------------------------------------------------------------

const SHADERS: [(&str, &str, &[&str]); 4] = [
    (
        "meshlet_hiz_cull",
        WGSL_MESHLET_HIZ_CULL_SHADER,
        &["cull_meshlets"],
    ),
    (
        "radiance_cascades",
        WGSL_RADIANCE_CASCADES_SHADER,
        &["trace_cascade"],
    ),
    (
        "volumetric_clouds",
        WGSL_VOLUMETRIC_CLOUDS_SHADER,
        &["march_clouds"],
    ),
    (
        "gpu_particles",
        WGSL_GPU_PARTICLES_COMPUTE_SHADER,
        &["update", "spawn", "finalize"],
    ),
];

fn struct_span(module: &wgpu::naga::Module, name: &str) -> usize {
    let ty = module
        .types
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("WGSL struct {name} not found"))
        .1;
    match &ty.inner {
        wgpu::naga::TypeInner::Struct { span, .. } => *span as usize,
        _ => panic!("{name} is not a struct"),
    }
}

#[test]
fn nextgen_wgsl_validates_with_naga_and_matches_rust_layouts() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    let mut modules = HashMap::new();
    for (name, src, entries) in SHADERS {
        let module =
            wgsl::parse_str(src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
        Validator::new(ValidationFlags::all(), Capabilities::default())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let found: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(found, entries, "{name} entry points");
        modules.insert(name, module);
    }
    let m = &modules["meshlet_hiz_cull"];
    assert_eq!(
        struct_span(m, "CullUniform"),
        size_of::<MeshletCullUniform288B>()
    );
    assert_eq!(struct_span(m, "MeshletDesc"), size_of::<MeshletDesc32B>());
    assert_eq!(
        struct_span(m, "MeshletBounds"),
        size_of::<MeshletBounds64B>()
    );
    assert_eq!(
        struct_span(m, "DrawIndexedIndirect"),
        size_of::<DrawIndexedIndirectArgs20B>()
    );
    let g = &modules["radiance_cascades"];
    assert_eq!(
        struct_span(g, "RcUniform"),
        size_of::<RadianceCascadeUniform224B>()
    );
    assert_eq!(struct_span(g, "SdfBox"), size_of::<SdfOccluderBox48B>());
    let c = &modules["volumetric_clouds"];
    assert_eq!(
        struct_span(c, "CloudParams"),
        size_of::<VolumetricCloudUniform80B>()
    );
    assert_eq!(
        struct_span(c, "CloudCamera"),
        size_of::<CloudCameraUniform96B>()
    );
    let p = &modules["gpu_particles"];
    assert_eq!(struct_span(p, "Particle"), size_of::<GpuParticle64B>());
    assert_eq!(struct_span(p, "Emitter"), size_of::<ParticleEmitterGpu>());
    assert_eq!(
        struct_span(p, "Counters"),
        size_of::<GpuParticleCounters16B>()
    );
    assert_eq!(
        struct_span(p, "DrawIndirect"),
        size_of::<DrawIndirectArgs16B>()
    );
}

#[test]
fn nextgen_wgsl_compiles_into_compute_pipelines_on_the_device() {
    let instance = wgpu::Instance::default();
    let Some(adapter) =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        // Hosts without a GPU adapter still get the Naga validation above.
        eprintln!("no wgpu adapter; skipping device pipeline compilation");
        return;
    };
    #[cfg(target_os = "macos")]
    assert_eq!(adapter.get_info().backend, wgpu::Backend::Metal);
    let (device, _queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
            .unwrap();
    for (name, src, entries) in SHADERS {
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(name),
            source: wgpu::ShaderSource::Wgsl(src.into()),
        });
        for entry in entries {
            let _pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            });
        }
        let error = pollster::block_on(device.pop_error_scope());
        assert!(error.is_none(), "{name}: {error:?}");
    }
}
