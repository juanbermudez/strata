//! A daylight test range for effects: open ground, a wall and crates to collide with, and a
//! person-sized post for scale. Reads the way a level does, unlike the dark display stage.
use crate::stage::{transform, Objects};
use glam::{EulerRot, Mat4, Quat, Vec2, Vec3};
use image::RgbaImage;
use std::path::{Path, PathBuf};
use strata_render::{
    env_preset::EnvironmentPreset,
    geometry::{bake_normal_mrao_from_albedo, MeshBuilder, TerrainMeshBuilder},
    vfx::VfxSurface,
    *,
};

pub const LIGHTS: &[(&str, &str)] = &[
    (
        "day",
        r#"{"sun_direction": [-0.45, 0.62, 0.64], "sun_color": [5.4, 4.9, 4.0], "horizon": [0.30, 0.38, 0.46], "zenith": [0.07, 0.15, 0.31], "ridge_strength": 0, "ambient_scale": 1.6, "exposure": 1.1, "tonemap": "agx_punchy", "bloom": 0.12, "wind": {"direction": [0.86, 0.5], "speed": 2.2, "gust": 0.4}, "media": {"haze_extinction": [0.0004, 0.0005, 0.0006], "mist_extinction": 0.002, "mist_falloff_height": 6}}"#,
    ),
    (
        "overcast",
        r#"{"sun_direction": [-0.3, 0.9, 0.3], "sun_color": [0.7, 0.72, 0.75], "horizon": [0.42, 0.46, 0.50], "zenith": [0.34, 0.38, 0.43], "ridge_strength": 0, "ambient_scale": 1.8, "exposure": 1.15, "tonemap": "agx_punchy", "bloom": 0.12, "wind": {"direction": [0.86, 0.5], "speed": 3, "gust": 0.5}, "media": {"haze_extinction": [0.002, 0.0021, 0.0022], "mist_extinction": 0.006, "mist_falloff_height": 8}}"#,
    ),
    (
        "dusk",
        r#"{"sun_direction": [0.25, 0.16, -0.95], "sun_color": [5.2, 2.6, 1.1], "horizon": [0.34, 0.17, 0.12], "zenith": [0.05, 0.06, 0.13], "ridge_strength": 0, "ambient_scale": 1.4, "exposure": 1.3, "tonemap": "agx_punchy", "bloom": 0.16, "wind": {"direction": [0.86, 0.5], "speed": 1.5, "gust": 0.3}, "media": {"haze_extinction": [0.002, 0.002, 0.002], "mist_extinction": 0.01, "mist_falloff_height": 5}}"#,
    ),
    (
        "night",
        r#"{"sun_direction": [-0.4, 0.7, -0.6], "sun_color": [0.10, 0.13, 0.2], "horizon": [0.012, 0.018, 0.028], "zenith": [0.003, 0.006, 0.013], "ridge_strength": 0, "ambient_scale": 1.2, "exposure": 1.6, "tonemap": "agx_punchy", "bloom": 0.22, "wind": {"direction": [0.86, 0.5], "speed": 2, "gust": 0.4}, "media": {"haze_extinction": [0.002, 0.002, 0.002], "mist_extinction": 0.01, "mist_falloff_height": 5}}"#,
    ),
];

pub struct Range {
    pub gpu: WgpuRenderer,
    objects: Objects,
    preset: EnvironmentPreset,
}

/// A folder holding `explo*_{rlt,bbf,fire}.png` and `smoke*_{rlt,bbf}.png` sheets.
fn load_sheets(gpu: &mut WgpuRenderer, dir: &Path) -> Result<(), String> {
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    names.sort();
    let mut sheet = |start: &str, end: &str| -> Result<TextureHandle, String> {
        let path = names
            .iter()
            .find(|p| {
                let n = p.file_name().unwrap_or_default().to_string_lossy();
                n.starts_with(start) && n.ends_with(end)
            })
            .ok_or_else(|| format!("{}: no {start}*{end} sheet", dir.display()))?;
        let img = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        gpu.register_texture(img.to_rgba8(), false)
    };
    let set = PyroFlipbookSet {
        explo_rlt: sheet("explo", "_rlt.png")?,
        explo_bbf: sheet("explo", "_bbf.png")?,
        explo_fire: sheet("explo", "_fire.png")?,
        smoke_rlt: sheet("smoke", "_rlt.png")?,
        smoke_bbf: sheet("smoke", "_bbf.png")?,
        grid_cols: 8,
        grid_rows: 8,
    };
    gpu.set_pyro_flipbooks(set)
}

fn speckle(base: Vec3, contrast: f32) -> RgbaImage {
    const N: u32 = 512;
    let hash = |x: u32, y: u32, k: u32| {
        (strata_core::Pcg32::step_hash(97 + u64::from(k), x, y, 0) & 0xffff) as f32 / 65535.
    };
    // Tiling value noise over five octaves.
    let noise = |x: u32, y: u32| {
        let mut sum = 0.;
        let mut amp = 0.5;
        for k in 0..5 {
            let cells = 16 << k;
            let u = Vec2::new(x as f32, y as f32) / N as f32 * cells as f32;
            let (i, t) = (u.floor(), u.fract());
            let s = t * t * (Vec2::splat(3.) - 2. * t);
            let at =
                |dx: u32, dy: u32| hash((i.x as u32 + dx) % cells, (i.y as u32 + dy) % cells, k);
            let row = |dy| at(0, dy) + (at(1, dy) - at(0, dy)) * s.x;
            sum += amp * (row(0) + (row(1) - row(0)) * s.y);
            amp *= 0.72;
        }
        sum
    };
    RgbaImage::from_fn(N, N, |x, y| {
        let v = 1. + contrast * (noise(x, y) - 0.55) * 2.;
        let c = (base * v).clamp(Vec3::ZERO, Vec3::ONE).powf(1. / 2.2) * 255.;
        image::Rgba([c.x as u8, c.y as u8, c.z as u8, 255])
    })
}

