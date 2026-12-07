pub mod device;
pub mod effects;
pub mod geometry;
pub mod shading;
pub use device::WgpuRenderer;

pub struct FramePacket<'a> {
    /// Triangle-list positions in mesh space.
    pub vertices: &'a [[f32; 3]],
    pub camera: glam::Mat4,
    pub poses: &'a [strata_core::PoseInstance80B],
    pub clear: [f64; 4],
}
pub trait RendererBackend {
    fn render(&self, frame: &FramePacket<'_>, width: u32, height: u32) -> Result<Vec<u8>, String>;
}
impl<'a> FramePacket<'a> {
    pub fn triangles(vertices: &'a [[f32; 3]], clear: [f64; 4]) -> Self {
        Self {
            vertices,
            clear,
            camera: glam::Mat4::IDENTITY,
            poses: &[],
        }
    }
}
