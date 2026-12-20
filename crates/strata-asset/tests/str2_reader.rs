use bytemuck::{bytes_of, pod_read_unaligned, Pod, Zeroable};
use strata_asset::*;
use strata_core::rng::Pcg32;

fn rigid_mesh() -> Str2Mesh {
    Str2Mesh {
        kind: STR2_KIND_RIGID_MESH,
        vertices: vec![Vertex44B::zeroed(); 3],
        indices: vec![0, 1, 2],
        lods: vec![LodRange48B {
            vertex_count: 3,
            index_count: 3,
            ..LodRange48B::zeroed()
        }],
        submeshes: vec![Submesh16B {
            index_count: 3,
            ..Submesh16B::zeroed()
        }],
        materials: vec![MaterialRef48B::zeroed()],
        ..Str2Mesh::default()
    }
}

fn deformable_mesh() -> Str2Mesh {
    Str2Mesh {
        kind: STR2_KIND_DEFORMABLE_MESH,
        influences: vec![0, 255, 0, 255, 0, 255],
        influence_words: 2,
        joints: vec![SkelJoint64B {
            parent: NO_PARENT,
            name_len: 4,
            ..SkelJoint64B::zeroed()
        }],
        inverse_binds: vec![Ibind48B::zeroed()],
        names: b"root".to_vec(),
        joint_bounds: vec![JointBounds32B::zeroed()],
        rig_contract_ref: Some(RigContractRef64B::zeroed()),
        ..rigid_mesh()
    }
}

fn rigid_bytes() -> Vec<u8> {
    Str2Writer::encode_mesh(&rigid_mesh()).unwrap()
}

fn directory_offset(bytes: &[u8]) -> usize {
    u64::from_le_bytes(bytes[24..32].try_into().unwrap()) as usize
}

fn entry_position(bytes: &[u8], semantic: u32) -> usize {
    let dir = directory_offset(bytes);
    dir + 32
        * bytes[dir..]
            .chunks_exact(32)
            .position(|entry| entry[..4] == semantic.to_le_bytes())
            .unwrap()
}

fn section_offset(bytes: &[u8], semantic: u32) -> usize {
    let start = entry_position(bytes, semantic) + 16;
    u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap()) as usize
}

fn patch(bytes: &mut [u8], offset: usize, value: impl AsRef<[u8]>) {
    let value = value.as_ref();
    bytes[offset..offset + value.len()].copy_from_slice(value);
}

fn expect_error(bytes: &[u8], expected: AssetCode) {
    let error = read_str2(bytes, ReadProfile::Web).unwrap_err();
    assert_eq!(error.code(), expected, "{error}");
}

struct Chunk {
    semantic: u32,
    codec: u16,
    count: u32,
    bytes: Vec<u8>,
}

impl Chunk {
    fn raw<T: Pod>(semantic: u32, records: &[T]) -> Self {
        let mut bytes = Vec::new();
        for record in records {
            bytes.extend_from_slice(bytes_of(record));
        }
        Self {
            semantic,
            codec: 0,
            count: records.len() as u32,
            bytes,
        }
    }

    fn encoded(semantic: u32, count: u32, codec: u8, filter: u8) -> Self {
        Self {
            semantic,
            codec: Str2DirEntry32B::pack_codec(codec, filter),
            count,
            bytes: vec![0],
        }
    }
}

fn build_file(kind: u16, chunks: &[Chunk]) -> Vec<u8> {
    let mut bytes = vec![0; 32];
    let mut directory = Vec::new();
    for chunk in chunks {
        bytes.resize(bytes.len().next_multiple_of(16), 0);
        let offset = bytes.len() as u64;
        bytes.extend_from_slice(&chunk.bytes);
        let stride = strata_asset::sections::section_spec(chunk.semantic)
            .unwrap()
            .stride;
        directory.push(Str2DirEntry32B {
            semantic: chunk.semantic,
            codec: chunk.codec,
            stride,
            count: chunk.count,
            decoded_len: chunk.count * u32::from(stride),
            offset,
            stored_len: chunk.bytes.len() as u64,
        });
    }
    bytes.resize(bytes.len().next_multiple_of(16), 0);
    let dir_offset = bytes.len() as u64;
    for entry in directory {
        bytes.extend_from_slice(bytes_of(&entry));
    }
    let header = Str2Header32B {
        magic: STR2_MAGIC,
        version: STR2_VERSION,
        kind,
        flags: 0,
        section_count: chunks.len() as u32,
        file_len: bytes.len() as u64,
        dir_offset,
    };
    patch(&mut bytes, 0, bytes_of(&header));
    bytes
}

