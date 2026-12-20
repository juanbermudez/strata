//! Scalar CPU reference deformer oracle matching `deform.wgsl`.

use alloc::vec::Vec;

use strata_core::Vec3;

use crate::abi::{LodRange48B, MorphDelta16B, MorphTargetScale16B, Vertex44B, LOD_FLAG_MORPHS};
use crate::error::DeformError;

#[derive(Clone, Copy, Debug)]
pub struct DeformMeshView<'a> {
    pub vertices: &'a [Vertex44B],
    pub influences: &'a [u32],
    pub influence_words: u32,
    pub spans: &'a [u32],
    pub deltas: &'a [MorphDelta16B],
    pub scales: &'a [MorphTargetScale16B],
    pub lods: &'a [LodRange48B],
}

#[derive(Clone, Copy, Debug)]
pub struct DeformInput<'a> {
    pub mesh: DeformMeshView<'a>,
    pub lod: u32,
    pub palette: &'a [[f32; 12]],
    pub morph_weights: &'a [f32],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeformReport {
    pub singular_blend: Vec<u32>,
    pub rest_fallback: Vec<u32>,
}

const SINGULAR_DETERMINANT: f32 = 1e-6;

/// Replaces the output with the selected LOD. Report indices are LOD-local.
pub fn deform_lod(
    input: &DeformInput<'_>,
    out: &mut Vec<Vertex44B>,
) -> Result<DeformReport, DeformError> {
    let mesh = &input.mesh;
    let lod = mesh
        .lods
        .get(input.lod as usize)
        .ok_or(DeformError::InvalidLod(input.lod))?;
    if !matches!(mesh.influence_words, 2 | 3) {
        return Err(DeformError::InfluenceWords(mesh.influence_words));
    }

    let vertex_start = lod.vertex_start as usize;
    let vertex_count = lod.vertex_count as usize;
    let vertices = checked_slice(mesh.vertices, vertex_start, vertex_count, "vertices")?;
    let influence_words = mesh.influence_words as usize;
    let influence_start = vertex_start
        .checked_mul(influence_words)
        .ok_or(DeformError::OutOfBounds("influences"))?;
    let influence_count = vertex_count
        .checked_mul(influence_words)
        .ok_or(DeformError::OutOfBounds("influences"))?;
    let influences = checked_slice(
        mesh.influences,
        influence_start,
        influence_count,
        "influences",
    )?;

    let (spans, deltas) = if lod.flags & LOD_FLAG_MORPHS != 0 {
        let morph_count = lod.morph_vertex_count as usize;
        if morph_count > vertices.len() {
            return Err(DeformError::OutOfBounds("spans"));
        }
        let spans = checked_slice(
            mesh.spans,
            lod.span_start as usize,
            morph_count + 1,
            "spans",
        )?;
        let deltas = checked_slice(
            mesh.deltas,
            lod.delta_start as usize,
            lod.delta_count as usize,
            "deltas",
        )?;
        let expected = mesh.scales.len().next_multiple_of(4);
        if input.morph_weights.len() < expected {
            return Err(DeformError::MorphWeightsShort {
                expected,
                actual: input.morph_weights.len(),
            });
        }
        (spans, deltas)
    } else {
        (&[][..], &[][..])
    };

    let mut morphed_rows = spans.windows(2);
    let mut report = DeformReport::default();
    let mut deformed = Vec::with_capacity(vertices.len());
    for (vi, (&vertex, words)) in vertices
        .iter()
        .zip(influences.chunks_exact(influence_words))
        .enumerate()
    {
        let [px, py, pz] = vertex.position;
        let [nx, ny, nz] = vertex.normal;
        let [tx, ty, tz, t_sign] = vertex.tangent.map(unpack_snorm);
        let mut p = Vec3::new(px, py, pz);
        let mut n = Vec3::new(nx, ny, nz);
        let mut t = Vec3::new(tx, ty, tz);
        if let Some(row) = morphed_rows.next() {
            let begin = row[0] as usize;
            let end = row[1] as usize;
            if begin > end {
                return Err(DeformError::OutOfBounds("spans"));
            }
            let row_deltas = deltas
                .get(begin..end)
                .ok_or(DeformError::OutOfBounds("deltas"))?;
            for delta in row_deltas {
                let target = (delta.id_dpx & 0xffff) as usize;
                let scale = mesh
                    .scales
                    .get(target)
                    .ok_or(DeformError::OutOfBounds("scales"))?;
                let weight = input.morph_weights[target];
                if weight.abs() <= 1e-4 {
                    continue;
                }
                let [dpy, dpz] = unpack_snorm_pair(delta.dpy_dpz);
                let [dnx, dny] = unpack_snorm_pair(delta.dnx_dny);
                let [dnz, _] = unpack_snorm_pair(delta.dnz_reserved);
                let dpx = unpack_snorm((delta.id_dpx >> 16) as i16);
                let [sx, sy, sz] = scale.pos_scale;
                p = p + Vec3::new(dpx * sx, dpy * sy, dpz * sz).scale(weight);
                n = n + Vec3::new(dnx, dny, dnz)
                    .scale(scale.nrm_scale)
                    .scale(weight);
            }
            n = normalize(n);
            t = normalize(t - n.scale(n.dot(t)));
        }

        let (joints, weights) = decode_influences(words);
        let expected = joints
            .into_iter()
            .zip(weights)
            .filter(|&(_, weight)| weight != 0.0)
            .map(|(joint, _)| usize::from(joint) + 1)
            .max()
            .unwrap_or(0);
        if input.palette.len() < expected {
            return Err(DeformError::PaletteLength {
                expected,
                actual: input.palette.len(),
            });
        }

        let contributing = joints
            .into_iter()
            .zip(weights)
            .take_while(|&(_, weight)| weight > 0.0);
        let mut blend = [0.0; 12];
        for (joint, weight) in contributing.clone() {
            for (component, value) in blend.iter_mut().zip(input.palette[usize::from(joint)]) {
                *component += weight * value;
            }
        }
        let position = core::array::from_fn(|row| {
            let offset = row * 4;
            blend[offset] * p.x
                + blend[offset + 1] * p.y
                + blend[offset + 2] * p.z
                + blend[offset + 3]
        });
        let mut matrix = linear_columns(&blend);
        let mut det = determinant(matrix);
        if det.abs() < SINGULAR_DETERMINANT {
            let fallback = contributing
                .map(|(joint, _)| linear_columns(&input.palette[usize::from(joint)]))
                .map(|candidate| (candidate, determinant(candidate)))
                .find(|&(_, candidate_det)| candidate_det.abs() >= SINGULAR_DETERMINANT);
            if let Some((candidate, candidate_det)) = fallback {
                matrix = candidate;
                det = candidate_det;
                report.singular_blend.push(vi as u32);
            } else {
                matrix = [
                    Vec3::new(1.0, 0.0, 0.0),
                    Vec3::new(0.0, 1.0, 0.0),
                    Vec3::new(0.0, 0.0, 1.0),
                ];
                det = 1.0;
                report.rest_fallback.push(vi as u32);
            }
        }

        let sign = if det < 0.0 { -1.0 } else { 1.0 };
        let [c0, c1, c2] = matrix;
        let cofactor = [c1.cross(c2), c2.cross(c0), c0.cross(c1)];
        let nw = normalize(transform(cofactor, n)).scale(sign);
        let tw_raw = transform(matrix, t);
        let tw = normalize(tw_raw - nw.scale(nw.dot(tw_raw)));
        deformed.push(Vertex44B {
            position,
            normal: [nw.x, nw.y, nw.z],
            tangent: [tw.x, tw.y, tw.z, t_sign * sign].map(pack_snorm),
            ..vertex
        });
    }

    *out = deformed;
    Ok(report)
}

