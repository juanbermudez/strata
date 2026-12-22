mod fixture;
mod geometry_checks;
#[cfg(target_os = "macos")]
mod kernel;
mod masks;
#[cfg(target_os = "macos")]
mod metal;
mod metrics;
mod render;
mod stress;
mod strict;

pub use strict::strict;

use crate::stage::*;
use glam::{Mat4, Quat, Vec2, Vec3};
use image::{imageops, Rgba, RgbaImage};
use std::f32::consts::{FRAC_PI_2, TAU};
use strata_render::{
    geometry::{self, MeshBuilder, Vertex44B},
    *,
};

fn subject(stage: &mut Stage, file: Option<&str>) -> Result<(f32, f32), String> {
    if let Some(file) = file {
        let bytes = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
        let scene = geometry::load_glb_bytes(&bytes)?;
        let (lo, hi) = scene.primitives.iter().flat_map(|p| &p.mesh.vertices).fold(
            (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            |(lo, hi), v| {
                let p = Vec3::from(v.position);
                (lo.min(p), hi.max(p))
            },
        );
        let extent = (hi - lo).max_element();
        if extent <= 0. || !extent.is_finite() {
            return Err("empty or invalid subject bounds".into());
        }
        let center = Vec3::new((lo.x + hi.x) * 0.5, lo.y, (lo.z + hi.z) * 0.5);
        let fit = Mat4::from_scale(Vec3::splat(3.5 / extent)) * Mat4::from_translation(-center);
        for mesh in stage.gpu.register_scene(scene)? {
            stage.objects.add(mesh, fit);
        }
        let half = (hi - lo) * (1.75 / extent);
        Ok((half.y, half.length() / 0.34_f32.sin()))
    } else {
        let obj = &mut stage.objects;
        obj.block(
            stage.steel,
            Vec3::new(0., 0.44, 0.),
            Vec3::new(1.55, 0.35, 0.92),
        );
        obj.block(
            stage.alloy,
            Vec3::new(0., 0.91, -0.12),
            Vec3::new(1.23, 0.29, 0.76),
        );
        for sign in [-1., 1.] {
            let x = sign * 1.36;
            for z in [-0.66, 0.66] {
                obj.block(
                    stage.steel,
                    Vec3::new(x, 0.31, z),
                    Vec3::new(0.28, 0.3, 0.36),
                );
                obj.block(
                    stage.cyan,
                    Vec3::new(x, 0.49, z + 0.36),
                    Vec3::new(0.15, 0.021, 0.012),
                );
            }
            for j in 0..9 {
                obj.block(
                    stage.steel,
                    Vec3::new(sign * 1.23, 1., j as f32 * 0.124 - 0.66),
                    Vec3::new(0.07, 0.18, 0.035),
                );
            }
        }
        let mut hub = MeshBuilder::default();
        hub.add_cylinder(1., 2., 48);
        let metal = stage.gpu.register_material(MaterialDesc {
            color: [0.18, 0.24, 0.27, 1.],
            metallic: 0.88,
            roughness: 0.27,
            ..Default::default()
        })?;
        let hub = stage.gpu.register_mesh(hub, metal)?;
        obj.block(hub, Vec3::Y * 1.24, Vec3::new(0.6, 0.12, 0.59));
        obj.block(hub, Vec3::Y * 1.49, Vec3::new(0.41, 0.18, 0.4));
        obj.block(stage.amber, Vec3::Y * 1.7, Vec3::new(0.20, 0.025, 0.09));
        Ok((0.97, 5.4))
    }
}

struct Cabin {
    objects: Objects,
    glass: MeshHandle,
    glass_pose: u32,
    displays: Vec<DisplayQuad>,
    lights: Vec<PointLight3D>,
}
impl Cabin {
    fn new(stage: &mut Stage) -> Result<Self, String> {
        let mut objects = Objects::default();
        let mut pane = MeshBuilder::default();
        for (x, y) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
            pane.vertices.push(Vertex44B::new(
                Vec3::new(x * 2., y * 1.25, -2.),
                Vec3::Z,
                Vec2::new(x, y) * 0.5 + 0.5,
            ));
        }
        pane.indices.extend([0, 1, 2, 0, 2, 3]);
        let glass_mat = stage.gpu.register_material(Default::default())?;
        let glass = stage.gpu.register_mesh(pane, glass_mat)?;
        for sign in [-1., 1.] {
            objects.add(
                stage.steel,
                transform(
                    Vec3::new(sign * 0.72, 0.08, -1.03),
                    Vec3::new(0.046, 0.57, 0.05),
                    Quat::from_rotation_z(sign * 0.28),
                ),
            );
            objects.add(
                stage.alloy,
                transform(
                    Vec3::new(sign * 0.74, 0.08, -1.02),
                    Vec3::new(0.012, 0.57, 0.055),
                    Quat::from_rotation_z(sign * 0.28),
                ),
            );
            objects.block(
                stage.steel,
                Vec3::new(sign * 0.50, -0.35, -0.94),
                Vec3::new(0.30, 0.15, 0.045),
            );
        }
        objects.block(
            stage.steel,
            Vec3::new(0., -0.40, -0.97),
            Vec3::new(0.86, 0.15, 0.035),
        );
        let mut displays = Vec::new();
        for (index, x) in [-0.49, 0., 0.49].into_iter().enumerate() {
            let y = if index == 1 { -0.34 } else { -0.30 };
            let (w, h) = (0.128, 0.064);
            objects.block(
                stage.alloy,
                Vec3::new(x, y, -0.907),
                Vec3::new(w + 0.018, h + 0.015, 0.018),
            );
            objects.block(
                stage.steel,
                Vec3::new(x, y, -0.889),
                Vec3::new(w + 0.009, h + 0.009, 0.008),
            );
            let panel = RgbaImage::from_fn(192, 96, |px, py| {
                let u = px as f32 / 192.;
                let v = py as f32 / 96.;
                let p = Vec2::new((u - 0.5) * 2., v - 0.5);
                let signal = match index {
                    0 => (v - 0.50 - 0.16 * (u * 13.).sin() - 0.07 * (u * 47.).cos()).abs() < 0.018,
                    1 => {
                        (p.length() - 0.31).abs() < 0.012
                            || (p.length() - 0.19).abs() < 0.009
                            || (p.y - p.x * 0.49).abs() < 0.009 && p.length() < 0.32
                    }
                    _ => px % 15 < 9 && v > 0.25 + (u * 9.).cos() * 0.2 && v < 0.80,
                };
                Rgba(if signal {
                    [99, 216, 188, 255]
                } else if px % 24 == 0 || py % 16 == 0 {
                    [27, 72, 75, 255]
                } else {
                    [8, 25, 30, 255]
                })
            });
            displays.push(DisplayQuad {
                transform: transform(Vec3::new(x, y, -0.878), Vec3::new(w, h, 1.), Quat::IDENTITY),
                texture: stage.gpu.register_texture(panel, true)?,
            });
            for j in 0..6 {
                let pos = Vec3::new(x + (j as f32 - 2.5) * 0.04, y - 0.092, -0.885);
                objects.block(stage.alloy, pos, Vec3::new(0.015, 0.009, 0.008));
                let lamp = if j < 2 { stage.amber } else { stage.cyan };
                let led = objects.add(
                    lamp,
                    transform(
                        pos + Vec3::Z * 0.01,
                        Vec3::new(0.009, 0.004, 0.003),
                        Quat::IDENTITY,
                    ),
                );
                led.meta1[3] = 2.;
            }
        }
        objects.batch();
        let glass_pose = objects.poses.len() as u32;
        objects.poses.push(pose(Mat4::IDENTITY));
        let lights = (0..8)
            .map(|j| {
                let a = j as f32 * TAU / 8.;
                light(
                    Vec3::new(0.68 * a.cos(), 0.37 * a.sin(), -0.56),
                    1.7,
                    if j % 3 == 0 {
                        Vec3::new(1., 0.47, 0.13)
                    } else {
                        Vec3::new(0.12, 0.6, 0.81)
                    },
                    0.84,
                )
            })
            .collect();
        Ok(Self {
            objects,
            glass,
            glass_pose,
            displays,
            lights,
        })
    }

    fn pass(&self, t: f32) -> CockpitPassDesc<'_> {
        CockpitPassDesc {
            camera: CameraDesc::perspective(
                Vec3::ZERO,
                -Vec3::Z,
                0.93,
                W as f32 / H as f32,
                0.01,
                8.,
            ),
            poses: &self.objects.poses,
            mesh_ranges: &self.objects.ranges,
            lights: &self.lights,
            canopy: Some((self.glass, self.glass_pose)),
            canopy_rain: 1.,
            displays: &self.displays,
        }
        .with_glass(CanopyGlass {
            canopy_wiper_angle: Some(-1.05 + 2.1 * t),
            canopy_scratches: 0.67,
        })
    }
}