fn geometry_chunks() -> Vec<Chunk> {
    let mesh = rigid_mesh();
    vec![
        Chunk::raw(FOURCC_IDX4, &mesh.indices),
        Chunk::raw(FOURCC_LODS, &mesh.lods),
        Chunk::raw(FOURCC_SUBM, &mesh.submeshes),
        Chunk::raw(FOURCC_MATR, &mesh.materials),
    ]
}

#[test]
fn reads_unaligned_slices() {
    let mesh = deformable_mesh();
    let canonical = Str2Writer::encode_mesh(&mesh).unwrap();
    let mut buffer = vec![0; canonical.len() + 6];
    for offset in 1..=3 {
        let slice = &mut buffer[offset..offset + canonical.len()];
        slice.copy_from_slice(&canonical);
        assert_eq!(read_str2(slice, ReadProfile::Web).unwrap(), mesh);
        assert_eq!(read_str2(slice, ReadProfile::Native).unwrap(), mesh);
    }
}

#[test]
fn validates_header_in_order() {
    let mut bytes = rigid_bytes();
    expect_error(&bytes[..31], AssetCode::FileLen);
    patch(&mut bytes, 0, b"BAD!");
    patch(&mut bytes, 4, 2_u16.to_le_bytes());
    patch(&mut bytes, 6, 8_u16.to_le_bytes());
    patch(&mut bytes, 8, 1_u32.to_le_bytes());
    patch(&mut bytes, 16, 32_u64.to_le_bytes());

    expect_error(&bytes, AssetCode::Magic);
    patch(&mut bytes, 0, b"STR2");
    expect_error(&bytes, AssetCode::Version);
    patch(&mut bytes, 4, 1_u16.to_le_bytes());
    expect_error(&bytes, AssetCode::Version);
    patch(&mut bytes, 6, STR2_KIND_RIGID_MESH.to_le_bytes());
    expect_error(&bytes, AssetCode::Flags);
    patch(&mut bytes, 8, 0_u32.to_le_bytes());
    expect_error(&bytes, AssetCode::FileLen);
}

#[test]
fn rejects_invalid_directory_ranges() {
    let original = rigid_bytes();
    let mut bytes = original.clone();
    patch(&mut bytes, 12, 65_u32.to_le_bytes());
    expect_error(&bytes, AssetCode::DirBounds);

    for offset in [16, 33, u64::MAX - 15, original.len() as u64] {
        bytes.copy_from_slice(&original);
        patch(&mut bytes, 24, offset.to_le_bytes());
        expect_error(&bytes, AssetCode::DirBounds);
    }
}

#[test]
fn validates_entry_fields_in_order() {
    let mut bytes = rigid_bytes();
    let pos = entry_position(&bytes, FOURCC_VTX4);
    patch(&mut bytes, pos + 16, 33_u64.to_le_bytes());
    patch(&mut bytes, pos + 24, u64::MAX.to_le_bytes());
    patch(&mut bytes, pos, b"NONE");
    patch(&mut bytes, pos + 6, 48_u16.to_le_bytes());
    patch(&mut bytes, pos + 8, u32::MAX.to_le_bytes());
    patch(
        &mut bytes,
        pos + 4,
        u16::from(CODEC_MESHOPT_INDEX).to_le_bytes(),
    );

    expect_error(&bytes, AssetCode::Align);
    patch(&mut bytes, pos + 16, 32_u64.to_le_bytes());
    expect_error(&bytes, AssetCode::DirBounds);
    patch(&mut bytes, pos + 24, 16_u64.to_le_bytes());
    expect_error(&bytes, AssetCode::Semantic);
    patch(&mut bytes, pos, b"VTX4");
    expect_error(&bytes, AssetCode::StrideCount);
    patch(&mut bytes, pos + 6, 44_u16.to_le_bytes());
    expect_error(&bytes, AssetCode::StrideCount);
    patch(&mut bytes, pos + 8, 3_u32.to_le_bytes());
    expect_error(&bytes, AssetCode::Codec);
    patch(&mut bytes, pos + 4, 0_u16.to_le_bytes());
    expect_error(&bytes, AssetCode::StrideCount);
}

