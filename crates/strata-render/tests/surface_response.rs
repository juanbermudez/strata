//! Surface response (mode 1) materials: registration contract and Metal pixel acceptance.
use glam::{Mat4, Vec2, Vec3};
use image::{Rgba, RgbaImage};
use strata_render::{geometry::*, *};

const W: u32 = 160;
const H: u32 = 120;

fn open() -> WgpuRenderer {
    let gpu = WgpuRenderer::open().expect("renderer must open for the pixel proof");
    #[cfg(target_os = "macos")]
    assert_eq!(
        gpu.adapter.backend,
        wgpu::Backend::Metal,
        "{:?}",
        gpu.adapter
    );
    gpu
}

fn pose(m: Mat4, meta0: [f32; 4], meta1: [f32; 4]) -> PoseInstance80B {
    let r = m.transpose();
    PoseInstance80B {
        row0: r.x_axis.into(),
        row1: r.y_axis.into(),
        row2: r.z_axis.into(),
        meta0,
        meta1,
    }
}

/// Plane in XY facing +Z with u along +x.
fn plane(x0: f32, x1: f32, u0: f32, u1: f32, accent: u8) -> MeshBuilder {
    let v = |x: f32, y: f32, u: f32, w: f32| {
        let mut v = Vertex44B::new(Vec3::new(x, y, 0.), Vec3::Z, Vec2::new(u, w));
        v.surface[1] = accent;
        v
    };
    MeshBuilder {
        vertices: vec![
            v(x0, -1., u0, 1.),
            v(x1, -1., u1, 1.),
            v(x1, 1., u1, 0.),
            v(x0, 1., u0, 0.),
        ],
        indices: vec![0, 1, 2, 0, 2, 3],
    }
}

fn camera() -> CameraDesc {
    CameraDesc::perspective(Vec3::Z * 3., Vec3::ZERO, 0.8, W as f32 / H as f32, 0.1, 20.)
}

fn render(gpu: &mut WgpuRenderer, f: &FramePacket) -> Vec<u8> {
    gpu.validated(|g| g.render_offscreen_rgba(f, W, H)).unwrap()
}

/// Largest per-channel difference inside a pixel rectangle.
fn max_diff(a: &[u8], b: &[u8], x: std::ops::Range<u32>, y: std::ops::Range<u32>) -> u8 {
    let mut worst = 0;
    for yy in y {
        for xx in x.clone() {
            let i = ((yy * W + xx) * 4) as usize;
            for c in 0..4 {
                worst = worst.max(a[i + c].abs_diff(b[i + c]));
            }
        }
    }
    worst
}

fn mean(p: &[u8], x: std::ops::Range<u32>, y: std::ops::Range<u32>) -> [f64; 3] {
    let mut s = [0.; 3];
    let mut n = 0.;
    for yy in y {
        for xx in x.clone() {
            let i = ((yy * W + xx) * 4) as usize;
            for c in 0..3 {
                s[c] += f64::from(p[i + c]);
            }
            n += 1.;
        }
    }
    s.map(|v| v / n)
}

const CENTER_X: std::ops::Range<u32> = 60..100;
const CENTER_Y: std::ops::Range<u32> = 40..80;
const LEFT_X: std::ops::Range<u32> = 34..62;
const RIGHT_X: std::ops::Range<u32> = 98..126;

fn handle_index(h: impl std::fmt::Debug) -> usize {
    let s = format!("{h:?}");
    s.trim_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .unwrap()
}

fn substrate() -> SurfaceResponseDesc {
    SurfaceResponseDesc {
        substrate_rgb: [0.08, 0.30, 0.55],
        substrate_roughness: 0.32,
        substrate_metallic: 0.85,
        damage_scale: 1.,
        wear_scale: 1.,
        thermal_gain: 0.,
        flash_rgb: [0.; 3],
    }
}

fn intact() -> MaterialDesc {
    MaterialDesc {
        color: [0.62, 0.18, 0.12, 1.],
        roughness: 0.55,
        metallic: 0.1,
        ..Default::default()
    }
}

fn pbr_mix(t: f32) -> MaterialDesc {
    let s = substrate();
    let i = intact();
    let lerp = |a: f32, b: f32| a + (b - a) * t;
    MaterialDesc {
        color: [
            lerp(i.color[0], s.substrate_rgb[0]),
            lerp(i.color[1], s.substrate_rgb[1]),
            lerp(i.color[2], s.substrate_rgb[2]),
            1.,
        ],
        roughness: lerp(i.roughness, s.substrate_roughness),
        metallic: lerp(i.metallic, s.substrate_metallic),
        ..i
    }
}