fn checked_slice<'a, T>(
    values: &'a [T],
    start: usize,
    count: usize,
    field: &'static str,
) -> Result<&'a [T], DeformError> {
    values
        .get(start..)
        .and_then(|suffix| suffix.get(..count))
        .ok_or(DeformError::OutOfBounds(field))
}

fn decode_influences(words: &[u32]) -> ([u8; 4], [f32; 4]) {
    let joints = words[0].to_le_bytes();
    let weights = if words.len() == 2 {
        words[1]
            .to_le_bytes()
            .map(|weight| f32::from(weight) / 255.0)
    } else {
        [
            words[1] as u16,
            (words[1] >> 16) as u16,
            words[2] as u16,
            (words[2] >> 16) as u16,
        ]
        .map(|weight| f32::from(weight) / 65535.0)
    };
    (joints, weights)
}

fn unpack_snorm(value: i16) -> f32 {
    (f32::from(value) / 32767.0).clamp(-1.0, 1.0)
}

fn unpack_snorm_pair(word: u32) -> [f32; 2] {
    [word as i16, (word >> 16) as i16].map(unpack_snorm)
}

fn pack_snorm(value: f32) -> i16 {
    let scaled = value.clamp(-1.0, 1.0) * 32767.0;
    let integer = scaled as i16;
    let fraction = scaled - f32::from(integer);
    if fraction.abs() > 0.5 || (fraction.abs() == 0.5 && integer & 1 != 0) {
        integer + fraction.signum() as i16
    } else {
        integer
    }
}

fn normalize(vector: Vec3) -> Vec3 {
    let length = vector.len();
    if length == 0.0 {
        vector
    } else {
        Vec3::new(vector.x / length, vector.y / length, vector.z / length)
    }
}

fn linear_columns(rows: &[f32; 12]) -> [Vec3; 3] {
    core::array::from_fn(|column| Vec3::new(rows[column], rows[column + 4], rows[column + 8]))
}

fn determinant([c0, c1, c2]: [Vec3; 3]) -> f32 {
    c0.dot(c1.cross(c2))
}

fn transform([c0, c1, c2]: [Vec3; 3], vector: Vec3) -> Vec3 {
    c0.scale(vector.x) + c1.scale(vector.y) + c2.scale(vector.z)
}
