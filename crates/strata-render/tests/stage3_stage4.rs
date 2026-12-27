use glam::{Mat4, Vec2, Vec3, Vec4};
use image::{Rgba, RgbaImage};
use std::time::Instant;
use strata_render::{
    env_preset::EnvironmentPreset,
    geometry::{MeshBuilder, TerrainMeshBuilder},
    vfx::{VfxEmitOut, VfxRecipe},
    *,
};

fn pose(m: Mat4) -> PoseInstance80B {
    let r = m.transpose();
    PoseInstance80B {
        row0: r.x_axis.into(),
        row1: r.y_axis.into(),
        row2: r.z_axis.into(),
        ..Default::default()
    }
}

fn region_luma(pixels: &[u8], w: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> f64 {
    let mut acc = 0.0;
    let mut n = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * w + x) * 4) as usize;
            acc += 0.2126 * f64::from(pixels[i])
                + 0.7152 * f64::from(pixels[i + 1])
                + 0.0722 * f64::from(pixels[i + 2]);
            n += 1;
        }
    }
    acc / n.max(1) as f64
}

fn region_rgb(pixels: &[u8], w: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> [f64; 3] {
    let mut acc = [0.0; 3];
    let mut n = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * w + x) * 4) as usize;
            acc[0] += f64::from(pixels[i]);
            acc[1] += f64::from(pixels[i + 1]);
            acc[2] += f64::from(pixels[i + 2]);
            n += 1;
        }
    }
    let d = n.max(1) as f64;
    [acc[0] / d, acc[1] / d, acc[2] / d]
}

fn diff_pixels(a: &[u8], b: &[u8], thresh: u8) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(p, q)| {
            p[0].abs_diff(q[0]) > thresh
                || p[1].abs_diff(q[1]) > thresh
                || p[2].abs_diff(q[2]) > thresh
        })
        .count()
}

#[test]
fn csm_three_cascades_stabilized_and_renders_near_and_far_shadows() {
    let lighting = LightingParams {
        direction: Vec3::new(-0.45, 0.72, 0.52).normalize(),
        sun: Vec3::new(3.5, 3.1, 2.7),
        shadow_extent: 32.0,
        ..Default::default()
    };

    let cam_a = CameraDesc::perspective(
        Vec3::new(0.0, 4.0, 0.0),
        Vec3::new(0.0, 3.0, -20.0),
        0.78,
        16.0 / 9.0,
        0.1,
        500.0,
    );
    let cam_rot = CameraDesc::perspective(
        Vec3::new(0.0, 4.0, 0.0),
        Vec3::new(14.0, 1.0, -14.0),
        0.78,
        16.0 / 9.0,
        0.1,
        500.0,
    );
    let cam_shift = CameraDesc::perspective(
        Vec3::new(1.37, 4.0, -2.91),
        Vec3::new(1.37, 3.0, -22.91),
        0.78,
        16.0 / 9.0,
        0.1,
        500.0,
    );

    let c_a = compute_shadow_cascades(cam_a, lighting);
    let c_rot = compute_shadow_cascades(cam_rot, lighting);
    let c_shift = compute_shadow_cascades(cam_shift, lighting);

    // 1. Exact monotonic 3-cascade split distances (~26m, 105m, 420m).
    assert!((c_a.splits[0] - 26.0).abs() < 1e-4);
    assert!((c_a.splits[1] - 105.0).abs() < 1e-4);
    assert!((c_a.splits[2] - 420.0).abs() < 1e-4);
    assert!(c_a.radii[0] < c_a.radii[1] && c_a.radii[1] < c_a.radii[2]);

    // 2. Bounding-sphere radii must be 100% rotation- and translation-invariant (zero texel breathing!).
    for k in 0..3 {
        assert_eq!(
            c_a.radii[k], c_rot.radii[k],
            "cascade {k} radius changed on camera rotation"
        );
        assert_eq!(
            c_a.radii[k], c_shift.radii[k],
            "cascade {k} radius changed on camera translation"
        );
    }

    // 3. Texel-snapped stabilization: translating camera moves any fixed world point by an EXACT
    // integer number of shadow-map texels (zero sub-texel shadow swimming!).
    let world_pt = Vec4::new(5.2, 1.0, -18.4, 1.0);
    let half_tex = c_a.map_size as f32 * 0.5;
    for k in 0..3 {
        let p0 = c_a.matrices[k] * world_pt;
        let p1 = c_shift.matrices[k] * world_pt;
        let d_tex_x = (p1.x - p0.x) * half_tex;
        let d_tex_y = (p1.y - p0.y) * half_tex;
        let err_x = (d_tex_x - d_tex_x.round()).abs();
        let err_y = (d_tex_y - d_tex_y.round()).abs();
        assert!(
            err_x < 1e-3 && err_y < 1e-3,
            "cascade {k} texel drift ({d_tex_x:.4}, {d_tex_y:.4}) is not integer-snapped!"
        );
    }

    // 4. Real Metal GPU verification: tall pillars at z=-10m (cascade 0) and z=-45m (cascade 1) cast crisp shadows.
    let mut gpu = WgpuRenderer::open().unwrap();
    let gray = gpu
        .register_material(MaterialDesc {
            color: [0.55, 0.55, 0.55, 1.0],
            roughness: 0.78,
            metallic: 0.0,
            ..Default::default()
        })
        .unwrap();
    let mut box_m = MeshBuilder::default();
    box_m.add_beveled_box(Vec3::ONE, 0.04);
    let pillar = gpu.register_mesh(box_m, gray).unwrap();
    let floor_m = TerrainMeshBuilder::build(
        [4, 4],
        Vec2::new(-40.0, -80.0),
        Vec2::new(26.0, 26.0),
        &[0.0; 16],
        &[],
    )
    .unwrap();
    let floor = gpu.register_mesh(floor_m, gray).unwrap();

    let poses = [
        pose(
            Mat4::from_translation(Vec3::new(0.0, 3.0, -10.0))
                * Mat4::from_scale(Vec3::new(1.2, 3.0, 1.2)),
        ),
        pose(
            Mat4::from_translation(Vec3::new(0.0, 5.0, -45.0))
                * Mat4::from_scale(Vec3::new(2.2, 5.0, 2.2)),
        ),
    ];
    let ranges = [(pillar, 0, 2)];
    let terrain = TerrainRenderData {
        dirty: None,
        mesh: floor,
        wetness: 0.0,
    };
    let cam = CameraDesc::perspective(
        Vec3::new(0.0, 10.0, 6.0),
        Vec3::new(0.0, 0.0, -25.0),
        0.72,
        16.0 / 9.0,
        0.1,
        240.0,
    );
    let mut frame = FramePacket::scene(cam);
    frame.terrain = Some(&terrain);
    frame.lighting = LightingParams {
        direction: Vec3::new(-0.65, 0.62, 0.25).normalize(),
        sun: Vec3::new(4.2, 3.8, 3.4),
        shadow_extent: 32.0,
        ..Default::default()
    };
    frame.optics.gtao_strength = 0.0;

    let unshadowed = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    frame.poses = &poses;
    frame.mesh_ranges = &ranges;
    let shadowed = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();

    // Shadows cast to the right (+X) of both pillars must visibly darken the ground plane.
    let unsh_r = region_luma(&unshadowed, 320, 170, 70, 260, 155);
    let shad_r = region_luma(&shadowed, 320, 170, 70, 260, 155);
    assert!(
        shad_r < unsh_r - 6.0,
        "CSM shadows must darken floor receivers across cascades (shadowed={shad_r:.2}, unshadowed={unsh_r:.2})"
    );
}

#[test]
fn depth_prepass_gtao_and_contact_shadows_ground_crevices_on_metal() {
    let mut gpu = WgpuRenderer::open().unwrap();
    let matte = gpu
        .register_material(MaterialDesc {
            color: [0.58, 0.58, 0.58, 1.0],
            roughness: 0.85,
            metallic: 0.0,
            ..Default::default()
        })
        .unwrap();
    let mut box_m = MeshBuilder::default();
    box_m.add_beveled_box(Vec3::ONE, 0.03);
    let block = gpu.register_mesh(box_m, matte).unwrap();
    let floor_m = TerrainMeshBuilder::build(
        [4, 4],
        Vec2::new(-12.0, -12.0),
        Vec2::splat(8.0),
        &[0.0; 16],
        &[],
    )
    .unwrap();
    let floor = gpu.register_mesh(floor_m, matte).unwrap();
    let terrain = TerrainRenderData {
        dirty: None,
        mesh: floor,
        wetness: 0.0,
    };

    // Place a heavy hull block flush on the floor + a recessed interior corner wall.
    let poses = [
        pose(
            Mat4::from_translation(Vec3::new(0.0, 0.65, -0.6))
                * Mat4::from_scale(Vec3::new(1.4, 0.65, 1.0)),
        ),
        pose(
            Mat4::from_translation(Vec3::new(-1.6, 0.8, 0.3))
                * Mat4::from_scale(Vec3::new(0.4, 0.8, 1.2)),
        ),
        pose(
            Mat4::from_translation(Vec3::new(1.6, 0.8, 0.3))
                * Mat4::from_scale(Vec3::new(0.4, 0.8, 1.2)),
        ),
    ];
    let ranges = [(block, 0, 3)];
    let cam = CameraDesc::perspective(
        Vec3::new(0.0, 1.5, 4.2),
        Vec3::new(0.0, 0.35, -0.2),
        0.68,
        16.0 / 9.0,
        0.1,
        50.0,
    );

    // 1. Ambient-only test (sun = ZERO): verifies GTAO specifically darkens crevices & under-hull contact.
    let mut frame = FramePacket::scene(cam);
    frame.poses = &poses;
    frame.mesh_ranges = &ranges;
    frame.terrain = Some(&terrain);
    frame.lighting.sun = Vec3::ZERO;
    frame.sky.horizon = Vec3::new(0.45, 0.50, 0.58);
    frame.sky.zenith = Vec3::new(0.28, 0.36, 0.48);
    frame.optics.ssr_strength = 0.0;

    frame.optics.gtao_strength = 0.0;
    let no_gtao = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    frame.optics.gtao_strength = 1.0;
    let with_gtao = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();

    let seam_no_ao = region_luma(&no_gtao, 320, 95, 92, 225, 145);
    let seam_with_ao = region_luma(&with_gtao, 320, 95, 92, 225, 145);
    assert!(
        seam_with_ao < seam_no_ao - 2.5,
        "half-res GTAO must darken floor/wall crevice contact (with_ao={seam_with_ao:.2}, no_ao={seam_no_ao:.2})"
    );

    // 2. Grazing sunlight test: verifies Contact Shadows + GTAO work cleanly in 4x MSAA too!
    frame.lighting.sun = Vec3::new(3.8, 3.4, 3.0);
    frame.lighting.direction = Vec3::new(-0.82, 0.35, 0.42).normalize();
    gpu.set_render_scale_config(RenderScaleConfig {
        msaa_samples: 4,
        ..Default::default()
    });
    let msaa4_gtao = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    frame.optics.gtao_strength = 0.0;
    let msaa4_no_gtao = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    assert!(
        diff_pixels(&msaa4_gtao, &msaa4_no_gtao, 3) > 300,
        "GTAO + contact shadows must visibly modulate 4x MSAA shaded geometry"
    );
}

