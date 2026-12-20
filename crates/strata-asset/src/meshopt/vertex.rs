use super::{check_header, check_size, split_tail, Input, MeshoptError};

const GROUP_SIZE: usize = 16;
const MAX_STRIDE: usize = 256;

/// Decodes version 0 ATTRIBUTES into count interleaved elements.
pub fn decode_vertex_buffer(
    dst: &mut [u8],
    count: u32,
    stride: u32,
    src: &[u8],
) -> Result<(), MeshoptError> {
    let body = check_header(src, 0xa0)?;
    let stride = stride as usize;
    if stride == 0 || stride > MAX_STRIDE || stride % 4 != 0 {
        return Err(MeshoptError::InvalidStride);
    }
    check_size(dst.len(), count, stride)?;
    let (payload, tail) = split_tail(body, stride.max(32))?;

    let block_count = ((8192 / stride) & !(GROUP_SIZE - 1)).min(256);
    let mut input = Input(payload);
    let mut last = [0; MAX_STRIDE];
    let last = &mut last[..stride];
    last.copy_from_slice(&tail[tail.len() - stride..]);

    for block in dst.chunks_mut(block_count * stride) {
        let groups = (block.len() / stride).div_ceil(GROUP_SIZE);
        for (lane, previous) in last.iter_mut().enumerate() {
            let headers = input.take(groups.div_ceil(4))?;
            let mut vertices = block[lane..].iter_mut().step_by(stride);
            for group in 0..groups {
                let mode = (headers[group / 4] >> (2 * (group % 4))) & 3;
                for encoded in decode_group(&mut input, mode)? {
                    if let Some(value) = vertices.next() {
                        let delta = (encoded >> 1) ^ 0u8.wrapping_sub(encoded & 1);
                        *previous = previous.wrapping_add(delta);
                        *value = *previous;
                    }
                }
            }
        }
    }

    input.finish()
}

fn decode_group(input: &mut Input<'_>, mode: u8) -> Result<[u8; GROUP_SIZE], MeshoptError> {
    let mut deltas = [0; GROUP_SIZE];
    match mode {
        0 => {}
        1 | 2 => {
            let bits = 2 * usize::from(mode);
            let per_byte = 8 / bits;
            let sentinel = (1 << bits) - 1;
            let packed = input.take(GROUP_SIZE / per_byte)?;
            for (index, delta) in deltas.iter_mut().enumerate() {
                let shift = 8 - bits * (index % per_byte + 1);
                let value = (packed[index / per_byte] >> shift) & sentinel;
                *delta = if value == sentinel {
                    input.byte()?
                } else {
                    value
                };
            }
        }
        _ => deltas.copy_from_slice(input.take(GROUP_SIZE)?),
    }
    Ok(deltas)
}
