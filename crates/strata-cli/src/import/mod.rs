//! Bounded native glTF/GLB import. All sizes are preflighted before decoding.

mod decode;
mod rig;
pub mod streams;

use glam::Mat4;
use serde::Serialize;
use std::{io::Read, path::Path};
use strata_render::geometry::bounded_gltf::{self, json, Error, Validated, TOTAL_LIMIT};
use Error::{Bounds, DecodeCap};

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Serialize)]
pub struct Asset {
    pub nodes: Vec<rig::Node>,
    pub skins: Vec<rig::Skin>,
    pub meshes: Vec<Vec<streams::Streams>>,
    pub animations: Vec<rig::Clip>,
}

fn preflight(plan: &mut Validated<'_>) -> Result<()> {
    let root = plan.document.as_json();
    let budget = &mut plan.budget;
    budget.charge(
        root.nodes.len(),
        size_of::<rig::Node>()
            + 2 * size_of::<Mat4>()
            + size_of::<usize>()
            + size_of::<Option<usize>>(),
    )?;
    budget.charge(root.skins.len(), size_of::<rig::Skin>())?;
    for skin in &root.skins {
        budget.charge(
            skin.joints.len(),
            size_of::<usize>() + size_of::<[f32; 16]>(),
        )?;
    }
    for node in &root.nodes {
        if let Some(id) = node.skin {
            budget.charge(root.skins[id.value()].joints.len(), size_of::<[f32; 12]>())?;
        }
    }
    for mesh in &root.meshes {
        budget.charge(mesh.primitives.len(), size_of::<streams::Streams>())?;
        for p in &mesh.primitives {
            use json::{mesh::Semantic, validation::Checked::Valid};
            let id = p.attributes[&Valid(Semantic::Positions)];
            let n = root.accessors[id.value()].count.0 as usize;
            let indices = p
                .indices
                .map_or(n, |id| root.accessors[id.value()].count.0 as usize);
            budget.charge(indices, 4)?;
            budget.charge(n, size_of::<streams::Vertex>() + 4)?;
            let targets = bounded_gltf::target_count(mesh);
            if targets > 0 {
                budget.charge(n, size_of::<streams::Vertex>() + 8 + size_of::<usize>())?;
                budget.charge(
                    n.checked_mul(targets).ok_or(DecodeCap)?,
                    3 * size_of::<streams::Delta>(),
                )?;
            }
        }
    }
    for anim in &root.animations {
        budget.charge(anim.channels.len(), size_of::<rig::Channel>())?;
        for c in &anim.channels {
            let s = &anim.samplers[c.sampler.value()];
            let times = root.accessors[s.input.value()].count.0 as usize;
            let out = &root.accessors[s.output.value()];
            budget.charge(times, 4)?;
            budget.charge(out.count.0 as usize, 4 * out.type_.unwrap().multiplicity())?;
            if c.target.path.unwrap() == json::animation::Property::MorphTargetWeights {
                let mesh = root.nodes[c.target.node.value()].mesh.ok_or(Bounds)?;
                let targets = bounded_gltf::target_count(&root.meshes[mesh.value()]);
                budget.charge(targets, size_of::<rig::MorphChannel>() + times * 4)?;
                budget.charge(out.count.0 as usize, 4)?;
            }
        }
    }
    Ok(())
}

/// For in-memory GLB or embedded glTF pass None. File imports resolve URIs
/// under the canonical parent directory of the source document.
pub fn import_bytes(bytes: &[u8], base: Option<&Path>) -> Result<Asset> {
    let mut plan = bounded_gltf::parse(bytes)?;
    preflight(&mut plan)?;
    let local = plan
        .document
        .nodes()
        .map(|n| Mat4::from_cols_array_2d(&n.transform().matrix()))
        .collect::<Vec<_>>();
    let order = std::mem::take(&mut plan.order);
    let data = decode::Data::decode(&mut plan, base)?;
    let skins = data
        .root
        .skins
        .iter()
        .map(|s| rig::skin(&data, s))
        .collect::<Result<Vec<_>>>()?;
    let nodes = rig::nodes(&data, &order, &local, &skins)?;
    let meshes = data
        .root
        .meshes
        .iter()
        .map(|m| {
            m.primitives
                .iter()
                .map(|p| streams::primitive(&data, p))
                .collect::<Result<Vec<_>>>()
        })
        .collect::<Result<Vec<_>>>()?;
    let animations = data
        .root
        .animations
        .iter()
        .map(|a| rig::clip(&data, a))
        .collect::<Result<_>>()?;
    Ok(Asset {
        nodes,
        skins,
        meshes,
        animations,
    })
}

/// Emit the imported scene as JSON for the native cook pipeline.
pub fn run(args: &[&str]) -> std::result::Result<(), String> {
    let [path] = args else {
        return Err("usage: strata import PATH".into());
    };
    let path = Path::new(path).canonicalize().map_err(|e| e.to_string())?;
    let mut file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    if size > TOTAL_LIMIT as u64 {
        return Err(DecodeCap.to_string());
    }
    let mut bytes = vec![0; size as usize];
    file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    let scene = import_bytes(&bytes, path.parent()).map_err(|e| e.to_string())?;
    serde_json::to_writer(std::io::stdout().lock(), &scene).map_err(|e| e.to_string())
}
