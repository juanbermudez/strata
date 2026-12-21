use super::{check_header, split_tail, Input, MeshoptError};

/// Decodes version 1 TRIANGLES into triplets of indices.
pub fn decode_index_buffer(dst: &mut [u32], src: &[u8]) -> Result<(), MeshoptError> {
    let body = check_header(src, 0xe1)?;
    if dst.is_empty() || dst.len() % 3 != 0 {
        return Err(MeshoptError::Malformed);
    }
    let (payload, table) = split_tail(body, 16)?;
    let mut input = Input(payload);
    let codes = input.take(dst.len() / 3)?;
    let data = input;
    let mut state = TriangleState::default();
    for (triangle, &code) in dst.chunks_exact_mut(3).zip(codes) {
        match state.decode(code, table, &mut input) {
            Ok(vertices) => triangle.copy_from_slice(&vertices),
            Err(MeshoptError::Malformed) => {
                check_triangle_framing(codes, data)?;
                return Err(MeshoptError::Malformed);
            }
            Err(error) => return Err(error),
        }
    }
    input.finish()?;
    if table[..14]
        .iter()
        .any(|&aux| aux >> 4 == 15 || aux & 15 == 15)
        || table[14..] != [0, 0]
    {
        return Err(MeshoptError::Malformed);
    }
    Ok(())
}

/// Decodes version 1 INDICES, tracking the two independent delta baselines.
pub fn decode_index_sequence(dst: &mut [u32], src: &[u8]) -> Result<(), MeshoptError> {
    let body = check_header(src, 0xd1)?;
    if dst.is_empty() {
        return Err(MeshoptError::Malformed);
    }
    let (payload, tail) = split_tail(body, 4)?;
    let mut last = [0u32; 2];
    let mut input = Input(payload);
    for index in dst {
        let encoded = read_varint(&mut input)?;
        let baseline = &mut last[(encoded & 1) as usize];
        *baseline = baseline.wrapping_add(unzigzag(encoded >> 1));
        *index = *baseline;
    }
    input.finish()?;
    if tail != [0; 4] {
        return Err(MeshoptError::Malformed);
    }
    Ok(())
}

/// A shortened or extended stream can shift the codeaux table and produce
/// invalid FIFO references. Check the framing independently on that error path.
fn check_triangle_framing(codes: &[u8], mut input: Input<'_>) -> Result<(), MeshoptError> {
    for &code in codes {
        let explicit = if code >= 0xfe {
            let aux = input.byte()?;
            u8::from(code == 0xff) + u8::from(aux >> 4 == 15) + u8::from(aux & 15 == 15)
        } else {
            u8::from(code < 0xf0 && code & 15 == 15)
        };
        for _ in 0..explicit {
            read_varint(&mut input)?;
        }
    }
    input.finish()
}

#[derive(Default)]
struct Fifo<T> {
    entries: [Option<T>; 16],
    offset: usize,
}

impl<T: Copy> Fifo<T> {
    fn push(&mut self, value: T) {
        self.entries[self.offset] = Some(value);
        self.offset = (self.offset + 1) & 15;
    }

    fn back(&self, distance: u8) -> Result<T, MeshoptError> {
        self.entries[(self.offset + 15 - usize::from(distance)) & 15].ok_or(MeshoptError::Malformed)
    }
}

#[derive(Default)]
struct TriangleState {
    edges: Fifo<[u32; 2]>,
    vertices: Fifo<u32>,
    next: u32,
    last: u32,
}

impl TriangleState {
    fn next_vertex(&mut self) -> u32 {
        let vertex = self.next;
        self.next = self.next.wrapping_add(1);
        vertex
    }

    fn explicit_vertex(&mut self, input: &mut Input<'_>) -> Result<u32, MeshoptError> {
        self.last = self.last.wrapping_add(unzigzag(read_varint(input)?));
        Ok(self.last)
    }

    fn decode(
        &mut self,
        code: u8,
        table: &[u8],
        input: &mut Input<'_>,
    ) -> Result<[u32; 3], MeshoptError> {
        let [a, b, c] = if code < 0xf0 {
            let [a, b] = self.edges.back(code >> 4)?;
            let vertex_code = code & 15;
            let c = match vertex_code {
                0 => self.next_vertex(),
                1..=12 => self.vertices.back(vertex_code)?,
                13 | 14 => {
                    let delta = if vertex_code == 13 { u32::MAX } else { 1 };
                    self.last = self.last.wrapping_add(delta);
                    self.last
                }
                _ => self.explicit_vertex(input)?,
            };
            if vertex_code == 0 || vertex_code >= 13 {
                self.vertices.push(c);
            }
            [a, b, c]
        } else {
            let aux = if code < 0xfe {
                let aux = table[usize::from(code & 15)];
                if aux >> 4 == 15 || aux & 15 == 15 {
                    return Err(MeshoptError::Malformed);
                }
                aux
            } else {
                let aux = input.byte()?;
                if aux == 0 {
                    self.next = 0;
                }
                aux
            };
            let modes = [if code == 0xff { 15 } else { 0 }, aux >> 4, aux & 15];
            let mut vertices = [0; 3];
            for (value, mode) in vertices.iter_mut().zip(modes) {
                *value = match mode {
                    0 => self.next_vertex(),
                    15 => self.explicit_vertex(input)?,
                    _ => self.vertices.back(mode - 1)?,
                };
            }
            for (value, mode) in vertices.into_iter().zip(modes) {
                if mode == 0 || mode == 15 {
                    self.vertices.push(value);
                }
            }
            self.edges.push([vertices[1], vertices[0]]);
            vertices
        };
        self.edges.push([c, b]);
        self.edges.push([a, c]);
        Ok([a, b, c])
    }
}

fn read_varint(input: &mut Input<'_>) -> Result<u32, MeshoptError> {
    let mut result = 0;
    for shift in [0, 7, 14, 21, 28] {
        let byte = input.byte()?;
        if shift == 28 && byte > 0x0f {
            return Err(MeshoptError::Malformed);
        }
        result |= u32::from(byte & 127) << shift;
        if byte < 128 {
            break;
        }
    }
    Ok(result)
}

fn unzigzag(value: u32) -> u32 {
    (value >> 1) ^ 0u32.wrapping_sub(value & 1)
}
