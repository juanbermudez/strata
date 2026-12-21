//! Deterministic, LOD-local surface bake in units of the bounding-box diagonal.

use glam::DVec3;
use strata_asset::Vertex44B;

type Triangle = [DVec3; 3];

/// A median split keeps both tree depth and traversal stack bounded.
struct Node {
    min: DVec3,
    max: DVec3,
    children: Option<Box<[Node; 2]>>,
}

impl Node {
    fn build(faces: &mut [Triangle]) -> Self {
        let mut min = DVec3::INFINITY;
        let mut max = DVec3::NEG_INFINITY;
        for &p in faces.iter().flatten() {
            min = min.min(p);
            max = max.max(p);
        }
        let children = (faces.len() > 8).then(|| {
            let axis = (max - min).max_position();
            let mid = faces.len() / 2;
            let center = |t: &Triangle| t[0][axis] + t[1][axis] + t[2][axis];
            faces.select_nth_unstable_by(mid, |a, b| center(a).total_cmp(&center(b)));
            let (left, right) = faces.split_at_mut(mid);
            Box::new([Self::build(left), Self::build(right)])
        });
        Self { min, max, children }
    }

    fn trace(&self, faces: &[Triangle], origin: DVec3, dir: DVec3, best: &mut f64) {
        let mut near: f64 = 0.0;
        let mut far = *best;
        for i in 0..3 {
            if dir[i] == 0.0 {
                if origin[i] < self.min[i] || origin[i] > self.max[i] {
                    return;
                }
                continue;
            }
            let a = (self.min[i] - origin[i]) / dir[i];
            let b = (self.max[i] - origin[i]) / dir[i];
            near = near.max(a.min(b));
            far = far.min(a.max(b));
            if near > far {
                return;
            }
        }
        if let Some(children) = &self.children {
            let (left, right) = faces.split_at(faces.len() / 2);
            children[0].trace(left, origin, dir, best);
            children[1].trace(right, origin, dir, best);
            return;
        }
        for &[a, b, c] in faces {
            let edge = b - a;
            let p = dir.cross(c - a);
            let det = edge.dot(p);
            if det.abs() < 1e-15 {
                continue;
            }
            let offset = origin - a;
            let u = offset.dot(p) / det;
            let q = offset.cross(edge);
            let v = dir.dot(q) / det;
            if u >= 0.0 && v >= 0.0 && u + v <= 1.0 {
                let t = (c - a).dot(q) / det;
                if t > 1e-8 {
                    *best = best.min(t);
                }
            }
        }
    }
}

/// Golden-angle rotation by recurrence avoids platform-specific trig.
fn fibonacci_sphere() -> [DVec3; 64] {
    let (mut x, mut y) = (1.0, 0.0);
    let (cos, sin) = (-0.7373688780783197, 0.6754902942615238);
    std::array::from_fn(|i| {
        let z = 1.0 - (2 * i + 1) as f64 / 64.0;
        let r = (1.0 - z * z).sqrt();
        let dir = DVec3::new(r * x, r * y, z);
        (x, y) = (x * cos - y * sin, x * sin + y * cos);
        dir
    })
}

#[derive(Clone, Copy, Default)]
struct Neighborhood {
    area: f64,
    normal: DVec3,
    laplace: DVec3,
}

/// Accumulate the cotangent opposite each edge at both endpoints.
/// With barycentric vertex area A, mean curvature is |sum cot * edge| / (4A).
pub fn bake_surface(vertices: &mut [Vertex44B], indices: &[u32]) -> super::Result<()> {
    if indices.len() % 3 != 0 || indices.iter().any(|&i| i as usize >= vertices.len()) {
        return Err("invalid triangle indices".into());
    }
    let mut min = DVec3::INFINITY;
    let mut max = DVec3::NEG_INFINITY;
    let mut points = Vec::with_capacity(vertices.len());
    for vertex in vertices.iter() {
        let p = DVec3::from_array(vertex.position.map(f64::from));
        if !p.is_finite() || !vertex.normal.iter().all(|n| n.is_finite()) {
            return Err("non-finite surface geometry".into());
        }
        min = min.min(p);
        max = max.max(p);
        points.push(p);
    }
    let scale = (max - min).length();
    if scale > 0.0 {
        for point in &mut points {
            *point = (*point - min) / scale;
        }
    }
    let mut faces = Vec::with_capacity(indices.len() / 3);
    let mut neighborhoods = vec![Neighborhood::default(); vertices.len()];
    for tri in indices.chunks_exact(3) {
        let ids = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        let [a, b, c] = ids.map(|i| points[i]);
        let normal = (b - a).cross(c - a);
        let twice_area = normal.length();
        if twice_area == 0.0 {
            continue;
        }
        faces.push([a, b, c]);
        for corner in 0..3 {
            let i = ids[corner];
            let j = ids[(corner + 1) % 3];
            let k = ids[(corner + 2) % 3];
            neighborhoods[i].area += twice_area / 6.0;
            neighborhoods[i].normal += normal;
            let cot = (points[j] - points[i]).dot(points[k] - points[i]) / twice_area;
            let edge = (points[k] - points[j]) * cot;
            neighborhoods[j].laplace += edge;
            neighborhoods[k].laplace -= edge;
        }
    }
    let tree = Node::build(&mut faces);
    let directions = fibonacci_sphere();
    for ((vertex, p), local) in vertices.iter_mut().zip(points).zip(neighborhoods) {
        if local.area == 0.0 {
            vertex.surface[2..].fill(0);
            continue;
        }
        let h = local.laplace.length() / (4.0 * local.area);
        vertex.surface[2] = (255.0 * h / (h + 4.0)).round().max(1.0) as u8;
        let normal = DVec3::from_array(vertex.normal.map(f64::from))
            .try_normalize()
            .unwrap_or_else(|| local.normal.normalize_or_zero());
        let mut distance = 0.0;
        let mut hits = 0;
        for dir in directions {
            let inward = if dir.dot(normal) > 0.0 { -dir } else { dir };
            let mut best = f64::INFINITY;
            tree.trace(&faces, p, inward, &mut best);
            if best.is_finite() {
                distance += best;
                hits += 1;
            }
        }
        vertex.surface[3] = (255.0 * distance / f64::from(hits.max(1))).round() as u8;
    }
    Ok(())
}