#[test]
fn rejects_overlapping_sections_and_directory() {
    let original = rigid_bytes();
    let pos = entry_position(&original, FOURCC_IDX4);
    for overlap in [32, directory_offset(&original) as u64] {
        let mut bytes = original.clone();
        patch(&mut bytes, pos + 16, overlap.to_le_bytes());
        expect_error(&bytes, AssetCode::Overlap);
    }
}

#[test]
fn concatenates_chunks_in_directory_order() {
    let mesh = rigid_mesh();
    let chunks = [
        Chunk::raw(FOURCC_VTX4, &mesh.vertices),
        Chunk::raw(FOURCC_IDX4, &[2_u32]),
        Chunk::raw(FOURCC_IDX4, &[0_u32, 1]),
        Chunk::raw(FOURCC_LODS, &mesh.lods),
        Chunk::raw(FOURCC_SUBM, &mesh.submeshes),
        Chunk::raw(FOURCC_MATR, &mesh.materials),
    ];
    let mut bytes = build_file(STR2_KIND_RIGID_MESH, &chunks);
    let pos = entry_position(&bytes, FOURCC_IDX4);
    let mut first = [0; 32];
    first.copy_from_slice(&bytes[pos..pos + 32]);
    bytes.copy_within(pos + 32..pos + 64, pos);
    patch(&mut bytes, pos + 32, first);
    assert_eq!(
        read_str2(&bytes, ReadProfile::Web).unwrap().indices,
        [0, 1, 2]
    );

    let [vertex, first, second, lod, submesh, material] = chunks;
    let reordered = [vertex, first, lod, second, submesh, material];
    expect_error(
        &build_file(STR2_KIND_RIGID_MESH, &reordered),
        AssetCode::SectionSet,
    );
}

#[test]
fn enforces_required_and_conditional_sections() {
    let mesh = rigid_mesh();
    let mut chunks = geometry_chunks();
    expect_error(&build_file(2, &chunks), AssetCode::SectionSet);

    chunks.push(Chunk::raw(FOURCC_VTX4, &mesh.vertices));
    chunks.push(Chunk::raw(FOURCC_QVTX, &[QVtx24B::zeroed()]));
    chunks.push(Chunk::raw(FOURCC_QSCL, &[QScale48B::zeroed()]));
    expect_error(&build_file(2, &chunks), AssetCode::SectionSet);

    chunks.pop().unwrap();
    chunks.remove(4);
    expect_error(&build_file(2, &chunks), AssetCode::SectionSet);

    let mut bytes = rigid_bytes();
    let material = section_offset(&bytes, FOURCC_MATR);
    patch(&mut bytes, material, 1_u32.to_le_bytes());
    expect_error(&bytes, AssetCode::SectionSet);

    let deformable = Str2Writer::encode_mesh(&deformable_mesh()).unwrap();
    let dir = directory_offset(&deformable);
    let mut chunks: Vec<_> = deformable[dir..]
        .chunks_exact(32)
        .map(|entry| {
            let entry: Str2DirEntry32B = pod_read_unaligned(entry);
            let offset = entry.offset as usize;
            Chunk {
                semantic: entry.semantic,
                codec: entry.codec,
                count: entry.count,
                bytes: deformable[offset..offset + entry.stored_len as usize].to_vec(),
            }
        })
        .collect();
    for replacement in [
        FOURCC_SK12,
        FOURCC_CLKR,
        FOURCC_CORR,
        FOURCC_CRJT,
        FOURCC_MSPN,
        FOURCC_MDLT,
        FOURCC_MSCL,
    ] {
        chunks.push(Chunk::raw::<u8>(replacement, &[]));
        expect_error(&build_file(1, &chunks), AssetCode::SectionSet);
        chunks.pop().unwrap();
    }
    chunks.retain(|chunk| chunk.semantic != FOURCC_SKN8);
    expect_error(&build_file(1, &chunks), AssetCode::SectionSet);

    let anim_chunks = [
        Chunk::raw(FOURCC_SKEL, &mesh.joints),
        Chunk::raw(FOURCC_NAMS, &mesh.names),
        Chunk::raw(FOURCC_RGCT, &[RigContractRef64B::zeroed()]),
    ];
    expect_error(&build_file(3, &anim_chunks), AssetCode::SectionSet);
}

