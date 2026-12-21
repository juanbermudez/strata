//! Safe scalar decoders and post-filters for `EXT_meshopt_compression`.
//!
//! The codecs and filters follow meshoptimizer v1.3. See LICENSE-THIRD-PARTY.

use crate::error::MeshoptError;

mod filter;
mod index;
mod vertex;

pub use filter::apply_filter;
pub use index::{decode_index_buffer, decode_index_sequence};
pub use vertex::decode_vertex_buffer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshoptFilter {
    None,
    Octahedral,
    Quaternion,
    Exponential,
}

fn check_size(len: usize, count: u32, stride: usize) -> Result<(), MeshoptError> {
    let count = usize::try_from(count).map_err(|_| MeshoptError::Overflow)?;
    let size = count.checked_mul(stride).ok_or(MeshoptError::Overflow)?;
    if count == 0 || len != size {
        return Err(MeshoptError::Malformed);
    }
    Ok(())
}

fn check_header(src: &[u8], header: u8) -> Result<&[u8], MeshoptError> {
    match src.split_first() {
        Some((&actual, body)) if actual == header => Ok(body),
        Some(_) => Err(MeshoptError::UnsupportedCodec),
        None => Err(MeshoptError::Truncated),
    }
}

fn split_tail(body: &[u8], tail_size: usize) -> Result<(&[u8], &[u8]), MeshoptError> {
    let payload_size = body
        .len()
        .checked_sub(tail_size)
        .ok_or(MeshoptError::Truncated)?;
    Ok(body.split_at(payload_size))
}

#[derive(Clone, Copy)]
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], MeshoptError> {
        let (value, rest) = self
            .0
            .split_at_checked(len)
            .ok_or(MeshoptError::Truncated)?;
        self.0 = rest;
        Ok(value)
    }

    fn byte(&mut self) -> Result<u8, MeshoptError> {
        Ok(self.take(1)?[0])
    }

    fn finish(self) -> Result<(), MeshoptError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(MeshoptError::TrailingBytes)
        }
    }
}
