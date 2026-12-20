//! Procedural 6-point directional lightmap (`RLT` + `BBF`) and blackbody emission (`Fire`)
//! flipbook synthesizer used as a self-contained fallback when custom pyro sheets are not bound.
use crate::Pixels;
#[cfg(feature = "image-codecs")]
use image::RgbaImage;

pub const FALLBACK_PYRO_COLS: u32 = 4;
pub const FALLBACK_PYRO_ROWS: u32 = 4;
const CELL_PX: u32 = 48;

#[cfg(feature = "image-codecs")]
pub struct ProceduralPyroSheets {
    pub explo_rlt: RgbaImage,
    pub explo_bbf: RgbaImage,
    pub explo_fire: RgbaImage,
    pub smoke_rlt: RgbaImage,
    pub smoke_bbf: RgbaImage,
}

pub(crate) struct ProceduralPyroPixels {
    pub explo_rlt: Pixels,
    pub explo_bbf: Pixels,
    pub explo_fire: Pixels,
    pub smoke_rlt: Pixels,
    pub smoke_bbf: Pixels,
}

#[inline]
fn hash2(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32)
        .wrapping_mul(374_761_393)
        .wrapping_add((y as u32).wrapping_mul(668_265_263))
        ^ seed.wrapping_mul(1_597_334_677);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0x00ff_ffff) as f32 / 16_777_215.0
}

#[inline]
fn value_noise2(x: f32, y: f32, seed: u32) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let a = hash2(ix, iy, seed);
    let b = hash2(ix + 1, iy, seed);
    let c = hash2(ix, iy + 1, seed);
    let d = hash2(ix + 1, iy + 1, seed);
    (a + (b - a) * ux) + ((c + (d - c) * ux) - (a + (b - a) * ux)) * uy
}

#[inline]
fn fbm2(x: f32, y: f32, seed: u32) -> f32 {
    0.50 * value_noise2(x, y, seed)
        + 0.27 * value_noise2(x * 2.09 + 3.1, y * 2.09 - 1.7, seed.wrapping_add(17))
        + 0.15 * value_noise2(x * 4.21 - 2.3, y * 4.21 + 5.4, seed.wrapping_add(53))
        + 0.08 * value_noise2(x * 8.13 + 7.2, y * 8.13 - 4.8, seed.wrapping_add(101))
}

