use glam::{Mat4, Vec2, Vec3};
use image::{Rgba, RgbaImage};
use strata_render::{geometry::*, *};

fn pose(m: Mat4) -> PoseInstance80B {
    let r = m.transpose();
    PoseInstance80B {
        row0: r.x_axis.into(),
        row1: r.y_axis.into(),
        row2: r.z_axis.into(),
        ..Default::default()
    }
}

fn linear_to_rgbe(rgb: [f32; 3]) -> [u8; 4] {
    let peak = rgb[0].max(rgb[1]).max(rgb[2]);
    if peak < 1e-32 {
        return [0, 0, 0, 0];
    }
    let exp = peak.log2().floor() as i32 + 1;
    let scale = 256.0 * 2.0_f32.powi(-exp);
    [
        (rgb[0] * scale).clamp(0.0, 255.0) as u8,
        (rgb[1] * scale).clamp(0.0, 255.0) as u8,
        (rgb[2] * scale).clamp(0.0, 255.0) as u8,
        (exp + 128).clamp(1, 255) as u8,
    ]
}

fn build_rle_hdr(width: u32, height: u32, f: impl Fn(u32, u32) -> [f32; 3]) -> Vec<u8> {
    let mut out = format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {height} +X {width}\n").into_bytes();
    let w = width as usize;
    for y in 0..height {
        out.extend_from_slice(&[2, 2, (w >> 8) as u8, (w & 0xff) as u8]);
        let row: Vec<[u8; 4]> = (0..width).map(|x| linear_to_rgbe(f(x, y))).collect();
        for ch in 0..4 {
            let mut x = 0;
            while x < w {
                let len = (w - x).min(128);
                out.push(len as u8);
                for slot in &row[x..x + len] {
                    out.push(slot[ch]);
                }
                x += len;
            }
        }
    }
    out
}

fn mean_luma(pixels: &[u8]) -> f64 {
    let sum: f64 = pixels
        .chunks_exact(4)
        .map(|p| 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]))
        .sum();
    sum / (pixels.len() / 4).max(1) as f64
}

fn diff_pixel_count(a: &[u8], b: &[u8], threshold: u8) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(p, q)| {
            p[0].abs_diff(q[0]) > threshold
                || p[1].abs_diff(q[1]) > threshold
                || p[2].abs_diff(q[2]) > threshold
        })
        .count()
}