impl Range {
    pub fn open(light: &str, surface: VfxSurface, sheets: Option<&Path>) -> Result<Self, String> {
        let (_, env) = LIGHTS.iter().find(|l| l.0 == light).ok_or_else(|| {
            let names: Vec<_> = LIGHTS.iter().map(|l| l.0).collect();
            format!("no light \"{light}\". Use one of {}.", names.join(", "))
        })?;
        let preset = EnvironmentPreset::from_json(env)?;
        let mut gpu = WgpuRenderer::open()?;
        if let Some(dir) = sheets {
            load_sheets(&mut gpu, dir)?;
        }
        let mut material = |color: Vec3, contrast, roughness, tile| -> Result<_, String> {
            let img = speckle(color, contrast);
            let (normal, packed) = bake_normal_mrao_from_albedo(&img, 0.5, 0.3);
            let albedo = gpu.register_texture(img, true)?;
            let normal = gpu.register_texture(normal, false)?;
            let packed = gpu.register_texture(packed, false)?;
            gpu.register_material(MaterialDesc {
                color: [1.; 4],
                roughness,
                albedo: Some(albedo),
                normal: Some(normal),
                metal_rough: Some(packed),
                map_layout: PbrMapLayout::BakedMrao,
                triplanar_scale: tile,
                ..Default::default()
            })
        };
        let wet = surface.wetness.clamp(0., 1.);
        let ground = material(
            surface.color * (1. - 0.45 * wet),
            0.55,
            0.95 - 0.6 * wet,
            0.4,
        )?;
        let concrete = material(Vec3::new(0.33, 0.32, 0.30), 0.3, 0.85, 0.7)?;
        let crate_wood = material(Vec3::new(0.24, 0.17, 0.10), 0.5, 0.8, 0.9)?;
        let post = material(Vec3::new(0.55, 0.12, 0.05), 0.1, 0.6, 1.)?;
        // Gentle bumps, flat where the effect lands.
        const CELLS: usize = 96;
        let half = 60.;
        let heights: Vec<f32> = (0..=CELLS)
            .flat_map(|z| (0..=CELLS).map(move |x| (x, z)))
            .map(|(x, z)| {
                let p = Vec2::new(x as f32, z as f32) / CELLS as f32 * half * 2. - half;
                let away = ((p.length() - 9.) / 14.).clamp(0., 1.);
                away * (0.5 * (p.x * 0.21).sin() * (p.y * 0.17).cos() + 0.02 * p.length())
            })
            .collect();
        let land = TerrainMeshBuilder::build(
            [CELLS + 1, CELLS + 1],
            Vec2::splat(-half),
            Vec2::splat(half * 2. / CELLS as f32),
            &heights,
            &[],
        )?;
        let ground = gpu.register_mesh(land, ground)?;
        let mut cube = MeshBuilder::default();
        cube.add_beveled_box(Vec3::ONE, 0.03);
        let mut objects = Objects::default();
        objects.add(ground, Mat4::IDENTITY);
        let concrete = gpu.register_mesh(cube.clone(), concrete)?;
        let wood = gpu.register_mesh(cube.clone(), crate_wood)?;
        let post = gpu.register_mesh(cube, post)?;
        objects.block(concrete, Vec3::new(-1.5, 1.4, -5.), Vec3::new(4., 1.4, 0.2));
        objects.block(
            concrete,
            Vec3::new(5.4, 0.55, -3.2),
            Vec3::new(1.3, 0.55, 0.3),
        );
        for (x, z, size, turn) in [
            (-3.4, -1.6, 0.55, 0.4),
            (-4.3, -0.4, 0.4, 1.1),
            (3.2, 0.9, 0.35, 0.2),
        ] {
            let q = Quat::from_euler(EulerRot::YXZ, turn, 0., 0.);
            objects.add(wood, transform(Vec3::new(x, size, z), Vec3::splat(size), q));
        }
        objects.block(post, Vec3::new(2.4, 0.9, -1.8), Vec3::new(0.16, 0.9, 0.12));
        for i in 0..14 {
            let a = i as f32 * 2.399;
            let r = 36. + 1.6 * i as f32;
            let h = 1.5 + (i * 7 % 5) as f32;
            objects.block(
                concrete,
                Vec3::new(a.cos() * r, h, a.sin() * r),
                Vec3::new(2.5 + (i % 3) as f32, h, 2.),
            );
        }
        objects.batch();
        Ok(Self {
            gpu,
            objects,
            preset,
        })
    }

    pub fn frame(&self, camera: CameraDesc, time: f32) -> FramePacket<'_> {
        let mut frame = FramePacket::scene(camera);
        self.preset.apply_to_frame(&mut frame);
        frame.poses = &self.objects.poses;
        frame.mesh_ranges = &self.objects.ranges;
        frame.sky.time = time;
        frame
    }
}
