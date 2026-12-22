//! Canonical analytic turnaround and an articulated STR2 calibration subject.
use super::strict::Result;
use crate::cook::{budget::Wrap, textures::*};
use bytemuck::Zeroable;
use glam::{Mat4, Vec3};
use strata_asset::*;
use strata_render::{
    geometry::MeshBuilder, organic::material::OrganicModel, texture::TextureVariant,
};

const HEAD: u8 = 1;
const UPPER: u8 = 2;
const LOWER: u8 = 3;
const JAW: u8 = 4;
const ARM: u8 = 5;
const WRIST: u8 = 6;
const PROBE: u8 = 7;

pub struct Form {
    pub center: Vec3,
    pub radius: Vec3,
    joint: u8,
    material: u32,
}
pub fn forms() -> Vec<Form> {
    let mut forms = Vec::new();
    let mut add = |joint, material, c: [f32; 3], r: [f32; 3]| {
        forms.push(Form {
            center: c.into(),
            radius: r.into(),
            joint,
            material,
        })
    };
    add(0, 0, [0., -0.19, 0.], [0.35, 0.33, 0.30]);
    add(0, 2, [0., 0.125, 0.], [0.151, 0.024, 0.14]);
    add(HEAD, 0, [0., 0.53, 0.], [0.46, 0.38, 0.39]);
    add(0, 1, [0., -0.20, 0.20], [0.235, 0.25, 0.115]);
    for s in [-1., 1.] {
        add(0, 0, [s * 0.35, -0.07, 0.], [0.105, 0.11, 0.119]);
        add(HEAD, 0, [s * 0.34, 0.805, -0.04], [0.144, 0.165, 0.10]);
        add(HEAD, 2, [s * 0.35, 0.826, 0.035], [0.095, 0.112, 0.048]);
        add(HEAD, 1, [s * 0.178, 0.575, 0.312], [0.126, 0.136, 0.073]);
        add(HEAD, 3, [s * 0.174, 0.58, 0.38], [0.075, 0.086, 0.046]);
        add(
            HEAD,
            4,
            [s * 0.174 - 0.02, 0.606, 0.424],
            [0.018, 0.019, 0.009],
        );
        add(
            if s > 0. { ARM } else { 0 },
            0,
            [s * 0.49, -0.14, 0.],
            [0.116, 0.25, 0.14],
        );
        add(
            if s > 0. { WRIST } else { 0 },
            2,
            [s * 0.49, -0.49, 0.035],
            [0.107, 0.098, 0.13],
        );
        add(0, 0, [s * 0.18, -0.694, 0.046], [0.15, 0.205, 0.195]);
        add(0, 2, [s * 0.18, -0.81, 0.122], [0.151, 0.098, 0.177]);
    }
    add(HEAD, 1, [0., 0.397, 0.36], [0.185, 0.103, 0.092]);
    add(HEAD, 3, [0., 0.438, 0.445], [0.074, 0.044, 0.033]);
    add(JAW, 2, [0., 0.253, 0.335], [0.126, 0.039, 0.085]);
    forms
}
fn append(mesh: &mut Str2Mesh, indices: &[u32], start: u32, joint: u8, material: u32) {
    mesh.submeshes.push(Submesh16B {
        lod: 0,
        index_start: mesh.indices.len() as u32,
        index_count: indices.len() as u32,
        material_slot: material,
    });
    mesh.indices.extend(indices.iter().map(|i| start + i));
    for _ in start..mesh.vertices.len() as u32 {
        mesh.influences.extend([joint as u32, 255]);
    }
}
fn lid(mesh: &mut Str2Mesh, x: f32, joint: u8) {
    let start = mesh.vertices.len() as u32;
    let sign = if joint == UPPER { 1. } else { -1. };
    let mut indices = Vec::new();
    for column in 0..=20u32 {
        let u = column as f32 / 10. - 1.;
        let height = 0.025 * (1. - u * u).sqrt().max(0.025);
        for v in [0., 1.] {
            let normal = Vec3::new(u * 0.5, sign * v * 0.5, 1.).normalize();
            mesh.vertices.push(Vertex44B {
                position: [
                    x + u * 0.081,
                    0.58 + sign * (0.078125 + v * height),
                    0.44 - 0.005 * u * u,
                ],
                normal: normal.into(),
                tangent: [32767, 0, 0, 32767],
                uv: [(u + 1.) * 0.5, v],
                surface: [if v == 0. { 125 } else { 255 }, 0, 0, 0],
            });
        }
        if column != 0 {
            let i = column * 2;
            let mut faces = [i - 2, i, i + 1, i - 2, i + 1, i - 1];
            if sign < 0. {
                faces.reverse()
            }
            indices.extend(faces);
        }
    }
    append(mesh, &indices, start, joint, 0);
}
fn card(mesh: &mut Str2Mesh, x: f32) {
    let start = mesh.vertices.len() as u32;
    for (u, v) in [(0., 0.), (1., 0.), (1., 1.), (0., 1.)] {
        let width = if v > 0. { 0.001 } else { 0.04 };
        mesh.vertices.push(Vertex44B {
            position: [
                x + (u - 0.5) * width + v * 0.023,
                0.841 - x * x + (0.11 - x.abs() * 0.38) * v,
                0.145,
            ],
            normal: [0., 0., 1.],
            tangent: [32767, 0, 0, 32767],
            uv: [u, v],
            surface: [255, 0, 0, 0],
        });
        mesh.groom.push(GroomVertex16B {
            root_uv: [u, v],
            comb_dir: [0, 32767],
            meta: [255, 0, 0, 0],
        });
    }
    append(mesh, &[0, 1, 2, 0, 2, 3], start, HEAD, 5)
}
pub fn cook() -> Result<(Vec<u8>, Vec<u8>)> {
    let pixels: Vec<u8> = (0..128 * 128)
        .flat_map(|i| {
            let grain = (strata_core::Pcg32::step_hash(71, i, 0, 0) % 34) as u8;
            [215 + grain, 215 + grain, 215 + grain, 255]
        })
        .collect();
    let texture = cook_texture(
        &TextureSource {
            width: 128,
            height: 128,
            pixels: Pixels::Rgba8(&pixels),
            role: TextureRole::Data,
            srgb: true,
            wrap: [Wrap::ClampToEdge; 2],
        },
        TextureVariant::Raw256,
        128,
    )
    .map_err(|e| format!("{e:?}"))?;
    let mut m = Str2Mesh {
        kind: STR2_KIND_DEFORMABLE_MESH,
        influence_words: 2,
        ..Default::default()
    };
    for (name, parent, flag) in [
        ("root", NO_PARENT, 0),
        ("neck", 0, JOINT_FLAG_LOOK_AT_HEAD),
        ("upper", 1, JOINT_FLAG_EYELID_UPPER),
        ("lower", 1, JOINT_FLAG_EYELID_LOWER),
        ("jaw", 1, JOINT_FLAG_JAW),
        ("arm", 0, 0),
        ("wrist", 5, 0),
        ("probe", 0, 0),
    ] {
        m.joints.push(SkelJoint64B {
            parent,
            name_off: m.names.len() as u32,
            name_len: name.len() as u32,
            flags: flag,
            rest_t: if parent == NO_PARENT {
                [0.125, 0., 0.]
            } else {
                [0.; 3]
            },
            rest_r: [0., 0., 0., 1.],
            rest_s: [1.; 3],
            pad: [0.; 2],
        });
        m.names.extend_from_slice(name.as_bytes());
        let inv = Mat4::from_translation(-Vec3::X * 0.125)
            .transpose()
            .to_cols_array_2d();
        m.inverse_binds.push(Ibind48B {
            rows: [inv[0], inv[1], inv[2]],
        });
        m.joint_bounds.push(JointBounds32B {
            radius: 1.2,
            half_extent: [1.; 3],
            ..Zeroable::zeroed()
        });
    }
    use sha2::{Digest, Sha256};
    let mut names = Sha256::new();
    for joint in &m.joints {
        let start = joint.name_off as usize;
        names.update(joint.name_len.to_le_bytes());
        names.update(&m.names[start..start + joint.name_len as usize]);
    }
    m.rig_contract_ref = Some(RigContractRef64B {
        family_sha256: Sha256::digest(b"subject_family_a").into(),
        joint_names_sha256: names.finalize().into(),
    });
    use OrganicModel::*;
    for (model, color) in [
        (FurBase, [0.062, 0.060, 0.064]),
        (Skin, [0.93, 0.69, 0.44]),
        (Skin, [0.65, 0.225, 0.09]),
        (Eye, [0.017, 0.009, 0.01]),
        (Eye, [1., 1., 1.]),
        (Card, [0.215, 0.115, 0.08]),
    ] {
        m.materials.push(MaterialRef48B {
            model: model as u32,
            params_index: m.material_params.len() as u32,
            texset_sha256: Sha256::digest(&texture).into(),
            ..Zeroable::zeroed()
        });
        let mut params = model.material();
        params.slots[1] = [color[0], color[1], color[2], 0.72];
        m.material_params.push(params);
    }
    let mut sphere = MeshBuilder::default();
    sphere.add_icosphere(1., 2);
    for part in forms() {
        let start = m.vertices.len() as u32;
        for vertex in &sphere.vertices {
            let p = Vec3::from(vertex.position);
            let mut v: Vertex44B = bytemuck::cast(*vertex);
            v.position = (part.center + p * part.radius).into();
            v.normal = (p / part.radius).normalize().into();
            v.surface[0] = (210. + 42. * p.z) as u8;
            m.vertices.push(v);
        }
        append(&mut m, &sphere.indices, start, part.joint, part.material);
    }
    let probe = m
        .vertices
        .iter()
        .take(sphere.vertices.len())
        .position(|v| {
            let [x, y, z] = v.position;
            x == 0. && y > 0.05 && z > 0.1
        })
        .ok_or("missing visible singular probe")?;
    m.influences[probe * 2] = u32::from_le_bytes([0, PROBE, 0, 0]);
    m.influences[probe * 2 + 1] = u32::from_le_bytes([170, 85, 0, 0]);
    let blink = m.vertices.len();
    lid(&mut m, -0.174, UPPER);
    let end = m.vertices.len();
    lid(&mut m, -0.174, LOWER);
    lid(&mut m, 0.174, UPPER);
    lid(&mut m, 0.174, LOWER);
    for i in -3..=3 {
        card(&mut m, i as f32 * 0.041);
    }
    m.scales.push(MorphTargetScale16B {
        pos_scale: [0., 0.04, 0.],
        nrm_scale: 0.,
    });
    for i in 0..m.vertices.len() {
        m.spans.push(m.deltas.len() as u32);
        if (blink..end).contains(&i) {
            m.deltas.push(MorphDelta16B {
                dpy_dpz: 32767,
                ..Zeroable::zeroed()
            });
        }
    }
    m.spans.push(m.deltas.len() as u32);
    m.lods.push(LodRange48B {
        vertex_count: m.vertices.len() as u32,
        morph_vertex_count: m.vertices.len() as u32,
        index_count: m.indices.len() as u32,
        delta_count: m.deltas.len() as u32,
        groom_count: m.groom.len() as u32,
        flags: LOD_FLAG_MORPHS | LOD_FLAG_GROOM,
        ..Zeroable::zeroed()
    });
    Ok((Str2Writer::encode_mesh(&m)?, texture))
}