#[test]
fn retina_scale_upscaling_preserves_native_ui_sharpness_and_msaa_modes() {
    let mut gpu = WgpuRenderer::open().unwrap();
    assert_eq!(gpu.render_scale_config(), RenderScaleConfig::default());

    let (surf_w, surf_h) = (640u32, 400u32);
    // Simulate Retina XDR downscale ratio (2x) onto a 640x400 presentation surface.
    gpu.set_render_scale_config(RenderScaleConfig {
        max_internal_width: 320,
        max_internal_height: 200,
        scale_factor: 1.0,
        msaa_samples: 1,
        planar_reflections: false,
        temporal_aa: false,
    });

    let mat = gpu
        .register_material(MaterialDesc {
            color: [0.25, 0.32, 0.38, 1.0],
            metallic: 0.65,
            roughness: 0.30,
            ..Default::default()
        })
        .unwrap();
    let mut box_mesh = MeshBuilder::default();
    box_mesh.add_beveled_box(Vec3::splat(0.9), 0.12);
    let mesh = gpu.register_mesh(box_mesh, mat).unwrap();

    let mut pane = MeshBuilder::default();
    for (x, y) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
        pane.vertices.push(Vertex44B::new(
            Vec3::new(x * 1.5, y * 1.0, -1.5),
            Vec3::Z,
            Vec2::new(x, y) * 0.5 + 0.5,
        ));
    }
    pane.indices.extend([0, 1, 2, 0, 2, 3]);
    let glass = gpu.register_mesh(pane, mat).unwrap();

    // Create a native 640x400 HUD overlay with a crisp 1px alternating stripe band at the top.
    let mut hud_raw = vec![0u8; (surf_w * surf_h * 4) as usize];
    for y in 4..16 {
        for x in 20..120 {
            let idx = ((y * surf_w + x) * 4) as usize;
            let px = if x % 2 == 0 {
                [240, 250, 255, 255]
            } else {
                [12, 24, 36, 255]
            };
            hud_raw[idx..idx + 4].copy_from_slice(&px);
        }
    }
    let hud_tex = gpu
        .upload_ui_rgba_texture(surf_w, surf_h, &hud_raw)
        .unwrap();

    let cam = CameraDesc::perspective(
        Vec3::new(2.2, 1.5, 4.2),
        Vec3::ZERO,
        0.75,
        surf_w as f32 / surf_h as f32,
        0.1,
        50.0,
    );
    let cockpit_cam = CameraDesc::perspective(
        Vec3::ZERO,
        -Vec3::Z,
        0.9,
        surf_w as f32 / surf_h as f32,
        0.05,
        10.0,
    );
    let poses = [pose(Mat4::IDENTITY)];
    let ranges = [(mesh, 0, 1)];
    let ui = [UiOverlayQuad::new([0.0, 0.0, 1.0, 1.0], hud_tex, [1.0; 4])];

    // 1. Upscaled 3D scene (no cockpit) + native HUD with 1x MSAA & 0 GPU validation errors.
    let mut frame = FramePacket::scene(cam);
    frame.poses = &poses;
    frame.mesh_ranges = &ranges;
    frame.ui_overlays = &ui;
    let pixels_no_cockpit = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, surf_w, surf_h))
        .unwrap();
    let stats_1x = gpu.telemetry();
    assert_eq!(stats_1x.scene_size, [320, 200]);
    assert_eq!(stats_1x.surface_size, [surf_w, surf_h]);
    assert_eq!(stats_1x.msaa_samples, 1);

    // Verify 1px native stripes remained razor-sharp at native 640x400 resolution!
    for x in 24..100 {
        let idx = ((10 * surf_w + x) * 4) as usize;
        if x % 2 == 0 {
            assert!(
                pixels_no_cockpit[idx] > 220 && pixels_no_cockpit[idx + 2] > 235,
                "even stripe pixel x={x} blurred: {:?}",
                &pixels_no_cockpit[idx..idx + 4]
            );
        } else {
            assert!(
                pixels_no_cockpit[idx] < 30 && pixels_no_cockpit[idx + 2] < 55,
                "odd stripe pixel x={x} blurred: {:?}",
                &pixels_no_cockpit[idx..idx + 4]
            );
        }
    }

    // 2. Upscaled 3D scene WITH 3D cockpit + canopy glass + native HUD.
    let cabin_poses = [pose(Mat4::from_translation(Vec3::new(-0.5, -0.4, -1.0)) * Mat4::from_scale(Vec3::splat(0.15))), pose(Mat4::IDENTITY)];
    let cabin_ranges = [(mesh, 0, 1)];
    frame.cockpit = Some(CockpitPassDesc {
        camera: cockpit_cam,
        poses: &cabin_poses,
        mesh_ranges: &cabin_ranges,
        lights: &[],
        canopy: Some((glass, 1)),
        canopy_rain: 0.6,
        displays: &[],
    });
    let pixels_cockpit = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, surf_w, surf_h))
        .unwrap();
    assert_eq!(pixels_cockpit.len(), (surf_w * surf_h * 4) as usize);
    // Native HUD stripes stay razor-sharp even with upscaled 3D cockpit + rain canopy.
    let even_idx = ((10 * surf_w + 30) * 4) as usize;
    let odd_idx = ((10 * surf_w + 31) * 4) as usize;
    assert!(pixels_cockpit[even_idx] > 220 && pixels_cockpit[odd_idx] < 30);

    // 3. Opt-in 4x MSAA + planar reflections render cleanly and increase draw calls as expected.
    frame.cockpit = None;
    let draws_no_planar = {
        let _ = gpu
            .validated(|g| g.render_offscreen_rgba(&frame, 320, 200))
            .unwrap();
        gpu.telemetry().draw_calls
    };
    gpu.set_render_scale_config(RenderScaleConfig {
        max_internal_width: 1920,
        max_internal_height: 1200,
        scale_factor: 1.0,
        msaa_samples: 4,
        planar_reflections: true,
        temporal_aa: false,
    });
    let _ = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 320, 200))
        .unwrap();
    let stats_4x = gpu.telemetry();
    #[cfg(target_os = "macos")]
    assert_eq!(stats_4x.msaa_samples, 4);
    assert_eq!(stats_4x.scene_size, [320, 200]);
    assert_eq!(stats_4x.surface_size, [320, 200]);
    assert!(
        stats_4x.draw_calls > draws_no_planar,
        "planar reflections should issue the extra mirror world draws ({} vs {})",
        stats_4x.draw_calls,
        draws_no_planar
    );
}

