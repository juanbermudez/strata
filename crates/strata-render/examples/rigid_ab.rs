//! Rigid-only offscreen benchmark and legacy canopy fixture dumper.

use glam::{Vec2, Vec3};
use strata_render::geometry::{MeshBuilder, Vertex44B};
use strata_render::{
    CameraDesc, CanopyLighting, FramePacket, GroundFieldDesc, LightingParams, MaterialDesc,
    PoseInstance80B, TerrainRenderData, WgpuRenderer,
};

fn parse_arg(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn pose_translation(pos: Vec3, mesh_id: f32) -> PoseInstance80B {
    PoseInstance80B {
        row0: [1.0, 0.0, 0.0, pos.x],
        row1: [0.0, 1.0, 0.0, pos.y],
        row2: [0.0, 0.0, 1.0, pos.z],
        meta0: [mesh_id, 0.0, 0.0, 0.0],
        meta1: [0.0; 4],
    }
}

fn make_box(half: Vec3) -> MeshBuilder {
    let mut b = MeshBuilder::default();
    b.add_beveled_box(half, 0.04);
    b.compute_face_weighted_normals();
    b.compute_tangents();
    b
}

fn make_plane(size: f32) -> MeshBuilder {
    let h = size * 0.5;
    let n = Vec3::Y;
    let vertices = vec![
        Vertex44B::new(Vec3::new(-h, 0.0, -h), n, Vec2::new(0.0, 0.0)),
        Vertex44B::new(Vec3::new(-h, 0.0, h), n, Vec2::new(0.0, 1.0)),
        Vertex44B::new(Vec3::new(h, 0.0, h), n, Vec2::new(1.0, 1.0)),
        Vertex44B::new(Vec3::new(h, 0.0, -h), n, Vec2::new(1.0, 0.0)),
    ];
    let indices = vec![0, 1, 2, 0, 2, 3];
    let mut b = MeshBuilder { vertices, indices };
    b.compute_tangents();
    b
}

fn canopy_ground_rgba() -> Vec<f32> {
    let mut data = Vec::with_capacity(16 * 16 * 4);
    for _ in 0..(16 * 16) {
        data.extend_from_slice(&[0.0, 0.25, 0.0, 1.0]);
    }
    data
}

fn build_rigid_control_scene(
    gpu: &mut WgpuRenderer,
) -> Result<
    (
        strata_render::MeshHandle,
        strata_render::MeshHandle,
        Vec<PoseInstance80B>,
    ),
    String,
> {
    let mat_body = gpu.register_material(MaterialDesc {
        color: [0.36, 0.38, 0.42, 1.0],
        roughness: 0.45,
        metallic: 0.15,
        ..Default::default()
    })?;
    let mat_ground = gpu.register_material(MaterialDesc {
        color: [0.24, 0.26, 0.22, 1.0],
        roughness: 0.85,
        metallic: 0.0,
        ..Default::default()
    })?;
    let box_mesh = gpu.register_mesh(make_box(Vec3::splat(0.8)), mat_body)?;
    let ground_mesh = gpu.register_mesh(make_plane(48.0), mat_ground)?;
    let mut poses = Vec::with_capacity(16);
    for row in 0..4 {
        for col in 0..4 {
            let x = (col as f32 - 1.5) * 3.0;
            let z = (row as f32 - 1.5) * 3.0;
            poses.push(pose_translation(
                Vec3::new(x, 0.8, z),
                (row * 4 + col) as f32,
            ));
        }
    }
    Ok((box_mesh, ground_mesh, poses))
}

fn dump_canopy_hex(gpu: &mut WgpuRenderer, path: &str) -> Result<(), String> {
    let ground_tex = gpu.register_float_texture(16, 16, &canopy_ground_rgba())?;
    let mat = gpu.register_material(MaterialDesc {
        color: [0.06, 0.06, 0.06, 1.0],
        roughness: 0.78,
        metallic: 0.0,
        ..Default::default()
    })?;
    let subject = gpu.register_mesh(make_box(Vec3::splat(1.0)), mat)?;
    let floor = gpu.register_mesh(make_plane(16.0), mat)?;
    let poses = [
        pose_translation(Vec3::new(0.0, 1.0, 0.0), 1.0),
        pose_translation(Vec3::ZERO, 2.0),
    ];
    let ranges = [(subject, 0, 1), (floor, 1, 1)];
    let cam = CameraDesc::perspective(
        Vec3::new(2.8, 2.2, 3.6),
        Vec3::new(0.0, 0.9, 0.0),
        0.68,
        1.0,
        0.1,
        80.0,
    );
    let mut frame = FramePacket::scene(cam);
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
    frame.lighting = LightingParams {
        direction: Vec3::new(-0.35, 0.85, 0.38).normalize(),
        sun: Vec3::new(3.0, 2.8, 2.4),
        shadow_extent: 24.0,
        canopy: CanopyLighting {
            saturation: 1.0,
            energy: 1.0,
        },
    };
    let pixels = gpu.render_offscreen_rgba(&frame, 64, 64)?;
    let mut hex = String::with_capacity(pixels.len() * 2 + 1);
    for b in pixels {
        hex.push_str(&format!("{b:02x}"));
    }
    hex.push('\n');
    std::fs::write(path, hex).map_err(|e| e.to_string())?;
    Ok(())
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let mut gpu = WgpuRenderer::open()?;
    if let Some(hex_path) = parse_arg(&args, "--dump-canopy-hex") {
        return dump_canopy_hex(&mut gpu, &hex_path);
    }
    let warmup: usize = parse_arg(&args, "--warmup")
        .as_deref()
        .unwrap_or("120")
        .parse()
        .map_err(|e| format!("bad --warmup: {e}"))?;
    let frames: usize = parse_arg(&args, "--frames")
        .as_deref()
        .unwrap_or("1000")
        .parse()
        .map_err(|e| format!("bad --frames: {e}"))?;
    let width: u32 = parse_arg(&args, "--width")
        .as_deref()
        .unwrap_or("1280")
        .parse()
        .map_err(|e| format!("bad --width: {e}"))?;
    let height: u32 = parse_arg(&args, "--height")
        .as_deref()
        .unwrap_or("720")
        .parse()
        .map_err(|e| format!("bad --height: {e}"))?;

    let (box_mesh, ground_mesh, poses) = build_rigid_control_scene(&mut gpu)?;
    let terrain = TerrainRenderData {
        dirty: None,
        mesh: ground_mesh,
        wetness: 0.0,
    };
    let ranges = [(box_mesh, 0, poses.len() as u32)];
    let cam = CameraDesc::perspective(
        Vec3::new(10.0, 7.5, 12.0),
        Vec3::new(0.0, 0.8, 0.0),
        0.72,
        width as f32 / height as f32,
        0.1,
        200.0,
    );
    let mut frame = FramePacket::scene(cam);
    frame.poses = &poses;
    frame.mesh_ranges = &ranges;
    frame.terrain = Some(&terrain);
    frame.optics.gtao_strength = 0.35;
    let rgba = gpu.render_offscreen_rgba(&frame, width, height)?;
    let expected_len = (width as usize) * (height as usize) * 4;
    if rgba.len() != expected_len {
        return Err(format!(
            "rigid_ab expected {expected_len} RGBA8 bytes, got {}",
            rgba.len()
        ));
    }
    if !rgba
        .chunks_exact(4)
        .any(|p| p[0] != 0 || p[1] != 0 || p[2] != 0)
    {
        return Err("rigid_ab rendered an all-black frame".into());
    }
    let mut digest: u64 = 0xcbf29ce484222325;
    for byte in rgba {
        digest ^= u64::from(byte);
        digest = digest.wrapping_mul(0x100000001b3);
    }
    let (mut samples, source, telemetry) =
        gpu.benchmark_frame_gpu_ms(&frame, width, height, warmup, frames)?;
    if telemetry.deform_dispatches != 0 {
        return Err(format!(
            "rigid_ab expected 0 deform dispatches, got {}",
            telemetry.deform_dispatches
        ));
    }
    if samples.is_empty() {
        return Err("rigid_ab collected 0 measured samples".into());
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let p50 = samples[samples.len() / 2];
    let p95 = samples[((samples.len() - 1) * 95) / 100];
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    println!(
        "{{\"warmup_frames\":{warmup},\"measured_frames\":{frames},\"width\":{width},\"height\":{height},\"deform_dispatches\":{},\"timer_source\":\"{source}\",\"rgba8_fnv1a64\":\"{digest:016x}\",\"gpu_frame_ms_p50\":{p50:.6},\"gpu_frame_ms_p95\":{p95:.6},\"gpu_frame_ms_mean\":{mean:.6}}}",
        telemetry.deform_dispatches
    );
    Ok(())
}
