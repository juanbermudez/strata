//! Resolve a strike against rendered triangles once. Cache the displaced surface
//! independently of its cooling material and the owner's current rigid transform.
use super::*;
use crate::geometry::refine;
use std::sync::Arc;

const MAX_VARIANTS: usize = 24;
const MAX_SOURCE_VERTICES: usize = 450_000;
const MAX_SPLITS: usize = 16_384;

fn transform(p: &PoseInstance80B) -> Mat4 {
    Mat4::from_cols(p.row0.into(), p.row1.into(), p.row2.into(), Vec4::W).transpose()
}

impl Graph {
    pub(crate) fn fit_scar(
        &self,
        scar: &mut BoneScar3D,
        poses: &[PoseInstance80B],
        ranges: &[MeshRange],
    ) -> Option<f32> {
        let pivot = poses
            .iter()
            .find(|p| p.meta1[2] as u32 == scar.owner && p.meta0[0] as u32 == scar.part)?;
        let m = transform(pivot);
        let at = m.transform_point3(Vec3::from_slice(&scar.local_position_radius));
        let outward = m
            .inverse()
            .transpose()
            .transform_vector3(Vec3::from_slice(&scar.local_normal))
            .try_normalize()?;
        let mut best = None;
        let mut limit = 5.;
        for &(handle, first, len) in ranges {
            let mesh = self.meshes.get(handle.0)?;
            for p in poses.get(first as usize..first as usize + len as usize)? {
                if p.meta1[2] as u32 != scar.owner {
                    continue;
                }
                let inverse = transform(p).inverse();
                let origin = inverse.transform_point3(at + outward * 2.5);
                let ray = inverse.transform_vector3(-outward);
                if !origin.is_finite() || !ray.is_finite() {
                    continue;
                }
                let src = mesh.source.lock().unwrap();
                for face in src.indices.chunks_exact(3) {
                    let [a, b, c] = [face[0], face[1], face[2]]
                        .map(|i| Vec3::from(src.vertices[i as usize].position));
                    let u = b - a;
                    let v = c - a;
                    let h = ray.cross(v);
                    let det = u.dot(h);
                    if det.abs() < 1e-8 {
                        continue;
                    }
                    let rel = origin - a;
                    let x = rel.dot(h) / det;
                    if !(0.0..=1.).contains(&x) {
                        continue;
                    }
                    let q = rel.cross(u);
                    let y = ray.dot(q) / det;
                    if y < 0. || x + y > 1. {
                        continue;
                    }
                    let distance = v.dot(q) / det;
                    if !(0.0..limit).contains(&distance) {
                        continue;
                    }
                    let n = u.cross(v).normalize_or_zero() * det.signum();
                    let facing = inverse
                        .transpose()
                        .transform_vector3(n)
                        .normalize_or_zero()
                        .dot(outward);
                    if facing < 0.06 {
                        continue;
                    }
                    limit = distance;
                    best = Some((p.meta0[0] as u32, origin + ray * distance, n, ray, facing));
                }
            }
        }
        let (part, point, n, ray, cosine) = best?;
        scar.part = part;
        scar.local_position_radius[..3].copy_from_slice(&point.to_array());
        scar.local_normal = n.extend(1.).into();
        if cosine < 0.72 {
            let (u, v) = basis(n);
            // Negative values store a directed rake angle without growing the 48 B record.
            scar.local_normal[3] = -1.
                - ray
                    .dot(v)
                    .atan2(ray.dot(u))
                    .rem_euclid(std::f32::consts::TAU);
        }
        Some(cosine)
    }
}

fn basis(n: Vec3) -> (Vec3, Vec3) {
    let u = n
        .cross(if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X })
        .normalize();
    (u, n.cross(u))
}

#[derive(Clone, Copy)]
struct Strike {
    center: Vec3,
    normal: Vec3,
    axis: Vec3,
    side: Vec3,
    radius: f32,
    bore: bool,
    rake: bool,
}

