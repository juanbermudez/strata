//! Virtualized meshlets: clusterization, a monotonic LOD DAG and two-phase Hi-Z culling.
//!
//! # Depth convention
//! Conventional depth: `0.0` is the near plane and `1.0` the far plane, which matches
//! `glam::Mat4::perspective_rh`. [`HiZPyramid`] stores the **maximum** (farthest) depth
//! of every texel it covers, and padded texels hold the clear depth `1.0`. A meshlet is
//! occluded only when the depth of the nearest point of its bounding sphere is strictly
//! greater than the maximum depth of every pyramid texel under its projected screen
//! rectangle. Reverse-Z callers must build a minimum-depth pyramid and invert that
//! comparison; nothing here does that implicitly.
//!
//! # LOD DAG
//! Level 0 holds the source triangles. Each further level groups spatially adjacent
//! meshlets, simplifies every group with its boundary vertices locked, and splits the
//! result into new meshlets. A group's error is strictly greater than the error of
//! every meshlet it consumed, and its sphere encloses their LOD spheres. A meshlet is
//! drawn when its own projected error is within the threshold and its parent group's
//! projected error is above it. Because every meshlet that shares a group makes the
//! same decision and group boundaries never move, the selected cut is crack-free.
//!
//! # Normal cones
//! `cone_cutoff = cos(half_angle + pi/2)`. A meshlet is backfacing, and can be culled,
//! when `dot(normalize(eye - cone_apex), cone_axis) < cone_cutoff`. A degenerate cone
//! stores `-1.0`, so it is never culled.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec2, Vec3, Vec4};

/// Maximum unique vertices referenced by one meshlet.
pub const MESHLET_MAX_VERTICES: usize = 64;
/// Maximum triangles in one meshlet.
pub const MESHLET_MAX_TRIANGLES: usize = 124;
/// Sentinel for "no LOD group" in [`MeshletDesc32B::lod_group`] and
/// [`MeshletBounds64B::group_id`].
pub const MESHLET_NONE: u32 = u32::MAX;
/// The meshlet has no parent group and is part of the coarsest level.
pub const MESHLET_FLAG_ROOT: u16 = 1;
/// The meshlet's normals span a hemisphere or more, so cone culling is disabled.
pub const MESHLET_FLAG_WIDE_CONE: u16 = 2;
const LOD_GROUP_SIZE: usize = 4;
const MAX_LOD_LEVELS: u32 = 12;
/// A level that keeps more than this fraction of its input triangles ends the DAG.
const MIN_LEVEL_REDUCTION: f32 = 0.85;

/// Bounding sphere, normal cone and LOD errors for one meshlet.
///
/// The listed fields total 60 B. The struct is padded to 64 B so it matches the WGSL
/// `MeshletBounds` layout of four 16 B rows.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct MeshletBounds64B {
    pub center: [f32; 3],
    pub radius: f32,
    pub cone_apex: [f32; 3],
    /// `cos(half_angle + pi/2)`, or `-1.0` for a cone that must never be culled.
    pub cone_cutoff: f32,
    pub cone_axis: [f32; 3],
    /// World-space error of this meshlet. Level 0 stores `0.0`.
    pub lod_error: f32,
    /// World-space error of the group that consumed this meshlet. Roots store `f32::MAX`.
    pub parent_lod_error: f32,
    /// Parent LOD group (index into [`MeshletMesh::lod_groups`]) or [`MESHLET_NONE`].
    pub group_id: u32,
    pub lod_level: u16,
    pub flags: u16,
    pub _pad: u32,
}

/// One meshlet descriptor, in the layout of the WGSL `MeshletDesc` struct.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct MeshletDesc32B {
    /// Offset into [`MeshletMesh::meshlet_vertices`].
    pub vertex_offset: u32,
    /// Offset, in bytes, into [`MeshletMesh::meshlet_triangles`].
    pub triangle_offset: u32,
    pub vertex_count: u16,
    pub triangle_count: u16,
    pub material_id: u32,
    /// Index into [`MeshletMesh::bounds`].
    pub bounds_index: u32,
    /// Offset into the expanded global index buffer [`MeshletMesh::indices`].
    pub first_index: u32,
    /// The LOD group that produced this meshlet, or [`MESHLET_NONE`] for level 0.
    pub lod_group: u32,
    pub _reserved: u32,
}

/// Bounding sphere used to project the error of one LOD group.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct MeshletLodGroup16B {
    pub center: [f32; 3],
    pub radius: f32,
}

/// wgpu/WebGPU `DrawIndexedIndirect` arguments (20 B).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct DrawIndexedIndirectArgs20B {
    pub index_count: u32,
    pub instance_count: u32,
    pub first_index: u32,
    pub base_vertex: i32,
    /// Meshlet index. A nonzero value needs `wgpu::Features::INDIRECT_FIRST_INSTANCE`.
    pub first_instance: u32,
}

/// Clustered mesh with its LOD DAG.
#[derive(Clone, Debug, Default)]
pub struct MeshletMesh {
    /// Vertex positions. Simplified levels reuse source vertices, so this is the input.
    pub positions: Vec<[f32; 3]>,
    pub meshlets: Vec<MeshletDesc32B>,
    pub bounds: Vec<MeshletBounds64B>,
    pub lod_groups: Vec<MeshletLodGroup16B>,
    /// Global vertex index of every meshlet-local vertex.
    pub meshlet_vertices: Vec<u32>,
    /// Three meshlet-local vertex indices per triangle.
    pub meshlet_triangles: Vec<u8>,
    /// Expanded global index buffer for ordinary indexed draws.
    pub indices: Vec<u32>,
    pub lod_level_count: u32,
    pub source_triangle_count: u32,
}

impl MeshletMesh {
    /// Global triangle indices of meshlet `i`.
    pub fn meshlet_indices(&self, i: usize) -> &[u32] {
        let m = &self.meshlets[i];
        let start = m.first_index as usize;
        &self.indices[start..start + m.triangle_count as usize * 3]
    }

    /// Indices of the meshlets in `level`.
    pub fn meshlets_in_level(&self, level: u16) -> Vec<u32> {
        (0..self.meshlets.len() as u32)
            .filter(|&i| self.bounds[i as usize].lod_level == level)
            .collect()
    }

    fn lod_sphere(&self, i: usize) -> (Vec3, f32) {
        let m = &self.meshlets[i];
        if m.lod_group == MESHLET_NONE {
            let b = &self.bounds[m.bounds_index as usize];
            (Vec3::from_array(b.center), b.radius)
        } else {
            let g = &self.lod_groups[m.lod_group as usize];
            (Vec3::from_array(g.center), g.radius)
        }
    }