#[test]
fn linear_hdr_panorama_ibl_preserves_high_dynamic_range_and_renders_cleanly() {
    let mut gpu = WgpuRenderer::open().unwrap();
    assert!(gpu.register_hdr_texture(b"corrupt").is_err());

    // Build two 64x32 RLE .hdr environments with a sun disc positioned toward +Z
    // (u near 0.0/1.0 in equirectangular projection, reflected by the front of a sphere viewed from +Z):
    // one clipped to SDR ceiling (1.0), one with true linear HDR radiance (42.0).
    let is_sun = |x: u32, y: u32| !(8..56).contains(&x) && (4..14).contains(&y);
    let hdr_bytes = build_rle_hdr(64, 32, |x, y| {
        if is_sun(x, y) {
            [42.0, 32.0, 20.0]
        } else {
            [0.08, 0.11, 0.18]
        }
    });
    let sdr_clamped_hdr_bytes = build_rle_hdr(64, 32, |x, y| {
        if is_sun(x, y) {
            [1.0, 1.0, 1.0]
        } else {
            [0.08, 0.11, 0.18]
        }
    });

    let hdr_tex = gpu
        .validated(|g| g.register_hdr_texture(&hdr_bytes))
        .unwrap();
    let clamped_tex = gpu
        .validated(|g| g.register_hdr_texture(&sdr_clamped_hdr_bytes))
        .unwrap();

    let chrome = gpu
        .register_material(MaterialDesc {
            color: [0.82, 0.84, 0.86, 1.0],
            metallic: 0.92,
            roughness: 0.28,
            ..Default::default()
        })
        .unwrap();
    let mut sphere = MeshBuilder::default();
    sphere.add_icosphere(1.0, 3);
    let mesh = gpu.register_mesh(sphere, chrome).unwrap();

    let cam = CameraDesc::perspective(Vec3::new(0.0, 0.35, 2.6), Vec3::ZERO, 0.72, 1.0, 0.1, 30.0);
    let poses = [pose(Mat4::IDENTITY)];
    let ranges = [(mesh, 0, 1)];
    let mut frame = FramePacket::scene(cam);
    frame.poses = &poses;
    frame.mesh_ranges = &ranges;
    // Zero direct sun so IBL carries 100% of illumination; moderate exposure avoids sRGB ceiling compression.
    frame.lighting.sun = Vec3::ZERO;
    frame.optics.exposure = 0.25;

    frame.sky.panorama = Some(clamped_tex);
    let clamped_pixels = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 160, 160))
        .unwrap();

    frame.sky.panorama = Some(hdr_tex);
    let hdr_pixels = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 160, 160))
        .unwrap();

    // Extract center region covering the metallic sphere.
    let center_luma = |buf: &[u8]| -> f64 {
        let mut acc = 0.0;
        let mut n = 0;
        for y in 52..108 {
            for x in 52..108 {
                let i = ((y * 160 + x) * 4) as usize;
                acc += 0.2126 * f64::from(buf[i])
                    + 0.7152 * f64::from(buf[i + 1])
                    + 0.0722 * f64::from(buf[i + 2]);
                n += 1;
            }
        }
        acc / f64::from(n)
    };
    let clamped_luma = center_luma(&clamped_pixels);
    let hdr_luma = center_luma(&hdr_pixels);
    assert!(
        hdr_luma > clamped_luma * 1.5,
        "true 32-bit HDR IBL must deliver significantly higher energy than 1.0-clamped sky (hdr={hdr_luma:.2}, clamped={clamped_luma:.2})"
    );
}

