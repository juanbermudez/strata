//! Scalar CPU reference deformer oracle matching `deform.wgsl`.

use alloc::vec::Vec;

use crate::abi::{LodRange48B, MorphDelta16B, MorphTargetScale16B, Vertex44B};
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

pub fn deform_lod(
    _input: &DeformInput<'_>,
    _out: &mut Vec<Vertex44B>,
) -> Result<DeformReport, DeformError> {
    Err(DeformError::Unimplemented("deform_lod"))
}
