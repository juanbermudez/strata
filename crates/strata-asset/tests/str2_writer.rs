use bytemuck::{bytes_of, pod_read_unaligned, Zeroable};
use strata_asset::*;

fn rigid_mesh() -> Str2Mesh {
    Str2Mesh {
        kind: STR2_KIND_RIGID_MESH,
        vertices: vec![
            Vertex44B {
                position: [1.25, -0.0, -2.0],
                normal: [0.0, 1.0, 0.0],
                tangent: [32767, 0, 0, -32767],
                uv: [0.5, 1.0],
                surface: [1, 2, 3, 4],
            };
            3
        ],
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
        materials: vec![MaterialRef48B {
            model: 1,
            ..MaterialRef48B::zeroed()
        }],
        material_params: vec![OrganicMat256B::zeroed()],
        ..Str2Mesh::default()
    }
}

fn directory(bytes: &[u8]) -> (usize, impl Iterator<Item = Str2DirEntry32B> + '_) {
    let dir_offset = u64::from_le_bytes(bytes[24..32].try_into().unwrap()) as usize;
    (
        dir_offset,
        bytes[dir_offset..].chunks_exact(32).map(pod_read_unaligned),
    )
}

#[test]
fn sorts_canonically_and_zero_fills_alignment_padding() {
    let mesh = rigid_mesh();
    let mut writer = Str2Writer::new();
    writer.push_raw(
        FOURCC_MPRM,
        256,
        1,
        bytes_of(&mesh.material_params[0]).to_vec(),
    );
    writer.push_raw(FOURCC_IDX4, 4, 1, 0_u32.to_le_bytes().to_vec());
    writer.push_raw(FOURCC_MATR, 48, 1, bytes_of(&mesh.materials[0]).to_vec());
    writer.push_raw(FOURCC_SUBM, 16, 1, bytes_of(&mesh.submeshes[0]).to_vec());
    writer.push_raw(
        FOURCC_IDX4,
        4,
        2,
        [1_u32.to_le_bytes(), 2_u32.to_le_bytes()].concat(),
    );
    writer.push_raw(FOURCC_LODS, 48, 1, bytes_of(&mesh.lods[0]).to_vec());
    writer.push_raw(
        FOURCC_VTX4,
        44,
        3,
        mesh.vertices.iter().flat_map(bytes_of).copied().collect(),
    );

    let bytes = writer.finish(mesh.kind).unwrap();
    let (dir_offset, entries) = directory(&bytes);
    let expected = [
        FOURCC_VTX4,
        FOURCC_IDX4,
        FOURCC_IDX4,
        FOURCC_LODS,
        FOURCC_SUBM,
        FOURCC_MATR,
        FOURCC_MPRM,
    ];
    let entries: Vec<_> = entries.collect();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.semantic)
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(&bytes[..16], b"STR2\x01\0\x02\0\0\0\0\0\x07\0\0\0");
    assert_eq!(&bytes[16..24], &(bytes.len() as u64).to_le_bytes());
    let mut end = 32_usize;
    for entry in entries {
        let offset = entry.offset as usize;
        assert_eq!(offset, end.next_multiple_of(16));
        assert!(bytes[end..offset].iter().all(|&byte| byte == 0));
        end = offset + entry.stored_len as usize;
    }
    assert_eq!(dir_offset, end.next_multiple_of(16));
    assert!(bytes[end..dir_offset].iter().all(|&byte| byte == 0));
    assert_eq!(bytes.len(), dir_offset + 32 * expected.len());

    assert_eq!(writer.finish(mesh.kind).unwrap(), bytes);
    assert_eq!(read_str2(&bytes, ReadProfile::Web).unwrap(), mesh);
}

#[test]
fn encode_mesh_round_trip_is_byte_identical() {
    let mesh = rigid_mesh();
    let first = Str2Writer::encode_mesh(&mesh).unwrap();
    let second = Str2Writer::encode_mesh(&mesh).unwrap();
    assert_eq!(first, second);

    let decoded = read_str2(&first, ReadProfile::Web).unwrap();
    assert_eq!(mesh, decoded);
    assert_eq!(Str2Writer::encode_mesh(&decoded).unwrap(), first);
    assert_eq!(&first[32..36], &1.25_f32.to_le_bytes());
    assert_eq!(&first[36..40], &(-0.0_f32).to_le_bytes());
}

#[test]
fn splits_large_sections_at_record_boundaries() {
    let count = STR2_MAX_CHUNK_DECODED as usize + 3;
    let mut clip_bank = vec![0x35; count];
    clip_bank[count - 3..].copy_from_slice(&[0x1a, 0x2b, 0x3c]);
    let mesh = Str2Mesh {
        kind: STR2_KIND_ANIM_BANK,
        clip_bank,
        rig_contract_ref: Some(RigContractRef64B::zeroed()),
        ..Str2Mesh::default()
    };
    let bytes = Str2Writer::encode_mesh(&mesh).unwrap();
    let (_, entries) = directory(&bytes);
    let sizes: Vec<_> = entries
        .filter(|entry| entry.semantic == FOURCC_CLIP)
        .map(|entry| entry.decoded_len)
        .collect();
    assert_eq!(sizes, [STR2_MAX_CHUNK_DECODED, 3]);
    let decoded = read_str2(&bytes, ReadProfile::Web).unwrap();
    assert_eq!(decoded, mesh);
    assert_eq!(Str2Writer::encode_mesh(&decoded).unwrap(), bytes);
}
