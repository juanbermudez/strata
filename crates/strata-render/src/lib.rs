pub mod bundles;
pub mod cluster;
pub use cluster::*;
pub mod deform;
pub mod device;
pub mod drs;
pub use drs::*;
pub mod froxel_decal;
pub use froxel_decal::*;
pub mod effects;
pub mod env_preset;
pub mod geometry;
mod graph;
pub mod lifecycle;
pub mod media;
pub use media::{AtmosphereMedia, CloudShadowParams, GradeParams, WindParams};
pub mod clouds;
pub mod gi;
pub(crate) mod fog_volumes;
pub mod gpu_particles;
pub mod ibl;
pub mod imprint;
pub mod meshlet;
pub mod organic;
pub mod pipeline;
pub mod pixels;
pub use pixels::Pixels;
pub mod portrait;
mod pyro;
#[cfg(feature = "image-codecs")]
pub use pyro::{generate_fallback_sheets, ProceduralPyroSheets};
pub mod quality;
pub mod readback;
pub mod text;
pub mod texture;
pub mod ui_scene;
pub mod ui_style;
mod ui_texture;
pub mod vfx;
pub mod warmup;
pub use clouds::*;
pub use gi::*;
pub use gpu_particles::*;
pub use ibl::decode_radiance_hdr;
pub use meshlet::*;
pub use ui_style::{UiSurfaceParams, UiSurfaceStyle};
pub use ui_texture::encode_ui_rgba;
pub mod shading;
pub use device::{GpuRecoveryState, RenderScaleConfig, RenderTelemetry, WgpuRenderer};
pub use effects::*;
use glam::{Mat4, Vec3};
#[cfg(feature = "native")]
pub use graph::ui_sdf::measure_ui_sdf_gpu_ms;
pub use graph::ui_sdf::{compile_strata_ui_draw_list, UiGpuTimingSample};
pub use graph::{compute_shadow_cascades, ShadowCascades};
pub use strata_asset::abi::{
    GroomVertex16B, MorphDelta16B, MorphTargetScale16B, OrganicDraw64, OrganicMat256B, SkinBatch48,
    SkinInfluence12B, SkinInfluence8B, SkinJob16B,
};
pub use strata_core::PoseInstance80B;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub struct MeshHandle(pub(crate) usize);
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub struct MaterialHandle(pub(crate) usize);
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub struct TextureHandle(pub(crate) usize);