#[test]
fn projected_world_space_decals_modify_surface_glow_and_survive_recovery() {
    let mut gpu = WgpuRenderer::open().unwrap();

    // Build a 4x2 (128x64) decal atlas:
    // Slot 0 (col=0, row=0): vivid dark-crimson blast scorch disc
    // Slot 5 (col=1, row=1): dark char with glowing molten ember core
    let albedo = RgbaImage::from_fn(128, 64, |x, y| {
        let col = x / 32;
        let row = y / 32;
        let lx = (x % 32) as f32 / 32.0 * 2.0 - 1.0;
        let ly = (y % 32) as f32 / 32.0 * 2.0 - 1.0;
        let r = (lx * lx + ly * ly).sqrt();
        let a = if r < 0.85 { 245 } else { 0 };
        match (col, row) {
            (0, 0) => Rgba([18, 16, 16, a]),
            (1, 1) => Rgba([24, 14, 10, a]),
            _ => Rgba([128, 128, 128, 0]),
        }
    });
    let normal = RgbaImage::from_pixel(128, 64, Rgba([128, 128, 255, 255]));
    let arm = RgbaImage::from_pixel(128, 64, Rgba([220, 230, 0, 255]));
    let emissive = RgbaImage::from_fn(128, 64, |x, y| {
        let col = x / 32;
        let row = y / 32;
        let lx = (x % 32) as f32 / 32.0 * 2.0 - 1.0;
        let ly = (y % 32) as f32 / 32.0 * 2.0 - 1.0;
        let r = (lx * lx + ly * ly).sqrt();
        if col == 1 && row == 1 && r < 0.65 {
            Rgba([255, 110, 20, 255])
        } else {
            Rgba([0, 0, 0, 255])
        }
    });

    let h_alb = gpu.register_texture(albedo, true).unwrap();
    let h_nrm = gpu.register_texture(normal, false).unwrap();
    let h_arm = gpu.register_texture(arm, false).unwrap();
    let h_em = gpu.register_texture(emissive, true).unwrap();
    gpu.set_decal_atlas(h_alb, h_nrm, h_arm, h_em).unwrap();

    let concrete = gpu
        .register_material(MaterialDesc {
            color: [0.52, 0.54, 0.56, 1.0],
            roughness: 0.78,
            metallic: 0.0,
            ..Default::default()
        })
        .unwrap();
    let floor_m = TerrainMeshBuilder::build(
        [4, 4],
        Vec2::new(-10.0, -10.0),
        Vec2::splat(7.0),
        &[0.0; 16],
        &[],
    )
    .unwrap();
    let floor = gpu.register_mesh(floor_m, concrete).unwrap();
    let terrain = TerrainRenderData {
        dirty: None,
        mesh: floor,
        wetness: 0.0,
    };

    let cam = CameraDesc::perspective(
        Vec3::new(0.0, 5.2, 5.5),
        Vec3::new(0.0, 0.0, 0.0),
        0.72,
        16.0 / 9.0,
        0.1,
        50.0,
    );
    let mut frame = FramePacket::scene(cam);
    frame.terrain = Some(&terrain);
    frame.optics.ssr_strength = 0.0;

    let clean = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();

    let decals = [
        SurfaceMarkLayer {
            half_extents: [1.1, 1.1, 0.6],
            roll: -0.35,
            slot: 0,
            opacity: 0.95,
            emissive_gain: 0.0,
            ..Default::default()
        }
        .project([-1.4, 0.0, 0.0].into(), glam::Vec3::Y, 1.),
        SurfaceMarkLayer {
            half_extents: [1.1, 1.1, 0.6],
            roll: 0.4,
            slot: 5,
            opacity: 0.95,
            emissive_gain: 5.5,
            ..Default::default()
        }
        .project([1.4, 0.0, 0.0].into(), glam::Vec3::Y, 1.),
    ];
    frame.decals = &decals;
    let with_decals = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();

    // Left scorch decal must visibly darken the bright concrete floor.
    let left_clean = region_luma(&clean, 320, 80, 75, 135, 130);
    let left_scorch = region_luma(&with_decals, 320, 80, 75, 135, 130);
    assert!(
        left_scorch < left_clean - 12.0,
        "scorch decal must darken concrete floor (scorch={left_scorch:.2}, clean={left_clean:.2})"
    );

    // Right ember decal must emit bright warm orange/red HDR glow exceeding clean surface red channel.
    let right_clean = region_rgb(&clean, 320, 195, 82, 232, 122);
    let right_ember = region_rgb(&with_decals, 320, 195, 82, 232, 122);
    assert!(
        right_ember[0] > right_clean[0] + 15.0 && right_ember[0] > right_ember[2] + 55.0,
        "ember decal must emit warm orange HDR glow (ember={right_ember:?}, clean={right_clean:?})"
    );

    // Even in total darkness (sun = ZERO, dark sky), emissive ember decal must glow brightly!
    frame.lighting.sun = Vec3::ZERO;
    frame.sky.horizon = Vec3::splat(0.002);
    frame.sky.zenith = Vec3::splat(0.001);
    let dark_ember = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    let dark_core = region_rgb(&dark_ember, 320, 198, 86, 228, 118);
    assert!(
        dark_core[0] > 140.0 && dark_core[0] > dark_core[2] + 90.0,
        "ember decal must self-illuminate in darkness (dark_core={dark_core:?})"
    );

    // Top-left sky region must remain untouched outside decal box bounds.
    assert_eq!(&clean[0..40], &with_decals[0..40]);
}

#[test]
fn volumetric_fog_ssr_agx_dual_kawase_bloom_and_temporal_auto_exposure() {
    let mut gpu = WgpuRenderer::open().unwrap();
    let matte = gpu
        .register_material(MaterialDesc {
            color: [0.22, 0.25, 0.28, 1.0],
            roughness: 0.72,
            metallic: 0.1,
            ..Default::default()
        })
        .unwrap();
    let beacon = gpu
        .register_material(MaterialDesc {
            color: [1.0, 0.22, 0.04, 1.0],
            emission: Vec3::new(26.0, 4.5, 0.25),
            roughness: 0.2,
            metallic: 0.0,
            ..Default::default()
        })
        .unwrap();

    let mut box_m = MeshBuilder::default();
    box_m.add_beveled_box(Vec3::ONE, 0.05);
    let wall = gpu.register_mesh(box_m.clone(), matte).unwrap();
    let beacon_mesh = gpu.register_mesh(box_m, beacon).unwrap();
    let floor_m = TerrainMeshBuilder::build(
        [4, 4],
        Vec2::new(-20.0, -30.0),
        Vec2::splat(16.0),
        &[0.0; 16],
        &[],
    )
    .unwrap();
    let floor = gpu.register_mesh(floor_m, matte).unwrap();
    let terrain = TerrainRenderData {
        dirty: None,
        mesh: floor,
        wetness: 0.98,
    };

    let poses = [
        // Two ruined pillars casting volumetric sun shafts
        pose(
            Mat4::from_translation(Vec3::new(-2.4, 2.5, -6.0))
                * Mat4::from_scale(Vec3::new(0.7, 2.5, 0.7)),
        ),
        pose(
            Mat4::from_translation(Vec3::new(2.4, 2.5, -6.0))
                * Mat4::from_scale(Vec3::new(0.7, 2.5, 0.7)),
        ),
        // Bright HDR orange-red beacon reflecting in wet puddles and testing AgX highlight desaturation
        pose(
            Mat4::from_translation(Vec3::new(0.0, 1.5, -5.2))
                * Mat4::from_scale(Vec3::new(0.9, 1.4, 0.4)),
        ),
    ];
    let ranges = [(wall, 0, 2), (beacon_mesh, 2, 1)];
    let lights = [PointLight3D {
        position_radius: [0.0, 1.8, -5.0, 12.0],
        color_intensity: [1.0, 0.42, 0.10, 24.0],
        ..Default::default()
    }];

    let cam = CameraDesc::perspective(
        Vec3::new(0.0, 1.4, 5.5),
        Vec3::new(0.0, 0.9, -5.0),
        0.72,
        16.0 / 9.0,
        0.1,
        120.0,
    );

    let mut frame = FramePacket::scene(cam);
    frame.poses = &poses;
    frame.mesh_ranges = &ranges;
    frame.terrain = Some(&terrain);
    frame.lights = &lights;
    frame.lighting = LightingParams {
        direction: Vec3::new(0.15, 0.32, -0.93).normalize(),
        sun: Vec3::new(4.5, 3.5, 2.4),
        shadow_extent: 32.0,
        ..Default::default()
    };
    frame.sky.weather = WeatherParams {
        mode: WeatherMode::Haze,
        density: 0.025,
        wetness: 0.95,
        rain_intensity: 0.0,
    };
    frame.optics.bloom = 0.25;
    frame.optics.anamorphic = 0.22;

    // 1. Volumetric fog + sun shafts & explosion light halos must visibly illuminate haze volume.
    frame.optics.volumetric_fog = 0.0;
    let no_vol = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    frame.optics.volumetric_fog = 1.5;
    let with_vol = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    assert!(
        diff_pixels(&no_vol, &with_vol, 3) > 800,
        "half-res volumetric fog + sun shafts must visibly scatter into HDR"
    );

    // 2. SSR must reflect the bright red-orange beacon onto the foreground wet puddles without planar mirror redraw.
    frame.optics.ssr_strength = 0.0;
    let no_ssr = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    frame.optics.ssr_strength = 1.0;
    let with_ssr = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    let puddle_no_ssr = region_rgb(&no_ssr, 320, 120, 125, 200, 175);
    let puddle_with_ssr = region_rgb(&with_ssr, 320, 120, 125, 200, 175);
    assert!(
        puddle_with_ssr[0] > puddle_no_ssr[0] + 5.0 || diff_pixels(&no_ssr, &with_ssr, 5) > 250,
        "SSR must reflect bright scene geometry onto wet puddles (with={puddle_with_ssr:?}, without={puddle_no_ssr:?})"
    );

    // 3. AgX Filmic Tonemapping: smooth highlight desaturation on ultra-bright HDR orange beacon (distinct from ACES).
    frame.optics.tonemap = TonemapMode::Aces;
    let aces_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    frame.optics.tonemap = TonemapMode::Agx;
    let agx_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    frame.optics.tonemap = TonemapMode::AgxPunchy;
    let agx_punchy_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 180))
        .unwrap();
    assert!(
        diff_pixels(&aces_px, &agx_px, 4) > 500,
        "AgX must differ cleanly from ACES"
    );
    assert!(
        diff_pixels(&agx_px, &agx_punchy_px, 4) > 500,
        "AgX Punchy must differ from base AgX"
    );
    // On the ultra-bright (26.0, 4.5, 0.25) orange beacon core at screen center, AgX must desaturate blue channel upward toward clean white!
    let agx_core = region_rgb(&agx_px, 320, 152, 74, 168, 96);
    assert!(
        agx_core[0] > 210.0 && agx_core[1] > 160.0 && agx_core[2] > 90.0,
        "AgX must smoothly desaturate ultra-bright orange HDR highlights toward white, got {agx_core:?}"
    );

    // 4. Temporal EV100 Auto-Exposure: deterministic when 0.0, smoothly adapts downward on bright scene when > 0.0!
    frame.optics.auto_exposure = 0.0;
    let det_a = gpu.render_offscreen_rgba(&frame, 160, 90).unwrap();
    let det_b = gpu.render_offscreen_rgba(&frame, 160, 90).unwrap();
    assert_eq!(
        det_a, det_b,
        "fixed exposure (auto_exposure=0) must be bit-deterministic"
    );

    // Stare at an intensely bright HDR sky/sun to trigger downward EV100 eye adaptation.
    let mut bright = FramePacket::scene(cam);
    bright.sky.horizon = Vec3::new(3.5, 3.8, 4.2);
    bright.sky.zenith = Vec3::new(2.2, 2.8, 3.6);
    bright.optics.tonemap = TonemapMode::Agx;
    bright.optics.auto_exposure = 4.5;
    bright.sky.time = 0.0;
    let first_adapt = gpu
        .validated(|g| g.render_offscreen_rgba(&bright, 160, 90))
        .unwrap();
    let mut last_adapt = first_adapt.clone();
    for step in 1..=14 {
        bright.sky.time = step as f32 * 0.05;
        last_adapt = gpu.render_offscreen_rgba(&bright, 160, 90).unwrap();
    }
    let luma_start = region_luma(&first_adapt, 160, 20, 15, 140, 75);
    let luma_end = region_luma(&last_adapt, 160, 20, 15, 140, 75);
    assert!(
        luma_end < luma_start - 10.0,
        "temporal EV100 auto-exposure must adapt brightness down when staring at bright HDR sky (start={luma_start:.2}, end={luma_end:.2})"
    );

    // 5. EnvironmentPreset JSON roundtrip with new Stage 3 fields.
    let preset = EnvironmentPreset::from_json(
        r#"{"tonemap":"agx_punchy","auto_exposure":1.5,"gtao_strength":0.9,"volumetric_fog":1.2,"ssr_strength":0.85}"#,
    )
    .unwrap();
    let mut pframe = FramePacket::scene(cam);
    preset.apply_to_frame(&mut pframe);
    assert_eq!(pframe.optics.tonemap, TonemapMode::AgxPunchy);
    assert_eq!(pframe.optics.auto_exposure, 1.5);
    assert_eq!(pframe.optics.gtao_strength, 0.9);
    assert_eq!(pframe.optics.volumetric_fog, 1.2);
    assert_eq!(pframe.optics.ssr_strength, 0.85);
}

