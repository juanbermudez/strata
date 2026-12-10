mod font;

pub(crate) use font::EMBEDDED_FONT_BYTES;
pub use font::{FontFace, FontRegistry, TextMetrics};
pub use tiny_skia::Color;

use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4, PI, TAU};
use tiny_skia::{
    FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder, Pixmap,
    PixmapPaint, Point, RadialGradient, Rect, SpreadMode, Stroke, Transform,
};

use super::SingleUiSurface;

pub type Rgba = [u8; 4];

#[derive(Clone, Copy, Debug)]
pub struct LineStyle {
    pub color: Rgba,
    pub width_px: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct ArcGeometry {
    pub center: [f32; 2],
    pub radius: f32,
    /// Radians clockwise from the positive x axis in screen space.
    pub start: f32,
    pub sweep: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ReticleFeedback {
    /// Hit confirmation opacity, from 0 to 1.
    pub hit_flash_01: f32,
    /// Reload progress, from 0 to 1. `None` hides the sweep.
    pub reload_progress_01: Option<f32>,
}

const SIGHT_BACKING: Rgba = [0, 0, 0, 140];

#[derive(Clone, Copy, Debug)]
pub struct RadarContact {
    /// Right and down displacement normalized to the radar radius.
    pub position: [f32; 2],
    pub color: Rgba,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ButtonState {
    pub hovered: bool,
    pub pressed: bool,
    pub selected: bool,
    pub focus_visible: bool,
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ButtonStyle {
    pub fill: Rgba,
    pub active: Rgba,
    pub outline: Rgba,
    pub text: Rgba,
}

struct HitRegion {
    id: u32,
    rect: Rect,
    enabled: bool,
}

/// Draw and hit-test in logical coordinates, rasterizing at `pixel_scale`
/// physical pixels per logical unit (default `1.0`).
pub struct VectorCanvas {
    pixmap: Pixmap,
    pixel_scale: f32,
    hit_regions: Vec<HitRegion>,
    pressed: Option<u32>,
}

impl SingleUiSurface for VectorCanvas {
    fn pixels(&self) -> &[u8] {
        self.pixmap.data()
    }

    fn dimensions(&self) -> (u32, u32) {
        self.pixmap.dimensions()
    }
}

impl VectorCanvas {
    pub fn new(width_px: u32, height_px: u32) -> Result<Self, String> {
        Self::new_scaled(width_px, height_px, 1.0)
    }

    /// Create a high-DPI canvas whose drawing and hit-testing API operates in
    /// `(logical_width, logical_height)` while backing pixels are rasterized at
    /// `pixel_scale` physical pixels per logical unit.
    pub fn new_scaled(
        logical_width: u32,
        logical_height: u32,
        pixel_scale: f32,
    ) -> Result<Self, String> {
        if !pixel_scale.is_finite() || pixel_scale <= 0.0 {
            return Err("invalid canvas pixel scale".into());
        }
        let phys_w = ((logical_width as f32) * pixel_scale).round() as u32;
        let phys_h = ((logical_height as f32) * pixel_scale).round() as u32;
        Ok(Self {
            pixmap: Pixmap::new(phys_w, phys_h).ok_or("invalid canvas dimensions")?,
            pixel_scale,
            hit_regions: Vec::new(),
            pressed: None,
        })
    }

    pub fn pixel_scale(&self) -> f32 {
        self.pixel_scale
    }

    pub fn logical_dimensions(&self) -> (f32, f32) {
        (
            self.pixmap.width() as f32 / self.pixel_scale,
            self.pixmap.height() as f32 / self.pixel_scale,
        )
    }

    #[inline]
    fn draw_transform(&self) -> Transform {
        if (self.pixel_scale - 1.0).abs() <= f32::EPSILON {
            Transform::identity()
        } else {
            Transform::from_scale(self.pixel_scale, self.pixel_scale)
        }
    }

    pub fn pixmap(&self) -> &Pixmap {
        &self.pixmap
    }

    /// Begin drawing a new frame, also discarding old hit regions.
    pub fn clear(&mut self, color: Rgba) {
        let [r, g, b, a] = color;
        self.pixmap.fill(Color::from_rgba8(r, g, b, a));
        self.hit_regions.clear();
    }

    /// Blit a pre-rasterized pixmap at physical pixel coordinates `(x, y)`.
    pub fn blit(&mut self, pixmap: &Pixmap, x: i32, y: i32) {
        self.pixmap.draw_pixmap(
            x,
            y,
            pixmap.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }

    /// Blit a pre-rasterized native-DPI pixmap at logical coordinates `(x, y)`.
    pub fn blit_logical(&mut self, pixmap: &Pixmap, x: f32, y: f32) {
        let px = (x * self.pixel_scale).round() as i32;
        let py = (y * self.pixel_scale).round() as i32;
        self.blit(pixmap, px, py);
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Rgba) {
        let ts = self.draw_transform();
        self.pixmap.fill_rect(rect, &paint(color), ts, None);
    }

    /// Fill `rect` with a vertical linear gradient from `top_color` to `bottom_color`.
    pub fn fill_rect_linear_gradient(
        &mut self,
        rect: Rect,
        top_color: Rgba,
        bottom_color: Rgba,
    ) {
        let path = PathBuilder::from_rect(rect);
        self.fill_path_linear_gradient(
            &path,
            [rect.left(), rect.top()],
            [rect.left(), rect.bottom()],
            &[(0.0, top_color), (1.0, bottom_color)],
        );
    }

    /// Fill `rect` with a horizontal linear gradient from `left_color` to `right_color`.
    pub fn fill_rect_horizontal_gradient(
        &mut self,
        rect: Rect,
        left_color: Rgba,
        right_color: Rgba,
    ) {
        let path = PathBuilder::from_rect(rect);
        self.fill_path_linear_gradient(
            &path,
            [rect.left(), rect.top()],
            [rect.right(), rect.top()],
            &[(0.0, left_color), (1.0, right_color)],
        );
    }

    pub fn fill_path(&mut self, path: &Path, color: Rgba) {
        let ts = self.draw_transform();
        self.pixmap
            .fill_path(path, &paint(color), FillRule::Winding, ts, None);
    }

    fn fill_path_linear_gradient(
        &mut self,
        path: &Path,
        start: [f32; 2],
        end: [f32; 2],
        stops: &[(f32, Rgba)],
    ) {
        if stops.is_empty() {
            return;
        }
        let grad_stops: Vec<GradientStop> = stops
            .iter()
            .map(|&(pos, rgba)| GradientStop::new(pos.clamp(0.0, 1.0), rgba_to_color(rgba)))
            .collect();
        if let Some(shader) = LinearGradient::new(
            Point::from_xy(start[0], start[1]),
            Point::from_xy(end[0], end[1]),
            grad_stops,
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Default::default()
            };
            let ts = self.draw_transform();
            self.pixmap
                .fill_path(path, &paint, FillRule::Winding, ts, None);
        } else {
            self.fill_path(path, stops[0].1);
        }
    }

    fn fill_path_radial_gradient(
        &mut self,
        path: &Path,
        center: [f32; 2],
        radius: f32,
        stops: &[(f32, Rgba)],
    ) {
        if stops.is_empty() || !radius.is_finite() || radius <= 0.0 {
            return;
        }
        let grad_stops: Vec<GradientStop> = stops
            .iter()
            .map(|&(pos, rgba)| GradientStop::new(pos.clamp(0.0, 1.0), rgba_to_color(rgba)))
            .collect();
        let pt = Point::from_xy(center[0], center[1]);
        if let Some(shader) =
            RadialGradient::new(pt, pt, radius, grad_stops, SpreadMode::Pad, Transform::identity())
        {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Default::default()
            };
            let ts = self.draw_transform();
            self.pixmap
                .fill_path(path, &paint, FillRule::Winding, ts, None);
        } else {
            self.fill_path(path, stops[0].1);
        }
    }

    pub fn stroke_path(&mut self, path: &Path, style: LineStyle) {
        if !style.width_px.is_finite() || style.width_px <= 0.0 {
            return;
        }
        let stroke = Stroke {
            width: style.width_px,
            ..Default::default()
        };
        let ts = self.draw_transform();
        self.pixmap
            .stroke_path(path, &paint(style.color), &stroke, ts, None);
    }

    fn stroke_path_rounded(&mut self, path: &Path, style: LineStyle) {
        if !style.width_px.is_finite() || style.width_px <= 0.0 || style.color[3] == 0 {
            return;
        }
        let stroke = Stroke {
            width: style.width_px,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        let ts = self.draw_transform();
        self.pixmap
            .stroke_path(path, &paint(style.color), &stroke, ts, None);
    }

    pub fn line(&mut self, from: [f32; 2], to: [f32; 2], style: LineStyle) {
        let mut builder = PathBuilder::new();
        builder.move_to(from[0], from[1]);
        builder.line_to(to[0], to[1]);
        if let Some(path) = builder.finish() {
            self.stroke_path(&path, style);
        }
    }

    /// Draw a glowing luminous line segment with smooth multi-pass radial halo falloff.
    pub fn glow_line(
        &mut self,
        a: [f32; 2],
        b: [f32; 2],
        color: Rgba,
        width: f32,
        glow_radius: f32,
    ) {
        if ![a[0], a[1], b[0], b[1], width]
            .into_iter()
            .all(f32::is_finite)
            || width <= 0.0
            || color[3] == 0
        {
            return;
        }
        let mut builder = PathBuilder::new();
        builder.move_to(a[0], a[1]);
        builder.line_to(b[0], b[1]);
        let Some(path) = builder.finish() else {
            return;
        };
        self.stroke_path_glow(&path, color, width, glow_radius);
    }

    /// Draw a glowing luminous arc with smooth multi-pass halo falloff.
    pub fn glow_arc(
        &mut self,
        arc: ArcGeometry,
        color: Rgba,
        width: f32,
        glow_radius: f32,
    ) {
        if !width.is_finite() || width <= 0.0 || color[3] == 0 {
            return;
        }
        let Some(path) = build_arc_path(arc) else {
            return;
        };
        self.stroke_path_glow(&path, color, width, glow_radius);
    }

    fn stroke_path_glow(&mut self, path: &Path, color: Rgba, width: f32, glow_radius: f32) {
        if glow_radius.is_finite() && glow_radius > 0.25 {
            for (r_mul, a_mul) in [
                (2.2, 0.09f32),
                (1.45, 0.17),
                (0.85, 0.28),
                (0.40, 0.42),
            ] {
                self.stroke_path_rounded(
                    path,
                    LineStyle {
                        color: scale_alpha(color, a_mul),
                        width_px: width + glow_radius * r_mul,
                    },
                );
            }
        }
        self.stroke_path_rounded(
            path,
            LineStyle {
                color,
                width_px: width,
            },
        );
        if glow_radius.is_finite() && glow_radius >= 1.5 && width >= 1.4 {
            self.stroke_path_rounded(
                path,
                LineStyle {
                    color: brighten(color, 0.55),
                    width_px: (width * 0.42).max(0.75),
                },
            );
        }
    }

    /// Place a whole-pixel border inside the rectangle's snapped bounds.
    pub fn technical_border(&mut self, rect: Rect, style: LineStyle) {
        if let Some(inset) = inset_rect(rect, style.width_px * 0.5, self.pixel_scale) {
            self.stroke_path(&PathBuilder::from_rect(inset), style);
        }
    }

    pub fn beveled_panel(&mut self, rect: Rect, bevel_px: f32, fill: Rgba, border: LineStyle) {
        if !bevel_px.is_finite() {
            return;
        }
        if let Some(path) = chamfered_path(rect, bevel_px) {
            self.fill_path(&path, fill);
            self.stroke_path(&path, border);
        }
    }

    /// Brushed gunmetal/armored panel with 45° chamfers, vertical metallic gradient,
    /// top-edge specular bevel highlight, recessed inner shadow, and crisp corner L-brackets.
    #[allow(clippy::too_many_arguments)]
    pub fn beveled_panel_styled(
        &mut self,
        rect: Rect,
        chamfer: f32,
        top_fill: Rgba,
        bottom_fill: Rgba,
        border: Rgba,
        highlight: Rgba,
        corner_accent: Rgba,
    ) {
        if !chamfer.is_finite() || rect.width() <= 2.0 || rect.height() <= 2.0 {
            return;
        }
        let cut = chamfer.clamp(0.0, rect.width().min(rect.height()) * 0.45);
        let (l, r, t, b) = (rect.left(), rect.right(), rect.top(), rect.bottom());

        // Subtle outer drop-recess shadow for physical separation.
        if let Some(outer_rect) = Rect::from_ltrb(l - 1.0, t - 0.5, r + 1.0, b + 1.5) {
            if let Some(shadow_path) = chamfered_path(outer_rect, cut + 0.5) {
                self.fill_path(&shadow_path, [3, 5, 8, 120]);
            }
        }

        // Main chamfered panel body with vertical metallic gradient.
        let Some(body) = chamfered_path(rect, cut) else {
            return;
        };
        let mid_fill = lerp_rgba(top_fill, bottom_fill, 0.45);
        self.fill_path_linear_gradient(
            &body,
            [l, t],
            [l, b],
            &[(0.0, top_fill), (0.38, mid_fill), (1.0, bottom_fill)],
        );

        // Subtle upper brushed sheen band.
        if let Some(sheen_rect) = Rect::from_xywh(
            l + cut * 0.5 + 1.0,
            t + 1.0,
            (rect.width() - cut - 2.0).max(0.0),
            (rect.height() * 0.28).min(36.0),
        ) {
            self.fill_rect_linear_gradient(
                sheen_rect,
                scale_alpha(highlight, 0.16),
                [highlight[0], highlight[1], highlight[2], 0],
            );
        }

        // Inner recessed shadow frame for armored thickness.
        if let Some(inner) = Rect::from_ltrb(l + 3.0, t + 3.0, r - 3.0, b - 3.0) {
            if let Some(inner_path) = chamfered_path(inner, (cut - 2.0).max(0.0)) {
                self.stroke_path(
                    &inner_path,
                    LineStyle {
                        color: [4, 7, 10, 115],
                        width_px: 1.0,
                    },
                );
            }
        }

        // Outer border contour.
        self.stroke_path(
            &body,
            LineStyle {
                color: border,
                width_px: 1.25,
            },
        );

        // Specular top-edge and upper-left bevel highlight.
        let hl = LineStyle {
            color: highlight,
            width_px: 1.25,
        };
        self.line([l + cut + 0.5, t + 1.0], [r - cut - 0.5, t + 1.0], hl);
        if cut >= 2.0 {
            self.line([l + 1.0, t + cut], [l + cut, t + 1.0], scale_line(hl, 0.78));
            self.line([r - cut, t + 1.0], [r - 1.0, t + cut], scale_line(hl, 0.55));
        }

        // Recessed bottom & right inner shadow lip.
        let sh = LineStyle {
            color: [0, 0, 0, 145],
            width_px: 1.4,
        };
        self.line([l + cut, b - 1.0], [r - cut, b - 1.0], sh);
        self.line([r - 1.0, t + cut], [r - 1.0, b - cut], scale_line(sh, 0.7));

        // Crisp corner L-brackets / chamfer accents.
        if corner_accent[3] > 0 {
            let arm = (rect.width().min(rect.height()) * 0.15).clamp(6.0, 18.0);
            let accent_style = LineStyle {
                color: corner_accent,
                width_px: 1.8,
            };
            let draw_corner = |canvas: &mut Self, pts: &[[f32; 2]]| {
                let mut pb = PathBuilder::new();
                pb.move_to(pts[0][0], pts[0][1]);
                for p in &pts[1..] {
                    pb.line_to(p[0], p[1]);
                }
                if let Some(p) = pb.finish() {
                    canvas.stroke_path(&p, accent_style);
                }
            };
            let c_arm = (arm - cut * 0.5).max(4.0);
            // Top-left
            draw_corner(
                self,
                &[
                    [l + 0.5, t + cut + c_arm],
                    [l + 0.5, t + cut],
                    [l + cut, t + 0.5],
                    [l + cut + c_arm, t + 0.5],
                ],
            );
            // Top-right
            draw_corner(
                self,
                &[
                    [r - cut - c_arm, t + 0.5],
                    [r - cut, t + 0.5],
                    [r - 0.5, t + cut],
                    [r - 0.5, t + cut + c_arm],
                ],
            );
            // Bottom-left
            draw_corner(
                self,
                &[
                    [l + 0.5, b - cut - c_arm],
                    [l + 0.5, b - cut],
                    [l + cut, b - 0.5],
                    [l + cut + c_arm, b - 0.5],
                ],
            );
            // Bottom-right
            draw_corner(
                self,
                &[
                    [r - cut - c_arm, b - 0.5],
                    [r - cut, b - 0.5],
                    [r - 0.5, b - cut],
                    [r - 0.5, b - cut - c_arm],
                ],
            );
        }

        // Subtle recessed corner fasteners on larger hardware panels.
        if rect.width() >= 96.0 && rect.height() >= 56.0 {
            let off_x = (cut + 6.5).min(rect.width() * 0.15);
            let off_y = (cut + 6.5).min(rect.height() * 0.22);
            for [rx, ry] in [
                [l + off_x, t + off_y],
                [r - off_x, t + off_y],
                [l + off_x, b - off_y],
                [r - off_x, b - off_y],
            ] {
                self.fill_circle([rx, ry], 2.0, [8, 12, 16, 200]);
                self.fill_circle([rx - 0.4, ry - 0.4], 1.0, scale_alpha(highlight, 0.45));
            }
        }
    }

    /// Compute the inset display glass rectangle inside a [`Self::crt_frame`] housing.
    pub fn crt_inner_rect(rect: Rect) -> Option<Rect> {
        let bezel = (rect.width().min(rect.height()) * 0.055).clamp(4.0, 9.0);
        Rect::from_ltrb(
            rect.left() + bezel,
            rect.top() + bezel,
            rect.right() - bezel,
            rect.bottom() - bezel,
        )
    }

    /// Deeply recessed physical CRT housing with outer metallic bevel, dark inset glass well,
    /// inner phosphor glow edge, corner alignment ticks, and subtle baked micro-scanlines.
    pub fn crt_frame(&mut self, rect: Rect, bezel_color: Rgba, accent_color: Rgba) {
        if rect.width() <= 8.0 || rect.height() <= 8.0 {
            return;
        }
        let bezel = (rect.width().min(rect.height()) * 0.055).clamp(4.0, 9.0);
        let chamfer = (bezel * 0.85).clamp(3.0, 8.0);

        // Outer metallic housing bezel.
        if let Some(outer) = chamfered_path(rect, chamfer) {
            self.fill_path_linear_gradient(
                &outer,
                [rect.left(), rect.top()],
                [rect.left(), rect.bottom()],
                &[
                    (0.0, brighten(bezel_color, 0.22)),
                    (0.5, bezel_color),
                    (1.0, darken(bezel_color, 0.58)),
                ],
            );
            self.stroke_path(
                &outer,
                LineStyle {
                    color: darken(bezel_color, 0.35),
                    width_px: 1.25,
                },
            );
        }
        // Top outer highlight & bottom catch light.
        self.line(
            [rect.left() + chamfer, rect.top() + 0.75],
            [rect.right() - chamfer, rect.top() + 0.75],
            LineStyle {
                color: brighten(bezel_color, 0.42),
                width_px: 1.0,
            },
        );

        // Mid recessed sloped wall for physical CRT depth.
        let mid_inset = bezel * 0.48;
        if let Some(mid_rect) = Rect::from_ltrb(
            rect.left() + mid_inset,
            rect.top() + mid_inset,
            rect.right() - mid_inset,
            rect.bottom() - mid_inset,
        ) {
            if let Some(mid_path) = chamfered_path(mid_rect, (chamfer * 0.55).max(2.0)) {
                self.fill_path_linear_gradient(
                    &mid_path,
                    [mid_rect.left(), mid_rect.top()],
                    [mid_rect.left(), mid_rect.bottom()],
                    &[
                        (0.0, darken(bezel_color, 0.22)),
                        (1.0, darken(bezel_color, 0.45)),
                    ],
                );
            }
        }

        // Deep inset phosphor glass well.
        let Some(well) = Self::crt_inner_rect(rect) else {
            return;
        };
        let well_path = chamfered_path(well, (chamfer * 0.35).max(1.5))
            .unwrap_or_else(|| PathBuilder::from_rect(well));
        let cx = (well.left() + well.right()) * 0.5;
        let cy = (well.top() + well.bottom()) * 0.5;
        let grad_r = (well.width().hypot(well.height()) * 0.58).max(1.0);
        let glass_center = lerp_rgba([7, 13, 18, 255], accent_color, 0.09);
        let glass_mid = lerp_rgba([4, 8, 12, 255], accent_color, 0.04);
        let glass_edge = [2, 4, 7, 255];
        self.fill_path_radial_gradient(
            &well_path,
            [cx, cy],
            grad_r,
            &[(0.0, glass_center), (0.65, glass_mid), (1.0, glass_edge)],
        );

        // Subtle baked micro-scanlines inside the CRT glass well.
        let mut y = well.top() + 1.5;
        let scan_style = LineStyle {
            color: [0, 0, 0, 38],
            width_px: 1.0,
        };
        while y < well.bottom() - 1.0 {
            self.line([well.left() + 1.0, y], [well.right() - 1.0, y], scan_style);
            y += 3.0;
        }

        // Faint diagonal upper-left glass reflection sweep.
        let mut glint = PathBuilder::new();
        glint.move_to(well.left() + 2.0, well.top() + 2.0);
        glint.line_to(well.left() + well.width() * 0.46, well.top() + 2.0);
        glint.line_to(well.left() + 2.0, well.top() + well.height() * 0.38);
        glint.close();
        if let Some(glint_path) = glint.finish() {
            self.fill_path_linear_gradient(
                &glint_path,
                [well.left(), well.top()],
                [
                    well.left() + well.width() * 0.32,
                    well.top() + well.height() * 0.28,
                ],
                &[(0.0, [215, 240, 255, 22]), (1.0, [215, 240, 255, 0])],
            );
        }

        // Inner phosphor glow edge + crisp accent border.
        self.stroke_path(
            &well_path,
            LineStyle {
                color: scale_alpha(accent_color, 0.18),
                width_px: 3.5,
            },
        );
        self.stroke_path(
            &well_path,
            LineStyle {
                color: scale_alpha(accent_color, 0.62),
                width_px: 1.0,
            },
        );

        // 4 subtle inner corner alignment ticks.
        let tick = (well.width().min(well.height()) * 0.08).clamp(4.0, 10.0);
        let tick_style = LineStyle {
            color: scale_alpha(accent_color, 0.85),
            width_px: 1.25,
        };
        let (wl, wr, wt, wb) = (
            well.left() + 3.0,
            well.right() - 3.0,
            well.top() + 3.0,
            well.bottom() - 3.0,
        );
        for (x0, y0, dx, dy) in [
            (wl, wt, 1.0, 1.0),
            (wr, wt, -1.0, 1.0),
            (wl, wb, 1.0, -1.0),
            (wr, wb, -1.0, -1.0),
        ] {
            self.line([x0, y0], [x0 + dx * tick, y0], tick_style);
            self.line([x0, y0], [x0, y0 + dy * tick], tick_style);
        }
    }

    /// Crisp military keycap pill (`[C]`, `[G]`, `[E]`, `[TAB]`) with chamfered bezel
    /// and centered bold TrueType label.
    pub fn keycap_badge(&mut self, origin: [f32; 2], key_label: &str, active: bool, color: Rgba) {
        if !origin[0].is_finite() || !origin[1].is_finite() {
            return;
        }
        let font = FontFace::MonospaceBold;
        let font_h = 11.5;
        let text_w = Self::text_width(key_label, font, font_h);
        let height = 22.0;
        let width = (text_w + 14.0).max(24.0);
        let Some(rect) = Rect::from_xywh(origin[0], origin[1], width, height) else {
            return;
        };
        let chamfer = 3.5;

        // 3D physical keycap skirt / bottom lip.
        if let Some(skirt) = Rect::from_xywh(origin[0], origin[1] + 2.0, width, height) {
            if let Some(skirt_path) = chamfered_path(skirt, chamfer) {
                self.fill_path(&skirt_path, [4, 7, 10, 225]);
            }
        }

        let Some(cap) = chamfered_path(rect, chamfer) else {
            return;
        };
        if active {
            self.stroke_path(
                &cap,
                LineStyle {
                    color: scale_alpha(color, 0.34),
                    width_px: 4.5,
                },
            );
            self.fill_path_linear_gradient(
                &cap,
                [rect.left(), rect.top()],
                [rect.left(), rect.bottom()],
                &[
                    (0.0, brighten(color, 0.32)),
                    (0.55, color),
                    (1.0, darken(color, 0.72)),
                ],
            );
            self.stroke_path(
                &cap,
                LineStyle {
                    color: brighten(color, 0.55),
                    width_px: 1.25,
                },
            );
        } else {
            self.fill_path_linear_gradient(
                &cap,
                [rect.left(), rect.top()],
                [rect.left(), rect.bottom()],
                &[(0.0, [42, 51, 60, 248]), (1.0, [19, 24, 30, 248])],
            );
            self.stroke_path(
                &cap,
                LineStyle {
                    color: scale_alpha(color, 0.68),
                    width_px: 1.15,
                },
            );
        }

        // Specular top bevel edge.
        self.line(
            [rect.left() + chamfer, rect.top() + 1.0],
            [rect.right() - chamfer, rect.top() + 1.0],
            LineStyle {
                color: if active {
                    [255, 255, 255, 165]
                } else {
                    [175, 200, 218, 95]
                },
                width_px: 1.0,
            },
        );

        let ink = if active {
            if luminance(color) >= 0.30 {
                [10, 14, 18, 250]
            } else {
                [245, 250, 255, 255]
            }
        } else {
            brighten(color, 0.18)
        };
        self.text(
            [
                rect.left() + (rect.width() - text_w) * 0.5,
                rect.top() + (rect.height() - font_h) * 0.5 - 0.5,
            ],
            key_label,
            font,
            font_h,
            ink,
        );
    }

    /// Industrial backlit cockpit pushbutton with dark metallic collar, translucent acrylic lens,
    /// luminous halo when lit, and crisp bold TrueType legend.
    pub fn pushbutton_backlit(&mut self, rect: Rect, label: &str, color: Rgba, lit: bool) {
        if rect.width() <= 8.0 || rect.height() <= 8.0 {
            return;
        }
        let outer_chamfer = (rect.width().min(rect.height()) * 0.12).clamp(3.0, 6.0);

        // Recessed outer mounting collar.
        if let Some(collar) = chamfered_path(rect, outer_chamfer) {
            self.fill_path_linear_gradient(
                &collar,
                [rect.left(), rect.top()],
                [rect.left(), rect.bottom()],
                &[(0.0, [28, 34, 42, 255]), (1.0, [10, 13, 18, 255])],
            );
            self.stroke_path(
                &collar,
                LineStyle {
                    color: [66, 78, 90, 220],
                    width_px: 1.2,
                },
            );
        }
        self.line(
            [rect.left() + outer_chamfer, rect.top() + 0.8],
            [rect.right() - outer_chamfer, rect.top() + 0.8],
            LineStyle {
                color: [120, 142, 160, 120],
                width_px: 1.0,
            },
        );

        let inset = (rect.width().min(rect.height()) * 0.09).clamp(3.0, 5.0);
        let Some(lens_rect) = Rect::from_ltrb(
            rect.left() + inset,
            rect.top() + inset,
            rect.right() - inset,
            rect.bottom() - inset,
        ) else {
            return;
        };
        let lens_chamfer = (outer_chamfer * 0.6).max(2.0);
        let Some(lens) = chamfered_path(lens_rect, lens_chamfer) else {
            return;
        };

        let cx = (lens_rect.left() + lens_rect.right()) * 0.5;
        let cy = (lens_rect.top() + lens_rect.bottom()) * 0.5;

        if lit {
            // Backlit bloom halo spilling onto the dark metallic collar.
            self.stroke_path(
                &lens,
                LineStyle {
                    color: scale_alpha(color, 0.20),
                    width_px: 8.5,
                },
            );
            self.stroke_path(
                &lens,
                LineStyle {
                    color: scale_alpha(color, 0.42),
                    width_px: 4.0,
                },
            );
            // Hot internal backlit radial lens gradient.
            let grad_r = (lens_rect.width().max(lens_rect.height()) * 0.72).max(1.0);
            self.fill_path_radial_gradient(
                &lens,
                [cx, cy - lens_rect.height() * 0.08],
                grad_r,
                &[
                    (0.0, brighten(color, 0.52)),
                    (0.55, color),
                    (1.0, darken(color, 0.62)),
                ],
            );
            self.stroke_path(
                &lens,
                LineStyle {
                    color: brighten(color, 0.65),
                    width_px: 1.25,
                },
            );
        } else {
            // Deep unlit tinted acrylic cap.
            let top = lerp_rgba([24, 30, 37, 255], color, 0.16);
            let bot = lerp_rgba([12, 15, 20, 255], color, 0.08);
            self.fill_path_linear_gradient(
                &lens,
                [lens_rect.left(), lens_rect.top()],
                [lens_rect.left(), lens_rect.bottom()],
                &[(0.0, top), (1.0, bot)],
            );
            self.stroke_path(
                &lens,
                LineStyle {
                    color: scale_alpha(color, 0.34),
                    width_px: 1.0,
                },
            );
        }

        // Glossy top acrylic lens highlight strip.
        if let Some(gloss) = Rect::from_xywh(
            lens_rect.left() + lens_chamfer,
            lens_rect.top() + 1.5,
            (lens_rect.width() - lens_chamfer * 2.0).max(0.0),
            (lens_rect.height() * 0.24).clamp(2.5, 9.0),
        ) {
            self.fill_rect_linear_gradient(
                gloss,
                [255, 255, 255, if lit { 88 } else { 26 }],
                [255, 255, 255, 0],
            );
        }

        // Bottom status indicator slit.
        let bar_w = (lens_rect.width() * 0.48).max(8.0);
        if let Some(slit) = Rect::from_xywh(
            cx - bar_w * 0.5,
            lens_rect.bottom() - 4.5,
            bar_w,
            2.2,
        ) {
            self.fill_rect(
                slit,
                if lit {
                    brighten(color, 0.80)
                } else {
                    scale_alpha(color, 0.28)
                },
            );
        }

        // Centered bold stenciled legend auto-fitted to the lens width.
        let face = FontFace::DisplayBold;
        let max_h = (lens_rect.height() * 0.34).clamp(8.0, 17.0);
        let avail_w = (lens_rect.width() - 10.0).max(4.0);
        let unit_w = (Self::text_width(label, face, 10.0) / 10.0).max(0.1);
        let font_h = max_h.min(avail_w / unit_w);
        if font_h >= 6.5 {
            let tw = Self::text_width(label, face, font_h);
            let tx = cx - tw * 0.5;
            let ty = cy - font_h * 0.5 - 1.5;
            if lit {
                let ink = if luminance(color) >= 0.30 {
                    [10, 14, 18, 245]
                } else {
                    [246, 251, 255, 255]
                };
                self.text([tx, ty], label, face, font_h, ink);
            } else {
                self.text(
                    [tx, ty],
                    label,
                    face,
                    font_h,
                    scale_alpha(brighten(color, 0.25), 0.65),
                );
            }
        }
    }

    /// Realistic circular backlit instrument gauge with metallic rim, major/minor ticks,
    /// redline warning arc, glowing tapered needle + hub cap, and crisp TrueType readouts.
    #[allow(clippy::too_many_arguments)]
    pub fn analog_gauge(
        &mut self,
        center: [f32; 2],
        radius: f32,
        value_01: f32,
        label: &str,
        value_text: &str,
        accent: Rgba,
        warn_threshold: f32,
    ) {
        if ![center[0], center[1], radius, value_01, warn_threshold]
            .into_iter()
            .all(f32::is_finite)
            || radius < 12.0
        {
            return;
        }
        let val = value_01.clamp(0.0, 1.0);
        let has_redline = warn_threshold <= 0.999;
        let warn = warn_threshold.clamp(0.0, 1.0);
        let alert: Rgba = [242, 66, 54, 255];
        let active_col = if has_redline && val >= warn {
            alert
        } else {
            accent
        };

        // 240-degree sweep from bottom-left (150°) clockwise through top to bottom-right (390°).
        let start_ang = 5.0 * PI / 6.0;
        let sweep_ang = 4.0 * PI / 3.0;

        // Outer machined drop shadow + metallic bezel ring.
        self.fill_circle([center[0], center[1] + 1.5], radius + 1.5, [3, 5, 8, 165]);
        if let Some(bezel_path) = circle_path(center, radius) {
            self.fill_path_linear_gradient(
                &bezel_path,
                [center[0], center[1] - radius],
                [center[0], center[1] + radius],
                &[
                    (0.0, [92, 106, 120, 255]),
                    (0.45, [44, 53, 62, 255]),
                    (1.0, [20, 25, 31, 255]),
                ],
            );
            self.stroke_path(
                &bezel_path,
                LineStyle {
                    color: [12, 16, 22, 230],
                    width_px: 1.25,
                },
            );
        }

        // Recessed dark backlit dial face.
        let face_r = radius * 0.88;
        if let Some(face_path) = circle_path(center, face_r) {
            self.fill_path_radial_gradient(
                &face_path,
                [center[0], center[1] - face_r * 0.15],
                face_r * 1.08,
                &[
                    (0.0, lerp_rgba([20, 29, 36, 255], active_col, 0.08)),
                    (0.75, [10, 15, 20, 255]),
                    (1.0, [5, 8, 12, 255]),
                ],
            );
            self.stroke_path(
                &face_path,
                LineStyle {
                    color: [110, 130, 148, 95],
                    width_px: 1.0,
                },
            );
        }

        // Scale arc track + redline danger band + glowing active arc.
        let arc_r = radius * 0.72;
        let arc_w = (radius * 0.095).clamp(2.5, 7.0);
        let full_arc = ArcGeometry {
            center,
            radius: arc_r,
            start: start_ang,
            sweep: sweep_ang,
        };
        self.arc(
            full_arc,
            LineStyle {
                color: [32, 46, 56, 175],
                width_px: arc_w,
            },
        );
        if has_redline {
            let redline = ArcGeometry {
                center,
                radius: arc_r,
                start: start_ang + sweep_ang * warn,
                sweep: sweep_ang * (1.0 - warn),
            };
            self.arc(
                redline,
                LineStyle {
                    color: [220, 48, 42, 145],
                    width_px: arc_w,
                },
            );
        }
        if val > 0.004 {
            let active_arc = ArcGeometry {
                center,
                radius: arc_r,
                start: start_ang,
                sweep: sweep_ang * val,
            };
            self.glow_arc(active_arc, active_col, arc_w * 0.78, arc_w * 0.85);
        }

        // Major & minor calibration tick marks.
        let total_ticks = 32u32;
        for i in 0..=total_ticks {
            let frac = i as f32 / total_ticks as f32;
            let ang = start_ang + sweep_ang * frac;
            let major = i % 4 == 0;
            let r_outer = radius * 0.84;
            let r_inner = radius * if major { 0.65 } else { 0.76 };
            let col = if has_redline && frac >= warn {
                [245, 78, 66, if major { 235 } else { 155 }]
            } else if frac <= val {
                scale_alpha(brighten(active_col, 0.3), if major { 0.92 } else { 0.55 })
            } else {
                [145, 168, 184, if major { 170 } else { 85 }]
            };
            self.line(
                radial(center, r_inner, ang),
                radial(center, r_outer, ang),
                LineStyle {
                    color: col,
                    width_px: if major { 1.6 } else { 0.95 },
                },
            );
        }

        // Glowing tapered needle (drawn beneath the center legend contrast plate so labels stay legible).
        let needle_ang = start_ang + sweep_ang * val;
        let tip = radial(center, radius * 0.78, needle_ang);
        let tail = radial(center, -radius * 0.16, needle_ang);
        self.glow_line(
            center,
            tip,
            scale_alpha(active_col, 0.82),
            (radius * 0.040).clamp(1.3, 2.8),
            (radius * 0.085).clamp(2.2, 5.5),
        );
        let perp_a = needle_ang + FRAC_PI_2;
        let half_base = (radius * 0.044).clamp(1.4, 3.2);
        let b1 = radial(tail, half_base, perp_a);
        let b2 = radial(tail, -half_base, perp_a);
        let mut needle = PathBuilder::new();
        needle.move_to(tip[0], tip[1]);
        needle.line_to(b1[0], b1[1]);
        needle.line_to(b2[0], b2[1]);
        needle.close();
        if let Some(needle_path) = needle.finish() {
            self.fill_path(&needle_path, [242, 248, 255, 255]);
        }

        // Layered metallic center hub cap.
        self.fill_circle(center, radius * 0.145, [12, 16, 22, 255]);
        self.fill_circle(center, radius * 0.105, [76, 90, 104, 255]);
        self.fill_circle(
            [center[0] - radius * 0.025, center[1] - radius * 0.025],
            radius * 0.042,
            brighten(active_col, 0.45),
        );

        // Top instrument label drawn above the needle with crisp dark optical contrast backing.
        if !label.is_empty() {
            let label_h = (radius * 0.155).clamp(7.0, 11.5);
            let lw = Self::text_width(label, FontFace::DisplayBold, label_h);
            let lx = center[0] - lw * 0.5;
            let ly = center[1] - radius * 0.44;
            for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                self.text(
                    [lx + dx, ly + dy],
                    label,
                    FontFace::DisplayBold,
                    label_h,
                    [6, 10, 14, 235],
                );
            }
            self.text(
                [lx, ly],
                label,
                FontFace::DisplayBold,
                label_h,
                [214, 230, 240, 245],
            );
        }

        // Crisp glowing tabular value readout in the bottom dial cutout.
        if !value_text.is_empty() {
            let val_h = (radius * 0.25).clamp(8.5, 17.0);
            let vw = Self::text_width(value_text, FontFace::MonospaceBold, val_h);
            self.glow_text(
                [center[0] - vw * 0.5, center[1] + radius * 0.34],
                value_text,
                FontFace::MonospaceBold,
                val_h,
                brighten(active_col, 0.35),
                scale_alpha(active_col, 0.72),
                3.5,
            );
        }
    }

    /// Smooth or segmented multi-stop telemetry / thermal gradient bar
    /// (e.g., teal -> amber -> crimson). Pass `segments <= 1` for a smooth bar,
    /// or `segments > 1` for crisp segmented cells.
    pub fn gradient_bar(
        &mut self,
        rect: Rect,
        fill_01: f32,
        segments: u16,
        colors: &[(f32, Rgba)],
    ) {
        if !fill_01.is_finite() || rect.width() <= 2.0 || rect.height() <= 2.0 {
            return;
        }
        let fill = fill_01.clamp(0.0, 1.0);
        let default_stops: [(f32, Rgba); 3] = [
            (0.0, [48, 214, 198, 255]),
            (0.6, [242, 176, 48, 255]),
            (1.0, [238, 62, 52, 255]),
        ];
        let stops = if colors.is_empty() {
            &default_stops[..]
        } else {
            colors
        };

        // Recessed trough housing.
        self.fill_rect(rect, [8, 12, 16, 235]);
        self.technical_border(
            rect,
            LineStyle {
                color: [56, 72, 86, 190],
                width_px: 1.0,
            },
        );

        let Some(inner) = Rect::from_ltrb(
            rect.left() + 2.0,
            rect.top() + 2.0,
            rect.right() - 2.0,
            rect.bottom() - 2.0,
        ) else {
            return;
        };

        if segments <= 1 {
            let active_w = inner.width() * fill;
            if let Some(active_rect) =
                Rect::from_xywh(inner.left(), inner.top(), active_w, inner.height())
            {
                let path = PathBuilder::from_rect(active_rect);
                self.fill_path_linear_gradient(
                    &path,
                    [inner.left(), inner.top()],
                    [inner.right(), inner.top()],
                    stops,
                );
                // Top specular gloss strip.
                if let Some(gloss) = Rect::from_xywh(
                    active_rect.left(),
                    active_rect.top(),
                    active_rect.width(),
                    (active_rect.height() * 0.34).max(1.0),
                ) {
                    self.fill_rect(gloss, [255, 255, 255, 42]);
                }
                // Luminous leading edge tip.
                let tip_col = brighten(sample_gradient_stops(stops, fill), 0.65);
                self.glow_line(
                    [active_rect.right(), active_rect.top()],
                    [active_rect.right(), active_rect.bottom()],
                    tip_col,
                    1.5,
                    3.0,
                );
            }
            return;
        }

        let segs = f32::from(segments);
        let pitch = inner.width() / segs;
        let gap = (pitch * 0.18).clamp(1.25, 3.5).min(pitch * 0.45);
        let cell_w = (pitch - gap).max(1.0);
        for i in 0..segments {
            let x = inner.left() + f32::from(i) * pitch;
            let pos = (f32::from(i) + 0.5) / segs;
            let col = sample_gradient_stops(stops, pos);
            let Some(cell) = Rect::from_xywh(x, inner.top(), cell_w, inner.height()) else {
                continue;
            };
            // Inactive dim background cell.
            self.fill_rect(cell, lerp_rgba([16, 22, 28, 220], col, 0.10));

            let level = (fill * segs - f32::from(i)).clamp(0.0, 1.0);
            if level > 0.005 {
                if let Some(lit_rect) =
                    Rect::from_xywh(x, inner.top(), cell.width() * level, inner.height())
                {
                    self.fill_rect(lit_rect, col);
                    if let Some(gloss) = Rect::from_xywh(
                        lit_rect.left(),
                        lit_rect.top(),
                        lit_rect.width(),
                        (lit_rect.height() * 0.32).max(1.0),
                    ) {
                        self.fill_rect(gloss, [255, 255, 255, 48]);
                    }
                }
            }
        }
    }

    /// Compact sight with caller-driven spread, charge, heat and lock state.
    #[allow(clippy::too_many_arguments)]
    pub fn reticle_dynamic(
        &mut self,
        center: [f32; 2],
        inner_r: f32,
        outer_r: f32,
        charge_01: f32,
        heat_01: f32,
        locked: bool,
        primary_color: Rgba,
        alert_color: Rgba,
    ) {
        self.reticle_dynamic_with_feedback(
            center,
            inner_r,
            outer_r,
            charge_01,
            heat_01,
            locked,
            primary_color,
            alert_color,
            ReticleFeedback::default(),
        );
    }

    /// Draw the compact sight with optional hit confirmation and reload sweep.
    #[allow(clippy::too_many_arguments)]
    pub fn reticle_dynamic_with_feedback(
        &mut self,
        center: [f32; 2],
        inner_r: f32,
        outer_r: f32,
        charge_01: f32,
        heat_01: f32,
        locked: bool,
        primary_color: Rgba,
        alert_color: Rgba,
        feedback: ReticleFeedback,
    ) {
        if ![center[0], center[1], inner_r, outer_r, charge_01, heat_01]
            .into_iter()
            .all(f32::is_finite)
            || inner_r <= 2.0
            || outer_r <= inner_r
        {
            return;
        }
        let (log_w, log_h) = self.logical_dimensions();
        let scale = (log_w.min(log_h) / 1080.0).clamp(0.75, 2.0);
        let spread = inner_r.clamp(8.5 * scale, 26.0 * scale);
        let gauge_r = outer_r.clamp(spread + 4.0 * scale, spread + 7.0 * scale);
        let charge = charge_01.clamp(0.0, 1.0);
        let heat = heat_01.clamp(0.0, 1.0);

        let sight_color = if locked { alert_color } else { primary_color };

        // 4 diagonal quarter-circle aperture arcs (leaving clean open cardinal channels).
        for quad in [0.0_f32, FRAC_PI_2, PI, 3.0 * FRAC_PI_2] {
            self.sight_arc(
                ArcGeometry {
                    center,
                    radius: spread,
                    start: quad + 0.34,
                    sweep: 0.88,
                },
                scale_alpha(sight_color, if locked { 0.96 } else { 0.86 }),
                1.35,
            );
        }

        // 4 crisp directional chevrons at the cardinal axes that tighten inward on target lock.
        let chev_r = spread + if locked { 1.4 * scale } else { 3.2 * scale };
        let chev_d = 3.2 * scale;
        let chev_w = 2.6 * scale;
        let mut chevrons = PathBuilder::new();
        for (dx, dy) in [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)] {
            let px = -dy;
            let py = dx;
            let tip_x = center[0] + dx * (chev_r - chev_d);
            let tip_y = center[1] + dy * (chev_r - chev_d);
            let tail_x = center[0] + dx * chev_r;
            let tail_y = center[1] + dy * chev_r;
            chevrons.move_to(tail_x + px * chev_w, tail_y + py * chev_w);
            chevrons.line_to(tip_x, tip_y);
            chevrons.line_to(tail_x - px * chev_w, tail_y - py * chev_w);
        }
        if let Some(path) = chevrons.finish() {
            self.stroke_sight(&path, sight_color, 1.45);
        }

        // Pinpoint center dot with crisp dark contrast halo.
        self.sight_dot(center, 1.25, sight_color);

        // Right-hand charge gauge and left-hand thermal gauge, both filling upward from their lower ends.
        let charge_color = if charge >= 0.99 {
            primary_color
        } else {
            lerp_rgba(alert_color, primary_color, charge)
        };
        let heat_color = lerp_rgba(primary_color, alert_color, heat);
        for (start, sweep, amount, color) in [
            (0.55, -1.10, charge, charge_color),
            (PI - 0.55, 1.10, heat, heat_color),
        ] {
            let track = ArcGeometry {
                center,
                radius: gauge_r,
                start,
                sweep,
            };
            self.sight_arc(track, scale_alpha(color, 0.24), 1.35);
            if amount > 0.01 {
                self.sight_arc(
                    ArcGeometry {
                        sweep: sweep * amount,
                        ..track
                    },
                    color,
                    1.75,
                );
            }
        }

        if let Some(progress) = feedback
            .reload_progress_01
            .filter(|value| value.is_finite())
        {
            self.sight_arc(
                ArcGeometry {
                    center,
                    radius: gauge_r + 3.5 * scale,
                    start: -FRAC_PI_2,
                    sweep: TAU * progress.clamp(0.0, 1.0),
                },
                primary_color,
                1.3,
            );
        }
        if feedback.hit_flash_01.is_finite() && feedback.hit_flash_01 > 0.0 {
            let mut hit = PathBuilder::new();
            for angle in [FRAC_PI_4, -FRAC_PI_4, PI - FRAC_PI_4, PI + FRAC_PI_4] {
                let [x0, y0] = radial(center, spread * 0.52, angle);
                let [x1, y1] = radial(center, spread * 0.84, angle);
                hit.move_to(x0, y0);
                hit.line_to(x1, y1);
            }
            if let Some(path) = hit.finish() {
                let flash = scale_alpha(brighten(alert_color, 0.5), feedback.hit_flash_01);
                self.stroke_sight(&path, flash, 1.5);
            }
        }
    }

    /// Draw four corner brackets and a small center diamond on a transparent sprite or overlay.
    pub fn draw_target_lock_glyph(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        locked: bool,
        primary: Color,
        accent: Color,
    ) {
        if ![cx, cy, radius].into_iter().all(f32::is_finite) || radius <= 0.0 {
            return;
        }
        let corner = radius * FRAC_1_SQRT_2;
        let arm = radius * if locked { 0.39 } else { 0.27 };
        let mut brackets = PathBuilder::new();
        for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let x = cx + sx * corner;
            let y = cy + sy * corner;
            brackets.move_to(x - sx * arm, y);
            brackets.line_to(x, y);
            brackets.line_to(x, y - sy * arm);
        }
        let color = if locked {
            color_to_rgba(accent)
        } else {
            color_to_rgba(primary)
        };
        if let Some(path) = brackets.finish() {
            self.stroke_sight(&path, color, 1.5);
        }
        if let Some(path) = diamond_path([cx, cy], radius * 0.23) {
            self.stroke_sight(
                &path,
                scale_alpha(color, if locked { 0.8 } else { 0.45 }),
                1.3,
            );
        }
    }

    /// Draw a hollow lead diamond with a center pinpoint.
    pub fn draw_lead_pip_glyph(&mut self, cx: f32, cy: f32, radius: f32, color: Color) {
        if ![cx, cy, radius].into_iter().all(f32::is_finite) || radius <= 0.0 {
            return;
        }
        let center = [cx, cy];
        let color = color_to_rgba(color);
        if let Some(path) = diamond_path(center, radius) {
            self.stroke_sight(&path, color, 1.3);
        }
        self.sight_dot(center, (radius * 0.24).min(0.9), color);
    }

    /// Draw a four-tick convergence cross with an open center.
    pub fn draw_convergence_cross(&mut self, cx: f32, cy: f32, radius: f32, color: Color) {
        if ![cx, cy, radius].into_iter().all(f32::is_finite) || radius <= 0.0 {
            return;
        }
        let gap = radius * 0.47;
        let mut ticks = PathBuilder::new();
        for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            ticks.move_to(cx + dx * gap, cy + dy * gap);
            ticks.line_to(cx + dx * radius, cy + dy * radius);
        }
        if let Some(path) = ticks.finish() {
            self.stroke_sight(&path, color_to_rgba(color), 1.3);
        }
    }

