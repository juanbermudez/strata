#![cfg(feature = "native")]

use glam::{Vec2, Vec3};
use strata_render::geometry::{MeshBuilder, Vertex44B};
use strata_render::{
    CameraDesc, CanopyLighting, FramePacket, GroundFieldDesc, LightingParams, MaterialDesc,
    PoseInstance80B, WgpuRenderer,
};

const SIZE: u32 = 64;
const RGBA_LEN: usize = (SIZE * SIZE * 4) as usize;
const LEGACY: CanopyLighting = CanopyLighting {
    saturation: 1.0,
    energy: 1.0,
};
const CALIBRATED: CanopyLighting = CanopyLighting {
    saturation: 0.55,
    energy: 0.35,
};

fn pose_translation(pos: Vec3, mesh_id: f32) -> PoseInstance80B {
    PoseInstance80B {
        row0: [1.0, 0.0, 0.0, pos.x],
        row1: [0.0, 1.0, 0.0, pos.y],
        row2: [0.0, 0.0, 1.0, pos.z],
        meta0: [mesh_id, 0.0, 0.0, 0.0],
        meta1: [0.0; 4],
    }
}

fn render_canopy_scene<const N: usize>(
    gpu: &mut WgpuRenderer,
    settings: [CanopyLighting; N],
) -> [Vec<u8>; N] {
    let ground_tex = gpu
        .register_float_texture(16, 16, &[0.0, 0.25, 0.0, 1.0].repeat(16 * 16))
        .unwrap();
    let mat = gpu
        .register_material(MaterialDesc {
            color: [0.06, 0.06, 0.06, 1.0],
            roughness: 0.78,
            metallic: 0.0,
            ..Default::default()
        })
        .unwrap();

    let mut subject = MeshBuilder::default();
    subject.add_beveled_box(Vec3::splat(1.0), 0.04);
    subject.compute_face_weighted_normals();
    subject.compute_tangents();
    let subject = gpu.register_mesh(subject, mat).unwrap();

    let mut floor = MeshBuilder {
        vertices: vec![
            Vertex44B::new(Vec3::new(-8.0, 0.0, -8.0), Vec3::Y, Vec2::new(0.0, 0.0)),
            Vertex44B::new(Vec3::new(-8.0, 0.0, 8.0), Vec3::Y, Vec2::new(0.0, 1.0)),
            Vertex44B::new(Vec3::new(8.0, 0.0, 8.0), Vec3::Y, Vec2::new(1.0, 1.0)),
            Vertex44B::new(Vec3::new(8.0, 0.0, -8.0), Vec3::Y, Vec2::new(1.0, 0.0)),
        ],
        indices: vec![0, 1, 2, 0, 2, 3],
    };
    floor.compute_tangents();
    let floor = gpu.register_mesh(floor, mat).unwrap();
    let poses = [
        pose_translation(Vec3::new(0.0, 1.0, 0.0), 1.0),
        pose_translation(Vec3::ZERO, 2.0),
    ];
    let ranges = [(subject, 0, 1), (floor, 1, 1)];
    let camera = CameraDesc::perspective(
        Vec3::new(2.8, 2.2, 3.6),
        Vec3::new(0.0, 0.9, 0.0),
        0.68,
        1.0,
        0.1,
        80.0,
    );
    let mut frame = FramePacket::scene(camera);
    frame.poses = &poses;
    frame.mesh_ranges = &ranges;
    frame.ground_field = Some(GroundFieldDesc {
        texture: ground_tex,
        origin: [-8.0, -8.0],
        size: [16.0, 16.0],
        mean_albedo: [0.08, 0.08, 0.08],
        occluder_height: 8.0,
        occluder_scatter: [0.18, 0.62, 0.16],
        eye_ground_height: 0.0,
    });
    settings.map(|canopy| {
        frame.lighting = LightingParams {
            direction: Vec3::new(-0.35, 0.85, 0.38).normalize(),
            sun: Vec3::new(3.0, 2.8, 2.4),
            shadow_extent: 24.0,
            canopy,
        };
        let rgba = gpu.render_offscreen_rgba(&frame, SIZE, SIZE).unwrap();
        assert_eq!(rgba.len(), RGBA_LEN);
        rgba
    })
}

fn linear_srgb(channel: u8) -> f64 {
    let srgb = f64::from(channel) / 255.0;
    if srgb <= 0.04045 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}

fn median_green_excess(rgba: &[u8]) -> f64 {
    const DARK_SUBJECT_INTERIOR: std::ops::Range<usize> = 24..40;
    let mut values = Vec::new();
    for y in DARK_SUBJECT_INTERIOR {
        for x in DARK_SUBJECT_INTERIOR {
            let index = (y * SIZE as usize + x) * 4;
            let r = linear_srgb(rgba[index]);
            let g = linear_srgb(rgba[index + 1]);
            let b = linear_srgb(rgba[index + 2]);
            let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            values.push((g - 0.5 * (r + b)) / luminance.max(0.01));
        }
    }
    values.sort_unstable_by(f64::total_cmp);
    let middle = values.len() / 2;
    0.5 * (values[middle - 1] + values[middle])
}

#[cfg(target_os = "macos")]
#[test]
fn legacy_canopy_byte_identical_metal() {
    let mut gpu = WgpuRenderer::open().unwrap();
    assert_eq!(gpu.adapter.backend, wgpu::Backend::Metal);
    let [rgba] = render_canopy_scene(&mut gpu, [LEGACY]);
    let fixture = include_str!("fixtures/canopy_legacy_64.rgba8.hex").trim_end();
    assert_eq!(fixture.len(), RGBA_LEN * 2);
    let differing_bytes = rgba
        .into_iter()
        .enumerate()
        .filter(|&(index, actual)| {
            let start = index * 2;
            let expected = u8::from_str_radix(&fixture[start..start + 2], 16).unwrap();
            actual != expected
        })
        .count();
    println!("legacy_canopy_differing_bytes={differing_bytes}/{RGBA_LEN}");
    assert_eq!(differing_bytes, 0);
}

#[test]
fn canopy_term_reduces_green_excess() {
    let mut gpu = WgpuRenderer::open().unwrap();
    let [legacy, calibrated] = render_canopy_scene(&mut gpu, [LEGACY, CALIBRATED]);
    let legacy = median_green_excess(&legacy);
    let calibrated = median_green_excess(&calibrated);
    let canopy_green_excess_delta = legacy - calibrated;
    println!(
        "legacy_median_g={legacy:.12} calibrated_median_g={calibrated:.12} \
         canopy_green_excess_delta={canopy_green_excess_delta:.12}"
    );
    assert!(calibrated < legacy, "expected lower median green excess");
}
