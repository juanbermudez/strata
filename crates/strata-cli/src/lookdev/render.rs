use super::{
    masks::{self, Mask, SIDE},
    metrics::{self, Approval, Texels},
    stress,
    strict::{Candidate, Options, Report, Result},
};
use crate::{
    cook::ktx2,
    stage::{Objects, Stage},
};
use glam::{Mat4, Vec3};
use image::{imageops, RgbaImage};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, f32::consts::FRAC_PI_2, fs};
use strata_asset::{Str2Mesh, Vertex44B};
use strata_render::{
    geometry::MeshBuilder, texture::decode_ktx2_levels, CameraDesc, CanopyLighting, FramePacket,
    GroundFieldDesc, MaterialDesc, RenderScaleConfig, TextureHandle, TimerSource, WgpuRenderer,
};
use strata_spec::qa::QaStatusV1::{Fail, Hold};

const FULL: [u32; 4] = [0, 0, SIDE, SIDE];
const SHEETS: [&str; 4] = [
    "turntable_masks",
    "portrait_closeup",
    "studio_canopy_keys",
    "wetness_matrix",
];

struct Studio<'a> {
    mesh: &'a Str2Mesh,
    gpu: &'a mut WgpuRenderer,
    texture: TextureHandle,
    canopy: GroundFieldDesc,
    center: Vec3,
    span: f32,
}
impl Studio<'_> {
    fn camera(&self, angle: f32, close: bool) -> CameraDesc {
        let radius = self.span * if close { 0.26 } else { 0.5 };
        let center = self.center
            + if close {
                Vec3::Y * self.span * 0.236
            } else {
                Vec3::ZERO
            };
        let eye = center + Vec3::new(angle.sin(), 0., angle.cos()) * (self.span * 2.);
        let mut camera = CameraDesc::perspective(eye, center, 0.6, 1., 0.01, self.span * 5.);
        camera.proj =
            Mat4::orthographic_rh(-radius, radius, -radius, radius, camera.near, camera.far);
        camera.inv_proj = camera.proj.inverse();
        camera
    }
    fn objects(
        &mut self,
        vertices: &[Vertex44B],
        wet: u32,
        specular_only: bool,
    ) -> Result<Objects> {
        let mut objects = Objects::default();
        let mut materials = BTreeMap::new();
        for part in self.mesh.submeshes.iter().filter(|s| s.lod == 0) {
            let slot = part.material_slot;
            let material = if let Some(handle) = materials.get(&slot) {
                *handle
            } else {
                let entry = self
                    .mesh
                    .materials
                    .get(slot as usize)
                    .ok_or("invalid material slot")?;
                let [r, g, b, roughness] = self
                    .mesh
                    .material_params
                    .get(entry.params_index as usize)
                    .map_or([1., 1., 1., 0.72], |p| p.slots[1]);
                let soak = if specular_only {
                    0.
                } else if wet & 2 != 0 {
                    0.54
                } else {
                    1.
                };
                let film = if wet & 1 != 0 { 0.24 } else { 1. };
                let handle = self.gpu.register_material(MaterialDesc {
                    color: [r * soak, g * soak, b * soak, 1.],
                    roughness: (roughness * film).clamp(0.05, 1.),
                    albedo: Some(self.texture),
                    ..Default::default()
                })?;
                materials.insert(slot, handle);
                handle
            };
            let start = part.index_start as usize;
            let end = start + part.index_count as usize;
            let range = self.mesh.lods[0];
            if start < range.index_start as usize
                || end > range.index_start as usize + range.index_count as usize
                || start == end
            {
                return Err("invalid submesh range".into());
            }
            let indices = &self.mesh.indices[start..end];
            let lo = *indices.iter().min().unwrap();
            let hi = *indices.iter().max().unwrap();
            let mesh = MeshBuilder {
                vertices: bytemuck::cast_slice(&vertices[lo as usize..=hi as usize]).to_vec(),
                indices: indices.iter().map(|i| i - lo).collect(),
            };
            objects.add(self.gpu.register_mesh(mesh, material)?, Mat4::IDENTITY);
        }
        if objects.ranges.is_empty() {
            return Err("no drawable submeshes".into());
        }
        Ok(objects)
    }
    fn frame<'a>(
        &self,
        objects: &'a Objects,
        camera: CameraDesc,
        key: u32,
        wet: u32,
    ) -> FramePacket<'a> {
        let mut frame = FramePacket::scene(camera);
        frame.mesh_ranges = &objects.ranges;
        frame.poses = &objects.poses;
        frame.optics.exposure = 1.;
        frame.optics.auto_exposure = 0.;
        frame.optics.volumetric_fog = 0.;
        frame.optics.ssr_strength = 0.;
        frame.sky.ridge_strength = 0.;
        frame.sky.horizon = Vec3::new(0.21, 0.29, 0.39);
        frame.sky.zenith = Vec3::new(0.04, 0.06, 0.1);
        frame.sky.weather.wetness = [0., 0.35, 0.65, 1.][wet as usize];
        frame.lighting.sun = match key {
            1 => Vec3::splat(1.3),
            2 => Vec3::splat(3.),
            3 => Vec3::new(4.8, 1.35, 0.35),
            _ => Vec3::new(3.1, 2.75, 2.4),
        };
        if key == 1 {
            frame.lighting.canopy = CanopyLighting {
                saturation: 0.55,
                energy: 0.35,
            };
            frame.ground_field = Some(self.canopy);
        }
        if key >= 2 {
            frame.lighting.direction = Vec3::new(0.51, 0.33, 0.8).normalize()
        }
        frame
    }
    fn tile(&self, frame: &FramePacket) -> Result<RgbaImage> {
        let data = self.gpu.render_offscreen_rgba(frame, SIDE, SIDE)?;
        if self.gpu.telemetry().scene_size != [SIDE, SIDE] {
            return Err("render scale changed".into());
        }
        Ok(RgbaImage::from_raw(SIDE, SIDE, data).ok_or("invalid capture")?)
    }
}

