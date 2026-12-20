//! Deterministic `ClipBankV1` codec preserving `STEP`/`LINEAR`/`CUBICSPLINE`.

use alloc::vec::Vec;
use core::fmt;

use crate::clip::AnimClip;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipBankError {
    Malformed(&'static str),
    Unimplemented(&'static str),
}

impl fmt::Display for ClipBankError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(msg) => write!(f, "malformed clip bank: {msg}"),
            Self::Unimplemented(name) => write!(f, "unimplemented: {name}"),
        }
    }
}

impl core::error::Error for ClipBankError {}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipBankV1 {
    pub clips: Vec<AnimClip>,
    pub digest: u64,
}

pub fn encode_bank(_bank: &ClipBankV1) -> Result<Vec<u8>, ClipBankError> {
    Err(ClipBankError::Unimplemented("clip_bank::encode_bank"))
}

pub fn decode_bank(_bytes: &[u8]) -> Result<ClipBankV1, ClipBankError> {
    Err(ClipBankError::Unimplemented("clip_bank::decode_bank"))
}