fn solid_mask(gpu: &mut WgpuRenderer, rgba: [u8; 4]) -> TextureHandle {
    gpu.register_response_texture(RgbaImage::from_pixel(8, 8, Rgba(rgba)), true)
        .unwrap()
}

/// Left half zero coverage, right half full coverage; black RGB.
fn split_mask(gpu: &mut WgpuRenderer) -> TextureHandle {
    let img = RgbaImage::from_fn(64, 64, |x, _| Rgba([0, 0, 0, if x < 32 { 0 } else { 255 }]));
    gpu.register_response_texture(img, false).unwrap()
}

fn scene<'a>(poses: &'a [PoseInstance80B], ranges: &'a [MeshRange]) -> FramePacket<'a> {
    let mut f = FramePacket::scene(camera());
    f.poses = poses;
    f.mesh_ranges = ranges;
    f.optics.bloom = 0.;
    f.optics.anamorphic = 0.;
    f.optics.aberration = 0.;
    f
}

#[test]
fn registration_validates_before_insertion_and_keeps_purpose() {
    let mut gpu = open();
    let mask = solid_mask(&mut gpu, [255; 4]);
    let ordinary = gpu
        .register_texture(RgbaImage::from_pixel(4, 4, Rgba([255; 4])), true)
        .unwrap();
    let first = gpu.register_material(intact()).unwrap();
    let with = |emissive| MaterialDesc {
        emissive,
        ..intact()
    };
    let bad_scalar = SurfaceResponseDesc {
        substrate_roughness: 0.01,
        ..substrate()
    };
    let nan = SurfaceResponseDesc {
        thermal_gain: f32::NAN,
        ..substrate()
    };
    let failures = [
        gpu.register_material_with_response(with(None), substrate()),
        gpu.register_material_with_response(with(Some(ordinary)), substrate()),
        gpu.register_material_with_response(with(Some(mask)), bad_scalar),
        gpu.register_material_with_response(with(Some(mask)), nan),
        gpu.register_material_with_response(
            MaterialDesc {
                surface_kind: SurfaceKind::Water,
                ..with(Some(mask))
            },
            substrate(),
        ),
    ];
    for f in &failures {
        assert!(f.is_err(), "{f:?}");
    }
    // An unknown handle: register a texture in a second renderer to get a larger index.
    let mut other = open();
    for _ in 0..8 {
        other
            .register_texture(RgbaImage::from_pixel(1, 1, Rgba([0; 4])), false)
            .unwrap();
    }
    let unknown = other
        .register_response_texture(RgbaImage::from_pixel(1, 1, Rgba([0; 4])), false)
        .unwrap();
    assert!(gpu
        .register_material_with_response(with(Some(unknown)), substrate())
        .is_err());
    // No partial registration: numbering continues from the last success.
    let next = gpu
        .register_material_with_response(with(Some(mask)), substrate())
        .unwrap();
    assert_eq!(handle_index(next), handle_index(first) + 1);
    assert!(gpu.register_material(intact()).is_ok());

    // Response textures are immutable through every update API, including 1x1.
    let tiny = gpu
        .register_response_texture(RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 255])), false)
        .unwrap();
    for t in [mask, tiny] {
        assert!(gpu
            .update_texture(t, RgbaImage::from_pixel(8, 8, Rgba([1; 4])))
            .is_err());
        assert!(gpu
            .update_texture(t, RgbaImage::from_pixel(1, 1, Rgba([1; 4])))
            .is_err());
        assert!(gpu.update_rgba_texture(t, 1, 1, &[0, 0, 0, 255]).is_err());
        assert!(gpu.update_float_texture(t, 1, 1, &[0.; 4]).is_err());
    }
    // Ordinary textures keep their update behavior.
    assert!(gpu
        .update_texture(ordinary, RgbaImage::from_pixel(4, 4, Rgba([9; 4])))
        .is_ok());
    // Invalid dimensions are rejected before allocation.
    assert!(gpu
        .register_response_texture(RgbaImage::new(0, 4), true)
        .is_err());
}