#[test]
fn splits_codec_and_filter_and_enforces_profile() {
    let mut chunks = geometry_chunks();
    chunks.push(Chunk::encoded(
        FOURCC_VTX4,
        3,
        CODEC_MESHOPT_VERTEX,
        FILTER_EXPONENTIAL,
    ));
    let mut bytes = build_file(STR2_KIND_RIGID_MESH, &chunks);
    let vertex = entry_position(&bytes, FOURCC_VTX4);
    patch(&mut bytes, vertex + 16, 32_u64.to_le_bytes());
    expect_error(&bytes, AssetCode::Overlap);

    for (codec, filter) in [(CODEC_RAW, FILTER_EXPONENTIAL), (CODEC_MESHOPT_VERTEX, 4)] {
        patch(&mut bytes, vertex + 4, [codec, filter]);
        expect_error(&bytes, AssetCode::Codec);
    }

    let chunks = [
        Chunk::raw(
            FOURCC_SKEL,
            &[SkelJoint64B {
                parent: NO_PARENT,
                ..SkelJoint64B::zeroed()
            }],
        ),
        Chunk::encoded(FOURCC_NAMS, 16, CODEC_ZSTD_NATIVE, FILTER_NONE),
        Chunk::raw(FOURCC_RGCT, &[RigContractRef64B::zeroed()]),
        Chunk::raw(FOURCC_CLIP, b"CLP1\0\0\0\0"),
    ];
    let mut bytes = build_file(STR2_KIND_ANIM_BANK, &chunks);
    expect_error(&bytes, AssetCode::Codec);
    assert_eq!(
        read_str2(&bytes, ReadProfile::Native).unwrap_err().code(),
        AssetCode::Codec
    );
    let names = entry_position(&bytes, FOURCC_NAMS);
    patch(&mut bytes, names + 16, 32_u64.to_le_bytes());
    expect_error(&bytes, AssetCode::Codec);
    assert_eq!(
        read_str2(&bytes, ReadProfile::Native).unwrap_err().code(),
        AssetCode::Overlap
    );
}

#[test]
fn enforces_decoded_chunk_and_web_total_caps() {
    let chunk_vertices = STR2_MAX_CHUNK_DECODED / 44;
    let mut chunks = geometry_chunks();
    chunks.push(Chunk::encoded(
        FOURCC_VTX4,
        chunk_vertices + 1,
        CODEC_MESHOPT_VERTEX,
        FILTER_NONE,
    ));
    expect_error(&build_file(2, &chunks), AssetCode::DecodeCap);
    chunks.pop().unwrap();

    chunks.extend((0..3).map(|_| {
        Chunk::encoded(
            FOURCC_VTX4,
            chunk_vertices,
            CODEC_MESHOPT_VERTEX,
            FILTER_NONE,
        )
    }));
    let bytes = build_file(2, &chunks);
    expect_error(&bytes, AssetCode::DecodeCap);
    assert_ne!(
        read_str2(&bytes, ReadProfile::Native).unwrap_err().code(),
        AssetCode::DecodeCap
    );
    let material = chunks.remove(3);
    expect_error(&build_file(2, &chunks), AssetCode::SectionSet);
    chunks.insert(3, material);

    chunks.pop().unwrap();
    let fixed_bytes = chunks[..4]
        .iter()
        .map(|chunk| chunk.bytes.len() as u32)
        .sum::<u32>();
    let vertex_count = (STR2_WEB_MAX_OUTSTANDING as u32 - fixed_bytes) / (2 * 44);
    let remaining = STR2_WEB_MAX_OUTSTANDING as u32 - fixed_bytes - 2 * vertex_count * 44;
    for chunk in &mut chunks[4..] {
        chunk.count = vertex_count;
    }
    let index_count = chunks[0].count + remaining / 4;
    chunks[0] = Chunk::encoded(FOURCC_IDX4, index_count, CODEC_MESHOPT_SEQ, FILTER_NONE);
    let at_limit = build_file(2, &chunks);
    assert_ne!(
        read_str2(&at_limit, ReadProfile::Web).unwrap_err().code(),
        AssetCode::DecodeCap
    );
    chunks[0].count += 1;
    expect_error(&build_file(2, &chunks), AssetCode::DecodeCap);
}

