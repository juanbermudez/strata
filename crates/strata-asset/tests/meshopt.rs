//! Fixtures extracted directly from EXT buffer views written by gltfpack 1.3.
//! The extraction used `gltfpack -i input.gltf -o packed.gltf -cc -ce ext -af 0`,
//! with `-vn 16` added for oct16. The input was a 17×17 grid with varying
//! normals, a line list, and a nine-key rotation and translation animation.
//! Digests come from meshoptimizer v1.3 compiled with MESHOPTIMIZER_NO_SIMD
//! and floating-point contraction disabled. Index digests use little-endian u32s.

use strata_asset::{
    apply_filter, decode_index_buffer, decode_index_sequence, decode_vertex_buffer, AssetCode,
    MeshoptError, MeshoptFilter,
};
use strata_core::Pcg32;

#[derive(Clone, Copy)]
enum Mode {
    Attributes { stride: u32, filter: MeshoptFilter },
    Triangles,
    Indices,
}

struct Fixture {
    name: &'static str,
    hex: &'static str,
    mode: Mode,
    count: u32,
    digest: &'static str,
}

macro_rules! fixture {
    ($name:literal, $count:literal, $mode:expr, $digest:literal) => {
        Fixture {
            name: $name,
            hex: include_str!(concat!("fixtures/meshopt/", $name, ".hex")),
            mode: $mode,
            count: $count,
            digest: $digest,
        }
    };
    ($name:literal, $count:literal, $stride:literal, $filter:ident, $digest:literal) => {
        fixture!(
            $name,
            $count,
            Mode::Attributes {
                stride: $stride,
                filter: MeshoptFilter::$filter
            },
            $digest
        )
    };
}

const FIXTURES: &[Fixture] = &[
    fixture!(
        "positions",
        323,
        8,
        None,
        "10e8fa740ea347916b4097513d6303dcc07ee4af961b450cbe38df69419c0d7c"
    ),
    fixture!(
        "triangles",
        1536,
        Mode::Triangles,
        "078bb37628671f89a11b15c66551dcd627b9cf737edde4ba275e60fcc244b0ff"
    ),
    fixture!(
        "sequence",
        34,
        Mode::Indices,
        "19931783bb348f67dcb551ffdd30747887b59a3257253e286cf91fbb656dd6b0"
    ),
    fixture!(
        "oct8",
        289,
        4,
        Octahedral,
        "0a99e8fbb6b1650fc7093d012b9df9cbb928ba93a67aad64c0736e79478e1020"
    ),
    fixture!(
        "oct16",
        289,
        8,
        Octahedral,
        "e512da06921b095e17803f8b04ba8f3f06144d4e998a6a354d8c05937ee3feab"
    ),
    fixture!(
        "clip-times",
        9,
        4,
        None,
        "213d3aaf71b02c79569943046588d5ee66afceae4b7ffceb22f1a36f54615a17"
    ),
    fixture!(
        "clip-rotations",
        9,
        8,
        Quaternion,
        "3477573c717c2db94805a63b9b608401bd7f2f9dec25abcd9a2aee85bb641645"
    ),
    fixture!(
        "clip-translations",
        9,
        12,
        Exponential,
        "dae78d2c8a9f95a2f0a79bdcf8a36ff4b25318b04ba1020f4923c2ab6af6f298"
    ),
];

