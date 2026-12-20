use crate::Pixels;
use glam::Vec3;
use image::{Rgba, RgbaImage};

/// Tangent-space normal and linear metal/roughness/occlusion/height maps.
pub fn bake_normal_mrao_from_albedo(
    src: &RgbaImage,
    strength: f32,
    metallic: f32,
) -> (RgbaImage, RgbaImage) {
    let (w, h) = src.dimensions();
    let (normal, mrao) = bake_normal_mrao(src.as_raw(), w, h, strength, metallic);
    (normal.into_rgba_image(), mrao.into_rgba_image())
}

fn bake_normal_mrao(
    rgba: &[u8],
    w: u32,
    h: u32,
    strength: f32,
    metallic: f32,
) -> (Pixels, Pixels) {
    let mut normal = Pixels::new(w, h);
    let mut mrao = normal.clone();
    let heights: Vec<f32> = rgba[..normal.as_bytes().len()]
        .chunks_exact(4)
        .map(|p| {
            let c = Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32) / 255.;
            (c * c).dot(Vec3::new(0.2126, 0.7152, 0.0722))
        })
        .collect();
    for y in 0..h {
        for x in 0..w {
            let s = |dx: i32, dy: i32| {
                heights[(((y as i32 + dy).rem_euclid(h as i32) as u32 * w)
                    + (x as i32 + dx).rem_euclid(w as i32) as u32) as usize]
            };
            let gx = (3. * (s(1, -1) - s(-1, -1))
                + 10. * (s(1, 0) - s(-1, 0))
                + 3. * (s(1, 1) - s(-1, 1)))
                / 16.;
            let gy = (3. * (s(-1, 1) - s(-1, -1))
                + 10. * (s(0, 1) - s(0, -1))
                + 3. * (s(1, 1) - s(1, -1)))
                / 16.;
            let n = Vec3::new(-strength * gx, -strength * gy, 1.).normalize() * 0.5 + 0.5;
            let byte = |x: f32| (x.clamp(0., 1.) * 255.).round() as u8;
            normal.put_pixel(x, y, [byte(n.x), byte(n.y), byte(n.z), 255]);
            let center = s(0, 0);
            let cavity = ((s(-1, 0) + s(1, 0) + s(0, -1) + s(0, 1)) * 0.25 - center).max(0.);
            mrao.put_pixel(
                x,
                y,
                [
                    byte(metallic),
                    byte(0.32 + 0.46 * (1. - center)),
                    byte(1. - cavity * 2.),
                    byte(center),
                ],
            );
        }
    }
    (normal, mrao)
}
fn hash(x: u32, y: u32, seed: u32) -> f32 {
    let mut h = x.wrapping_mul(0x85ebca6b) ^ y.wrapping_mul(0xc2b2ae35) ^ seed;
    h = (h ^ (h >> 16)).wrapping_mul(0x7feb352d);
    (h ^ (h >> 15)) as f32 / u32::MAX as f32
}
pub fn tileable_noise_lut() -> RgbaImage {
    Pixels::from_fn(256, 256, |x, y| {
        std::array::from_fn(|channel| {
            let mut value = 0.;
            let mut weight = 0.5;
            for octave in 0..5 {
                let n = 4 << octave;
                let s = 256 / n;
                let i = x / s;
                let j = y / s;
                let smooth = |a: f32| a * a * (3. - 2. * a);
                let u = smooth((x % s) as f32 / s as f32);
                let v = smooth((y % s) as f32 / s as f32);
                let h = |a, b| {
                    hash(
                        (i + a) % n,
                        (j + b) % n,
                        0x12345678u32.wrapping_mul(channel as u32 + 1),
                    )
                };
                value += weight
                    * ((1. - v) * (h(0, 0) * (1. - u) + h(1, 0) * u)
                        + v * (h(0, 1) * (1. - u) + h(1, 1) * u));
                weight *= 0.5;
            }
            (255. * value / 0.96875) as u8
        })
    })
    .into_rgba_image()
}
/// Every mip is packed independently with extruded gutters.
pub struct HeroAtlas {
    pub levels: Vec<RgbaImage>,
    pub rects: Vec<[f32; 4]>,
}
impl HeroAtlas {
    pub fn pack(tiles: &[RgbaImage], size: u32, padding: u32) -> Result<Self, String> {
        if tiles.is_empty()
            || !size.is_power_of_two()
            || !padding.is_power_of_two()
            || padding > size
            || tiles.iter().any(|t| t.width() == 0 || t.height() == 0)
        {
            return Err("invalid atlas tiles or gutter".into());
        }
        let root = tiles.len().isqrt();
        let side = root + usize::from(root * root < tiles.len());
        let stride = size
            .checked_add(padding.checked_mul(2).ok_or("oversized gutter")?)
            .ok_or("oversized tile")?;
        let extent = stride
            .checked_mul(side as u32)
            .filter(|v| *v <= 16384)
            .ok_or("oversized atlas")?;
        let rects = (0..tiles.len())
            .map(|i| {
                [
                    (i % side) as f32 * stride as f32 + padding as f32,
                    (i / side) as f32 * stride as f32 + padding as f32,
                    size as f32,
                    size as f32,
                ]
                .map(|n| n / extent as f32)
            })
            .collect();
        // Filter associated color so transparent edge texels cannot bleed into the flank.
        let associated: Vec<image::Rgba32FImage> = tiles
            .iter()
            .map(|tile| {
                image::Rgba32FImage::from_fn(tile.width(), tile.height(), |x, y| {
                    let p = tile.get_pixel(x, y);
                    let a = p[3] as f32 / 255.;
                    Rgba([p[0] as f32 * a, p[1] as f32 * a, p[2] as f32 * a, a])
                })
            })
            .collect();
        let mut levels = Vec::new();
        for level in 0..=padding.ilog2() {
            let (s, p) = (size >> level, padding >> level);
            let mut atlas = Pixels::new(extent >> level, extent >> level);
            for (i, tile) in associated.iter().enumerate() {
                let filtered =
                    image::imageops::resize(tile, s, s, image::imageops::FilterType::Triangle);
                let tex = Pixels::from_fn(s, s, |x, y| {
                    let p = filtered.get_pixel(x, y);
                    let a = p[3].max(1e-8);
                    [
                        (p[0] / a).round() as u8,
                        (p[1] / a).round() as u8,
                        (p[2] / a).round() as u8,
                        (255. * p[3]).round() as u8,
                    ]
                });
                let step = s + p * 2;
                for y in 0..step {
                    for x in 0..step {
                        atlas.put_pixel(
                            (i % side) as u32 * step + x,
                            (i / side) as u32 * step + y,
                            tex.get_pixel(
                                x.saturating_sub(p).min(s - 1),
                                y.saturating_sub(p).min(s - 1),
                            ),
                        );
                    }
                }
            }
            levels.push(atlas.into_rgba_image());
        }
        Ok(Self { levels, rects })
    }
}
