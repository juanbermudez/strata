use crate::{LightingParams, SkyAtmosphereParams};
use glam::Vec3;
use image::RgbaImage;

/// Maximum HDR luminance allowed into prefiltered specular & diffuse SH IBL
/// so extreme single-pixel sun fireflies do not destabilize mip convolution
/// while preserving true 10:1–50:1 outdoor sun-to-sky dynamic range.
pub(crate) const IBL_FIREFLY_CLAMP: f32 = 64.0;

pub(crate) enum PanoramaSource<'a> {
    Sdr(&'a RgbaImage),
    Hdr {
        width: u32,
        height: u32,
        pixels: &'a [[f32; 4]],
    },
}

/// Decode a Radiance RGBE (`.hdr`) image into linear 32-bit floating-point RGBA pixels.
///
/// Supports standard `#?RADIANCE` and `#?RGBE` headers, cumulative `EXPOSURE` directives,
/// axis orientations (`-Y H +X W`, `+Y H +X W`, `-Y H -X W`, `+Y H -X W`), new-style
/// adaptive scanline RLE, old-style RLE, and uncompressed RGBE scanlines.
pub fn decode_radiance_hdr(bytes: &[u8]) -> Result<(u32, u32, Vec<[f32; 4]>), String> {
    if bytes.is_empty() {
        return Err("empty HDR input".into());
    }
    let mut pos = 0usize;
    let first_line = read_hdr_line(bytes, &mut pos)?;
    if !first_line.starts_with("#?RADIANCE") && !first_line.starts_with("#?RGBE") {
        return Err("invalid HDR header magic (expected #?RADIANCE or #?RGBE)".into());
    }

    let mut exposure = 1.0f32;
    let mut format_seen = false;
    loop {
        let line = read_hdr_line(bytes, &mut pos)?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("FORMAT=") {
            let fmt = rest.trim();
            if fmt != "32-bit_rle_rgbe" {
                return Err(format!("unsupported HDR format: {fmt}"));
            }
            format_seen = true;
        } else if let Some(rest) = trimmed.strip_prefix("EXPOSURE=") {
            let val: f32 = rest
                .trim()
                .parse()
                .map_err(|_| format!("invalid HDR EXPOSURE value: {rest}"))?;
            if val.is_finite() && val > 0.0 {
                exposure *= val;
            }
        }
    }
    // Some legacy RGBE files omit FORMAT; accept them, reject explicit non-RGBE above.
    let _ = format_seen;

    let res_line = read_hdr_line(bytes, &mut pos)?;
    let (width, height, flip_y, flip_x) = parse_hdr_resolution(res_line.trim())?;
    let max_pixels = 64 * 1024 * 1024usize;
    let total_pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or("HDR dimensions overflow")?;
    if width == 0 || height == 0 || width > 16384 || height > 16384 || total_pixels > max_pixels {
        return Err(format!("unsupported HDR dimensions {width}x{height}"));
    }

    let inv_exposure = if exposure.is_finite() && exposure > 0.0 {
        1.0 / exposure
    } else {
        1.0
    };
    let w = width as usize;
    let h = height as usize;
    let mut pixels = vec![[0.0f32, 0.0, 0.0, 1.0]; total_pixels];
    let mut scanline = vec![[0u8; 4]; w];

    for row in 0..h {
        decode_scanline(bytes, &mut pos, &mut scanline)?;
        let dst_y = if flip_y { h - 1 - row } else { row };
        let row_offset = dst_y * w;
        for (col, &rgbe) in scanline.iter().enumerate() {
            let dst_x = if flip_x { w - 1 - col } else { col };
            pixels[row_offset + dst_x] = rgbe_to_linear_rgba(rgbe, inv_exposure);
        }
    }

    Ok((width, height, pixels))
}

fn read_hdr_line<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<&'a str, String> {
    if *pos >= bytes.len() {
        return Err("unexpected EOF while reading HDR header".into());
    }
    let start = *pos;
    while *pos < bytes.len() && bytes[*pos] != b'\n' {
        *pos += 1;
    }
    let end = *pos;
    if *pos < bytes.len() && bytes[*pos] == b'\n' {
        *pos += 1;
    }
    let slice = &bytes[start..end];
    let slice = slice.strip_suffix(b"\r").unwrap_or(slice);
    std::str::from_utf8(slice).map_err(|_| "non-UTF8 bytes in HDR header".into())
}

