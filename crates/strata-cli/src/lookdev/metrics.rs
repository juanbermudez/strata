use super::{
    fixture,
    masks::{project, Mask, SIDE},
    strict::Result,
};
use glam::Vec3;
use image::{GrayImage, RgbaImage};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};
use strata_render::CameraDesc;

#[derive(Deserialize)]
pub struct Approval {
    pub canopy_green_excess_median: f64,
    pub motion_compensated_shimmer: f64,
    #[serde(default = "coat")]
    pub diffuse_material_id: u32,
    #[serde(skip)]
    masks: Option<[GrayImage; 2]>,
}
fn coat() -> u32 {
    1
}
impl Approval {
    pub fn read(dir: Option<&Path>) -> Result<Self> {
        let Some(dir) = dir else {
            return Ok(Self {
                canopy_green_excess_median: 0.0,
                motion_compensated_shimmer: 0.025,
                diffuse_material_id: 1,
                masks: None,
            });
        };
        let bytes = std::fs::read(dir.join("approved.json")).map_err(|_| "missing_reference")?;
        let mut values: Self = serde_json::from_slice(&bytes)?;
        let load = |name: &str| -> Result<GrayImage> {
            let mask = image::open(dir.join(name))
                .map_err(|_| "missing_reference_mask")?
                .into_luma8();
            if mask.dimensions() != (SIDE * 2, SIDE * 2) {
                return Err("reference mask must be a 2x2 tile grid".into());
            }
            Ok(mask)
        };
        values.masks = Some([load("turnaround.png")?, load("golden.png")?]);
        if values.diffuse_material_id == 0 || values.motion_compensated_shimmer < 0. {
            return Err("invalid reference".into());
        }
        Ok(values)
    }

    pub fn silhouette(&self, mask: &Mask, view: u32) -> Result<[f64; 2]> {
        let mut overlap = [0; 2];
        let mut union = [0; 2];
        let mut expected = [0; 2];
        let shapes = fixture::forms();
        for (i, draw) in mask.draws.iter().enumerate() {
            let x = i as u32 % SIDE;
            let y = i as u32 / SIDE;
            let actual = draw.object != 0;
            for j in 0..2 {
                let reference = if let Some(images) = &self.masks {
                    images[j].get_pixel(x + view % 2 * SIDE, y + view / 2 * SIDE)[0] != 0
                } else {
                    let pixel = |k: u32| {
                        if j == 0 {
                            (k / 4 * 4) as f32 + 2.
                        } else {
                            k as f32 + 0.5
                        }
                    };
                    let u = (pixel(x) / SIDE as f32 - 0.5) * 2.2;
                    let height = (0.5 - pixel(y) / SIDE as f32) * 2.2;
                    let axis = [Vec3::X, -Vec3::Z, -Vec3::X, Vec3::Z][view as usize];
                    shapes.iter().any(|s| {
                        let a = (u - s.center.dot(axis)) / s.radius.dot(axis).abs();
                        let b = (height - s.center.y) / s.radius.y;
                        a * a + b * b <= 1.
                    })
                };
                expected[j] += u32::from(reference);
                overlap[j] += u32::from(actual && reference);
                union[j] += u32::from(actual || reference);
            }
        }
        if expected.contains(&0) {
            return Err("empty_reference_mask".into());
        }
        Ok(std::array::from_fn(|i| {
            f64::from(overlap[i]) / f64::from(union[i])
        }))
    }
}