    /// Draw a projected ground ellipse and a short center tick.
    pub fn draw_ground_ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, color: Color) {
        if ![cx, cy, rx, ry].into_iter().all(f32::is_finite) || rx <= 0.0 || ry <= 0.0 {
            return;
        }
        let Some(bounds) = Rect::from_ltrb(cx - rx, cy - ry, cx + rx, cy + ry) else {
            return;
        };
        let mut outline = PathBuilder::new();
        outline.push_oval(bounds);
        let tick = (ry * 0.40).min(2.4);
        outline.move_to(cx, cy - tick);
        outline.line_to(cx, cy + tick);
        if let Some(path) = outline.finish() {
            self.stroke_sight(&path, color_to_rgba(color), 1.3);
        }
    }

    fn stroke_sight(&mut self, path: &Path, color: Rgba, width: f32) {
        self.stroke_path_rounded(
            path,
            LineStyle {
                color: sight_backing(color),
                width_px: width + 1.4,
            },
        );
        self.stroke_path(
            path,
            LineStyle {
                color,
                width_px: width,
            },
        );
    }

    fn sight_arc(&mut self, arc: ArcGeometry, color: Rgba, width: f32) {
        if let Some(path) = build_arc_path(arc) {
            self.stroke_sight(&path, color, width);
        }
    }

    fn sight_dot(&mut self, center: [f32; 2], radius: f32, color: Rgba) {
        self.fill_circle(center, radius + 0.9, sight_backing(color));
        self.fill_circle(center, radius, color);
    }

    /// Clean chamfered orthogonal node-graph connector trace with directional tick
    /// and terminal sockets for tech / skill trees.
    pub fn graph_connector(
        &mut self,
        from: [f32; 2],
        to: [f32; 2],
        color: Rgba,
        width: f32,
        active: bool,
    ) {
        if ![from[0], from[1], to[0], to[1], width]
            .into_iter()
            .all(f32::is_finite)
            || width <= 0.0
        {
            return;
        }
        let dx = to[0] - from[0];
        let dy = to[1] - from[1];
        let mut pb = PathBuilder::new();
        pb.move_to(from[0], from[1]);

        let (mid_pt, dir): ([f32; 2], [f32; 2]) = if dx.abs() < 2.0 || dy.abs() < 2.0 {
            pb.line_to(to[0], to[1]);
            let mid = [(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5];
            let len = dx.hypot(dy).max(1.0);
            (mid, [dx / len, dy / len])
        } else if dx.abs() >= dy.abs() {
            // Horizontal exit -> 45° chamfered bridge -> horizontal entry.
            let mid_x = (from[0] + to[0]) * 0.5;
            let diag = (dy.abs() * 0.5).min(dx.abs() * 0.38);
            let sdx = dx.signum();
            let p1 = [mid_x - sdx * diag, from[1]];
            let p2 = [mid_x + sdx * diag, to[1]];
            pb.line_to(p1[0], p1[1]);
            pb.line_to(p2[0], p2[1]);
            pb.line_to(to[0], to[1]);
            let mid = [(p1[0] + p2[0]) * 0.5, (p1[1] + p2[1]) * 0.5];
            let seg_dx = p2[0] - p1[0];
            let seg_dy = p2[1] - p1[1];
            let len = seg_dx.hypot(seg_dy).max(1.0);
            (mid, [seg_dx / len, seg_dy / len])
        } else {
            // Vertical exit -> 45° chamfered bridge -> vertical entry.
            let mid_y = (from[1] + to[1]) * 0.5;
            let diag = (dx.abs() * 0.5).min(dy.abs() * 0.38);
            let sdy = dy.signum();
            let p1 = [from[0], mid_y - sdy * diag];
            let p2 = [to[0], mid_y + sdy * diag];
            pb.line_to(p1[0], p1[1]);
            pb.line_to(p2[0], p2[1]);
            pb.line_to(to[0], to[1]);
            let mid = [(p1[0] + p2[0]) * 0.5, (p1[1] + p2[1]) * 0.5];
            let seg_dx = p2[0] - p1[0];
            let seg_dy = p2[1] - p1[1];
            let len = seg_dx.hypot(seg_dy).max(1.0);
            (mid, [seg_dx / len, seg_dy / len])
        };

        let Some(path) = pb.finish() else {
            return;
        };
        if active {
            self.stroke_path_glow(&path, color, width, width * 2.4);
        } else {
            self.stroke_path_rounded(
                &path,
                LineStyle {
                    color: scale_alpha(color, 0.35),
                    width_px: (width * 0.85).max(1.0),
                },
            );
        }

        // Directional chevron tick at midpoint.
        let chev_len = (width * 2.8).clamp(4.5, 9.0);
        let perp = [-dir[1], dir[0]];
        let tip = [mid_pt[0] + dir[0] * chev_len * 0.5, mid_pt[1] + dir[1] * chev_len * 0.5];
        let wing1 = [
            mid_pt[0] - dir[0] * chev_len * 0.5 + perp[0] * chev_len * 0.55,
            mid_pt[1] - dir[1] * chev_len * 0.5 + perp[1] * chev_len * 0.55,
        ];
        let wing2 = [
            mid_pt[0] - dir[0] * chev_len * 0.5 - perp[0] * chev_len * 0.55,
            mid_pt[1] - dir[1] * chev_len * 0.5 - perp[1] * chev_len * 0.55,
        ];
        let mut chev = PathBuilder::new();
        chev.move_to(wing1[0], wing1[1]);
        chev.line_to(tip[0], tip[1]);
        chev.line_to(wing2[0], wing2[1]);
        if let Some(chev_path) = chev.finish() {
            let c = if active {
                brighten(color, 0.45)
            } else {
                scale_alpha(color, 0.45)
            };
            self.stroke_path_rounded(
                &chev_path,
                LineStyle {
                    color: c,
                    width_px: (width * 0.9).max(1.2),
                },
            );
        }

        // Terminal sockets.
        let sock_r = (width * 1.45).clamp(2.5, 5.0);
        for pt in [from, to] {
            if active {
                self.fill_circle(pt, sock_r + 1.5, scale_alpha(color, 0.30));
                self.fill_circle(pt, sock_r, color);
                self.fill_circle(pt, sock_r * 0.45, [245, 252, 255, 255]);
            } else {
                self.fill_circle(pt, sock_r, [16, 22, 28, 235]);
                if let Some(ring) = circle_path(pt, sock_r) {
                    self.stroke_path(
                        &ring,
                        LineStyle {
                            color: scale_alpha(color, 0.45),
                            width_px: 1.0,
                        },
                    );
                }
            }
        }
    }

    pub fn fill_circle(&mut self, center: [f32; 2], radius: f32, color: Rgba) {
        if let Some(path) = circle_path(center, radius) {
            self.fill_path(&path, color);
        }
    }

    /// Fill an angular pie sector defined by `arc` (center, radius, start angle, sweep angle).
    pub fn fill_sector(&mut self, arc: ArcGeometry, color: Rgba) {
        if ![arc.center[0], arc.center[1], arc.radius, arc.start, arc.sweep]
            .into_iter()
            .all(f32::is_finite)
            || arc.radius <= 0.0
            || arc.sweep.abs() < 1e-4
        {
            return;
        }
        let steps = ((arc.sweep.abs() * arc.radius / 3.0).ceil() as usize).clamp(8, 64);
        let mut pb = PathBuilder::new();
        pb.move_to(arc.center[0], arc.center[1]);
        for i in 0..=steps {
            let a = arc.start + arc.sweep * (i as f32 / steps as f32);
            pb.line_to(
                arc.center[0] + a.cos() * arc.radius,
                arc.center[1] + a.sin() * arc.radius,
            );
        }
        pb.close();
        if let Some(path) = pb.finish() {
            self.fill_path(&path, color);
        }
    }

    pub fn segmented_bar(
        &mut self,
        rect: Rect,
        segments: u16,
        gap_px: f32,
        amount: f32,
        colors: [Rgba; 2],
    ) {
        if segments == 0 || !gap_px.is_finite() || !amount.is_finite() {
            return;
        }
        let pitch = rect.width() / f32::from(segments);
        for i in 0..segments {
            let x = rect.left() + f32::from(i) * pitch;
            let gap = gap_px.max(0.0).min(pitch);
            if let Some(segment) = Rect::from_xywh(x, rect.top(), pitch - gap, rect.height()) {
                let level =
                    (amount.clamp(0.0, 1.0) * f32::from(segments) - f32::from(i)).clamp(0.0, 1.0);
                self.fill_rect(segment, colors[0]);
                if let Some(active) =
                    Rect::from_xywh(x, rect.top(), segment.width() * level, rect.height())
                {
                    self.fill_rect(active, colors[1]);
                }
            }
        }
    }

    pub fn arc(&mut self, geometry: ArcGeometry, style: LineStyle) {
        if let Some(path) = build_arc_path(geometry) {
            self.stroke_path(&path, style);
        }
    }

    pub fn radial_gauge(
        &mut self,
        geometry: ArcGeometry,
        amount: f32,
        track: LineStyle,
        active: LineStyle,
    ) {
        self.arc(geometry, track);
        self.arc(
            ArcGeometry {
                sweep: geometry.sweep * amount.clamp(0.0, 1.0),
                ..geometry
            },
            active,
        );
    }

    pub fn radar(
        &mut self,
        center: [f32; 2],
        radius: f32,
        grid: LineStyle,
        contacts: &[RadarContact],
    ) {
        let sweep = TAU;
        for ring in [radius * 0.5, radius] {
            self.arc(
                ArcGeometry {
                    center,
                    radius: ring,
                    start: 0.0,
                    sweep,
                },
                grid,
            );
        }
        for axis in [0.0, FRAC_PI_2] {
            self.line(
                radial(center, radius, axis),
                radial(center, -radius, axis),
                grid,
            );
        }
        for contact in contacts {
            let [x, y] = contact.position;
            if x * x + y * y <= 1.0 {
                let mut builder = PathBuilder::new();
                builder.push_circle(center[0] + x * radius, center[1] + y * radius, 2.0);
                if let Some(path) = builder.finish() {
                    self.fill_path(&path, contact.color);
                }
            }
        }
    }

    pub fn compass_ticks(
        &mut self,
        rect: Rect,
        heading_degrees: f32,
        span_degrees: f32,
        style: LineStyle,
    ) {
        if !heading_degrees.is_finite()
            || !(0.0..=360.0).contains(&span_degrees)
            || span_degrees == 0.0
        {
            return;
        }
        let start = heading_degrees.rem_euclid(360.0) - span_degrees * 0.5;
        let first = (start / 5.0).ceil() as i32;
        let last = ((start + span_degrees) / 5.0).floor() as i32;
        for tick in first..=last {
            let x = rect.left() + (tick as f32 * 5.0 - start) / span_degrees * rect.width();
            let height = rect.height() * if tick % 6 == 0 { 1.0 } else { 0.38 };
            self.line([x, rect.top()], [x, rect.top() + height], style);
        }
    }

    pub fn reticle(&mut self, center: [f32; 2], gap_px: f32, radius: f32, style: LineStyle) {
        for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            self.line(
                [center[0] + dx * gap_px, center[1] + dy * gap_px],
                [center[0] + dx * radius, center[1] + dy * radius],
                style,
            );
        }
    }

    /// A boresight and symmetric ladder around a caller-projected aim point.
    pub fn combiner_markings(&mut self, center: [f32; 2], spacing: f32, style: LineStyle) {
        self.reticle(center, spacing * 0.24, spacing * 0.62, style);
        for row in [-3i16, -2, -1, 1, 2, 3] {
            let y = center[1] + f32::from(row) * spacing;
            let inner = spacing * 0.58;
            let outer = spacing * if row % 2 == 0 { 1.48 } else { 1.12 };
            for sign in [-1.0, 1.0] {
                let x = center[0] + sign * outer;
                self.line([center[0] + sign * inner, y], [x, y], style);
                self.line(
                    [x, y],
                    [x, y + f32::from(row.signum()) * spacing * 0.2],
                    style,
                );
            }
        }
    }

    pub fn button(
        &mut self,
        id: u32,
        rect: Rect,
        label: &str,
        state: ButtonState,
        style: ButtonStyle,
    ) {
        self.control(id, rect, label, state, style, false);
    }

    pub fn tab(
        &mut self,
        id: u32,
        rect: Rect,
        label: &str,
        state: ButtonState,
        style: ButtonStyle,
    ) {
        self.control(id, rect, label, state, style, true);
    }

    fn control(
        &mut self,
        id: u32,
        rect: Rect,
        label: &str,
        state: ButtonState,
        style: ButtonStyle,
        tab: bool,
    ) {
        self.hit_regions.push(HitRegion {
            id,
            rect,
            enabled: !state.disabled,
        });
        let active = !state.disabled && (state.hovered || state.pressed || state.selected);
        let color = if active { style.active } else { style.fill };
        let outline = if state.focus_visible && !state.disabled {
            style.text
        } else {
            style.outline
        };
        let border = LineStyle {
            color: outline,
            width_px: if state.focus_visible && !state.disabled {
                2.0
            } else {
                1.0
            },
        };
        if tab {
            self.fill_rect(rect, color);
            self.technical_border(rect, border);
        } else {
            self.beveled_panel(rect, rect.height() * 0.19, color, border);
        }
        let face = FontFace::Sans;
        let height = (rect.height() * 0.49).min(28.0);
        let pad = rect.height() * 0.22;
        let width_per_px = Self::text_width(label, face, 7.0) / 7.0;
        let height = height.min((rect.width() - pad * 2.0) / width_per_px.max(1.0));
        if height >= 7.0 {
            let width = Self::text_width(label, face, height);
            let text_color = if state.disabled {
                [
                    style.text[0],
                    style.text[1],
                    style.text[2],
                    style.text[3] / 2,
                ]
            } else {
                style.text
            };
            self.text(
                [
                    rect.left() + (rect.width() - width) * 0.5,
                    rect.top() + (rect.height() - height) * 0.5,
                ],
                label,
                face,
                height,
                text_color,
            );
        }
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<u32> {
        self.hit_regions
            .iter()
            .rev()
            .find(|region| {
                let rect = region.rect;
                x >= rect.left() && x < rect.right() && y >= rect.top() && y < rect.bottom()
            })
            .and_then(|region| region.enabled.then_some(region.id))
    }

    pub fn pointer_down(&mut self, x: f32, y: f32) {
        self.pressed = self.hit_test(x, y);
    }

    /// Activate only if the primary press and release belong to the same control.
    pub fn pointer_up(&mut self, x: f32, y: f32) -> Option<u32> {
        self.pressed
            .take()
            .filter(|&id| self.hit_test(x, y) == Some(id))
    }

    pub fn cancel_pointer(&mut self) {
        self.pressed = None;
    }
}

