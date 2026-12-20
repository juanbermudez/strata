//! Checked little-endian `STR2` container reader.

use crate::error::Str2Error;
use crate::str2::{ReadProfile, Str2Mesh};

pub fn read_str2(_bytes: &[u8], _profile: ReadProfile) -> Result<Str2Mesh, Str2Error> {
    Err(Str2Error::Unimplemented("read_str2"))
}
