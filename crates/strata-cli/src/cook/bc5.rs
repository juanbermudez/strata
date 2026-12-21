//! Two independent BC4 lanes, verified against spatial axes rather than each other.

use strata_observe::codes::DiagCode;
use texpresso::Format;

/// Tangent XY uses R and G only. B must be 0 (unused) or 255 (unit Z),
/// and A must be 255. Never discard an authored third or fourth channel.
pub fn normal_xy([x, y, b, a]: [u8; 4]) -> Result<[u8; 4], DiagCode> {
    if !matches!(b, 0 | 255) || a != 255 {
        return Err(DiagCode::ASSET_BC5_CHANNEL);
    }
    Ok([x, y, 0, 255])
}

/// The encoder consumes RGBA with X and Y in bytes zero and one of every texel.
pub(super) fn encode(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut blocks = vec![0; Format::Bc5.compressed_size(width, height)];
    Format::Bc5.compress(rgba, width, height, Default::default(), &mut blocks);
    blocks
}

const WIDTH: usize = 32;
const HEIGHT: usize = 16;

/// Different extents, slopes and biases expose both a lane swap and a constant lane.
pub fn check_encoder() -> Result<(), DiagCode> {
    let mut ramp = Vec::with_capacity(WIDTH * HEIGHT * 4);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            ramp.extend(normal_xy([32 + x as u8 * 6, 68 + y as u8 * 8, 255, 255])?);
        }
    }
    verify_ramp(&encode(&ramp, WIDTH, HEIGHT)).map(|_| ())
}

/// Decode with the pure-Rust BC5 decoder. Rows are R and G, columns are X and Y.
pub fn verify_ramp(blocks: &[u8]) -> Result<[[f64; 2]; 2], DiagCode> {
    if blocks.len() != Format::Bc5.compressed_size(WIDTH, HEIGHT) {
        return Err(DiagCode::ASSET_BC5_CHANNEL);
    }
    let mut decoded = [0; WIDTH * HEIGHT * 4];
    Format::Bc5.decompress(blocks, WIDTH, HEIGHT, &mut decoded);
    let mut correlations = [[0.0; 2]; 2];
    for (lane, row) in correlations.iter_mut().enumerate() {
        let mean = decoded
            .chunks_exact(4)
            .map(|p| f64::from(p[lane]))
            .sum::<f64>()
            / (WIDTH * HEIGHT) as f64;
        let mut variance = 0.0;
        let mut axis_variance = [0.0; 2];
        for (i, pixel) in decoded.chunks_exact(4).enumerate() {
            let delta = f64::from(pixel[lane]) - mean;
            variance += delta * delta;
            let axes = [
                (i % WIDTH) as f64 - (WIDTH - 1) as f64 / 2.0,
                (i / WIDTH) as f64 - (HEIGHT - 1) as f64 / 2.0,
            ];
            for axis in 0..2 {
                row[axis] += delta * axes[axis];
                axis_variance[axis] += axes[axis] * axes[axis];
            }
        }
        if variance == 0.0 {
            return Err(DiagCode::ASSET_BC5_CHANNEL);
        }
        for axis in 0..2 {
            row[axis] /= (variance * axis_variance[axis]).sqrt();
        }
        if row[lane] < 0.99 || row[1 - lane].abs() > 0.1 {
            return Err(DiagCode::ASSET_BC5_CHANNEL);
        }
    }
    Ok(correlations)
}