impl Fixture {
    fn compressed(&self) -> Vec<u8> {
        let text: String = self.hex.split_ascii_whitespace().collect();
        assert_eq!(text.len() % 2, 0);
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn decode(&self, src: &[u8]) -> Result<Vec<u8>, MeshoptError> {
        match self.mode {
            Mode::Attributes { stride, filter } => {
                let mut dst = vec![0; (self.count * stride) as usize];
                decode_vertex_buffer(&mut dst, self.count, stride, src)?;
                apply_filter(filter, &mut dst, self.count, stride)?;
                Ok(dst)
            }
            Mode::Triangles | Mode::Indices => {
                let mut dst = vec![0; self.count as usize];
                match self.mode {
                    Mode::Triangles => decode_index_buffer(&mut dst, src)?,
                    _ => decode_index_sequence(&mut dst, src)?,
                }
                Ok(dst.into_iter().flat_map(u32::to_le_bytes).collect())
            }
        }
    }
}

#[test]
fn gltfpack_1_3_digests() {
    assert_eq!(
        sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    for fixture in FIXTURES {
        let compressed = fixture.compressed();
        let header = match fixture.mode {
            Mode::Attributes { .. } => 0xa0,
            Mode::Triangles => 0xe1,
            Mode::Indices => 0xd1,
        };
        assert_eq!(compressed[0], header, "{}", fixture.name);
        let decoded = fixture.decode(&compressed).unwrap();
        let digest = sha256(&decoded);
        assert_eq!(digest, fixture.digest, "{}", fixture.name);
        println!("{} {} {digest}", std::env::consts::ARCH, fixture.name);
    }
}

#[test]
fn rejects_wrong_headers_and_bad_framing() {
    use MeshoptError::*;
    for fixture in FIXTURES {
        let mut src = fixture.compressed();
        let header = src[0];
        for rejected in [0xa1, 0xe0, 0xe2, 0xd0, 0xd2, 0] {
            src[0] = rejected;
            assert_eq!(
                fixture.decode(&src),
                Err(UnsupportedCodec),
                "{}",
                fixture.name
            );
            assert_eq!(UnsupportedCodec.code(), AssetCode::Codec);
        }
        src[0] = header;
        for length in [0, 1, src.len() / 2, src.len() - 1] {
            assert_eq!(
                fixture.decode(&src[..length]),
                Err(Truncated),
                "{} at {length} bytes",
                fixture.name
            );
        }
        src.push(0xff);
        assert_eq!(fixture.decode(&src), Err(TrailingBytes), "{}", fixture.name);
    }
}

#[test]
fn rejects_bad_destination_shapes_and_filter_data() {
    use MeshoptError::*;
    let positions = FIXTURES[0].compressed();
    for stride in [0, 1, 6, 257, 260, u32::MAX] {
        assert_eq!(
            decode_vertex_buffer(&mut [], 0, stride, &positions),
            Err(InvalidStride)
        );
    }
    assert_eq!(
        decode_vertex_buffer(&mut [], 0, 8, &positions),
        Err(Malformed)
    );
    assert_eq!(
        decode_vertex_buffer(&mut [0; 7], 1, 8, &positions),
        Err(Malformed)
    );
    assert_eq!(
        decode_index_buffer(&mut [0; 4], &FIXTURES[1].compressed()),
        Err(Malformed)
    );
    assert_eq!(
        decode_index_sequence(&mut [], &FIXTURES[2].compressed()),
        Err(Malformed)
    );

    for (filter, stride) in [
        (MeshoptFilter::None, 0),
        (MeshoptFilter::Octahedral, 5),
        (MeshoptFilter::Octahedral, 12),
        (MeshoptFilter::Quaternion, 4),
        (MeshoptFilter::Exponential, 0),
        (MeshoptFilter::Exponential, 6),
    ] {
        assert_eq!(
            apply_filter(filter, &mut [0; 8], 1, stride),
            Err(InvalidStride)
        );
    }

    let mut bytes = [0xff, 3, 4, 7];
    assert_eq!(apply_filter(MeshoptFilter::None, &mut bytes, 1, 4), Ok(()));
    assert_eq!(bytes, [0xff, 3, 4, 7]);
    assert_eq!(
        apply_filter(MeshoptFilter::None, &mut bytes, 2, 4),
        Err(Malformed)
    );
    assert_eq!(
        apply_filter(MeshoptFilter::Octahedral, &mut bytes, 1, 4),
        Err(Malformed)
    );
    assert_eq!(
        apply_filter(MeshoptFilter::Quaternion, &mut [0; 8], 1, 8),
        Err(Malformed)
    );
    assert_eq!(
        apply_filter(MeshoptFilter::Exponential, &mut [0, 0, 0, 0x80], 1, 4),
        Err(Malformed)
    );
}

#[test]
fn triangle_restart_and_delta_paths() {
    let mut src = vec![
        0xe1, 0xf0, 0x0f, 0x0d, 0x0e, 0xfe, 0xff, 0x01, 0xfc, 20, 0, 0xff, 20, 1, 2,
    ];
    src.extend([
        0, 0x76, 0x87, 0x56, 0x67, 0x78, 0xa9, 0x86, 0x65, 0x89, 0x68, 0x98, 1, 0x69, 0, 0,
    ]);
    let mut dst = [0; 24];
    decode_index_buffer(&mut dst, &src).unwrap();
    assert_eq!(
        dst,
        [0, 1, 2, 0, 2, 10, 0, 10, 9, 0, 9, 10, 0, 1, 2, 20, 19, 20, 20, 20, 19, 3, 4, 20]
    );

    src[1] = 0;
    assert_eq!(
        decode_index_buffer(&mut dst, &src),
        Err(MeshoptError::Malformed)
    );
}

#[test]
fn sequence_uses_both_baselines_and_checks_varints() {
    let mut dst = [0; 4];
    decode_index_sequence(&mut dst, &[0xd1, 4, 0x81, 1, 2, 7, 0, 0, 0, 0]).unwrap();
    assert_eq!(dst, [1, 32, 0, 30]);

    for invalid in [0x10, 0x80] {
        let src = [0xd1, 0xff, 0xff, 0xff, 0xff, invalid, 0, 0, 0, 0];
        assert_eq!(
            decode_index_sequence(&mut dst[..1], &src),
            Err(MeshoptError::Malformed)
        );
    }
    assert_eq!(
        decode_index_sequence(&mut dst[..1], &[0xd1, 0x80, 0, 0, 0, 0]),
        Err(MeshoptError::Truncated)
    );
    assert_eq!(
        decode_index_sequence(&mut dst[..1], &[0xd1, 0, 0, 1, 0, 0]),
        Err(MeshoptError::Malformed)
    );
}

#[test]
fn pcg32_mutation_sweep() {
    const MUTATIONS: usize = 10_000;
    let fixtures: Vec<_> = FIXTURES.iter().map(Fixture::compressed).collect();
    let mut rng = Pcg32::new(0x5cb1_ac92, 0x61);
    for iteration in 0..MUTATIONS {
        let index = iteration % FIXTURES.len();
        let mut src = fixtures[index].clone();
        let offset = rng.next_u32() as usize % src.len();
        if rng.next_u32() & 1 == 0 {
            src.truncate(offset);
        } else {
            src[offset] ^= 1 << (rng.next_u32() % 8);
        }
        drop(FIXTURES[index].decode(&src));
    }
    println!("{} {MUTATIONS} mutations, 0 panics", std::env::consts::ARCH);
}

fn sha256(bytes: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut padded = bytes.to_vec();
    padded.push(0x80);
    padded.resize((padded.len() + 8).next_multiple_of(64) - 8, 0);
    padded.extend_from_slice(&(bytes.len() as u64 * 8).to_be_bytes());
    for block in padded.chunks_exact(64) {
        let mut words = [0u32; 64];
        for (word, chunk) in words.iter_mut().zip(block.chunks_exact(4)) {
            *word = u32::from_be_bytes(chunk.try_into().unwrap());
        }
        for i in 16..64 {
            let x = words[i - 15];
            let y = words[i - 2];
            let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
            let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
            words[i] = words[i - 16]
                .wrapping_add(s0)
                .wrapping_add(words[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for (word, constant) in words.into_iter().zip(K) {
            let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(sum1)
                .wrapping_add(choose)
                .wrapping_add(constant)
                .wrapping_add(word);
            let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = sum0.wrapping_add(majority);
            [a, b, c, d, e, f, g, h] = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}
