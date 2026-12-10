use std::sync::{Arc, OnceLock, RwLock};

use ab_glyph::{point, Font, FontRef, FontVec, GlyphId, PxScale, ScaleFont};

use super::{Rgba, VectorCanvas};

pub(crate) const CHAKRA_PETCH_SEMIBOLD: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/ChakraPetch-SemiBold.ttf"));
pub(crate) const CHAKRA_PETCH_BOLD: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/ChakraPetch-Bold.ttf"));
pub(crate) const IBM_PLEX_MONO_MEDIUM: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/IBMPlexMono-Medium.ttf"));
pub(crate) const IBM_PLEX_MONO_BOLD: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/IBMPlexMono-Bold.ttf"));

pub(crate) const EMBEDDED_FONT_BYTES: [&[u8]; 4] = [
    CHAKRA_PETCH_SEMIBOLD,
    CHAKRA_PETCH_BOLD,
    IBM_PLEX_MONO_MEDIUM,
    IBM_PLEX_MONO_BOLD,
];

/// Built-in and runtime-registered TrueType font faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontFace {
    /// IBM Plex Mono Medium — tabular telemetry, coordinates, diagnostics.
    Monospace,
    /// Chakra Petch SemiBold — general technical UI labels and controls.
    Sans,
    /// Chakra Petch SemiBold — tactical display headers and callouts.
    Display,
    /// Chakra Petch Bold — high-impact annunciators, titles, and primary headings.
    DisplayBold,
    /// IBM Plex Mono Bold — bold tabular numbers, keycaps, and alerts.
    MonospaceBold,
    /// Runtime-registered custom TrueType font handle returned by [`FontRegistry::register_ttf`].
    Custom(u16),
}

impl FontFace {
    /// Return the bold counterpart for built-in faces.
    pub const fn bold(self) -> Self {
        match self {
            Self::Monospace | Self::MonospaceBold => Self::MonospaceBold,
            Self::Sans | Self::Display | Self::DisplayBold => Self::DisplayBold,
            Self::Custom(id) => Self::Custom(id),
        }
    }
}

/// Measured layout metrics for a text block at a given cap height.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    pub width: f32,
    pub height: f32,
    pub ascent: f32,
    pub descent: f32,
    pub line_height: f32,
    pub line_count: usize,
}

struct BuiltinFonts {
    chakra_semibold: FontRef<'static>,
    chakra_bold: FontRef<'static>,
    mono_medium: FontRef<'static>,
    mono_bold: FontRef<'static>,
}

/// Process-wide TrueType font registry backing [`VectorCanvas`] typography.
pub struct FontRegistry {
    builtins: BuiltinFonts,
    custom: RwLock<Vec<Arc<FontVec>>>,
}

impl FontRegistry {
    /// Access the global font registry initialized with the embedded SIL OFL fonts.
    pub fn global() -> &'static Self {
        static REGISTRY: OnceLock<FontRegistry> = OnceLock::new();
        REGISTRY.get_or_init(|| Self {
            builtins: BuiltinFonts {
                chakra_semibold: FontRef::try_from_slice(CHAKRA_PETCH_SEMIBOLD)
                    .expect("embedded ChakraPetch-SemiBold.ttf is valid"),
                chakra_bold: FontRef::try_from_slice(CHAKRA_PETCH_BOLD)
                    .expect("embedded ChakraPetch-Bold.ttf is valid"),
                mono_medium: FontRef::try_from_slice(IBM_PLEX_MONO_MEDIUM)
                    .expect("embedded IBMPlexMono-Medium.ttf is valid"),
                mono_bold: FontRef::try_from_slice(IBM_PLEX_MONO_BOLD)
                    .expect("embedded IBMPlexMono-Bold.ttf is valid"),
            },
            custom: RwLock::new(Vec::new()),
        })
    }

    /// Register a custom TrueType/OpenType font at runtime and receive a [`FontFace`] handle.
    pub fn register_ttf(&self, ttf_bytes: Vec<u8>) -> Result<FontFace, String> {
        let font = FontVec::try_from_vec(ttf_bytes)
            .map_err(|e| format!("invalid TrueType font data: {e}"))?;
        let mut custom = self
            .custom
            .write()
            .map_err(|_| "font registry lock poisoned".to_owned())?;
        let id = u16::try_from(custom.len()).map_err(|_| "custom font registry capacity reached")?;
        custom.push(Arc::new(font));
        Ok(FontFace::Custom(id))
    }

    /// Number of runtime-registered custom fonts.
    pub fn custom_count(&self) -> usize {
        self.custom.read().map_or(0, |guard| guard.len())
    }

    /// Embedded raw TrueType bytes for built-in faces (useful for tooling and tests).
    pub const fn embedded_ttf_bytes(face: FontFace) -> Option<&'static [u8]> {
        match face {
            FontFace::Monospace => Some(IBM_PLEX_MONO_MEDIUM),
            FontFace::MonospaceBold => Some(IBM_PLEX_MONO_BOLD),
            FontFace::Sans | FontFace::Display => Some(CHAKRA_PETCH_SEMIBOLD),
            FontFace::DisplayBold => Some(CHAKRA_PETCH_BOLD),
            FontFace::Custom(_) => None,
        }
    }

    fn with_font<R>(&self, face: FontFace, f: impl FnOnce(&dyn FontDyn) -> R) -> R {
        match face {
            FontFace::Monospace => f(&self.builtins.mono_medium),
            FontFace::MonospaceBold => f(&self.builtins.mono_bold),
            FontFace::Sans | FontFace::Display => f(&self.builtins.chakra_semibold),
            FontFace::DisplayBold => f(&self.builtins.chakra_bold),
            FontFace::Custom(id) => {
                let custom = self
                    .custom
                    .read()
                    .ok()
                    .and_then(|guard| guard.get(usize::from(id)).cloned());
                if let Some(font) = custom {
                    f(font.as_ref())
                } else {
                    f(&self.builtins.chakra_semibold)
                }
            }
        }
    }
}