#[derive(Clone, Copy, Debug)]
pub struct CameraDesc {
    pub view: Mat4,
    pub proj: Mat4,
    pub inv_proj: Mat4,
    pub eye_pos: Vec3,
    pub near: f32,
    pub far: f32,
    pub canopy_glass: CanopyGlass,
}
impl CameraDesc {
    pub fn perspective(
        eye: Vec3,
        target: Vec3,
        fov_y: f32,
        aspect: f32,
        near: f32,
        far: f32,
    ) -> Self {
        let proj = Mat4::perspective_rh(fov_y, aspect, near, far);
        Self {
            view: Mat4::look_at_rh(eye, target, Vec3::Y),
            proj,
            inv_proj: proj.inverse(),
            eye_pos: eye,
            near,
            far,
            canopy_glass: Default::default(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanopyLighting {
    pub saturation: f32,
    pub energy: f32,
}
impl Default for CanopyLighting {
    fn default() -> Self {
        Self {
            saturation: 1.0,
            energy: 1.0,
        }
    }
}
impl From<[f32; 2]> for CanopyLighting {
    fn from(v: [f32; 2]) -> Self {
        Self {
            saturation: v[0],
            energy: v[1],
        }
    }
}
impl From<CanopyLighting> for [f32; 2] {
    fn from(c: CanopyLighting) -> Self {
        [c.saturation, c.energy]
    }
}
#[derive(Clone, Copy, Debug)]
pub struct LightingParams {
    pub direction: Vec3,
    pub sun: Vec3,
    pub shadow_extent: f32,
    pub canopy: CanopyLighting,
}
impl Default for LightingParams {
    fn default() -> Self {
        Self {
            direction: Vec3::new(-0.45, 0.75, 0.48).normalize(),
            sun: Vec3::new(3.2, 2.8, 2.4),
            shadow_extent: 32.,
            canopy: CanopyLighting::default(),
        }
    }
}
#[derive(Clone, Copy, Debug, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherMode {
    #[default]
    Clear,
    Haze,
    Rain,
    Storm,
}
#[derive(Clone, Copy, Debug, Default, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct WeatherParams {
    pub mode: WeatherMode,
    pub density: f32,
    pub rain_intensity: f32,
    pub wetness: f32,
}
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct SkyAtmosphereParams {
    pub media: Option<AtmosphereMedia>,
    pub wind: WindParams,
    pub cloud_shadow: CloudShadowParams,
    /// Intensity of optional distant aerial streaks.
    pub aerial_activity: f32,
    #[serde(skip)] // Renderer-local resource handle.
    pub panorama: Option<TextureHandle>,
    /// Optional 2D scenic backdrop vista plate rendered in the sky pass while
    /// `panorama` continues driving 32-bit HDR IBL diffuse SH and specular reflections.
    #[serde(skip)]
    pub backdrop: Option<TextureHandle>,
    /// Horizontal world-X parallax factor for a 2D scenic backdrop plate (`0.0` = locked).
    pub backdrop_parallax: f32,
    /// Linear exposure multiplier applied when grading a 2D scenic backdrop plate.
    pub backdrop_exposure: f32,
    /// Linear RGB grading tint applied to a 2D scenic backdrop plate.
    pub backdrop_tint: Vec3,
    /// Normalized vertical horizon anchor (`0..1`) for a 2D scenic backdrop plate.
    pub backdrop_horizon: f32,
    pub horizon: Vec3,
    pub zenith: Vec3,
    /// Opacity of the procedural mountain ranges (0..1).
    pub ridge_strength: f32,
    /// Lowest sampled elevation (sine of latitude) in an HDR sky panorama.
    pub panorama_horizon_crop: f32,
    pub celestial_direction: Vec3,
    pub celestial_color: Vec3,
    pub celestial_radius: f32,
    pub celestial_strength: f32,
    pub ambient_scale: f32,
    pub water_y: f32,
    pub time: f32,
    pub weather: WeatherParams,
}
impl Default for SkyAtmosphereParams {
    fn default() -> Self {
        Self {
            aerial_activity: 0.,
            media: None,
            wind: Default::default(),
            cloud_shadow: Default::default(),
            panorama: None,
            backdrop: None,
            backdrop_parallax: 0.,
            backdrop_exposure: 1.,
            backdrop_tint: Vec3::ONE,
            backdrop_horizon: 0.562,
            horizon: Vec3::new(0.21, 0.28, 0.35),
            zenith: Vec3::new(0.004, 0.009, 0.025),
            ridge_strength: 1.,
            panorama_horizon_crop: 0.22,
            celestial_direction: Vec3::new(0.18, 0.24, -0.95).normalize(),
            celestial_color: Vec3::ZERO,
            celestial_radius: 0.055,
            celestial_strength: 0.,
            ambient_scale: 1.,
            water_y: 0.,
            time: 0.,
            weather: Default::default(),
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub enum PbrMapLayout {
    /// Roughness in green, metallic in blue, separate occlusion in red.
    #[default]
    Gltf,
    /// Metallic, roughness, ambient occlusion and height in RGBA.
    BakedMrao,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SurfaceKind {
    #[default]
    Standard,
    /// Horizontal water. UV.y encodes normalized depth (1 for open water).
    /// Meshes with an entirely zero UV channel also render as open water.
    Water,
}
#[derive(Clone, Copy, Debug)]
pub struct MaterialDesc {
    pub ground_blend_height: f32,
    /// Linear top-facing cover albedo and blend amount.
    pub top_cover: [f32; 4],
    pub instance_variation: f32,
    /// Bend and flutter amplitudes for alpha-tested geometry.
    pub wind_response: [f32; 2],
    /// Flow speed, depth range in meters, bed visibility and foam strength.
    pub water_flow: [f32; 4],
    pub water_bed: [f32; 3],
    pub surface_kind: SurfaceKind,
    /// Wave frequency, slope strength, absorption scale, and specular glint strength.
    pub water_params: [f32; 4],
    pub color: [f32; 4],
    pub roughness: f32,
    pub metallic: f32,
    pub emission: Vec3,
    pub heat: f32,
    pub albedo: Option<TextureHandle>,
    pub normal: Option<TextureHandle>,
    pub metal_rough: Option<TextureHandle>,
    pub occlusion: Option<TextureHandle>,
    pub emissive: Option<TextureHandle>,
    pub map_layout: PbrMapLayout,
    pub normal_scale: f32,
    pub occlusion_strength: f32,
    pub triplanar_scale: f32,
    pub flank_atlas: Option<[f32; 4]>,
    /// 2×2 micro-detail atlas quadrant index (`0..=3`).
    pub detail_slot: u8,
    /// UV/world repeat scale for micro-detail normal & roughness layering (`0.0` defaults to `8.0`).
    pub detail_scale: f32,
    /// Micro-detail RNM normal and roughness perturbation strength (`0.0` disables).
    pub detail_strength: f32,
    /// Subsurface wrap-diffuse and backlit transmission factor (`0.0` disables; e.g. foliage/cloth).
    pub subsurface: f32,
    /// Alpha-test discard threshold (`0.0` = opaque backface-culled; `> 0.0` = double-sided alpha cutout).
    pub alpha_cutoff: f32,
    /// Opt out of directional and spotlight shadow-map passes (e.g. distant backdrop silhouettes, flat decals, or emissive panes).
    pub no_shadow: bool,
    /// Paint over primer over metal, worn at the edges `MeshBuilder::mark_edges` found.
    pub coat: Option<CoatDesc>,
    /// The ways this material's surfaces were made, up to `MAX_FINISHES`. Needs a `coat`. A vertex
    /// picks one by its place in the list, see `Vertex44B::made`.
    pub finishes: &'static [FinishDesc],
}
pub const MAX_FINISHES: usize = 32;
/// The surface a tool, a die or a mould left. One material holds several, so that one part can show
/// a rough forging, a turned face and a rubber seal in a single draw. Sizes are in metres on the
/// part itself and colors are linear.
///
/// Where the finish has no paint, the UVs are metres too: X runs along the tool marks, Y across them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FinishDesc {
    /// The bare surface under any paint.
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    /// How much of the material's paint lies over it, from bare to painted (`0..=1`).
    pub paint: f32,
    /// Paint of one color and roughness instead of the material's own maps.
    pub topcoat: Option<([f32; 3], f32)>,
    /// How much of the coat's dirt and dust it holds (`0..=1`).
    pub dirt: f32,
    /// How far its edges are rubbed back, over what the coat allows (`0..=4`). Bare metal wears back a
    /// tenth as far as paint and shows the coat's bright metal. Anything else shows its own `color`.
    pub wear: f32,
    /// Distance between tool marks and how steep they are, as a slope. Too fine to see, they still
    /// stretch every highlight across themselves.
    pub marks: [f32; 2],
    /// Size of the lumps of a cast, forged or moulded skin and how steep they are.
    pub skin: [f32; 2],
    pub stain: Stain,
}
/// A mark that fades with the distance from where UV.y is zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Stain {
    #[default]
    None,
    /// This color, gone after so many metres.
    Color([f32; 3], f32),
    /// The straw, purple and blue that heat leaves on steel, gone after so many metres.
    Temper(f32),
}
impl FinishDesc {
    /// Bare, clean and smooth.
    pub const PLAIN: Self = Self {
        color: [0.27, 0.262, 0.25],
        roughness: 0.5,
        metallic: 1.,
        paint: 0.,
        topcoat: None,
        dirt: 0.,
        wear: 0.,
        marks: [0.; 2],
        skin: [0.; 2],
        stain: Stain::None,
    };

    pub(crate) fn validate(&self) -> Result<(), String> {
        let unit = |v: f32| (0. ..=1.).contains(&v);
        let stain = match self.stain {
            Stain::None => [0.; 4],
            Stain::Color([r, g, b], reach) => [r, g, b, reach],
            Stain::Temper(reach) => [0., 0., 0., reach],
        };
        let (paint, sheen) = self.topcoat.unwrap_or(([0.; 3], 1.));
        if sheen <= 0. {
            return Err("a topcoat needs some roughness".into());
        }
        if !self
            .color
            .into_iter()
            .chain(stain[..3].iter().copied())
            .chain(paint)
            .chain([sheen])
            .all(unit)
            || ![self.roughness, self.metallic, self.paint, self.dirt]
                .into_iter()
                .all(unit)
            || !(0. ..=4.).contains(&self.wear)
        {
            return Err("finish colors and amounts must be in [0, 1], and wear in [0, 4]".into());
        }
        let sizes = [
            self.marks[0],
            self.marks[1],
            self.skin[0],
            self.skin[1],
            stain[3],
        ];
        if !sizes.into_iter().all(|v| v.is_finite() && v >= 0.)
            || (self.marks[1] > 0. && self.marks[0] <= 0.)
            || (self.skin[1] > 0. && self.skin[0] <= 0.)
        {
            return Err("finish sizes must be positive metres".into());
        }
        Ok(())
    }
}
/// Layers of a painted metal surface. Every size is in metres on the part itself, so a small part
/// and a large one show the same grain. Colors are linear.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoatDesc {
    pub primer: [f32; 3],
    pub metal: [f32; 3],
    pub metal_roughness: f32,
    /// How far the paint is worn back from an edge where it is worn the most.
    pub edge_m: f32,
    /// Size of one tile of the micro-detail map.
    pub detail_m: f32,
    /// Chips on open panels, from none to many (`0..=1`).
    pub chips: f32,
    /// Runoff streaks and dirt behind the edges (`0..=1`).
    pub grime: f32,
    pub dust: [f32; 3],
    /// Dust on what faces up (`0..=1`).
    pub dust_amount: f32,
}
impl CoatDesc {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let unit = |v: f32| (0. ..=1.).contains(&v);
        let colors = [self.primer, self.metal, self.dust];
        if !colors.as_flattened().iter().all(|&v| unit(v))
            || ![self.chips, self.grime, self.dust_amount, self.metal_roughness].into_iter().all(unit)
        {
            return Err("coat colors and amounts must be in [0, 1]".into());
        }
        if !(self.edge_m.is_finite() && self.edge_m >= 0. && self.detail_m.is_finite() && self.detail_m > 0.) {
            return Err("coat sizes must be positive metres".into());
        }
        Ok(())
    }
}
impl Default for MaterialDesc {
    fn default() -> Self {
        Self {
            surface_kind: SurfaceKind::Standard,
            ground_blend_height: Default::default(),
            top_cover: Default::default(),
            instance_variation: Default::default(),
            wind_response: Default::default(),
            water_flow: Default::default(),
            water_bed: Default::default(),
            water_params: [1.0, 0.45, 0.14, 0.25],
            color: [0.5, 0.5, 0.5, 1.],
            roughness: 0.42,
            metallic: 0.05,
            emission: Vec3::ZERO,
            heat: 0.1,
            albedo: None,
            normal: None,
            metal_rough: None,
            occlusion: None,
            emissive: None,
            map_layout: Default::default(),
            normal_scale: 1.,
            occlusion_strength: 1.,
            triplanar_scale: 0.,
            flank_atlas: None,
            detail_slot: 0,
            detail_scale: 0.,
            detail_strength: 0.,
            subsurface: 0.,
            alpha_cutoff: 0.,
            no_shadow: false,
            coat: None,
            finishes: &[],
        }
    }
}
/// Authored substrate revealed by pose damage/wear through a response texture's linear alpha.
/// Registered with [`WgpuRenderer::register_material_with_response`]; all colors are linear.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceResponseDesc {
    pub substrate_rgb: [f32; 3],
    pub substrate_roughness: f32,
    pub substrate_metallic: f32,
    pub damage_scale: f32,
    pub wear_scale: f32,
    pub thermal_gain: f32,
    pub flash_rgb: [f32; 3],
}
impl SurfaceResponseDesc {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let unit = |v: f32| v.is_finite() && (0. ..=1.).contains(&v);
        let half = |v: f32| v.is_finite() && (0. ..=65504.).contains(&v);
        if !self.substrate_rgb.iter().all(|&v| unit(v))
            || !unit(self.substrate_metallic)
            || !unit(self.damage_scale)
            || !unit(self.wear_scale)
        {
            return Err(
                "surface response reflectance, metallic and scales must be in [0, 1]".into(),
            );
        }
        if !(self.substrate_roughness.is_finite()
            && (0.045..=1.).contains(&self.substrate_roughness))
        {
            return Err("surface response roughness must be in [0.045, 1]".into());
        }
        if !half(self.thermal_gain) || !self.flash_rgb.iter().all(|&v| half(v)) {
            return Err("surface response thermal gain and flash must be in [0, 65504]".into());
        }
        Ok(())
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PointLight3D {
    pub position_radius: [f32; 4],
    pub color_intensity: [f32; 4],
    /// Direction and outer cosine. A zero direction selects an omnidirectional light.
    pub direction_cos: [f32; 4],
}
pub const MAX_BONE_SCARS: usize = 48;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BoneScar3D {
    pub owner: u32,
    pub part: u32,
    pub heat: f32,
    pub age: f32,
    pub local_position_radius: [f32; 4],
    /// Unit outward normal. W is 0 for a surface mark, 1 for a dent,
    /// 2 for a puncture or -(1 + angle in radians) for a directional gouge.
    pub local_normal: [f32; 4],
}
/// A row-major rectangle of rebuilt vertices, including normals at its rim.
pub struct TerrainPatch<'a> {
    pub revision: u64,
    pub grid_width: usize,
    pub origin: [usize; 2],
    pub width: usize,
    pub vertices: &'a [geometry::Vertex44B],
}
/// Texture maps for a single PBR terrain layer (Albedo, Normal, ARM, Height/Displacement).
#[derive(Clone, Copy, Debug, Default)]
pub struct TerrainLayerMaps {
    pub albedo: Option<TextureHandle>,
    pub normal: Option<TextureHandle>,
    /// Packed Ambient Occlusion (R), Roughness (G), Metallic (B).
    pub arm: Option<TextureHandle>,
    /// Linear Height / Displacement map in R (`0.0` = deepest cavity, `1.0` = highest crest).
    pub height: Option<TextureHandle>,
    /// World-space UV repeat frequency in cycles per meter (`<= 0.0` defaults to `0.25`).
    pub uv_scale: f32,
}

/// Configuration for 3-layer height-map terrain blending (`height_lerp`),
/// Parallax Occlusion Mapping (POM), and wet puddle cavity pooling.
#[derive(Clone, Copy, Debug)]
pub struct TerrainLayersDesc {
    /// Three full PBR terrain layers (e.g. Layer 0: Road/Asphalt, Layer 1: Mud/Soil, Layer 2: Rubble/Gravel).
    pub layers: [TerrainLayerMaps; 3],
    /// Parallax Occlusion Mapping depth amplitude (`0.0` disables POM; typical `0.04..0.09`).
    pub pom_strength: f32,
    /// Height-cavity threshold for standing water puddles (`0.0..=1.0`, modulated by wetness).
    pub puddle_level: f32,
    /// Height-blend seam depth (smaller values produce crisper cavity transitions; default `0.14`).
    pub blend_depth: f32,
    /// Optional world-space splat weight mask texture (`R = layer0, G = layer1, B = layer2`).
    pub splat_mask: Option<TextureHandle>,
    /// Optional world XZ bounds `[origin_x, origin_z, inv_size_x, inv_size_z]` for `splat_mask`.
    /// When `inv_size_x <= 0.0` or `inv_size_z <= 0.0`, mesh UVs are used directly.
    pub splat_bounds: [f32; 4],
}

impl Default for TerrainLayersDesc {
    fn default() -> Self {
        Self {
            layers: [TerrainLayerMaps::default(); 3],
            pom_strength: 0.055,
            puddle_level: 0.38,
            blend_depth: 0.14,
            splat_mask: None,
            splat_bounds: [0.0; 4],
        }
    }
}

/// Optional low-frequency variation for a layered terrain surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainMacroParams {
    pub macro_uv_ratio: f32,
    pub macro_distance: [f32; 2],
    pub macro_tints: [[f32; 3]; 2],
    pub macro_variation: f32,
    pub weight_breakup: f32,
}