fn parse_hdr_resolution(line: &str) -> Result<(u32, u32, bool, bool), String> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() != 4 {
        return Err(format!("invalid HDR resolution line: {line}"));
    }
    let flip_y = match parts[0] {
        "-Y" => false,
        "+Y" => true,
        _ => return Err(format!("unsupported HDR vertical axis: {}", parts[0])),
    };
    let height: u32 = parts[1]
        .parse()
        .map_err(|_| format!("invalid HDR height: {}", parts[1]))?;
    let flip_x = match parts[2] {
        "+X" => false,
        "-X" => true,
        _ => return Err(format!("unsupported HDR horizontal axis: {}", parts[2])),
    };
    let width: u32 = parts[3]
        .parse()
        .map_err(|_| format!("invalid HDR width: {}", parts[3]))?;
    Ok((width, height, flip_y, flip_x))
}

fn decode_scanline(bytes: &[u8], pos: &mut usize, out: &mut [[u8; 4]]) -> Result<(), String> {
    let w = out.len();
    if *pos + 4 > bytes.len() {
        return Err("truncated HDR scanline".into());
    }
    let b0 = bytes[*pos];
    let b1 = bytes[*pos + 1];
    let b2 = bytes[*pos + 2];
    let b3 = bytes[*pos + 3];

    let is_new_rle =
        (8..=0x7fff).contains(&w) && b0 == 2 && b1 == 2 && (b2 & 0x80) == 0 && {
            let encoded_w = ((b2 as usize) << 8) | (b3 as usize);
            encoded_w == w
        };

    if is_new_rle {
        *pos += 4;
        for channel in 0..4 {
            let mut x = 0usize;
            while x < w {
                if *pos >= bytes.len() {
                    return Err("truncated HDR RLE stream".into());
                }
                let code = bytes[*pos];
                *pos += 1;
                if code == 0 {
                    return Err("invalid zero-length HDR RLE packet".into());
                }
                if code > 128 {
                    let count = (code - 128) as usize;
                    if *pos >= bytes.len() || x + count > w {
                        return Err("corrupt HDR RLE run length".into());
                    }
                    let value = bytes[*pos];
                    *pos += 1;
                    for slot in &mut out[x..x + count] {
                        slot[channel] = value;
                    }
                    x += count;
                } else {
                    let count = code as usize;
                    if *pos + count > bytes.len() || x + count > w {
                        return Err("corrupt HDR RLE literal run".into());
                    }
                    for i in 0..count {
                        out[x + i][channel] = bytes[*pos + i];
                    }
                    *pos += count;
                    x += count;
                }
            }
        }
        return Ok(());
    }

    // Uncompressed or old-style RLE scanline.
    let mut x = 0usize;
    let mut rshift = 0u32;
    while x < w {
        if *pos + 4 > bytes.len() {
            return Err("truncated uncompressed HDR scanline".into());
        }
        let r = bytes[*pos];
        let g = bytes[*pos + 1];
        let b = bytes[*pos + 2];
        let e = bytes[*pos + 3];
        *pos += 4;

        if r == 1 && g == 1 && b == 1 {
            if x == 0 {
                return Err("old-style HDR RLE marker at start of scanline".into());
            }
            let repeat = (e as usize) << rshift;
            if repeat == 0 || x + repeat > w {
                return Err("corrupt old-style HDR RLE repeat count".into());
            }
            let prev = out[x - 1];
            for slot in &mut out[x..x + repeat] {
                *slot = prev;
            }
            x += repeat;
            rshift = rshift.saturating_add(8);
        } else {
            out[x] = [r, g, b, e];
            x += 1;
            rshift = 0;
        }
    }
    Ok(())
}

#[inline]
fn rgbe_to_linear_rgba(rgbe: [u8; 4], inv_exposure: f32) -> [f32; 4] {
    if rgbe[3] == 0 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let scale = 2.0_f32.powi(i32::from(rgbe[3]) - 136) * inv_exposure;
    [
        f32::from(rgbe[0]) * scale,
        f32::from(rgbe[1]) * scale,
        f32::from(rgbe[2]) * scale,
        1.0,
    ]
}