fn rgba_to_color([r, g, b, a]: Rgba) -> Color {
    Color::from_rgba8(r, g, b, a)
}

fn color_to_rgba(color: Color) -> Rgba {
    let color = color.to_color_u8();
    [color.red(), color.green(), color.blue(), color.alpha()]
}

fn sight_backing(color: Rgba) -> Rgba {
    scale_alpha(SIGHT_BACKING, f32::from(color[3]) / 255.0)
}

fn paint([r, g, b, a]: Rgba) -> Paint<'static> {
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color_rgba8(r, g, b, a);
    paint
}

fn scale_alpha([r, g, b, a]: Rgba, factor: f32) -> Rgba {
    [r, g, b, (f32::from(a) * factor.clamp(0.0, 1.0)).round() as u8]
}

fn scale_line(style: LineStyle, alpha_factor: f32) -> LineStyle {
    LineStyle {
        color: scale_alpha(style.color, alpha_factor),
        width_px: style.width_px,
    }
}

fn lerp_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    [
        mix(a[0], b[0]),
        mix(a[1], b[1]),
        mix(a[2], b[2]),
        mix(a[3], b[3]),
    ]
}

fn brighten(c: Rgba, amount: f32) -> Rgba {
    lerp_rgba(c, [255, 255, 255, c[3]], amount)
}

