use glam::{Mat4, Quat, Vec2, Vec3};
use image::{Rgba, RgbaImage};
use std::io::Cursor;
use strata_render::{geometry::*, *};
const W: u32 = 640;
const H: u32 = 360;
fn pose(m: Mat4) -> PoseInstance80B {
    let r = m.transpose();
    PoseInstance80B {
        row0: r.x_axis.into(),
        row1: r.y_axis.into(),
        row2: r.z_axis.into(),
        ..Default::default()
    }
}
fn transform(pos: Vec3, scale: Vec3, rotation: Quat) -> Mat4 {
    Mat4::from_scale_rotation_translation(scale, rotation, pos)
}
fn colored(g: &mut WgpuRenderer, c: [f32; 3], metallic: f32, roughness: f32) -> MaterialHandle {
    g.register_material(MaterialDesc {
        color: [c[0], c[1], c[2], 1.],
        metallic,
        roughness,
        ..Default::default()
    })
    .unwrap()
}
fn glb() -> Vec<u8> {
    let mut bin = Vec::new();
    for v in [
        [-0.6f32, 0., 0.4],
        [0.6, 0., 0.4],
        [0., 0., -0.65],
        [0., 1.4, 0.],
    ] {
        for n in v {
            bin.extend(n.to_le_bytes());
        }
    }
    for v in [[0f32, 0.], [1., 0.], [0.5, 0.], [0.5, 1.]] {
        for n in v {
            bin.extend(n.to_le_bytes());
        }
    }
    for n in [0u16, 1, 3, 1, 2, 3, 2, 0, 3, 0, 2, 1] {
        bin.extend(n.to_le_bytes());
    }
    let mut png = Cursor::new(vec![]);
    RgbaImage::from_fn(8, 8, |x, y| {
        if (x + y) % 4 == 0 {
            Rgba([255, 152, 29, 255])
        } else {
            Rgba([95, 219, 179, 255])
        }
    })
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let offset = bin.len();
    let len = png.get_ref().len();
    bin.extend(png.into_inner());
    let buf_len = bin.len();
    let mut json=format!(r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{buf_len}}}],"bufferViews":[{{"buffer":0,"byteLength":48}},{{"buffer":0,"byteOffset":48,"byteLength":32}},{{"buffer":0,"byteOffset":80,"byteLength":24}},{{"buffer":0,"byteOffset":{offset},"byteLength":{len}}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[-0.6,0,-0.65],"max":[0.6,1.4,0.4]}},{{"bufferView":1,"componentType":5126,"count":4,"type":"VEC2"}},{{"bufferView":2,"componentType":5123,"count":12,"type":"SCALAR"}}],"images":[{{"bufferView":3,"mimeType":"image/png"}}],"textures":[{{"source":0}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorTexture":{{"index":0}},"roughnessFactor":0.22,"metallicFactor":0.5}}}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"TEXCOORD_0":1}},"indices":2,"material":0}}]}}],"nodes":[{{"mesh":0,"translation":[0,0.3,0]}}],"scenes":[{{"nodes":[0]}}],"scene":0}}"#).into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    bin.resize(bin.len().next_multiple_of(4), 0);
    let mut data = b"glTF".to_vec();
    for v in [
        2,
        28 + json.len() as u32 + bin.len() as u32,
        json.len() as u32,
    ] {
        data.extend(v.to_le_bytes())
    }
    data.extend(b"JSON");
    data.extend(json);
    data.extend((bin.len() as u32).to_le_bytes());
    data.extend(b"BIN\0");
    data.extend(bin);
    data
}
fn contrast(p: &[u8]) -> (u8, u8) {
    let mut values: Vec<_> = p
        .chunks_exact(4)
        .map(|v| {
            (0.2126 * f32::from(v[0]) + 0.7152 * f32::from(v[1]) + 0.0722 * f32::from(v[2])).round()
                as u8
        })
        .collect();
    values.sort_unstable();
    (values[values.len() / 20], values[values.len() * 99 / 100])
}
fn pixel(p: &[u8], x: u32, y: u32) -> &[u8] {
    let i = ((y * W + x) * 4) as usize;
    &p[i..i + 4]
}
#[test]
fn neutral_probe_station() {
    let mut g = WgpuRenderer::open().unwrap();
    #[cfg(target_os = "macos")]
    assert_eq!(g.adapter.backend, wgpu::Backend::Metal);
    let bytes = glb();
    let asset = load_glb_bytes(&bytes).unwrap();
    assert_eq!(asset.images.len(), 1);
    assert_eq!(asset.primitives[0].mesh.vertices[0].position[1], 0.3);
    let prism = g.register_glb(&bytes).unwrap()[0];
    let noise = tileable_noise_lut();
    let tile = RgbaImage::from_fn(128, 128, |x, y| {
        let v = noise.get_pixel(x, y)[0] / 4 + 60;
        Rgba([v, v + 2, v + 3, 255])
    });
    let (n, mrao) = bake_normal_mrao_from_albedo(&tile, 3., 0.1);
    let baked = g.register_texture(mrao, false).unwrap();
    let normal = g.register_texture(n, false).unwrap();
    let albedo = g.register_texture(tile, true).unwrap();
    let floor = g
        .register_material(MaterialDesc {
            color: [0.38, 0.44, 0.5, 1.],
            albedo: Some(albedo),
            normal: Some(normal),
            metal_rough: Some(baked),
            map_layout: PbrMapLayout::BakedMrao,
            metallic: 0.24,
            triplanar_scale: 0.42,
            ..Default::default()
        })
        .unwrap();
    let steel = colored(&mut g, [0.18, 0.24, 0.27], 0.76, 0.31);
    let bronze = colored(&mut g, [0.68, 0.31, 0.09], 0.72, 0.27);
    let ceramic = colored(&mut g, [0.47, 0.55, 0.57], 0.33, 0.34);
    let lamp = g
        .register_material(MaterialDesc {
            color: [0.24, 0.9, 1., 1.],
            emission: Vec3::new(0.06, 2.8, 4.),
            heat: 0.04,
            ..Default::default()
        })
        .unwrap();
    let mut m = MeshBuilder::default();
    m.add_beveled_box(Vec3::ONE, 0.14);
    let plate = g.register_mesh(m.clone(), steel).unwrap();
    let shell = g.register_mesh(m.clone(), ceramic).unwrap();
    let strip = g.register_mesh(m, lamp).unwrap();
    let mut m = MeshBuilder::default();
    m.add_cylinder(1., 2., 48);
    let hub = g.register_mesh(m.clone(), bronze).unwrap();
    let ring = g.register_mesh(m, steel).unwrap();
    let mut m = MeshBuilder::default();
    m.add_icosphere(1., 3);
    let globe = g.register_mesh(m, bronze).unwrap();
    let terrain_mesh = TerrainMeshBuilder::build(
        [256, 16],
        Vec2::new(-22., -15.),
        Vec2::new(0.18, 1.8),
        &vec![0.; 256 * 16],
        &[Crater {
            center: Vec2::new(-3., 2.),
            radius: 2.4,
            depth: 0.27,
        }],
    )
    .unwrap();
    let patch_first = 6 * 256 + 130;
    let mut revised = terrain_mesh.vertices[patch_first..patch_first + 10].to_vec();
    for v in &mut revised {
        v.position[1] -= 0.06;
        v.surface[0] = 165;
    }
    let floor_mesh = g.register_mesh(terrain_mesh, floor).unwrap();
    let ground = TerrainRenderData {
        dirty: Some(TerrainPatch {
            revision: 1,
            grid_width: 256,
            origin: [130, 6],
            width: 10,
            vertices: &revised,
        }),
        mesh: floor_mesh,
        wetness: 0.95,
    };
    let mut poses = vec![];
    let mut ranges = vec![];
    let mut place = |h, pos, scale, rot| {
        let i = poses.len() as u32;
        ranges.push((h, i, 1));
        poses.push(pose(transform(pos, scale, rot)));
        i as usize
    };
    let id = Quat::IDENTITY;
    place(
        plate,
        Vec3::new(0., 0.17, 0.),
        Vec3::new(2.7, 0.18, 1.5),
        id,
    );
    for x in [-1.6, 1.6] {
        for z in [-0.75, 0.75] {
            place(
                shell,
                Vec3::new(x, 0.65, z),
                Vec3::new(0.52, 0.29, 0.44),
                id,
            );
            place(hub, Vec3::new(x, 1.1, z), Vec3::new(0.29, 0.25, 0.29), id);
        }
    }
    let core = place(
        shell,
        Vec3::new(0., 1.45, 0.),
        Vec3::new(2.15, 0.36, 1.04),
        id,
    );
    place(
        strip,
        Vec3::new(0., 1.37, 1.05),
        Vec3::new(1.64, 0.018, 0.014),
        id,
    );
    for x in -7..=7 {
        place(
            plate,
            Vec3::new(x as f32 * 0.24, 1.6, 1.04),
            Vec3::new(0.084, 0.095, 0.075),
            Quat::from_rotation_z(-0.23),
        );
    }
    for (y, r, h) in [(1.88, 1.22, 0.1), (2.12, 0.98, 0.16), (2.30, 0.91, 0.045)] {
        place(hub, Vec3::Y * y, Vec3::new(r, h, r), id);
    }
    place(globe, Vec3::Y * 2.85, Vec3::splat(0.63), id);
    for j in 0..12 {
        let a = j as f32 * std::f32::consts::TAU / 12.;
        let p = Vec3::new(0.85 * a.cos(), 2.70, 0.85 * a.sin());
        place(
            ring,
            p,
            Vec3::new(0.058, 0.38, 0.058),
            Quat::from_axis_angle(Vec3::new(a.sin(), 0., -a.cos()), -0.23),
        );
        place(strip, p + Vec3::Y * 0.35, Vec3::splat(0.055), id);
    }
    place(prism, Vec3::new(-3.8, 0., 0.1), Vec3::splat(1.2), id);
    for x in -3..=3 {
        place(
            plate,
            Vec3::new(x as f32 * 2.8, 0.48, -6.),
            Vec3::new(1.33, 0.50, 0.36),
            id,
        );
        place(
            strip,
            Vec3::new(x as f32 * 2.8, 0.75, -5.63),
            Vec3::new(0.85, 0.012, 0.012),
            id,
        );
    }
    poses[core].meta0[0] = 7.;
    poses[core].meta1[2] = 19.;
    // Group the game-owned pose stream once for all three world views.
    let mut batches = std::collections::BTreeMap::new();
    for (mesh, start, _) in ranges {
        batches
            .entry(mesh)
            .or_insert_with(Vec::new)
            .push(poses[start as usize]);
    }
    let mut poses = Vec::new();
    let mut ranges = Vec::new();
    for (mesh, items) in batches {
        ranges.push((mesh, poses.len() as u32, items.len() as u32));
        poses.extend(items);
    }
    let scars = [BoneScar3D {
        owner: 19,
        part: 7,
        heat: 0.97,
        age: 0.3,
        local_position_radius: [0.62, 0., 1., 0.44],
        local_normal: [0., 0., 1., 0.],
    }];
    let camera = CameraDesc::perspective(
        Vec3::new(5.3, 3.4, 9.),
        Vec3::new(0., 1.4, 0.),
        0.74,
        W as f32 / H as f32,
        0.08,
        120.,
    );
    let mut lights = [PointLight3D::default(); 32];
    for (j, l) in lights.iter_mut().enumerate() {
        let a = j as f32 * 0.48;
        *l = PointLight3D {
            position_radius: [a.sin() * 3.4, 2. + a.cos(), a.cos() * 2., 5.],
            color_intensity: [0.09, 0.37, 0.58, 0.45],
            ..Default::default()
        };
    }
    for j in [12, 15, 31] {
        lights[j] = PointLight3D {
            position_radius: [0.6, 2.8, 2.4, 10.],
            color_intensity: [1., 0.28, 0.05, 19.],
            ..Default::default()
        };
    }
    let shields = [ShieldDomeDesc {
        center: Vec3::new(-3.8, 0., 0.),
        radius: 2.05,
        color: Vec3::new(0.08, 0.62, 1.1),
        ground_y: 0.01,
        hit_direction: Vec3::X,
        hit_age: 0.6,
    }];
    let spots = [SpotlightDesc {
        intensity: 0.0,
        inner_cone_ratio: 0.40,
        origin: Vec3::new(2.6, 4., -2.4),
        direction: Vec3::new(-0.15, -1., 0.32),
        length: 4.6,
        end_radius: 1.12,
        color: Vec3::new(0.3, 0.62, 1.),
        density: 1.45,
    }];
    let fx = [
        BillboardFx3D {
            rotation: 0.0,
            center: Vec3::new(3.45, 1.05, -0.3),
            radius: 1.16,
            color: Vec3::new(1., 0.68, 0.28),
            velocity: Vec3::ZERO,
            age: 0.8,
            opacity: 1.,
            kind: ParticleKind::Blast,
        },
        BillboardFx3D {
            rotation: 0.0,
            center: Vec3::new(3.35, 2.1, -0.65),
            radius: 1.05,
            color: Vec3::splat(0.33),
            velocity: Vec3::Y,
            age: 0.7,
            opacity: 0.75,
            kind: ParticleKind::Smoke,
        },
    ];
    let beams = [BeamFx3D {
        start: Vec3::new(-6., 3.4, -9.),
        end: Vec3::new(-3.2, 3.8, -9.2),
        width: 0.034,
        color: Vec3::new(2.4, 0.47, 0.09),
        kind: BeamKind::Plasma,
    }];
    let panel_color = [36, 194, 218, 255];
    let crt = g
        .register_texture(
            RgbaImage::from_fn(64, 32, |x, y| {
                if x < 2 || y < 2 || x >= 62 || y >= 30 {
                    Rgba([10, 42, 46, 255])
                } else if x < 26 && y % 5 == 0 {
                    Rgba([153, 238, 201, 255])
                } else {
                    Rgba(panel_color)
                }
            }),
            true,
        )
        .unwrap();
    let hud = g
        .register_texture(
            RgbaImage::from_fn(32, 8, |x, y| {
                if y > 1 && y < 6 && x % 7 < 5 {
                    Rgba([218, 234, 184, 255])
                } else {
                    Rgba([0; 4])
                }
            }),
            true,
        )
        .unwrap();
    let cockpit_camera =
        CameraDesc::perspective(Vec3::ZERO, -Vec3::Z, 0.9, W as f32 / H as f32, 0.01, 5.);
    let mut glass_mesh = MeshBuilder::default();
    for y in 0..9 {
        for x in 0..17 {
            let uv = Vec2::new(x as f32 / 16., y as f32 / 8.);
            let q = uv * 2. - 1.;
            glass_mesh.vertices.push(Vertex44B::new(
                Vec3::new(q.x * 1.15, q.y * 0.67, -1.3 + 0.18 * q.x * q.x),
                Vec3::Z,
                uv,
            ));
            if x > 0 && y > 0 {
                let i = (y * 17 + x) as u32;
                glass_mesh
                    .indices
                    .extend([i - 18, i - 17, i, i - 18, i, i - 1]);
            }
        }
    }
    glass_mesh.compute_face_weighted_normals();
    glass_mesh.compute_tangents();
    let glass = g.register_mesh(glass_mesh, steel).unwrap();
    let cabin_poses = [
        pose(transform(
            Vec3::new(-0.69, -0.40, -1.),
            Vec3::new(0.24, 0.145, 0.055),
            Quat::from_rotation_z(0.06),
        )),
        pose(transform(
            Vec3::new(-0.78, 0.04, -1.03),
            Vec3::new(0.018, 0.55, 0.026),
            Quat::from_rotation_z(0.19),
        )),
        pose(Mat4::IDENTITY),
    ];
    let cabin_ranges = [(plate, 0, 2)];
    let displays = [DisplayQuad {
        transform: transform(
            Vec3::new(-0.66, -0.37, -0.92),
            Vec3::new(0.157, 0.078, 1.),
            id,
        ),
        texture: crt,
    }];
    let ui = [UiOverlayQuad {
        rect: [0.82, 0.92, 0.13, 0.045],
        texture: hud,
        tint: [1.; 4],
    }];
    let atmosphere = RgbaImage::from_fn(896, 500, |x, y| {
        let u = x as f32 / 896.;
        let v = y as f32 / 500.;
        let cloud = noise.get_pixel(x / 3 % 256, y / 2 % 256)[1] as f32 / 255.;
        let secondary = noise.get_pixel((x / 7 + 86) % 256, (y / 4) % 256)[2] as f32 / 255.;
        let layer = ((cloud + secondary * 0.5 - 0.75) * 4.).clamp(0., 1.)
            * (1. - ((v - 0.47) / 0.28).abs()).max(0.);
        let haze = (1. - ((v - 0.52) / 0.35).abs()).clamp(0., 1.).powi(2);
        let radial = Vec2::new((u - 0.30) * 1.792, v - 0.41).length();
        let disc = (0.5 - (radial - 0.031) * 500.).clamp(0., 1.);
        let glow = (-radial * 13.).exp();
        let c = Vec3::new(6., 13., 27.)
            + Vec3::new(48., 50., 49.) * haze
            + Vec3::new(19., 10., 6.) * layer
            + Vec3::new(61., 28., 5.) * glow
            + Vec3::new(168., 103., 41.) * disc;
        Rgba([c.x as u8, c.y as u8, c.z as u8, 255])
    });
    let panorama = g.register_texture(atmosphere, true).unwrap();
    let mut f = FramePacket::scene(camera);
    f.sky.panorama = Some(panorama);
    f.sky.aerial_activity = 1.;
    f.optics.exposure = 0.59;
    f.poses = &poses;
    f.mesh_ranges = &ranges;
    f.lights = &lights;
    f.scars = &scars;
    f.terrain = Some(&ground);
    f.shields = &shields;
    f.spotlights = &spots;
    f.fx_billboards = &fx;
    f.fx_beams = &beams;
    f.sky.horizon = Vec3::new(0.055, 0.087, 0.12);
    f.sky.zenith = Vec3::new(0.002, 0.004, 0.009);
    f.sky.time = 1.5;
    f.cockpit = Some(CockpitPassDesc {
        camera: cockpit_camera,
        poses: &cabin_poses,
        mesh_ranges: &cabin_ranges,
        lights: &lights[..3],
        canopy: Some((glass, 2)),
        canopy_rain: 0.7,
        displays: &displays,
    });
    f.ui_overlays = &ui;
    let dir = std::env::var_os("STRATA_TEST_PROOF_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("strata_render_test_proof"));
    std::fs::create_dir_all(&dir).unwrap();
    let mut std_pixels = Vec::new();
    for (mode, name) in [
        (OpticsMode::Standard, "standard"),
        (OpticsMode::NightVision, "night-vision"),
        (OpticsMode::ThermalWhiteHot, "white-hot"),
        (OpticsMode::ThermalIronbow, "ironbow"),
    ] {
        f.optics.mode = mode;
        let pixels = g.render_offscreen_rgba(&f, W, H).unwrap();
        save_rgba(&dir.join(format!("{name}.png")), &pixels, W, H).unwrap();
        let (p5, p99) = contrast(&pixels);
        let stats = g.telemetry();
        println!(
            "{name} {} {} {}x MSAA, {} draws, {} triangles, {:.3} ms, P5={p5} P99={p99}",
            stats.adapter_name,
            stats.backend_name,
            stats.msaa_samples,
            stats.draw_calls,
            stats.triangle_count,
            stats.frame_ms
        );
        assert!(p99 as u32 >= 10 * u32::from(p5.max(1)), "{name} contrast");
        let center = cockpit_camera.proj * displays[0].transform.w_axis;
        let ndc = center.truncate() / center.w;
        let x = ((ndc.x * 0.5 + 0.5) * W as f32) as u32;
        let y = ((0.5 - ndc.y * 0.5) * H as f32) as u32;
        assert_eq!(pixel(&pixels, x, y), panel_color);
        if name == "white-hot" {
            f.lights = &[];
            assert_eq!(
                g.render_offscreen_rgba(&f, W, H).unwrap(),
                pixels,
                "visible illumination changed a thermal reading"
            );
            f.lights = &lights;
        }
        if name == "standard" {
            assert!((4..=5).contains(&p5), "standard shadow toe");
            std_pixels = pixels
        } else {
            assert_ne!(
                pixel(&std_pixels, W / 2, H / 2),
                pixel(&pixels, W / 2, H / 2)
            );
        }
    }
    f.optics.mode = OpticsMode::Standard;
    let variants = [12, 15, 31].map(|j| {
        let mut muted = lights;
        muted[j].color_intensity[3] = 0.;
        (j, muted)
    });
    for (j, muted) in &variants {
        f.lights = muted;
        let pixels = g.render_offscreen_rgba(&f, W, H).unwrap();
        assert!(
            pixels
                .chunks_exact(4)
                .zip(std_pixels.chunks_exact(4))
                .filter(|(a, b)| a[0].abs_diff(b[0]) > 2)
                .count()
                > 250,
            "light {j}"
        );
        f.lights = &lights;
    }
    assert_eq!(g.render_offscreen_rgba(&f, W, H).unwrap(), std_pixels);
    let changed = |img: &[u8]| {
        img.chunks_exact(4)
            .zip(std_pixels.chunks_exact(4))
            .filter(|(a, b)| a[0].abs_diff(b[0]) > 3 || a[2].abs_diff(b[2]) > 3)
            .count()
    };
    f.scars = &[];
    assert!(
        changed(&g.render_offscreen_rgba(&f, W, H).unwrap()) > 20,
        "local scar"
    );
    f.scars = &scars;
    f.spotlights = &[];
    assert!(
        changed(&g.render_offscreen_rgba(&f, W, H).unwrap()) > 100,
        "light volume"
    );
    f.spotlights = &spots;
    f.shields = &[];
    assert!(
        changed(&g.render_offscreen_rgba(&f, W, H).unwrap()) > 100,
        "shield shell"
    );
    f.shields = &shields;
    f.ui_overlays = &[];
    assert!(
        changed(&g.render_offscreen_rgba(&f, W, H).unwrap()) > 100,
        "UI composition"
    );
    f.ui_overlays = &ui;
    g.update_texture(crt, RgbaImage::from_pixel(64, 32, Rgba([196, 45, 67, 255])))
        .unwrap();
    f.optics.mode = OpticsMode::ThermalIronbow;
    let updated = g.render_offscreen_rgba(&f, W, H).unwrap();
    let p = cockpit_camera.proj * displays[0].transform.w_axis;
    let xy = p.truncate() / p.w;
    assert_eq!(
        pixel(
            &updated,
            ((xy.x * 0.5 + 0.5) * W as f32) as u32,
            ((0.5 - xy.y * 0.5) * H as f32) as u32
        ),
        [196, 45, 67, 255]
    );
    println!("warm composed readback: {:?}", g.telemetry());
}
