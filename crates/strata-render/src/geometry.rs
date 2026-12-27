//! Indexed mesh data shared by procedural and imported assets.
#[cfg(feature = "image-codecs")]
mod bake;
#[cfg(feature = "gltf-import")]
mod glb;
mod primitives;
mod refine;
pub(crate) use refine::refine;
#[cfg(feature = "image-codecs")]
pub use bake::*;
use glam::{Vec2, Vec3};
#[cfg(feature = "gltf-import")]
pub use glb::*;
pub use primitives::*;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex44B {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [i16; 4],
    pub uv: [f32; 2],
    /// Cavity visibility, emissive accent mask, reserved, reserved.
    pub surface: [u8; 4],
}
const _: () = assert!(size_of::<Vertex44B>() == 44);
impl Vertex44B {
    pub fn new(p: Vec3, n: Vec3, uv: Vec2) -> Self {
        Self {
            position: p.into(),
            normal: n.into(),
            uv: uv.into(),
            surface: [255, 0, 0, 0],
            tangent: [32767, 0, 0, 32767],
        }
    }
    fn set_tangent(&mut self, t: Vec3, sign: f32) {
        self.tangent = t
            .extend(sign)
            .to_array()
            .map(|v| (v.clamp(-1., 1.) * 32767.).round() as i16);
    }
}
#[derive(Clone, Default, Debug)]
pub struct MeshBuilder {
    pub vertices: Vec<Vertex44B>,
    pub indices: Vec<u32>,
}
impl MeshBuilder {
    pub fn validate(&self) -> Result<(), String> {
        if self.indices.is_empty()
            || self.indices.len() % 3 != 0
            || self.indices.len() > u32::MAX as usize
            || self
                .indices
                .iter()
                .any(|&i| i as usize >= self.vertices.len())
        {
            return Err("invalid triangle indices".into());
        }
        if self.vertices.iter().any(|v| {
            v.position
                .iter()
                .chain(&v.normal)
                .chain(&v.uv)
                .any(|s| !s.is_finite())
        }) {
            return Err("non-finite vertex".into());
        }
        Ok(())
    }
    pub fn compute_face_weighted_normals(&mut self) {
        let mut normals = vec![Vec3::ZERO; self.vertices.len()];
        for face in self.indices.chunks_exact(3) {
            let [a, b, c] =
                [face[0], face[1], face[2]].map(|i| Vec3::from(self.vertices[i as usize].position));
            let area = (b - a).cross(c - a);
            for &i in face {
                normals[i as usize] += area;
            }
        }
        for (v, n) in self.vertices.iter_mut().zip(normals) {
            v.normal = n.normalize_or(Vec3::Y).into();
        }
    }
    /// Positive displacement of adjacent samples along the normal identifies concavities.
    pub fn compute_cavity_ao(&mut self) {
        let mut cavity = vec![(0f32, 0u32); self.vertices.len()];
        for triangle in self.indices.chunks_exact(3) {
            for j in 0..3 {
                let i = triangle[j] as usize;
                let p = Vec3::from(self.vertices[i].position);
                let n = Vec3::from(self.vertices[i].normal);
                for step in [1, 2] {
                    let q = Vec3::from(self.vertices[triangle[(j + step) % 3] as usize].position);
                    cavity[i].0 += (q - p).normalize_or_zero().dot(n).max(0.);
                    cavity[i].1 += 1;
                }
            }
        }
        for (v, (sum, count)) in self.vertices.iter_mut().zip(cavity) {
            v.surface[0] = ((1. - (sum / count.max(1) as f32).min(0.7)) * 255.).round() as u8;
        }
    }
    pub fn compute_tangents(&mut self) {
        let mut sums = vec![(Vec3::ZERO, Vec3::ZERO); self.vertices.len()];
        for f in self.indices.chunks_exact(3) {
            let [a, b, c] = [f[0], f[1], f[2]].map(|i| self.vertices[i as usize]);
            let (p, q) = (
                Vec3::from(b.position) - Vec3::from(a.position),
                Vec3::from(c.position) - Vec3::from(a.position),
            );
            let (u, v) = (
                Vec2::from(b.uv) - Vec2::from(a.uv),
                Vec2::from(c.uv) - Vec2::from(a.uv),
            );
            let det = u.perp_dot(v);
            if det.abs() < 1e-10 {
                continue;
            }
            for &i in f {
                let s = &mut sums[i as usize];
                s.0 += (p * v.y - q * u.y) / det;
                s.1 += (q * u.x - p * v.x) / det;
            }
        }
        for (v, (t, b)) in self.vertices.iter_mut().zip(sums) {
            let n = Vec3::from(v.normal).normalize_or(Vec3::Y);
            let t = (t - n * t.dot(n)).normalize_or(n.any_orthonormal_vector());
            v.set_tangent(t, if n.cross(t).dot(b) < 0. { -1. } else { 1. });
        }
    }
}

#[cfg(feature = "gltf-import")]
pub fn positions(bytes: &[u8]) -> Result<Vec<[f32; 3]>, String> {
    let scene = load_glb_bytes(bytes)?;
    Ok(scene
        .primitives
        .iter()
        .flat_map(|p| {
            p.mesh
                .indices
                .iter()
                .map(|&i| p.mesh.vertices[i as usize].position)
        })
        .collect())
}
#[cfg(feature = "image-codecs")]
pub fn save_rgba(
    path: &std::path::Path,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> Result<(), String> {
    image::save_buffer(path, pixels, width, height, image::ColorType::Rgba8)
        .map_err(|e| e.to_string())
}