fn darken(c: Rgba, factor: f32) -> Rgba {
    let f = factor.clamp(0.0, 1.0);
    [
        (f32::from(c[0]) * f).round() as u8,
        (f32::from(c[1]) * f).round() as u8,
        (f32::from(c[2]) * f).round() as u8,
        c[3],
    ]
}

fn luminance([r, g, b, _]: Rgba) -> f32 {
    (0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)) / 255.0
}

fn sample_gradient_stops(stops: &[(f32, Rgba)], t: f32) -> Rgba {
    if stops.is_empty() {
        return [255, 255, 255, 255];
    }
    if stops.len() == 1 {
        return stops[0].1;
    }
    let t = t.clamp(0.0, 1.0);
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for pair in stops.windows(2) {
        let (p0, c0) = pair[0];
        let (p1, c1) = pair[1];
        if t <= p1 {
            let span = (p1 - p0).max(1e-5);
            return lerp_rgba(c0, c1, (t - p0) / span);
        }
    }
    stops[stops.len() - 1].1
}

fn chamfered_path(rect: Rect, bevel_px: f32) -> Option<Path> {
    let cut = bevel_px.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    let (l, r, t, b) = (rect.left(), rect.right(), rect.top(), rect.bottom());
    let mut builder = PathBuilder::new();
    builder.move_to(l + cut, t);
    for (x, y) in [
        (r - cut, t),
        (r, t + cut),
        (r, b - cut),
        (r - cut, b),
        (l + cut, b),
        (l, b - cut),
        (l, t + cut),
    ] {
        builder.line_to(x, y);
    }
    builder.close();
    builder.finish()
}