#[test]
fn six_point_pyro_flipbooks_heat_haze_shockwaves_and_1080p_performance() {
    let mut gpu = WgpuRenderer::open().unwrap();

    // 1. Create custom directional 6-point flipbook textures (4x4 grid, 64x64) where
    // +X (Right, R channel) is bright on right half of puff and -X (Left, G channel) is bright on left half!
    let rlt = RgbaImage::from_fn(64, 64, |x, y| {
        let lx = (x % 16) as f32 / 16.0 * 2.0 - 1.0;
        let ly = 1.0 - (y % 16) as f32 / 16.0 * 2.0;
        let r = (lx * lx + ly * ly).sqrt();
        let a = ((1.0 - r).clamp(0.0, 1.0) * 255.0) as u8;
        let right = ((lx * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
        let left = (((-lx) * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
        let top = ((ly * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
        Rgba([right, left, top, a])
    });
    let bbf = RgbaImage::from_fn(64, 64, |x, y| {
        let lx = (x % 16) as f32 / 16.0 * 2.0 - 1.0;
        let ly = 1.0 - (y % 16) as f32 / 16.0 * 2.0;
        let r = (lx * lx + ly * ly).sqrt();
        let a = ((1.0 - r).clamp(0.0, 1.0) * 255.0) as u8;
        let bottom = (((-ly) * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
        let back = ((r.clamp(0.0, 1.0)) * 200.0) as u8;
        let front = ((1.0 - r).clamp(0.0, 1.0) * 220.0) as u8;
        Rgba([bottom, back, front, a])
    });
    let fire = RgbaImage::from_fn(64, 64, |x, y| {
        let lx = (x % 16) as f32 / 16.0 * 2.0 - 1.0;
        let ly = 1.0 - (y % 16) as f32 / 16.0 * 2.0;
        let r = (lx * lx + ly * ly).sqrt();
        let heat = ((1.0 - r * 1.2).clamp(0.0, 1.0) * 255.0) as u8;
        Rgba([heat, heat, heat, heat])
    });

    let set = PyroFlipbookSet {
        explo_rlt: gpu.register_texture(rlt.clone(), false).unwrap(),
        explo_bbf: gpu.register_texture(bbf.clone(), false).unwrap(),
        explo_fire: gpu.register_texture(fire, false).unwrap(),
        smoke_rlt: gpu.register_texture(rlt, false).unwrap(),
        smoke_bbf: gpu.register_texture(bbf, false).unwrap(),
        grid_cols: 4,
        grid_rows: 4,
    };
    gpu.set_pyro_flipbooks(set).unwrap();

    let cam = CameraDesc::perspective(
        Vec3::new(0.0, 1.5, 5.2),
        Vec3::new(0.0, 1.5, 0.0),
        0.68,
        16.0 / 9.0,
        0.1,
        80.0,
    );

    // 2. Verify 6-way directional sun lighting: sun on +X lights right side of smoke puff, sun on -X lights left side!
    let smoke = [BillboardFx3D {
        rotation: 0.0,
        center: Vec3::new(0.0, 1.5, 0.0),
        velocity: Vec3::Y,
        radius: 1.4,
        color: Vec3::splat(0.65),
        opacity: 0.95,
        age: 0.35,
        kind: ParticleKind::Smoke,
    }];
    let mut frame = FramePacket::scene(cam);
    frame.fx_billboards = &smoke;
    frame.sky.horizon = Vec3::splat(0.02);
    frame.sky.zenith = Vec3::splat(0.01);
    frame.lighting.sun = Vec3::new(4.5, 4.2, 3.8);
    frame.optics.tonemap = TonemapMode::Agx;

    frame.lighting.direction = Vec3::new(1.0, 0.05, 0.05).normalize();
    let sun_right = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 256, 144))
        .unwrap();
    frame.lighting.direction = Vec3::new(-1.0, 0.05, 0.05).normalize();
    let sun_left = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 256, 144))
        .unwrap();
    assert!(
        diff_pixels(&sun_right, &sun_left, 6) > 300,
        "6-point lightmap smoke must visibly shift illumination direction when sun moves +X -> -X"
    );

    // Move camera and puff together across four former roll-hash cells.
    let delta = Vec3::X * 0.5;
    let moved = [BillboardFx3D {
        center: smoke[0].center + delta,
        ..smoke[0]
    }];
    let mut tracked = FramePacket::scene(CameraDesc::perspective(
        cam.eye_pos + delta,
        smoke[0].center + delta,
        0.68,
        16. / 9.,
        0.1,
        80.,
    ));
    tracked.sky = frame.sky;
    tracked.optics = frame.optics;
    tracked.lighting = frame.lighting;
    tracked.fx_billboards = &moved;
    let translated = gpu.render_offscreen_rgba(&tracked, 256, 144).unwrap();
    let turned = [BillboardFx3D {
        rotation: 1.4,
        ..moved[0]
    }];
    tracked.fx_billboards = &turned;
    let rotated = gpu.render_offscreen_rgba(&tracked, 256, 144).unwrap();
    assert!(
        diff_pixels(&sun_left, &translated, 2) < 12,
        "camera-tracked smoke changed orientation"
    );
    assert!(
        diff_pixels(&rotated, &translated, 4) > 100,
        "roll must change the directional texture"
    );

    // 3. Verify nearby explosion point light scatters warm orange radiance through the dense smoke puff.
    frame.lighting.sun = Vec3::ZERO;
    let unlit_smoke = gpu.render_offscreen_rgba(&frame, 256, 144).unwrap();
    let explo_light = [PointLight3D {
        position_radius: [0.4, 1.2, 1.0, 6.0],
        color_intensity: [1.0, 0.35, 0.05, 22.0],
        ..Default::default()
    }];
    frame.lights = &explo_light;
    let lit_smoke = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 256, 144))
        .unwrap();
    let unlit_rgb = region_rgb(&unlit_smoke, 256, 95, 40, 160, 105);
    let lit_rgb = region_rgb(&lit_smoke, 256, 95, 40, 160, 105);
    assert!(
        lit_rgb[0] > unlit_rgb[0] + 25.0,
        "dynamic explosion point lights must scatter warm light through 6-way smoke (lit={lit_rgb:?}, unlit={unlit_rgb:?})"
    );

    // 4. Verify Blackbody emission cools from bright early detonation (age=0.05) to darker cooled soot (age=0.88).
    frame.lights = &[];
    let hot_blast = [BillboardFx3D {
        rotation: 0.0,
        center: Vec3::new(0.0, 1.5, 0.0),
        velocity: Vec3::Y,
        radius: 1.3,
        color: Vec3::ONE,
        opacity: 1.0,
        age: 0.05,
        kind: ParticleKind::Blast,
    }];
    let cool_blast = [BillboardFx3D {
        age: 0.88,
        ..hot_blast[0]
    }];
    frame.fx_billboards = &hot_blast;
    let hot_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 256, 144))
        .unwrap();
    frame.fx_billboards = &cool_blast;
    let cool_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 256, 144))
        .unwrap();
    let hot_luma = region_luma(&hot_px, 256, 95, 40, 160, 105);
    let cool_luma = region_luma(&cool_px, 256, 95, 40, 160, 105);
    assert!(
        hot_luma > cool_luma + 35.0,
        "blackbody explosion core must be far brighter at ignition than cooled late soot (hot={hot_luma:.2}, cool={cool_luma:.2})"
    );

    // 5. Verify Screen-Space Heat-Haze Shockwave (kind 16) refracts background stripes cleanly.
    let stripe_tex = gpu
        .register_texture(
            RgbaImage::from_fn(64, 64, |x, _y| {
                if (x / 4) % 2 == 0 {
                    Rgba([220, 230, 240, 255])
                } else {
                    Rgba([18, 24, 34, 255])
                }
            }),
            true,
        )
        .unwrap();
    let stripe_mat = gpu
        .register_material(MaterialDesc {
            color: [1.0; 4],
            albedo: Some(stripe_tex),
            roughness: 0.8,
            ..Default::default()
        })
        .unwrap();
    let mut wall_b = MeshBuilder::default();
    wall_b.add_beveled_box(Vec3::new(6.0, 4.0, 0.2), 0.02);
    let bg_wall = gpu.register_mesh(wall_b, stripe_mat).unwrap();
    let bg_poses = [pose(Mat4::from_translation(Vec3::new(0.0, 1.5, -2.5)))];
    let bg_ranges = [(bg_wall, 0, 1)];

    let mut shock_frame = FramePacket::scene(cam);
    shock_frame.poses = &bg_poses;
    shock_frame.mesh_ranges = &bg_ranges;
    shock_frame.lighting.sun = Vec3::new(3.0, 3.0, 3.0);
    shock_frame.lighting.direction = Vec3::new(0.2, 0.5, 0.85).normalize();
    let no_shock = gpu
        .validated(|g| g.render_offscreen_rgba(&shock_frame, 256, 144))
        .unwrap();
    let shock = [BillboardFx3D {
        rotation: 0.0,
        center: Vec3::new(0.0, 1.0, 0.2),
        velocity: Vec3::Y,
        radius: 2.2,
        color: Vec3::new(0.9, 0.75, 0.55),
        opacity: 0.95,
        age: 0.22,
        kind: ParticleKind::ShockDisc,
    }];
    shock_frame.fx_billboards = &shock;
    let with_shock = gpu
        .validated(|g| g.render_offscreen_rgba(&shock_frame, 256, 144))
        .unwrap();
    assert!(
        diff_pixels(&no_shock, &with_shock, 5) > 250,
        "heat-haze shockwave ring must visibly refract the background scene"
    );

    // 6. Full Stage 3 + Stage 4 1080p Metal Performance Benchmark (no CPU readback stall).
    let recipe = VfxRecipe::sample_detonation();
    let mut fx_out = VfxEmitOut::default();
    recipe.evaluate(
        0.16,
        Vec3::new(0.0, 0.4, -4.0),
        Vec3::Y,
        0.0,
        42,
        &mut fx_out,
    );
    let floor_m = TerrainMeshBuilder::build(
        [8, 8],
        Vec2::new(-25.0, -25.0),
        Vec2::splat(7.0),
        &vec![0.0; 64],
        &[],
    )
    .unwrap();
    let floor = gpu.register_mesh(floor_m, stripe_mat).unwrap();
    let terrain = TerrainRenderData {
        dirty: None,
        mesh: floor,
        wetness: 0.9,
    };
    let decals = [SurfaceMarkLayer {
        half_extents: [2.2, 2.2, 0.8],
        roll: -0.2,
        slot: 0,
        opacity: 0.9,
        emissive_gain: 2.0,
        ..Default::default()
    }
    .project([0.0, 0.0, -4.0].into(), glam::Vec3::Y, 1.)];
    let mut bench_frame = FramePacket::scene(CameraDesc::perspective(
        Vec3::new(0.0, 2.4, 7.5),
        Vec3::new(0.0, 1.2, -4.0),
        0.72,
        16.0 / 9.0,
        0.1,
        240.0,
    ));
    bench_frame.poses = &bg_poses;
    bench_frame.mesh_ranges = &bg_ranges;
    bench_frame.terrain = Some(&terrain);
    fx_out.surface_marks.extend(decals);
    bench_frame.sky.weather = WeatherParams {
        mode: WeatherMode::Haze,
        density: 0.015,
        wetness: 0.9,
        rain_intensity: 0.0,
    };
    bench_frame.optics.tonemap = TonemapMode::AgxPunchy;
    bench_frame.optics.auto_exposure = 1.5;
    fx_out.apply_to_frame(&mut bench_frame);

    let target = gpu.create_frame_target(1920, 1080).unwrap();
    // Warm up GPU pipelines & IBL cache
    for i in 0..3 {
        bench_frame.sky.time = i as f32 * 0.016;
        let fence = gpu.submit_frame(&bench_frame, &target).unwrap();
        gpu.wait_frame(fence);
    }
    let mut times_ms = Vec::with_capacity(10);
    for i in 0..10 {
        bench_frame.sky.time = (3 + i) as f32 * 0.016;
        let t0 = Instant::now();
        let fence = gpu.submit_frame(&bench_frame, &target).unwrap();
        gpu.wait_frame(fence);
        times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    times_ms.sort_by(|a, b| a.total_cmp(b));
    let median_ms = times_ms[times_ms.len() / 2];
    println!(
        "Stage 3+4 1080p Metal full-pipeline median: {median_ms:.2} ms (min={:.2} ms, max={:.2} ms) on {}",
        times_ms[0],
        times_ms[times_ms.len() - 1],
        gpu.adapter.name
    );
    // Sanity bound even under unoptimized debug build on Metal!
    assert!(
        median_ms < 25.0,
        "1080p Stage 3+4 Metal frame exceeded 25ms debug safety bound ({median_ms:.2} ms)"
    );
}