#[test]
fn endpoints_match_separately_authored_legacy_materials() {
    let mut gpu = open();
    let full = solid_mask(&mut gpu, [255; 4]);
    let none = solid_mask(&mut gpu, [0, 0, 0, 0]);
    let mesh_for = |gpu: &mut WgpuRenderer, m| {
        let mat = m;
        gpu.register_mesh(plane(-1.2, 1.2, 0., 1., 0), mat).unwrap()
    };
    let resp_full = gpu
        .validated(|g| {
            g.register_material_with_response(
                MaterialDesc {
                    emissive: Some(full),
                    ..intact()
                },
                substrate(),
            )
        })
        .unwrap();
    let resp_none = gpu
        .register_material_with_response(
            MaterialDesc {
                emissive: Some(none),
                ..intact()
            },
            substrate(),
        )
        .unwrap();
    let legacy_intact = gpu.register_material(intact()).unwrap();
    let legacy_sub = gpu.register_material(pbr_mix(1.)).unwrap();
    let legacy_mid = gpu.register_material(pbr_mix(0.75)).unwrap();
    let meshes = [resp_full, resp_none, legacy_intact, legacy_sub, legacy_mid]
        .map(|m| mesh_for(&mut gpu, m));
    let shot = |gpu: &mut WgpuRenderer, mesh, damage: f32, wear: f32| {
        let poses = [pose(
            Mat4::IDENTITY,
            [0., damage, 0., 0.],
            [wear, 0., 0., 0.],
        )];
        let ranges = [(mesh, 0, 1)];
        render(gpu, &scene(&poses, &ranges))
    };
    let intact_ref = shot(&mut gpu, meshes[2], 0., 0.);
    let sub_ref = shot(&mut gpu, meshes[3], 0., 0.);
    let mid_ref = shot(&mut gpu, meshes[4], 0., 0.);
    assert!(
        max_diff(&intact_ref, &sub_ref, CENTER_X, CENTER_Y) > 20,
        "references distinct"
    );
    let cases = [
        ("A=1 (0,0)", meshes[0], 0., 0., &intact_ref),
        ("A=1 (1,0)", meshes[0], 1., 0., &sub_ref),
        ("A=1 (0,1)", meshes[0], 0., 1., &sub_ref),
        ("A=1 (0.5,0.5)", meshes[0], 0.5, 0.5, &mid_ref),
        ("A=0 (1,1)", meshes[1], 1., 1., &intact_ref),
    ];
    for (label, mesh, damage, wear, expected) in cases {
        let got = shot(&mut gpu, mesh, damage, wear);
        let diff = max_diff(&got, expected, CENTER_X, CENTER_Y);
        assert!(
            diff <= 2,
            "{label}: {diff} codes (adapter {:?})",
            gpu.adapter.name
        );
    }
}

#[test]
fn mirrored_cutouts_keep_silhouette_prepass_and_shadow() {
    let mut gpu = open();
    let full = solid_mask(&mut gpu, [255; 4]);
    // Vertical stripes of zero/full albedo alpha.
    let stripes = gpu
        .register_texture(
            RgbaImage::from_fn(32, 32, |x, _| {
                Rgba([255, 255, 255, if (x / 4) % 2 == 0 { 255 } else { 0 }])
            }),
            true,
        )
        .unwrap();
    let cut = |desc: MaterialDesc| MaterialDesc {
        albedo: Some(stripes),
        alpha_cutoff: 0.5,
        ..desc
    };
    let resp = gpu
        .register_material_with_response(
            cut(MaterialDesc {
                emissive: Some(full),
                ..intact()
            }),
            substrate(),
        )
        .unwrap();
    let legacy = gpu.register_material(cut(pbr_mix(1.))).unwrap();
    let wall_mat = gpu.register_material(MaterialDesc::default()).unwrap();
    let wall = gpu
        .register_mesh(plane(-3., 3., 0., 1., 0), wall_mat)
        .unwrap();
    let a = gpu.register_mesh(plane(-1., 1., 0., 1., 0), resp).unwrap();
    let b = gpu
        .register_mesh(plane(-1., 1., 0., 1., 0), legacy)
        .unwrap();
    let mirror = Mat4::from_scale(Vec3::new(-0.8, 0.8, 0.8));
    let shot = |gpu: &mut WgpuRenderer, mesh| {
        let poses = [
            pose(mirror, [0., 1., 0., 0.], [0.; 4]),
            pose(
                Mat4::from_translation(Vec3::new(0., 0., -0.6)) * Mat4::from_scale(Vec3::splat(2.)),
                [0.; 4],
                [0.; 4],
            ),
        ];
        let ranges = [(mesh, 0, 1), (wall, 1, 1)];
        render(gpu, &scene(&poses, &ranges))
    };
    let got = shot(&mut gpu, a);
    let expected = shot(&mut gpu, b);
    let diff = max_diff(&got, &expected, 0..W, 0..H);
    assert!(diff <= 2, "mirrored cutout differs by {diff} codes");
}