fn circle_path(center: [f32; 2], radius: f32) -> Option<Path> {
    if ![center[0], center[1], radius].into_iter().all(f32::is_finite) || radius <= 0.0 {
        return None;
    }
    let mut builder = PathBuilder::new();
    builder.push_circle(center[0], center[1], radius);
    builder.finish()
}

fn diamond_path([x, y]: [f32; 2], radius: f32) -> Option<Path> {
    let mut path = PathBuilder::new();
    path.move_to(x, y - radius);
    path.line_to(x + radius, y);
    path.line_to(x, y + radius);
    path.line_to(x - radius, y);
    path.close();
    path.finish()
}

fn build_arc_path(geometry: ArcGeometry) -> Option<Path> {
    let ArcGeometry {
        center,
        radius,
        start,
        sweep,
    } = geometry;
    if ![center[0], center[1], radius, start, sweep]
        .into_iter()
        .all(f32::is_finite)
        || radius <= 0.0
        || sweep == 0.0
    {
        return None;
    }
    let sweep = sweep.clamp(-TAU, TAU);
    let count = (radius * sweep.abs() / 2.5).ceil().clamp(8.0, 720.0) as u16;
    let mut builder = PathBuilder::new();
    let [x, y] = radial(center, radius, start);
    builder.move_to(x, y);
    for i in 1..=count {
        let [x, y] = radial(
            center,
            radius,
            start + sweep * f32::from(i) / f32::from(count),
        );
        builder.line_to(x, y);
    }
    builder.finish()
}