#[test]
fn water_animates_receives_light_and_skips_secondary_geometry_passes() {
    let mut gpu = WgpuRenderer::open().unwrap();
    let water = gpu
        .register_material(MaterialDesc {
            surface_kind: SurfaceKind::Water,
            ..Default::default()
        })
        .unwrap();
    let surface = TerrainMeshBuilder::build(
        [2, 2],
        Vec2::new(-30., -40.),
        Vec2::new(60., 50.),
        &[0.; 4],
        &[],
    )
    .unwrap();
    let mesh = gpu.register_mesh(surface, water).unwrap();
    let ranges = [(mesh, 0, 1)];
    let poses = [pose(Mat4::IDENTITY)];
    let mut f = FramePacket::scene(CameraDesc::perspective(
        Vec3::new(0., 1.5, 5.),
        Vec3::new(0., 0., -6.),
        0.75,
        2.,
        0.05,
        100.,
    ));
    f.poses = &poses;
    f.optics.gtao_strength = 0.;
    f.optics.ssr_strength = 0.;
    let render = |gpu: &mut WgpuRenderer, f: &FramePacket| {
        gpu.validated(|g| g.render_offscreen_rgba(f, 192, 96))
            .unwrap()
    };
    for planar in [false, true] {
        gpu.set_render_scale_config(RenderScaleConfig {
            planar_reflections: planar,
            ..Default::default()
        });
        f.mesh_ranges = &[];
        render(&mut gpu, &f);
        render(&mut gpu, &f);
        let empty_draws = gpu.telemetry().draw_calls;
        f.mesh_ranges = &ranges;
        let first = render(&mut gpu, &f);
        assert_eq!(
            gpu.telemetry().draw_calls,
            empty_draws + 2,
            "main depth and color only"
        );
        f.sky.time += 0.7;
        let later = render(&mut gpu, &f);
        assert!(diff_pixels(&first, &later, 2) > 100, "wave animation");
    }
    gpu.set_render_scale_config(RenderScaleConfig::default());
    f.optics.ssr_strength = 1.;
    render(&mut gpu, &f);
    let ssr_draws = gpu.telemetry().draw_calls;
    f.optics.ssr_strength = 0.;
    let unlit = render(&mut gpu, &f);
    assert!(ssr_draws > gpu.telemetry().draw_calls, "water enables SSR");

    let lamp = [PointLight3D {
        position_radius: [0., 1.4, -4., 15.],
        color_intensity: [1., 0.26, 0.08, 18.],
        ..Default::default()
    }];
    f.lights = &lamp;
    assert!(
        diff_pixels(&unlit, &render(&mut gpu, &f), 2) > 20,
        "local glint"
    );
    f.optics.mode = OpticsMode::ThermalWhiteHot;
    let thermal = render(&mut gpu, &f);
    f.lights = &[];
    f.lighting.sun = Vec3::ZERO;
    assert_eq!(thermal, render(&mut gpu, &f));
}

#[test]
fn impact_material_is_local_facing_and_keeps_a_cooling_tail() {
    let mut gpu = WgpuRenderer::open().unwrap();
    let material = gpu.register_material(MaterialDesc::default()).unwrap();
    let mut panel = MeshBuilder::default();
    panel.add_beveled_box(Vec3::new(1., 1., 0.035), 0.01);
    let mesh = gpu.register_mesh(panel, material).unwrap();
    let ranges = [(mesh, 0, 1)];
    let camera = |z| CameraDesc::perspective(Vec3::Z * z, Vec3::ZERO, 0.85, 1., 0.05, 10.);
    let mut f = FramePacket::scene(camera(3.));
    f.mesh_ranges = &ranges;
    let clean = [pose(Mat4::IDENTITY)];
    f.poses = &clean;
    let mut marked = clean;
    marked[0].meta1[1] = 4.;
    let render = |f: &FramePacket| gpu.render_offscreen_rgba(f, 128, 128).unwrap();
    let baseline = render(&f);
    f.poses = &marked;
    assert_eq!(baseline, render(&f));
    let fresh = BoneScar3D {
        local_position_radius: [0., 0., 0.035, 0.32],
        local_normal: [0., 0., 1., 0.],
        heat: 1.,
        ..Default::default()
    };
    f.scars = std::slice::from_ref(&fresh);
    assert!(diff_pixels(&baseline, &render(&f), 3) > 40);
    f.camera_desc = Some(camera(-3.));
    let back = render(&f);
    f.scars = &[];
    assert_eq!(back, render(&f), "thin back face");
    f.camera_desc = Some(camera(3.));
    f.optics.mode = OpticsMode::ThermalWhiteHot;
    let ambient = region_luma(&render(&f), 128, 62, 62, 66, 66);
    let cooling = BoneScar3D { age: 24., ..fresh };
    f.scars = std::slice::from_ref(&cooling);
    let warm = region_luma(&render(&f), 128, 62, 62, 66, 66);
    f.scars = std::slice::from_ref(&fresh);
    let hot = region_luma(&render(&f), 128, 62, 62, 66, 66);
    assert!(hot > warm + 10. && warm > ambient + 10.);
}

#[test]
fn ui_lines_keep_pixel_width_after_upscale_and_draw_over_quads() {
    let mut gpu = WgpuRenderer::open().unwrap();
    gpu.set_render_scale_config(RenderScaleConfig {
        max_internal_width: 96,
        max_internal_height: 48,
        ..Default::default()
    });
    let black = gpu
        .register_texture(RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 255])), false)
        .unwrap();
    let mut f = FramePacket::scene(CameraDesc::perspective(
        Vec3::Z,
        Vec3::ZERO,
        0.8,
        2.,
        0.1,
        10.,
    ));
    let quad = [UiOverlayQuad::new([0., 0., 1., 1.], black, [1.; 4])];
    f.ui_overlays = &quad;
    let lines = [
        UiLine2D {
            start: [0.75, 0.75],
            end: [0.25, 0.25],
            thickness_px: 3.,
            tint: [1.; 4],
        },
        UiLine2D {
            start: [0.25, 0.75],
            end: [0.25, 0.75],
            thickness_px: 3.,
            tint: [1.; 4],
        },
    ];
    f.ui_lines = &lines;
    let pixels = gpu
        .validated(|g| g.render_offscreen_rgba(&f, 192, 96))
        .unwrap();
    assert_eq!(gpu.telemetry().scene_size, [96, 48]);
    let start = Vec2::new(48., 24.);
    let axis = Vec2::new(96., 48.);
    for (i, pixel) in pixels.chunks_exact(4).enumerate() {
        let delta = Vec2::new((i % 192) as f32 + 0.5, (i / 192) as f32 + 0.5) - start;
        let along = delta.dot(axis.normalize());
        let width = delta.dot(axis.normalize().perp()).abs();
        if along > 0.01 && along < axis.length() - 0.01 && width < 1.49 {
            assert_eq!(pixel, [255; 4]);
        } else if along < -0.01 || along > axis.length() + 0.01 || width > 1.51 {
            assert_eq!(pixel, [0, 0, 0, 255]);
        }
    }
}

