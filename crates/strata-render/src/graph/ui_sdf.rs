//! Ordered vector UI: source resolution, validation, instance packing, painter-order batch
//! planning and the private SDF bind group/pipelines.
use super::*;
use core::ops::Range;
use std::f32::consts::TAU;
use std::sync::OnceLock;
#[cfg(feature = "native")]
use std::time::Instant;

pub(super) const KIND_QUAD: u32 = 0;
pub(super) const KIND_LINE: u32 = 1;
pub(super) const KIND_RING: u32 = 2;
pub(super) const KIND_ARC: u32 = 3;
pub(super) const KIND_BAR: u32 = 4;
pub(super) const KIND_GLYPH: u32 = 5;
const MAX_DISPLAY_SLOTS: usize = 8;
const HDR_MAX: f32 = 65504.;
const MSDF_ATLAS_COLS: usize = 16;
const MSDF_ATLAS_ROWS: usize = 6;
const MSDF_GLYPH_W: usize = 16;
const MSDF_GLYPH_H: usize = 16;
const MSDF_ATLAS_W: usize = MSDF_ATLAS_COLS * MSDF_GLYPH_W;
const MSDF_ATLAS_H: usize = MSDF_ATLAS_ROWS * MSDF_GLYPH_H;
const MSDF_PX_RANGE: f32 = 4.0;
/// Panels fall back to rasterizing their whole effective clip: a one-pixel fringe in canvas
/// units cannot be bounded for arbitrary perspective.
const PANEL_PAD: f32 = f32::MAX / 4.;

/// One SDF shape record; identical lane layout to `Inst` in `ui_sdf.wgsl`.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct UiSdfInstance {
    pub geom: [f32; 4],
    pub param: [f32; 4],
    pub color: [f32; 4],
    pub clip: [f32; 4],
    pub tags: [u32; 4],
}

/// Canvas table row: unit display plane to clip space, then size and AA padding.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct CanvasRow {
    pub mvp: [f32; 16],
    pub size_pad: [f32; 4],
}

// ----------------------------------------------------------------------------------------
// Source adapters: the owned list and the borrowed composition share one traversal.
// ----------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) enum UiSource<'a> {
    Empty,
    List(&'a UiDisplayList),
    Composition(&'a UiComposition<'a>),
}

pub(super) enum ScreenRef<'a> {
    Overlay(&'a UiOverlayQuad),
    Line(&'a UiLine2D),
    Shapes(&'a [UiSdfCmd]),
}

pub(super) enum DisplayRef<'a> {
    Texture(&'a DisplayQuad),
    Shapes(u32, &'a [UiSdfCmd]),
}

pub(super) struct PanelRef<'a> {
    pub transform: Mat4,
    pub canvas: [f32; 2],
    pub glow: &'a [UiSdfCmd],
}

impl<'a> UiSource<'a> {
    /// Pick the single nonempty source. Both populated is an input error.
    pub(crate) fn resolve(
        packet: Option<&'a UiDisplayList>,
        explicit: &'a UiComposition<'a>,
    ) -> Result<Self, String> {
        let packet = packet.filter(|l| !l.is_empty());
        match (packet, explicit.is_empty()) {
            (Some(_), false) => Err("multiple UI sources".into()),
            (Some(list), true) => Ok(Self::List(list)),
            (None, false) => Ok(Self::Composition(explicit)),
            (None, true) => Ok(Self::Empty),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.screen_len() == 0 && self.panel_len() == 0 && self.display_len() == 0
    }

    pub(super) fn screen_len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::List(l) => l.screen().len(),
            Self::Composition(c) => c.screen.len(),
        }
    }

    pub(super) fn screen(&self, i: usize) -> ScreenRef<'a> {
        match *self {
            Self::Empty => unreachable!("empty UI source has no screen ops"),
            Self::List(l) => match &l.screen()[i] {
                UiScreenOp::Overlay(o) => ScreenRef::Overlay(o),
                UiScreenOp::Line(line) => ScreenRef::Line(line),
                UiScreenOp::Shapes(r) => ScreenRef::Shapes(l.commands(r)),
            },
            Self::Composition(c) => match &c.screen[i] {
                UiScreenItem::Overlay(o) => ScreenRef::Overlay(o),
                UiScreenItem::Line(line) => ScreenRef::Line(line),
                UiScreenItem::Shapes(s) => ScreenRef::Shapes(s),
            },
        }
    }

    pub(super) fn display_len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::List(l) => l.displays().len(),
            Self::Composition(c) => c.displays.len(),
        }
    }

    pub(super) fn display(&self, i: usize) -> DisplayRef<'a> {
        match *self {
            Self::Empty => unreachable!("empty UI source has no display ops"),
            Self::List(l) => match &l.displays()[i] {
                UiDisplayOp::Texture(q) => DisplayRef::Texture(q),
                UiDisplayOp::Shapes { panel, commands } => {
                    DisplayRef::Shapes(*panel, l.commands(commands))
                }
            },
            Self::Composition(c) => match &c.displays[i] {
                UiDisplayItem::Texture(q) => DisplayRef::Texture(q),
                UiDisplayItem::Shapes { panel, commands } => DisplayRef::Shapes(*panel, commands),
            },
        }
    }

    pub(super) fn panel_len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::List(l) => l.panels().len(),
            Self::Composition(c) => c.panels.len(),
        }
    }

    pub(super) fn panel(&self, i: usize) -> PanelRef<'a> {
        match *self {
            Self::Empty => unreachable!("empty UI source has no panels"),
            Self::List(l) => {
                let p = &l.panels()[i];
                PanelRef {
                    transform: p.transform,
                    canvas: p.canvas,
                    glow: l.commands(&p.standard_glow),
                }
            }
            Self::Composition(c) => {
                let p = &c.panels[i];
                PanelRef {
                    transform: p.transform,
                    canvas: p.canvas,
                    glow: p.standard_glow,
                }
            }
        }
    }
}

// ----------------------------------------------------------------------------------------
// Validation.
// ----------------------------------------------------------------------------------------

fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}

fn check_paint(paint: &UiPaint, hdr: bool) -> Result<(), String> {
    let [r, g, b, a] = paint.rgba;
    if !finite(&paint.rgba) {
        return Err("non-finite UI paint".into());
    }
    let valid = if hdr {
        (0. ..=1.).contains(&a)
            && [r, g, b].iter().all(|c| (0. ..=HDR_MAX).contains(c))
            && (a > 0. || [r, g, b] == [0.; 3])
    } else {
        [r, g, b].iter().all(|&c| 0. <= c && c <= a) && a <= 1.
    };
    if !valid {
        return Err(if hdr {
            "invalid HDR glow paint".into()
        } else {
            "UI paint must be premultiplied with 0 <= RGB <= A <= 1".into()
        });
    }
    if let Some(c) = paint.clip {
        if !finite(&c) || !finite(&[c[0] + c[2], c[1] + c[3]]) || c[2] < 0. || c[3] < 0. {
            return Err("invalid UI clip rectangle".into());
        }
    }
    Ok(())
}

fn check_rect(rect: [f32; 4], radius: f32) -> Result<(), String> {
    if !finite(&rect)
        || !finite(&[rect[0] + rect[2], rect[1] + rect[3], radius])
        || rect[2] < 0.
        || rect[3] < 0.
        || radius < 0.
    {
        return Err("invalid UI rectangle or radius".into());
    }
    Ok(())
}

fn check_circle(center: [f32; 2], radius: f32, width: f32) -> Result<(), String> {
    let reach = radius + 0.5 * width;
    if !finite(&[center[0], center[1], radius, width])
        || !finite(&[
            center[0] - reach,
            center[0] + reach,
            center[1] - reach,
            center[1] + reach,
        ])
        || radius < 0.
        || width < 0.
    {
        return Err("invalid UI circle geometry".into());
    }
    Ok(())
}

pub(super) fn check_cmd(cmd: &UiSdfCmd, hdr: bool) -> Result<(), String> {
    match cmd {
        UiSdfCmd::Quad {
            rect,
            radius,
            paint,
        } => {
            check_rect(*rect, *radius)?;
            check_paint(paint, hdr)
        }
        UiSdfCmd::Line {
            start,
            end,
            width,
            paint,
            ..
        } => {
            let hw = 0.5 * width;
            if !finite(&[start[0], start[1], end[0], end[1], *width])
                || !finite(&[start[0] - hw, start[0] + hw, end[0] - hw, end[0] + hw])
                || !finite(&[start[1] - hw, start[1] + hw, end[1] - hw, end[1] + hw])
                || *width < 0.
            {
                return Err("invalid UI line geometry".into());
            }
            check_paint(paint, hdr)
        }
        UiSdfCmd::Ring {
            center,
            radius,
            width,
            paint,
        } => {
            check_circle(*center, *radius, *width)?;
            check_paint(paint, hdr)
        }
        UiSdfCmd::Arc {
            center,
            radius,
            width,
            start_rad,
            sweep_rad,
            paint,
            ..
        } => {
            check_circle(*center, *radius, *width)?;
            if !finite(&[*start_rad, *sweep_rad, start_rad + sweep_rad]) {
                return Err("invalid UI arc angles".into());
            }
            check_paint(paint, hdr)
        }
        UiSdfCmd::Bar {
            rect,
            radius,
            progress,
            track,
            fill,
        } => {
            check_rect(*rect, *radius)?;
            if !progress.is_finite() {
                return Err("invalid UI bar progress".into());
            }
            check_paint(track, hdr)?;
            check_paint(fill, hdr)
        }
        UiSdfCmd::Glyph {
            rect,
            uv_rect,
            px_range,
            paint,
        } => {
            check_rect(*rect, 0.0)?;
            if !finite(uv_rect)
                || uv_rect.iter().any(|&v| !(0.0..=1.0).contains(&v))
                || uv_rect[0] > uv_rect[2]
                || uv_rect[1] > uv_rect[3]
                || !px_range.is_finite()
                || *px_range <= 0.0
            {
                return Err("invalid UI glyph payload".into());
            }
            check_paint(paint, hdr)
        }
    }
}

