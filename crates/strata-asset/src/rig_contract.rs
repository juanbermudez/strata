//! Semantic `RigContract` verification across proportion variants.

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::RigError;
use crate::str2::Str2Mesh;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JointRole {
    EyelidUpperL,
    EyelidUpperR,
    EyelidLowerL,
    EyelidLowerR,
    Jaw,
    Head,
    Neck,
    EyeL,
    EyeR,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RigContract {
    pub family_sha256: [u8; 32],
    pub joint_names: Vec<String>,
    pub parents: Vec<u32>,
    pub roles: Vec<(JointRole, u32)>,
    pub uniform_scale: bool,
    pub max_influences: u8,
}

pub fn verify(_contract: &RigContract, _mesh: &Str2Mesh) -> Result<(), RigError> {
    Err(RigError::Unimplemented("rig_contract::verify"))
}