#[test]
fn ridge_preset_invalidates_reflections_and_camera_motion_reuses_them() {
    let legacy = EnvironmentPreset::from_json("{}").unwrap();
    assert_eq!(legacy.ridge_strength, 1.);
    assert_eq!(legacy.panorama_horizon_crop, 0.22);
    assert!(EnvironmentPreset::from_json(r#"{"panorama_horizon_crop":1.1}"#).is_err());
    let studio =
        EnvironmentPreset::from_json(r#"{"ridge_strength":0,"panorama_horizon_crop":0}"#).unwrap();
    let gpu = WgpuRenderer::open().unwrap();
    let camera = |x| {
        CameraDesc::perspective(
            Vec3::new(x, 0., 0.),
            Vec3::new(x, 0., -1.),
            0.6,
            2.,
            0.1,
            100.,
        )
    };
    let mut f = FramePacket::scene(camera(0.));
    f.optics.mode = OpticsMode::ThermalIronbow;
    let render = |f: &FramePacket| gpu.render_offscreen_rgba(f, 192, 96).unwrap();
    let ridges = render(&f);
    f.camera_desc = Some(camera(1.));
    render(&f);
    let cached_draws = gpu.telemetry().draw_calls;
    studio.apply_to_frame(&mut f);
    let smooth = render(&f);
    assert!(gpu.telemetry().draw_calls > cached_draws);
    assert!(diff_pixels(&ridges, &smooth, 6) > 100);
    f.camera_desc = Some(camera(2.));
    f.sky.time = 0.25;
    render(&f);
    assert_eq!(gpu.telemetry().draw_calls, cached_draws);
}

#[test]
fn night_exposure_adapts_and_restarts_on_mode_entry() {
    let gpu = WgpuRenderer::open().unwrap();
    let mut f = FramePacket::scene(CameraDesc::perspective(
        Vec3::Z,
        Vec3::ZERO,
        0.8,
        1.,
        0.1,
        10.,
    ));
    f.optics.auto_exposure = 6.;
    f.optics.mode = OpticsMode::NightVision;
    f.sky.ridge_strength = 0.;
    f.sky.horizon = Vec3::splat(1.4);
    f.sky.zenith = Vec3::splat(0.9);
    f.lighting.sun = Vec3::ZERO;
    let render = |f: &FramePacket| gpu.render_offscreen_rgba(f, 96, 96).unwrap();
    let first = render(&f);
    for i in 1..=6 {
        f.sky.time = i as f32 * 0.1;
        render(&f);
    }
    let last = render(&f);
    assert!(region_luma(&last, 96, 12, 12, 84, 84) + 2. < region_luma(&first, 96, 12, 12, 84, 84));
    f.optics.mode = OpticsMode::Standard;
    render(&f);
    f.sky.time = 0.;
    f.optics.mode = OpticsMode::NightVision;
    assert_eq!(render(&f), first);
}

#[test]
fn spotlight_lights_a_dark_receiver_and_a_blocker_casts_a_shadow() {
    let mut gpu = WgpuRenderer::open().unwrap();
    let gray = gpu
        .register_material(MaterialDesc {
            color: [0.55, 0.55, 0.55, 1.],
            metallic: 0.,
            roughness: 0.8,
            ..Default::default()
        })
        .unwrap();
    let mut box_mesh = MeshBuilder::default();
    box_mesh.add_beveled_box(Vec3::ONE, 0.02);
    let mesh = gpu.register_mesh(box_mesh, gray).unwrap();
    let poses = [
        pose(Mat4::from_translation(-0.2 * Vec3::Z) * Mat4::from_scale(Vec3::new(5., 4., 0.2))),
        pose(Mat4::from_translation(Vec3::new(-2., 0., 2.5)) * Mat4::from_scale(Vec3::splat(0.33))),
    ];
    let cam = CameraDesc::perspective(Vec3::Z * 7., Vec3::ZERO, 0.8, 1.5, 0.1, 30.);
    let mut f = FramePacket::scene(cam);
    let receiver = [(mesh, 0, 1)];
    let both = [(mesh, 0, 2)];
    f.poses = &poses;
    f.mesh_ranges = &receiver;
    f.sky.horizon = Vec3::splat(0.008);
    f.sky.zenith = Vec3::splat(0.002);
    f.sky.ambient_scale = 0.04;
    f.lighting.sun = Vec3::ZERO;
    f.optics.bloom = 0.;
    f.optics.anamorphic = 0.;
    f.optics.gtao_strength = 0.;
    f.optics.ssr_strength = 0.;
    let render = |f: &FramePacket| gpu.render_offscreen_rgba(f, 240, 160).unwrap();
    let center = |pixels: &[u8]| region_luma(pixels, 240, 116, 76, 124, 84);
    let dark = center(&render(&f));
    let spot = [SpotlightDesc {
        origin: Vec3::new(-4., 0., 5.),
        direction: Vec3::new(4., 0., -5.),
        length: 12.,
        end_radius: 5.,
        color: Vec3::ONE,
        intensity: 320.,
        density: 0.,
        inner_cone_ratio: 0.4,
    }];
    f.spotlights = &spot;
    let lit = center(&render(&f));
    f.mesh_ranges = &both;
    let shadowed = render(&f);
    let blocked = center(&shadowed);
    let adjacent = region_luma(&shadowed, 240, 151, 76, 159, 84);
    assert!(dark < 18. && lit > dark + 90., "dark={dark}, lit={lit}");
    assert!(
        blocked < lit * 0.25 && adjacent > blocked + 55.,
        "unobstructed={lit}, shadow={blocked}, spill={adjacent}"
    );

    // Looking across a volume-only cone, the blocker is outside the sample rectangle
    // but intercepts all rays from the lamp to the downstream medium.
    let beam = [SpotlightDesc {
        origin: -3. * Vec3::X,
        direction: Vec3::X,
        length: 6.,
        end_radius: 1.,
        intensity: 0.,
        density: 1.5,
        ..spot[0]
    }];
    let obstacle = [pose(
        Mat4::from_translation(-1.5 * Vec3::X) * Mat4::from_scale(Vec3::splat(0.5)),
    )];
    f.spotlights = &beam;
    f.mesh_ranges = &[];
    let open_beam = center(&render(&f));
    f.mesh_ranges = &receiver;
    f.poses = &obstacle;
    let blocked_beam = center(&render(&f));
    assert!(
        open_beam > blocked_beam + 30.,
        "open beam={open_beam}, occluded beam={blocked_beam}"
    );
}

#[test]
fn celestial_limb_corona_and_animated_water_reflection() {
    let mut gpu = WgpuRenderer::open().unwrap();
    let water = gpu
        .register_material(MaterialDesc {
            surface_kind: SurfaceKind::Water,
            water_params: [1., 0.24, 0.14, 0.25],
            ..Default::default()
        })
        .unwrap();
    let mesh = TerrainMeshBuilder::build(
        [2, 2],
        Vec2::new(-50., -80.),
        Vec2::new(100., 90.),
        &[0.; 4],
        &[],
    )
    .unwrap();
    let water = gpu.register_mesh(mesh, water).unwrap();
    let ranges = [(water, 0, 1)];
    let poses = [pose(Mat4::IDENTITY)];
    let eye = Vec3::new(0., 2., 0.);
    let cam = CameraDesc::perspective(eye, eye - Vec3::Z, 0.8, 1.5, 0.1, 100.);
    let mut f = FramePacket::scene(cam);
    f.poses = &poses;
    f.mesh_ranges = &ranges;
    f.sky.horizon = Vec3::splat(0.004);
    f.sky.zenith = Vec3::splat(0.002);
    f.sky.ambient_scale = 0.;
    f.sky.ridge_strength = 0.;
    f.lighting.sun = Vec3::ZERO;
    f.optics.bloom = 0.;
    f.optics.anamorphic = 0.;
    f.optics.ssr_strength = 0.;
    f.sky.celestial_direction = Vec3::new(0., 0.22, -1.).normalize();
    f.sky.celestial_radius = 0.078;
    f.sky.celestial_color = Vec3::new(1., 0.09, 0.045);
    let render = |f: &FramePacket| gpu.render_offscreen_rgba(f, 288, 192).unwrap();
    let off = render(&f);
    f.sky.celestial_strength = 1.6;
    let on = render(&f);
    // Project specific angular samples on both limbs and a point in the corona.
    let axis = f.sky.celestial_direction;
    let diagonal = (Vec3::X - Vec3::X.cross(axis)).normalize();
    let sample = |offset: f32| {
        let a = offset * f.sky.celestial_radius;
        let direction = axis * a.cos() + diagonal * a.sin();
        let ndc = cam.proj.project_point3(direction);
        let x = ((0.5 + ndc.x * 0.5) * 288.) as u32;
        let y = ((0.5 - ndc.y * 0.5) * 192.) as u32;
        region_rgb(&on, 288, x - 1, y - 1, x + 2, y + 2)
    };
    let core = sample(0.);
    let rim = sample(0.99);
    let opposite = sample(-0.99);
    let corona = sample(1.8);
    assert!(
        rim[0] > core[0] + 90. && rim[1] > opposite[1] + 25. && corona[0] > core[0] + 25.,
        "core={core:?}, rim={rim:?}, opposite={opposite:?}, corona={corona:?}"
    );
    let column = |pixels: &[u8]| region_rgb(pixels, 288, 135, 129, 153, 158)[0];
    let side = region_rgb(&on, 288, 54, 129, 72, 158)[0];
    assert!(
        column(&on) > column(&off) + 40. && column(&on) > side + 35.,
        "water column {}, side {side}",
        column(&on)
    );
    f.sky.time += 1.2;
    let later = render(&f);
    let water_rows = 288 * 4 * 120;
    assert!(diff_pixels(&on[water_rows..], &later[water_rows..], 8) > 100);
}

#[test]
fn night_panorama_preserves_moonlit_sky_without_crushing_to_black() {
    let mut gpu = WgpuRenderer::open().unwrap();
    // Pre-scaled nocturnal sky (mean ~0.009, simulating an already night-graded HDRI).
    let dark_pano = RgbaImage::from_fn(128, 64, |x, y| {
        let band = 0.6 + 0.4 * ((x as f32 * 0.15).sin() * (y as f32 * 0.12).cos()).abs();
        Rgba([
            (band * 2.0).round().max(1.0) as u8,
            (band * 4.0).round().max(2.0) as u8,
            (band * 9.0).round().max(4.0) as u8,
            255,
        ])
    });
    let pano = gpu.register_texture(dark_pano, false).unwrap();
    let cam = CameraDesc::perspective(
        Vec3::new(0., 2., 0.),
        Vec3::new(0., 5., -10.),
        0.75,
        1.5,
        0.1,
        100.,
    );
    let mut f = FramePacket::scene(cam);
    f.sky.panorama = Some(pano);
    f.sky.horizon = Vec3::new(0.014, 0.020, 0.044);
    f.sky.zenith = Vec3::new(0.004, 0.008, 0.022);
    f.sky.ridge_strength = 0.;
    f.sky.ambient_scale = 0.14;
    f.lighting.sun = Vec3::ZERO;
    f.optics.bloom = 0.;
    f.optics.anamorphic = 0.;
    f.optics.gtao_strength = 0.;
    f.optics.ssr_strength = 0.;
    let px = gpu
        .validated(|g| g.render_offscreen_rgba(&f, 192, 128))
        .unwrap();
    let rgb = region_rgb(&px, 192, 40, 20, 152, 80);
    let luma = region_luma(&px, 192, 40, 20, 152, 80);
    assert!(
        luma > 8.0 && luma < 72.0 && rgb[2] > rgb[0] + 5.0,
        "pre-scaled night panorama must stay moonlit blue without crushing to black (rgb={rgb:?}, luma={luma:.2})"
    );
}

#[test]
fn grazing_spotlight_illuminates_flat_floor_without_shadow_acne() {
    let mut gpu = WgpuRenderer::open().unwrap();
    let asphalt = gpu
        .register_material(MaterialDesc {
            color: [0.32, 0.32, 0.34, 1.],
            metallic: 0.,
            roughness: 0.78,
            ..Default::default()
        })
        .unwrap();
    let mut box_mesh = MeshBuilder::default();
    box_mesh.add_beveled_box(Vec3::ONE, 0.02);
    let mesh = gpu.register_mesh(box_mesh, asphalt).unwrap();
    let poses = [
        pose(
            Mat4::from_translation(Vec3::new(20., -0.25, 0.))
                * Mat4::from_scale(Vec3::new(60., 0.5, 24.)),
        ),
        pose(
            Mat4::from_translation(Vec3::new(11., 1.8, 0.))
                * Mat4::from_scale(Vec3::new(1.2, 3.6, 4.0)),
        ),
    ];
    let cam = CameraDesc::perspective(
        Vec3::new(16., 6.5, 18.),
        Vec3::new(18., 0.0, 0.),
        0.7,
        1.5,
        0.1,
        120.,
    );
    let mut f = FramePacket::scene(cam);
    let floor_only = [(mesh, 0, 1)];
    let with_pillar = [(mesh, 0, 2)];
    f.poses = &poses;
    f.mesh_ranges = &floor_only;
    f.sky.horizon = Vec3::new(0.010, 0.014, 0.028);
    f.sky.zenith = Vec3::new(0.003, 0.005, 0.014);
    f.sky.ambient_scale = 0.08;
    f.lighting.sun = Vec3::ZERO;
    f.optics.bloom = 0.;
    f.optics.anamorphic = 0.;
    f.optics.gtao_strength = 0.;
    f.optics.ssr_strength = 0.;
    let mut render = |f: &FramePacket| {
        gpu.validated(|g| g.render_offscreen_rgba(f, 240, 160))
            .unwrap()
    };
    let dark = region_luma(&render(&f), 240, 110, 74, 165, 96);
    let spot = [SpotlightDesc {
        origin: Vec3::new(0.5, 3.4, 0.0),
        direction: Vec3::new(1.0, -0.06, 0.0).normalize(),
        length: 76.,
        end_radius: 15.,
        inner_cone_ratio: 0.42,
        color: Vec3::new(0.92, 0.97, 1.12),
        intensity: 14000.,
        density: 0.,
    }];
    f.spotlights = &spot;
    let lit = region_luma(&render(&f), 240, 110, 74, 165, 96);
    f.mesh_ranges = &with_pillar;
    let shadowed = region_luma(&render(&f), 240, 110, 74, 165, 96);
    assert!(
        lit > dark + 35.0 && shadowed < lit * 0.45,
        "grazing spotlight must illuminate flat floor cleanly and cast pillar shadow (dark={dark:.2}, lit={lit:.2}, shadowed={shadowed:.2})"
    );
}

#[test]
fn spatial_media_natural_surfaces_and_hdr_grade() {
    let mut gpu = WgpuRenderer::open().unwrap();
    #[cfg(target_os = "macos")]
    assert_eq!(gpu.adapter.backend, wgpu::Backend::Metal);
    gpu.validated(|gpu| {
        let field = gpu.register_float_texture(2, 1, &[-2., 0.18, 0.95, 1., -0.1, 1., 0.05, 1.])?;
        let natural = gpu.register_material(MaterialDesc {
            ground_blend_height: 1.,
            top_cover: [0.45, 0.42, 0.3, 0.6],
            instance_variation: 0.8,
            wind_response: [0.25, 0.1],
            subsurface: 0.7,
            alpha_cutoff: 0.4,
            ..Default::default()
        })?;
        let water = gpu.register_material(MaterialDesc {
            surface_kind: SurfaceKind::Water,
            water_flow: [0.7, 3., 0.8, 0.5],
            water_bed: [0.18, 0.14, 0.09],
            ..Default::default()
        })?;
        let mut shape = MeshBuilder::default();
        shape.add_icosphere(1., 2);
        for v in &mut shape.vertices {
            v.surface[2] = 175;
            v.surface[3] = 40;
        }
        let prop = gpu.register_mesh(shape, natural)?;
        let plane =
            TerrainMeshBuilder::build([2, 2], Vec2::splat(-12.), Vec2::splat(24.), &[0.; 4], &[])?;
        let floor = gpu.register_mesh(plane.clone(), natural)?;
        gpu.set_terrain_layers_with_macro(
            floor,
            Some(TerrainLayersDesc::default()),
            TerrainMacroParams {
                macro_uv_ratio: 0.19,
                macro_distance: [3., 10.],
                macro_variation: 0.8,
                macro_tints: [[0.75, 0.7, 0.8], [1.1, 1., 0.9]],
                weight_breakup: 0.5,
            },
        )?;
        let pool = gpu.register_mesh(plane, water)?;
        let terrain = TerrainRenderData {
            dirty: None,
            mesh: floor,
            wetness: 0.1,
        };
        let poses = [
            pose(Mat4::from_translation(Vec3::Y)),
            pose(Mat4::from_scale_rotation_translation(
                Vec3::splat(0.15),
                glam::Quat::IDENTITY,
                Vec3::new(2., 0.1, 1.),
            )),
        ];
        let ranges = [(prop, 0, 1), (pool, 1, 1)];
        let mut frame = FramePacket::scene(CameraDesc::perspective(
            Vec3::new(0., 2.4, 7.),
            Vec3::Y,
            0.8,
            16. / 9.,
            0.1,
            180.,
        ));
        frame.poses = &poses;
        frame.mesh_ranges = &ranges;
        frame.terrain = Some(&terrain);
        frame.ground_field = Some(GroundFieldDesc {
            texture: field,
            origin: [-8.; 2],
            size: [16.; 2],
            mean_albedo: [0.18, 0.14, 0.1],
            occluder_height: 5.,
            occluder_scatter: [0.05, 0.12, 0.04],
            eye_ground_height: -1.,
        });
        frame.sky.media = Some(AtmosphereMedia {
            haze_extinction: [0.008, 0.012, 0.015],
            mist_extinction: 0.06,
            mist_falloff_height: 4.,
            mist_start_distance: 1.,
            mist_ramp_distance: 4.,
            mist_patchiness: 0.35,
            ..Default::default()
        });
        frame.sky.cloud_shadow = CloudShadowParams {
            strength: 0.6,
            ..Default::default()
        };
        frame.sky.wind = WindParams {
            direction: [1., 0.2],
            speed: 3.,
            gust: 0.4,
        };
        let grade = GradeParams {
            contrast: 1.18,
            saturation: 0.6,
            sharpen: 0.6,
            grain: 0.,
            shadow_tint: [0.85, 0.93, 1.1],
            highlight_tint: [1.1, 1., 0.85],
        };
        let render = |f: &FramePacket| gpu.render_offscreen_rgba(f, 192, 108);
        let cold = render(&frame)?;
        let cold_draws = gpu.telemetry().draw_calls;
        render(&frame)?;
        let warm_draws = gpu.telemetry().draw_calls;
        assert!(cold_draws > warm_draws);
        frame.sky.time = 2.7;
        frame.sky.cloud_shadow.coverage = 0.68;
        frame.sky.wind.speed = 4.;
        let moved = render(&frame)?;
        assert_eq!(gpu.telemetry().draw_calls, warm_draws);
        assert!(diff_pixels(&cold, &moved, 2) > 100);
        for mode in [
            OpticsMode::Standard,
            OpticsMode::NightVision,
            OpticsMode::ThermalWhiteHot,
            OpticsMode::ThermalIronbow,
        ] {
            frame.optics.mode = mode;
            frame.optics.grade = GradeParams::default();
            let before = render(&frame)?;
            frame.optics.grade = grade;
            let after = render(&frame)?;
            if mode == OpticsMode::Standard {
                assert!(diff_pixels(&before, &after, 2) > 500);
            } else {
                assert_eq!(before, after);
            }
        }
        if std::env::var_os("STRATA_TIME_ENVIRONMENT").is_some() {
            frame.optics.mode = OpticsMode::Standard;
            for (w, h, native) in [(1920, 1080, false), (3456, 2234, false), (3456, 2234, true)] {
                if native {
                    gpu.set_render_scale_config(RenderScaleConfig {
                        max_internal_width: 0,
                        max_internal_height: 0,
                        ..Default::default()
                    });
                }
                let target = gpu.create_frame_target(w, h)?;
                for i in 0..16 {
                    frame.sky.time = i as f32 / 90.;
                    gpu.wait_frame(gpu.submit_frame(&frame, &target)?);
                }
                let start = Instant::now();
                let mut pending = std::collections::VecDeque::new();
                for i in 0..120 {
                    frame.sky.time = (16 + i) as f32 / 90.;
                    pending.push_back(gpu.submit_frame(&frame, &target)?);
                    if pending.len() == 3 {
                        gpu.wait_frame(pending.pop_front().unwrap());
                    }
                }
                gpu.wait_frame(pending.pop_back().unwrap());
                let secs = start.elapsed().as_secs_f64();
                println!(
                    "{} {w}x{h} scene {:?} 120 completed frames in {:.4} s, {:.2} FPS",
                    gpu.adapter.name,
                    gpu.telemetry().scene_size,
                    secs,
                    120. / secs
                );
            }
        }
        Ok(())
    })
    .unwrap();
}

mod environment_regressions {
    use super::*;

    const W: u32 = 192;
    const H: u32 = 108;

    fn frame<'a>(eye: Vec3, target: Vec3, near: f32, far: f32) -> FramePacket<'a> {
        let camera = CameraDesc::perspective(eye, target, 0.8, W as f32 / H as f32, near, far);
        let mut f = FramePacket::scene(camera);
        f.optics.bloom = 0.;
        f.optics.anamorphic = 0.;
        f.optics.aberration = 0.;
        f.optics.vignette = 0.;
        f.optics.gtao_strength = 0.;
        f.optics.ssr_strength = 0.;
        f
    }

    fn render(gpu: &mut WgpuRenderer, f: &FramePacket) -> Vec<u8> {
        gpu.validated(|g| g.render_offscreen_rgba(f, W, H)).unwrap()
    }

    fn center(pixels: &[u8]) -> f64 {
        region_luma(pixels, W, 88, 46, 104, 62)
    }

    fn box_mesh(gpu: &mut WgpuRenderer, material: MaterialDesc) -> MeshHandle {
        let mut shape = MeshBuilder::default();
        shape.add_beveled_box(Vec3::ONE, 0.02);
        let mat = gpu.register_material(material).unwrap();
        gpu.register_mesh(shape, mat).unwrap()
    }

    #[test]
    fn distant_geometry_keeps_inscatter_in_single_and_multisampled_depth() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let wall = box_mesh(
            &mut gpu,
            MaterialDesc {
                color: [0., 0., 0., 1.],
                ..Default::default()
            },
        );
        let ranges = [(wall, 0, 1)];
        for samples in [1, 4] {
            gpu.set_render_scale_config(RenderScaleConfig {
                msaa_samples: samples,
                ..Default::default()
            });
            for (near, far) in [(0.08, 900.), (0.15, 1400.)] {
                for fraction in [0.95, 0.998] {
                    let poses = [pose(
                        Mat4::from_translation(Vec3::new(0., 0., -fraction * far - 1.))
                            * Mat4::from_scale(Vec3::new(far, far, 1.)),
                    )];
                    let mut f = frame(Vec3::ZERO, -Vec3::Z, near, far);
                    f.poses = &poses;
                    f.mesh_ranges = &ranges;
                    let media = AtmosphereMedia {
                        haze_extinction: [0.004; 3],
                        ..Default::default()
                    };
                    f.sky.media = Some(AtmosphereMedia {
                        scatter_albedo: 0.,
                        ..media
                    });
                    let absorbed = center(&render(&mut gpu, &f));
                    f.sky.media = Some(media);
                    for volume in [0., 1.] {
                        f.optics.volumetric_fog = volume;
                        let luma = center(&render(&mut gpu, &f));
                        assert!(
                            luma > absorbed + 50.,
                            "{samples}x MSAA, z/far={fraction}, far={far}, volume={volume}: absorbing={absorbed}, scattering={luma}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cabin_lighting_ignores_exterior_ground_and_cloud_occlusion() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let cabin_mesh = box_mesh(&mut gpu, MaterialDesc::default());
        let poses = [pose(Mat4::from_translation(-3. * Vec3::Z))];
        let ranges = [(cabin_mesh, 0, 1)];
        let eye = Vec3::new(60., 3., 60.);
        let mut f = frame(eye, eye - Vec3::Z, 0.1, 900.);
        f.cockpit = Some(CockpitPassDesc {
            camera: CameraDesc::perspective(
                Vec3::ZERO,
                -Vec3::Z,
                0.8,
                W as f32 / H as f32,
                0.05,
                10.,
            ),
            poses: &poses,
            mesh_ranges: &ranges,
            lights: &[],
            canopy: None,
            canopy_rain: 0.,
            displays: &[],
        });
        f.lighting.sun = Vec3::ZERO;
        let baseline = center(&render(&mut gpu, &f));
        assert!(baseline > 10.);
        let field = gpu
            .register_float_texture(2, 1, &[0., 0., 0., 1., 0., 1., 0., 1.])
            .unwrap();
        f.ground_field = Some(GroundFieldDesc {
            texture: field,
            origin: [0., 0.],
            size: [60., 60.],
            mean_albedo: [0.; 3],
            occluder_height: 10.,
            occluder_scatter: [0.; 3],
            eye_ground_height: 0.,
        });
        let under_cover = center(&render(&mut gpu, &f));
        assert!(
            (under_cover - baseline).abs() < 1.,
            "open={baseline}, ground field={under_cover}"
        );

        f.lighting.direction = Vec3::new(0.1, 0.5, 1.).normalize();
        f.lighting.sun = Vec3::splat(3.);
        let lit = center(&render(&mut gpu, &f));
        assert!(lit > baseline + 10.);
        f.sky.cloud_shadow = CloudShadowParams {
            strength: 1.,
            coverage: 1.,
            ..Default::default()
        };
        let cloudy = center(&render(&mut gpu, &f));
        assert!((cloudy - lit).abs() < 1., "clear={lit}, cloudy={cloudy}");
    }

    #[test]
    fn local_volumes_cross_the_skyline_without_applying_surface_haze_to_sky() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let wall = box_mesh(&mut gpu, MaterialDesc::default());
        let poses = [pose(
            Mat4::from_translation(Vec3::new(40., 2., -40.))
                * Mat4::from_scale(Vec3::new(40., 60., 1.)),
        )];
        let ranges = [(wall, 0, 1)];
        let eye = Vec3::Y * 2.;
        let mut f = frame(eye, eye - Vec3::Z, 0.1, 500.);
        f.poses = &poses;
        f.mesh_ranges = &ranges;
        f.sky.ridge_strength = 0.;
        f.sky.horizon = Vec3::splat(0.004);
        f.sky.zenith = Vec3::splat(0.002);
        // Explicit media leaves sky-procedural weather inputs fixed in both renders.
        let clear = render(&mut gpu, &f);
        f.sky.media = Some(AtmosphereMedia {
            haze_extinction: [0.03; 3],
            ..Default::default()
        });
        let fog = render(&mut gpu, &f);
        let sky = |p: &[u8]| region_luma(p, W, 60, 44, 90, 64);
        let surface = |p: &[u8]| region_luma(p, W, 102, 44, 132, 64);
        assert!((sky(&fog) - sky(&clear)).abs() < 1.);
        f.lighting.sun = Vec3::ZERO;
        let unlit = render(&mut gpu, &f);
        let points = [PointLight3D {
            position_radius: [0., 2., -12., 14.],
            color_intensity: [1., 0.6, 0.3, 80.],
            ..Default::default()
        }];
        let spots = [SpotlightDesc {
            origin: Vec3::new(-12., 2., -12.),
            direction: Vec3::X,
            length: 24.,
            end_radius: 4.,
            color: Vec3::ONE,
            intensity: 320.,
            density: 0.,
            inner_cone_ratio: 0.4,
        }];
        f.lights = &points;
        let point = render(&mut gpu, &f);
        f.lights = &[];
        f.spotlights = &spots;
        let spot = render(&mut gpu, &f);
        for (kind, image) in [("point", point), ("spot", spot)] {
            let sky_gain = sky(&image) - sky(&unlit);
            let surface_gain = surface(&image) - surface(&unlit);
            assert!(
                sky_gain > 2. && surface_gain > 2.,
                "{kind}: sky gain={sky_gain}, wall gain={surface_gain}"
            );
        }
    }

    #[test]
    fn small_subsurface_values_preserve_ambient_brightness() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let mut shape = MeshBuilder::default();
        shape.add_icosphere(1., 3);
        let poses = [pose(Mat4::IDENTITY)];
        let brightness = [0., 0.002].map(|subsurface| {
            let mat = gpu
                .register_material(MaterialDesc {
                    subsurface,
                    roughness: 0.9,
                    ..Default::default()
                })
                .unwrap();
            let ranges = [(gpu.register_mesh(shape.clone(), mat).unwrap(), 0, 1)];
            let mut f = frame(4. * Vec3::Z, Vec3::ZERO, 0.1, 50.);
            f.lighting.sun = Vec3::ZERO;
            f.poses = &poses;
            f.mesh_ranges = &ranges;
            center(&render(&mut gpu, &f))
        });
        assert!(
            brightness[0] > 10. && (brightness[0] - brightness[1]).abs() < 1.,
            "ambient luma={brightness:?}"
        );
    }

    #[test]
    fn flat_polished_material_has_a_narrower_sun_highlight() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let light = Vec3::new(-0.45, 0.75, 0.48).normalize();
        let viewer = Vec3::new(-light.x, -light.y, light.z);
        let target = Vec3::Z * 0.2;
        let poses = [pose(Mat4::from_scale(Vec3::new(6., 6., 0.2)))];
        let area = [0.045, 0.10].map(|roughness| {
            let plate = box_mesh(
                &mut gpu,
                MaterialDesc {
                    color: [0.9, 0.9, 0.9, 1.],
                    roughness,
                    metallic: 1.,
                    ..Default::default()
                },
            );
            let ranges = [(plate, 0, 1)];
            let mut f = frame(target + 8. * viewer, target, 0.1, 50.);
            f.lighting.direction = light;
            f.optics.exposure = 0.02;
            f.poses = &poses;
            f.mesh_ranges = &ranges;
            render(&mut gpu, &f)
                .chunks_exact(4)
                .filter(|p| p[0] > 128)
                .count()
        });
        assert!(
            area[0] > 0 && area[0] * 2 < area[1],
            "highlight pixel counts={area:?}"
        );
    }

    #[test]
    fn volumetric_spotlight_and_lamp_beams_have_smooth_spatial_gradients() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let eye = Vec3::new(0., 3., 16.);
        let mut f = frame(eye, Vec3::new(0., 2., 0.), 0.1, 600.);
        f.sky.ridge_strength = 0.;
        f.sky.horizon = Vec3::splat(0.004);
        f.sky.zenith = Vec3::splat(0.002);
        f.lighting.sun = Vec3::ZERO;
        f.optics.volumetric_fog = 0.65;
        f.sky.media = Some(AtmosphereMedia {
            haze_extinction: [0.008; 3],
            ..Default::default()
        });
        let spots = [SpotlightDesc {
            origin: Vec3::new(-7., 2., 0.),
            direction: Vec3::X,
            length: 28.,
            end_radius: 4.5,
            inner_cone_ratio: 0.42,
            color: Vec3::new(0.92, 0.96, 1.05),
            intensity: 2400.,
            density: 0.,
        }];
        let points = [PointLight3D {
            position_radius: [0., 2., 0., 12.],
            color_intensity: [1.0, 0.72, 0.35, 320.],
            ..Default::default()
        }];
        let ripple_ratio = |pixels: &[u8]| -> (f64, f64) {
            let luma_at = |x: u32, y: u32| -> f64 {
                let o = ((y * W + x) * 4) as usize;
                0.2126 * f64::from(pixels[o])
                    + 0.7152 * f64::from(pixels[o + 1])
                    + 0.0722 * f64::from(pixels[o + 2])
            };
            let (mut sum, mut second_diff, mut n) = (0.0, 0.0, 0.0);
            for y in 46..62 {
                for x in 70..122 {
                    let c = luma_at(x, y);
                    let lap = (0.5 * (luma_at(x - 1, y) + luma_at(x + 1, y)) - c).abs();
                    sum += c;
                    second_diff += lap;
                    n += 1.0;
                }
            }
            let mean = sum / n;
            (mean, (second_diff / n) / mean.max(1.0))
        };
        f.spotlights = &spots;
        let (spot_mean, spot_ripple) = ripple_ratio(&render(&mut gpu, &f));
        assert!(
            spot_mean > 15.0 && spot_ripple < 0.045,
            "spotlight beam must be bright and free of IGN stippling (mean={spot_mean:.2}, ripple={spot_ripple:.4})"
        );
        f.spotlights = &[];
        f.lights = &points;
        let (pt_mean, pt_ripple) = ripple_ratio(&render(&mut gpu, &f));
        assert!(
            pt_mean > 12.0 && pt_ripple < 0.04,
            "point light halo must be bright and free of IGN stippling (mean={pt_mean:.2}, ripple={pt_ripple:.4})"
        );
    }

    #[test]
    fn update_float_texture_refreshes_ground_field_live() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let floor = box_mesh(
            &mut gpu,
            MaterialDesc {
                color: [0.55, 0.55, 0.55, 1.],
                roughness: 0.9,
                ..Default::default()
            },
        );
        let field = gpu
            .register_float_texture(2, 2, &[0., 1., 0., 1.].repeat(4))
            .unwrap();
        let poses = [pose(Mat4::from_scale(Vec3::new(12., 0.2, 12.)))];
        let ranges = [(floor, 0, 1)];
        let mut f = frame(Vec3::new(0., 4., 6.), Vec3::ZERO, 0.1, 80.);
        f.poses = &poses;
        f.mesh_ranges = &ranges;
        f.lighting.sun = Vec3::ZERO;
        f.sky.horizon = Vec3::splat(0.45);
        f.sky.zenith = Vec3::splat(0.35);
        f.sky.ambient_scale = 1.5;
        f.ground_field = Some(GroundFieldDesc {
            texture: field,
            origin: [-6., -6.],
            size: [12., 12.],
            mean_albedo: [0.1; 3],
            occluder_height: 8.,
            occluder_scatter: [0.; 3],
            eye_ground_height: 0.,
        });
        let open = center(&render(&mut gpu, &f));
        gpu.update_float_texture(field, 2, 2, &[0., 0.12, 0., 1.].repeat(4))
            .unwrap();
        let shaded = center(&render(&mut gpu, &f));
        assert!(
            open > shaded + 20.0,
            "live update_float_texture must darken ground_field ambient (open={open:.2}, shaded={shaded:.2})"
        );
    }

    #[test]
    fn directional_lamp_volumetric_cone_is_free_of_ign_shimmer() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let mut f = frame(Vec3::new(0., 8., 46.), Vec3::new(0., 10., -5.4), 0.1, 600.);
        f.sky.ridge_strength = 0.;
        f.sky.horizon = Vec3::splat(0.004);
        f.sky.zenith = Vec3::splat(0.002);
        f.lighting.sun = Vec3::ZERO;
        f.optics.volumetric_fog = 0.72;
        f.sky.media = Some(AtmosphereMedia {
            haze_extinction: [0.008; 3],
            ..Default::default()
        });
        let lamps = [PointLight3D {
            position_radius: [0., 13.2, -5.4, 30.],
            color_intensity: [1.0, 0.58, 0.20, 440.],
            direction_cos: [0., -0.96, 0.28, 0.16],
        }];
        f.lights = &lamps;
        let pixels = render(&mut gpu, &f);
        let luma_at = |x: u32, y: u32| -> f64 {
            let o = ((y * W + x) * 4) as usize;
            0.2126 * f64::from(pixels[o])
                + 0.7152 * f64::from(pixels[o + 1])
                + 0.0722 * f64::from(pixels[o + 2])
        };
        let (mut sum, mut lap_x, mut lap_y, mut n) = (0.0, 0.0, 0.0, 0.0);
        for y in 48..66 {
            for x in 72..88 {
                let c = luma_at(x, y);
                sum += c;
                lap_x += (0.5 * (luma_at(x - 1, y) + luma_at(x + 1, y)) - c).abs();
                lap_y += (0.5 * (luma_at(x, y - 1) + luma_at(x, y + 1)) - c).abs();
                n += 1.0;
            }
        }
        let mean = sum / n;
        let rx = (lap_x / n) / mean.max(1.0);
        let ry = (lap_y / n) / mean.max(1.0);
        let above = (72..88).map(|x| luma_at(x, 26)).sum::<f64>() / 16.0;
        assert!(
            mean > 10.0 && rx < 0.025 && ry < 0.025,
            "directional lamp cone must be bright and smooth without IGN halftone shimmer (mean={mean:.2}, rx={rx:.4}, ry={ry:.4})"
        );
        assert!(
            above < mean * 0.35,
            "ray-cone clipping must keep sky above directional lamp dark (above={above:.2}, cone={mean:.2})"
        );
    }

    #[test]
    fn volumetric_cone_pass_has_smooth_gradients_for_shadowed_and_unshadowed_spots() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let mut f = frame(Vec3::new(0., 3., 20.), Vec3::new(0., 2., 0.), 0.1, 600.);
        f.sky.ridge_strength = 0.;
        f.sky.horizon = Vec3::splat(0.004);
        f.sky.zenith = Vec3::splat(0.002);
        f.lighting.sun = Vec3::ZERO;
        f.optics.volumetric_fog = 0.0;
        let ripple_in =
            |pixels: &[u8], xs: std::ops::Range<u32>, ys: std::ops::Range<u32>| -> (f64, f64) {
                let luma_at = |x: u32, y: u32| -> f64 {
                    let o = ((y * W + x) * 4) as usize;
                    0.2126 * f64::from(pixels[o])
                        + 0.7152 * f64::from(pixels[o + 1])
                        + 0.0722 * f64::from(pixels[o + 2])
                };
                let (mut sum, mut lap, mut n) = (0.0, 0.0, 0.0);
                for y in ys {
                    for x in xs.clone() {
                        let c = luma_at(x, y);
                        sum += c;
                        lap += (0.5 * (luma_at(x - 1, y) + luma_at(x + 1, y)) - c).abs();
                        n += 1.0;
                    }
                }
                let mean = sum / n;
                (mean, (lap / n) / mean.max(1.0))
            };

        let shadowed = [SpotlightDesc {
            origin: Vec3::new(-9., 2., 0.),
            direction: Vec3::X,
            length: 40.,
            end_radius: 7.5,
            inner_cone_ratio: 0.42,
            color: Vec3::new(0.92, 0.96, 1.08),
            intensity: 8000.,
            density: 0.18,
        }];
        f.spotlights = &shadowed;
        let (s_mean, s_ripple) = ripple_in(&render(&mut gpu, &f), 64..116, 48..62);
        assert!(
            s_mean > 12.0 && s_ripple < 0.03,
            "shadowed cone_volume pass must be bright and smooth (mean={s_mean:.2}, ripple={s_ripple:.4})"
        );

        let unshadowed = [
            SpotlightDesc {
                origin: Vec3::new(0., -80., -80.),
                direction: Vec3::NEG_Y,
                length: 10.,
                end_radius: 2.,
                inner_cone_ratio: 0.4,
                color: Vec3::ONE,
                intensity: 10.,
                density: 0.,
            },
            SpotlightDesc {
                origin: Vec3::new(0., 7.5, 0.),
                direction: Vec3::new(0., -0.96, 0.28).normalize(),
                length: 18.,
                end_radius: 8.5,
                inner_cone_ratio: 0.45,
                color: Vec3::new(1.0, 0.65, 0.26),
                intensity: 0.,
                density: 0.22,
            },
        ];
        f.spotlights = &unshadowed;
        let (u_mean, u_ripple) = ripple_in(&render(&mut gpu, &f), 68..92, 42..68);
        assert!(
            u_mean > 12.0 && u_ripple < 0.025,
            "unshadowed cone_volume pass must be bright and smooth without IGN shimmer (mean={u_mean:.2}, ripple={u_ripple:.4})"
        );
    }

    #[test]
    fn chase_flashlight_beam_has_no_ign_checkerboard_over_ground() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let floor = box_mesh(
            &mut gpu,
            MaterialDesc {
                color: [0.08, 0.09, 0.08, 1.0],
                roughness: 0.92,
                ..Default::default()
            },
        );
        let poses = [pose(
            Mat4::from_translation(Vec3::new(0., -0.5, -35.))
                * Mat4::from_scale(Vec3::new(160., 1., 160.)),
        )];
        let ranges = [(floor, 0, 1)];
        let mut f = frame(
            Vec3::new(-3.2, 6.2, 8.0),
            Vec3::new(2.0, 1.2, -32.0),
            0.1,
            600.,
        );
        f.poses = &poses;
        f.mesh_ranges = &ranges;
        f.sky.ridge_strength = 0.;
        f.sky.horizon = Vec3::splat(0.004);
        f.sky.zenith = Vec3::splat(0.002);
        f.lighting.sun = Vec3::ZERO;
        f.sky.weather.rain_intensity = 0.8;
        f.optics.volumetric_fog = 0.72;
        f.sky.media = Some(AtmosphereMedia {
            haze_extinction: [0.008; 3],
            ..Default::default()
        });
        let beam = [SpotlightDesc {
            origin: Vec3::new(-0.8, 3.6, 1.5),
            direction: Vec3::new(0.14, -0.09, -0.985).normalize(),
            length: 80.,
            end_radius: 15.0,
            inner_cone_ratio: 0.42,
            color: Vec3::new(0.92, 0.97, 1.12),
            intensity: 16500.,
            density: 0.16,
        }];
        f.spotlights = &beam;
        let pixels = render(&mut gpu, &f);

        let ign = |x: f64, y: f64| -> f64 {
            let a = (0.06711056 * x + 0.00583715 * y).fract();
            (52.9829189 * a).fract()
        };
        let luma_at = |x: u32, y: u32| -> f64 {
            let o = ((y * W + x) * 4) as usize;
            0.2126 * f64::from(pixels[o])
                + 0.7152 * f64::from(pixels[o + 1])
                + 0.0722 * f64::from(pixels[o + 2])
        };

        let (mut sum, mut lap, mut n) = (0.0, 0.0, 0.0);
        let mut res = Vec::new();
        let mut ign_full = Vec::new();
        let mut ign_half = Vec::new();
        for y in 42..72 {
            for x in 68..126 {
                let c = luma_at(x, y);
                let hp = c - 0.25
                    * (luma_at(x - 1, y)
                        + luma_at(x + 1, y)
                        + luma_at(x, y - 1)
                        + luma_at(x, y + 1));
                sum += c;
                lap += (0.5 * (luma_at(x - 1, y) + luma_at(x + 1, y)) - c).abs();
                n += 1.0;
                res.push(hp);
                ign_full.push(ign(f64::from(x) + 0.5, f64::from(y) + 0.5) - 0.5);
                ign_half.push(ign(f64::from(x / 2) + 0.5, f64::from(y / 2) + 0.5) - 0.5);
            }
        }
        let corr = |a: &[f64], b: &[f64]| -> f64 {
            let ma = a.iter().sum::<f64>() / a.len() as f64;
            let mb = b.iter().sum::<f64>() / b.len() as f64;
            let num: f64 = a.iter().zip(b).map(|(x, y)| (x - ma) * (y - mb)).sum();
            let da = a.iter().map(|x| (x - ma).powi(2)).sum::<f64>().sqrt();
            let db = b.iter().map(|y| (y - mb).powi(2)).sum::<f64>().sqrt();
            num / (da * db).max(1e-12)
        };
        let mean = sum / n;
        let ripple = (lap / n) / mean.max(1.0);
        let c_full = corr(&res, &ign_full);
        let c_half = corr(&res, &ign_half);
        assert!(
            mean > 25.0 && ripple < 0.025,
            "chase flashlight beam over ground must be bright and smooth (mean={mean:.2}, ripple={ripple:.4})"
        );
        assert!(
            c_full.abs() < 0.15 && c_half.abs() < 0.15,
            "unbiased equiangular quadrature must prevent IGN checkerboard along chase beam (corr_full={c_full:+.4}, corr_half={c_half:+.4})"
        );
    }

    #[test]
    fn camera_inside_directional_lamp_and_spotlight_cones_stays_finite_and_smooth() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let lamps = [
            PointLight3D {
                position_radius: [0., 10., 0., 30.],
                color_intensity: [1.0, 0.62, 0.24, 420.],
                direction_cos: [0., -1., 0., 0.55],
            },
            // Obtuse directional lamp (>180 deg) and degenerate cos_outer=1.0 edge case.
            PointLight3D {
                position_radius: [8., 6., -12., 18.],
                color_intensity: [0.4, 0.7, 1.0, 120.],
                direction_cos: [0., -1., 0., -0.35],
            },
            PointLight3D {
                position_radius: [-8., 6., -12., 18.],
                color_intensity: [1.0, 0.2, 0.2, 200.],
                direction_cos: [0., -1., 0., 1.0],
            },
        ];
        let spot = [SpotlightDesc {
            origin: Vec3::new(0., 3., 0.),
            direction: -Vec3::Z,
            length: 40.,
            end_radius: 10.,
            inner_cone_ratio: 0.45,
            color: Vec3::new(0.92, 0.96, 1.08),
            intensity: 6000.,
            density: 0.16,
        }];
        let check_view = |gpu: &mut WgpuRenderer, eye: Vec3, target: Vec3, label: &str| {
            let mut f = frame(eye, target, 0.1, 600.);
            f.sky.ridge_strength = 0.;
            f.sky.horizon = Vec3::splat(0.004);
            f.sky.zenith = Vec3::splat(0.002);
            f.lighting.sun = Vec3::ZERO;
            f.optics.volumetric_fog = 0.72;
            f.sky.media = Some(AtmosphereMedia {
                haze_extinction: [0.008; 3],
                ..Default::default()
            });
            f.lights = &lamps;
            f.spotlights = &spot;
            let pixels = render(gpu, &f);
            let center_luma = region_luma(&pixels, W, 64, 34, 96, 56);
            let luma_at = |x: u32, y: u32| -> f64 {
                let o = ((y * W + x) * 4) as usize;
                0.2126 * f64::from(pixels[o])
                    + 0.7152 * f64::from(pixels[o + 1])
                    + 0.0722 * f64::from(pixels[o + 2])
            };
            let (mut lap, mut n) = (0.0, 0.0);
            for y in 36..54 {
                for x in 66..94 {
                    let c = luma_at(x, y);
                    lap += (0.5 * (luma_at(x - 1, y) + luma_at(x + 1, y)) - c).abs();
                    n += 1.0;
                }
            }
            let ripple = (lap / n) / center_luma.max(1.0);
            assert!(
                center_luma > 5.0 && center_luma < 254.0 && ripple < 0.04,
                "{label}: camera inside cone must render bright, finite, and smooth (luma={center_luma:.2}, ripple={ripple:.4})"
            );
        };
        // Inside spotlight cone looking forward along +axis (qa > 0, t0 = 0, near-apex h ≈ 0).
        check_view(
            &mut gpu,
            Vec3::new(0.05, 3.05, -2.0),
            Vec3::new(0., 3., -25.),
            "inside_spot_fwd",
        );
        // Inside spotlight cone looking backward straight at apex (qa > 0, da < 0).
        check_view(
            &mut gpu,
            Vec3::new(0.15, 3.1, -6.0),
            Vec3::new(0., 3., 0.),
            "inside_spot_rev",
        );
        // Inside directional lamp cone looking straight up at apex and straight down along +axis.
        check_view(
            &mut gpu,
            Vec3::new(0.1, 6.0, 0.1),
            Vec3::new(0., 10., 0.),
            "inside_lamp_up",
        );
        check_view(
            &mut gpu,
            Vec3::new(0.1, 8.5, 0.1),
            Vec3::new(0., 0., 0.1),
            "inside_lamp_down",
        );
    }

    #[test]
    fn shadowed_spotlight_pillar_occluder_casts_volumetric_shadow_without_banding() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let pillar = box_mesh(
            &mut gpu,
            MaterialDesc {
                color: [0.02, 0.02, 0.02, 1.0],
                roughness: 0.95,
                ..Default::default()
            },
        );
        // Thin vertical pillar slicing across the center of the beam at x = 2.
        let poses = [pose(
            Mat4::from_translation(Vec3::new(2., 2., 0.))
                * Mat4::from_scale(Vec3::new(0.6, 12., 1.8)),
        )];
        let ranges = [(pillar, 0, 1)];
        let mut f = frame(Vec3::new(0., 2.5, 22.), Vec3::new(2., 2.0, 0.), 0.1, 600.);
        f.poses = &poses;
        f.mesh_ranges = &ranges;
        f.sky.ridge_strength = 0.;
        f.sky.horizon = Vec3::splat(0.004);
        f.sky.zenith = Vec3::splat(0.002);
        f.lighting.sun = Vec3::ZERO;
        f.optics.volumetric_fog = 0.72;
        f.sky.media = Some(AtmosphereMedia {
            haze_extinction: [0.008; 3],
            ..Default::default()
        });
        let spots = [SpotlightDesc {
            origin: Vec3::new(-10., 2., 0.),
            direction: Vec3::X,
            length: 42.,
            end_radius: 7.5,
            inner_cone_ratio: 0.42,
            color: Vec3::new(0.92, 0.96, 1.08),
            intensity: 10000.,
            density: 0.18,
        }];
        f.spotlights = &spots;
        let pixels = render(&mut gpu, &f);
        let ahead = region_luma(&pixels, W, 38, 40, 72, 54);
        let behind_shadow = region_luma(&pixels, W, 92, 42, 128, 52);
        let luma_at = |x: u32, y: u32| -> f64 {
            let o = ((y * W + x) * 4) as usize;
            0.2126 * f64::from(pixels[o])
                + 0.7152 * f64::from(pixels[o + 1])
                + 0.0722 * f64::from(pixels[o + 2])
        };
        let (mut lap, mut n) = (0.0, 0.0);
        for y in 40..54 {
            for x in 40..70 {
                let c = luma_at(x, y);
                lap += (0.5 * (luma_at(x - 1, y) + luma_at(x + 1, y)) - c).abs();
                n += 1.0;
            }
        }
        let lit_ripple = (lap / n) / ahead.max(1.0);
        assert!(
            ahead > behind_shadow + 15.0 && ahead > 25.0,
            "pillar occluder must carve a clear volumetric shadow behind it (ahead={ahead:.2}, behind={behind_shadow:.2})"
        );
        assert!(
            lit_ripple < 0.03,
            "shadowed beam ahead of pillar must remain smooth (ripple={lit_ripple:.4})"
        );
    }
}