impl Default for TerrainMacroParams {
    fn default() -> Self {
        Self {
            macro_uv_ratio: 0.,
            macro_distance: [18., 70.],
            macro_tints: [[1.; 3]; 2],
            macro_variation: 0.,
            weight_breakup: 0.,
        }
    }
}

pub struct TerrainRenderData<'a> {
    pub dirty: Option<TerrainPatch<'a>>,
    pub mesh: MeshHandle,
    pub wetness: f32,
}

/// 6-point directional lightmap (`RLT` + `BBF`) and blackbody emission (`Fire`) flipbook textures
/// for explosions and rolling smoke plumes.
#[derive(Clone, Copy, Debug)]
pub struct PyroFlipbookSet {
    pub explo_rlt: TextureHandle,
    pub explo_bbf: TextureHandle,
    pub explo_fire: TextureHandle,
    pub smoke_rlt: TextureHandle,
    pub smoke_bbf: TextureHandle,
    pub grid_cols: u32,
    pub grid_rows: u32,
}

/// A linear RGBA16F map of ground elevation (meters), sky visibility and surface cover in RGB.
/// Origin and size describe the texture's world-space XZ rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundFieldDesc {
    pub texture: TextureHandle,
    pub origin: [f32; 2],
    pub size: [f32; 2],
    pub mean_albedo: [f32; 3],
    pub occluder_height: f32,
    pub occluder_scatter: [f32; 3],
    /// Ground elevation under the camera in world meters.
    pub eye_ground_height: f32,
}