fn quantized_bytes() -> Vec<u8> {
    let mut chunks = geometry_chunks();
    let first = QVtx24B {
        pos: [0, 65535, 32768],
        normal_oct: [0, 0],
        tangent_oct: [32767, 0],
        uv: [65535, 32768],
        surface: [1, 3, 5, 7],
        tangent_sign: -1,
        pad: 0,
    };
    let second = QVtx24B {
        normal_oct: [i16::MIN, i16::MAX],
        tangent_oct: [16384, 16384],
        tangent_sign: 1,
        ..first
    };
    chunks.push(Chunk::raw(FOURCC_QVTX, &[first]));
    chunks.push(Chunk::raw(FOURCC_QVTX, &[second, first]));
    chunks.push(Chunk::raw::<QScale48B>(FOURCC_QSCL, &[]));
    chunks.push(Chunk::raw(
        FOURCC_QSCL,
        &[QScale48B {
            pos_min: [1.0, -2.0, 10.0, 0.0],
            pos_extent: [10.0, 5.0, 4.0, 0.0],
            uv_min_extent: [-0.5, 0.25, 2.0, 1.0],
        }],
    ));
    build_file(2, &chunks)
}

#[test]
fn expands_quantized_vertices_and_oct_tangents() {
    let mesh = read_str2(&quantized_bytes(), ReadProfile::Web).unwrap();
    let [first, second, third]: [Vertex44B; 3] = mesh.vertices.try_into().unwrap();
    assert_eq!(first, third);
    assert_eq!(first.position[..2], [1.0, 3.0]);
    assert!((first.position[2] - 12.000031).abs() < 1e-6);
    assert_eq!(first.normal, [0.0, 0.0, 1.0]);
    assert_eq!(first.tangent, [32767, 0, 0, -32767]);
    assert_eq!(first.uv[0], 1.5);
    assert!((first.uv[1] - 0.7500076).abs() < 1e-6);
    assert_eq!(first.surface, [1, 3, 5, 7]);
    assert_eq!(second.normal, [0.0, 0.0, -1.0]);
    assert_eq!(second.tangent, [23170, 23170, -1, 32767]);
}

#[test]
fn validates_skin_weights_for_both_encodings() {
    let mut mesh = deformable_mesh();
    let original = Str2Writer::encode_mesh(&mesh).unwrap();
    let mut bytes = original.clone();
    let weights = section_offset(&bytes, FOURCC_SKN8);
    patch(&mut bytes, weights + 4, [120, 135, 0, 0]);
    expect_error(&bytes, AssetCode::RigWeightOrder);
    patch(&mut bytes, weights + 4, [254, 0, 0, 0]);
    expect_error(&bytes, AssetCode::RigWeightSum);
    patch(&mut bytes, weights, [1, 0, 0, 0, 255, 0, 0, 0]);
    expect_error(&bytes, AssetCode::RigJointLimit);

    mesh.influence_words = 3;
    mesh.influences = [0, 40000 | (25535 << 16), 0].repeat(3);
    let mut bytes = Str2Writer::encode_mesh(&mesh).unwrap();
    assert_eq!(read_str2(&bytes, ReadProfile::Web).unwrap(), mesh);
    let weights = section_offset(&bytes, FOURCC_SK12);
    patch(&mut bytes, weights + 8, (1_u32 << 16).to_le_bytes());
    expect_error(&bytes, AssetCode::RigWeightOrder);
    patch(&mut bytes, weights + 8, 0_u32.to_le_bytes());
    patch(&mut bytes, weights + 4, 65534_u32.to_le_bytes());
    expect_error(&bytes, AssetCode::RigWeightSum);
}