fn inset_rect(rect: Rect, half_stroke: f32, pixel_scale: f32) -> Option<Rect> {
    let snap = |v: f32| (v * pixel_scale).round() / pixel_scale;
    Rect::from_ltrb(
        snap(rect.left()) + half_stroke,
        snap(rect.top()) + half_stroke,
        snap(rect.right()) - half_stroke,
        snap(rect.bottom()) - half_stroke,
    )
}

fn radial(center: [f32; 2], radius: f32, radians: f32) -> [f32; 2] {
    let (sin, cos) = radians.sin_cos();
    [center[0] + cos * radius, center[1] + sin * radius]
}

#[cfg(test)]
mod tests {
    use super::*;

    type DrawGlyph = fn(&mut VectorCanvas, f32, f32, f32, Color);
    const GLYPHS: [DrawGlyph; 5] = [
        |canvas, x, y, r, color| canvas.draw_target_lock_glyph(x, y, r, false, color, color),
        |canvas, x, y, r, color| canvas.draw_target_lock_glyph(x, y, r, true, color, color),
        VectorCanvas::draw_lead_pip_glyph,
        VectorCanvas::draw_convergence_cross,
        |canvas, x, y, r, color| canvas.draw_ground_ellipse(x, y, r, r * 0.45, color),
    ];

