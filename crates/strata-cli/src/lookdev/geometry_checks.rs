//! Stable BVH over triangle centroids. Shared topology and boundary-only
//! contacts (in particular a closed eyelid seam) are not penetrations.
use glam::DVec3;
use std::collections::BTreeSet;
use strata_asset::Vertex44B;

#[derive(Clone)]
struct Triangle {
    id: usize,
    indices: [u32; 3],
    points: [DVec3; 3],
    min: DVec3,
    max: DVec3,
}
fn intersects(a: &Triangle, b: &Triangle) -> bool {
    if a.indices.iter().any(|i| b.indices.contains(i))
        || a.min.cmpgt(b.max).any()
        || b.min.cmpgt(a.max).any()
    {
        return false;
    }
    let edges = |[p, q, r]: [DVec3; 3]| [q - p, r - q, p - r];
    let ea = edges(a.points);
    let eb = edges(b.points);
    let na = ea[0].cross(ea[1]);
    let nb = eb[0].cross(eb[1]);
    if na.length_squared() == 0. || nb.length_squared() == 0. {
        return false;
    }
    let separated = |axis: DVec3| {
        let Some(axis) = axis.try_normalize() else {
            return false;
        };
        let interval = |t: &Triangle| {
            let v = t.points.map(|p| p.dot(axis));
            (v[0].min(v[1]).min(v[2]), v[0].max(v[1]).max(v[2]))
        };
        let (lo, hi) = interval(a);
        let (lower, upper) = interval(b);
        let eps = 1e-9;
        if hi - lo < eps && upper - lower < eps {
            (lo - lower).abs() > eps
        } else {
            hi <= lower + eps || upper <= lo + eps
        }
    };
    if separated(na) || separated(nb) {
        return false;
    }
    if na.normalize().cross(nb.normalize()).length_squared() < 1e-16 {
        return !ea.into_iter().chain(eb).any(|e| separated(na.cross(e)));
    }
    !ea.into_iter()
        .any(|e| eb.into_iter().any(|f| separated(e.cross(f))))
}

struct Node {
    min: DVec3,
    max: DVec3,
    start: usize,
    count: usize,
    children: Option<Box<[Node; 2]>>,
}
impl Node {
    fn build(tris: &mut [Triangle], start: usize) -> Self {
        let min = tris
            .iter()
            .fold(DVec3::splat(f64::INFINITY), |p, t| p.min(t.min));
        let max = tris
            .iter()
            .fold(DVec3::splat(f64::NEG_INFINITY), |p, t| p.max(t.max));
        let count = tris.len();
        let children = (count > 8).then(|| {
            let axis = (max - min).max_position();
            let mid = count / 2;
            tris.select_nth_unstable_by(mid, |a, b| {
                (a.min[axis] + a.max[axis])
                    .total_cmp(&(b.min[axis] + b.max[axis]))
                    .then(a.id.cmp(&b.id))
            });
            let (left, right) = tris.split_at_mut(mid);
            Box::new([Self::build(left, start), Self::build(right, start + mid)])
        });
        Self {
            min,
            max,
            start,
            count,
            children,
        }
    }
    fn query(&self, t: &Triangle, tris: &[Triangle], pairs: &mut BTreeSet<(usize, usize)>) {
        if t.min.cmpgt(self.max).any() || t.max.cmplt(self.min).any() {
            return;
        }
        if let Some(nodes) = &self.children {
            for node in nodes.iter() {
                node.query(t, tris, pairs)
            }
        } else {
            for other in &tris[self.start..self.start + self.count] {
                if other.id > t.id && intersects(t, other) {
                    pairs.insert((t.id, other.id));
                }
            }
        }
    }
}
pub fn intersections(vertices: &[Vertex44B], indices: &[u32]) -> BTreeSet<(usize, usize)> {
    let mut tris: Vec<_> = indices
        .chunks_exact(3)
        .enumerate()
        .map(|(id, row)| {
            let indices: [u32; 3] = row.try_into().unwrap();
            let points =
                indices.map(|i| DVec3::from_array(vertices[i as usize].position.map(f64::from)));
            let [a, b, c] = points;
            Triangle {
                id,
                indices,
                points,
                min: a.min(b).min(c),
                max: a.max(b).max(c),
            }
        })
        .collect();
    let tree = Node::build(&mut tris, 0);
    let mut pairs = BTreeSet::new();
    for t in &tris {
        tree.query(t, &tris, &mut pairs)
    }
    pairs
}

#[test]
fn bvh_detects_crossing_and_coplanar_overlap_but_excludes_neighbors() {
    use bytemuck::Zeroable;
    let v = [
        [0., 0., 0.],
        [1., 0., 0.],
        [0., 1., 0.],
        [0.2, 0.2, -1.],
        [0.2, 0.2, 1.],
        [0.6, 0.2, 0.],
        [0.1, 0.1, 0.],
        [0.2, 0.1, 0.],
        [0.1, 0.2, 0.],
    ]
    .map(|position| Vertex44B {
        position,
        ..Zeroable::zeroed()
    });
    let pairs = intersections(&v, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 0, 1, 3]);
    assert!(pairs.contains(&(0, 1)) && pairs.contains(&(0, 2)) && !pairs.contains(&(0, 3)));
}
