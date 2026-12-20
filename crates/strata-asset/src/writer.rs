//! Deterministic `STR2` container writer.

use alloc::vec::Vec;

use crate::abi::Str2DirEntry32B;
use crate::error::Str2Error;
use crate::str2::Str2Mesh;

#[derive(Clone, Debug, Default)]
pub struct Str2Writer {
    sections: Vec<(Str2DirEntry32B, Vec<u8>)>,
}

impl Str2Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_raw(&mut self, semantic: u32, stride: u16, count: u32, payload: Vec<u8>) {
        self.sections.push((
            Str2DirEntry32B {
                semantic,
                codec: 0,
                stride,
                count,
                decoded_len: payload.len() as u32,
                offset: 0,
                stored_len: payload.len() as u64,
            },
            payload,
        ));
    }

    pub fn finish(&self, _kind: u16) -> Result<Vec<u8>, Str2Error> {
        Err(Str2Error::Unimplemented("Str2Writer::finish"))
    }

    pub fn encode_mesh(_mesh: &Str2Mesh) -> Result<Vec<u8>, Str2Error> {
        Err(Str2Error::Unimplemented("Str2Writer::encode_mesh"))
    }
}