fn check_cmds(cmds: &[UiSdfCmd], hdr: bool) -> Result<(), String> {
    cmds.iter().try_for_each(|c| check_cmd(c, hdr))
}

impl Graph {
    /// Every UI input check, run before any upload, GPU write or exposure-history change.
    pub(super) fn validate_ui(&self, f: &FramePacket, ui: UiSource) -> Result<(), String> {
        if ui.is_empty() {
            return Ok(());
        }
        if f.camera_desc.is_none() {
            return Err("UI composition requires a scene camera".into());
        }
        let cockpit = f.cockpit.as_ref();
        if (ui.panel_len() > 0 || ui.display_len() > 0) && cockpit.is_none() {
            return Err("UI displays and panels require a cockpit".into());
        }
        let textures = self.textures.len();
        let mut slots = cockpit.map_or(0, |c| c.displays.len()) + ui.panel_len();
        for i in 0..ui.panel_len() {
            let p = ui.panel(i);
            if !p.transform.is_finite()
                || !finite(&p.canvas)
                || p.canvas[0] <= 0.
                || p.canvas[1] <= 0.
            {
                return Err("invalid UI panel transform or canvas".into());
            }
            check_cmds(p.glow, true)?;
        }
        for i in 0..ui.display_len() {
            match ui.display(i) {
                DisplayRef::Texture(q) => {
                    slots += 1;
                    if q.texture.0 >= textures || !q.transform.is_finite() {
                        return Err("invalid UI display texture or transform".into());
                    }
                }
                DisplayRef::Shapes(panel, cmds) => {
                    if panel as usize >= ui.panel_len() {
                        return Err("unknown UI panel index".into());
                    }
                    check_cmds(cmds, false)?;
                }
            }
        }
        if slots > MAX_DISPLAY_SLOTS {
            return Err("more than eight textured displays and vector panels".into());
        }
        for i in 0..ui.screen_len() {
            match ui.screen(i) {
                ScreenRef::Overlay(o) => {
                    let corners_ok = o.corners.is_none_or(|c| c.iter().all(|p| finite(p)));
                    if o.texture.0 >= textures
                        || !finite(&o.rect)
                        || !finite(&o.tint)
                        || !corners_ok
                    {
                        return Err("invalid UI overlay".into());
                    }
                }
                ScreenRef::Line(l) => {
                    if !finite(&[l.start[0], l.start[1], l.end[0], l.end[1]]) || !finite(&l.tint) {
                        return Err("invalid UI line".into());
                    }
                }
                ScreenRef::Shapes(cmds) => check_cmds(cmds, false)?,
            }
        }
        Ok(())
    }
}

// ----------------------------------------------------------------------------------------
// Instance packing and batch planning.
// ----------------------------------------------------------------------------------------

/// Effective clip (min.xy, max.xy) on the canvas; `None` when empty.
fn effective_clip(clip: Option<[f32; 4]>, canvas: [f32; 2]) -> Option<[f32; 4]> {
    let c = clip.unwrap_or([0., 0., canvas[0], canvas[1]]);
    let lo = [c[0].max(0.), c[1].max(0.)];
    let hi = [(c[0] + c[2]).min(canvas[0]), (c[1] + c[3]).min(canvas[1])];
    (hi[0] > lo[0] && hi[1] > lo[1]).then_some([lo[0], lo[1], hi[0], hi[1]])
}

/// Same conservative bounds as `shape_bounds` in the shader.
fn shape_bounds(inst: &UiSdfInstance) -> [f32; 4] {
    let g = inst.geom;
    let hw = 0.5 * inst.param[0];
    match inst.tags[0] {
        KIND_QUAD | KIND_BAR | KIND_GLYPH => [g[0], g[1], g[0] + g[2], g[1] + g[3]],
        KIND_LINE => [
            g[0].min(g[2]) - hw,
            g[1].min(g[3]) - hw,
            g[0].max(g[2]) + hw,
            g[1].max(g[3]) + hw,
        ],
        _ => {
            let r = g[2] + hw;
            [g[0] - r, g[1] - r, g[0] + r, g[1] + r]
        }
    }
}

/// The rectangle the vertex shader rasterizes, `None` when nothing can be covered.
fn raster_rect(inst: &UiSdfInstance, pad: [f32; 2]) -> Option<[f32; 4]> {
    let b = shape_bounds(inst);
    let c = inst.clip;
    let r = [
        (b[0] - pad[0]).max(c[0]),
        (b[1] - pad[1]).max(c[1]),
        (b[2] + pad[0]).min(c[2]),
        (b[3] + pad[1]).min(c[3]),
    ];
    (r[2] > r[0] && r[3] > r[1]).then_some(r)
}

/// Canvas description used while packing a command.
#[derive(Clone, Copy)]
pub(super) struct CanvasInfo {
    pub index: u32,
    pub size: [f32; 2],
    pub pad: [f32; 2],
}

/// Canonicalize one public command into zero, one or two records (bar track then fill).
pub(super) fn pack_cmd(cmd: &UiSdfCmd, canvas: CanvasInfo, out: &mut Vec<UiSdfInstance>) {
    let mut emit = |kind: u32, cap: u32, tag3: u32, geom: [f32; 4], param: [f32; 4], paint: &UiPaint| {
        let Some(clip) = effective_clip(paint.clip, canvas.size) else {
            return;
        };
        let inst = UiSdfInstance {
            geom,
            param,
            color: paint.rgba,
            clip,
            tags: [kind, cap, canvas.index, tag3],
        };
        if raster_rect(&inst, canvas.pad).is_some() {
            out.push(inst);
        }
    };
    let cap_tag = |cap: &UiCap| u32::from(*cap == UiCap::Round);
    let rect_radius = |rect: [f32; 4], radius: f32| radius.min(0.5 * rect[2].min(rect[3]));
    match cmd {
        UiSdfCmd::Quad {
            rect,
            radius,
            paint,
        } => {
            if rect[2] > 0. && rect[3] > 0. {
                let r = rect_radius(*rect, *radius);
                emit(KIND_QUAD, 0, 0, *rect, [r, 1., 0., 0.], paint);
            }
        }
        UiSdfCmd::Line {
            start,
            end,
            width,
            cap,
            paint,
        } => {
            if *width > 0. && start != end {
                let geom = [start[0], start[1], end[0], end[1]];
                emit(KIND_LINE, cap_tag(cap), 0, geom, [*width, 0., 0., 0.], paint);
            }
        }
        UiSdfCmd::Ring {
            center,
            radius,
            width,
            paint,
        } => {
            if *radius > 0. && *width > 0. {
                let geom = [center[0], center[1], *radius, 0.];
                emit(KIND_RING, 0, 0, geom, [*width, 0., 0., 0.], paint);
            }
        }
        UiSdfCmd::Arc {
            center,
            radius,
            width,
            start_rad,
            sweep_rad,
            cap,
            paint,
        } => {
            if *radius == 0. || *width == 0. || *sweep_rad == 0. {
                return;
            }
            let geom = [center[0], center[1], *radius, 0.];
            if sweep_rad.abs() >= TAU {
                emit(KIND_RING, 0, 0, geom, [*width, 0., 0., 0.], paint);
                return;
            }
            let (mut start, sweep) = if *sweep_rad < 0. {
                (start_rad + sweep_rad, -sweep_rad)
            } else {
                (*start_rad, *sweep_rad)
            };
            start = start.rem_euclid(TAU);
            if start >= TAU {
                start = 0.;
            }
            emit(
                KIND_ARC,
                cap_tag(cap),
                0,
                geom,
                [*width, start, sweep, 0.],
                paint,
            );
        }
        UiSdfCmd::Bar {
            rect,
            radius,
            progress,
            track,
            fill,
        } => {
            if rect[2] <= 0. || rect[3] <= 0. {
                return;
            }
            let r = rect_radius(*rect, *radius);
            emit(KIND_QUAD, 0, 0, *rect, [r, 1., 0., 0.], track);
            let progress = progress.clamp(0., 1.);
            if progress >= 1. {
                emit(KIND_QUAD, 0, 0, *rect, [r, 1., 0., 0.], fill);
            } else if progress > 0. {
                emit(KIND_BAR, 0, 0, *rect, [r, progress, 0., 0.], fill);
            }
        }
        UiSdfCmd::Glyph {
            rect,
            uv_rect,
            px_range,
            paint,
        } => {
            if rect[2] <= 0. || rect[3] <= 0. {
                return;
            }
            emit(
                KIND_GLYPH,
                0,
                px_range.to_bits(),
                *rect,
                *uv_rect,
                paint,
            );
        }
    }
}