/// Object-safe dispatch wrapper around [`ab_glyph::Font`].
trait FontDyn {
    fn metrics(&self, text: &str, cap_height_px: f32) -> TextMetrics;
    fn rasterize(
        &self,
        origin: [f32; 2],
        text: &str,
        cap_height_px: f32,
        plot: &mut dyn FnMut(i32, i32, f32),
    );
}

impl<F: Font> FontDyn for F {
    fn metrics(&self, text: &str, cap_height_px: f32) -> TextMetrics {
        measure_with_font(self, text, cap_height_px)
    }

    fn rasterize(
        &self,
        origin: [f32; 2],
        text: &str,
        cap_height_px: f32,
        plot: &mut dyn FnMut(i32, i32, f32),
    ) {
        rasterize_with_font(self, origin, text, cap_height_px, plot);
    }
}

fn cap_scale<F: Font>(font: &F, cap_height_px: f32) -> PxScale {
    let ref_scale = PxScale::from(100.0);
    let scaled = font.as_scaled(ref_scale);
    let glyph = scaled.scaled_glyph('H');
    let cap_ratio = font
        .outline_glyph(glyph)
        .map(|outline| {
            let bounds = outline.px_bounds();
            (-bounds.min.y).clamp(45.0, 95.0) / 100.0
        })
        .unwrap_or(0.72);
    PxScale::from(cap_height_px / cap_ratio)
}

fn resolve_glyph<F: Font>(font: &F, ch: char) -> GlyphId {
    let id = font.glyph_id(ch);
    if id.0 == 0 && ch != '\0' && !ch.is_whitespace() {
        let fallback = font.glyph_id('?');
        if fallback.0 != 0 {
            return fallback;
        }
    }
    id
}

fn line_advance<F: Font>(font: &F, scale: PxScale, cap_height_px: f32) -> f32 {
    let scaled = font.as_scaled(scale);
    (scaled.ascent() - scaled.descent() + scaled.line_gap()).max(cap_height_px * 1.32)
}

fn measure_line<F: Font>(font: &F, scale: PxScale, line: &str) -> f32 {
    let scaled = font.as_scaled(scale);
    let mut x = 0.0f32;
    let mut prev: Option<GlyphId> = None;
    for ch in line.chars() {
        let id = resolve_glyph(font, ch);
        if let Some(prev_id) = prev {
            x += scaled.kern(prev_id, id);
        }
        x += scaled.h_advance(id);
        prev = Some(id);
    }
    x
}

fn measure_with_font<F: Font>(font: &F, text: &str, cap_height_px: f32) -> TextMetrics {
    if !cap_height_px.is_finite() || cap_height_px <= 0.0 {
        return TextMetrics::default();
    }
    let scale = cap_scale(font, cap_height_px);
    let scaled = font.as_scaled(scale);
    let line_height = line_advance(font, scale, cap_height_px);
    let mut max_width = 0.0f32;
    let mut line_count = 0usize;
    for line in text.split('\n') {
        line_count += 1;
        max_width = max_width.max(measure_line(font, scale, line));
    }
    if text.is_empty() {
        line_count = 0;
    }
    let total_height = if line_count == 0 {
        0.0
    } else {
        cap_height_px + (line_count - 1) as f32 * line_height
    };
    TextMetrics {
        width: max_width,
        height: total_height,
        ascent: scaled.ascent(),
        descent: scaled.descent(),
        line_height,
        line_count,
    }
}