#[test]
fn a_mesh_can_let_a_simpler_one_cast_its_shadow() {
    let mut gpu = WgpuRenderer::open().unwrap();
    let gray = gpu
        .register_material(MaterialDesc {
            color: [0.55, 0.55, 0.55, 1.],
            metallic: 0.,
            roughness: 0.8,
            ..Default::default()
        })
        .unwrap();
    let slab = |half: f32| {
        let mut m = MeshBuilder::default();
        m.add_beveled_box(Vec3::splat(half), 0.02 * half);
        m
    };
    let mesh = gpu.register_mesh(slab(1.), gray).unwrap();
    let speck = gpu.register_mesh(slab(0.001), gray).unwrap();
    // A wall, and a box held off it in the light that rakes past the camera.
    let poses = [
        pose(Mat4::from_translation(-0.2 * Vec3::Z) * Mat4::from_scale(Vec3::new(5., 4., 0.2))),
        pose(Mat4::from_translation(Vec3::new(-2., 0., 2.5)) * Mat4::from_scale(Vec3::splat(0.6))),
    ];
    let cam = CameraDesc::perspective(Vec3::Z * 7., Vec3::ZERO, 0.8, 1.5, 0.1, 30.);
    let mut f = FramePacket::scene(cam);
    let ranges = [(mesh, 0, 1), (mesh, 1, 1)];
    f.poses = &poses;
    f.mesh_ranges = &ranges;
    f.lighting.direction = Vec3::new(-4., 0., 5.);
    f.lighting.sun = Vec3::splat(3.);
    f.optics.gtao_strength = 0.;
    f.optics.ssr_strength = 0.;
    let center = |gpu: &WgpuRenderer| {
        let pixels = gpu.render_offscreen_rgba(&f, 240, 160).unwrap();
        region_luma(&pixels, 240, 116, 76, 124, 84)
    };
    let own = center(&gpu);
    gpu.set_shadow_mesh(mesh, Some(speck)).unwrap();
    let gone = center(&gpu);
    assert!(gone > own + 30., "own shadow={own}, a speck's={gone}");
    gpu.set_shadow_mesh(mesh, None).unwrap();
    assert!((center(&gpu) - own).abs() < 1.);
}
