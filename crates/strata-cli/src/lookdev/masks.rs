//! Geometry-only ID and attribute buffers from the submitted GPU vertices.
//! All cameras are orthographic, so the barycentric weights are affine.
use glam::{Vec2, Vec3};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use strata_asset::{Str2Mesh, Vertex44B};
use strata_render::CameraDesc;

pub const SIDE: u32 = 384;
#[derive(Clone, Copy, Default, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Draw {
    pub object: u32,
    pub material: u32,
    pub lod: u32,
    pub pass: u32,
}
#[derive(Clone, Copy, Default)]
pub struct Sample {
    pub world: Vec3,
    pub uv: Vec2,
    pub up: f32,
    pub ao: f32,
}
pub struct Mask {
    pub draws: Vec<Draw>,
    pub samples: Vec<Sample>,
}
pub fn project(cam: CameraDesc, p: Vec3) -> Vec3 {
    let ndc = (cam.proj * cam.view).project_point3(p);
    Vec3::new(
        (1. + ndc.x) * SIDE as f32 * 0.5,
        (1. - ndc.y) * SIDE as f32 * 0.5,
        ndc.z,
    )
}

pub fn raster(mesh: &Str2Mesh, vertices: &[Vertex44B], camera: CameraDesc, pass: u32) -> Mask {
    let n = (SIDE * SIDE) as usize;
    let mut mask = Mask {
        draws: vec![Draw::default(); n],
        samples: vec![Sample::default(); n],
    };
    let mut depth = vec![1f32; n];
    let screen: Vec<_> = vertices
        .iter()
        .map(|v| project(camera, v.position.into()))
        .collect();
    for (index, part) in mesh
        .submeshes
        .iter()
        .enumerate()
        .filter(|(_, p)| p.lod == 0)
    {
        let start = part.index_start as usize;
        let draw = Draw {
            object: index as u32 + 1,
            material: part.material_slot + 1,
            lod: part.lod,
            pass,
        };
        for tri in mesh.indices[start..start + part.index_count as usize].chunks_exact(3) {
            let ids = [tri[0], tri[1], tri[2]].map(|i| i as usize);
            let [a, b, c] = ids.map(|i| screen[i]);
            let ab = (b - a).truncate();
            let ac = (c - a).truncate();
            let area = ab.perp_dot(ac);
            if area.abs() < 1e-7 {
                continue;
            }
            let lo = a.min(b).min(c).max(Vec3::ZERO);
            let hi = a.max(b).max(c).ceil().min(Vec3::splat(SIDE as f32));
            for y in lo.y as u32..hi.y as u32 {
                for x in lo.x as u32..hi.x as u32 {
                    let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - a.truncate();
                    let u = p.perp_dot(ac) / area;
                    let v = ab.perp_dot(p) / area;
                    let w = 1. - u - v;
                    if w < 0. || u < 0. || v < 0. {
                        continue;
                    }
                    let z = w * a.z + u * b.z + v * c.z;
                    let offset = (y * SIDE + x) as usize;
                    if z < 0. || z >= depth[offset] {
                        continue;
                    }
                    depth[offset] = z;
                    mask.draws[offset] = draw;
                    let mut sample = Sample::default();
                    let mut normal = Vec3::ZERO;
                    for (id, t) in ids.into_iter().zip([w, u, v]) {
                        let row = vertices[id];
                        sample.world += Vec3::from(row.position) * t;
                        sample.uv += Vec2::from(row.uv) * t;
                        sample.ao += row.surface[0] as f32 * t / 255.;
                        normal += Vec3::from(row.normal) * t;
                    }
                    sample.up = normal.normalize_or_zero().y;
                    mask.samples[offset] = sample;
                }
            }
        }
    }
    mask
}
impl Mask {
    pub fn runs(&self) -> Vec<[u32; 6]> {
        let mut runs = Vec::new();
        let mut offset = 0;
        for run in self.draws.chunk_by(|a, b| a == b) {
            let d = run[0];
            if d.object != 0 {
                runs.push([
                    offset,
                    run.len() as u32,
                    d.object,
                    d.material,
                    d.lod,
                    d.pass,
                ])
            }
            offset += run.len() as u32;
        }
        runs
    }
}

pub fn explain_region(check: &str, draws: &[Draw], width: u32, bounds: [u32; 4]) -> Value {
    let [x, y, w, h] = bounds;
    let mut counts = BTreeMap::new();
    for row in y..y + h {
        let start = (row * width + x) as usize;
        for &draw in &draws[start..start + w as usize] {
            if draw.object != 0 {
                *counts.entry(draw).or_insert(0u32) += 1
            }
        }
    }
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by_key(|&(draw, n)| (std::cmp::Reverse(n), draw));
    let entries: Vec<_> = ranked
        .into_iter()
        .take(8)
        .map(|(draw, n)| {
            let mut entry = json!(draw);
            entry["pixels"] = json!(n);
            entry
        })
        .collect();
    json!({"check":check,"bounds":bounds,"total_pixels":w*h,"top_draws":entries})
}

#[test]
fn region_ranks_clipped_draws_and_breaks_ties_by_tuple() {
    let a = Draw {
        object: 2,
        material: 3,
        lod: 1,
        pass: 9,
    };
    let b = Draw { object: 1, ..a };
    let c = Draw { material: 4, ..a };
    let mask = [c, a, b, c, a, b, a, b];
    let r = explain_region("probe", &mask, 4, [1, 0, 3, 2]);
    assert_eq!(r["total_pixels"], 6);
    let tie = explain_region("tie", &[a, c, b], 3, [0, 0, 3, 1]);
    assert_eq!(tie["top_draws"][0]["object"], 1);
    assert_eq!(tie["top_draws"][1]["material"], 3);
    assert_eq!(
        r["top_draws"],
        json!([
            {"object":1,"material":3,"lod":1,"pass":9,"pixels":3},
            {"object":2,"material":3,"lod":1,"pass":9,"pixels":2},
            {"object":2,"material":4,"lod":1,"pass":9,"pixels":1}
        ])
    );
}