fn check_stress(report: &mut Report, s: &stress::Stress, studio: &Studio) {
    let numeric = &mut report.receipt.tier1_numeric;
    numeric.gpu_vs_cpu_max_err_mm_per_m = s.max_error;
    numeric.protected_landmark_err_mm_per_m = s.landmark_error;
    numeric.pose_unapproved_intersections = s.intersections;
    numeric.eyelid_seal_complete = s.seal;
    report.details["singular_blend_vertices"] = json!(s.singular);
    report.details["rig_rest_fallback"] = json!(s.rest_fallback);
    report.details["min_normal_dot"] = json!(s.min_dot);
    report.details["poses"] = json!(s.names);
    let (elapsed, steady) = stress::reversal();
    report.details["lod_reversal_ms"] = json!(elapsed);
    report.details["lod_single_discard_free"] = json!(steady);
    let mut problems = s.problems.clone();
    if !steady {
        problems.push((0, "lod_reversal"))
    }
    for (pose, check) in problems {
        let mask = masks::raster(studio.mesh, &s.positions[pose], studio.camera(0., false), 1);
        let tile = format!("stress_{}", s.names[pose]);
        report.masks["tiles"][&tile] = json!(mask.runs());
        report.flag(Fail, check, &tile, Some(&mask), FULL);
    }
}

