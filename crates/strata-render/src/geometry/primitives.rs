use super::*;
use std::f32::consts::{PI, TAU};

impl MeshBuilder {
    /// Rounded cube projected onto a smaller box. The central face stays planar.
    pub fn add_beveled_box(&mut self, half: Vec3, bevel: f32) {
        let r = bevel.clamp(0., half.min_element() * 0.99);
        let inner = half - Vec3::splat(r);
        for (n, u, v) in [
            (Vec3::X, -Vec3::Z, Vec3::Y),
            (-Vec3::X, Vec3::Z, Vec3::Y),
            (Vec3::Y, Vec3::X, -Vec3::Z),
            (-Vec3::Y, Vec3::X, Vec3::Z),
            (Vec3::Z, Vec3::X, Vec3::Y),
            (-Vec3::Z, -Vec3::X, Vec3::Y),
        ] {
            let base = self.vertices.len() as u32;
            let coords = |axis: Vec3| {
                let h = half.dot(axis.abs());
                [-h, -h + r * 0.45, -h + r, h - r, h - r * 0.45, h]
            };
            for (y, b) in coords(v).into_iter().enumerate() {
                for (x, a) in coords(u).into_iter().enumerate() {
                    let cube = half * n + a * u + b * v;
                    let q = cube.clamp(-inner, inner);
                    let normal = (cube - q).normalize_or(n);
                    self.vertices.push(Vertex44B::new(
                        q + normal * r,
                        normal,
                        Vec2::new(a / half.dot(u.abs()), b / half.dot(v.abs())) * 0.5 + 0.5,
                    ));
                    if x > 0 && y > 0 {
                        let i = base + (y * 6 + x) as u32;
                        self.indices.extend([i - 7, i - 6, i, i - 7, i, i - 1]);
                    }
                }
            }
        }
        self.compute_cavity_ao();
        self.compute_tangents();
    }
    fn lathe(&mut self, r: f32, top: f32, height: f32, sides: u32, faceted: bool) {
        let sides = sides.clamp(3, 1024);
        let h = height * 0.5;
        for i in 0..sides {
            let radial = |a: f32| Vec3::new(a.cos(), 0., -a.sin());
            let a = TAU * i as f32 / sides as f32;
            let b = a + TAU / sides as f32;
            let base = self.vertices.len() as u32;
            for (angle, y, radius, s, t) in [
                (a, -h, r, 0., 0.),
                (b, -h, r, 1., 0.),
                (b, h, top, 1., 1.),
                (a, h, top, 0., 1.),
            ] {
                let n = (radial(if faceted { (a + b) * 0.5 } else { angle }) * height
                    + Vec3::Y * (r - top))
                    .normalize_or(Vec3::Y);
                self.vertices.push(Vertex44B::new(
                    radial(angle) * radius + Vec3::Y * y,
                    n,
                    Vec2::new((i as f32 + s) / sides as f32, t),
                ));
            }
            self.indices.extend([base, base + 1, base + 2]);
            if top > 0. {
                self.indices.extend([base, base + 2, base + 3]);
            }
            for (radius, y, sign) in [(r, -h, -1.), (top, h, 1.)] {
                if radius <= 0. {
                    continue;
                }
                let j = self.vertices.len() as u32;
                for p in [Vec3::ZERO, radial(a), radial(b)] {
                    self.vertices.push(Vertex44B::new(
                        p * radius + Vec3::Y * y,
                        Vec3::Y * sign,
                        Vec2::new(p.x, p.z) * 0.5 + 0.5,
                    ));
                }
                self.indices.extend(if sign > 0. {
                    [j, j + 1, j + 2]
                } else {
                    [j, j + 2, j + 1]
                });
            }
        }
        self.compute_cavity_ao();
        self.compute_tangents();
    }
    pub fn add_cylinder(&mut self, r: f32, height: f32, sides: u32) {
        self.lathe(r, r, height, sides, false)
    }
    pub fn add_cone(&mut self, r: f32, height: f32, sides: u32) {
        self.lathe(r, 0., height, sides, false)
    }
    pub fn add_prism(&mut self, r: f32, height: f32, sides: u32) {
        self.lathe(r, r, height, sides, true)
    }
    pub fn add_icosphere(&mut self, r: f32, detail: u32) {
        let g = (1. + 5f32.sqrt()) * 0.5;
        let mut points = vec![
            [-1., g, 0.],
            [1., g, 0.],
            [-1., -g, 0.],
            [1., -g, 0.],
            [0., -1., g],
            [0., 1., g],
            [0., -1., -g],
            [0., 1., -g],
            [g, 0., -1.],
            [g, 0., 1.],
            [-g, 0., -1.],
            [-g, 0., 1.],
        ]
        .into_iter()
        .map(|p| Vec3::from(p).normalize())
        .collect::<Vec<_>>();
        let mut faces = vec![
            [0, 11, 5],
            [0, 5, 1],
            [0, 1, 7],
            [0, 7, 10],
            [0, 10, 11],
            [1, 5, 9],
            [5, 11, 4],
            [11, 10, 2],
            [10, 7, 6],
            [7, 1, 8],
            [3, 9, 4],
            [3, 4, 2],
            [3, 2, 6],
            [3, 6, 8],
            [3, 8, 9],
            [4, 9, 5],
            [2, 4, 11],
            [6, 2, 10],
            [8, 6, 7],
            [9, 8, 1],
        ];
        for _ in 0..detail.min(6) {
            let mut edges = std::collections::HashMap::new();
            let mut mid = |a: usize, b: usize| {
                *edges.entry((a.min(b), a.max(b))).or_insert_with(|| {
                    let i = points.len();
                    points.push((points[a] + points[b]).normalize());
                    i
                })
            };
            faces = faces
                .into_iter()
                .flat_map(|[a, b, c]| {
                    let (x, y, z) = (mid(a, b), mid(b, c), mid(c, a));
                    [[a, x, z], [b, y, x], [c, z, y], [x, y, z]]
                })
                .collect();
        }
        let base = self.vertices.len() as u32;
        self.vertices.extend(points.into_iter().map(|n| {
            Vertex44B::new(
                n * r,
                n,
                Vec2::new(0.5 + n.z.atan2(n.x) / TAU, 0.5 - n.y.asin() / PI),
            )
        }));
        self.indices
            .extend(faces.into_iter().flatten().map(|i| base + i as u32));
        self.compute_cavity_ao();
        self.compute_tangents();
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Crater {
    pub center: Vec2,
    pub radius: f32,
    pub depth: f32,
}
pub struct TerrainMeshBuilder;
impl TerrainMeshBuilder {
    pub fn build(
        size: [usize; 2],
        origin: Vec2,
        spacing: Vec2,
        heights: &[f32],
        craters: &[Crater],
    ) -> Result<MeshBuilder, String> {
        let [w, h] = size;
        if w < 2
            || h < 2
            || w.checked_mul(h) != Some(heights.len())
            || heights.len() > u32::MAX as usize
            || spacing.min_element() <= 0.
        {
            return Err("invalid terrain grid".into());
        }
        let mut m = MeshBuilder::default();
        for y in 0..h {
            for x in 0..w {
                let uv = Vec2::new(x as f32, y as f32);
                let p = origin + uv * spacing;
                let i = y * w + x;
                let mut z = heights[i];
                let mut scorch = 0f32;
                for c in craters {
                    let t = (1. - p.distance(c.center) / c.radius.max(1e-6)).clamp(0., 1.);
                    z -= c.depth * t * t * (3. - 2. * t);
                    scorch = scorch.max(t);
                }
                let mut v = Vertex44B::new(Vec3::new(p.x, z, p.y), Vec3::Y, p);
                v.surface[0] = ((1. - 0.85 * scorch) * 255.) as u8;
                m.vertices.push(v);
                if x + 1 < w && y + 1 < h {
                    let a = i as u32;
                    let b = a + w as u32;
                    m.indices.extend([a, b, a + 1, a + 1, b, b + 1]);
                }
            }
        }
        m.compute_face_weighted_normals();
        m.compute_tangents();
        Ok(m)
    }
}
