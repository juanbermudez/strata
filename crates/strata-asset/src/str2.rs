//! `STR2` mesh representation and view adapters.

use alloc::vec::Vec;

use crate::abi::{
    CorrDriver32B, CorrJoint32B, GroomVertex16B, Ibind48B, JointBounds32B, LodRange48B,
    MaterialRef48B, MorphDelta16B, MorphTargetScale16B, OrganicMat256B, RigContractRef64B,
    SkelJoint64B, Socket64B, Submesh16B, TwistLink32B, Vertex44B,
};
use crate::deform_ref::DeformMeshView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadProfile {
    Native,
    Web,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Str2Mesh {
    pub kind: u16,
    pub vertices: Vec<Vertex44B>,
    pub indices: Vec<u32>,
    pub influences: Vec<u32>,
    pub influence_words: u32,
    pub spans: Vec<u32>,
    pub deltas: Vec<MorphDelta16B>,
    pub scales: Vec<MorphTargetScale16B>,
    pub groom: Vec<GroomVertex16B>,
    pub lods: Vec<LodRange48B>,
    pub submeshes: Vec<Submesh16B>,
    pub materials: Vec<MaterialRef48B>,
    pub material_params: Vec<OrganicMat256B>,
    pub joints: Vec<SkelJoint64B>,
    pub inverse_binds: Vec<Ibind48B>,
    pub names: Vec<u8>,
    pub sockets: Vec<Socket64B>,
    pub twist_links: Vec<TwistLink32B>,
    pub corrective_drivers: Vec<CorrDriver32B>,
    pub corrective_joints: Vec<CorrJoint32B>,
    pub joint_bounds: Vec<JointBounds32B>,
    pub rig_contract_ref: Option<RigContractRef64B>,
    pub clip_bank: Vec<u8>,
    pub clip_rot_keys: Vec<[i16; 4]>,
    pub clip_trs_keys: Vec<[f32; 3]>,
}

impl Str2Mesh {
    pub fn view(&self) -> DeformMeshView<'_> {
        DeformMeshView {
            vertices: &self.vertices,
            influences: &self.influences,
            influence_words: self.influence_words,
            spans: &self.spans,
            deltas: &self.deltas,
            scales: &self.scales,
            lods: &self.lods,
        }
    }
}
