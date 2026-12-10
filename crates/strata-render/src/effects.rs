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
#[derive(Clone, Copy, Debug)]
pub enum BeamKind {
    Tracer,
    Plasma,
    Spark,
    Rain,
    ShockRing,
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
