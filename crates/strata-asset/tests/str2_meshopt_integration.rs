use bytemuck::{bytes_of, cast_slice, pod_read_unaligned, Zeroable};
use strata_asset::{deform_ref::*, *};

fn fixture(hex: &str) -> Vec<u8> {
    let hex: String = hex.split_ascii_whitespace().collect();
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
        .collect()
}

fn vertices() -> Vec<Vertex44B> {
    let packed = fixture(include_str!("fixtures/meshopt/positions.hex"));
    let mut positions = vec![0; 323 * 8];
    decode_vertex_buffer(&mut positions, 323, 8, &packed).unwrap();
    positions
        .chunks_exact(8)
        .map(|p| Vertex44B {
            position: [0, 2, 4].map(|i| f32::from(i16::from_le_bytes([p[i], p[i + 1]])) / 32767.0),
            normal: [0.0, 0.0, 1.0],
            tangent: [32767, 0, 0, 32767],
            uv: [0.25, 0.75],
            surface: [255, 0, 128, 255],
        })
        .collect()
}

fn deformable_mesh(triangles: &[u32], sequence: &[u32], skin: &[u32]) -> Str2Mesh {
    let mut vertices = vertices();
    let lod0_count = vertices.len();
    let lod1_count = *sequence.iter().max().unwrap() as usize + 1;
    vertices.extend_from_within(..lod1_count);
    let influences = skin.repeat(vertices.len());
    let lods = vec![
        LodRange48B {
            vertex_start: 0,
            vertex_count: lod0_count as u32,
            index_count: triangles.len() as u32,
            morph_vertex_count: 1,
            delta_count: 1,
            flags: LOD_FLAG_MORPHS,
            ..LodRange48B::zeroed()
        },
        LodRange48B {
            vertex_start: lod0_count as u32,
            vertex_count: lod1_count as u32,
            index_start: triangles.len() as u32,
            index_count: (sequence.len() / 3 * 3) as u32,
            morph_vertex_count: 1,
            span_start: 2,
            delta_start: 1,
            delta_count: 1,
            flags: LOD_FLAG_MORPHS,
            ..LodRange48B::zeroed()
        },
    ];
    Str2Mesh {
        kind: STR2_KIND_DEFORMABLE_MESH,
        vertices,
        influences,
        influence_words: skin.len() as u32,
        indices: [triangles, sequence].concat(),
        submeshes: lods
            .iter()
            .enumerate()
            .map(|(lod, range)| Submesh16B {
                index_start: range.index_start,
                index_count: range.index_count,
                lod: lod as u32,
                ..Submesh16B::zeroed()
            })
            .collect(),
        lods,
        spans: vec![0, 1, 0, 1],
        deltas: vec![
            MorphDelta16B {
                id_dpx: 32767 << 16,
                ..MorphDelta16B::zeroed()
            },
            MorphDelta16B {
                id_dpx: (-32767_i16 as u16 as u32) << 16,
                ..MorphDelta16B::zeroed()
            },
        ],
        scales: vec![MorphTargetScale16B {
            pos_scale: [0.25, 0.0, 0.0],
            nrm_scale: 0.0,
        }],
        materials: vec![MaterialRef48B::zeroed()],
        joints: vec![
            SkelJoint64B {
                parent: NO_PARENT,
                name_len: 4,
                ..SkelJoint64B::zeroed()
            },
            SkelJoint64B {
                parent: 0,
                name_off: 4,
                name_len: 5,
                ..SkelJoint64B::zeroed()
            },
        ],
        inverse_binds: vec![Ibind48B::zeroed(); 2],
        names: b"rootjoint".to_vec(),
        joint_bounds: vec![JointBounds32B::zeroed(); 2],
        rig_contract_ref: Some(RigContractRef64B::zeroed()),
        ..Str2Mesh::default()
    }
}

fn directory_start(bytes: &[u8]) -> usize {
    u64::from_le_bytes(bytes[24..32].try_into().unwrap()) as usize
}

fn raw_container(mesh: &Str2Mesh) -> Vec<u8> {
    let raw = Str2Writer::encode_mesh(mesh).unwrap();
    let mut writer = Str2Writer::new();
    for record in raw[directory_start(&raw)..].chunks_exact(32) {
        let entry: Str2DirEntry32B = pod_read_unaligned(record);
        let start = entry.offset as usize;
        let section = &raw[start..start + entry.stored_len as usize];
        if entry.semantic == FOURCC_IDX4 {
            let (triangles, sequence) = section.split_at(mesh.lods[1].index_start as usize * 4);
            for indices in [triangles, sequence] {
                writer.push_raw(FOURCC_IDX4, 4, (indices.len() / 4) as u32, indices.to_vec());
            }
        } else {
            writer.push_raw(entry.semantic, entry.stride, entry.count, section.to_vec());
        }
    }
    writer.finish(STR2_KIND_DEFORMABLE_MESH).unwrap()
}