    #[test]
    fn targeting_glyphs_have_crisp_coverage_and_fit_small_sprites() {
        let color = Color::from_rgba8(70, 235, 240, 255);
        for draw in GLYPHS {
            let mut canvas = VectorCanvas::new(25, 25).unwrap();
            draw(&mut canvas, 12.5, 12.5, 8.0, color);
            assert!(canvas
                .pixels()
                .chunks_exact(4)
                .any(|p| p[2] > 190 && p[3] > 225));
            assert!(canvas
                .pixels()
                .chunks_exact(4)
                .any(|p| (1..120).contains(&p[3])));
            for (index, p) in canvas.pixels().chunks_exact(4).enumerate() {
                if p[3] > 0 {
                    assert!((2..23).contains(&(index % 25)));
                    assert!((2..23).contains(&(index / 25)));
                }
            }
        }
    }

    #[test]
    fn targeting_glyphs_handle_degenerate_sizes_and_clip_at_canvas_edges() {
        let color = Color::from_rgba8(70, 235, 240, 255);
        for draw in GLYPHS {
            let mut canvas = VectorCanvas::new(1, 1).unwrap();
            for radius in [0.0, -1.0, f32::NAN, f32::INFINITY] {
                draw(&mut canvas, 0.5, 0.5, radius, color);
            }
            draw(&mut canvas, f32::NAN, 0.5, 2.0, color);
            draw(&mut canvas, 0.5, 0.5, 2.0, Color::TRANSPARENT);
            assert_eq!(canvas.pixels(), &[0; 4]);

            draw(&mut canvas, 0.0, 0.0, 0.35, color);
            assert!(canvas.pixels()[3] > 0);
        }
    }