fn report_albedo_calibration(sheet: &RgbaImage) {
    let mut total = 0u64;
    let mut under = 0u64;
    let mut over = 0u64;
    for px in sheet.pixels() {
        let [r, g, b, _] = px.0;
        // Skip neutral calibration backdrop (dark grey ~80,80,80 in sRGB).
        if r.abs_diff(g) <= 6 && g.abs_diff(b) <= 6 && r < 96 {
            continue;
        }
        total += 1;
        if b > 180 && r < 90 && g < 160 {
            under += 1;
        } else if r > 180 && b < 90 && g < 130 {
            over += 1;
        }
    }
    let denom = total.max(1) as f64;
    let valid = total.saturating_sub(under + over);
    println!(
        "albedo-calibration: samples={} valid={:.1}% under_dark={:.1}% over_bright={:.1}%",
        total,
        (valid as f64 / denom) * 100.0,
        (under as f64 / denom) * 100.0,
        (over as f64 / denom) * 100.0,
    );
}

pub fn run(mut args: &[&str]) -> Result<(), String> {
    let (
        mut output,
        mut glb,
        mut hdr_path,
        mut reference,
        mut interior,
        mut debug_albedo,
        mut tonemap,
    ) = (None, None, None, None, false, false, None);
    while !args.is_empty() {
        args = match args {
            ["--out", p, rest @ ..] if output.is_none() => {
                output = Some(*p);
                rest
            }
            ["--glb", p, rest @ ..] if glb.is_none() => {
                glb = Some(*p);
                rest
            }
            ["--hdr", p, rest @ ..] if hdr_path.is_none() => {
                hdr_path = Some(*p);
                rest
            }
            ["--ref", p, rest @ ..] if reference.is_none() => {
                reference = Some(*p);
                rest
            }
            ["--tonemap", mode, rest @ ..] if tonemap.is_none() => {
                tonemap = Some(match *mode {
                    "aces" => TonemapMode::Aces,
                    "agx" => TonemapMode::Agx,
                    "agx-punchy" | "agx_punchy" => TonemapMode::AgxPunchy,
                    _ => {
                        return Err(format!(
                            "unknown tonemap mode {mode} (expected aces|agx|agx-punchy)"
                        ))
                    }
                });
                rest
            }
            ["--interior", rest @ ..] if !interior => {
                interior = true;
                rest
            }
            ["--debug-albedo", rest @ ..] if !debug_albedo => {
                debug_albedo = true;
                rest
            }
            _ => return Err(crate::USAGE.into()),
        }
    }
    let path = output.ok_or("missing --out")?;
    let mut stage = Stage::open()?;
    let hdr_sky = if let Some(file) = hdr_path {
        let bytes = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
        Some(stage.gpu.register_hdr_texture(&bytes)?)
    } else {
        None
    };
    let (height, distance) = subject(&mut stage, glb)?;
    stage.objects.batch();
    let cabin = interior.then(|| Cabin::new(&mut stage)).transpose()?;
    let mut sheet = RgbaImage::new(2 * W, 2 * H);
    for j in 0..4 {
        let t = j as f32 / 3.;
        let a = if interior {
            0.40 + t * 0.18
        } else {
            0.63 + j as f32 * FRAC_PI_2
        };
        let eye = Vec3::new(
            a.sin() * distance,
            height + distance * (1.43 / 5.4),
            a.cos() * distance,
        );
        let mut frame = stage.frame(camera(eye, Vec3::Y * height), t * 1.5);
        if let Some(pano) = hdr_sky {
            frame.sky.panorama = Some(pano);
        }
        if let Some(tm) = tonemap {
            frame.optics.tonemap = tm;
        }
        frame.debug_albedo = debug_albedo;
        if let Some(c) = &cabin {
            frame.sky.weather.rain_intensity = 0.85;
            frame.cockpit = Some(c.pass(t));
        }
        stage.tile(&frame, &mut sheet, j)?;
    }
    if debug_albedo {
        report_albedo_calibration(&sheet);
    }
    if let Some(file) = reference {
        let img = image::open(file).map_err(|e| format!("{file}: {e}"))?;
        let scaled = img
            .resize(
                sheet.width(),
                sheet.height(),
                imageops::FilterType::Lanczos3,
            )
            .into_rgba8();
        let mut pair =
            RgbaImage::from_pixel(sheet.width() * 2, sheet.height(), Rgba([12, 14, 17, 255]));
        imageops::replace(&mut pair, &sheet, 0, 0);
        imageops::replace(
            &mut pair,
            &scaled,
            (sheet.width() + (sheet.width() - scaled.width()) / 2).into(),
            ((sheet.height() - scaled.height()) / 2).into(),
        );
        sheet = pair;
    }
    save(&sheet, path)
}
