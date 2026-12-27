use crate::{CameraDesc, MeshHandle, MeshRange, PointLight3D, PoseInstance80B, TextureHandle};
use glam::{Mat4, Vec3};
pub use strata_core::FxEvent32B;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpticsMode {
    #[default]
    Standard,
    NightVision,
    ThermalWhiteHot,
    ThermalIronbow,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TonemapMode {
    #[default]
    Aces,
    Agx,
    AgxPunchy,
}

#[derive(Clone, Copy, Debug)]
pub struct OpticsParams {
    pub grade: crate::GradeParams,
    pub mode: OpticsMode,
    pub exposure: f32,
    pub auto_gain: f32,
    pub nuc_wipe: f32,
    pub vignette: f32,
    pub bloom: f32,
    pub anamorphic: f32,
    pub aberration: f32,
    /// Filmic display transform (`Aces`, `Agx`, or `AgxPunchy`).
    pub tonemap: TonemapMode,
    /// Temporal EV100 auto-exposure adaptation rate (`0.0` = fixed deterministic exposure; `> 0.0` = smooth eye adaptation).
    pub auto_exposure: f32,
    /// Half-resolution GTAO & screen-space sun contact shadow intensity (`0.0` disables; default `1.0`).
    pub gtao_strength: f32,
    /// Half-resolution volumetric light-shaft & battle-mist intensity multiplier (`0.0` disables; default `1.0`).
    pub volumetric_fog: f32,
    /// Screen-space wet puddle & glossy surface reflection strength (`0.0` disables; default `1.0`).
    pub ssr_strength: f32,
}
pub type OpticsDesc = OpticsParams;
impl Default for OpticsParams {
    fn default() -> Self {
        Self {
            mode: OpticsMode::Standard,
            grade: Default::default(),
            exposure: 1.,
            auto_gain: 1.,
            nuc_wipe: 0.,
            vignette: 0.2,
            bloom: 0.13,
            anamorphic: 0.08,
            aberration: 0.001,
            tonemap: TonemapMode::default(),
            auto_exposure: 0.,
            gtao_strength: 1.,
            volumetric_fog: 1.,
            ssr_strength: 1.,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct ShieldDomeDesc {
    pub center: Vec3,
    pub radius: f32,
    pub ground_y: f32,
    pub color: Vec3,
    pub hit_direction: Vec3,
    pub hit_age: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct SpotlightDesc {
    pub origin: Vec3,
    pub direction: Vec3,
    pub length: f32,
    pub end_radius: f32,
    pub color: Vec3,
    pub density: f32,
    /// Direct surface lighting from the first active spotlight. Zero gives a volume-only beam.
    pub intensity: f32,
    /// Hotspot to outer radius ratio. Nonpositive values select 0.40.
    pub inner_cone_ratio: f32,
}
/// A cap of a sphere around `BeamFx3D::start`, facing `end`, which lies on its middle. The beam's
/// width is the depth of the squeezed air behind the front.
#[derive(Clone, Copy, Debug)]
pub struct PressureFront {
    /// Radians from the middle of the cap to its rim.
    pub half_angle: f32,
    /// Life so far, `0..=1`.
    pub age: f32,
    /// How strongly the front bends the view behind it.
    pub refraction: f32,
    /// Light of the plasma threads.
    pub glow: f32,
    /// Mist condensing in the thin air behind the front.
    pub vapor: f32,
    /// Distance between threads. A quarter of the wavelength that lit them.
    pub cell: f32,
}
#[derive(Clone, Copy, Debug)]
pub enum BeamKind {
    Tracer,
    Plasma,
    Spark,
    Rain,
    ShockRing,
    /// A curved sheet of air that breaks down into plasma threads and bursts outward.
    PressureFront(PressureFront),
    /// Offset of the curved streak midpoint from the straight chord.
    SparkArc {
        bend: Vec3,
    },
    /// Recipe-controlled variant of the plasma shader.
    LayeredPlasma {
        core_color: Vec3,
        core_fraction: f32,
        phase: f32,
    },
}
#[derive(Clone, Copy, Debug)]
pub struct BeamFx3D {
    pub start: Vec3,
    pub end: Vec3,
    pub width: f32,
    pub color: Vec3,
    pub kind: BeamKind,
}
#[derive(Clone, Copy, Debug)]
pub enum ParticleKind {
    Blast,
    Flame,
    Smoke,
    ColdMist,
    Spark,
    Casing,
    Rain,
    ThrusterPlume,
    MuzzleFlare,
    ShockDisc,
}
#[derive(Clone, Copy, Debug)]
pub struct BillboardFx3D {
    pub center: Vec3,
    pub velocity: Vec3,
    pub radius: f32,
    pub color: Vec3,
    pub opacity: f32,
    pub age: f32,
    /// Birth-stable roll in radians.
    pub rotation: f32,
    pub kind: ParticleKind,
}
pub type VfxParticle = BillboardFx3D;
#[derive(Clone, Copy, Debug)]
pub struct DisplayQuad {
    pub transform: Mat4,
    pub texture: TextureHandle,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct CanopyGlass {
    /// Radians from vertical about the lower pivot. None parks the wiper.
    pub canopy_wiper_angle: Option<f32>,
    pub canopy_scratches: f32,
}

impl CockpitPassDesc<'_> {
    pub fn with_glass(mut self, glass: CanopyGlass) -> Self {
        self.camera.canopy_glass = glass;
        self
    }
}
pub struct CockpitPassDesc<'a> {
    pub camera: CameraDesc,
    pub poses: &'a [PoseInstance80B],
    pub mesh_ranges: &'a [MeshRange],
    pub lights: &'a [PointLight3D],
    pub canopy: Option<(MeshHandle, u32)>,
    pub canopy_rain: f32,
    pub displays: &'a [DisplayQuad],
}
#[derive(Clone, Copy, Debug)]
pub struct UiOverlayQuad {
    /// Top-left origin, normalized x, y, width, height (used when `corners` is `None`).
    pub rect: [f32; 4],
    /// Optional 4-corner normalized screen coordinates `[TL, TR, BR, BL]` for exact GPU
    /// projective perspective homography compositing onto angled surfaces/bezels.
    pub corners: Option<[[f32; 2]; 4]>,
    pub texture: TextureHandle,
    /// Linear premultiplied tint; texture RGB must also be premultiplied in linear space.
    pub tint: [f32; 4],
}
impl UiOverlayQuad {
    /// Axis-aligned screen-space overlay quad from normalized `[x, y, w, h]`.
    pub const fn new(rect: [f32; 4], texture: TextureHandle, tint: [f32; 4]) -> Self {
        Self {
            rect,
            corners: None,
            texture,
            tint,
        }
    }

    /// Projective 4-corner overlay quad from normalized top-left screen `[TL, TR, BR, BL]`.
    pub const fn perspective(
        corners: [[f32; 2]; 4],
        texture: TextureHandle,
        tint: [f32; 4],
    ) -> Self {
        Self {
            rect: [0.0; 4],
            corners: Some(corners),
            texture,
            tint,
        }
    }
}
pub type UiQuadDraw = UiOverlayQuad;

#[derive(Clone, Copy, Debug)]
pub struct UiLine2D {
    /// Normalized top-left screen-space start point.
    pub start: [f32; 2],
    /// Normalized top-left screen-space end point.
    pub end: [f32; 2],
    /// Thickness in physical output pixels.
    pub thickness_px: f32,
    /// Linear premultiplied RGBA color.
    pub tint: [f32; 4],
}

// ---------------------------------------------------------------------------------------------
// Ordered vector UI. Rectangles are [left, top, width, height] in a canvas with +x right and
// +y down. Screen canvases use physical output pixels; panels declare their own logical size.
// Angle zero points right and a positive sweep turns clockwise on screen.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiCap {
    Butt,
    Round,
}

#[derive(Clone, Copy, Debug)]
pub struct UiPaint {
    /// Linear, already premultiplied RGBA.
    pub rgba: [f32; 4],
    /// Optional clip rectangle in the shape's canvas; `None` clips to the canvas.
    pub clip: Option<[f32; 4]>,
}

#[derive(Clone, Copy, Debug)]
pub enum UiSdfCmd {
    Quad {
        rect: [f32; 4],
        radius: f32,
        paint: UiPaint,
    },
    Line {
        start: [f32; 2],
        end: [f32; 2],
        width: f32,
        cap: UiCap,
        paint: UiPaint,
    },
    Ring {
        center: [f32; 2],
        radius: f32,
        width: f32,
        paint: UiPaint,
    },
    Arc {
        center: [f32; 2],
        radius: f32,
        width: f32,
        start_rad: f32,
        sweep_rad: f32,
        cap: UiCap,
        paint: UiPaint,
    },
    Bar {
        rect: [f32; 4],
        radius: f32,
        progress: f32,
        track: UiPaint,
        fill: UiPaint,
    },
    Glyph {
        rect: [f32; 4],
        uv_rect: [f32; 4],
        px_range: f32,
        paint: UiPaint,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum UiScreenItem<'a> {
    Overlay(UiOverlayQuad),
    Line(UiLine2D),
    Shapes(&'a [UiSdfCmd]),
}

#[derive(Clone, Copy, Debug)]
pub struct UiSdfPanel<'a> {
    /// Maps the unit display plane ([-1, 1]^2, +y up) into cockpit world space.
    pub transform: Mat4,
    /// Positive logical canvas width and height.
    pub canvas: [f32; 2],
    /// Optional HDR additive glow drawn into standard-optics near-field radiance.
    pub standard_glow: &'a [UiSdfCmd],
}

#[derive(Clone, Copy, Debug)]
pub enum UiDisplayItem<'a> {
    Texture(DisplayQuad),
    Shapes { panel: u32, commands: &'a [UiSdfCmd] },
}

/// Borrowed explicit composition for callers that already hold slices.
#[derive(Clone, Copy, Debug, Default)]
pub struct UiComposition<'a> {
    pub screen: &'a [UiScreenItem<'a>],
    pub panels: &'a [UiSdfPanel<'a>],
    pub displays: &'a [UiDisplayItem<'a>],
}