pub fn gate(stage: &mut Stage, o: &Options, c: &mut Candidate, report: &mut Report) -> Result<()> {
    let approval = Approval::read(o.reference)?;
    let texture = decode_ktx2_levels(&c.texture)?;
    let h = texture.header;
    if !matches!(h.vk_format, ktx2::RGBA8 | ktx2::RGBA8_SRGB) {
        return Err("missing RGBA8 KTX2 reference route".into());
    }
    let srgb = h.vk_format == ktx2::RGBA8_SRGB;
    let albedo = RgbaImage::from_raw(h.width, h.height, texture.levels[0].clone())
        .ok_or("invalid texture dimensions")?;
    let gpu = &mut stage.gpu;
    gpu.set_render_scale_config(RenderScaleConfig {
        scale_factor: 1.,
        ..Default::default()
    });
    let mesh = &c.mesh;
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = -lo;
    for v in &mesh.vertices {
        let p = Vec3::from(v.position);
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let extent = (hi - lo).max_element();
    if !extent.is_finite() || extent <= 0. {
        return Err("invalid asset bounds".into());
    }
    let (center, span) = if c.synthetic {
        (Vec3::ZERO, 2.2)
    } else {
        ((lo + hi) * 0.5, extent * 1.17)
    };
    let mut studio = Studio {
        mesh,
        center,
        span,
        texture: gpu.register_texture(albedo.clone(), srgb)?,
        canopy: GroundFieldDesc {
            texture: gpu.register_float_texture(1, 1, &[lo.y, 0.26, 0.9, 1.])?,
            origin: [lo.x - span, lo.z - span],
            size: [3. * span; 2],
            mean_albedo: [0.13, 0.11, 0.09],
            occluder_height: 2. * span,
            occluder_scatter: [0.065, 0.18, 0.05],
            eye_ground_height: lo.y,
        },
        gpu,
    };
    let poses = &mut c.poses;
    if !poses.iter().any(|p| p.name == "rest") {
        poses.insert(
            0,
            crate::cook::pose_suite::Pose {
                name: "rest".into(),
                palette: vec![[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.]; mesh.joints.len()],
                morph_weights: Vec::new(),
            },
        );
    }
    let order = |name: &str| stress::NAMES.iter().position(|&n| n == name).unwrap_or(8);
    poses.sort_by_key(|p| order(&p.name));
    if !stress::NAMES
        .iter()
        .all(|&n| poses.iter().any(|p| p.name == n))
    {
        return Err("missing_reference_poses".into());
    }
    #[cfg(target_os = "macos")]
    let compute = super::metal::Compute::open()?;
    #[cfg(target_os = "macos")]
    let dispatch = |input: &strata_asset::DeformInput<'_>| compute.deform(input);
    #[cfg(not(target_os = "macos"))]
    let dispatch = |_: &strata_asset::DeformInput<'_>| Err("missing_metal_adapter".into());
    let stress = stress::evaluate(mesh, std::mem::take(poses), extent, dispatch)?;
    check_stress(report, &stress, &studio);
    let rest = studio.objects(&stress.positions[0], 0, false)?;
    let frame = studio.frame(&rest, studio.camera(0., false), 0, 0);
    let (samples, source, _) = studio
        .gpu
        .benchmark_frame_gpu_ms(&frame, SIDE, SIDE, 1, 1)?;
    let timer = if source == "gpu_pass_timestamps" {
        TimerSource::GpuBoundary
    } else {
        TimerSource::CpuWait
    };
    report.details["timer_source"] = json!(format!("{timer:?}"));
    report.details["gpu_ms"] = json!(samples);
    if timer != TimerSource::GpuBoundary {
        return Err("missing_gpu_timestamps".into());
    }
    let mut texels = Texels::default();
    let mut iou = [1f64; 2];
    let mut shimmer = 0.;
    let mut turntable = Vec::new();
    let id = approval.diffuse_material_id;
    report.details["diffuse_material_id"] = json!(id);
    report.details["reference"] = json!(if o.reference.is_none() {
        "analytic_fixture"
    } else {
        "external"
    });
    report.details["dark_luma_cutoff"] = json!(0.1);
    report.details["palette_row_base"] = json!(3);
    report.details["weight_vec4_base"] = json!(3 + mesh.joints.len() * 3);
    for (sheet_index, name) in SHEETS.into_iter().enumerate() {
        let mut sheet = RgbaImage::new(SIDE * 2, SIDE * 2);
        for i in 0..4u32 {
            let tile = format!("{name}_{i}");
            let angle = match sheet_index {
                0 => i as f32 * FRAC_PI_2,
                1 => [0., 0., 0.32, -0.32][i as usize],
                _ => 0.27,
            };
            let pose = match sheet_index {
                1 => i as usize,
                2 | 3 => stress.singular_pose.unwrap_or(0),
                _ => 0,
            };
            let key = if sheet_index == 2 { i } else { 0 };
            let wet = if sheet_index == 3 { i } else { 0 };
            let vertices = &stress.positions[pose];
            let objects;
            let obj = if pose == 0 && wet == 0 {
                &rest
            } else {
                objects = studio.objects(vertices, wet, false)?;
                &objects
            };
            let camera = studio.camera(angle, sheet_index == 1);
            let frame = studio.frame(obj, camera, key, wet);
            let img = studio.tile(&frame)?;
            let mask = masks::raster(mesh, vertices, camera, 1);
            report.masks["tiles"][&tile] = json!(mask.runs());
            let mut visible = img
                .pixels()
                .zip(&mask.draws)
                .filter(|(_, d)| d.object != 0)
                .map(|(p, _)| p);
            if visible
                .next()
                .is_none_or(|first| visible.all(|p| p == first))
            {
                report.flag(Fail, "blank_capture", &tile, Some(&mask), FULL)
            }
            if sheet_index == 0 {
                let scores = approval.silhouette(&mask, i);
                if let Ok(scores) = &scores {
                    for (j, check, limit) in [
                        (0, "silhouette_iou_turnaround_min", 0.85),
                        (1, "silhouette_iou_golden_min", 0.97),
                    ] {
                        iou[j] = iou[j].min(scores[j]);
                        if scores[j] < limit {
                            report.flag(Fail, check, &tile, Some(&mask), FULL)
                        }
                    }
                } else {
                    report.flag(Hold, "empty_reference_mask", &tile, Some(&mask), FULL);
                    iou = [0.; 2];
                }
                texels.sample(
                    &mask,
                    id,
                    &albedo,
                    srgb,
                    o.flags.contains("--simulate-delight-corr"),
                );
                let adjacent = studio.camera(angle + 0.025, false);
                let second = studio.tile(&studio.frame(obj, adjacent, 0, 0))?;
                let next = masks::raster(mesh, vertices, adjacent, 1);
                let residual = metrics::shimmer(&mask, &next, &img, &second, adjacent);
                if residual.is_err() {
                    report.flag(Hold, "no_motion_correspondences", &tile, Some(&mask), FULL)
                }
                report.details[&tile] = json!({"iou":scores.ok(),"shimmer":residual.as_ref().ok()});
                let residual = residual.unwrap_or_default();
                shimmer += residual / 4.;
                turntable.push((
                    tile.clone(),
                    Mask {
                        draws: mask.draws.clone(),
                        samples: Vec::new(),
                    },
                    residual,
                ));
                if i == 3 {
                    let n = &mut report.receipt.tier1_numeric;
                    n.silhouette_iou_turnaround_min = iou[0];
                    n.silhouette_iou_golden_min = iou[1];
                    n.motion_compensated_shimmer = shimmer;
                    report.details["approved_shimmer"] = json!(approval.motion_compensated_shimmer);
                    let (count, ao, up) = texels.correlations();
                    report.details["uniform_material_texels"] = json!(count);
                    report.details["r_ao"] = json!(ao);
                    report.details["r_up"] = json!(up);
                    report.receipt.tier1_numeric.baked_shadow_abs_r_ao = ao.abs();
                    report.receipt.tier1_numeric.baked_shadow_abs_r_up = up.abs();
                    for (name, draws, residual) in turntable.drain(..) {
                        if shimmer > approval.motion_compensated_shimmer
                            && residual > approval.motion_compensated_shimmer
                        {
                            report.flag(
                                Hold,
                                "motion_compensated_shimmer",
                                &name,
                                Some(&draws),
                                FULL,
                            );
                        }
                        if count < 1024 {
                            report.flag(
                                Hold,
                                "insufficient_uniform_material_texels",
                                &name,
                                Some(&draws),
                                FULL,
                            )
                        }
                        if ao.abs() >= 0.45 || up.abs() >= 0.35 {
                            report.details["pending_opposing_key"] = json!(true);
                            report.flag(Hold, "delight_correlation", &name, Some(&draws), FULL)
                        }
                    }
                }
            }
            if sheet_index == 2 {
                if !mask.draws.iter().any(|d| d.material == id) {
                    report.flag(Hold, "empty_diffuse_mask", &tile, Some(&mask), FULL);
                } else {
                    let stats = metrics::color(&mask, &img, id)?;
                    let label = ["studio", "canopy", "neutral_key", "saturated_key"][i as usize];
                    report.details[label] = json!({"green_excess_median":stats.green,"luma_p05":stats.p05,"luma_p99":stats.p99});
                    if key == 1 {
                        let delta = (stats.green - approval.canopy_green_excess_median).abs();
                        report.receipt.tier1_numeric.canopy_green_excess_delta = delta;
                        report.receipt.tier1_numeric.dark_mask_luma_p05 = stats.p05;
                        report.details["approved_canopy_median"] =
                            json!(approval.canopy_green_excess_median);
                        report.details["dark_pixel_count"] = json!(stats.dark);
                        let black = studio.objects(vertices, 0, true)?;
                        let control = studio.tile(&studio.frame(&black, camera, key, 0))?;
                        report.details["specular_p99"] =
                            json!(metrics::color(&mask, &control, id)?.p99);
                        report.details["specular_control"] = json!("black_dielectric");
                        report.details["shading_pose"] = json!(stress.names[pose]);
                        if delta > 0.05 {
                            report.flag(Fail, "canopy_green_excess_delta", &tile, Some(&mask), FULL)
                        }
                    }
                }
            }
            if sheet_index == 1 && i == 0 && o.flags.contains("--simulate-region-fail") {
                report.flag(
                    Fail,
                    "simulated_region",
                    &tile,
                    Some(&mask),
                    [SIDE / 4, SIDE / 4, SIDE / 2, SIDE / 2],
                )
            }
            imageops::replace(
                &mut sheet,
                &img,
                i64::from(i % 2 * SIDE),
                i64::from(i / 2 * SIDE),
            );
        }
        let path = o.out.join(format!("{name}.png"));
        sheet.save(&path)?;
        report.receipt.sheet_digests_sha256.insert(
            name.into(),
            format!("{:x}", Sha256::digest(fs::read(path)?)),
        );
    }
    Ok(())
}