fn linear(rgb: [u8; 4]) -> [f64; 3] {
    std::array::from_fn(|i| {
        let x = f64::from(rgb[i]) / 255.;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    })
}
fn luma([r, g, b]: [f64; 3]) -> f64 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[derive(Default)]
pub struct Texels(BTreeMap<(u32, u32), [f64; 3]>);
impl Texels {
    pub fn sample(
        &mut self,
        mask: &Mask,
        material: u32,
        texture: &RgbaImage,
        srgb: bool,
        simulate: bool,
    ) {
        for (draw, s) in mask.draws.iter().zip(&mask.samples) {
            if draw.material != material {
                continue;
            }
            let uv = s.uv.clamp(glam::Vec2::ZERO, glam::Vec2::ONE);
            let x = (uv.x * texture.width() as f32) as u32;
            let y = (uv.y * texture.height() as f32) as u32;
            let key = (x.min(texture.width() - 1), y.min(texture.height() - 1));
            self.0.entry(key).or_insert_with(|| {
                let px = texture.get_pixel(key.0, key.1).0;
                let color = if srgb {
                    linear(px)
                } else {
                    std::array::from_fn(|i| f64::from(px[i]) / 255.)
                };
                let ao = f64::from(s.ao);
                [if simulate { ao } else { luma(color) }, ao, f64::from(s.up)]
            });
        }
    }
    pub fn correlations(&self) -> (usize, f64, f64) {
        let n = self.0.len();
        let mean = |i: usize| self.0.values().map(|p| p[i]).sum::<f64>() / n.max(1) as f64;
        let avg = [mean(0), mean(1), mean(2)];
        let r = |j: usize| {
            let (mut xy, mut xx, mut yy) = (0., 0., 0.);
            for p in self.0.values() {
                let x = p[0] - avg[0];
                let y = p[j] - avg[j];
                xy += x * y;
                xx += x * x;
                yy += y * y;
            }
            if xx * yy <= 1e-24 {
                0.
            } else {
                (xy / (xx * yy).sqrt()).clamp(-1., 1.)
            }
        };
        (n, r(1), r(2))
    }
}

pub struct ColorStats {
    pub green: f64,
    pub dark: usize,
    pub p05: f64,
    pub p99: f64,
}
pub fn color(mask: &Mask, img: &RgbaImage, id: u32) -> Result<ColorStats> {
    let mut excess = Vec::new();
    let mut values = Vec::new();
    for (d, pixel) in mask.draws.iter().zip(img.pixels()) {
        if d.material != id {
            continue;
        }
        let [r, g, b] = linear(pixel.0);
        let y = luma([r, g, b]);
        values.push(y);
        excess.push((g - (r + b) * 0.5) / y.max(0.01));
    }
    if values.is_empty() {
        return Err("empty_diffuse_mask".into());
    }
    values.sort_by(f64::total_cmp);
    excess.sort_by(f64::total_cmp);
    let last = values.len() - 1;
    Ok(ColorStats {
        green: (excess[last / 2] + excess[values.len() / 2]) * 0.5,
        dark: values.iter().take_while(|&&y| y < 0.1).count(),
        p05: values[last * 5 / 100],
        p99: values[last * 99 / 100],
    })
}

/// Reproject visible surface points onto an adjacent orbit sample.
/// Reject disocclusions by draw ID and depth before measuring luma residuals.
pub fn shimmer(
    a: &Mask,
    b: &Mask,
    first: &RgbaImage,
    next: &RgbaImage,
    cam: CameraDesc,
) -> Result<f64> {
    let mut sum = 0.;
    let mut n = 0;
    for (i, draw) in a.draws.iter().enumerate() {
        if draw.object == 0 {
            continue;
        }
        let p = project(cam, a.samples[i].world);
        if p.x < 0. || p.y < 0. || p.x >= SIDE as f32 || p.y >= SIDE as f32 {
            continue;
        }
        let j = p.y as usize * SIDE as usize + p.x as usize;
        if b.draws[j].object != draw.object
            || (project(cam, b.samples[j].world).z - p.z).abs() > 0.002
        {
            continue;
        }
        let y = |img: &RgbaImage, k: usize| {
            luma(linear(img.get_pixel(k as u32 % SIDE, k as u32 / SIDE).0))
        };
        sum += (y(first, i) - y(next, j)).abs();
        n += 1;
    }
    if n == 0 {
        return Err("no_motion_correspondences".into());
    }
    Ok(sum / n as f64)
}