impl UiComposition<'_> {
    pub fn is_empty(&self) -> bool {
        self.screen.is_empty() && self.panels.is_empty() && self.displays.is_empty()
    }
}

use core::ops::Range;

#[derive(Clone, Debug)]
pub struct UiSdfPanelDesc {
    pub transform: Mat4,
    pub canvas: [f32; 2],
    pub standard_glow: Range<u32>,
}

#[derive(Clone, Debug)]
pub enum UiScreenOp {
    Overlay(UiOverlayQuad),
    Line(UiLine2D),
    Shapes(Range<u32>),
}

#[derive(Clone, Debug)]
pub enum UiDisplayOp {
    Texture(DisplayQuad),
    Shapes { panel: u32, commands: Range<u32> },
}

/// Persistent, owned ordered UI stream. Rebuild each update with `clear` (capacities survive)
/// and hand it to the renderer through `FramePacket::ui`.
#[derive(Clone, Debug, Default)]
pub struct UiDisplayList {
    commands: Vec<UiSdfCmd>,
    panels: Vec<UiSdfPanelDesc>,
    screen: Vec<UiScreenOp>,
    displays: Vec<UiDisplayOp>,
}

impl UiDisplayList {
    pub fn clear(&mut self) {
        self.commands.clear();
        self.panels.clear();
        self.screen.clear();
        self.displays.clear();
    }