const ASCII_FONT_5X7: [[u8; 7]; 96] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
    [0x0A, 0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00],
    [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
    [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
    [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
    [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
    [0x06, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
    [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
    [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
    [0x00, 0x04, 0x15, 0x0E, 0x15, 0x04, 0x00],
    [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
    [0x00, 0x00, 0x00, 0x00, 0x06, 0x04, 0x08],
    [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x06],
    [0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x00],
    [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
    [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
    [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
    [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
    [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
    [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
    [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
    [0x00, 0x06, 0x06, 0x00, 0x06, 0x06, 0x00],
    [0x00, 0x06, 0x06, 0x00, 0x06, 0x04, 0x08],
    [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
    [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
    [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
    [0x0E, 0x11, 0x01, 0x0D, 0x15, 0x15, 0x0E],
    [0x0E, 0x11, 0x11, 0x11, 0x1F, 0x11, 0x11],
    [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
    [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
    [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
    [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
    [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
    [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
    [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
    [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
    [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
    [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
    [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
    [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
    [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
    [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
    [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
    [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
    [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
    [0x11, 0x11, 0x11, 0x0A, 0x04, 0x04, 0x04],
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
    [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
    [0x00, 0x10, 0x08, 0x04, 0x02, 0x01, 0x00],
    [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
    [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
    [0x08, 0x04, 0x02, 0x00, 0x00, 0x00, 0x00],
    [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
    [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x1E],
    [0x00, 0x00, 0x0E, 0x10, 0x10, 0x11, 0x0E],
    [0x01, 0x01, 0x0D, 0x13, 0x11, 0x11, 0x0F],
    [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
    [0x06, 0x09, 0x08, 0x1C, 0x08, 0x08, 0x08],
    [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E],
    [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x11],
    [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
    [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
    [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
    [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x00, 0x00, 0x1A, 0x15, 0x15, 0x11, 0x11],
    [0x00, 0x00, 0x16, 0x19, 0x11, 0x11, 0x11],
    [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
    [0x00, 0x00, 0x1E, 0x11, 0x1E, 0x10, 0x10],
    [0x00, 0x00, 0x0D, 0x13, 0x0F, 0x01, 0x01],
    [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
    [0x00, 0x00, 0x0E, 0x10, 0x0E, 0x01, 0x1E],
    [0x08, 0x08, 0x1C, 0x08, 0x08, 0x09, 0x06],
    [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
    [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
    [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
    [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
    [0x00, 0x00, 0x11, 0x11, 0x0F, 0x01, 0x0E],
    [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
    [0x02, 0x04, 0x04, 0x08, 0x04, 0x04, 0x02],
    [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
    [0x08, 0x04, 0x04, 0x02, 0x04, 0x04, 0x08],
    [0x00, 0x00, 0x08, 0x15, 0x02, 0x00, 0x00],
    [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
];

fn glyph_cell_index(ch: char) -> usize {
    let code = ch as u32;
    if (32..=126).contains(&code) {
        (code - 32) as usize
    } else {
        95
    }
}

fn msdf_glyph_uv(ch: char) -> [f32; 4] {
    let idx = glyph_cell_index(ch);
    let col = idx % MSDF_ATLAS_COLS;
    let row = idx / MSDF_ATLAS_COLS;
    let aw = MSDF_ATLAS_W as f32;
    let ah = MSDF_ATLAS_H as f32;
    let x0 = (col * MSDF_GLYPH_W) as f32 + 0.5;
    let y0 = (row * MSDF_GLYPH_H) as f32 + 0.5;
    let x1 = ((col + 1) * MSDF_GLYPH_W) as f32 - 0.5;
    let y1 = ((row + 1) * MSDF_GLYPH_H) as f32 - 0.5;
    [x0 / aw, y0 / ah, x1 / aw, y1 / ah]
}

fn glyph_bit(rows: &[u8; 7], gx: isize, gy: isize) -> bool {
    if !(0..5).contains(&gx) || !(0..7).contains(&gy) {
        return false;
    }
    ((rows[gy as usize] >> (4 - gx)) & 1) != 0
}

#[derive(Clone, Copy)]
struct MsdfEdge {
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    nx: f32,
    ny: f32,
    color: u8,
    prev_color: u8,
    next_color: u8,
}

fn build_glyph_msdf_edges(
    rows: &[u8; 7],
    ox: f32,
    oy: f32,
    cell_w: f32,
    cell_h: f32,
) -> Vec<MsdfEdge> {
    const MAGENTA: u8 = 0b101;
    const YELLOW: u8 = 0b011;
    const CYAN: u8 = 0b110;
    const PALETTE: [u8; 3] = [MAGENTA, YELLOW, CYAN];

    let mut unit_edges: Vec<(i32, i32, i32, i32, u8)> = Vec::with_capacity(64);
    for gy in 0..7isize {
        for gx in 0..5isize {
            if !glyph_bit(rows, gx, gy) {
                continue;
            }
            let x = gx as i32;
            let y = gy as i32;
            if !glyph_bit(rows, gx, gy - 1) {
                unit_edges.push((x, y, x + 1, y, 0));
            }
            if !glyph_bit(rows, gx + 1, gy) {
                unit_edges.push((x + 1, y, x + 1, y + 1, 1));
            }
            if !glyph_bit(rows, gx, gy + 1) {
                unit_edges.push((x + 1, y + 1, x, y + 1, 2));
            }
            if !glyph_bit(rows, gx - 1, gy) {
                unit_edges.push((x, y + 1, x, y, 3));
            }
        }
    }

    let mut used = vec![false; unit_edges.len()];
    let mut out = Vec::with_capacity(32);
    let mut loop_edges: Vec<(i32, i32, i32, i32, u8)> = Vec::with_capacity(32);
    let mut merged: Vec<(i32, i32, i32, i32, u8)> = Vec::with_capacity(32);

    for start_idx in 0..unit_edges.len() {
        if used[start_idx] {
            continue;
        }
        loop_edges.clear();
        let mut cur_idx = start_idx;
        let (sx, sy, _, _, _) = unit_edges[start_idx];
        loop {
            used[cur_idx] = true;
            let e = unit_edges[cur_idx];
            loop_edges.push(e);
            let (_, _, ex, ey, dir) = e;
            if ex == sx && ey == sy {
                break;
            }
            let pref = [(dir + 1) & 3, dir, (dir + 3) & 3];
            let mut next_idx = None;
            for &want_dir in &pref {
                if let Some((idx, _)) = unit_edges
                    .iter()
                    .enumerate()
                    .find(|&(i, ue)| !used[i] && ue.0 == ex && ue.1 == ey && ue.4 == want_dir)
                {
                    next_idx = Some(idx);
                    break;
                }
            }
            let Some(ni) = next_idx else {
                break;
            };
            cur_idx = ni;
        }
        if loop_edges.is_empty() {
            continue;
        }
        let first_turn = (0..loop_edges.len())
            .find(|&i| {
                let prev = (i + loop_edges.len() - 1) % loop_edges.len();
                loop_edges[i].4 != loop_edges[prev].4
            })
            .unwrap_or(0);
        loop_edges.rotate_left(first_turn);

        merged.clear();
        for &(x0, y0, x1, y1, dir) in &loop_edges {
            if let Some(last) = merged.last_mut() {
                if last.4 == dir && last.2 == x0 && last.3 == y0 {
                    last.2 = x1;
                    last.3 = y1;
                    continue;
                }
            }
            merged.push((x0, y0, x1, y1, dir));
        }
        let m = merged.len();
        if m == 0 {
            continue;
        }
        let colors: Vec<u8> = (0..m)
            .map(|i| {
                if i + 1 == m && i % 3 == 0 {
                    YELLOW
                } else {
                    PALETTE[i % 3]
                }
            })
            .collect();
        for (i, &(x0, y0, x1, y1, dir)) in merged.iter().enumerate() {
            let (nx, ny) = match dir {
                0 => (0.0, 1.0),
                1 => (-1.0, 0.0),
                2 => (0.0, -1.0),
                _ => (1.0, 0.0),
            };
            out.push(MsdfEdge {
                ax: ox + x0 as f32 * cell_w,
                ay: oy + y0 as f32 * cell_h,
                bx: ox + x1 as f32 * cell_w,
                by: oy + y1 as f32 * cell_h,
                nx,
                ny,
                color: colors[i],
                prev_color: colors[(i + m - 1) % m],
                next_color: colors[(i + 1) % m],
            });
        }
    }
    out
}

fn channel_msdf_sd(edges: &[MsdfEdge], ch_bit: u8, px: f32, py: f32) -> f32 {
    let mut best_dist = f32::INFINITY;
    let mut best_ortho = -1.0f32;
    let mut best_t = 0.0f32;
    let mut best_edge: Option<MsdfEdge> = None;

    for &edge in edges {
        if (edge.color & ch_bit) == 0 {
            continue;
        }
        let abx = edge.bx - edge.ax;
        let aby = edge.by - edge.ay;
        let len2 = abx * abx + aby * aby;
        if len2 <= 1e-12 {
            continue;
        }
        let t = ((px - edge.ax) * abx + (py - edge.ay) * aby) / len2;
        let tc = t.clamp(0.0, 1.0);
        let dx = px - (edge.ax + abx * tc);
        let dy = py - (edge.ay + aby * tc);
        let dist = (dx * dx + dy * dy).sqrt();
        let ortho = if dist > 1e-6 {
            (dx * edge.nx + dy * edge.ny).abs() / dist
        } else {
            1.0
        };
        if dist + 1e-5 < best_dist || ((dist - best_dist).abs() <= 1e-5 && ortho > best_ortho) {
            best_dist = dist;
            best_ortho = ortho;
            best_t = t;
            best_edge = Some(edge);
        }
    }

    let Some(edge) = best_edge else {
        return -MSDF_PX_RANGE;
    };
    let pseudo_sd = (px - edge.ax) * edge.nx + (py - edge.ay) * edge.ny;
    let shared_corner = (best_t < 0.0 && (edge.prev_color & ch_bit) != 0)
        || (best_t > 1.0 && (edge.next_color & ch_bit) != 0);
    if shared_corner {
        if pseudo_sd >= 0.0 {
            best_dist
        } else {
            -best_dist
        }
    } else {
        pseudo_sd
    }
}

fn encode_sd_u8(sd: f32) -> u8 {
    let norm = (0.5 + sd / MSDF_PX_RANGE).clamp(0.0, 1.0);
    (norm * 255.0 + 0.5) as u8
}

fn build_msdf_atlas_words() -> Vec<u32> {
    let mut words = vec![0u32; MSDF_ATLAS_W * MSDF_ATLAS_H];
    let cell_w = 1.6f32;
    let cell_h = 1.6f32;
    let ox = 4.0f32;
    let oy = 2.4f32;
    for (idx, rows) in ASCII_FONT_5X7.iter().enumerate() {
        let edges = build_glyph_msdf_edges(rows, ox, oy, cell_w, cell_h);
        let col = idx % MSDF_ATLAS_COLS;
        let row = idx / MSDF_ATLAS_COLS;
        let base_x = col * MSDF_GLYPH_W;
        let base_y = row * MSDF_GLYPH_H;
        for ty in 0..MSDF_GLYPH_H {
            let py = ty as f32 + 0.5;
            for tx in 0..MSDF_GLYPH_W {
                let px = tx as f32 + 0.5;
                let word = if edges.is_empty() {
                    0u32
                } else {
                    let r = encode_sd_u8(channel_msdf_sd(&edges, 0b001, px, py));
                    let g = encode_sd_u8(channel_msdf_sd(&edges, 0b010, px, py));
                    let b = encode_sd_u8(channel_msdf_sd(&edges, 0b100, px, py));
                    u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16) | (255u32 << 24)
                };
                words[(base_y + ty) * MSDF_ATLAS_W + (base_x + tx)] = word;
            }
        }
    }
    words
}

fn msdf_atlas_words() -> &'static [u32] {
    static ATLAS: OnceLock<Vec<u32>> = OnceLock::new();
    ATLAS.get_or_init(build_msdf_atlas_words)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiGpuTimingSample {
    pub gpu_ms: f64,
    pub used_timestamp_query: bool,
    pub instance_count: u32,
}

fn srgb_to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn convert_clip(clip: Option<strata_ui::UiRect>) -> Result<Option<[f32; 4]>, String> {
    let Some(r) = clip else {
        return Ok(None);
    };
    let rect = [r.x, r.y, r.w, r.h];
    if !finite(&rect) || !finite(&[r.x + r.w, r.y + r.h]) || r.w < 0.0 || r.h < 0.0 {
        return Err("invalid strata-ui clip rectangle".into());
    }
    Ok(Some(rect))
}

fn convert_paint(rgba: [f32; 4], clip: Option<strata_ui::UiRect>) -> Result<UiPaint, String> {
    if !finite(&rgba) || rgba.iter().any(|&c| !(0.0..=1.0).contains(&c)) {
        return Err("strata-ui color components must be finite in [0, 1]".into());
    }
    let a = rgba[3];
    let premul = [
        srgb_to_linear(rgba[0]) * a,
        srgb_to_linear(rgba[1]) * a,
        srgb_to_linear(rgba[2]) * a,
        a,
    ];
    Ok(UiPaint {
        rgba: premul,
        clip: convert_clip(clip)?,
    })
}

fn glyph_advance(ch: char, size_px: f32, tabular_nums: bool) -> f32 {
    if tabular_nums && (ch.is_ascii_digit() || matches!(ch, '+' | '-' | '.' | ':' | '%' | ',')) {
        return 0.62 * size_px;
    }
    match ch {
        ' ' => 0.42 * size_px,
        'i' | 'l' | 'I' | '!' | '|' | '.' | ',' | ':' | ';' => 0.40 * size_px,
        'm' | 'w' | 'M' | 'W' => 0.72 * size_px,
        _ => 0.60 * size_px,
    }
}

pub fn compile_strata_ui_draw_list(
    src: &strata_ui::UiDrawList,
    dst: &mut UiDisplayList,
) -> Result<(), String> {
    if !finite(&src.canvas_size) || src.canvas_size[0] < 0.0 || src.canvas_size[1] < 0.0 {
        return Err("invalid strata-ui canvas size".into());
    }
    let mut cmds = Vec::with_capacity(src.commands.len());
    for cmd in &src.commands {
        match cmd {
            strata_ui::UiDrawCmd::Quad {
                rect,
                radius_px,
                fill_rgba,
                border_rgba,
                border_px,
                clip,
            } => {
                let raw = [rect.x, rect.y, rect.w, rect.h];
                check_rect(raw, *radius_px)?;
                if !border_px.is_finite() || *border_px < 0.0 {
                    return Err("invalid strata-ui quad border width".into());
                }
                let fill_paint = convert_paint(*fill_rgba, *clip)?;
                let border_paint = convert_paint(*border_rgba, *clip)?;
                let has_fill = fill_rgba[3] > 0.0;
                let has_border = *border_px > 0.0 && border_rgba[3] > 0.0;
                if raw[2] > 0.0 && raw[3] > 0.0 {
                    if has_border && fill_rgba[3] >= 0.999 {
                        let outer = UiSdfCmd::Quad {
                            rect: raw,
                            radius: *radius_px,
                            paint: border_paint,
                        };
                        check_cmd(&outer, false)?;
                        cmds.push(outer);
                        let inset = border_px.min(0.5 * raw[2].min(raw[3]));
                        let inner_w = (raw[2] - 2.0 * inset).max(0.0);
                        let inner_h = (raw[3] - 2.0 * inset).max(0.0);
                        if inner_w > 0.0 && inner_h > 0.0 {
                            let inner = UiSdfCmd::Quad {
                                rect: [raw[0] + inset, raw[1] + inset, inner_w, inner_h],
                                radius: (*radius_px - inset).max(0.0),
                                paint: fill_paint,
                            };
                            check_cmd(&inner, false)?;
                            cmds.push(inner);
                        }
                    } else {
                        if has_fill {
                            let fill_cmd = UiSdfCmd::Quad {
                                rect: raw,
                                radius: *radius_px,
                                paint: fill_paint,
                            };
                            check_cmd(&fill_cmd, false)?;
                            cmds.push(fill_cmd);
                        }
                        if has_border {
                            let b = border_px.min(0.5 * raw[2].min(raw[3]));
                            let hb = 0.5 * b;
                            let x0 = raw[0] + hb;
                            let y0 = raw[1] + hb;
                            let x1 = raw[0] + raw[2] - hb;
                            let y1 = raw[1] + raw[3] - hb;
                            let cap = if *radius_px > 0.0 {
                                UiCap::Round
                            } else {
                                UiCap::Butt
                            };
                            let edges = [
                                ([x0, y0], [x1, y0]),
                                ([x1, y0], [x1, y1]),
                                ([x1, y1], [x0, y1]),
                                ([x0, y1], [x0, y0]),
                            ];
                            for (start, end) in edges {
                                let edge = UiSdfCmd::Line {
                                    start,
                                    end,
                                    width: b,
                                    cap,
                                    paint: border_paint,
                                };
                                check_cmd(&edge, false)?;
                                cmds.push(edge);
                            }
                        }
                    }
                }
            }
            strata_ui::UiDrawCmd::Line {
                start,
                end,
                width_px,
                round_cap,
                rgba,
                clip,
            } => {
                let paint = convert_paint(*rgba, *clip)?;
                let line = UiSdfCmd::Line {
                    start: *start,
                    end: *end,
                    width: *width_px,
                    cap: if *round_cap {
                        UiCap::Round
                    } else {
                        UiCap::Butt
                    },
                    paint,
                };
                check_cmd(&line, false)?;
                cmds.push(line);
            }
            strata_ui::UiDrawCmd::Ring {
                center,
                radius_px,
                width_px,
                rgba,
                clip,
            } => {
                let paint = convert_paint(*rgba, *clip)?;
                let ring = UiSdfCmd::Ring {
                    center: *center,
                    radius: *radius_px,
                    width: *width_px,
                    paint,
                };
                check_cmd(&ring, false)?;
                cmds.push(ring);
            }
            strata_ui::UiDrawCmd::Arc {
                center,
                radius_px,
                width_px,
                start_rad,
                sweep_rad,
                round_cap,
                rgba,
                clip,
            } => {
                let paint = convert_paint(*rgba, *clip)?;
                let arc = UiSdfCmd::Arc {
                    center: *center,
                    radius: *radius_px,
                    width: *width_px,
                    start_rad: *start_rad,
                    sweep_rad: *sweep_rad,
                    cap: if *round_cap {
                        UiCap::Round
                    } else {
                        UiCap::Butt
                    },
                    paint,
                };
                check_cmd(&arc, false)?;
                cmds.push(arc);
            }
            strata_ui::UiDrawCmd::Bar {
                rect,
                radius_px,
                progress,
                track_rgba,
                fill_rgba,
                clip,
            } => {
                let track = convert_paint(*track_rgba, *clip)?;
                let fill = convert_paint(*fill_rgba, *clip)?;
                let bar = UiSdfCmd::Bar {
                    rect: [rect.x, rect.y, rect.w, rect.h],
                    radius: *radius_px,
                    progress: *progress,
                    track,
                    fill,
                };
                check_cmd(&bar, false)?;
                cmds.push(bar);
            }
            strata_ui::UiDrawCmd::Glyph {
                rect,
                uv_rect,
                px_range,
                rgba,
                clip,
            } => {
                let paint = convert_paint(*rgba, *clip)?;
                let glyph = UiSdfCmd::Glyph {
                    rect: [rect.x, rect.y, rect.w, rect.h],
                    uv_rect: *uv_rect,
                    px_range: *px_range,
                    paint,
                };
                check_cmd(&glyph, false)?;
                cmds.push(glyph);
            }
            strata_ui::UiDrawCmd::TextRun {
                origin,
                size_px,
                tabular_nums,
                rgba,
                text,
                clip,
            } => {
                if !finite(origin) || !size_px.is_finite() || *size_px <= 0.0 {
                    return Err("invalid strata-ui text run geometry".into());
                }
                let paint = convert_paint(*rgba, *clip)?;
                let mut cursor_x = origin[0];
                let mut cursor_y = origin[1];
                let glyph_w = (0.64 * *size_px).max(1.0);
                let glyph_h = *size_px;
                let line_step = *size_px * 1.25;
                for ch in text.chars() {
                    if ch == '\n' {
                        cursor_x = origin[0];
                        cursor_y += line_step;
                        continue;
                    }
                    let adv = glyph_advance(ch, *size_px, *tabular_nums);
                    if ch != ' ' && rgba[3] > 0.0 {
                        let glyph = UiSdfCmd::Glyph {
                            rect: [cursor_x, cursor_y, glyph_w, glyph_h],
                            uv_rect: msdf_glyph_uv(ch),
                            px_range: MSDF_PX_RANGE,
                            paint,
                        };
                        check_cmd(&glyph, false)?;
                        cmds.push(glyph);
                    }
                    cursor_x += adv;
                }
            }
        }
    }
    dst.clear();
    if !cmds.is_empty() {
        let range = dst.push_commands(&cmds)?;
        dst.push_screen(UiScreenOp::Shapes(range))?;
    }
    Ok(())
}

#[cfg(feature = "native")]
struct TimestampHarness {
    query_set: g::QuerySet,
    resolve_buf: g::Buffer,
    readback_buf: g::Buffer,
}

#[cfg(feature = "native")]
struct UiTimingHarness {
    device: g::Device,
    queue: g::Queue,
    ui_gpu: UiSdfGpu,
    plan: UiPlan,
    timestamps: Option<TimestampHarness>,
    target: Option<([u32; 2], g::TextureView)>,
}

#[cfg(feature = "native")]
impl UiTimingHarness {
    fn open() -> Result<Self, String> {
        let instance = g::Instance::new(&g::InstanceDescriptor {
            backends: if cfg!(target_os = "macos") {
                g::Backends::METAL
            } else {
                g::Backends::PRIMARY
            },
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&g::RequestAdapterOptions::default()))
            .ok_or("no graphics adapter")?;
        let required_features = adapter.features() & g::Features::TIMESTAMP_QUERY;
        let has_timestamps = required_features.contains(g::Features::TIMESTAMP_QUERY);
        let (device, queue) = pollster::block_on(adapter.request_device(
            &g::DeviceDescriptor {
                required_features,
                ..Default::default()
            },
            None,
        ))
        .map_err(|e| e.to_string())?;
        let mut ui_gpu = UiSdfGpu::new(&device);
        let _ = ui_gpu.pipeline(&device, FORMAT, UiSdfPass::Native);
        let timestamps = has_timestamps.then(|| {
            let query_set = device.create_query_set(&g::QuerySetDescriptor {
                label: Some("ui sdf timestamp queries"),
                ty: g::QueryType::Timestamp,
                count: 2,
            });
            let resolve_buf = device.create_buffer(&g::BufferDescriptor {
                label: Some("ui sdf timestamp resolve"),
                size: 16,
                usage: g::BufferUsages::QUERY_RESOLVE | g::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let readback_buf = device.create_buffer(&g::BufferDescriptor {
                label: Some("ui sdf timestamp readback"),
                size: 16,
                usage: g::BufferUsages::MAP_READ | g::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            TimestampHarness {
                query_set,
                resolve_buf,
                readback_buf,
            }
        });
        Ok(Self {
            device,
            queue,
            ui_gpu,
            plan: UiPlan::default(),
            timestamps,
            target: None,
        })
    }

    fn target_view(&mut self, size: [u32; 2]) -> Result<&g::TextureView, String> {
        let max_dim = self.device.limits().max_texture_dimension_2d;
        if size[0] == 0 || size[1] == 0 || size[0] > max_dim || size[1] > max_dim {
            return Err("invalid UI timing target dimensions".into());
        }
        if self.target.as_ref().is_none_or(|(s, _)| *s != size) {
            let tex = self.device.create_texture(&g::TextureDescriptor {
                label: Some("ui sdf timing target"),
                size: g::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: g::TextureDimension::D2,
                format: FORMAT,
                usage: g::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            self.target = Some((size, tex.create_view(&Default::default())));
        }
        Ok(&self.target.as_ref().unwrap().1)
    }
}

#[cfg(feature = "native")]
fn validate_timing_list(list: &UiDisplayList) -> Result<(), String> {
    if list.panels().len() > MAX_DISPLAY_SLOTS {
        return Err("more than eight textured displays and vector panels".into());
    }
    for panel in list.panels() {
        check_cmds(list.commands(&panel.standard_glow), true)?;
    }
    for op in list.displays() {
        if let UiDisplayOp::Shapes { commands, .. } = op {
            check_cmds(list.commands(commands), false)?;
        }
    }
    for op in list.screen() {
        if let UiScreenOp::Shapes(range) = op {
            check_cmds(list.commands(range), false)?;
        }
    }
    Ok(())
}

#[cfg(feature = "native")]
pub fn measure_ui_sdf_gpu_ms(
    renderer: &mut WgpuRenderer,
    list: &UiDisplayList,
    size: [u32; 2],
) -> Result<UiGpuTimingSample, String> {
    if renderer.recovery_state() != GpuRecoveryState::Ready {
        return Err("device lost; call recover".into());
    }
    validate_timing_list(list)?;
    static HARNESS: OnceLock<Mutex<Option<UiTimingHarness>>> = OnceLock::new();
    let lock = HARNESS.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(UiTimingHarness::open()?);
    }
    let h = guard.as_mut().unwrap();
    let limits = h.device.limits();
    let storage_limit =
        u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
    let packet = FramePacket::default();
    let source = if list.is_empty() {
        UiSource::Empty
    } else {
        UiSource::List(list)
    };
    h.plan.build(&packet, source, size, storage_limit)?;
    let instance_count = h.plan.instances.len() as u32;
    let group = h.ui_gpu.prepare(&h.device, &h.queue, &h.plan)?;
    let pipe = h.ui_gpu.pipeline(&h.device, FORMAT, UiSdfPass::Native);
    let _ = h.target_view(size)?;
    let view = &h.target.as_ref().unwrap().1;
    let mut enc = h.device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_render_pass(&g::RenderPassDescriptor {
            label: Some("ui sdf timing"),
            color_attachments: &[Some(g::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: g::Operations {
                    load: g::LoadOp::Clear(g::Color::TRANSPARENT),
                    store: g::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: h.timestamps.as_ref().map(|ts| g::RenderPassTimestampWrites {
                query_set: &ts.query_set,
                beginning_of_pass_write_index: Some(0),
                end_of_pass_write_index: Some(1),
            }),
        });
        if let Some(bg) = &group {
            pass.set_pipeline(&pipe);
            pass.set_bind_group(0, bg, &[]);
            for step in &h.plan.screen {
                if let PlanStep::Sdf(run) = step {
                    if !run.is_empty() {
                        pass.draw(0..6, run.clone());
                    }
                }
            }
        }
    }
    if let Some(ts) = &h.timestamps {
        let pass_sub = h.queue.submit(Some(enc.finish()));
        h.device.poll(g::Maintain::WaitForSubmissionIndex(pass_sub));
        let mut resolve_enc = h.device.create_command_encoder(&Default::default());
        resolve_enc.resolve_query_set(&ts.query_set, 0..2, &ts.resolve_buf, 0);
        resolve_enc.copy_buffer_to_buffer(&ts.resolve_buf, 0, &ts.readback_buf, 0, 16);
        let resolve_sub = h.queue.submit(Some(resolve_enc.finish()));
        let slice = ts.readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(g::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        h.device
            .poll(g::Maintain::WaitForSubmissionIndex(resolve_sub));
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let mapped = slice.get_mapped_range();
        let t0 = u64::from_le_bytes(mapped[0..8].try_into().unwrap());
        let t1 = u64::from_le_bytes(mapped[8..16].try_into().unwrap());
        drop(mapped);
        ts.readback_buf.unmap();
        let period_ns = f64::from(h.queue.get_timestamp_period());
        let gpu_ms = (t1.saturating_sub(t0) as f64) * period_ns / 1_000_000.0;
        Ok(UiGpuTimingSample {
            gpu_ms,
            used_timestamp_query: true,
            instance_count,
        })
    } else {
        let start = Instant::now();
        h.queue.submit(Some(enc.finish()));
        h.device.poll(g::Maintain::Wait);
        Ok(UiGpuTimingSample {
            gpu_ms: start.elapsed().as_secs_f64() * 1_000.0,
            used_timestamp_query: false,
            instance_count,
        })
    }
}

/// One painter-order step at a seam: an SDF instance run or a source op by index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PlanStep {
    Sdf(Range<u32>),
    Op(u32),
}

/// Reusable per-frame plan; capacities survive across frames.
#[derive(Default)]
pub(super) struct UiPlan {
    pub instances: Vec<UiSdfInstance>,
    pub canvases: Vec<CanvasRow>,
    pub glow: Range<u32>,
    pub display: Vec<PlanStep>,
    pub screen: Vec<PlanStep>,
}

fn push_run(steps: &mut Vec<PlanStep>, start: u32, end: u32) {
    if start == end {
        return;
    }
    if let Some(PlanStep::Sdf(run)) = steps.last_mut() {
        if run.end == start {
            run.end = end;
            return;
        }
    }
    steps.push(PlanStep::Sdf(start..end));
}

/// Checked storage requirement for `count` records of `stride` bytes.
pub(super) fn storage_bytes(count: usize, stride: usize, limit: u64) -> Result<u64, String> {
    let bytes = count
        .checked_mul(stride)
        .and_then(|b| u64::try_from(b).ok())
        .ok_or("UI instance byte size overflow")?;
    u32::try_from(count).map_err(|_| "UI instance count exceeds u32")?;
    if bytes > limit {
        return Err("UI instance storage exceeds device binding limit".into());
    }
    Ok(bytes)
}

impl UiPlan {
    /// Flatten the source in painter order: glow, display seam, screen seam.
    pub(super) fn build(
        &mut self,
        f: &FramePacket,
        ui: UiSource,
        surface_size: [u32; 2],
        storage_limit: u64,
    ) -> Result<(), String> {
        self.instances.clear();
        self.canvases.clear();
        self.display.clear();
        self.screen.clear();
        self.glow = 0..0;
        if ui.is_empty() {
            return Ok(());
        }
        let screen_size = [surface_size[0] as f32, surface_size[1] as f32];
        self.canvases.push(CanvasRow {
            mvp: Mat4::IDENTITY.to_cols_array(),
            size_pad: [screen_size[0], screen_size[1], 1., 1.],
        });
        if let Some(cabin) = &f.cockpit {
            let view_proj = cabin.camera.proj * cabin.camera.view;
            for i in 0..ui.panel_len() {
                let p = ui.panel(i);
                self.canvases.push(CanvasRow {
                    mvp: (view_proj * p.transform).to_cols_array(),
                    size_pad: [p.canvas[0], p.canvas[1], PANEL_PAD, PANEL_PAD],
                });
            }
        }
        let panel_canvas = |canvases: &[CanvasRow], panel: u32| CanvasInfo {
            index: panel + 1,
            size: [
                canvases[panel as usize + 1].size_pad[0],
                canvases[panel as usize + 1].size_pad[1],
            ],
            pad: [PANEL_PAD; 2],
        };
        let len = |v: &Vec<UiSdfInstance>| v.len() as u32;
        if f.cockpit.is_some() && matches!(f.optics.mode, OpticsMode::Standard) {
            let start = len(&self.instances);
            for i in 0..ui.panel_len() {
                let canvas = panel_canvas(&self.canvases, i as u32);
                for cmd in ui.panel(i).glow {
                    pack_cmd(cmd, canvas, &mut self.instances);
                }
            }
            self.glow = start..len(&self.instances);
        }
        for i in 0..ui.display_len() {
            match ui.display(i) {
                DisplayRef::Texture(_) => self.display.push(PlanStep::Op(i as u32)),
                DisplayRef::Shapes(panel, cmds) => {
                    let canvas = panel_canvas(&self.canvases, panel);
                    let start = len(&self.instances);
                    for cmd in cmds {
                        pack_cmd(cmd, canvas, &mut self.instances);
                    }
                    push_run(&mut self.display, start, len(&self.instances));
                }
            }
        }
        let screen = CanvasInfo {
            index: 0,
            size: screen_size,
            pad: [1.; 2],
        };
        for i in 0..ui.screen_len() {
            match ui.screen(i) {
                ScreenRef::Shapes(cmds) => {
                    let start = len(&self.instances);
                    for cmd in cmds {
                        pack_cmd(cmd, screen, &mut self.instances);
                    }
                    push_run(&mut self.screen, start, len(&self.instances));
                }
                _ => self.screen.push(PlanStep::Op(i as u32)),
            }
        }
        storage_bytes(
            self.instances.len(),
            size_of::<UiSdfInstance>(),
            storage_limit,
        )?;
        Ok(())
    }
}

// ----------------------------------------------------------------------------------------
// GPU state.
// ----------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum UiSdfPass {
    /// Depth-tested crisp display on an internal-size target.
    Display,
    /// Crisp native output, no depth.
    Native,
    /// Additive HDR glow, depth-tested.
    Glow,
}

pub(super) struct UiSdfGpu {
    layout: g::BindGroupLayout,
    pipeline_layout: g::PipelineLayout,
    module: g::ShaderModule,
    camera: g::Buffer,
    msdf_atlas: g::Buffer,
    instances: Option<g::Buffer>,
    canvases: Option<g::Buffer>,
    group: Option<g::BindGroup>,
    pipes: Vec<(g::TextureFormat, UiSdfPass, g::RenderPipeline)>,
}

impl UiSdfGpu {
    pub fn new(d: &g::Device) -> Self {
        let entry = |binding, ty| g::BindGroupLayoutEntry {
            binding,
            visibility: g::ShaderStages::VERTEX_FRAGMENT,
            ty,
            count: None,
        };
        let layout = d.create_bind_group_layout(&g::BindGroupLayoutDescriptor {
            label: Some("ui sdf"),
            entries: &[
                entry(0, buffer(false)),
                entry(1, buffer(true)),
                entry(2, buffer(true)),
                entry(3, buffer(true)),
            ],
        });
        Self {
            pipeline_layout: pipeline_layout(d, &[&layout]),
            layout,
            module: module(d, UI_SDF),
            camera: upload(
                d,
                "ui sdf camera",
                &Mat4::IDENTITY.to_cols_array(),
                g::BufferUsages::UNIFORM,
            ),
            msdf_atlas: upload(
                d,
                "ui sdf msdf atlas",
                msdf_atlas_words(),
                g::BufferUsages::STORAGE,
            ),
            instances: None,
            canvases: None,
            group: None,
            pipes: vec![],
        }
    }

    /// Upload the plan's records and canvas table; returns the cached group, or `None` when
    /// the frame has no SDF instances (zero uploads).
    pub fn prepare(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        plan: &UiPlan,
    ) -> Result<Option<g::BindGroup>, String> {
        if plan.instances.is_empty() {
            return Ok(None);
        }
        let limits = d.limits();
        let limit = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
        let inst_bytes = storage_bytes(plan.instances.len(), size_of::<UiSdfInstance>(), limit)?;
        let canvas_bytes = storage_bytes(plan.canvases.len(), size_of::<CanvasRow>(), limit)?;
        let mut changed = false;
        for (slot, needed, label) in [
            (&mut self.instances, inst_bytes, "ui sdf instances"),
            (&mut self.canvases, canvas_bytes, "ui sdf canvases"),
        ] {
            if slot.as_ref().is_none_or(|b| b.size() < needed) {
                *slot = Some(d.create_buffer(&g::BufferDescriptor {
                    label: Some(label),
                    size: needed.next_power_of_two().min(limit).max(needed),
                    usage: g::BufferUsages::STORAGE | g::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
                changed = true;
            }
        }
        let (inst, canvas) = (
            self.instances.as_ref().unwrap(),
            self.canvases.as_ref().unwrap(),
        );
        q.write_buffer(inst, 0, bytemuck::cast_slice(&plan.instances));
        q.write_buffer(canvas, 0, bytemuck::cast_slice(&plan.canvases));
        if changed || self.group.is_none() {
            self.group = Some(bind(
                d,
                &self.layout,
                &[
                    self.camera.as_entire_binding(),
                    inst.as_entire_binding(),
                    canvas.as_entire_binding(),
                    self.msdf_atlas.as_entire_binding(),
                ],
            ));
        }
        Ok(self.group.clone())
    }

    pub fn pipeline(
        &mut self,
        d: &g::Device,
        format: g::TextureFormat,
        pass: UiSdfPass,
    ) -> g::RenderPipeline {
        if let Some((_, _, p)) = self
            .pipes
            .iter()
            .find(|(f, k, _)| *f == format && *k == pass)
        {
            return p.clone();
        }
        let blend = match pass {
            UiSdfPass::Glow => g::BlendState {
                color: g::BlendComponent {
                    src_factor: g::BlendFactor::One,
                    dst_factor: g::BlendFactor::One,
                    operation: g::BlendOperation::Add,
                },
                alpha: g::BlendComponent {
                    src_factor: g::BlendFactor::Zero,
                    dst_factor: g::BlendFactor::One,
                    operation: g::BlendOperation::Add,
                },
            },
            _ => g::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        };
        let pipe = d.create_render_pipeline(&g::RenderPipelineDescriptor {
            label: Some("ui sdf"),
            layout: Some(&self.pipeline_layout),
            vertex: g::VertexState {
                module: &self.module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(g::FragmentState {
                module: &self.module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(g::ColorTargetState {
                    format,
                    blend: Some(blend),
                    write_mask: g::ColorWrites::ALL,
                })],
            }),
            primitive: g::PrimitiveState::default(),
            depth_stencil: (pass != UiSdfPass::Native).then_some(g::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: false,
                depth_compare: g::CompareFunction::LessEqual,
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        self.pipes.push((format, pass, pipe.clone()));
        pipe
    }
}

impl Counts {
    /// One instanced draw for a coalesced SDF run: six vertices, two triangles per record.
    pub(super) fn sdf(&mut self, p: &mut g::RenderPass, run: &Range<u32>) {
        if run.is_empty() {
            return;
        }
        p.draw(0..6, run.clone());
        self.calls += 1;
        self.triangles += 2 * u64::from(run.end - run.start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn paint(rgba: [f32; 4]) -> UiPaint {
        UiPaint { rgba, clip: None }
    }
    const CANVAS: CanvasInfo = CanvasInfo {
        index: 0,
        size: [100., 50.],
        pad: [1., 1.],
    };
    fn pack(cmd: UiSdfCmd) -> Vec<UiSdfInstance> {
        let mut out = vec![];
        pack_cmd(&cmd, CANVAS, &mut out);
        out
    }
    fn arc(start: f32, sweep: f32, cap: UiCap) -> UiSdfCmd {
        UiSdfCmd::Arc {
            center: [50., 25.],
            radius: 10.,
            width: 2.,
            start_rad: start,
            sweep_rad: sweep,
            cap,
            paint: paint([1.; 4]),
        }
    }

    #[test]
    fn records_are_eighty_byte_pods() {
        assert_eq!(size_of::<UiSdfInstance>(), 80);
        assert_eq!(align_of::<UiSdfInstance>(), 16);
        assert_eq!(size_of::<CanvasRow>(), 80);
        let inst = UiSdfInstance {
            tags: [3, 1, 2, 0],
            ..Default::default()
        };
        let bytes: &[u8] = bytemuck::bytes_of(&inst);
        assert_eq!(
            &bytes[64..80],
            bytemuck::cast_slice::<u32, u8>(&[3, 1, 2, 0])
        );
    }

    #[test]
    fn quad_clamps_radius_and_skips_empty() {
        let q = |rect, radius| UiSdfCmd::Quad {
            rect,
            radius,
            paint: paint([0.5, 0.2, 0.1, 0.5]),
        };
        let out = pack(q([10., 10., 20., 8.], 50.));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].param, [4., 1., 0., 0.]);
        assert_eq!(out[0].tags, [KIND_QUAD, 0, 0, 0]);
        assert_eq!(out[0].clip, [0., 0., 100., 50.]);
        assert_eq!(out[0].color, [0.5, 0.2, 0.1, 0.5]);
        assert!(pack(q([10., 10., 0., 8.], 0.)).is_empty());
        assert!(pack(q([10., 10., 5., 0.], 0.)).is_empty());
    }

    #[test]
    fn degenerate_strokes_emit_nothing() {
        let line = |start, end, width| UiSdfCmd::Line {
            start,
            end,
            width,
            cap: UiCap::Round,
            paint: paint([1.; 4]),
        };
        assert!(pack(line([1., 1.], [1., 1.], 3.)).is_empty());
        assert!(pack(line([1., 1.], [9., 1.], 0.)).is_empty());
        let l = pack(line([1., 1.], [9., 4.], 3.));
        assert_eq!(l[0].geom, [1., 1., 9., 4.]);
        assert_eq!(l[0].param, [3., 0., 0., 0.]);
        assert_eq!(l[0].tags, [KIND_LINE, 1, 0, 0]);
        let ring = |radius, width| UiSdfCmd::Ring {
            center: [20., 20.],
            radius,
            width,
            paint: paint([1.; 4]),
        };
        assert!(pack(ring(0., 3.)).is_empty());
        assert!(pack(ring(4., 0.)).is_empty());
        assert_eq!(pack(ring(4., 3.))[0].tags[0], KIND_RING);
        assert!(pack(arc(1., 0., UiCap::Butt)).is_empty());
    }

    #[test]
    fn arcs_canonicalize_negative_wrapped_and_full_sweeps() {
        let a = pack(arc(-20f32.to_radians(), 50f32.to_radians(), UiCap::Butt));
        assert!((a[0].param[1] - 340f32.to_radians()).abs() < 1e-5);
        assert!((a[0].param[2] - 50f32.to_radians()).abs() < 1e-6);
        // A reversed sweep covering the same interval canonicalizes to the same record.
        let reverse = pack(arc(30f32.to_radians(), -50f32.to_radians(), UiCap::Butt));
        assert!((reverse[0].param[1] - a[0].param[1]).abs() < 1e-5);
        assert!((reverse[0].param[2] - a[0].param[2]).abs() < 1e-5);
        assert_eq!(reverse[0].tags, [KIND_ARC, 0, 0, 0]);
        let wrapped = pack(arc(5. * TAU + 0.5, 1., UiCap::Round));
        assert!((wrapped[0].param[1] - 0.5).abs() < 1e-4);
        assert_eq!(wrapped[0].tags[1], 1);
        for sweep in [TAU, -TAU, 7.] {
            let full = pack(arc(1., sweep, UiCap::Round));
            assert_eq!(full[0].tags, [KIND_RING, 0, 0, 0]);
            assert_eq!(full[0].geom, [50., 25., 10., 0.]);
            assert_eq!(full[0].param, [2., 0., 0., 0.]);
        }
        assert!(pack(arc(0., PI, UiCap::Butt))[0].param[2] <= PI);
    }

    #[test]
    fn bars_expand_track_then_fill() {
        let bar = |progress| UiSdfCmd::Bar {
            rect: [10., 10., 40., 10.],
            radius: 3.,
            progress,
            track: paint([0.1, 0.1, 0.1, 1.]),
            fill: paint([0., 0.5, 0., 0.5]),
        };
        let zero = pack(bar(-1.));
        assert_eq!(zero.len(), 1);
        assert_eq!(zero[0].color, [0.1, 0.1, 0.1, 1.]);
        let full = pack(bar(3.));
        assert_eq!(full.len(), 2);
        assert_eq!(
            (full[1].tags[0], full[1].geom, full[1].param),
            (KIND_QUAD, full[0].geom, full[0].param)
        );
        let half = pack(bar(0.5));
        assert_eq!(half[1].tags[0], KIND_BAR);
        assert_eq!(half[1].param, [3., 0.5, 0., 0.]);
        assert_eq!(half[1].color, [0., 0.5, 0., 0.5]);
    }

    #[test]
    fn clips_intersect_canvas_with_empty_culling() {
        let quad = |clip| UiSdfCmd::Quad {
            rect: [10., 10., 20., 20.],
            radius: 0.,
            paint: UiPaint {
                rgba: [1.; 4],
                clip,
            },
        };
        assert_eq!(
            pack(quad(Some([-5., 5., 50., 100.])))[0].clip,
            [0., 5., 45., 50.]
        );
        assert!(pack(quad(Some([10., 10., 0., 5.]))).is_empty());
        assert!(pack(quad(Some([200., 0., 10., 10.]))).is_empty());
        // Clip far from the shape plus its one-pixel fringe culls the record.
        assert!(pack(quad(Some([60., 0., 10., 10.]))).is_empty());
        assert_eq!(pack(quad(Some([30.5, 0., 10., 50.]))).len(), 1);
        // Shapes entirely off-canvas cull.
        let off = UiSdfCmd::Quad {
            rect: [120., 10., 5., 5.],
            radius: 0.,
            paint: paint([1.; 4]),
        };
        assert!(pack(off).is_empty());
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        let bad = [
            UiSdfCmd::Quad {
                rect: [0., 0., -1., 2.],
                radius: 0.,
                paint: paint([1.; 4]),
            },
            UiSdfCmd::Quad {
                rect: [0., 0., 1., 2.],
                radius: -1.,
                paint: paint([1.; 4]),
            },
            UiSdfCmd::Quad {
                rect: [0., 0., 1., 2.],
                radius: 0.,
                paint: paint([0.6, 0., 0., 0.5]),
            },
            UiSdfCmd::Quad {
                rect: [f32::MAX, 0., f32::MAX, 2.],
                radius: 0.,
                paint: paint([1.; 4]),
            },
            UiSdfCmd::Line {
                start: [0., f32::NAN],
                end: [1., 1.],
                width: 1.,
                cap: UiCap::Butt,
                paint: paint([1.; 4]),
            },
            UiSdfCmd::Ring {
                center: [0., 0.],
                radius: 1.,
                width: -1.,
                paint: paint([1.; 4]),
            },
            UiSdfCmd::Quad {
                rect: [0., 0., 1., 2.],
                radius: 0.,
                paint: UiPaint {
                    rgba: [1.; 4],
                    clip: Some([0., 0., -2., 1.]),
                },
            },
        ];
        for cmd in &bad {
            assert!(check_cmd(cmd, false).is_err(), "{cmd:?}");
        }
        let hdr = |rgba| UiSdfCmd::Quad {
            rect: [0., 0., 1., 1.],
            radius: 0.,
            paint: paint(rgba),
        };
        assert!(check_cmd(&hdr([40., 2., 0., 0.5]), true).is_ok());
        assert!(check_cmd(&hdr([40., 2., 0., 0.5]), false).is_err());
        assert!(check_cmd(&hdr([1., 0., 0., 0.]), true).is_err());
        assert!(check_cmd(&hdr([70000., 0., 0., 1.]), true).is_err());
        assert!(check_cmd(&hdr([0., 0., 0., 1.5]), true).is_err());
    }

    #[test]
    fn storage_limits_are_checked_before_allocation() {
        assert_eq!(storage_bytes(4, 80, 320), Ok(320));
        assert!(storage_bytes(5, 80, 320).is_err());
        assert!(storage_bytes(usize::MAX, 80, u64::MAX).is_err());
    }

    #[test]
    fn runs_coalesce_until_a_barrier() {
        let mut steps = vec![];
        push_run(&mut steps, 0, 2);
        push_run(&mut steps, 2, 2);
        push_run(&mut steps, 2, 5);
        steps.push(PlanStep::Op(1));
        push_run(&mut steps, 5, 6);
        assert_eq!(
            steps,
            [PlanStep::Sdf(0..5), PlanStep::Op(1), PlanStep::Sdf(5..6)]
        );
    }

    #[cfg(feature = "native")]
    fn build_realistic_strata_ui_workload(width: f32, height: f32) -> strata_ui::UiDrawList {
        let mut list = strata_ui::UiDrawList {
            canvas_size: [width, height],
            commands: Vec::with_capacity(320),
        };
        for i in 0..10usize {
            let x = 24.0 + (i % 2) as f32 * (width - 280.0);
            let y = 32.0 + (i / 2) as f32 * 250.0;
            list.commands.push(strata_ui::UiDrawCmd::Quad {
                rect: strata_ui::UiRect::new(x, y, 240.0, 84.0),
                radius_px: 6.0,
                fill_rgba: [0.09, 0.12, 0.16, 1.0],
                border_rgba: [0.32, 0.56, 0.78, 1.0],
                border_px: 1.5,
                clip: None,
            });
        }
        for i in 0..40usize {
            let col = (i % 4) as f32;
            let row = (i / 4) as f32;
            let x = 28.0 + col * 108.0;
            let y = 140.0 + row * 52.0;
            list.commands.push(strata_ui::UiDrawCmd::Quad {
                rect: strata_ui::UiRect::new(x, y, 96.0, 40.0),
                radius_px: 4.0,
                fill_rgba: [0.11, 0.15, 0.21, 1.0],
                border_rgba: [0.35, 0.45, 0.58, 1.0],
                border_px: 1.0,
                clip: None,
            });
        }
        for i in 0..50usize {
            let col = (i % 10) as f32;
            let row = (i / 10) as f32;
            let x = width - 560.0 + col * 52.0;
            let y = 140.0 + row * 28.0;
            list.commands.push(strata_ui::UiDrawCmd::Quad {
                rect: strata_ui::UiRect::new(x, y, 44.0, 18.0),
                radius_px: 3.0,
                fill_rgba: [0.14, 0.20, 0.28, 0.96],
                border_rgba: [0.0, 0.0, 0.0, 0.0],
                border_px: 0.0,
                clip: None,
            });
        }
        for i in 0..50usize {
            let x = 32.0 + (i % 5) as f32 * 160.0;
            let y = 720.0 + (i / 5) as f32 * 24.0;
            list.commands.push(strata_ui::UiDrawCmd::Bar {
                rect: strata_ui::UiRect::new(x, y, 140.0, 8.0),
                radius_px: 3.0,
                progress: ((i % 9) as f32 + 1.0) / 10.0,
                track_rgba: [0.16, 0.20, 0.26, 0.95],
                fill_rgba: [0.22, 0.74, 0.96, 1.0],
                clip: None,
            });
        }
        for i in 0..40usize {
            let x = 40.0 + (i % 8) as f32 * 150.0;
            let y = height - 120.0 + (i / 8) as f32 * 18.0;
            list.commands.push(strata_ui::UiDrawCmd::Line {
                start: [x, y],
                end: [x + 120.0, y],
                width_px: 2.0,
                round_cap: true,
                rgba: [0.42, 0.72, 0.92, 0.9],
                clip: None,
            });
        }
        for i in 0..30usize {
            let cx = width - 480.0 + (i % 6) as f32 * 72.0;
            let cy = 340.0 + (i / 6) as f32 * 64.0;
            list.commands.push(strata_ui::UiDrawCmd::Ring {
                center: [cx, cy],
                radius_px: 14.0,
                width_px: 2.0,
                rgba: [0.35, 0.85, 0.55, 0.95],
                clip: None,
            });
        }
        for i in 0..30usize {
            let cx = width - 444.0 + (i % 6) as f32 * 72.0;
            let cy = 340.0 + (i / 6) as f32 * 64.0;
            list.commands.push(strata_ui::UiDrawCmd::Arc {
                center: [cx, cy],
                radius_px: 14.0,
                width_px: 2.5,
                start_rad: -0.5 * PI,
                sweep_rad: 1.2 * PI,
                round_cap: true,
                rgba: [0.96, 0.72, 0.24, 1.0],
                clip: None,
            });
        }
        for i in 0..40usize {
            let col = (i % 4) as f32;
            let row = (i / 4) as f32;
            let x = 36.0 + col * 108.0;
            let y = 152.0 + row * 52.0;
            list.commands.push(strata_ui::UiDrawCmd::TextRun {
                origin: [x, y],
                size_px: 15.0,
                tabular_nums: true,
                rgba: [0.95, 0.97, 0.99, 1.0],
                text: format!("CH{:02}:98.4K", i),
                clip: None,
            });
        }
        list
    }

    #[test]
    fn msdf_atlas_has_distinct_rgb_corners_where_median_differs_from_green() {
        let atlas = msdf_atlas_words();
        let mut distinct_and_median_ne_g = 0usize;
        for &word in atlas {
            let r = (word & 0xFF) as u8;
            let g = ((word >> 8) & 0xFF) as u8;
            let b = ((word >> 16) & 0xFF) as u8;
            let med = r.min(g).max(r.max(g).min(b));
            if r != g && g != b && r != b && med != g {
                distinct_and_median_ne_g += 1;
            }
        }
        assert!(
            distinct_and_median_ne_g > 100,
            "expected >100 corner MSDF texels with distinct (r,g,b) and median3 != g, got {distinct_and_median_ne_g}"
        );
    }

    #[test]
    fn glyph_packing_preserves_full_uv_rect_and_px_range() {
        let uv = msdf_glyph_uv('A');
        let out = pack(UiSdfCmd::Glyph {
            rect: [12.0, 8.0, 14.0, 20.0],
            uv_rect: uv,
            px_range: MSDF_PX_RANGE,
            paint: paint([1.0, 1.0, 1.0, 1.0]),
        });
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].tags, [KIND_GLYPH, 0, 0, MSDF_PX_RANGE.to_bits()]);
        assert_eq!(out[0].param, uv);
        assert_eq!(out[0].geom, [12.0, 8.0, 14.0, 20.0]);
    }

    #[test]
    #[cfg(feature = "native")]
    fn compile_strata_ui_draw_list_batches_and_renders_msdf_glyphs() {
        let src = build_realistic_strata_ui_workload(2560.0, 1440.0);
        let mut display = UiDisplayList::default();
        compile_strata_ui_draw_list(&src, &mut display).unwrap();
        let mut plan = UiPlan::default();
        plan.build(&FramePacket::default(), UiSource::List(&display), [2560, 1440], 1 << 26)
            .unwrap();
        let glyph_count = plan
            .instances
            .iter()
            .filter(|inst| inst.tags[0] == KIND_GLYPH)
            .count();
        assert_eq!(glyph_count, 400);
        assert!(plan.instances.len() >= 650);
        assert!(plan.screen.len() <= 4);
        assert_eq!(plan.screen.len(), 1);

        let gpu = WgpuRenderer::open().unwrap();
        let mut glyph_src = strata_ui::UiDrawList {
            canvas_size: [160.0, 64.0],
            commands: vec![strata_ui::UiDrawCmd::TextRun {
                origin: [16.0, 12.0],
                size_px: 36.0,
                tabular_nums: false,
                rgba: [1.0, 1.0, 1.0, 1.0],
                text: "HAM0".into(),
                clip: None,
            }],
        };
        let mut glyph_list = UiDisplayList::default();
        compile_strata_ui_draw_list(&glyph_src, &mut glyph_list).unwrap();
        let camera =
            CameraDesc::perspective(glam::Vec3::Z * 3.0, glam::Vec3::ZERO, 0.8, 160.0 / 64.0, 0.1, 20.0);
        let mut base_pkt = FramePacket::scene(camera);
        base_pkt.diagnostic_exterior = Some([0.0, 0.0, 0.0]);
        let bg_only = gpu.render_offscreen_rgba(&base_pkt, 160, 64).unwrap();
        base_pkt.ui = Some(&glyph_list);
        let with_glyphs = gpu.render_offscreen_rgba(&base_pkt, 160, 64).unwrap();
        let lit_pixels = bg_only
            .chunks_exact(4)
            .zip(with_glyphs.chunks_exact(4))
            .filter(|(a, b)| b[0] > a[0].saturating_add(40))
            .count();
        assert!(lit_pixels > 80, "expected MSDF glyphs to rasterize bright pixels, got {lit_pixels}");

        glyph_src.commands.push(strata_ui::UiDrawCmd::TextRun {
            origin: [0.0, f32::NAN],
            size_px: 14.0,
            tabular_nums: false,
            rgba: [1.0; 4],
            text: "X".into(),
            clip: None,
        });
        assert!(compile_strata_ui_draw_list(&glyph_src, &mut glyph_list).is_err());
    }

    #[test]
    #[ignore]
    #[cfg(feature = "native")]
    fn ui_sdf_gpu_timing_1440p_under_0_25ms() {
        let mut renderer = WgpuRenderer::open().unwrap();
        let src = build_realistic_strata_ui_workload(2560.0, 1440.0);
        let mut display = UiDisplayList::default();
        compile_strata_ui_draw_list(&src, &mut display).unwrap();
        for _ in 0..3 {
            let _ = measure_ui_sdf_gpu_ms(&mut renderer, &display, [2560, 1440]).unwrap();
        }
        let mut samples = Vec::with_capacity(9);
        let mut last_count = 0u32;
        let mut used_ts = true;
        for _ in 0..9 {
            let s = measure_ui_sdf_gpu_ms(&mut renderer, &display, [2560, 1440]).unwrap();
            used_ts &= s.used_timestamp_query;
            last_count = s.instance_count;
            samples.push(s.gpu_ms);
        }
        samples.sort_by(|a, b| a.total_cmp(b));
        let median_ms = samples[samples.len() / 2];
        let min_ms = samples[0];
        let max_ms = *samples.last().unwrap();
        println!(
            "ui_sdf_gpu_timing_1440p: instances={} used_timestamp_query={} median_ms={:.4} min_ms={:.4} max_ms={:.4} samples={:?}",
            last_count, used_ts, median_ms, min_ms, max_ms, samples
        );
        assert!(last_count >= 650);
        if cfg!(target_os = "macos") {
            assert!(used_ts, "expected hardware Metal TIMESTAMP_QUERY");
            assert!(median_ms > 0.0, "expected non-zero Metal GPU timestamp");
        }
        assert!(
            median_ms < 0.25,
            "expected 1440p UI SDF median < 0.25 ms, got {median_ms:.4} ms"
        );
    }
}
