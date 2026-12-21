//! Box filtering and Castaño coverage rescaling for straight-alpha card atlases.

use strata_observe::codes::DiagCode;

pub struct Mip {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[u8; 4]>,
}

const HALF: u8 = 128;
const MIN_STRIP: u32 = 8;

#[derive(Clone, Copy)]
struct Coverage {
    covered: u64,
    total: u64,
}

impl Coverage {
    fn measure(pixels: &[[u8; 4]]) -> Self {
        Self {
            covered: pixels.iter().filter(|p| p[3] >= HALF).count() as u64,
            total: pixels.len() as u64,
        }
    }

    /// Find the scale closest to one giving the desired coverage. With
    /// identical filtered alphas the count can jump across the target.
    /// Distribute those ties between 127 and 128 in stable raster order.
    fn restore(self, pixels: &mut [[u8; 4]]) {
        const UNIT: u32 = 1 << 16;
        const THRESHOLD: u32 = 128 * UNIT - UNIT / 2;
        let mut histogram = [0u64; 257];
        for p in pixels.iter() {
            histogram[p[3] as usize] += 1;
        }
        for i in (0..255).rev() {
            histogram[i] += histogram[i + 1];
        }
        let target =
            ((self.covered * pixels.len() as u64 + self.total / 2) / self.total).min(histogram[1]);
        let initial = histogram[HALF as usize];
        if initial == target {
            return;
        }
        let cutoff = |scale| THRESHOLD.div_ceil(scale).min(256) as usize;
        let (mut low, mut high) = (0, 128 * UNIT);
        for _ in 0..23 {
            let mid = (low + high) / 2;
            let count = histogram[cutoff(mid)];
            if count < target || (count == target && initial > target) {
                low = mid;
            } else {
                high = mid;
            }
        }
        let boundary = cutoff(high);
        let excess = histogram[boundary] - target;
        let ties = histogram[boundary] - histogram[boundary + 1];
        let scale = if excess == ties { low } else { high };
        let mut error = 0;
        for pixel in pixels {
            let alpha = pixel[3];
            pixel[3] = ((u32::from(alpha) * scale + UNIT / 2) / UNIT).min(255) as u8;
            if usize::from(alpha) == boundary && excess < ties {
                error += excess;
                if error >= ties {
                    error -= ties;
                    pixel[3] = HALF - 1;
                }
            }
        }
    }
}

impl Mip {
    /// Apply the same coverage rule when an encoder reduces a footprint
    /// to one color per block.
    pub(super) fn restore_coverage(&mut self, source: &Self) {
        Coverage::measure(&source.pixels).restore(&mut self.pixels);
    }

    /// Partition the full source, including odd trailing rows and columns.
    /// Average RGB directly in fully transparent regions to preserve color dilation.
    /// Packed data maps filter lanes independently, even when A is zero.
    pub(super) fn downsample(&self, width: u32, height: u32, weighted: bool) -> Mip {
        let mut pixels = Vec::with_capacity(width as usize * height as usize);
        let boundary =
            |i: u32, src: u32, dst: u32| (u64::from(i) * u64::from(src) / u64::from(dst)) as usize;
        for y in 0..height {
            let rows = boundary(y, self.height, height)..boundary(y + 1, self.height, height);
            for x in 0..width {
                let cols = boundary(x, self.width, width)..boundary(x + 1, self.width, width);
                let count = (rows.len() * cols.len()) as u64;
                let mut rgb = [0u64; 3];
                let mut weighted_rgb = [0u64; 3];
                let mut alpha = 0u64;
                for row in rows.clone() {
                    let start = row * self.width as usize;
                    for p in &self.pixels[start + cols.start..start + cols.end] {
                        let a = u64::from(p[3]);
                        alpha += a;
                        for c in 0..3 {
                            let value = u64::from(p[c]);
                            rgb[c] += value;
                            if weighted {
                                weighted_rgb[c] += value * a;
                            }
                        }
                    }
                }
                let (rgb, divisor) = if weighted && alpha > 0 {
                    (weighted_rgb, alpha)
                } else {
                    (rgb, count)
                };
                let [r, g, b] = rgb.map(|v| ((v + divisor / 2) / divisor) as u8);
                pixels.push([r, g, b, ((alpha + count / 2) / count) as u8]);
            }
        }
        Mip {
            width,
            height,
            pixels,
        }
    }
}

/// The atlas layout supplies its narrowest horizontal strip in source texels.
/// Stop before that strip would fall below eight pixels, including after a cap.
pub fn mip_chain(
    mut base: Mip,
    cap: u32,
    min_strip_width: Option<u32>,
) -> Result<Vec<Mip>, DiagCode> {
    let source_width = base.width;
    let count = u64::from(source_width) * u64::from(base.height);
    if count == 0 || count > u64::from(u32::MAX) || count != base.pixels.len() as u64 || cap == 0 {
        return Err(DiagCode::ASSET_SEMANTIC);
    }
    let fits = |width| {
        min_strip_width.is_none_or(|strip| {
            strip <= source_width
                && u64::from(strip) * u64::from(width)
                    >= u64::from(MIN_STRIP) * u64::from(source_width)
        })
    };
    let width = base.width.min(cap);
    let height = base.height.min(cap);
    if !fits(width) {
        return Err(DiagCode::ASSET_SEMANTIC);
    }
    let target = min_strip_width.map(|_| Coverage::measure(&base.pixels));
    if (width, height) != (base.width, base.height) {
        base = base.downsample(width, height, target.is_some());
        if let Some(coverage) = target {
            coverage.restore(&mut base.pixels);
        }
    }
    let mut chain = vec![base];
    while let Some(prev) = chain.last() {
        let w = (prev.width / 2).max(1);
        let h = (prev.height / 2).max(1);
        if (w, h) == (prev.width, prev.height) || !fits(w) {
            break;
        }
        let mut mip = prev.downsample(w, h, target.is_some());
        if let Some(coverage) = target {
            coverage.restore(&mut mip.pixels);
        }
        chain.push(mip);
    }
    Ok(chain)
}
