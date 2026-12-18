use strata_net::wire::CompactInput8B;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedInputBatch {
    pub tick: u32,
    pub inputs: Vec<(u16, CompactInput8B)>,
    pub tag: [u8; 16],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeError {
    ForgedBatch,
    BadFormat,
}

impl SealedInputBatch {
    pub fn verify_and_open(&self, _edge_key: &[u8; 32]) -> Result<&[(u16, CompactInput8B)], EdgeError> {
        Err(EdgeError::ForgedBatch)
    }
}

#[derive(Clone, Debug, Default)]
pub struct EdgeSimulcastSplitter {
    pub max_seats: usize,
}