impl Strike {
    fn new(s: &BoneScar3D) -> Self {
        let normal = Vec3::from_slice(&s.local_normal);
        let (u, v) = basis(normal);
        let kind = s.local_normal[3];
        let (sin, cos) = (-kind - 1.).sin_cos();
        Self {
            center: Vec3::from_slice(&s.local_position_radius),
            normal,
            axis: u * cos + v * sin,
            side: v * cos - u * sin,
            radius: s.local_position_radius[3],
            bore: kind > 1.5,
            rake: kind < 0.,
        }
    }

    fn displacement(self, p: Vec3) -> f32 {
        let q = (p - self.center) / self.radius;
        let h = q.dot(self.normal);
        if h.abs() >= 0.65 {
            return 0.;
        }
        let xy = Vec2::new(q.dot(self.axis), q.dot(self.side));
        let mut r = if self.rake {
            (xy * Vec2::new(0.68, 3.6)).length()
        } else {
            xy.length()
        };
        if r > 1.16 {
            return 0.;
        }
        let smooth = |x: f32| {
            let a = x.clamp(0., 1.);
            a * a * (3. - 2. * a)
        };
        let jag = (xy.x * 17. + xy.y * 9.).sin() * (xy.y * 16. - xy.x * 7.).cos();
        r += jag * r * 0.085;
        let height = if self.bore {
            let lip = smooth((r - 0.26) / 0.17) * smooth((0.78 - r) / 0.33);
            (0.156 + 0.096 * jag) * lip - 0.56 * smooth((0.40 - r) / 0.215)
        } else {
            let lip = smooth((r - 0.52) / 0.23) * smooth((1. - r) / 0.27);
            0.052 * lip - (if self.rake { 0.16 } else { 0.235 }) * smooth((0.78 - r) / 0.69)
        };
        height * self.radius * smooth((0.65 - h.abs()) / 0.43)
    }
}

fn deform(source: &MeshBuilder, hits: &[BoneScar3D]) -> Option<MeshBuilder> {
    let strikes: Vec<_> = hits.iter().map(Strike::new).collect();
    let bounds: Vec<_> = strikes
        .iter()
        .map(|s| {
            let extent = Vec3::splat(s.radius * if s.rake { 1.7 } else { 1.2 });
            (s.center - extent, s.center + extent)
        })
        .collect();
    let step = strikes
        .iter()
        .map(|s| s.radius * 0.075)
        .fold(0.055, f32::min)
        .max(0.012);
    let (mut mesh, masks) = refine(source, &bounds, Vec3::ONE, step * step, MAX_SPLITS);
    let mut affected = false;
    for (v, mut mask) in mesh.vertices.iter_mut().zip(masks) {
        let p = Vec3::from(v.position);
        let mut offset = Vec3::ZERO;
        while mask != 0 {
            let strike = strikes[mask.trailing_zeros() as usize];
            mask &= mask - 1;
            offset += strike.normal * strike.displacement(p);
        }
        if offset != Vec3::ZERO {
            v.position = (p + offset).into();
            affected = true;
        }
    }
    affected.then_some(mesh)
}

struct Entry {
    source: MeshHandle,
    stamps: Vec<BoneScar3D>,
    shape: Option<Arc<Mesh>>,
}

#[derive(Default)]
pub(super) struct DamageCache(Vec<Entry>);

pub(super) struct Variant {
    source: MeshHandle,
    instance: u32,
    mesh: Arc<Mesh>,
}

impl DamageCache {
    pub fn invalidate(&mut self, h: MeshHandle) {
        self.0.retain(|e| e.source != h);
    }