fn rasterize_with_font<F: Font>(
    font: &F,
    origin: [f32; 2],
    text: &str,
    cap_height_px: f32,
    plot: &mut dyn FnMut(i32, i32, f32),
) {
    if !cap_height_px.is_finite()
        || cap_height_px <= 0.0
        || !origin[0].is_finite()
        || !origin[1].is_finite()
        || text.is_empty()
    {
        return;
    }
    let scale = cap_scale(font, cap_height_px);
    let scaled = font.as_scaled(scale);
    let line_step = line_advance(font, scale, cap_height_px);
    for (line_idx, line) in text.split('\n').enumerate() {
        let baseline_y = origin[1] + cap_height_px + line_idx as f32 * line_step;
        let mut caret_x = origin[0];
        let mut prev: Option<GlyphId> = None;
        for ch in line.chars() {
            let id = resolve_glyph(font, ch);
            if let Some(prev_id) = prev {
                caret_x += scaled.kern(prev_id, id);
            }
            let glyph = id.with_scale_and_position(scale, point(caret_x, baseline_y));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let ox = bounds.min.x.floor() as i32;
                let oy = bounds.min.y.floor() as i32;
                outlined.draw(|gx, gy, cov| {
                    if cov > 0.002 {
                        plot(ox + gx as i32, oy + gy as i32, cov);
                    }
                });
            }
            caret_x += scaled.h_advance(id);
            prev = Some(id);
        }
    }
}

