pub mod device;
pub mod effects;
pub mod env_preset;
pub mod geometry;
mod graph;
mod ibl;
pub mod ui_style;
mod ui_texture;
pub mod vfx;
pub use ui_style::{UiSurfaceParams, UiSurfaceStyle};
pub use ui_texture::encode_ui_rgba;
pub mod shading;
pub use device::{GpuRecoveryState, RenderTelemetry, WgpuRenderer};
pub use effects::*;
use glam::{Mat4, Vec3};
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
#[derive(Clone, Copy, Debug)]
pub struct LightingParams {
    pub direction: Vec3,
    pub sun: Vec3,
    pub shadow_extent: f32,
}
impl Default for LightingParams {
    fn default() -> Self {
        Self {
            direction: Vec3::new(-0.45, 0.75, 0.48).normalize(),
            sun: Vec3::new(3.2, 2.8, 2.4),
            shadow_extent: 32.,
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
#[derive(Clone, Copy, Debug, Default)]
pub struct WeatherParams {
    pub mode: WeatherMode,
    pub density: f32,
    pub rain_intensity: f32,
    pub wetness: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct SkyAtmosphereParams {
    /// Intensity of optional distant aerial streaks.
    pub aerial_activity: f32,
    pub panorama: Option<TextureHandle>,
    pub horizon: Vec3,
    pub zenith: Vec3,
    pub water_y: f32,
    pub time: f32,
    pub weather: WeatherParams,
}
impl Default for SkyAtmosphereParams {
    fn default() -> Self {
        Self {
            aerial_activity: 0.,
            panorama: None,
            horizon: Vec3::new(0.21, 0.28, 0.35),
            zenith: Vec3::new(0.004, 0.009, 0.025),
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
#[derive(Clone, Copy, Debug)]
pub struct MaterialDesc {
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
}
impl Default for MaterialDesc {
    fn default() -> Self {
        Self {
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
        }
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
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BoneScar3D {
    pub owner: u32,
    pub part: u32,
    pub heat: f32,
    pub age: f32,
    pub local_position_radius: [f32; 4],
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
pub struct TerrainRenderData<'a> {
    pub dirty: Option<TerrainPatch<'a>>,
    pub mesh: MeshHandle,
    pub wetness: f32,
}
pub type MeshRange = (MeshHandle, u32, u32);
pub struct FramePacket<'a> {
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
    pub lighting: LightingParams,
    pub sky: SkyAtmosphereParams,
    pub shields: &'a [ShieldDomeDesc],
    pub spotlights: &'a [SpotlightDesc],
    pub fx_beams: &'a [BeamFx3D],
    pub fx_billboards: &'a [BillboardFx3D],
    pub optics: OpticsParams,
    pub cockpit: Option<CockpitPassDesc<'a>>,
    pub ui_overlays: &'a [UiOverlayQuad],
}
impl<'a> FramePacket<'a> {
    pub fn triangles(vertices: &'a [[f32; 3]], clear: [f64; 4]) -> Self {
        Self {
            vertices,
            clear,
            camera: Mat4::IDENTITY,
            camera_desc: None,
            poses: &[],
            mesh_ranges: &[],
            lights: &[],
            scars: &[],
            terrain: None,
            lighting: Default::default(),
            sky: Default::default(),
            shields: &[],
            spotlights: &[],
            fx_beams: &[],
            fx_billboards: &[],
            optics: Default::default(),
            cockpit: None,
            ui_overlays: &[],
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