#[test]
fn composition_with_natural_cover_scars_flash_and_mode_zero_invariance() {
    let mut gpu = open();
    let full = solid_mask(&mut gpu, [255; 4]);
    let cover = |d: MaterialDesc| MaterialDesc {
        top_cover: [0.9, 0.9, 0.85, 1.],
        ..d
    };
    let resp = gpu
        .register_material_with_response(
            cover(MaterialDesc {
                emissive: Some(full),
                ..intact()
            }),
            substrate(),
        )
        .unwrap();
    // Mode 0 diagnostics return before natural inputs, so the tinted reference is authored:
    // with no ground field, cover on an up-facing plane blends by 0.55 * top_cover.a.
    let tint = |a: f32, b: f32| a + (b - a) * 0.55;
    let i = intact();
    let legacy_cover = gpu
        .register_material(MaterialDesc {
            color: [
                tint(i.color[0], 0.9),
                tint(i.color[1], 0.9),
                tint(i.color[2], 0.85),
                1.,
            ],
            ..i
        })
        .unwrap();
    let legacy_sub = gpu.register_material(pbr_mix(1.)).unwrap();
    // Horizontal plane facing +Y so top cover applies.
    let flat = Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    let cam = CameraDesc::perspective(
        Vec3::new(0., 3., 1.2),
        Vec3::ZERO,
        0.8,
        W as f32 / H as f32,
        0.1,
        20.,
    );
    let meshes = [resp, legacy_cover, legacy_sub]
        .map(|m| gpu.register_mesh(plane(-1.2, 1.2, 0., 1., 0), m).unwrap());
    let scars = [BoneScar3D {
        owner: 0,
        part: 0,
        heat: 0.,
        age: 3.,
        local_position_radius: [0., 0., 0., 0.35],
        local_normal: [0., 0., 1., 0.],
    }];
    let shot = |gpu: &mut WgpuRenderer, mesh, damage: f32, debug: bool, scarred: bool| {
        let poses = [pose(flat, [0., damage, 0., 0.], [0.; 4])];
        let ranges = [(mesh, 0, 1)];
        let mut f = scene(&poses, &ranges);
        f.camera_desc = Some(cam);
        f.debug_albedo = debug;
        if scarred {
            f.scars = &scars;
        }
        render(gpu, &f)
    };
    // Calibration bins: tinted intact, exposed substrate (cover applied before the blend is
    // fully replaced), and a scar drawn over the exposed substrate.
    for (label, got, want) in [
        (
            "intact",
            shot(&mut gpu, meshes[0], 0., true, false),
            shot(&mut gpu, meshes[1], 0., true, false),
        ),
        (
            "exposed",
            shot(&mut gpu, meshes[0], 1., true, false),
            shot(&mut gpu, meshes[2], 0., true, false),
        ),
        (
            "scar",
            shot(&mut gpu, meshes[0], 1., true, true),
            shot(&mut gpu, meshes[2], 0., true, true),
        ),
    ] {
        let diff = max_diff(&got, &want, 0..W, 0..H);
        assert!(diff <= 2, "{label} debug-albedo bin differs by {diff}");
    }
    // Lit output: the scar stays visible on the substrate.
    let lit_scar = shot(&mut gpu, meshes[0], 1., false, true);
    let lit_clean = shot(&mut gpu, meshes[0], 1., false, false);
    assert!(max_diff(&lit_scar, &lit_clean, 74..86, 54..66) > 30);

    // Flash: only the masked half changes at fixed heat.
    let split = split_mask(&mut gpu);
    let flash_mat = gpu
        .register_material_with_response(
            MaterialDesc {
                emissive: Some(split),
                ..intact()
            },
            SurfaceResponseDesc {
                flash_rgb: [6., 3., 1.],
                ..substrate()
            },
        )
        .unwrap();
    let flash_mesh = gpu
        .register_mesh(plane(-1.2, 1.2, 0., 1., 0), flash_mat)
        .unwrap();
    let flash = |gpu: &mut WgpuRenderer, hit: f32| {
        let poses = [pose(Mat4::IDENTITY, [0., 0., 0.4, hit], [0.; 4])];
        let ranges = [(flash_mesh, 0, 1)];
        render(gpu, &scene(&poses, &ranges))
    };
    let (dark, lit) = (flash(&mut gpu, 0.), flash(&mut gpu, 1.));
    assert!(
        max_diff(&dark, &lit, LEFT_X, CENTER_Y) <= 1,
        "unmasked half changed"
    );
    assert!(
        max_diff(&dark, &lit, RIGHT_X, CENTER_Y) > 40,
        "masked half did not flash"
    );

    // Mode 0: damage, wear and flash lanes have no effect, with accent and scar controls live.
    let accent_mat = gpu
        .register_material(MaterialDesc {
            emission: Vec3::new(0.6, 0.3, 0.1),
            ..intact()
        })
        .unwrap();
    let accent_mesh = gpu
        .register_mesh(plane(-1.2, 1.2, 0., 1., 255), accent_mat)
        .unwrap();
    let legacy = |gpu: &mut WgpuRenderer, m0: [f32; 4], m1: [f32; 4], scarred: bool| {
        let poses = [pose(Mat4::IDENTITY, m0, m1)];
        let ranges = [(accent_mesh, 0, 1)];
        let mut f = scene(&poses, &ranges);
        if scarred {
            f.scars = &scars;
        }
        render(gpu, &f)
    };
    let base = legacy(&mut gpu, [0., 0., 0.3, 0.], [0., 0., 0., 0.5], true);
    let changed = legacy(&mut gpu, [0., 1., 0.3, 1.], [1., 0., 0., 0.5], true);
    assert_eq!(base, changed, "mode 0 must ignore damage, wear and flash");
    assert_ne!(
        base,
        legacy(&mut gpu, [0., 0., 0.3, 0.], [0.; 4], true),
        "accent control"
    );
    assert_ne!(
        base,
        legacy(&mut gpu, [0., 0., 0.3, 0.], [0., 0., 0., 0.5], false),
        "scar control"
    );
}