/// Ridged billow noise (inverted abs noise) produces crisp cauliflower smoke lobes & deep folds.
#[inline]
fn billow_fbm(x: f32, y: f32, seed: u32) -> f32 {
    let b0 = 1.0 - (value_noise2(x, y, seed) * 2.0 - 1.0).abs();
    let b1 = 1.0 - (value_noise2(x * 2.13 + 4.1, y * 2.13 - 2.9, seed.wrapping_add(31)) * 2.0 - 1.0).abs();
    let b2 = 1.0 - (value_noise2(x * 4.27 - 1.7, y * 4.27 + 3.3, seed.wrapping_add(73)) * 2.0 - 1.0).abs();
    0.52 * b0 * b0 + 0.31 * b1 * b1 + 0.17 * b2 * b2
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Evaluate volumetric cauliflower height/thickness (`thickness`), opacity (`alpha`), and
/// incandescent detonation fissure heat (`heat`) at normalized cell coords `p in [-1, 1]^2`
/// and normalized flipbook age `t in [0, 1]`.
fn cloud_field(px: f32, py: f32, t: f32, is_smoke: bool, seed: u32) -> (f32, f32, f32) {
    // Domain-warp coordinates for rolling curl turbulence.
    let wx = (fbm2(px * 2.2 + 1.3, py * 2.2 - t * 1.1, seed.wrapping_add(7)) - 0.5) * 0.52;
    let wy = (fbm2(px * 2.2 - 3.7, py * 2.2 - t * 1.4, seed.wrapping_add(19)) - 0.5) * 0.52;
    let qx = px + wx;
    let qy = py + wy - t * if is_smoke { 0.18 } else { 0.12 };

    let spread = if is_smoke {
        0.52 + 0.36 * t.sqrt()
    } else {
        0.40 + 0.48 * t.powf(0.45)
    };
    let r = (qx * qx + qy * qy).sqrt() / spread.max(0.1);
    let dome = (1.0 - r * r).max(0.0).powf(0.85);

    // Cauliflower billowing lobes carve deep 3D folds throughout the entire puff interior.
    let lobes = billow_fbm(qx * 2.9 + 5.0, qy * 2.9 - t * 1.5 + 5.0, seed);
    let wisps = fbm2(qx * 4.5 - 2.0, qy * 4.5 - t * 2.2 + 1.0, seed.wrapping_add(61));
    let hard_edge = 1.0 - smoothstep(0.62, 0.98, (px * px + py * py).sqrt());

    // Keep volumetric thickness continuous inside [0..1] (never flat-clamped!) so 6-way gradients sculpt internal lobes.
    let raw_thick = (dome * (0.58 + 0.72 * lobes) + (wisps - 0.46) * 0.34 * dome.sqrt()) * hard_edge;
    let fade_life = if is_smoke {
        smoothstep(0.0, 0.14, t + 0.14) * (1.0 - smoothstep(0.72, 1.0, t))
    } else {
        1.0 - smoothstep(0.76, 1.0, t)
    };
    let thickness = (raw_thick * fade_life).clamp(0.0, 1.0);
    let alpha = (smoothstep(0.04, 0.38, raw_thick) * fade_life * (0.72 + 0.28 * lobes)).clamp(0.0, 1.0);

    // Incandescent blackbody fire burns hottest in deep turbulent cracks early, then retreats as dark billowing soot forms!
    let radial = (px * px + py * py).sqrt();
    let fissure = (1.0 - lobes * 0.65) * (0.45 + 0.75 * wisps);
    let core = (1.0 - smoothstep(0.04, 0.64 + 0.16 * t, radial))
        * fissure
        * (1.0 - smoothstep(0.14, 0.72, t));
    let heat = (core * 1.35 * smoothstep(0.08, 0.36, raw_thick)).clamp(0.0, 1.0);
    (thickness, alpha, heat)
}

#[cfg(feature = "image-codecs")]
pub fn generate_fallback_sheets() -> ProceduralPyroSheets {
    let sheets = generate_fallback_pixels();
    ProceduralPyroSheets {
        explo_rlt: sheets.explo_rlt.into_rgba_image(),
        explo_bbf: sheets.explo_bbf.into_rgba_image(),
        explo_fire: sheets.explo_fire.into_rgba_image(),
        smoke_rlt: sheets.smoke_rlt.into_rgba_image(),
        smoke_bbf: sheets.smoke_bbf.into_rgba_image(),
    }
}

pub(crate) fn generate_fallback_pixels() -> ProceduralPyroPixels {
    let w = FALLBACK_PYRO_COLS * CELL_PX;
    let h = FALLBACK_PYRO_ROWS * CELL_PX;
    let total = (FALLBACK_PYRO_COLS * FALLBACK_PYRO_ROWS)
        .saturating_sub(1)
        .max(1) as f32;

    let mut explo_rlt = Pixels::new(w, h);
    let mut explo_bbf = Pixels::new(w, h);
    let mut explo_fire = Pixels::new(w, h);
    let mut smoke_rlt = Pixels::new(w, h);
    let mut smoke_bbf = Pixels::new(w, h);

    let step = 2.0 / CELL_PX as f32;

    for row in 0..FALLBACK_PYRO_ROWS {
        for col in 0..FALLBACK_PYRO_COLS {
            let idx = row * FALLBACK_PYRO_COLS + col;
            let t = idx as f32 / total;
            for ly in 0..CELL_PX {
                for lx in 0..CELL_PX {
                    let gx = col * CELL_PX + lx;
                    let gy = row * CELL_PX + ly;
                    let px = ((lx as f32 + 0.5) / CELL_PX as f32) * 2.0 - 1.0;
                    let py = 1.0 - ((ly as f32 + 0.5) / CELL_PX as f32) * 2.0;

                    for (is_smoke, seed) in [(false, 1337u32), (true, 7919u32)] {
                        let (th, alpha, heat) = cloud_field(px, py, t, is_smoke, seed);
                        // Sample multi-step directional optical depth for true 3D cauliflower lobe self-shadowing!
                        let (th_px1, _, _) = cloud_field(px + step * 1.6, py, t, is_smoke, seed);
                        let (th_px2, _, _) = cloud_field(px + step * 4.0, py, t, is_smoke, seed);
                        let (th_nx1, _, _) = cloud_field(px - step * 1.6, py, t, is_smoke, seed);
                        let (th_nx2, _, _) = cloud_field(px - step * 4.0, py, t, is_smoke, seed);
                        let (th_py1, _, _) = cloud_field(px, py + step * 1.6, t, is_smoke, seed);
                        let (th_py2, _, _) = cloud_field(px, py + step * 4.0, t, is_smoke, seed);
                        let (th_ny1, _, _) = cloud_field(px, py - step * 1.6, t, is_smoke, seed);
                        let (th_ny2, _, _) = cloud_field(px, py - step * 4.0, t, is_smoke, seed);

                        // Slope-lit + Beer-Lambert self-shadowed directional scattering along all 6 axes.
                        let dir_lit = |near: f32, far: f32, macro_coord: f32| -> f32 {
                            let slope = ((th - near) * 2.4 + 0.45).clamp(0.0, 1.0);
                            let shadow = (-((near * 0.55 + far * 0.95) * 1.45)).exp();
                            let macro_dome = (0.45 + 0.45 * macro_coord).clamp(0.05, 1.0);
                            (slope * 0.55 + shadow * 0.45) * (0.45 + 0.55 * macro_dome)
                        };

                        let right_lit = dir_lit(th_px1, th_px2, px).clamp(0.05, 1.0);
                        let left_lit = dir_lit(th_nx1, th_nx2, -px).clamp(0.05, 1.0);
                        let top_lit = dir_lit(th_py1, th_py2, py).clamp(0.06, 1.0);
                        let bottom_lit = dir_lit(th_ny1, th_ny2, -py).clamp(0.04, 1.0);
                        // Soft exponential back-transmission (-Z) without harsh uniform rim ring.
                        let back_trans = ((-th * 2.4).exp() * smoothstep(0.02, 0.24, alpha) * 0.72)
                            .clamp(0.03, 0.78);
                        // Front (+Z): cauliflower lobe height & facing curvature.
                        let front_lit = (0.18 + 0.82 * th.sqrt()).clamp(0.08, 1.0);

                        let a = to_u8(alpha);
                        let rlt_px = [to_u8(right_lit), to_u8(left_lit), to_u8(top_lit), a];
                        let bbf_px = [to_u8(bottom_lit), to_u8(back_trans), to_u8(front_lit), a];

                        if is_smoke {
                            smoke_rlt.put_pixel(gx, gy, rlt_px);
                            smoke_bbf.put_pixel(gx, gy, bbf_px);
                        } else {
                            explo_rlt.put_pixel(gx, gy, rlt_px);
                            explo_bbf.put_pixel(gx, gy, bbf_px);
                            let fire_b = to_u8(heat);
                            explo_fire.put_pixel(gx, gy, [fire_b, fire_b, fire_b, a]);
                        }
                    }
                }
            }
        }
    }

    ProceduralPyroPixels {
        explo_rlt,
        explo_bbf,
        explo_fire,
        smoke_rlt,
        smoke_bbf,
    }
}
