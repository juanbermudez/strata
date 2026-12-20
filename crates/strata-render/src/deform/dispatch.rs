//! Pass 0 compute dispatch stub.

use wgpu as g;

pub(crate) fn encode_pass0(_encoder: &mut g::CommandEncoder, jobs_len: usize) -> u32 {
    if jobs_len == 0 {
        return 0;
    }
    0
}