    #[test]
    fn dynamic_reticle_keeps_its_aperture_and_draws_hit_and_reload_feedback() {
        let center = [40.5, 40.5];
        let primary = [70, 235, 240, 255];
        let accent = [250, 170, 46, 255];
        let mut canvas = VectorCanvas::new(81, 81).unwrap();
        canvas.reticle_dynamic(center, 20.0, 52.0, 0.8, 0.65, false, primary, accent);
        let base = canvas.pixmap().clone();
        assert!(base.pixel(40, 40).unwrap().alpha() > 200);
        assert_eq!(base.pixel(45, 40).unwrap().alpha(), 0);
        assert_eq!(base.pixel(40, 10).unwrap().alpha(), 0);

        canvas.clear([0; 4]);
        canvas.reticle_dynamic_with_feedback(
            center,
            20.0,
            52.0,
            0.8,
            0.65,
            false,
            primary,
            accent,
            ReticleFeedback {
                hit_flash_01: 1.0,
                reload_progress_01: Some(0.25),
            },
        );
        assert_eq!(base.pixel(50, 50).unwrap().alpha(), 0);
        assert!(canvas.pixmap().pixel(50, 50).unwrap().alpha() > 180);
        assert_eq!(base.pixel(40, 13).unwrap().alpha(), 0);
        assert!(canvas.pixmap().pixel(40, 13).unwrap().alpha() > 180);
    }

    #[test]
    fn scaled_canvas_preserves_logical_geometry_gradients_and_crisp_text() {
        assert!(VectorCanvas::new_scaled(64, 64, 0.0).is_err());
        assert!(VectorCanvas::new_scaled(64, 64, -1.0).is_err());
        assert!(VectorCanvas::new_scaled(64, 64, f32::NAN).is_err());

        let mut c = VectorCanvas::new_scaled(80, 40, 2.0).unwrap();
        assert_eq!(c.dimensions(), (160, 80));
        assert_eq!(c.logical_dimensions(), (80.0, 40.0));
        assert!((c.pixel_scale() - 2.0).abs() < 1e-6);

        // Vertical linear gradient from red (top) to blue (bottom) over logical y=[0..40]
        // must span the FULL physical height [0..80], not stop halfway at y=40!
        c.fill_rect_linear_gradient(
            Rect::from_xywh(0.0, 0.0, 80.0, 40.0).unwrap(),
            [255, 0, 0, 255],
            [0, 0, 255, 255],
        );
        let top = c.pixmap().pixel(80, 1).unwrap();
        let mid = c.pixmap().pixel(80, 40).unwrap();
        let bot = c.pixmap().pixel(80, 78).unwrap();
        assert!(top.red() > 220 && top.blue() < 35, "top={top:?}");
        assert!(
            mid.red() > 90 && mid.blue() > 90,
            "gradient failed to scale into physical pixels: mid={mid:?}"
        );
        assert!(bot.blue() > 220 && bot.red() < 35, "bot={bot:?}");

        // TrueType text at logical [10, 10] height 14 must rasterize around physical [20, 20]..[.., 48].
        c.clear([0, 0, 0, 255]);
        c.text([10.0, 10.0], "H", FontFace::DisplayBold, 14.0, [255, 255, 255, 255]);
        let mut min_y = u32::MAX;
        let mut max_y = 0u32;
        for y in 0..80 {
            for x in 0..160 {
                if c.pixmap().pixel(x, y).unwrap().red() > 128 {
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        assert!((18..=22).contains(&min_y), "min_y={min_y}");
        assert!((46..=50).contains(&max_y), "max_y={max_y}");
    }

    #[test]
    fn analog_gauge_disables_redline_when_threshold_exceeds_one() {
        let mut c = VectorCanvas::new(120, 120).unwrap();
        let cyan = [60, 220, 210, 255];
        c.analog_gauge([60.0, 60.0], 44.0, 1.0, "CAP", "100%", cyan, 1.1);
        // Active arc pixels must stay cyan (not alert red) at 100% when warn_threshold > 0.999.
        let red_pixels = c
            .pixels()
            .chunks_exact(4)
            .filter(|p| p[0] > 200 && p[1] < 100 && p[2] < 100)
            .count();
        let cyan_pixels = c
            .pixels()
            .chunks_exact(4)
            .filter(|p| p[1] > 160 && p[2] > 160)
            .count();
        assert_eq!(red_pixels, 0, "unexpected red alert pixels when redline disabled");
        assert!(cyan_pixels > 100, "expected nominal cyan arc pixels");
    }
}
