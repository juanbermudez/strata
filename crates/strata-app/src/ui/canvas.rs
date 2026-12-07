mod font;

pub use font::FontFace;
use tiny_skia::{
    Color, FillRule, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform,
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

/// Draw and hit-test in physical pixels. Scale coordinates before drawing
/// when the caller uses logical units.
pub struct VectorCanvas {
    pixmap: Pixmap,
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
        Ok(Self {
            pixmap: Pixmap::new(width_px, height_px).ok_or("invalid canvas dimensions")?,
            hit_regions: Vec::new(),
            pressed: None,
        })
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

    pub fn fill_rect(&mut self, rect: Rect, color: Rgba) {
        self.pixmap
            .fill_rect(rect, &paint(color), Transform::identity(), None);
    }

    pub fn fill_path(&mut self, path: &Path, color: Rgba) {
        self.pixmap.fill_path(
            path,
            &paint(color),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    pub fn stroke_path(&mut self, path: &Path, style: LineStyle) {
        if !style.width_px.is_finite() || style.width_px <= 0.0 {
            return;
        }
        let stroke = Stroke {
            width: style.width_px,
            ..Default::default()
        };
        self.pixmap.stroke_path(
            path,
            &paint(style.color),
            &stroke,
            Transform::identity(),
            None,
        );
    }

    pub fn line(&mut self, from: [f32; 2], to: [f32; 2], style: LineStyle) {
        let mut builder = PathBuilder::new();
        builder.move_to(from[0], from[1]);
        builder.line_to(to[0], to[1]);
        if let Some(path) = builder.finish() {
            self.stroke_path(&path, style);
        }
    }

    /// Place a whole-pixel border inside the rectangle's snapped bounds.
    pub fn technical_border(&mut self, rect: Rect, style: LineStyle) {
        if let Some(inset) = inset_rect(rect, style.width_px * 0.5) {
            self.stroke_path(&PathBuilder::from_rect(inset), style);
        }
    }

    pub fn beveled_panel(&mut self, rect: Rect, bevel_px: f32, fill: Rgba, border: LineStyle) {
        if !bevel_px.is_finite() {
            return;
        }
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
        if let Some(path) = builder.finish() {
            self.fill_path(&path, fill);
            self.stroke_path(&path, border);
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
            return;
        }
        let sweep = sweep.clamp(-std::f32::consts::TAU, std::f32::consts::TAU);
        let count = (radius * sweep.abs() / 3.0).ceil().clamp(8.0, 720.0) as u16;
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
        if let Some(path) = builder.finish() {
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
        let sweep = std::f32::consts::TAU;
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
        for axis in [0.0, std::f32::consts::FRAC_PI_2] {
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

fn paint([r, g, b, a]: Rgba) -> Paint<'static> {
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color_rgba8(r, g, b, a);
    paint
}

fn inset_rect(rect: Rect, half_stroke: f32) -> Option<Rect> {
    Rect::from_ltrb(
        rect.left().round() + half_stroke,
        rect.top().round() + half_stroke,
        rect.right().round() - half_stroke,
        rect.bottom().round() - half_stroke,
    )
}

fn radial(center: [f32; 2], radius: f32, radians: f32) -> [f32; 2] {
    let (sin, cos) = radians.sin_cos();
    [center[0] + cos * radius, center[1] + sin * radius]
}