/// Convert an IEEE 754 `f32` to IEEE 754 binary16 (`f16`) bits, clamping
/// non-finite / out-of-range HDR values safely to `[0.0, 65504.0]`.
#[inline]
pub(crate) fn f32_to_f16(value: f32) -> u16 {
    if !value.is_finite() {
        return if value.is_sign_positive() {
            0x7bff // max finite f16 (65504.0)
        } else {
            0x0000
        };
    }
    let clamped = value.clamp(-65504.0, 65504.0);
    let bits = clamped.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let frac = bits & 0x007f_ffff;

    if exp == 0 {
        return sign;
    }
    let new_exp = exp - 127 + 15;
    if new_exp >= 31 {
        return sign | 0x7bff;
    }
    if new_exp <= 0 {
        if new_exp < -10 {
            return sign;
        }
        let mant = frac | 0x0080_0000;
        let shift = (14 - new_exp) as u32;
        let round = 1u32 << (shift - 1);
        let sub = ((mant + round) >> shift) as u16;
        return sign | sub;
    }
    // Round-to-nearest-even in the 10-bit significand.
    let mut half_exp = new_exp as u16;
    let mut half_frac = (frac + 0x0000_0fff + ((frac >> 13) & 1)) >> 13;
    if half_frac >= 0x0400 {
        half_frac = 0;
        half_exp += 1;
        if half_exp >= 31 {
            return sign | 0x7bff;
        }
    }
    sign | (half_exp << 10) | (half_frac as u16)
}

pub(crate) fn encode_rgba16f(pixels: &[[f32; 4]]) -> Vec<u16> {
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for px in pixels {
        out.push(f32_to_f16(px[0].max(0.0)));
        out.push(f32_to_f16(px[1].max(0.0)));
        out.push(f32_to_f16(px[2].max(0.0)));
        out.push(f32_to_f16(px[3].clamp(0.0, 1.0)));
    }
    out
}

fn sample_hdr_equirect(width: u32, height: u32, pixels: &[[f32; 4]], dir: Vec3) -> Vec3 {
    let u = (dir.x.atan2(-dir.z) / std::f32::consts::TAU + 0.5).rem_euclid(1.0);
    let v = (0.5 - dir.y.clamp(-1.0, 1.0).asin() / std::f32::consts::PI).clamp(0.001, 0.999);
    let fx = u * width as f32 - 0.5;
    let fy = v * height as f32 - 0.5;
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let w = width as i32;
    let h = height as i32;
    let fetch = |xi: i32, yi: i32| -> Vec3 {
        let x = xi.rem_euclid(w) as usize;
        let y = yi.clamp(0, h - 1) as usize;
        let p = pixels[y * (width as usize) + x];
        Vec3::new(p[0], p[1], p[2]).clamp(Vec3::ZERO, Vec3::splat(IBL_FIREFLY_CLAMP))
    };
    let c00 = fetch(x0, y0);
    let c10 = fetch(x0 + 1, y0);
    let c01 = fetch(x0, y0 + 1);
    let c11 = fetch(x0 + 1, y0 + 1);
    c00.lerp(c10, tx).lerp(c01.lerp(c11, tx), ty)
}