    pub fn prepare(
        &mut self,
        graph: &Graph,
        d: &g::Device,
        f: &FramePacket,
        eye: Vec3,
    ) -> Result<Vec<Variant>, String> {
        let mut variants = Vec::new();
        if f.scars.is_empty() {
            self.0.clear();
            return Ok(variants);
        }
        let mut used = Vec::new();
        let mut remaining = MAX_SOURCE_VERTICES;
        for &(h, first, count) in f.mesh_ranges {
            for i in first..first + count {
                let p = &f.poses[i as usize];
                let owner = p.meta1[2] as u32;
                if owner == 0
                    || Vec3::new(p.row0[3], p.row1[3], p.row2[3]).distance_squared(eye) > 42. * 42.
                {
                    continue;
                }
                let mut stamps = Vec::new();
                for s in f
                    .scars
                    .iter()
                    .rev()
                    .filter(|s| {
                        s.owner == owner && s.part == p.meta0[0] as u32 && s.local_normal[3] != 0.
                    })
                    .take(8)
                {
                    stamps.push(BoneScar3D { age: 0., ..*s });
                }
                if stamps.is_empty() {
                    continue;
                }
                let base = &graph.meshes[h.0];
                let src = base.source.lock().unwrap();
                if src.vertices.len() > remaining || used.len() >= MAX_VARIANTS {
                    continue;
                }
                remaining -= src.vertices.len();
                let entry = if let Some(index) = self
                    .0
                    .iter()
                    .position(|e| e.source == h && e.stamps == stamps)
                {
                    self.0.swap_remove(index)
                } else {
                    let shape = deform(&src, &stamps)
                        .map(|b| mesh_buffer(d, b, base.material))
                        .transpose()?
                        .map(|m| {
                            Arc::new(Mesh {
                                shadow: base.shadow,
                                ..m
                            })
                        });
                    Entry {
                        source: h,
                        stamps,
                        shape,
                    }
                };
                if let Some(mesh) = &entry.shape {
                    variants.push(Variant {
                        source: h,
                        instance: i,
                        mesh: mesh.clone(),
                    });
                }
                used.push(entry);
            }
        }
        self.0 = used;
        Ok(variants)
    }
}

impl Graph {
    pub(super) fn draw_ranges<'a>(
        &'a self,
        ranges: &[MeshRange],
        variants: &'a [Variant],
    ) -> Vec<(&'a Mesh, u32, u32)> {
        let mut out = Vec::with_capacity(ranges.len() + variants.len() * 2);
        for &(h, first, n) in ranges {
            let mut next = first;
            for v in variants
                .iter()
                .filter(|v| v.source == h && (first..first + n).contains(&v.instance))
            {
                if v.instance > next {
                    out.push((&self.meshes[h.0], next, v.instance - next));
                }
                out.push((&*v.mesh, v.instance, 1));
                next = v.instance + 1;
            }
            if next < first + n {
                out.push((&self.meshes[h.0], next, first + n - next));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bore_pushes_up_a_lip_and_a_gouge_follows_the_tangent() {
        let panel = MeshBuilder {
            vertices: [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
                .map(|(x, y)| Vertex44B::new(Vec3::new(x, y, 0.), Vec3::Z, Vec2::ZERO))
                .to_vec(),
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let strike = |profile| BoneScar3D {
            local_normal: [0., 0., 1., profile],
            local_position_radius: [0., 0., 0., 0.35],
            ..Default::default()
        };
        let dent = deform(&panel, &[strike(1.)]).unwrap();
        let bore = deform(&panel, &[strike(2.)]).unwrap();
        let bottom = |m: &MeshBuilder| m.vertices.iter().map(|v| v.position[2]).fold(0., f32::min);
        assert!(bottom(&dent) < -0.06 && bottom(&bore) < bottom(&dent) * 2.);
        assert!(bore.vertices.iter().any(|v| v.position[2] > 0.06));
        assert_eq!(panel.vertices.len(), 4);
        let rake = Strike::new(&strike(-1.));
        assert!(rake.displacement(Vec3::X * 0.18) < 0.);
        assert_eq!(rake.displacement(Vec3::Y * 0.18), 0.);
    }
}
