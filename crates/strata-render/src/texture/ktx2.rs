//! KTX2 runtime header reader and payload validation (`[SPEC-ORG-38]`).

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ktx2Error {
    Parse(String),
    SupercompressionUnsupported,
    EmptyPayload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ktx2HeaderInfo {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub layer_count: u32,
    pub supercompression_scheme: u32,
}

pub fn parse_ktx2_header(_bytes: &[u8]) -> Result<Ktx2HeaderInfo, Ktx2Error> {
    Err(Ktx2Error::Parse("ktx2 reader unimplemented".into()))
}
