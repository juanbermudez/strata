//! Longest-edge bisection near local marks. Untouched neighbours share split edges.
use super::{MeshBuilder, Vec3, Vertex44B};
use std::collections::HashMap;

fn midpoint(a: Vertex44B, b: Vertex44B) -> Vertex44B {
    Vertex44B {
        position: std::array::from_fn(|i| (a.position[i] + b.position[i]) * 0.5),
        normal: std::array::from_fn(|i| (a.normal[i] + b.normal[i]) * 0.5),
        tangent: std::array::from_fn(|i| {
            ((i32::from(a.tangent[i]) + i32::from(b.tangent[i])) / 2) as i16
        }),
        uv: std::array::from_fn(|i| (a.uv[i] + b.uv[i]) * 0.5),
        surface: std::array::from_fn(|i| {
            ((u16::from(a.surface[i]) + u16::from(b.surface[i])) / 2) as u8
        }),
    }
}

struct Field<'a> {
    mesh: MeshBuilder,
    splits: HashMap<[u32; 2], u32>,
    bounds: &'a [(Vec3, Vec3)],
    axes: Vec3,
    budget: usize,
    masks: Vec<u32>,
    spacing_sq: f32,
}

impl Field<'_> {
    fn refine(&mut self, triangle: [u32; 3], mut candidates: u32, level: u8) {
        let p = triangle.map(|i| Vec3::from(self.mesh.vertices[i as usize].position) * self.axes);
        let lo = p[0].min(p[1]).min(p[2]);
        let hi = p[0].max(p[1]).max(p[2]);
        let mut mask = 0;
        while candidates != 0 {
            let bit = candidates.trailing_zeros();
            let (min, max) = self.bounds[bit as usize];
            if hi.cmpge(min).all() && lo.cmple(max).all() {
                mask |= 1 << bit;
            }
            candidates &= candidates - 1;
        }
        if mask != 0 && level < 30 && self.splits.len() < self.budget {
            let edges = [p[0] - p[1], p[1] - p[2], p[2] - p[0]].map(Vec3::length_squared);
            let mut k = usize::from(edges[1] > edges[0]);
            if edges[2] > edges[k] {
                k = 2;
            }
            if edges[k] > self.spacing_sq {
                let [a, b, c] = [triangle[k], triangle[(k + 1) % 3], triangle[(k + 2) % 3]];
                let m = *self.splits.entry([a.min(b), a.max(b)]).or_insert_with(|| {
                    let i = self.mesh.vertices.len() as u32;
                    self.mesh.vertices.push(midpoint(
                        self.mesh.vertices[a as usize],
                        self.mesh.vertices[b as usize],
                    ));
                    self.masks.push(0);
                    i
                });
                self.refine([a, m, c], mask, level + 1);
                self.refine([m, b, c], mask, level + 1);
                return;
            }
        }
        self.mesh.indices.extend(triangle);
        if mask != 0 {
            for i in triangle {
                self.masks[i as usize] |= mask;
            }
        }
    }

    // Complete shared edge splits even on the coarse side of the field boundary.
    fn stitch(&mut self, mut tri: [u32; 3]) {
        for _ in 0..3 {
            let [a, b, c] = tri;
            if let Some(&m) = self.splits.get(&[a.min(b), a.max(b)]) {
                self.stitch([a, m, c]);
                self.stitch([m, b, c]);
                return;
            }
            tri.rotate_left(1);
        }
        self.mesh.indices.extend(tri);
    }
}

/// One bit per marking volume in each vertex's evaluation mask.
pub(crate) fn refine(
    base: &MeshBuilder,
    bounds: &[(Vec3, Vec3)],
    axes: Vec3,
    spacing_sq: f32,
    budget: usize,
) -> (MeshBuilder, Vec<u32>) {
    debug_assert!((1..=32).contains(&bounds.len()));
    let mut field = Field {
        mesh: MeshBuilder {
            vertices: base.vertices.clone(),
            indices: Vec::with_capacity(base.indices.len()),
        },
        splits: HashMap::new(),
        masks: vec![0; base.vertices.len()],
        spacing_sq,
        axes,
        bounds,
        budget,
    };
    let all = u32::MAX >> (32 - bounds.len());
    for t in base.indices.chunks_exact(3) {
        field.refine([t[0], t[1], t[2]], all, 0);
    }
    let triangles = std::mem::take(&mut field.mesh.indices);
    field.mesh.indices.reserve(triangles.len());
    for t in triangles.chunks_exact(3) {
        field.stitch([t[0], t[1], t[2]]);
    }
    (field.mesh, field.masks)
}
