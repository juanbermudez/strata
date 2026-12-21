use strata_core::math::sqrt_f32;

use super::{check_size, MeshoptError, MeshoptFilter};

/// Applies the post-filter in place to a decoded little-endian attribute stream.
///
/// The exponential filter accepts normal IEEE-754 scale factors, including
/// exponents below -100 that gltfpack emits after accounting for mantissa bits.
pub fn apply_filter(
    filter: MeshoptFilter,
    data: &mut [u8],
    count: u32,
    stride: u32,
) -> Result<(), MeshoptError> {
    let valid_stride = match filter {
        MeshoptFilter::None => stride > 0,
        MeshoptFilter::Octahedral => matches!(stride, 4 | 8),
        MeshoptFilter::Quaternion => stride == 8,
        MeshoptFilter::Exponential => stride > 0 && stride % 4 == 0,
    };
    if !valid_stride {
        return Err(MeshoptError::InvalidStride);
    }
    check_size(data.len(), count, stride as usize)?;

    match filter {
        MeshoptFilter::None => {}
        MeshoptFilter::Octahedral if stride == 4 => {
            for item in data.chunks_exact_mut(4) {
                let [x, y, one] = [item[0], item[1], item[2]].map(|value| i16::from(value as i8));
                for (byte, value) in item.iter_mut().zip(octahedral(x, y, one, 127.0)?) {
                    *byte = value as u8;
                }
            }
        }
        MeshoptFilter::Octahedral => {
            for item in data.chunks_exact_mut(8) {
                let [x, y, one, _] = read_components(item);
                let normal = octahedral(x, y, one, 32767.0)?;
                for (word, value) in item.chunks_exact_mut(2).zip(normal) {
                    word.copy_from_slice(&value.to_le_bytes());
                }
            }
        }
        MeshoptFilter::Quaternion => {
            for item in data.chunks_exact_mut(8) {
                let rotation = quaternion(read_components(item))?;
                for (word, value) in item.chunks_exact_mut(2).zip(rotation) {
                    word.copy_from_slice(&value.to_le_bytes());
                }
            }
        }
        MeshoptFilter::Exponential => {
            for word in data.chunks_exact_mut(4) {
                let [lo, mid, hi, exponent] = [word[0], word[1], word[2], word[3]];
                let exponent = i32::from(exponent as i8);
                if exponent < -126 {
                    return Err(MeshoptError::Malformed);
                }
                let mantissa = i32::from_le_bytes([lo, mid, hi, (hi as i8 >> 7) as u8]);
                let power = f32::from_bits(((exponent + 127) as u32) << 23);
                word.copy_from_slice(&(power * mantissa as f32).to_le_bytes());
            }
        }
    }

    Ok(())
}

fn read_components(item: &[u8]) -> [i16; 4] {
    core::array::from_fn(|index| i16::from_le_bytes([item[index * 2], item[index * 2 + 1]]))
}

fn valid_snorm(scale: i16, values: &[i16]) -> bool {
    scale > 0
        && (scale as u16 + 1).is_power_of_two()
        && values
            .iter()
            .all(|&value| (-scale..=scale).contains(&value))
}

fn octahedral(x: i16, y: i16, one: i16, max: f32) -> Result<[i16; 3], MeshoptError> {
    if !valid_snorm(one, &[x, y]) {
        return Err(MeshoptError::Malformed);
    }
    let mut x = f32::from(x);
    let mut y = f32::from(y);
    let z = f32::from(one) - x.abs() - y.abs();
    let fold = z.min(0.0);
    x += if x >= 0.0 { fold } else { -fold };
    y += if y >= 0.0 { fold } else { -fold };
    let scale = max / filter_sqrt(x * x + y * y + z * z);
    Ok([x, y, z].map(|component| round_component(component, scale)))
}

fn quaternion([x, y, z, packed]: [i16; 4]) -> Result<[i16; 4], MeshoptError> {
    let one = packed | 3;
    if one < 7 || !valid_snorm(one, &[x, y, z]) {
        return Err(MeshoptError::Malformed);
    }
    let s = f32::from(one);
    let [x, y, z] = [x, y, z].map(f32::from);
    let w = filter_sqrt((s * s * 2.0 - x * x - y * y - z * z).max(0.0));
    let scale = (32767.0 / core::f32::consts::SQRT_2) / s;
    let largest = (packed & 3) as usize;
    let mut result = [0; 4];
    for (index, component) in [w, x, y, z].into_iter().enumerate() {
        result[(largest + index) & 3] = round_component(component, scale);
    }
    Ok(result)
}

fn round_component(component: f32, scale: f32) -> i16 {
    let bias = if component >= 0.0 { 0.5 } else { -0.5 };
    (component * scale + bias) as i16
}

/// Corrects the scalar Newton estimate to the nearest f32, as with sqrtf.
/// Positive filter radicands are normal integers and cannot tie at a midpoint.
fn filter_sqrt(value: f32) -> f32 {
    let estimate = sqrt_f32(value);
    if value == 0.0 {
        return estimate;
    }
    let target = f64::from(value);
    let center = f64::from(estimate);
    let bits = estimate.to_bits();
    let neighbor_bits = if center * center > target {
        bits - 1
    } else {
        bits + 1
    };
    let neighbor = f32::from_bits(neighbor_bits);
    let midpoint = (center + f64::from(neighbor)) * 0.5;
    if (target > midpoint * midpoint) == (neighbor > estimate) {
        neighbor
    } else {
        estimate
    }
}