#[test]
fn micro_detail_rnm_and_foliage_sss_render_cleanly_on_metal() {
    let mut gpu = WgpuRenderer::open().unwrap();

    // Build a 2x2 tileable micro-detail normal & roughness atlas (64x64).
    let normal_atlas = RgbaImage::from_fn(64, 64, |x, y| {
        let qx = x / 32;
        let qy = y / 32;
        let lx = (x % 32) as f32 / 32.0 * std::f32::consts::TAU;
        let ly = (y % 32) as f32 / 32.0 * std::f32::consts::TAU;
        let freq = match (qx, qy) {
            (0, 0) => 3.0,
            (1, 0) => 5.0,
            (0, 1) => 2.0,
            _ => 4.0,
        };
        let nx = (lx * freq).sin() * 0.65;
        let ny = (ly * freq).cos() * 0.65;
        let nz = (1.0 - (nx * nx + ny * ny).min(0.95)).sqrt();
        Rgba([
            ((nx * 0.5 + 0.5) * 255.0) as u8,
            ((ny * 0.5 + 0.5) * 255.0) as u8,
            ((nz * 0.5 + 0.5) * 255.0) as u8,
            255,
        ])
    });
    let rough_atlas = RgbaImage::from_fn(64, 64, |x, y| {
        let v = if ((x / 4) + (y / 4)) % 2 == 0 { 230 } else { 30 };
        Rgba([v, v, v, 255])
    });
    let norm_h = gpu.register_texture(normal_atlas, false).unwrap();
    let rough_h = gpu.register_texture(rough_atlas, false).unwrap();
    gpu.set_micro_detail_atlas(norm_h, rough_h).unwrap();

    let mut box_mesh = MeshBuilder::default();
    box_mesh.add_beveled_box(Vec3::splat(1.0), 0.08);

    let plain_mat = gpu
        .register_material(MaterialDesc {
            color: [0.35, 0.38, 0.42, 1.0],
            metallic: 0.75,
            roughness: 0.35,
            ..Default::default()
        })
        .unwrap();
    let rnm_mat = gpu
        .register_material(MaterialDesc {
            color: [0.35, 0.38, 0.42, 1.0],
            metallic: 0.75,
            roughness: 0.35,
            detail_slot: 1,
            detail_scale: 6.0,
            detail_strength: 1.0,
            ..Default::default()
        })
        .unwrap();
    let rnm_triplanar_mat = gpu
        .register_material(MaterialDesc {
            color: [0.35, 0.38, 0.42, 1.0],
            metallic: 0.25,
            roughness: 0.55,
            triplanar_scale: 1.5,
            detail_slot: 3,
            detail_scale: 5.0,
            detail_strength: 0.9,
            ..Default::default()
        })
        .unwrap();

    let plain_mesh = gpu.register_mesh(box_mesh.clone(), plain_mat).unwrap();
    let rnm_mesh = gpu.register_mesh(box_mesh.clone(), rnm_mat).unwrap();
    let tri_mesh = gpu.register_mesh(box_mesh, rnm_triplanar_mat).unwrap();

    let cam = CameraDesc::perspective(Vec3::new(0.0, 0.3, 3.0), Vec3::ZERO, 0.7, 1.0, 0.1, 30.0);
    let poses = [pose(Mat4::IDENTITY)];
    let mut frame = FramePacket::scene(cam);
    frame.poses = &poses;

    let plain_ranges = [(plain_mesh, 0, 1)];
    frame.mesh_ranges = &plain_ranges;
    let plain_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 160, 160))
        .unwrap();

    let rnm_ranges = [(rnm_mesh, 0, 1)];
    frame.mesh_ranges = &rnm_ranges;
    let rnm_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 160, 160))
        .unwrap();
    assert!(
        diff_pixel_count(&plain_px, &rnm_px, 4) > 300,
        "RNM micro-detail normal & roughness layering must visibly modulate surface shading"
    );

    let tri_ranges = [(tri_mesh, 0, 1)];
    frame.mesh_ranges = &tri_ranges;
    let _tri_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 160, 160))
        .unwrap();

    // Foliage Subsurface Scattering (SSS) test: quad facing +Z with strong sun behind it (-Z).
    let mut leaf_quad = MeshBuilder::default();
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        leaf_quad.vertices.push(Vertex44B::new(
            Vec3::new(x, y, 0.0),
            Vec3::Z,
            Vec2::new(x, y) * 0.5 + 0.5,
        ));
    }
    leaf_quad.indices.extend([0, 1, 2, 0, 2, 3]);
    leaf_quad.compute_tangents();

    let opaque_leaf = gpu
        .register_material(MaterialDesc {
            color: [0.18, 0.42, 0.12, 1.0],
            roughness: 0.62,
            metallic: 0.0,
            subsurface: 0.0,
            ..Default::default()
        })
        .unwrap();
    let sss_leaf = gpu
        .register_material(MaterialDesc {
            color: [0.18, 0.42, 0.12, 1.0],
            roughness: 0.62,
            metallic: 0.0,
            subsurface: 0.9,
            ..Default::default()
        })
        .unwrap();
    let leaf_plain = gpu.register_mesh(leaf_quad.clone(), opaque_leaf).unwrap();
    let leaf_sss = gpu.register_mesh(leaf_quad, sss_leaf).unwrap();

    // Place sun directly behind the leaf (-Z) facing camera (+Z).
    frame.lighting.direction = Vec3::new(0.0, 0.12, -1.0).normalize();
    frame.lighting.sun = Vec3::new(5.0, 4.6, 3.8);

    let leaf_plain_ranges = [(leaf_plain, 0, 1)];
    frame.mesh_ranges = &leaf_plain_ranges;
    let opaque_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 128, 128))
        .unwrap();

    let leaf_sss_ranges = [(leaf_sss, 0, 1)];
    frame.mesh_ranges = &leaf_sss_ranges;
    let sss_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 128, 128))
        .unwrap();

    let opaque_luma = mean_luma(&opaque_px);
    let sss_luma = mean_luma(&sss_px);
    assert!(
        sss_luma > opaque_luma + 8.0,
        "backlit foliage SSS must transmit sun radiance (sss={sss_luma:.2}, opaque={opaque_luma:.2})"
    );
}