/// Meshopt v0 with zero delta groups and one repeated interleaved record.
fn encode_constant_attributes(record: &[u8], count: usize) -> Vec<u8> {
    let stride = record.len();
    let block = ((8192 / stride) & !15).min(256);
    let mut encoded = vec![0xa0];
    for start in (0..count).step_by(block) {
        let header_bytes = (count - start).min(block).div_ceil(64);
        encoded.resize(encoded.len() + header_bytes * stride, 0);
    }
    encoded.resize(encoded.len() + 32 - stride, 0);
    encoded.extend_from_slice(record);
    encoded
}

/// Substitutes compressed payloads in the writer's aligned raw sections.
fn replace_section(bytes: &mut [u8], semantic: u32, chunk: usize, codec: u8, payload: &[u8]) {
    let dir = directory_start(bytes);
    let (index, mut entry) = bytes[dir..]
        .chunks_exact(32)
        .map(pod_read_unaligned::<Str2DirEntry32B>)
        .enumerate()
        .filter(|(_, entry)| entry.semantic == semantic)
        .nth(chunk)
        .unwrap();
    let start = entry.offset as usize;
    assert!(payload.len() <= entry.stored_len as usize);
    bytes[start..start + entry.stored_len as usize].fill(0);
    bytes[start..start + payload.len()].copy_from_slice(payload);
    entry.codec = Str2DirEntry32B::pack_codec(codec, FILTER_NONE);
    entry.stored_len = payload.len() as u64;
    bytes[dir + index * 32..][..32].copy_from_slice(bytes_of(&entry));
}

#[test]
fn meshopt_str2_matches_raw_deformation_for_both_skin_formats() {
    let triangle_fixture = fixture(include_str!("fixtures/meshopt/triangles.hex"));
    let sequence_fixture = fixture(include_str!("fixtures/meshopt/sequence.hex"));
    let mut triangles = vec![0; 1536];
    let mut sequence = vec![0; 34];
    decode_index_buffer(&mut triangles, &triangle_fixture).unwrap();
    decode_index_sequence(&mut sequence, &sequence_fixture).unwrap();
    let palette = [
        [1.0, 0.0, 0.0, 0.25, 0.0, 1.0, 0.0, 0.5, 0.0, 0.0, 1.0, -0.5],
        [
            0.5, 0.0, 0.0, -0.25, 0.0, 1.5, 0.0, 0.0, 0.0, 0.0, 1.0, 0.25,
        ],
    ];

    for (semantic, skin) in [
        (FOURCC_SKN8, &[0x100_u32, 0x55aa][..]),
        (FOURCC_SK12, &[0x100, 0x5555_aaaa, 0][..]),
    ] {
        let mesh = deformable_mesh(&triangles, &sequence, skin);
        let raw = raw_container(&mesh);
        let mut encoded = raw.clone();
        let encoded_skin = encode_constant_attributes(cast_slice(skin), mesh.vertices.len());
        replace_section(
            &mut encoded,
            semantic,
            0,
            CODEC_MESHOPT_VERTEX,
            &encoded_skin,
        );
        replace_section(
            &mut encoded,
            FOURCC_IDX4,
            0,
            CODEC_MESHOPT_INDEX,
            &triangle_fixture,
        );
        replace_section(
            &mut encoded,
            FOURCC_IDX4,
            1,
            CODEC_MESHOPT_SEQ,
            &sequence_fixture,
        );

        let reference = read_str2(&raw, ReadProfile::Web).unwrap();
        let decoded = read_str2(&encoded, ReadProfile::Web).unwrap();
        assert_eq!(decoded.indices, mesh.indices);
        assert_eq!(decoded.influences, mesh.influences);
        assert_eq!(decoded.influence_words, skin.len() as u32);
        assert_eq!(decoded.lods, mesh.lods);

        for lod in 0..2 {
            let mut raw_vertices = Vec::new();
            let mut compressed_vertices = Vec::new();
            for (mesh, out) in [
                (&reference, &mut raw_vertices),
                (&decoded, &mut compressed_vertices),
            ] {
                let report = deform_lod(
                    &DeformInput {
                        mesh: mesh.view(),
                        lod,
                        palette: &palette,
                        morph_weights: &[0.75, 0.0, 0.0, 0.0],
                    },
                    out,
                )
                .unwrap();
                assert_eq!(report, DeformReport::default());
                let range = mesh.lods[lod as usize];
                assert_eq!(out.len(), range.vertex_count as usize);
                assert_ne!(
                    out[0].position,
                    mesh.vertices[range.vertex_start as usize].position
                );
            }
            assert_eq!(
                cast_slice::<_, u8>(&compressed_vertices),
                cast_slice::<_, u8>(&raw_vertices),
                "influence stride {} LOD {lod}",
                skin.len() * 4
            );
        }
    }
}
