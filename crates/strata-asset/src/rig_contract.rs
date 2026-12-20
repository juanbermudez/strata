//! Semantic `RigContract` verification across proportion variants.

use alloc::string::String;
use alloc::vec::Vec;

use strata_core::math::sqrt_f32;

use crate::abi::{
    JOINT_FLAG_EYELID_LOWER, JOINT_FLAG_EYELID_UPPER, JOINT_FLAG_JAW, JOINT_FLAG_LOOK_AT_EYE,
    JOINT_FLAG_LOOK_AT_HEAD, NO_PARENT, STR2_MAX_JOINTS,
};
use crate::error::{AssetCode, RigError};
use crate::str2::{record_range, Str2Mesh};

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

const ROLE_FLAGS: u32 = JOINT_FLAG_EYELID_UPPER
    | JOINT_FLAG_EYELID_LOWER
    | JOINT_FLAG_JAW
    | JOINT_FLAG_LOOK_AT_HEAD
    | JOINT_FLAG_LOOK_AT_EYE;

impl JointRole {
    fn flag(self) -> u32 {
        match self {
            Self::EyelidUpperL | Self::EyelidUpperR => JOINT_FLAG_EYELID_UPPER,
            Self::EyelidLowerL | Self::EyelidLowerR => JOINT_FLAG_EYELID_LOWER,
            Self::Jaw => JOINT_FLAG_JAW,
            Self::Head => JOINT_FLAG_LOOK_AT_HEAD,
            Self::EyeL | Self::EyeR => JOINT_FLAG_LOOK_AT_EYE,
            Self::Neck => 0,
        }
    }
}

impl RigContract {
    /// Returns the family digest from the canonical family JSON bytes.
    pub fn family_digest(canonical_json: &[u8]) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(canonical_json);
        hash.finish()
    }

    pub fn verify(&self, mesh: &Str2Mesh) -> Result<(), RigError> {
        let reference = mesh
            .rig_contract_ref
            .ok_or_else(|| mismatch("missing RGCT reference"))?;
        if reference.family_sha256 != self.family_sha256 {
            return Err(mismatch("rig family digest differs"));
        }

        let joint_count = mesh.joints.len();
        if joint_count > STR2_MAX_JOINTS as usize
            || self.joint_names.len() > STR2_MAX_JOINTS as usize
        {
            return Err(rig_error(
                AssetCode::RigJointLimit,
                "rig exceeds 256 joints",
            ));
        }
        if self.joint_names.len() != joint_count || self.parents.len() != joint_count {
            return Err(mismatch("rig joint count differs"));
        }

        let mut hash = Sha256::new();
        for name in &self.joint_names {
            let len =
                u32::try_from(name.len()).map_err(|_| mismatch("joint name exceeds u32 length"))?;
            hash.update(&len.to_le_bytes());
            hash.update(name.as_bytes());
        }
        if reference.joint_names_sha256 != hash.finish() {
            return Err(mismatch("joint name digest differs"));
        }

        let mut role_flags = [0; STR2_MAX_JOINTS as usize];
        for &(role, index) in &self.roles {
            if index as usize >= joint_count {
                return Err(mismatch("contract role joint is out of bounds"));
            }
            role_flags[index as usize] |= role.flag();
        }
        for (index, joint) in mesh.joints.iter().enumerate() {
            let name = record_range(&mesh.names, joint.name_off, joint.name_len);
            if name != Some(self.joint_names[index].as_bytes()) {
                return Err(mismatch("joint name differs"));
            }
            if joint.parent != self.parents[index]
                || (joint.parent != NO_PARENT && joint.parent as usize >= index)
            {
                return Err(mismatch("joint parent differs or does not precede child"));
            }
            if joint.flags & ROLE_FLAGS != role_flags[index] {
                return Err(mismatch("joint role flags differ"));
            }
        }

        for twist in &mesh.twist_links {
            if twist.source as usize >= joint_count || twist.target as usize >= joint_count {
                return Err(mismatch("twist joint is out of bounds"));
            }
            let [x, y, z] = twist.axis_local;
            if (sqrt_f32(x * x + y * y + z * z) - 1.0).abs() > 1e-4 {
                return Err(rig_error(
                    AssetCode::RigTwistAxis,
                    "twist axis must have unit length",
                ));
            }
        }
        for driver in &mesh.corrective_drivers {
            if record_range(
                &mesh.corrective_joints,
                driver.joint_start,
                driver.joint_count,
            )
            .is_none()
            {
                return Err(mismatch("corrective joint range is out of bounds"));
            }
        }
        if mesh
            .corrective_joints
            .iter()
            .any(|joint| joint.joint as usize >= joint_count)
        {
            return Err(mismatch("corrective joint is out of bounds"));
        }
        Ok(())
    }
}

pub fn verify(contract: &RigContract, mesh: &Str2Mesh) -> Result<(), RigError> {
    contract.verify(mesh)
}

fn mismatch(message: &str) -> RigError {
    rig_error(AssetCode::RigContractMismatch, message)
}

fn rig_error(code: AssetCode, message: &str) -> RigError {
    RigError::Code {
        code,
        message: message.into(),
    }
}

struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    byte_len: u64,
    used: usize,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0; 64],
            byte_len: 0,
            used: 0,
        }
    }

    fn update(&mut self, mut bytes: &[u8]) {
        self.byte_len = self.byte_len.wrapping_add(bytes.len() as u64);
        while !bytes.is_empty() {
            let count = bytes.len().min(self.block.len() - self.used);
            self.block[self.used..self.used + count].copy_from_slice(&bytes[..count]);
            self.used += count;
            bytes = &bytes[count..];
            if self.used == self.block.len() {
                self.compress();
                self.used = 0;
            }
        }
    }

    fn finish(mut self) -> [u8; 32] {
        self.block[self.used] = 0x80;
        self.block[self.used + 1..].fill(0);
        if self.used >= 56 {
            self.compress();
            self.block.fill(0);
        }
        self.block[56..].copy_from_slice(&self.byte_len.wrapping_mul(8).to_be_bytes());
        self.compress();
        let mut digest = [0; 32];
        for (output, word) in digest.chunks_exact_mut(4).zip(self.state) {
            output.copy_from_slice(&word.to_be_bytes());
        }
        digest
    }

    fn compress(&mut self) {
        let mut schedule = [0_u32; 64];
        for (word, chunk) in schedule.iter_mut().zip(self.block.chunks_exact(4)) {
            *word = u32::from_be_bytes(chunk.try_into().expect("four-byte SHA-256 word"));
        }
        for i in 16..64 {
            let x = schedule[i - 15];
            let y = schedule[i - 2];
            let sigma0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
            let sigma1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
            schedule[i] = schedule[i - 16]
                .wrapping_add(sigma0)
                .wrapping_add(schedule[i - 7])
                .wrapping_add(sigma1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (word, constant) in schedule.into_iter().zip(SHA256_K) {
            let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(sum1)
                .wrapping_add(choose)
                .wrapping_add(constant)
                .wrapping_add(word);
            let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = sum0.wrapping_add(majority);
            [a, b, c, d, e, f, g, h] = [
                temp1.wrapping_add(temp2),
                a,
                b,
                c,
                d.wrapping_add(temp1),
                e,
                f,
                g,
            ];
        }
        for (word, value) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *word = word.wrapping_add(value);
        }
    }
}

#[rustfmt::skip]
const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];