    /// Whether meshlet `i` belongs to the LOD cut for this view.
    pub fn lod_selected(&self, i: usize, view: &MeshletCullView) -> bool {
        let b = &self.bounds[self.meshlets[i].bounds_index as usize];
        let (c, r) = self.lod_sphere(i);
        if view.projected_error(c, r, b.lod_error) > view.lod_threshold_px {
            return false;
        }
        if b.group_id == MESHLET_NONE {
            return true;
        }
        let g = &self.lod_groups[b.group_id as usize];
        view.projected_error(Vec3::from_array(g.center), g.radius, b.parent_lod_error)
            > view.lod_threshold_px
    }

    /// The crack-free LOD cut for this view, ignoring visibility.
    pub fn select_lod_cut(&self, view: &MeshletCullView) -> Vec<u32> {
        (0..self.meshlets.len())
            .filter(|&i| self.lod_selected(i, view))
            .map(|i| i as u32)
            .collect()
    }

    /// Rasterize `draws` into a depth buffer and build its Hi-Z pyramid. This is the
    /// CPU reference for the depth pass between the two culling phases.
    pub fn rasterize_draws_depth(
        &self,
        draws: &[DrawIndexedIndirectArgs20B],
        view: &MeshletCullView,
    ) -> HiZPyramid {
        let [w, h] = view.viewport;
        let mut depth = vec![1.0f32; (w * h) as usize];
        let vp = view.view_proj();
        for draw in draws {
            let start = draw.first_index as usize;
            let tri_indices = &self.indices[start..start + draw.index_count as usize];
            for tri in tri_indices.chunks_exact(3) {
                let clip = [tri[0], tri[1], tri[2]]
                    .map(|v| vp * Vec3::from_array(self.positions[v as usize]).extend(1.0));
                rasterize_triangle_depth(&mut depth, w, h, clip);
            }
        }
        HiZPyramid::from_depth(w, h, &depth)
    }
}