#[test]
fn validates_lod_local_indices_joints_and_flags() {
    let mut mesh = deformable_mesh();
    mesh.lods[0].vertex_start = 1;
    mesh.lods[0].vertex_count = 2;
    mesh.indices[2] = 1;
    let original = Str2Writer::encode_mesh(&mesh).unwrap();
    let mut bytes = original.clone();
    let indices = section_offset(&bytes, FOURCC_IDX4);
    patch(&mut bytes, indices + 8, 2_u32.to_le_bytes());
    expect_error(&bytes, AssetCode::StrideCount);

    bytes.copy_from_slice(&original);
    let joint = section_offset(&bytes, FOURCC_SKEL);
    patch(&mut bytes, joint, 0_u32.to_le_bytes());
    expect_error(&bytes, AssetCode::RigContractMismatch);

    bytes.copy_from_slice(&original);
    let lod = section_offset(&bytes, FOURCC_LODS);
    patch(&mut bytes, lod + 44, (3_u32 << 8).to_le_bytes());
    assert!(read_str2(&bytes, ReadProfile::Web).is_ok());
    patch(&mut bytes, lod + 44, (1_u32 << 16).to_le_bytes());
    expect_error(&bytes, AssetCode::Flags);

    let batch = SkinBatch48::zeroed();
    batch.validate_flags().unwrap();
    let invalid = SkinBatch48 {
        u2: [0, 0, 0, 1],
        ..batch
    };
    assert_eq!(
        invalid.validate_flags().unwrap_err().code(),
        AssetCode::Flags
    );

    let mut writer = Str2Writer::new();
    let mut joints = [SkelJoint64B::zeroed(); 257];
    joints[0].parent = NO_PARENT;
    writer.push_raw(
        FOURCC_SKEL,
        64,
        257,
        joints.iter().flat_map(bytes_of).copied().collect(),
    );
    writer.push_raw(FOURCC_NAMS, 1, 0, Vec::new());
    writer.push_raw(FOURCC_RGCT, 64, 1, vec![0; 64]);
    writer.push_raw(FOURCC_CLIP, 1, 8, b"CLP1\0\0\0\0".to_vec());
    expect_error(&writer.finish(3).unwrap(), AssetCode::RigJointLimit);
}

fn morphed_bytes() -> Vec<u8> {
    let mut mesh = deformable_mesh();
    mesh.lods[0].flags = LOD_FLAG_MORPHS;
    mesh.lods[0].morph_vertex_count = 3;
    mesh.lods[0].delta_count = 2;
    mesh.spans = vec![0, 1, 1, 2];
    mesh.deltas = vec![MorphDelta16B::zeroed(); 2];
    mesh.scales = vec![MorphTargetScale16B::zeroed()];
    Str2Writer::encode_mesh(&mesh).unwrap()
}

#[test]
fn checks_csr_start_order_end_ranges_and_target_ids() {
    let original = morphed_bytes();
    read_str2(&original, ReadProfile::Web).unwrap();
    let span = section_offset(&original, FOURCC_MSPN);
    let delta = section_offset(&original, FOURCC_MDLT);
    let lod = section_offset(&original, FOURCC_LODS);
    for (offset, value) in [
        (span, 1_u32),
        (span + 4, 2),
        (span + 12, 1),
        (delta, 1),
        (lod + 20, u32::MAX),
        (lod + 24, u32::MAX),
    ] {
        let mut bytes = original.clone();
        patch(&mut bytes, offset, value.to_le_bytes());
        expect_error(&bytes, AssetCode::Csr);
    }
}

#[test]
#[ignore]
fn str2_mutation_sweep() {
    let seeds = [rigid_bytes(), quantized_bytes(), morphed_bytes()];
    let mut rng = Pcg32::from_seed(0x53545232);
    for _ in 0..100_000 {
        let seed = rng.range_u32(seeds.len() as u32) as usize;
        let mut bytes = seeds[seed].clone();
        if rng.range_u32(4) == 0 {
            bytes.truncate(rng.range_u32(bytes.len() as u32) as usize);
        } else {
            for _ in 0..=rng.range_u32(4) {
                let index = rng.range_u32(bytes.len() as u32) as usize;
                bytes[index] ^= 1 << rng.range_u32(8);
            }
        }
        let _outcome = read_str2(&bytes, ReadProfile::Web);
    }
    eprintln!("100,000 STR2 byte-flip/truncation mutations, zero panics");
}