#[inline]
fn blend_premul_pixel(
    data: &mut [u8],
    stride_px: usize,
    px: usize,
    py: usize,
    color: Rgba,
    coverage: f32,
) {
    let a_s = (f32::from(color[3]) / 255.0) * coverage.clamp(0.0, 1.0);
    if a_s <= 0.001 {
        return;
    }
    let idx = (py * stride_px + px) * 4;
    let inv = 1.0 - a_s;

    let sr = (f32::from(color[0]) / 255.0) * a_s;
    let sg = (f32::from(color[1]) / 255.0) * a_s;
    let sb = (f32::from(color[2]) / 255.0) * a_s;

    let dst_r = f32::from(data[idx]) / 255.0;
    let dst_g = f32::from(data[idx + 1]) / 255.0;
    let dst_b = f32::from(data[idx + 2]) / 255.0;
    let dst_a = f32::from(data[idx + 3]) / 255.0;

    let out_a = (a_s + dst_a * inv).clamp(0.0, 1.0);
    let out_a_u8 = (out_a * 255.0).round() as u8;
    let out_r = ((sr + dst_r * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
    let out_g = ((sg + dst_g * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
    let out_b = ((sb + dst_b * inv).clamp(0.0, 1.0) * 255.0).round() as u8;

    data[idx] = out_r.min(out_a_u8);
    data[idx + 1] = out_g.min(out_a_u8);
    data[idx + 2] = out_b.min(out_a_u8);
    data[idx + 3] = out_a_u8;
}

fn gaussian_kernel(sigma: f32) -> (usize, Vec<f32>) {
    let sigma = sigma.max(0.5);
    let radius = (sigma * 2.5).ceil().clamp(1.0, 24.0) as usize;
    let mut weights = Vec::with_capacity(radius * 2 + 1);
    let mut sum = 0.0f32;
    let denom = 2.0 * sigma * sigma;
    for i in -(radius as isize)..=(radius as isize) {
        let w = (-(i as f32 * i as f32) / denom).exp();
        weights.push(w);
        sum += w;
    }
    for w in &mut weights {
        *w /= sum;
    }
    (radius, weights)
}

impl VectorCanvas {
    /// Register a runtime TrueType font into the global [`FontRegistry`] and return its handle.
    pub fn register_ttf(&mut self, ttf_bytes: Vec<u8>) -> Result<FontFace, String> {
        FontRegistry::global().register_ttf(ttf_bytes)
    }

    /// Detailed layout metrics for `text` at `height_px` cap height.
    pub fn text_metrics(text: &str, font: FontFace, height_px: f32) -> TextMetrics {
        FontRegistry::global().with_font(font, |f| f.metrics(text, height_px))
    }

    /// Width of the longest line in physical pixels.
    pub fn text_width(text: &str, font: FontFace, height_px: f32) -> f32 {
        Self::text_metrics(text, font, height_px).width
    }

    /// Measure `[width, height]` of `text` in physical pixels.
    pub fn measure_text(&self, text: &str, font: FontFace, height_px: f32) -> [f32; 2] {
        let m = Self::text_metrics(text, font, height_px);
        [m.width, m.height]
    }

    /// Render anti-aliased TrueType glyphs with kerning and premultiplied alpha compositing.
    /// `origin` is the top-left of the first line's cap-height box.
    pub fn text(
        &mut self,
        origin: [f32; 2],
        text: &str,
        font: FontFace,
        height_px: f32,
        color: Rgba,
    ) {
        if color[3] == 0 || text.is_empty() || !height_px.is_finite() || height_px <= 0.0 {
            return;
        }
        let s = self.pixel_scale;
        let phys_origin = [origin[0] * s, origin[1] * s];
        let phys_height = height_px * s;
        let width = self.pixmap.width() as i32;
        let height = self.pixmap.height() as i32;
        let stride = self.pixmap.width() as usize;
        let data = self.pixmap.data_mut();
        FontRegistry::global().with_font(font, |f| {
            f.rasterize(phys_origin, text, phys_height, &mut |px, py, cov| {
                if px >= 0 && py >= 0 && px < width && py < height {
                    blend_premul_pixel(data, stride, px as usize, py as usize, color, cov);
                }
            });
        });
    }

    /// Render anti-aliased TrueType glyphs with a smooth Gaussian phosphor glow / drop-halo.
    #[allow(clippy::too_many_arguments)]
    pub fn glow_text(
        &mut self,
        origin: [f32; 2],
        text: &str,
        font: FontFace,
        height_px: f32,
        color: Rgba,
        glow_color: Rgba,
        glow_radius_px: f32,
    ) {
        if text.is_empty() || !height_px.is_finite() || height_px <= 0.0 {
            return;
        }
        if glow_radius_px.is_finite() && glow_radius_px > 0.25 && glow_color[3] > 0 {
            let s = self.pixel_scale;
            let phys_origin = [origin[0] * s, origin[1] * s];
            let phys_height = height_px * s;
            let phys_glow = glow_radius_px * s;
            let canvas_w = self.pixmap.width() as i32;
            let canvas_h = self.pixmap.height() as i32;
            let (kernel_r, kernel) = gaussian_kernel(phys_glow * 0.65);
            let pad = kernel_r as i32 + 2;

            let mut min_x = i32::MAX;
            let mut min_y = i32::MAX;
            let mut max_x = i32::MIN;
            let mut max_y = i32::MIN;
            let mut samples: Vec<(i32, i32, f32)> = Vec::new();
            FontRegistry::global().with_font(font, |f| {
                f.rasterize(phys_origin, text, phys_height, &mut |px, py, cov| {
                    if px >= -pad
                        && py >= -pad
                        && px < canvas_w + pad
                        && py < canvas_h + pad
                    {
                        min_x = min_x.min(px);
                        min_y = min_y.min(py);
                        max_x = max_x.max(px);
                        max_y = max_y.max(py);
                        samples.push((px, py, cov));
                    }
                });
            });

            if !samples.is_empty() {
                let bx0 = (min_x - pad).max(0);
                let by0 = (min_y - pad).max(0);
                let bx1 = (max_x + pad + 1).min(canvas_w);
                let by1 = (max_y + pad + 1).min(canvas_h);
                if bx1 > bx0 && by1 > by0 {
                    let bw = (bx1 - bx0) as usize;
                    let bh = (by1 - by0) as usize;
                    let mut mask = vec![0.0f32; bw * bh];
                    for (px, py, cov) in samples {
                        if px >= bx0 && px < bx1 && py >= by0 && py < by1 {
                            let i = (py - by0) as usize * bw + (px - bx0) as usize;
                            mask[i] = (mask[i] + cov).min(1.0);
                        }
                    }

                    // Separable 2-pass Gaussian blur for smooth phosphor halo.
                    let mut horiz = vec![0.0f32; bw * bh];
                    for y in 0..bh {
                        let row = y * bw;
                        for x in 0..bw {
                            let mut acc = 0.0f32;
                            for (k, &w) in kernel.iter().enumerate() {
                                let sx = x as isize + k as isize - kernel_r as isize;
                                if sx >= 0 && (sx as usize) < bw {
                                    acc += mask[row + sx as usize] * w;
                                }
                            }
                            horiz[row + x] = acc;
                        }
                    }

                    let stride = self.pixmap.width() as usize;
                    let data = self.pixmap.data_mut();
                    for y in 0..bh {
                        for x in 0..bw {
                            let mut acc = 0.0f32;
                            for (k, &w) in kernel.iter().enumerate() {
                                let sy = y as isize + k as isize - kernel_r as isize;
                                if sy >= 0 && (sy as usize) < bh {
                                    acc += horiz[sy as usize * bw + x] * w;
                                }
                            }
                            let boosted = (acc * 1.55).min(1.0);
                            if boosted > 0.004 {
                                blend_premul_pixel(
                                    data,
                                    stride,
                                    (bx0 as usize) + x,
                                    (by0 as usize) + y,
                                    glow_color,
                                    boosted,
                                );
                            }
                        }
                    }
                }
            }
        }
        self.text(origin, text, font, height_px, color);
    }
}
