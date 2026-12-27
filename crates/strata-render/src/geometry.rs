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
    /// Cavity visibility, emissive accent mask, and nearness to up to two sharp edges of the
    /// triangle (see `MeshBuilder::mark_edges`). Foliage keeps its flutter in the last two, and a
    /// material with finishes reads the second as a place in its list (see `made`).
    pub surface: [u8; 4],
}
const _: () = assert!(size_of::<Vertex44B>() == 44);
/// Edges that turn less than this (as a cosine, about 34 degrees) are folds that keep their paint.
pub const WORN_FOLD: f32 = 0.83;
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
    /// Which of its material's finishes this vertex has. All three corners of a triangle must agree.
    pub fn made(mut self, finish: u8) -> Self {
        self.surface[1] = finish;
        self
    }
    /// Points the tangent along `t`. `sign` says which side the bitangent lies on.
    pub fn set_tangent(&mut self, t: Vec3, sign: f32) {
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
    /// Tells a coated material where the sharp outer edges are, so paint wears off there.
    ///
    /// Each triangle has room for two edges. A corner on the edge holds 255 and the corner across
    /// from it 0, and the shader turns the slope between them back into metres. Only corners that
    /// `worn` accepts take part, and corners marked by hand are left alone. Call this while the
    /// mesh is still in its true proportions.
    pub fn mark_edges(&mut self, worn: impl Fn(&Vertex44B) -> bool) {
        let key = |v: &Vertex44B| v.position.map(|x| (x * 2000.).round() as i32);
        let corner = |v: &Vertex44B| Vec3::from(v.normal).normalize_or_zero();
        // Every side of every triangle, by its two ends. One side is walked each way.
        let mut sides = std::collections::HashMap::new();
        for (t, tri) in self.indices.chunks_exact(3).enumerate() {
            for k in 0..3 {
                let [a, b] = [tri[k], tri[(k + 1) % 3]].map(|i| key(&self.vertices[i as usize]));
                sides.entry((a, b)).or_insert((t, k));
            }
        }
        let mut vertices = Vec::with_capacity(self.indices.len());
        for tri in self.indices.chunks_exact(3) {
            let mut v = [tri[0], tri[1], tri[2]].map(|i| self.vertices[i as usize]);
            if v.iter().all(|v| v.surface[2..] == [0, 0] && worn(v)) {
                let mut sharp: Vec<(f32, usize)> = (0..3)
                    .filter_map(|k| {
                        let (a, b) = (v[k], v[(k + 1) % 3]);
                        let &(other, j) = sides.get(&(key(&b), key(&a)))?;
                        let next: [_; 3] =
                            std::array::from_fn(|i| self.vertices[self.indices[other * 3 + (j + i) % 3] as usize]);
                        let turned = corner(&a).dot(corner(&next[1])).min(corner(&b).dot(corner(&next[0])));
                        let past = Vec3::from(next[2].position) - Vec3::from(a.position);
                        let along = Vec3::from(b.position) - Vec3::from(a.position);
                        (turned < WORN_FOLD && past.dot(corner(&a)) < 0.).then(|| (along.length(), k))
                    })
                    .collect();
                sharp.sort_by(|a, b| b.0.total_cmp(&a.0));
                for (channel, &(_, k)) in sharp.iter().take(2).enumerate() {
                    v[k].surface[2 + channel] = 255;
                    v[(k + 1) % 3].surface[2 + channel] = 255;
                }
            }
            vertices.extend(v);
        }
        self.vertices.clear();
        let mut seen = std::collections::HashMap::new();
        for (index, v) in self.indices.iter_mut().zip(vertices) {
            *index = *seen.entry(bytemuck::bytes_of(&v).to_vec()).or_insert_with(|| {
                self.vertices.push(v);
                self.vertices.len() as u32 - 1
            });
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

#[cfg(test)]
mod edge_tests {
    use super::*;
    use glam::vec3;

    /// Two triangles from `at` along `u` and `v`, facing `u` x `v`.
    fn panel(m: &mut MeshBuilder, at: Vec3, u: Vec3, v: Vec3) {
        let from = m.vertices.len() as u32;
        let n = u.cross(v).normalize();
        m.vertices.extend([at, at + u, at + u + v, at + v].map(|p| Vertex44B::new(p, n, Vec2::ZERO)));
        m.indices.extend([0, 1, 2, 0, 2, 3].map(|i| from + i));
    }

    fn marked(m: &MeshBuilder) -> usize {
        m.indices
            .chunks_exact(3)
            .map(|t| (2..4).filter(|&c| t.iter().filter(|&&i| m.vertices[i as usize].surface[c] == 255).count() == 2).count())
            .sum()
    }

    #[test]
    fn only_outer_corners_wear() {
        // A roof ridge wears on both sides, a gutter and a flat seam do not.
        for (drop, sides) in [(-1., 2), (1., 0), (0., 0)] {
            let mut m = MeshBuilder::default();
            panel(&mut m, Vec3::ZERO, Vec3::Z, vec3(1., drop, 0.));
            panel(&mut m, vec3(-1., drop, 0.), Vec3::Z, vec3(1., -drop, 0.));
            let area = m.indices.len();
            m.mark_edges(|_| true);
            assert_eq!(marked(&m), sides, "drop {drop}");
            assert_eq!(m.indices.len(), area);
            m.validate().unwrap();
        }
    }

    #[test]
    fn a_part_that_does_not_wear_keeps_its_edges_unmarked() {
        let mut m = MeshBuilder::default();
        panel(&mut m, Vec3::ZERO, Vec3::Z, vec3(1., -1., 0.));
        panel(&mut m, vec3(-1., -1., 0.), Vec3::Z, vec3(1., 1., 0.));
        m.mark_edges(|_| false);
        assert_eq!(marked(&m), 0);
    }
}
