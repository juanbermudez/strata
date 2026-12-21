//! Preserve source precision until the cook selects a vertex and influence encoding.

use super::{decode::Data, json, Error::Bounds, Result};
use glam::Vec2;
use json::{extensions::texture::TextureTransform, mesh::Semantic, validation::Checked::Valid};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Influence {
    pub joints: [u8; 4],
    pub weights: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: Option<[f32; 3]>,
    pub tangent: Option<[f32; 4]>,
    pub uv: [f32; 2],
    /// Base color, normal, metallic/roughness, occlusion, emissive.
    pub texture_uvs: [Option<[f32; 2]>; 5],
    pub surface: [u8; 4],
    pub influence: Option<Influence>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Delta {
    pub target: u16,
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Grm1Anchor {
    pub triangle: [u32; 3],
    pub barycentric: [f32; 3],
}

#[derive(Debug, Serialize)]
pub struct Streams {
    pub mode: json::mesh::Mode,
    pub material: Option<usize>,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub spans: Vec<u32>,
    pub deltas: Vec<Delta>,
    pub anchors: Vec<Grm1Anchor>,
}

/// Each entry gives the old vertex at that new position. Validate the entire
/// permutation and all references before changing any stream.
pub fn reorder_streams(streams: &mut Streams, new_to_old: &[usize]) -> Result<()> {
    let n = streams.vertices.len();
    if new_to_old.len() != n
        || streams.spans.len() != n + 1
        || streams.spans[0] != 0
        || streams.spans[n] as usize != streams.deltas.len()
        || !streams.spans.is_sorted()
        || streams
            .indices
            .iter()
            .chain(streams.anchors.iter().flat_map(|a| &a.triangle))
            .any(|&i| i as usize >= n)
    {
        return Err(Bounds);
    }
    let mut inverse = vec![u32::MAX; n];
    for (new, &old) in new_to_old.iter().enumerate() {
        let slot = inverse.get_mut(old).ok_or(Bounds)?;
        if *slot != u32::MAX {
            return Err(Bounds);
        }
        *slot = new as u32;
    }
    let mut vertices = Vec::with_capacity(n);
    let mut spans = Vec::with_capacity(n + 1);
    let mut deltas = Vec::with_capacity(streams.deltas.len());
    spans.push(0);
    for &old in new_to_old {
        vertices.push(streams.vertices[old]);
        let start = streams.spans[old] as usize;
        let end = streams.spans[old + 1] as usize;
        deltas.extend_from_slice(&streams.deltas[start..end]);
        spans.push(deltas.len() as u32);
    }
    for i in streams
        .indices
        .iter_mut()
        .chain(streams.anchors.iter_mut().flat_map(|a| &mut a.triangle))
    {
        *i = inverse[*i as usize];
    }
    streams.vertices = vertices;
    streams.spans = spans;
    streams.deltas = deltas;
    Ok(())
}

struct Uv {
    set: u32,
    transform: TextureTransform,
}

impl Uv {
    fn info(info: &json::texture::Info) -> Self {
        let transform = info
            .extensions
            .as_ref()
            .and_then(|e| e.texture_transform.clone())
            .unwrap_or_default();
        Self {
            set: transform.tex_coord.unwrap_or(info.tex_coord),
            transform,
        }
    }

    fn extra(set: u32, value: Option<&serde_json::Value>) -> Result<Self> {
        let transform = value
            .map(TextureTransform::deserialize)
            .transpose()
            .map_err(|_| Bounds)?
            .unwrap_or_default();
        Ok(Self {
            set: transform.tex_coord.unwrap_or(set),
            transform,
        })
    }

    fn apply(&self, uv: [f32; 2]) -> Result<[f32; 2]> {
        let t = &self.transform;
        let scaled = Vec2::from(uv) * Vec2::from(t.scale.0);
        let result = Vec2::from(t.offset.0) + Vec2::from_angle(-t.rotation.0).rotate(scaled);
        if !result.is_finite() {
            return Err(Bounds);
        }
        Ok(result.into())
    }
}

fn bindings(m: Option<&json::Material>) -> Result<[Option<Uv>; 5]> {
    let Some(m) = m else {
        return Ok([const { None }; 5]);
    };
    let p = &m.pbr_metallic_roughness;
    let key = "KHR_texture_transform";
    Ok([
        p.base_color_texture.as_ref().map(Uv::info),
        m.normal_texture
            .as_ref()
            .map(|t| {
                Uv::extra(
                    t.tex_coord,
                    t.extensions.as_ref().and_then(|e| e.others.get(key)),
                )
            })
            .transpose()?,
        p.metallic_roughness_texture.as_ref().map(Uv::info),
        m.occlusion_texture
            .as_ref()
            .map(|t| {
                Uv::extra(
                    t.tex_coord,
                    t.extensions.as_ref().and_then(|e| e.others.get(key)),
                )
            })
            .transpose()?,
        m.emissive_texture.as_ref().map(Uv::info),
    ])
}

pub fn primitive(data: &Data<'_>, p: &json::mesh::Primitive) -> Result<Streams> {
    let attr = |semantic| p.attributes.get(&Valid(semantic)).copied();
    let pos = attr(Semantic::Positions).ok_or(Bounds)?;
    let n = data.root.accessors[pos.value()].count.0 as usize;
    let textures = bindings(p.material.and_then(|id| data.root.get(id)))?;
    let mut vertices = Vec::with_capacity(n);
    let mut spans = Vec::with_capacity(n + 1);
    let mut deltas = Vec::new();
    spans.push(0);
    for i in 0..n {
        let mut texture_uvs = [None; 5];
        for (uv, binding) in texture_uvs.iter_mut().zip(&textures) {
            if let Some(binding) = binding {
                let id = attr(Semantic::TexCoords(binding.set)).ok_or(Bounds)?;
                *uv = Some(binding.apply(data.floats(id, i)?)?);
            }
        }
        let uv = attr(Semantic::TexCoords(0))
            .map(|id| data.floats(id, i))
            .transpose()?
            .unwrap_or_default();
        let influence = match (attr(Semantic::Joints(0)), attr(Semantic::Weights(0))) {
            (Some(joints), Some(weights)) => {
                let joints = data.floats::<4>(joints, i)?;
                let weights = data.floats::<4>(weights, i)?;
                if joints.iter().any(|&j| j > 255.) || weights.iter().any(|&w| w < 0.) {
                    return Err(Bounds);
                }
                Some(Influence {
                    joints: joints.map(|j| j as u8),
                    weights,
                })
            }
            (None, None) => None,
            _ => return Err(Bounds),
        };
        vertices.push(Vertex {
            position: data.floats(pos, i)?,
            normal: attr(Semantic::Normals)
                .map(|id| data.floats(id, i))
                .transpose()?,
            tangent: attr(Semantic::Tangents)
                .map(|id| data.floats(id, i))
                .transpose()?,
            uv,
            texture_uvs,
            surface: [255, 0, 0, 0],
            influence,
        });
        let delta = |id: Option<_>| {
            id.map(|id| data.floats::<3>(id, i))
                .transpose()
                .map(Option::unwrap_or_default)
        };
        for (target, t) in p.targets.iter().flatten().enumerate() {
            let position = delta(t.positions)?;
            let normal = delta(t.normals)?;
            let tangent = delta(t.tangents)?;
            if [position, normal, tangent] != [[0.; 3]; 3] {
                deltas.push(Delta {
                    target: target as u16,
                    position,
                    normal,
                    tangent,
                });
            }
        }
        spans.push(deltas.len() as u32);
    }
    let indices = p
        .indices
        .map_or_else(|| (0..n as u32).collect(), |id| data.indices(id));
    if indices.iter().any(|&i| i as usize >= n) {
        return Err(Bounds);
    }
    let mut streams = Streams {
        mode: p.mode.unwrap(),
        material: p.material.map(|id| id.value()),
        vertices,
        indices,
        spans,
        deltas,
        anchors: Vec::new(),
    };
    if !streams.deltas.is_empty() {
        let mut order = Vec::with_capacity(n);
        for active in [true, false] {
            order.extend((0..n).filter(|&i| (streams.spans[i] != streams.spans[i + 1]) == active));
        }
        reorder_streams(&mut streams, &order)?;
    }
    Ok(streams)
}
