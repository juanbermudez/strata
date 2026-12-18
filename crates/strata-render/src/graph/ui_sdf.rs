//! Ordered vector UI: source resolution, validation, instance packing, painter-order batch
//! planning and the private SDF bind group/pipelines.
use super::*;
use core::ops::Range;
use std::f32::consts::TAU;

pub(super) const KIND_QUAD: u32 = 0;
pub(super) const KIND_LINE: u32 = 1;
pub(super) const KIND_RING: u32 = 2;
pub(super) const KIND_ARC: u32 = 3;
pub(super) const KIND_BAR: u32 = 4;
pub(super) const KIND_GLYPH: u32 = 5;
const MAX_DISPLAY_SLOTS: usize = 8;
const HDR_MAX: f32 = 65504.;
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
            if !finite(uv_rect) || !px_range.is_finite() || *px_range <= 0.0 {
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
    let mut emit = |kind: u32, cap: u32, geom: [f32; 4], param: [f32; 4], paint: &UiPaint| {
        let Some(clip) = effective_clip(paint.clip, canvas.size) else {
            return;
        };
        let inst = UiSdfInstance {
            geom,
            param,
            color: paint.rgba,
            clip,
            tags: [kind, cap, canvas.index, 0],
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
                emit(KIND_QUAD, 0, *rect, [r, 1., 0., 0.], paint);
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
                emit(KIND_LINE, cap_tag(cap), geom, [*width, 0., 0., 0.], paint);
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
                emit(KIND_RING, 0, geom, [*width, 0., 0., 0.], paint);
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
                emit(KIND_RING, 0, geom, [*width, 0., 0., 0.], paint);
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
            emit(KIND_QUAD, 0, *rect, [r, 1., 0., 0.], track);
            let progress = progress.clamp(0., 1.);
            if progress >= 1. {
                emit(KIND_QUAD, 0, *rect, [r, 1., 0., 0.], fill);
            } else if progress > 0. {
                emit(KIND_BAR, 0, *rect, [r, progress, 0., 0.], fill);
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
                *rect,
                [uv_rect[0], uv_rect[1], uv_rect[2], *px_range],
                paint,
            );
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiGpuTimingSample {
    pub gpu_ms: f64,
    pub used_timestamp_query: bool,
    pub instance_count: u32,
}

pub fn compile_strata_ui_draw_list(
    _src: &strata_ui::UiDrawList,
    _dst: &mut UiDisplayList,
) -> Result<(), String> {
    Ok(())
}

pub fn measure_ui_sdf_gpu_ms(
    _renderer: &mut WgpuRenderer,
    _list: &UiDisplayList,
    _size: [u32; 2],
) -> Result<UiGpuTimingSample, String> {
    Ok(UiGpuTimingSample::default())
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
}
