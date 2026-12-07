use crate::{LightingParams, SkyAtmosphereParams};
use glam::Vec3;
use image::RgbaImage;
/// Project incoming radiance onto real SH, then convolve with a cosine lobe.
pub(crate) fn diffuse(
    sky: &SkyAtmosphereParams,
    light: &LightingParams,
    image: Option<&RgbaImage>,
) -> [[f32; 4]; 9] {
    let mut out = [Vec3::ZERO; 9];
    let samples = 4096;
    for i in 0..samples {
        let y = 1. - 2. * (i as f32 + 0.5) / samples as f32;
        let phi = i as f32 * 2.3999631;
        let r = (1. - y * y).sqrt();
        let n = Vec3::new(r * phi.cos(), y, r * phi.sin());
        let smooth = |x: f32| {
            let t = x.clamp(0., 1.);
            t * t * (3. - 2. * t)
        };
        let mut color = sky.horizon.lerp(sky.zenith, smooth(y.abs() / 0.72));
        if let Some(im) = image {
            let phase = (n.x.atan2(-n.z) / std::f32::consts::FRAC_PI_2 + 0.5).rem_euclid(1.);
            let v = (0.52 - y.asin() * 1.003737).clamp(0.015, 0.985);
            let water = smooth((v - 0.562) / 0.046);
            let v = v + ((1.124 - v).clamp(0.015, 0.985) - v) * water;
            let sample = |u: f32| {
                let p = im.get_pixel(
                    (u * im.width() as f32) as u32 % im.width(),
                    (v * im.height() as f32) as u32,
                );
                Vec3::from_array(std::array::from_fn(|j| {
                    let s = p[j] as f32 / 255.;
                    if s <= 0.04045 {
                        s / 12.92
                    } else {
                        ((s + 0.055) / 1.055).powf(2.4)
                    }
                }))
            };
            color = sample(phase * 0.88 + 0.88).lerp(sample(phase * 0.88), smooth(phase / 0.12))
                * (1. - 0.23 * water);
        }
        color += light.sun
            * n.dot(light.direction.normalize_or(Vec3::Y))
                .max(0.)
                .powi(700);
        let basis = [
            0.282095,
            0.488603 * y,
            0.488603 * n.z,
            0.488603 * n.x,
            1.092548 * n.x * y,
            1.092548 * y * n.z,
            0.315392 * (3. * n.z * n.z - 1.),
            1.092548 * n.x * n.z,
            0.546274 * (n.x * n.x - y * y),
        ];
        for (j, b) in basis.into_iter().enumerate() {
            out[j] += color * b;
        }
    }
    std::array::from_fn(|j| {
        let band = match j {
            0 => 1.,
            1..=3 => 2. / 3.,
            _ => 0.25,
        };
        (out[j] * (4. * std::f32::consts::PI.powi(2) * band / samples as f32))
            .extend(0.)
            .into()
    })
}