/// Project incoming radiance onto real SH, then convolve with a cosine lobe.
pub(crate) fn diffuse(
    sky: &SkyAtmosphereParams,
    light: &LightingParams,
    panorama: Option<PanoramaSource<'_>>,
) -> [[f32; 4]; 9] {
    let mut out = [Vec3::ZERO; 9];
    let samples = 4096;
    let sun_dir = light.direction.normalize_or(Vec3::Y);
    let celestial = sky.celestial_direction.normalize_or(Vec3::Y);
    let peak = sky.horizon.max(sky.zenith).max_element();
    let daylight = ((peak - 0.03) / 0.06).clamp(0., 1.);
    let daylight = daylight * daylight * (3. - 2. * daylight);
    for i in 0..samples {
        let y = 1. - 2. * (i as f32 + 0.5) / samples as f32;
        let phi = i as f32 * 2.3999631;
        let r = (1. - y * y).sqrt();
        let n = Vec3::new(r * phi.cos(), y, r * phi.sin());
        let smooth = |x: f32| {
            let t = x.clamp(0., 1.);
            t * t * (3. - 2. * t)
        };
        let color = match panorama {
            Some(PanoramaSource::Hdr {
                width,
                height,
                pixels,
            }) => sample_hdr_equirect(width, height, pixels, n),
            Some(PanoramaSource::Sdr(im)) => {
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
                sample(phase * 0.88 + 0.88).lerp(sample(phase * 0.88), smooth(phase / 0.12))
                    * (1. - 0.23 * water)
                    + light.sun * n.dot(sun_dir).max(0.).powi(700)
            }
            None => {
                sky.horizon.lerp(sky.zenith, smooth(y.abs() / 0.72))
                    + light.sun * n.dot(sun_dir).max(0.).powi(700)
            }
        };
        // Match the panorama night exposure and integrate the static disc and corona into diffuse SH.
        let mut color = if panorama.is_some() && daylight < 1. {
            let target = sky.horizon.lerp(sky.zenith, smooth(y.abs() / 0.72));
            let luminance = color.dot(Vec3::new(0.2126, 0.7152, 0.0722));
            let norm_chroma = (color / luminance.max(0.004)).clamp(Vec3::splat(0.30), Vec3::splat(1.75));
            let cloud_mod = Vec3::splat(0.60).lerp(norm_chroma, smooth((luminance - 0.0005) / 0.0055));
            let cloud_detail = 0.48 + 0.88 * (luminance / (0.015 + luminance));
            (target * cloud_mod * cloud_detail).lerp(color, daylight)
        } else {
            color
        };
        if sky.celestial_strength > 0.001 && sky.celestial_color.max_element() > 0. {
            let r = n.angle_between(celestial) / sky.celestial_radius.clamp(0.005, 0.25);
            let edge = smooth((r - 0.92) / 0.04);
            let corona = 0.24 * (-1.35 * (r - 1.).max(0.)).exp();
            let rim = 1.5 * (-((r - 0.98) / 0.08).powi(2)).exp();
            color = color * edge + sky.celestial_color * sky.celestial_strength * (rim + corona * edge);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn linear_to_rgbe(rgb: [f32; 3]) -> [u8; 4] {
        let peak = rgb[0].max(rgb[1]).max(rgb[2]);
        if peak < 1e-32 {
            return [0, 0, 0, 0];
        }
        let exp = peak.log2().floor() as i32 + 1;
        let scale = 256.0 * 2.0_f32.powi(-exp);
        [
            (rgb[0] * scale).clamp(0.0, 255.0) as u8,
            (rgb[1] * scale).clamp(0.0, 255.0) as u8,
            (rgb[2] * scale).clamp(0.0, 255.0) as u8,
            (exp + 128).clamp(1, 255) as u8,
        ]
    }

    fn encode_hdr_uncompressed(width: u32, height: u32, pixels: &[[f32; 3]]) -> Vec<u8> {
        let mut out = format!(
            "#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {height} +X {width}\n"
        )
        .into_bytes();
        for &rgb in pixels {
            out.extend_from_slice(&linear_to_rgbe(rgb));
        }
        out
    }

    fn encode_hdr_new_rle(
        width: u32,
        height: u32,
        exposure: Option<f32>,
        pixels: &[[f32; 3]],
    ) -> Vec<u8> {
        let mut header = String::from("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n");
        if let Some(exp) = exposure {
            header.push_str(&format!("EXPOSURE={exp}\n"));
        }
        header.push_str(&format!("\n-Y {height} +X {width}\n"));
        let mut out = header.into_bytes();
        let w = width as usize;
        let h = height as usize;
        for row in 0..h {
            out.extend_from_slice(&[2, 2, (w >> 8) as u8, (w & 0xff) as u8]);
            let encoded: Vec<[u8; 4]> = pixels[row * w..(row + 1) * w]
                .iter()
                .map(|&rgb| linear_to_rgbe(rgb))
                .collect();
            for ch in 0..4 {
                // Mix an RLE run (first half) and literal bytes (second half).
                let mut x = 0;
                while x < w {
                    let val = encoded[x][ch];
                    let mut run = 1;
                    while x + run < w && run < 127 && encoded[x + run][ch] == val {
                        run += 1;
                    }
                    if run >= 3 {
                        out.push((128 + run) as u8);
                        out.push(val);
                        x += run;
                    } else {
                        let lit_start = x;
                        x += 1;
                        while x < w && (x - lit_start) < 128 {
                            if x + 2 < w
                                && encoded[x][ch] == encoded[x + 1][ch]
                                && encoded[x][ch] == encoded[x + 2][ch]
                            {
                                break;
                            }
                            x += 1;
                        }
                        let len = x - lit_start;
                        out.push(len as u8);
                        for slot in &encoded[lit_start..x] {
                            out.push(slot[ch]);
                        }
                    }
                }
            }
        }
        out
    }

    #[test]
    fn decode_radiance_hdr_uncompressed_and_rle_preserve_high_dynamic_range() {
        let (w, h) = (16u32, 8u32);
        let mut src = vec![[0.25f32, 0.45, 0.85]; (w * h) as usize];
        // Bright solar disc well above 8-bit SDR ceiling (1.0), plus black pixel.
        src[0] = [0.0, 0.0, 0.0];
        src[5] = [32.0, 24.0, 14.0];
        src[6] = [48.0, 36.0, 18.0];
        src[7] = [18.5, 12.25, 6.5];

        for (label, bytes) in [
            ("uncompressed", encode_hdr_uncompressed(w, h, &src)),
            ("new-style RLE", encode_hdr_new_rle(w, h, None, &src)),
        ] {
            let (dw, dh, decoded) = decode_radiance_hdr(&bytes).unwrap();
            assert_eq!((dw, dh), (w, h), "{label} dimensions");
            assert_eq!(decoded.len(), src.len());
            assert_eq!(decoded[0], [0.0, 0.0, 0.0, 1.0], "{label} zero pixel");
            for (idx, (&expected, &actual)) in src.iter().zip(&decoded).enumerate() {
                assert_eq!(actual[3], 1.0);
                for ch in 0..3 {
                    let tol = expected[ch].abs() * 0.02 + 0.01;
                    assert!(
                        (actual[ch] - expected[ch]).abs() <= tol,
                        "{label} pixel {idx} ch {ch}: got {}, expected {}",
                        actual[ch],
                        expected[ch]
                    );
                }
            }
            assert!(
                decoded[5][0] > 30.0 && decoded[6][0] > 45.0,
                "{label} must preserve HDR luminance > 10.0 without SDR clipping"
            );
        }

        // Verify EXPOSURE scaling divides stored radiance cleanly.
        let exposed = encode_hdr_new_rle(w, h, Some(2.0), &src);
        let (_, _, decoded_exp) = decode_radiance_hdr(&exposed).unwrap();
        assert!((decoded_exp[5][0] - 16.0).abs() < 0.5);

        // Verify invalid headers fail cleanly instead of panicking.
        assert!(decode_radiance_hdr(b"not an hdr").is_err());
        assert!(decode_radiance_hdr(b"#?RADIANCE\nFORMAT=32-bit_rle_xyze\n\n-Y 2 +X 2\n").is_err());
    }

    #[test]
    fn f32_to_f16_preserves_hdr_sun_values_without_overflow() {
        let encoded = encode_rgba16f(&[[0.0, 1.0, 32.0, 1.0], [f32::INFINITY, f32::NAN, 100_000.0, 1.0]]);
        assert_eq!(encoded[0], 0x0000); // 0.0
        assert_eq!(encoded[1], 0x3c00); // 1.0
        assert_eq!(encoded[2], 0x5000); // 32.0
        assert_eq!(encoded[3], 0x3c00); // 1.0
        assert_eq!(encoded[4], 0x7bff); // +Inf -> max finite f16
        assert_eq!(encoded[5], 0x0000); // NaN -> 0.0
        assert_eq!(encoded[6], 0x7bff); // > 65504 -> max finite f16
    }

    #[test]
    fn diffuse_sh_preserves_hdr_sun_energy() {
        let (w, h) = (32u32, 16u32);
        let mut pixels = vec![[0.2f32, 0.3, 0.5, 1.0]; (w * h) as usize];
        // Bright HDR upper-hemisphere sun patch (> 20.0 radiance).
        for y in 2..6 {
            for x in 12..18 {
                pixels[(y * w + x) as usize] = [28.0, 22.0, 14.0, 1.0];
            }
        }
        let sh = diffuse(
            &SkyAtmosphereParams::default(),
            &LightingParams::default(),
            Some(PanoramaSource::Hdr {
                width: w,
                height: h,
                pixels: &pixels,
            }),
        );
        // DC band (sh[0]) should reflect significant HDR energy well above SDR sky average.
        assert!(sh[0][0] > 3.0, "expected HDR DC band > 3.0, got {:?}", sh[0]);
    }
}
