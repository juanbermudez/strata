//! Evaluate frozen stress palettes and morph sweeps with the runtime CPU oracle.

use serde::Deserialize;
use strata_asset::{deform_ref::deform_lod, AssetCode, DeformInput, Str2Mesh};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pose {
    pub name: String,
    pub palette: Vec<[f32; 12]>,
    #[serde(default)]
    pub morph_weights: Vec<f32>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Hold,
}

#[derive(Debug)]
pub struct Diagnostic {
    pub pose: String,
    pub lod: u32,
    pub code: AssetCode,
    pub severity: Severity,
    pub vertices: Vec<u32>,
}

const IDENTITY: [f32; 12] = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];

/// For the first mixed vertex, cancel its blended Y scale while keeping
/// every individual matrix invertible. The oracle decides which rows warn.
fn singular_probe(mesh: &Str2Mesh) -> Option<Pose> {
    let stride = mesh.influence_words as usize;
    for lod in &mesh.lods {
        let start = lod.vertex_start as usize * stride;
        let end = start + lod.vertex_count as usize * stride;
        for row in mesh.influences.get(start..end)?.chunks_exact(stride) {
            let joints = row[0].to_le_bytes();
            let (weights, full) = match row {
                [_, w] => (w.to_le_bytes().map(u32::from), 255),
                [_, a, b] => ([a & 65535, a >> 16, b & 65535, b >> 16], 65535),
                _ => return None,
            };
            let primary: u32 = joints
                .iter()
                .zip(weights)
                .filter_map(|(&joint, w)| (joint == joints[0]).then_some(w))
                .sum();
            if primary == 0 || primary >= full {
                continue;
            }
            let mut palette = vec![IDENTITY; mesh.joints.len()];
            for (i, matrix) in palette.iter_mut().enumerate() {
                matrix[5] = primary as f32 / full as f32
                    - if i == usize::from(joints[0]) {
                        1.0
                    } else {
                        0.0
                    };
            }
            return Some(Pose {
                name: "singular blend".into(),
                palette,
                morph_weights: Vec::new(),
            });
        }
    }
    None
}

pub fn evaluate(mesh: &Str2Mesh, poses: &[Pose]) -> super::Result<Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    let mut output = Vec::new();
    let mut run = |pose: &Pose| -> super::Result<()> {
        let mut weights = pose.morph_weights.clone();
        weights.resize(mesh.scales.len().next_multiple_of(4), 0.0);
        for lod in 0..mesh.lods.len() as u32 {
            let report = deform_lod(
                &DeformInput {
                    mesh: mesh.view(),
                    lod,
                    palette: &pose.palette,
                    morph_weights: &weights,
                },
                &mut output,
            )?;
            for (code, severity, vertices) in [
                (
                    AssetCode::RigSingularBlend,
                    Severity::Warning,
                    report.singular_blend,
                ),
                (
                    AssetCode::RigRestFallback,
                    Severity::Hold,
                    report.rest_fallback,
                ),
            ] {
                if !vertices.is_empty() {
                    diagnostics.push(Diagnostic {
                        pose: pose.name.clone(),
                        lod,
                        code,
                        severity,
                        vertices,
                    });
                }
            }
        }
        Ok(())
    };
    let mut rest = Pose {
        name: "rest".into(),
        palette: vec![IDENTITY; mesh.joints.len()],
        morph_weights: vec![0.; mesh.scales.len()],
    };
    run(&rest)?;
    for pose in poses {
        run(pose)?;
    }
    if let Some(probe) = singular_probe(mesh) {
        run(&probe)?;
    }
    for i in 0..mesh.scales.len() {
        for w in [0.5, 1.0] {
            rest.name = format!("morph[{i}]={w}");
            rest.morph_weights[i] = w;
            run(&rest)?;
        }
        rest.morph_weights[i] = 0.0;
    }
    Ok(diagnostics)
}