    /// True when no panel, screen or display op exists, regardless of scratch commands.
    pub fn is_empty(&self) -> bool {
        self.panels.is_empty() && self.screen.is_empty() && self.displays.is_empty()
    }

    pub fn push_commands(&mut self, commands: &[UiSdfCmd]) -> Result<Range<u32>, String> {
        let start = u32::try_from(self.commands.len()).map_err(|_| "UI command count overflow")?;
        let end = u32::try_from(commands.len())
            .ok()
            .and_then(|n| start.checked_add(n))
            .ok_or("UI command count overflow")?;
        self.commands.extend_from_slice(commands);
        Ok(start..end)
    }

    pub fn push_panel(&mut self, panel: UiSdfPanelDesc) -> Result<u32, String> {
        self.check_range(&panel.standard_glow)?;
        let index = u32::try_from(self.panels.len()).map_err(|_| "UI panel count overflow")?;
        self.panels.push(panel);
        Ok(index)
    }

    pub fn push_screen(&mut self, op: UiScreenOp) -> Result<(), String> {
        if let UiScreenOp::Shapes(range) = &op {
            self.check_range(range)?;
        }
        self.screen.push(op);
        Ok(())
    }

    pub fn push_display(&mut self, op: UiDisplayOp) -> Result<(), String> {
        if let UiDisplayOp::Shapes { panel, commands } = &op {
            if *panel as usize >= self.panels.len() {
                return Err("unknown UI panel index".into());
            }
            self.check_range(commands)?;
        }
        self.displays.push(op);
        Ok(())
    }

    fn check_range(&self, range: &Range<u32>) -> Result<(), String> {
        if range.start > range.end || range.end as usize > self.commands.len() {
            return Err("invalid UI command range".into());
        }
        Ok(())
    }

    pub(crate) fn commands(&self, range: &Range<u32>) -> &[UiSdfCmd] {
        &self.commands[range.start as usize..range.end as usize]
    }
    pub(crate) fn panels(&self) -> &[UiSdfPanelDesc] {
        &self.panels
    }
    pub(crate) fn screen(&self) -> &[UiScreenOp] {
        &self.screen
    }
    pub(crate) fn displays(&self) -> &[UiDisplayOp] {
        &self.displays
    }
    /// Current vector capacities (commands, panels, screen, displays).
    pub fn capacities(&self) -> [usize; 4] {
        [
            self.commands.capacity(),
            self.panels.capacity(),
            self.screen.capacity(),
            self.displays.capacity(),
        ]
    }
    /// Current vector lengths (commands, panels, screen, displays).
    pub fn lengths(&self) -> [usize; 4] {
        [
            self.commands.len(),
            self.panels.len(),
            self.screen.len(),
            self.displays.len(),
        ]
    }
}