pub type MeshRange = (MeshHandle, u32, u32);
pub struct FramePacket<'a> {
    pub ground_field: Option<GroundFieldDesc>,
    /// Phase-one clip-space triangle list and its optional transform.
    pub vertices: &'a [[f32; 3]],
    pub camera: Mat4,
    pub clear: [f64; 4],
    pub camera_desc: Option<CameraDesc>,
    pub poses: &'a [PoseInstance80B],
    pub mesh_ranges: &'a [MeshRange],
    pub lights: &'a [PointLight3D],
    pub scars: &'a [BoneScar3D],
    pub terrain: Option<&'a TerrainRenderData<'a>>,
    pub ground_marks: &'a [imprint::GroundMark],
    pub lighting: LightingParams,
    pub sky: SkyAtmosphereParams,
    pub shields: &'a [ShieldDomeDesc],
    pub spotlights: &'a [SpotlightDesc],
    pub fx_beams: &'a [BeamFx3D],
    pub fx_billboards: &'a [BillboardFx3D],
    /// Live particle layers. The renderer owns the particles and moves them by `sky.time`.
    pub particles: &'a [vfx::ParticleEmitter3D],
    /// Soft clouds with depth. The nearest 64 are drawn.
    pub fog_volumes: &'a [vfx::FogVolume3D],
    pub optics: OpticsParams,
    pub cockpit: Option<CockpitPassDesc<'a>>,
    pub ui_lines: &'a [UiLine2D],
    pub ui_overlays: &'a [UiOverlayQuad],
    /// Optional per-frame override for 3-layer terrain Parallax Occlusion Mapping depth.
    pub terrain_pom_strength: Option<f32>,
    /// Optional per-frame override for 3-layer terrain wet puddle cavity pooling threshold.
    pub terrain_puddle_level: Option<f32>,
    /// Diagnostic PBR albedo luminance calibration view (flags out-of-range dark/bright surfaces).
    pub debug_albedo: bool,
    /// Oriented world-space projected decals rendered onto opaque geometry after depth freeze.
    pub decals: &'a [ClusterDecal64B],
    /// Packet-owned ordered UI stream, resolved by every submission entry point.
    pub ui: Option<&'a UiDisplayList>,
    /// Linear RGB substituted for the post-optics exterior in a transmission diagnostic frame.
    pub diagnostic_exterior: Option<[f32; 3]>,
}
impl Default for FramePacket<'_> {
    fn default() -> Self {
        Self::triangles(&[], [0., 0., 0., 1.])
    }
}
impl<'a> FramePacket<'a> {
    pub fn triangles(vertices: &'a [[f32; 3]], clear: [f64; 4]) -> Self {
        Self {
            vertices,
            clear,
            camera: Mat4::IDENTITY,
            camera_desc: None,
            ground_field: None,
            poses: &[],
            mesh_ranges: &[],
            lights: &[],
            scars: &[],
            terrain: None,
            ground_marks: &[],
            lighting: Default::default(),
            sky: Default::default(),
            shields: &[],
            spotlights: &[],
            fx_beams: &[],
            fx_billboards: &[],
            particles: &[],
            fog_volumes: &[],
            optics: Default::default(),
            cockpit: None,
            ui_lines: &[],
            ui_overlays: &[],
            terrain_pom_strength: None,
            terrain_puddle_level: None,
            debug_albedo: false,
            decals: &[],
            ui: None,
            diagnostic_exterior: None,
        }
    }
    pub fn scene(camera: CameraDesc) -> Self {
        Self {
            camera_desc: Some(camera),
            ..Self::triangles(&[], [0., 0., 0., 1.])
        }
    }
}
pub trait RendererBackend {
    fn render(&self, frame: &FramePacket<'_>, width: u32, height: u32) -> Result<Vec<u8>, String>;
}