fn rasterize_triangle_depth(depth: &mut [f32], w: u32, h: u32, clip: [Vec4; 3]) {
    // Triangles that cross the near plane are skipped: dropping occluders is conservative.
    if clip.iter().any(|c| c.w <= 1e-6) {
        return;
    }
    let s = clip.map(|c| {
        let n = c.truncate() / c.w;
        Vec3::new(
            (n.x * 0.5 + 0.5) * w as f32,
            (0.5 - n.y * 0.5) * h as f32,
            n.z,
        )
    });
    let area = (s[1].x - s[0].x) * (s[2].y - s[0].y) - (s[2].x - s[0].x) * (s[1].y - s[0].y);
    if area.abs() < 1e-12 {
        return;
    }
    let min = s[0].min(s[1]).min(s[2]);
    let max = s[0].max(s[1]).max(s[2]);
    let x0 = min.x.floor().max(0.0) as u32;
    let y0 = min.y.floor().max(0.0) as u32;
    let x1 = (max.x.ceil().max(0.0) as u32).min(w);
    let y1 = (max.y.ceil().max(0.0) as u32).min(h);
    let edge =
        |a: Vec3, b: Vec3, px: f32, py: f32| (b.x - a.x) * (py - a.y) - (b.y - a.y) * (px - a.x);
    for y in y0..y1 {
        for x in x0..x1 {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let w0 = edge(s[1], s[2], px, py) / area;
            let w1 = edge(s[2], s[0], px, py) / area;
            let w2 = edge(s[0], s[1], px, py) / area;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            let z = w0 * s[0].z + w1 * s[1].z + w2 * s[2].z;
            let slot = &mut depth[(y * w + x) as usize];
            if (0.0..=1.0).contains(&z) && z < *slot {
                *slot = z;
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------------------

/// Partition a triangle mesh into meshlets of at most [`MESHLET_MAX_VERTICES`] vertices and
/// [`MESHLET_MAX_TRIANGLES`] triangles and build the LOD DAG above them.
///
/// Triangles that repeat an index are dropped. Panics when `indices.len()` is not a
/// multiple of three or an index is out of range.
pub fn build_meshlets(positions: &[[f32; 3]], indices: &[u32]) -> MeshletMesh {
    assert!(
        indices.len() % 3 == 0,
        "build_meshlets: index count {} is not a multiple of 3",
        indices.len()
    );
    if let Some(&bad) = indices.iter().find(|&&i| i as usize >= positions.len()) {
        panic!(
            "build_meshlets: index {bad} is out of range for {} positions",
            positions.len()
        );
    }
    let tris: Vec<[u32; 3]> = indices
        .chunks_exact(3)
        .map(|t| [t[0], t[1], t[2]])
        .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
        .collect();
    let mut b = Builder {
        pos: positions.iter().map(|&p| Vec3::from_array(p)).collect(),
        mesh: MeshletMesh {
            positions: positions.to_vec(),
            source_triangle_count: tris.len() as u32,
            ..Default::default()
        },
    };
    let mut current: Vec<usize> = clusterize(&b.pos, &tris)
        .iter()
        .map(|c| b.push_meshlet(c, 0, MESHLET_NONE, 0.0))
        .collect();
    let mut level = 1u32;
    while current.len() > 1 && level < MAX_LOD_LEVELS {
        match b.build_level(&current, level) {
            Some(next) => current = next,
            None => break,
        }
        level += 1;
    }
    for &m in &current {
        let bounds = &mut b.mesh.bounds[m];
        bounds.parent_lod_error = f32::MAX;
        bounds.group_id = MESHLET_NONE;
        bounds.flags |= MESHLET_FLAG_ROOT;
    }
    b.mesh.lod_level_count = b
        .mesh
        .bounds
        .iter()
        .map(|x| x.lod_level as u32 + 1)
        .max()
        .unwrap_or(0);
    b.mesh
}

struct Builder {
    pos: Vec<Vec3>,
    mesh: MeshletMesh,
}

impl Builder {
    fn push_meshlet(
        &mut self,
        tris: &[[u32; 3]],
        lod_level: u32,
        lod_group: u32,
        lod_error: f32,
    ) -> usize {
        let mesh = &mut self.mesh;
        let vertex_offset = mesh.meshlet_vertices.len();
        let triangle_offset = mesh.meshlet_triangles.len();
        let first_index = mesh.indices.len();
        for t in tris {
            for &v in t {
                let local = match mesh.meshlet_vertices[vertex_offset..]
                    .iter()
                    .position(|&g| g == v)
                {
                    Some(l) => l,
                    None => {
                        mesh.meshlet_vertices.push(v);
                        mesh.meshlet_vertices.len() - 1 - vertex_offset
                    }
                };
                mesh.meshlet_triangles.push(local as u8);
                mesh.indices.push(v);
            }
        }
        let vertex_count = mesh.meshlet_vertices.len() - vertex_offset;
        debug_assert!(vertex_count <= MESHLET_MAX_VERTICES && tris.len() <= MESHLET_MAX_TRIANGLES);
        let points: Vec<Vec3> = mesh.meshlet_vertices[vertex_offset..]
            .iter()
            .map(|&v| self.pos[v as usize])
            .collect();
        let (center, radius) = bounding_sphere(&points);
        let cone = normal_cone(&self.pos, tris, center);
        let index = mesh.meshlets.len();
        mesh.bounds.push(MeshletBounds64B {
            center: center.to_array(),
            radius,
            cone_apex: cone.apex.to_array(),
            cone_cutoff: cone.cutoff,
            cone_axis: cone.axis.to_array(),
            lod_error,
            parent_lod_error: f32::MAX,
            group_id: MESHLET_NONE,
            lod_level: lod_level as u16,
            flags: if cone.wide { MESHLET_FLAG_WIDE_CONE } else { 0 },
            _pad: 0,
        });
        mesh.meshlets.push(MeshletDesc32B {
            vertex_offset: vertex_offset as u32,
            triangle_offset: triangle_offset as u32,
            vertex_count: vertex_count as u16,
            triangle_count: tris.len() as u16,
            material_id: 0,
            bounds_index: index as u32,
            first_index: first_index as u32,
            lod_group,
            _reserved: 0,
        });
        index
    }

    fn meshlet_tris(&self, m: usize) -> impl Iterator<Item = [u32; 3]> + '_ {
        self.mesh
            .meshlet_indices(m)
            .chunks_exact(3)
            .map(|t| [t[0], t[1], t[2]])
    }

    /// Build one DAG level above `current`. Returns `None`, leaving the mesh unchanged,
    /// when simplification no longer pays off.
    fn build_level(&mut self, current: &[usize], level: u32) -> Option<Vec<usize>> {
        let centers: Vec<Vec3> = current
            .iter()
            .map(|&m| Vec3::from_array(self.mesh.bounds[m].center))
            .collect();
        let mut order: Vec<usize> = (0..current.len()).collect();
        let codes = morton_codes(&centers);
        order.sort_by_key(|&i| (codes[i], i));
        let groups: Vec<Vec<usize>> = order
            .chunks(LOD_GROUP_SIZE)
            .map(|c| c.iter().map(|&i| current[i]).collect())
            .collect();

        let mut soup = Soup::new(self.pos.len());
        let mut group_tris: Vec<Vec<u32>> = Vec::with_capacity(groups.len());
        for (g, members) in groups.iter().enumerate() {
            let mut ids = Vec::new();
            for &m in members {
                for t in self.meshlet_tris(m) {
                    ids.push(soup.push(t, g as u32));
                }
            }
            group_tris.push(ids);
        }
        soup.lock_boundaries();
        let before = soup.tris.len();
        let errors: Vec<f32> = group_tris
            .iter()
            .map(|ids| {
                let target = ids.len().div_ceil(2);
                soup.simplify_group(&self.pos, ids, target)
            })
            .collect();
        let after = soup.alive.iter().filter(|&&a| a).count();
        if after as f32 > before as f32 * MIN_LEVEL_REDUCTION {
            return None;
        }

        let mut next = Vec::new();
        for (g, members) in groups.iter().enumerate() {
            let child_max = members
                .iter()
                .map(|&m| self.mesh.bounds[m].lod_error)
                .fold(0.0f32, f32::max);
            let error = child_max + errors[g].max(1e-5);
            let spheres: Vec<(Vec3, f32)> =
                members.iter().map(|&m| self.mesh.lod_sphere(m)).collect();
            let (c, r) = merge_spheres(&spheres);
            let gid = self.mesh.lod_groups.len() as u32;
            self.mesh.lod_groups.push(MeshletLodGroup16B {
                center: c.to_array(),
                radius: r,
            });
            for &m in members {
                self.mesh.bounds[m].parent_lod_error = error;
                self.mesh.bounds[m].group_id = gid;
            }
            let mut simplified: Vec<[u32; 3]> = group_tris[g]
                .iter()
                .filter(|&&t| soup.alive[t as usize])
                .map(|&t| soup.tris[t as usize])
                .collect();
            if simplified.is_empty() {
                simplified = members.iter().flat_map(|&m| self.meshlet_tris(m)).collect();
            }
            for cluster in clusterize(&self.pos, &simplified) {
                next.push(self.push_meshlet(&cluster, level, gid, error));
            }
        }
        Some(next)
    }
}

/// Triangle soup for one DAG level, with edge-collapse simplification.
struct Soup {
    tris: Vec<[u32; 3]>,
    tri_group: Vec<u32>,
    alive: Vec<bool>,
    vertex_tris: Vec<Vec<u32>>,
    locked: Vec<bool>,
    error: Vec<f32>,
}

impl Soup {
    fn new(vertex_count: usize) -> Self {
        Self {
            tris: Vec::new(),
            tri_group: Vec::new(),
            alive: Vec::new(),
            vertex_tris: vec![Vec::new(); vertex_count],
            locked: vec![false; vertex_count],
            error: vec![0.0; vertex_count],
        }
    }

    fn push(&mut self, t: [u32; 3], group: u32) -> u32 {
        let id = self.tris.len() as u32;
        for v in t {
            self.vertex_tris[v as usize].push(id);
        }
        self.tris.push(t);
        self.tri_group.push(group);
        self.alive.push(true);
        id
    }

    /// Lock vertices shared by two groups and vertices on open or non-manifold edges.
    fn lock_boundaries(&mut self) {
        for (v, ts) in self.vertex_tris.iter().enumerate() {
            if let Some(&first) = ts.first() {
                let g = self.tri_group[first as usize];
                if ts.iter().any(|&t| self.tri_group[t as usize] != g) {
                    self.locked[v] = true;
                }
            }
        }
        let mut edges: Vec<(u32, u32)> = self
            .tris
            .iter()
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
            .map(|(a, b)| (a.min(b), a.max(b)))
            .collect();
        edges.sort_unstable();
        let mut i = 0;
        while i < edges.len() {
            let mut j = i;
            while j < edges.len() && edges[j] == edges[i] {
                j += 1;
            }
            if j - i != 2 {
                self.locked[edges[i].0 as usize] = true;
                self.locked[edges[i].1 as usize] = true;
            }
            i = j;
        }
    }

    fn alive_tris_of(&self, v: u32) -> Vec<u32> {
        self.vertex_tris[v as usize]
            .iter()
            .copied()
            .filter(|&t| self.alive[t as usize])
            .collect()
    }

    fn neighbors(&self, tris: &[u32], v: u32) -> Vec<u32> {
        let mut n: Vec<u32> = tris
            .iter()
            .flat_map(|&t| self.tris[t as usize])
            .filter(|&x| x != v)
            .collect();
        n.sort_unstable();
        n.dedup();
        n
    }

    /// Collapse unlocked vertices of the group until it has at most `target` live
    /// triangles. Returns the largest accumulated vertex displacement.
    fn simplify_group(&mut self, pos: &[Vec3], ids: &[u32], target: usize) -> f32 {
        let mut live = ids.iter().filter(|&&t| self.alive[t as usize]).count();
        let mut max_error = 0.0f32;
        let mut touched: Vec<u32> = Vec::new();
        for _ in 0..10 {
            if live <= target {
                break;
            }
            let mut edges: Vec<(f32, u32, u32)> = Vec::new();
            for &t in ids.iter().filter(|&&t| self.alive[t as usize]) {
                let tri = self.tris[t as usize];
                for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                    let len = pos[a as usize].distance(pos[b as usize]);
                    if !self.locked[a as usize] {
                        edges.push((len, a, b));
                    }
                    if !self.locked[b as usize] {
                        edges.push((len, b, a));
                    }
                }
            }
            edges.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
            edges.dedup_by(|x, y| x.1 == y.1 && x.2 == y.2);
            touched.clear();
            let mut progressed = false;
            for &(_, a, b) in &edges {
                if live <= target {
                    break;
                }
                if touched.contains(&a) || touched.contains(&b) {
                    continue;
                }
                if let Some(removed) = self.try_collapse(pos, a, b) {
                    live -= removed;
                    touched.push(a);
                    touched.push(b);
                    max_error = max_error.max(self.error[b as usize]);
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
        max_error
    }

    /// Collapse vertex `a` onto `b`. Returns the number of triangles removed.
    fn try_collapse(&mut self, pos: &[Vec3], a: u32, b: u32) -> Option<usize> {
        let a_tris = self.alive_tris_of(a);
        let (shared, moved): (Vec<u32>, Vec<u32>) = a_tris
            .iter()
            .partition(|&&t| self.tris[t as usize].contains(&b));
        if shared.is_empty() {
            return None;
        }
        // Link condition: the common neighbours of a and b are exactly the opposite
        // vertices of the triangles on edge (a, b). This keeps the surface manifold.
        let mut opposite: Vec<u32> = shared
            .iter()
            .flat_map(|&t| self.tris[t as usize])
            .filter(|&x| x != a && x != b)
            .collect();
        opposite.sort_unstable();
        opposite.dedup();
        let na = self.neighbors(&a_tris, a);
        let b_tris = self.alive_tris_of(b);
        let nb = self.neighbors(&b_tris, b);
        let common: Vec<u32> = na
            .iter()
            .copied()
            .filter(|x| *x != b && nb.binary_search(x).is_ok())
            .collect();
        if common != opposite {
            return None;
        }
        for &t in &moved {
            let old = self.tris[t as usize];
            let new = old.map(|v| if v == a { b } else { v });
            let n_old = tri_normal(pos, old);
            let n_new = tri_normal(pos, new);
            if n_new.length_squared() < 1e-20
                || n_old.normalize_or_zero().dot(n_new.normalize()) < 0.2
            {
                return None;
            }
        }
        for &t in &shared {
            self.alive[t as usize] = false;
        }
        for &t in &moved {
            for v in self.tris[t as usize].iter_mut() {
                if *v == a {
                    *v = b;
                }
            }
            self.vertex_tris[b as usize].push(t);
        }
        self.vertex_tris[a as usize].clear();
        let moved_by = self.error[a as usize] + pos[a as usize].distance(pos[b as usize]);
        self.error[b as usize] = self.error[b as usize].max(moved_by);
        Some(shared.len())
    }
}

fn tri_normal(pos: &[Vec3], t: [u32; 3]) -> Vec3 {
    let [a, b, c] = t.map(|v| pos[v as usize]);
    (b - a).cross(c - a)
}

fn part1by2(v: u32) -> u32 {
    let mut x = v & 0x3ff;
    x = (x | (x << 16)) & 0x0300_00ff;
    x = (x | (x << 8)) & 0x0300_f00f;
    x = (x | (x << 4)) & 0x030c_30c3;
    x = (x | (x << 2)) & 0x0924_9249;
    x
}

fn morton_codes(points: &[Vec3]) -> Vec<u32> {
    let min = points
        .iter()
        .copied()
        .fold(Vec3::splat(f32::MAX), Vec3::min);
    let max = points
        .iter()
        .copied()
        .fold(Vec3::splat(f32::MIN), Vec3::max);
    let scale = 1023.0 / (max - min).max(Vec3::splat(1e-12));
    points
        .iter()
        .map(|&p| {
            let q = ((p - min) * scale)
                .round()
                .clamp(Vec3::ZERO, Vec3::splat(1023.0));
            part1by2(q.x as u32) | (part1by2(q.y as u32) << 1) | (part1by2(q.z as u32) << 2)
        })
        .collect()
}

/// Greedy Morton-ordered clusterizer. Triangles are sorted along a Z-order curve through
/// their centroids and packed in that order until either meshlet limit is reached.
fn clusterize(pos: &[Vec3], tris: &[[u32; 3]]) -> Vec<Vec<[u32; 3]>> {
    if tris.is_empty() {
        return Vec::new();
    }
    let centroids: Vec<Vec3> = tris
        .iter()
        .map(|t| (pos[t[0] as usize] + pos[t[1] as usize] + pos[t[2] as usize]) / 3.0)
        .collect();
    let codes = morton_codes(&centroids);
    let mut order: Vec<usize> = (0..tris.len()).collect();
    order.sort_by_key(|&i| (codes[i], i));
    let mut out = Vec::new();
    let mut current: Vec<[u32; 3]> = Vec::new();
    let mut verts: Vec<u32> = Vec::with_capacity(MESHLET_MAX_VERTICES);
    for i in order {
        let t = tris[i];
        let new_verts = t
            .iter()
            .enumerate()
            .filter(|&(k, v)| !verts.contains(v) && !t[..k].contains(v))
            .count();
        if current.len() == MESHLET_MAX_TRIANGLES || verts.len() + new_verts > MESHLET_MAX_VERTICES
        {
            out.push(std::mem::take(&mut current));
            verts.clear();
        }
        for v in t {
            if !verts.contains(&v) {
                verts.push(v);
            }
        }
        current.push(t);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Tighter of a Ritter sphere and a centroid sphere.
fn bounding_sphere(points: &[Vec3]) -> (Vec3, f32) {
    let Some(&first) = points.first() else {
        return (Vec3::ZERO, 0.0);
    };
    let farthest = |from: Vec3| {
        points
            .iter()
            .copied()
            .max_by(|a, b| {
                a.distance_squared(from)
                    .total_cmp(&b.distance_squared(from))
            })
            .unwrap_or(from)
    };
    let p1 = farthest(first);
    let p2 = farthest(p1);
    let mut c = (p1 + p2) * 0.5;
    let mut r = p1.distance(p2) * 0.5;
    for &p in points {
        let d = p.distance(c);
        if d > r {
            let nr = (r + d) * 0.5;
            c += (p - c) * ((nr - r) / d);
            r = nr;
        }
    }
    let centroid = points.iter().copied().sum::<Vec3>() / points.len() as f32;
    let cr = points
        .iter()
        .map(|p| p.distance(centroid))
        .fold(0.0, f32::max);
    // Grow slightly to absorb float rounding in the incremental Ritter update.
    if cr < r {
        (centroid, cr * (1.0 + 1e-5))
    } else {
        (c, r * (1.0 + 1e-5))
    }
}

/// Smallest sphere this simple pass finds that encloses every input sphere.
fn merge_spheres(spheres: &[(Vec3, f32)]) -> (Vec3, f32) {
    let (mut c, mut r) = spheres[0];
    for &(sc, sr) in &spheres[1..] {
        let d = c.distance(sc);
        if d + sr <= r {
            continue;
        }
        if d + r <= sr {
            (c, r) = (sc, sr);
            continue;
        }
        let nr = (d + r + sr) * 0.5;
        c += (sc - c) * ((nr - r) / d);
        r = nr;
    }
    (c, r * (1.0 + 1e-5))
}

struct Cone {
    apex: Vec3,
    axis: Vec3,
    cutoff: f32,
    wide: bool,
}

fn normal_cone(pos: &[Vec3], tris: &[[u32; 3]], center: Vec3) -> Cone {
    let wide = Cone {
        apex: center,
        axis: Vec3::Z,
        cutoff: -1.0,
        wide: true,
    };
    let normals: Vec<(Vec3, Vec3)> = tris
        .iter()
        .filter_map(|&t| {
            let n = tri_normal(pos, t);
            (n.length_squared() > 1e-30).then(|| (n.normalize(), pos[t[0] as usize]))
        })
        .collect();
    let axis = normals.iter().map(|(n, _)| *n).sum::<Vec3>();
    if normals.is_empty() || axis.length_squared() < 1e-12 {
        return wide;
    }
    let axis = axis.normalize();
    let min_dot = normals
        .iter()
        .map(|(n, _)| n.dot(axis))
        .fold(1.0f32, f32::min);
    if min_dot <= 0.1 {
        return wide;
    }
    let max_t = normals
        .iter()
        .map(|(n, p0)| (center - *p0).dot(*n) / axis.dot(*n))
        .fold(0.0f32, f32::max);
    Cone {
        apex: center - axis * max_t,
        axis,
        // cos(acos(min_dot) + pi/2) = -sin(acos(min_dot))
        cutoff: -(1.0 - min_dot * min_dot).max(0.0).sqrt(),
        wide: false,
    }
}

// ---------------------------------------------------------------------------------------
// Culling
// ---------------------------------------------------------------------------------------

/// Camera state for meshlet culling. `proj` must be a right-handed perspective projection
/// with conventional `0..1` depth.
#[derive(Clone, Copy, Debug)]
pub struct MeshletCullView {
    pub view: Mat4,
    pub proj: Mat4,
    pub eye: Vec3,
    pub znear: f32,
    pub viewport: [u32; 2],
    /// Largest acceptable projected LOD error, in pixels.
    pub lod_threshold_px: f32,
}

impl MeshletCullView {
    pub fn look_at(
        eye: Vec3,
        target: Vec3,
        fov_y: f32,
        viewport: [u32; 2],
        znear: f32,
        zfar: f32,
    ) -> Self {
        Self {
            view: Mat4::look_at_rh(eye, target, Vec3::Y),
            proj: Mat4::perspective_rh(fov_y, viewport[0] as f32 / viewport[1] as f32, znear, zfar),
            eye,
            znear,
            viewport,
            lod_threshold_px: 1.0,
        }
    }

    pub fn view_proj(&self) -> Mat4 {
        self.proj * self.view
    }

    /// Pixels per world unit of error at distance 1.
    pub fn lod_scale(&self) -> f32 {
        self.viewport[1] as f32 * 0.5 * self.proj.y_axis.y
    }

    pub fn projected_error(&self, center: Vec3, radius: f32, error: f32) -> f32 {
        let d = (self.eye.distance(center) - radius).max(self.znear);
        error * self.lod_scale() / d
    }

    /// Normalized frustum planes `(n, d)` with `dot(n, p) + d >= 0` inside.
    pub fn frustum_planes(&self) -> [Vec4; 6] {
        let m = self.view_proj();
        let (r0, r1, r2, r3) = (m.row(0), m.row(1), m.row(2), m.row(3));
        [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2].map(|p| p / p.truncate().length())
    }

    pub fn sphere_outside_frustum(&self, center: Vec3, radius: f32) -> bool {
        self.frustum_planes()
            .iter()
            .any(|p| p.truncate().dot(center) + p.w < -radius)
    }

    pub fn uniform(
        &self,
        meshlet_count: u32,
        phase: u32,
        hiz: &HiZPyramid,
    ) -> MeshletCullUniform288B {
        let planes = self.frustum_planes().map(|p| p.to_array());
        MeshletCullUniform288B {
            view: self.view.to_cols_array_2d(),
            proj: self.proj.to_cols_array_2d(),
            frustum: planes,
            eye_lod: self.eye.extend(self.lod_threshold_px).to_array(),
            viewport_hiz: [
                self.viewport[0] as f32,
                self.viewport[1] as f32,
                hiz.mips[0].width as f32,
                hiz.mips[0].height as f32,
            ],
            params: [self.lod_scale(), self.znear, 0.0, 0.0],
            counts: [meshlet_count, phase, hiz.mips.len() as u32, 0],
        }
    }
}

/// Uniform block of [`WGSL_MESHLET_HIZ_CULL_SHADER`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct MeshletCullUniform288B {
    pub view: [[f32; 4]; 4],
    pub proj: [[f32; 4]; 4],
    pub frustum: [[f32; 4]; 6],
    /// Eye position and LOD threshold in pixels.
    pub eye_lod: [f32; 4],
    /// Viewport width and height, then Hi-Z mip 0 width and height.
    pub viewport_hiz: [f32; 4],
    /// LOD scale, near plane distance, two reserved values.
    pub params: [f32; 4],
    /// Meshlet count, phase (1 or 2), Hi-Z mip count, reserved.
    pub counts: [u32; 4],
}

/// Whether the normal cone faces away from `eye`.
pub fn cone_backfacing(bounds: &MeshletBounds64B, eye: Vec3) -> bool {
    let to_eye = eye - Vec3::from_array(bounds.cone_apex);
    let len = to_eye.length();
    len > 1e-6 && (to_eye / len).dot(Vec3::from_array(bounds.cone_axis)) < bounds.cone_cutoff
}

/// One level of a [`HiZPyramid`].
#[derive(Clone, Debug, PartialEq)]
pub struct HiZMip {
    pub width: u32,
    pub height: u32,
    pub texels: Vec<f32>,
}

/// Max-depth hierarchy over a depth buffer. Mip 0 is the depth buffer padded to
/// power-of-two dimensions with the clear depth `1.0`.
#[derive(Clone, Debug, PartialEq)]
pub struct HiZPyramid {
    pub viewport: [u32; 2],
    pub mips: Vec<HiZMip>,
}

impl HiZPyramid {
    /// A pyramid with nothing drawn: every texel holds the clear depth.
    pub fn cleared(width: u32, height: u32) -> Self {
        Self::from_depth(width, height, &vec![1.0; (width * height) as usize])
    }

    pub fn from_depth(width: u32, height: u32, depth: &[f32]) -> Self {
        assert_eq!(
            depth.len(),
            (width * height) as usize,
            "HiZPyramid::from_depth: depth length does not match {width}x{height}"
        );
        let (pw, ph) = (width.next_power_of_two(), height.next_power_of_two());
        let mut texels = vec![1.0f32; (pw * ph) as usize];
        for y in 0..height {
            let src = &depth[(y * width) as usize..((y + 1) * width) as usize];
            texels[(y * pw) as usize..(y * pw + width) as usize].copy_from_slice(src);
        }
        let mut mips = vec![HiZMip {
            width: pw,
            height: ph,
            texels,
        }];
        while mips.last().is_some_and(|m| m.width > 1 || m.height > 1) {
            let prev = mips.last().expect("pyramid has a mip");
            let (w, h) = ((prev.width / 2).max(1), (prev.height / 2).max(1));
            let mut next = vec![0.0f32; (w * h) as usize];
            for y in 0..h {
                for x in 0..w {
                    let mut m = 0.0f32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (x * 2 + dx).min(prev.width - 1);
                        let sy = (y * 2 + dy).min(prev.height - 1);
                        m = m.max(prev.texels[(sy * prev.width + sx) as usize]);
                    }
                    next[(y * w + x) as usize] = m;
                }
            }
            mips.push(HiZMip {
                width: w,
                height: h,
                texels: next,
            });
        }
        Self {
            viewport: [width, height],
            mips,
        }
    }

    /// Farthest depth stored under the normalized screen rectangle. The mip is chosen so
    /// that the rectangle spans at most two texels per axis, and every covered texel is
    /// read.
    pub fn max_depth_in_rect(&self, uv_min: Vec2, uv_max: Vec2) -> f32 {
        let vp = Vec2::new(self.viewport[0] as f32, self.viewport[1] as f32);
        let px_min = uv_min * vp;
        let px_max = uv_max * vp;
        let extent = (px_max - px_min).max_element().max(1.0);
        let level = (extent.log2().ceil()).clamp(0.0, (self.mips.len() - 1) as f32) as u32;
        let mip = &self.mips[level as usize];
        let lo = px_min.floor().max(Vec2::ZERO);
        let hi = (px_max.ceil() - Vec2::ONE)
            .max(px_min.floor())
            .max(Vec2::ZERO);
        let x0 = ((lo.x as u32) >> level).min(mip.width - 1);
        let y0 = ((lo.y as u32) >> level).min(mip.height - 1);
        let x1 = ((hi.x as u32) >> level).min(mip.width - 1);
        let y1 = ((hi.y as u32) >> level).min(mip.height - 1);
        let mut m = 0.0f32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                m = m.max(mip.texels[(y * mip.width + x) as usize]);
            }
        }
        m
    }

    /// Whether a world-space sphere is hidden behind everything recorded in the pyramid.
    pub fn sphere_occluded(&self, view: &MeshletCullView, center: Vec3, radius: f32) -> bool {
        let c = view.view.transform_point3(center);
        if -c.z - radius <= view.znear {
            return false;
        }
        let mut uv_min = Vec2::ONE;
        let mut uv_max = Vec2::ZERO;
        for i in 0..8u32 {
            let o = Vec3::new(
                if i & 1 != 0 { radius } else { -radius },
                if i & 2 != 0 { radius } else { -radius },
                if i & 4 != 0 { radius } else { -radius },
            );
            let clip = view.proj * (c + o).extend(1.0);
            let ndc = Vec2::new(clip.x, clip.y) / clip.w;
            let uv = Vec2::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
            uv_min = uv_min.min(uv);
            uv_max = uv_max.max(uv);
        }
        let uv_min = uv_min.clamp(Vec2::ZERO, Vec2::ONE);
        let uv_max = uv_max.clamp(Vec2::ZERO, Vec2::ONE);
        let near_clip = view.proj * Vec4::new(0.0, 0.0, c.z + radius, 1.0);
        let nearest = near_clip.z / near_clip.w;
        nearest > self.max_depth_in_rect(uv_min, uv_max)
    }
}

/// Counters from one two-phase culling run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshletCullStats {
    pub candidates: u32,
    pub lod_rejected: u32,
    pub frustum_culled: u32,
    pub backface_culled: u32,
    pub phase1_drawn: u32,
    pub phase1_retry: u32,
    pub phase2_recovered: u32,
    pub phase2_occluded: u32,
}

impl MeshletCullStats {
    pub fn total_drawn(&self) -> u32 {
        self.phase1_drawn + self.phase2_recovered
    }
}

/// Output of phase 1: draws for meshlets visible against the previous frame's Hi-Z and
/// the meshlets it rejected, which phase 2 must test again.
#[derive(Clone, Debug, Default)]
pub struct MeshletPhase1 {
    pub draws: Vec<DrawIndexedIndirectArgs20B>,
    pub retry: Vec<u32>,
    pub stats: MeshletCullStats,
}

/// Output of [`cull_meshlets_two_phase`].
#[derive(Clone, Debug, Default)]
pub struct MeshletCullOutput {
    pub phase1_draws: Vec<DrawIndexedIndirectArgs20B>,
    pub phase2_draws: Vec<DrawIndexedIndirectArgs20B>,
    /// Phase 1 draws followed by phase 2 draws.
    pub draws: Vec<DrawIndexedIndirectArgs20B>,
    pub stats: MeshletCullStats,
}

fn draw_args(mesh: &MeshletMesh, i: u32) -> DrawIndexedIndirectArgs20B {
    let m = &mesh.meshlets[i as usize];
    DrawIndexedIndirectArgs20B {
        index_count: m.triangle_count as u32 * 3,
        instance_count: 1,
        first_index: m.first_index,
        base_vertex: 0,
        first_instance: i,
    }
}

/// Phase 1: LOD cut, frustum, normal cone, then occlusion against the previous frame's
/// Hi-Z. Meshlets the stale pyramid hides go to the retry list instead of being dropped.
pub fn cull_meshlets_phase1(
    mesh: &MeshletMesh,
    view: &MeshletCullView,
    prev_hiz: &HiZPyramid,
) -> MeshletPhase1 {
    let mut out = MeshletPhase1::default();
    out.stats.candidates = mesh.meshlets.len() as u32;
    for i in 0..mesh.meshlets.len() {
        let b = &mesh.bounds[mesh.meshlets[i].bounds_index as usize];
        let (c, r) = (Vec3::from_array(b.center), b.radius);
        if !mesh.lod_selected(i, view) {
            out.stats.lod_rejected += 1;
        } else if view.sphere_outside_frustum(c, r) {
            out.stats.frustum_culled += 1;
        } else if cone_backfacing(b, view.eye) {
            out.stats.backface_culled += 1;
        } else if prev_hiz.sphere_occluded(view, c, r) {
            out.retry.push(i as u32);
            out.stats.phase1_retry += 1;
        } else {
            out.draws.push(draw_args(mesh, i as u32));
            out.stats.phase1_drawn += 1;
        }
    }
    out
}

/// Phase 2: test the retry list against the Hi-Z built from phase 1's depth.
pub fn cull_meshlets_phase2(
    mesh: &MeshletMesh,
    view: &MeshletCullView,
    retry: &[u32],
    current_hiz: &HiZPyramid,
    stats: &mut MeshletCullStats,
) -> Vec<DrawIndexedIndirectArgs20B> {
    let mut draws = Vec::new();
    for &i in retry {
        let b = &mesh.bounds[mesh.meshlets[i as usize].bounds_index as usize];
        if current_hiz.sphere_occluded(view, Vec3::from_array(b.center), b.radius) {
            stats.phase2_occluded += 1;
        } else {
            draws.push(draw_args(mesh, i));
            stats.phase2_recovered += 1;
        }
    }
    draws
}

/// Run both phases. `build_current_hiz` renders phase 1's draws and returns the pyramid
/// of the resulting depth buffer; [`MeshletMesh::rasterize_draws_depth`] is the CPU
/// reference.
pub fn cull_meshlets_two_phase(
    mesh: &MeshletMesh,
    view: &MeshletCullView,
    prev_hiz: &HiZPyramid,
    build_current_hiz: impl FnOnce(&[DrawIndexedIndirectArgs20B]) -> HiZPyramid,
) -> MeshletCullOutput {
    let MeshletPhase1 {
        draws,
        retry,
        mut stats,
    } = cull_meshlets_phase1(mesh, view, prev_hiz);
    let current = build_current_hiz(&draws);
    let phase2 = cull_meshlets_phase2(mesh, view, &retry, &current, &mut stats);
    let mut all = draws.clone();
    all.extend_from_slice(&phase2);
    MeshletCullOutput {
        phase1_draws: draws,
        phase2_draws: phase2,
        draws: all,
        stats,
    }
}

/// GPU meshlet culling. One invocation per meshlet in phase 1 (`counts.y == 1`) and per
/// retry entry in phase 2 (`counts.y == 2`). Phase 1 runs the DAG LOD cut, frustum and
/// normal-cone tests, then tests the previous frame's Hi-Z; hidden meshlets go to
/// `retry_out`. Phase 2 reads `retry_in` and tests the Hi-Z rebuilt from phase 1's depth.
/// Survivors append `DrawIndexedIndirect` commands through an atomic counter.
///
/// Host contract: copy `counters.retry_count` and `retry_out` into `retry_in` between the
/// phases, rebuild `hiz` from phase 1's depth, and clear `counters` before phase 1.
/// `first_instance` carries the meshlet index and needs `INDIRECT_FIRST_INSTANCE`.
pub const WGSL_MESHLET_HIZ_CULL_SHADER: &str = r#"
struct CullUniform {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    frustum: array<vec4<f32>, 6>,
    eye_lod: vec4<f32>,
    viewport_hiz: vec4<f32>,
    params: vec4<f32>,
    counts: vec4<u32>,
}

struct MeshletDesc {
    vertex_offset: u32,
    triangle_offset: u32,
    counts: u32,
    material_id: u32,
    bounds_index: u32,
    first_index: u32,
    lod_group: u32,
    reserved: u32,
}

struct MeshletBounds {
    center: vec3<f32>,
    radius: f32,
    cone_apex: vec3<f32>,
    cone_cutoff: f32,
    cone_axis: vec3<f32>,
    lod_error: f32,
    parent_lod_error: f32,
    group_id: u32,
    lod_level_flags: u32,
    pad: u32,
}

struct DrawIndexedIndirect {
    index_count: u32,
    instance_count: u32,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
}

struct CullCounters {
    draw_count: atomic<u32>,
    retry_count: atomic<u32>,
    lod_rejected: atomic<u32>,
    frustum_culled: atomic<u32>,
    backface_culled: atomic<u32>,
    occluded: atomic<u32>,
    pad0: u32,
    pad1: u32,
}

struct RetryList {
    count: u32,
    items: array<u32>,
}

@group(0) @binding(0) var<uniform> cull: CullUniform;
@group(0) @binding(1) var<storage, read> meshlets: array<MeshletDesc>;
@group(0) @binding(2) var<storage, read> bounds: array<MeshletBounds>;
@group(0) @binding(3) var<storage, read> lod_groups: array<vec4<f32>>;
@group(0) @binding(4) var hiz: texture_2d<f32>;
@group(0) @binding(5) var<storage, read_write> counters: CullCounters;
@group(0) @binding(6) var<storage, read_write> draws: array<DrawIndexedIndirect>;
@group(0) @binding(7) var<storage, read_write> retry_out: array<u32>;
@group(0) @binding(8) var<storage, read> retry_in: RetryList;

const NONE: u32 = 0xffffffffu;

fn projected_error(sphere: vec4<f32>, err: f32) -> f32 {
    let d = max(distance(cull.eye_lod.xyz, sphere.xyz) - sphere.w, cull.params.y);
    return err * cull.params.x / d;
}

fn lod_selected(d: MeshletDesc, b: MeshletBounds) -> bool {
    var self_sphere = vec4<f32>(b.center, b.radius);
    if (d.lod_group != NONE) {
        self_sphere = lod_groups[d.lod_group];
    }
    let threshold = cull.eye_lod.w;
    if (projected_error(self_sphere, b.lod_error) > threshold) {
        return false;
    }
    if (b.group_id == NONE) {
        return true;
    }
    return projected_error(lod_groups[b.group_id], b.parent_lod_error) > threshold;
}

fn outside_frustum(c: vec3<f32>, r: f32) -> bool {
    for (var i = 0u; i < 6u; i++) {
        let p = cull.frustum[i];
        if (dot(p.xyz, c) + p.w < -r) {
            return true;
        }
    }
    return false;
}

fn cone_backfacing(b: MeshletBounds) -> bool {
    let to_eye = cull.eye_lod.xyz - b.cone_apex;
    let len = length(to_eye);
    if (len <= 1e-6) {
        return false;
    }
    return dot(to_eye / len, b.cone_axis) < b.cone_cutoff;
}

fn hiz_occluded(center: vec3<f32>, r: f32) -> bool {
    let c = (cull.view * vec4<f32>(center, 1.0)).xyz;
    if (-c.z - r <= cull.params.y) {
        return false;
    }
    var uv_min = vec2<f32>(1.0);
    var uv_max = vec2<f32>(0.0);
    for (var i = 0u; i < 8u; i++) {
        let o = vec3<f32>(
            select(-r, r, (i & 1u) != 0u),
            select(-r, r, (i & 2u) != 0u),
            select(-r, r, (i & 4u) != 0u),
        );
        let clip = cull.proj * vec4<f32>(c + o, 1.0);
        let ndc = clip.xy / clip.w;
        let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        uv_min = min(uv_min, uv);
        uv_max = max(uv_max, uv);
    }
    uv_min = clamp(uv_min, vec2<f32>(0.0), vec2<f32>(1.0));
    uv_max = clamp(uv_max, vec2<f32>(0.0), vec2<f32>(1.0));
    let near_clip = cull.proj * vec4<f32>(0.0, 0.0, c.z + r, 1.0);
    let nearest = near_clip.z / near_clip.w;

    let viewport = cull.viewport_hiz.xy;
    let px_min = uv_min * viewport;
    let px_max = uv_max * viewport;
    let extent = max(max(px_max.x - px_min.x, px_max.y - px_min.y), 1.0);
    let level = i32(clamp(ceil(log2(extent)), 0.0, f32(cull.counts.z - 1u)));
    let dims = textureDimensions(hiz, level);
    let lo_px = max(floor(px_min), vec2<f32>(0.0));
    let hi_px = max(max(ceil(px_max) - vec2<f32>(1.0), floor(px_min)), vec2<f32>(0.0));
    let shift = vec2<u32>(u32(level));
    let lo = min(vec2<u32>(lo_px) >> shift, dims - vec2<u32>(1u));
    let hi = min(vec2<u32>(hi_px) >> shift, dims - vec2<u32>(1u));
    var max_depth = 0.0;
    for (var y = lo.y; y <= hi.y; y++) {
        for (var x = lo.x; x <= hi.x; x++) {
            max_depth = max(max_depth, textureLoad(hiz, vec2<u32>(x, y), level).x);
        }
    }
    return nearest > max_depth;
}

fn emit_draw(index: u32, d: MeshletDesc) {
    let slot = atomicAdd(&counters.draw_count, 1u);
    if (slot < arrayLength(&draws)) {
        draws[slot] = DrawIndexedIndirect((d.counts >> 16u) * 3u, 1u, d.first_index, 0, index);
    }
}

@compute @workgroup_size(64)
fn cull_meshlets(@builtin(global_invocation_id) gid: vec3<u32>) {
    let phase = cull.counts.y;
    var index = gid.x;
    if (phase == 2u) {
        if (gid.x >= retry_in.count) {
            return;
        }
        index = retry_in.items[gid.x];
    } else if (gid.x >= cull.counts.x) {
        return;
    }
    let d = meshlets[index];
    let b = bounds[d.bounds_index];
    if (phase != 2u) {
        if (!lod_selected(d, b)) {
            atomicAdd(&counters.lod_rejected, 1u);
            return;
        }
        if (outside_frustum(b.center, b.radius)) {
            atomicAdd(&counters.frustum_culled, 1u);
            return;
        }
        if (cone_backfacing(b)) {
            atomicAdd(&counters.backface_culled, 1u);
            return;
        }
    }
    if (hiz_occluded(b.center, b.radius)) {
        if (phase == 2u) {
            atomicAdd(&counters.occluded, 1u);
        } else {
            let slot = atomicAdd(&counters.retry_count, 1u);
            if (slot < arrayLength(&retry_out)) {
                retry_out[slot] = index;
            }
        }
        return;
    }
    emit_draw(index, d);
}
"#;
