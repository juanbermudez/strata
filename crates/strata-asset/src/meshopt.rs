//! Safe `#![no_std]` scalar `EXT_meshopt_compression` decoder interface.

use crate::error::MeshoptError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshoptFilter {
    None,
    Octahedral,
    Quaternion,
    Exponential,
}

pub fn decode_vertex_buffer(
    _dst: &mut [u8],
    _count: u32,
    _stride: u32,
    _src: &[u8],
) -> Result<(), MeshoptError> {
    Err(MeshoptError::Unimplemented("decode_vertex_buffer"))
}

pub fn decode_index_buffer(_dst: &mut [u32], _src: &[u8]) -> Result<(), MeshoptError> {
    Err(MeshoptError::Unimplemented("decode_index_buffer"))
}

pub fn decode_index_sequence(_dst: &mut [u32], _src: &[u8]) -> Result<(), MeshoptError> {
    Err(MeshoptError::Unimplemented("decode_index_sequence"))
}

pub fn apply_filter(
    _filter: MeshoptFilter,
    _data: &mut [u8],
    _count: u32,
    _stride: u32,
) -> Result<(), MeshoptError> {
    Err(MeshoptError::Unimplemented("apply_filter"))
}