#[test]
fn terrain_three_layer_height_lerp_pom_puddles_and_albedo_debug() {
    let mut gpu = WgpuRenderer::open().unwrap();

    let base_mat = gpu.register_material(MaterialDesc::default()).unwrap();
    let grid = TerrainMeshBuilder::build(
        [24, 24],
        Vec2::new(-12.0, -12.0),
        Vec2::splat(1.0),
        &vec![0.0; 24 * 24],
        &[Crater {
            center: Vec2::new(0.0, 0.0),
            radius: 3.0,
            depth: 0.35,
        }],
    )
    .unwrap();
    let terrain_mesh = gpu.register_mesh(grid, base_mat).unwrap();

    // Synthesize 3 distinct PBR terrain layer texture sets (Asphalt, Mud, Rubble).
    let make_layer = |gpu: &mut WgpuRenderer,
                      albedo_rgb: [u8; 3],
                      rough_byte: u8,
                      height_bias: f32,
                      freq: f32|
     -> TerrainLayerMaps {
        let albedo = gpu
            .register_texture(
                RgbaImage::from_fn(32, 32, |x, y| {
                    let v = (((x * 13 + y * 29) & 31) as i16 - 16) / 2;
                    Rgba([
                        (i16::from(albedo_rgb[0]) + v).clamp(20, 235) as u8,
                        (i16::from(albedo_rgb[1]) + v).clamp(20, 235) as u8,
                        (i16::from(albedo_rgb[2]) + v).clamp(20, 235) as u8,
                        255,
                    ])
                }),
                true,
            )
            .unwrap();
        let height_img = RgbaImage::from_fn(32, 32, |x, y| {
            let u = x as f32 / 32.0 * std::f32::consts::TAU;
            let v = y as f32 / 32.0 * std::f32::consts::TAU;
            let h = (height_bias + 0.35 * (u * freq).sin() * (v * freq).cos()).clamp(0.05, 0.95);
            let b = (h * 255.0) as u8;
            Rgba([b, b, b, 255])
        });
        let (normal_img, _) = bake_normal_mrao_from_albedo(&height_img, 2.5, 0.0);
        let normal = gpu.register_texture(normal_img, false).unwrap();
        let arm = gpu
            .register_texture(
                RgbaImage::from_pixel(32, 32, Rgba([240, rough_byte, 0, 255])),
                false,
            )
            .unwrap();
        let height = gpu.register_texture(height_img, false).unwrap();
        TerrainLayerMaps {
            albedo: Some(albedo),
            normal: Some(normal),
            arm: Some(arm),
            height: Some(height),
            uv_scale: 0.45,
        }
    };

    let road = make_layer(&mut gpu, [68, 72, 78], 185, 0.62, 2.0);
    let mud = make_layer(&mut gpu, [82, 64, 46], 210, 0.32, 3.0);
    let rubble = make_layer(&mut gpu, [132, 128, 120], 225, 0.55, 4.0);
    let splat = gpu
        .register_texture(
            RgbaImage::from_fn(32, 32, |x, _y| {
                if x < 11 {
                    Rgba([255, 40, 0, 255])
                } else if x < 22 {
                    Rgba([40, 255, 40, 255])
                } else {
                    Rgba([0, 40, 255, 255])
                }
            }),
            false,
        )
        .unwrap();

    gpu.set_terrain_layers(
        terrain_mesh,
        Some(TerrainLayersDesc {
            layers: [road, mud, rubble],
            pom_strength: 0.08,
            puddle_level: 0.55,
            blend_depth: 0.14,
            splat_mask: Some(splat),
            splat_bounds: [-12.0, -12.0, 1.0 / 24.0, 1.0 / 24.0],
        }),
    )
    .unwrap();

    let cam = CameraDesc::perspective(
        Vec3::new(0.0, 2.4, 7.5),
        Vec3::new(0.0, 0.0, 0.0),
        0.72,
        16.0 / 9.0,
        0.1,
        80.0,
    );
    let ground_dry = TerrainRenderData {
        dirty: None,
        mesh: terrain_mesh,
        wetness: 0.0,
    };
    let ground_wet = TerrainRenderData {
        dirty: None,
        mesh: terrain_mesh,
        wetness: 0.95,
    };

    let mut frame = FramePacket::scene(cam);
    frame.terrain = Some(&ground_dry);
    frame.terrain_pom_strength = Some(0.0);
    let dry_no_pom = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 256, 144))
        .unwrap();

    frame.terrain_pom_strength = Some(0.10);
    let dry_pom = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 256, 144))
        .unwrap();
    assert!(
        diff_pixel_count(&dry_no_pom, &dry_pom, 3) > 150,
        "Parallax Occlusion Mapping (POM) must visibly shift 3-layer terrain relief"
    );

    frame.terrain = Some(&ground_wet);
    frame.terrain_puddle_level = Some(0.65);
    let wet_puddles = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 256, 144))
        .unwrap();
    assert!(
        diff_pixel_count(&dry_pom, &wet_puddles, 6) > 500,
        "wet puddle cavity pooling must darken porous rims and add grazing reflections"
    );

    // Clearing terrain layers cleanly falls back to the single-material terrain path.
    gpu.set_terrain_layers(terrain_mesh, None).unwrap();
    let fallback_px = gpu
        .validated(|g| g.render_offscreen_rgba(&frame, 256, 144))
        .unwrap();
    assert!(diff_pixel_count(&wet_puddles, &fallback_px, 4) > 500);

    // Verify Albedo Luminance Calibration Debug Mode flags dark (blue), bright (red), and valid ranges.
    let dark_mat = gpu
        .register_material(MaterialDesc {
            color: [0.004, 0.004, 0.004, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            ..Default::default()
        })
        .unwrap();
    let valid_mat = gpu
        .register_material(MaterialDesc {
            color: [0.28, 0.28, 0.28, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            ..Default::default()
        })
        .unwrap();
    let bright_mat = gpu
        .register_material(MaterialDesc {
            color: [0.96, 0.96, 0.96, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            ..Default::default()
        })
        .unwrap();
    let mut cube = MeshBuilder::default();
    cube.add_beveled_box(Vec3::splat(0.65), 0.05);
    let m_dark = gpu.register_mesh(cube.clone(), dark_mat).unwrap();
    let m_valid = gpu.register_mesh(cube.clone(), valid_mat).unwrap();
    let m_bright = gpu.register_mesh(cube, bright_mat).unwrap();
    let dbg_poses = [
        pose(Mat4::from_translation(Vec3::new(-1.8, 0.0, 0.0))),
        pose(Mat4::from_translation(Vec3::new(0.0, 0.0, 0.0))),
        pose(Mat4::from_translation(Vec3::new(1.8, 0.0, 0.0))),
    ];
    let dbg_ranges = [(m_dark, 0, 1), (m_valid, 1, 1), (m_bright, 2, 1)];
    let dbg_cam = CameraDesc::perspective(
        Vec3::new(0.0, 0.0, 5.2),
        Vec3::ZERO,
        0.72,
        16.0 / 9.0,
        0.1,
        30.0,
    );
    let mut dbg_frame = FramePacket::scene(dbg_cam);
    dbg_frame.poses = &dbg_poses;
    dbg_frame.mesh_ranges = &dbg_ranges;
    dbg_frame.debug_albedo = true;

    let dbg_px = gpu
        .validated(|g| g.render_offscreen_rgba(&dbg_frame, 256, 144))
        .unwrap();
    let sample = |x: u32, y: u32| -> &[u8] {
        let i = ((y * 256 + x) * 4) as usize;
        &dbg_px[i..i + 4]
    };
    let left_dark = sample(60, 72);
    let center_valid = sample(128, 72);
    let right_bright = sample(196, 72);
    assert!(
        left_dark[2] > 180 && left_dark[0] < 90,
        "under-dark albedo must flag BLUE, got {left_dark:?}"
    );
    assert!(
        right_bright[0] > 180 && right_bright[2] < 90,
        "over-bright albedo must flag RED, got {right_bright:?}"
    );
    assert!(
        center_valid[1] > center_valid[0] && center_valid[1] > center_valid[2],
        "valid mid-range albedo must show green-calibrated tint, got {center_valid:?}"
    );
}
