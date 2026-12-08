//! The two workbenches share physical scale, camera aspect, materials and light rig.
use glam::{Mat4, Quat, Vec2, Vec3};
use image::{imageops, RgbaImage};
use strata_render::{
    env_preset::EnvironmentPreset,
    geometry::{bake_normal_mrao_from_albedo, MeshBuilder, TerrainMeshBuilder},
    *,
};

pub const W: u32 = 640;
pub const H: u32 = 360;

pub fn camera(eye: Vec3, target: Vec3) -> CameraDesc {
    CameraDesc::perspective(eye, target, 0.68, W as f32 / H as f32, 0.04, 140.)
}
pub fn light(pos: Vec3, radius: f32, color: Vec3, power: f32) -> PointLight3D {
    PointLight3D {
        position_radius: pos.extend(radius).into(),
        color_intensity: color.extend(power).into(),
        ..Default::default()
    }
}
pub fn transform(pos: Vec3, half: Vec3, rotation: Quat) -> Mat4 {
    Mat4::from_scale_rotation_translation(half, rotation, pos)
}
pub fn pose(matrix: Mat4) -> PoseInstance80B {
    let m = matrix.transpose();
    PoseInstance80B {
        row0: m.x_axis.into(),
        row1: m.y_axis.into(),
        row2: m.z_axis.into(),
        ..Default::default()
    }
}
#[derive(Default)]
pub struct Objects {
    pub poses: Vec<PoseInstance80B>,
    pub ranges: Vec<MeshRange>,
}
impl Objects {
    pub fn add(&mut self, mesh: MeshHandle, matrix: Mat4) -> &mut PoseInstance80B {
        let i = self.poses.len() as u32;
        self.poses.push(pose(matrix));
        if let Some((_, _, count)) = self.ranges.last_mut().filter(|r| r.0 == mesh) {
            *count += 1;
        } else {
            self.ranges.push((mesh, i, 1));
        }
        &mut self.poses[i as usize]
    }
    /// Finish opaque placement once so each mesh costs one instanced draw.
    pub fn batch(&mut self) {
        let mut groups = std::collections::BTreeMap::<MeshHandle, Vec<PoseInstance80B>>::new();
        for (mesh, start, count) in self.ranges.drain(..) {
            groups
                .entry(mesh)
                .or_default()
                .extend_from_slice(&self.poses[start as usize..(start + count) as usize]);
        }
        self.poses.clear();
        for (mesh, instances) in groups {
            self.ranges
                .push((mesh, self.poses.len() as u32, instances.len() as u32));
            self.poses.extend(instances);
        }
    }
    pub fn block(&mut self, mesh: MeshHandle, pos: Vec3, half: Vec3) {
        self.add(mesh, transform(pos, half, Quat::IDENTITY));
    }
}
pub struct Stage {
    pub gpu: WgpuRenderer,
    pub objects: Objects,
    pub floor: TerrainRenderData<'static>,
    pub lights: [PointLight3D; 2],
    pub preset: EnvironmentPreset,
    pub steel: MeshHandle,
    pub alloy: MeshHandle,
    pub cyan: MeshHandle,
    pub amber: MeshHandle,
}
impl Stage {
    pub fn open() -> Result<Self, String> {
        let mut gpu = WgpuRenderer::open()?;
        gpu.set_render_scale_config(RenderScaleConfig {
            msaa_samples: 4,
            planar_reflections: true,
            ..Default::default()
        });
        let mut cube = MeshBuilder::default();
        cube.add_beveled_box(Vec3::ONE, 0.19);
        let finish = RgbaImage::from_fn(128, 128, |x, y| {
            let key = strata_core::Pcg32::step_hash(31, x / 12, y, 0);
            let grain = (key & 15) as u8;
            let value = if key % 111 == 0 { 216 } else { 143 + grain };
            image::Rgba([value, value, value, 255])
        });
        let (normal, packed) = bake_normal_mrao_from_albedo(&finish, 0.65, 1.);
        let finish_normal = gpu.register_texture(normal, false)?;
        let finish_mrao = gpu.register_texture(packed, false)?;
        let mut block =
            |color: Vec3, roughness, metallic, emission: Vec3| -> Result<MeshHandle, String> {
                let m = gpu.register_material(MaterialDesc {
                    color: color.extend(1.).into(),
                    roughness,
                    metallic,
                    emission,
                    normal: Some(finish_normal),
                    metal_rough: Some(finish_mrao),
                    map_layout: PbrMapLayout::BakedMrao,
                    normal_scale: 0.32,
                    ..Default::default()
                })?;
                let mut shape = cube.clone();
                if emission != Vec3::ZERO {
                    for v in &mut shape.vertices {
                        v.surface[1] = 255;
                    }
                }
                gpu.register_mesh(shape, m)
            };
        let steel = block(Vec3::new(0.12, 0.16, 0.19), 0.33, 0.82, Vec3::ZERO)?;
        let alloy = block(Vec3::new(0.34, 0.29, 0.22), 0.25, 0.83, Vec3::ZERO)?;
        let cyan = block(Vec3::splat(0.35), 0.29, 0.55, Vec3::new(0.03, 1.25, 1.62))?;
        let amber = block(Vec3::splat(0.25), 0.24, 0.5, Vec3::new(2.5, 0.55, 0.07))?;
        let m = gpu.register_material(MaterialDesc {
            color: [0.06, 0.077, 0.095, 1.],
            roughness: 0.48,
            metallic: 0.38,
            ..Default::default()
        })?;
        let ground =
            TerrainMeshBuilder::build([2, 2], Vec2::splat(-50.), Vec2::splat(100.), &[0.; 4], &[])?;
        let preset = EnvironmentPreset::from_json(include_str!(
            "../../strata-render/fixtures/wet_stage.env.json"
        ))?;
        let floor = TerrainRenderData {
            dirty: None,
            mesh: gpu.register_mesh(ground, m)?,
            wetness: preset.wetness,
        };
        let mut objects = Objects::default();
        // Perimeter lamps provide scale cues and identifiable reflections on the deck.
        for i in -4..=4 {
            let x = i as f32 * 3.4;
            objects.block(steel, Vec3::new(x, 0.22, -6.8), Vec3::new(1.62, 0.22, 0.23));
            objects.block(
                if i % 3 == 0 { amber } else { cyan },
                Vec3::new(x, 0.31, -6.56),
                Vec3::new(0.45, 0.018, 0.014),
            );
            for side in [-1., 1.] {
                objects.block(
                    alloy,
                    Vec3::new(side * 3.8, 0.004, x),
                    Vec3::new(0.03, 0.004, 0.47),
                );
            }
        }
        for x in [-10., -5., 5., 10.] {
            objects.block(steel, Vec3::new(x, 1.25, -9.6), Vec3::new(0.10, 1.25, 0.12));
            objects.block(
                alloy,
                Vec3::new(x, 2.49, -9.48),
                Vec3::new(0.41, 0.072, 0.17),
            );
            objects.block(
                amber,
                Vec3::new(x, 2.43, -9.30),
                Vec3::new(0.33, 0.024, 0.012),
            );
        }
        objects.batch();
        let lights = [
            light(Vec3::new(-3., 3., -3.), 12., Vec3::new(0.19, 0.64, 1.), 13.),
            light(Vec3::new(4., 2., -1.), 10., Vec3::new(1., 0.49, 0.23), 8.),
        ];
        Ok(Self {
            gpu,
            objects,
            floor,
            lights,
            preset,
            steel,
            alloy,
            cyan,
            amber,
        })
    }
    pub fn frame(&self, camera: CameraDesc, time: f32) -> FramePacket<'_> {
        let mut frame = FramePacket::scene(camera);
        self.preset.apply_to_frame(&mut frame);
        frame.terrain = Some(&self.floor);
        frame.poses = &self.objects.poses;
        frame.mesh_ranges = &self.objects.ranges;
        frame.lights = &self.lights;
        frame.sky.time = time;
        frame
    }
    pub fn tile(
        &self,
        frame: &FramePacket<'_>,
        sheet: &mut RgbaImage,
        index: u32,
    ) -> Result<(), String> {
        let pixels = self.gpu.render_offscreen_rgba(frame, W, H)?;
        let stats = self.gpu.telemetry();
        if stats.msaa_samples != 4 {
            return Err(format!(
                "workbench requires 4× MSAA, adapter supplied {}",
                stats.msaa_samples
            ));
        }
        if index == 0 {
            eprintln!(
                "{} / {} / {}× MSAA",
                stats.adapter_name, stats.backend_name, stats.msaa_samples
            );
        }
        let img = RgbaImage::from_raw(W, H, pixels).ok_or("invalid readback size")?;
        let cols = sheet.width() / W;
        imageops::replace(
            sheet,
            &img,
            (index % cols * W).into(),
            (index / cols * H).into(),
        );
        Ok(())
    }
}

pub fn save(img: &RgbaImage, path: &str) -> Result<(), String> {
    img.save_with_format(path, image::ImageFormat::Png)
        .map_err(|e| format!("{path}: {e}"))
}