#[test]
fn thermal_heat_separates_mask_excess_and_substrate_gain() {
    let mut gpu = open();
    let split = split_mask(&mut gpu);
    // Identical base and substrate PBR isolates heat from emissivity changes.
    let same = SurfaceResponseDesc {
        substrate_rgb: [0.4, 0.4, 0.4],
        substrate_roughness: 0.5,
        substrate_metallic: 0.2,
        ..substrate()
    };
    let base = MaterialDesc {
        color: [0.4, 0.4, 0.4, 1.],
        roughness: 0.5,
        metallic: 0.2,
        heat: 0.1,
        ..Default::default()
    };
    let resp = |gpu: &mut WgpuRenderer, gain: f32| {
        let m = gpu
            .register_material_with_response(
                MaterialDesc {
                    emissive: Some(split),
                    ..base
                },
                SurfaceResponseDesc {
                    thermal_gain: gain,
                    flash_rgb: [5., 5., 5.],
                    ..same
                },
            )
            .unwrap();
        gpu.register_mesh(plane(-1.2, 1.2, 0., 1., 0), m).unwrap()
    };
    let no_gain = resp(&mut gpu, 0.);
    let with_gain = resp(&mut gpu, 0.5);
    let legacy = gpu.register_material(base).unwrap();
    let left = gpu
        .register_mesh(plane(-1.2, 0., 0., 0.5, 0), legacy)
        .unwrap();
    let right = gpu
        .register_mesh(plane(0., 1.2, 0.5, 1., 0), legacy)
        .unwrap();
    // Fixed low/high patches keep the sensor range anchored.
    let patch_mat = |gpu: &mut WgpuRenderer, heat| {
        let m = gpu
            .register_material(MaterialDesc {
                heat,
                ..Default::default()
            })
            .unwrap();
        let mut b = MeshBuilder::default();
        b.add_beveled_box(Vec3::new(0.15, 0.15, 0.05), 0.01);
        gpu.register_mesh(b, m).unwrap()
    };
    let cold_patch = patch_mat(&mut gpu, 0.02);
    let hot_patch = patch_mat(&mut gpu, 0.95);
    let hot = 0.85;
    let patches = [
        pose(
            Mat4::from_translation(Vec3::new(-1.55, 0.9, 0.2)),
            [0.; 4],
            [0.; 4],
        ),
        pose(
            Mat4::from_translation(Vec3::new(1.55, 0.9, 0.2)),
            [0.; 4],
            [0.; 4],
        ),
    ];
    for mode in [OpticsMode::ThermalWhiteHot, OpticsMode::ThermalIronbow] {
        let shot = |gpu: &mut WgpuRenderer, ranges: &[MeshRange], poses: &[PoseInstance80B]| {
            let mut all = patches.to_vec();
            all.extend_from_slice(poses);
            let mut r = vec![(cold_patch, 0, 1), (hot_patch, 1, 1)];
            r.extend(ranges.iter().map(|&(m, s, n)| (m, s + 2, n)));
            let mut f = scene(&all, &r);
            f.optics.mode = mode;
            f.optics.nuc_wipe = 0.;
            render(gpu, &f)
        };
        let split_pose =
            |damage: f32, flash: f32| pose(Mat4::IDENTITY, [0., damage, hot, flash], [0.; 4]);
        let mode1 = shot(&mut gpu, &[(no_gain, 0, 1)], &[split_pose(0., 0.)]);
        // Reference: baseline-only left half, uniform expected heat on the right half.
        let reference = shot(
            &mut gpu,
            &[(left, 0, 1), (right, 1, 1)],
            &[
                pose(Mat4::IDENTITY, [0.; 4], [0.; 4]),
                pose(Mat4::IDENTITY, [0., 0., hot, 0.], [0.; 4]),
            ],
        );
        for (label, x) in [("mask 0", LEFT_X), ("mask 1", RIGHT_X)] {
            let d = max_diff(&mode1, &reference, x, CENTER_Y);
            assert!(d <= 2, "{mode:?} {label} differs from reference by {d}");
        }
        let (cold, warm) = (
            mean(&mode1, LEFT_X, CENTER_Y),
            mean(&mode1, RIGHT_X, CENTER_Y),
        );
        let distance = (0..3).map(|c| (warm[c] - cold[c]).abs()).fold(0., f64::max);
        assert!(distance >= 8., "{mode:?} hot/cold separation {distance:.1}");
        if mode == OpticsMode::ThermalWhiteHot {
            let luma = |c: [f64; 3]| (c[0] + c[1] + c[2]) / 3.;
            assert!(
                luma(warm) >= luma(cold) + 8.,
                "WHOT hot mean must exceed cold"
            );
        }
        // Flash never feeds heat; with zero gain, damage changes nothing.
        assert_eq!(
            mode1,
            shot(&mut gpu, &[(no_gain, 0, 1)], &[split_pose(0., 1.)])
        );
        assert_eq!(
            mode1,
            shot(&mut gpu, &[(no_gain, 0, 1)], &[split_pose(1., 0.)])
        );
        // Thermal gain adds heat only through exposed substrate.
        let gain_off = shot(&mut gpu, &[(with_gain, 0, 1)], &[split_pose(0., 0.)]);
        let gain_on = shot(&mut gpu, &[(with_gain, 0, 1)], &[split_pose(1., 0.)]);
        assert_eq!(gain_off, mode1, "gain without exposure is inert");
        let (before, after) = (
            mean(&gain_off, RIGHT_X, CENTER_Y),
            mean(&gain_on, RIGHT_X, CENTER_Y),
        );
        let shift = (0..3)
            .map(|c| (after[c] - before[c]).abs())
            .fold(0., f64::max);
        assert!(shift >= 4., "{mode:?} thermal gain shift {shift:.1}");
    }
}

#[test]
fn replacing_a_different_referenced_texture_keeps_the_response() {
    let mut gpu = open();
    let full = solid_mask(&mut gpu, [255; 4]);
    let albedo = gpu
        .upload_ui_rgba_texture(1, 1, &[255, 255, 255, 255])
        .unwrap();
    let mat = gpu
        .register_material_with_response(
            MaterialDesc {
                albedo: Some(albedo),
                emissive: Some(full),
                ..intact()
            },
            substrate(),
        )
        .unwrap();
    let mesh = gpu.register_mesh(plane(-1.2, 1.2, 0., 1., 0), mat).unwrap();
    let poses = [pose(Mat4::IDENTITY, [0., 1., 0., 0.], [0.; 4])];
    let ranges = [(mesh, 0, 1)];
    let before = render(&mut gpu, &scene(&poses, &ranges));
    // A resize rebuilds every material that captured the albedo view.
    gpu.update_rgba_texture(albedo, 2, 2, &[255; 16]).unwrap();
    let after = render(&mut gpu, &scene(&poses, &ranges));
    assert!(max_diff(&before, &after, CENTER_X, CENTER_Y) <= 1);
}
